//! Internal one-request, one-target plan. No per-step envelope or target switch.
use crate::{Checkpoint, StepOutcome, StepReply, StepSpec};
use serde::{Deserialize, Serialize};

pub const MAX_BATCH_STEPS: usize = 256;
pub const MAX_BATCH_MS: u64 = 600_000;

/// A lost or unproven target always stops a plan, regardless of bail.
pub fn batch_scope_error(code: &str) -> bool {
    matches!(
        code,
        "stale_ref"
            | "element_changed"
            | "disconnected"
            | "cancelled"
            | "deadline_exceeded"
            | "step_expired"
            | "step_scope_lost"
            | "daemon_timeout"
            | "daemon_stopping"
            | "target_claimed"
            | "target_not_found"
            | "no_target"
            | "not_in_front"
            | "batch_scope_lost"
            | "batch_stale"
            | "unexpected_change"
            | "link_unconfirmed"
    )
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Batch {
    pub steps: Vec<StepSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<Checkpoint>,
    pub bail: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub final_observation: bool,
    pub budget_ms: u64,
    pub not_after_ms: u64,
}

impl Batch {
    pub fn deadline_ms(budget_ms: u64) -> u64 {
        (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64)
            .saturating_add(budget_ms)
    }
    /// Only this exact parser refusal attests that an old daemon ran no prefix.
    pub fn unsupported_before_dispatch(
        success: bool,
        data: &serde_json::Value,
        code: Option<&str>,
        error: Option<&str>,
    ) -> bool {
        !success
            && data.is_null()
            && code == Some("unknown_action")
            && error == Some("unknown action \"batch\"; run mobipilot --help for the commands")
    }
    /// Pre-dispatch rejections cannot carry any purportedly executed steps.
    pub fn refused_before_dispatch(
        success: bool,
        data: &serde_json::Value,
        code: Option<&str>,
    ) -> bool {
        !success
            && data.is_null()
            && matches!(
                code,
                Some(
                    "invalid_argument"
                        | "target_claimed"
                        | "no_target"
                        | "ambiguous_target"
                        | "target_not_found"
                        | "platform_not_built"
                )
            )
    }
    /// A syntactically bad suffix must not let even its valid prefix send input.
    pub fn validate(&self) -> Result<(), &'static str> {
        let count = self.steps.len() + usize::from(self.checkpoint.is_some());
        if !(1..=MAX_BATCH_STEPS).contains(&count) {
            return Err("batch needs 1 to 256 steps");
        }
        if !(1..=MAX_BATCH_MS).contains(&self.budget_ms) || self.not_after_ms == 0 {
            return Err("batch needs a bounded worker budget and a caller deadline");
        }
        for step in &self.steps {
            step.validate()?;
        }
        if let Some(c) = &self.checkpoint {
            if !self.bail || c.not_after_ms.is_some() {
                return Err(
                    "checkpoint must be terminal, cannot continue after failure, and cannot override the batch deadline",
                );
            }
            c.validate()?;
        }
        Ok(())
    }
}

/// A diagnostic stop between steps never implies any missing steps ran.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BatchStop {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BatchOutcome {
    pub steps: Vec<StepOutcome>,
    #[serde(default)]
    pub elapsed_us: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<StepReply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_screen: Option<StepReply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<BatchStop>,
}

impl BatchOutcome {
    /// Decode a success or a disconnect with real partial evidence. An outer error alone
    /// must never promote a list of ordinary successes to a successful run.
    pub fn decode(
        success: bool,
        data: serde_json::Value,
        code: Option<&str>,
        plan: &Batch,
    ) -> Option<Self> {
        let lost = !success && code == Some("disconnected");
        if !lost && (!success || code.is_some()) {
            return None;
        }
        let r = serde_json::from_value::<Self>(data).ok()?.checked(plan)?;
        if lost
            && !(r.stop.as_ref().is_some_and(|s| s.code == "disconnected")
                || r.steps.iter().any(|s| {
                    s.disconnected()
                        || s.failure.as_ref().and_then(|f| f.code.as_deref())
                            == Some("disconnected")
                        || s.screen.as_ref().and_then(|f| f.code.as_deref()) == Some("disconnected")
                })
                || r.checkpoint
                    .iter()
                    .chain(&r.final_screen)
                    .any(|f| f.code.as_deref() == Some("disconnected")))
        {
            return None;
        }
        Some(r)
    }
    /// Cross-check claimed guard evidence before trusting the reported cutoff.
    /// If a contradictory result is followed by purported later actions, the
    /// entire plan is uncertain, not a prefix that can safely be replayed.
    pub fn checked(mut self, plan: &Batch) -> Option<Self> {
        for (r, spec) in self.steps.iter_mut().zip(&plan.steps) {
            r.check_evidence(&spec.command, &spec.after);
            r.blocks_batch |= (!r.action.success && r.receipt.dispatch == crate::Dispatch::Unknown)
                || [
                    r.action.code.as_deref(),
                    r.verification_code.as_deref(),
                    r.observation_code.as_deref(),
                    r.failure.as_ref().and_then(|f| f.code.as_deref()),
                    r.screen.as_ref().and_then(|f| f.code.as_deref()),
                ]
                .into_iter()
                .flatten()
                .any(batch_scope_error);
        }
        self.complete_for(plan).then_some(self)
    }
    /// Reject incomplete replies rather than inventing success or replaying a prefix.
    pub fn complete_for(&self, plan: &Batch) -> bool {
        if self.steps.len() > plan.steps.len()
            || (self.checkpoint.is_some()
                && (plan.checkpoint.is_none() || self.steps.len() != plan.steps.len()))
        {
            return false;
        }
        if self.elapsed_us.len() != self.steps.len()
            || (self.final_screen.is_some()
                && (!plan.final_observation || plan.checkpoint.is_some()))
        {
            return false;
        }
        let block = self.steps.iter().position(|s| {
            s.blocks_batch || (plan.bail && (!s.action.success || s.failure.is_some()))
        });
        if let Some(i) = block {
            return i + 1 == self.steps.len()
                && self.checkpoint.is_none()
                && self.stop.is_none()
                && self.final_screen.is_none();
        }
        if self.stop.is_some() {
            return self.checkpoint.is_none()
                && self.final_screen.is_none()
                && self.steps.len() < plan.steps.len();
        }
        self.steps.len() == plan.steps.len()
            && plan.checkpoint.is_some() == self.checkpoint.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_an_unambiguous_predispatch_parser_rejection_permits_legacy_execution() {
        let p = Some("unknown action \"batch\"; run mobipilot --help for the commands");
        let code = Some("unknown_action");
        let empty = serde_json::Value::Null;
        assert!(Batch::unsupported_before_dispatch(false, &empty, code, p));
        assert!(!Batch::unsupported_before_dispatch(true, &empty, code, p));
        assert!(!Batch::unsupported_before_dispatch(
            false,
            &serde_json::json!({"steps":[]}),
            code,
            p
        ));
        assert!(!Batch::unsupported_before_dispatch(
            false,
            &empty,
            Some("disconnected"),
            p
        ));
        assert!(!Batch::unsupported_before_dispatch(
            false,
            &empty,
            code,
            Some("unknown action")
        ));
    }

    #[test]
    fn an_outer_cutoff_does_not_turn_a_shortened_guard_into_an_unmet_full_guard() {
        use crate::{Dispatch, StepRead, Verification};
        use std::time::{Duration, Instant};
        let spec: StepSpec = serde_json::from_value(serde_json::json!({
            "command":{"action":"click","target":"#fixture"},
            "after":{"expect":{"text":"missing","gone":false,"timeoutMs":3000}}
        }))
        .unwrap();
        let action: StepReply = serde_json::from_value(serde_json::json!({
            "success":true,"data":{"accepted":true}
        }))
        .unwrap();
        for (budget, expected, code) in [
            (
                Duration::from_secs(1),
                Verification::Unverified,
                "step_expired",
            ),
            (
                Duration::from_secs(8),
                Verification::Unmet,
                "expectation_failed",
            ),
        ] {
            let mut waits = 0;
            let outcome = StepOutcome::finish(
                &spec.command,
                &spec.after,
                action.clone(),
                Instant::now() + budget,
                |op, _| match op {
                    StepRead::Wait(_, ms) => {
                        waits += 1;
                        if budget.as_secs() == 1 {
                            assert!(ms < 3000);
                        } else {
                            assert_eq!(ms, 3000);
                        }
                        let mut f = StepReply::failed("wait_timeout", "marker absent");
                        f.data = serde_json::json!({"snapshot":"fixture listing"});
                        f
                    }
                    StepRead::Screen(_) => {
                        panic!("a terminal wait result must not trigger another screen read")
                    }
                },
            );
            assert_eq!(waits, 1);
            assert_eq!(outcome.receipt.dispatch, Dispatch::Accepted);
            assert_eq!(outcome.receipt.verification, expected);
            assert_eq!(
                outcome.failure.as_ref().unwrap().code.as_deref(),
                Some(code)
            );
            assert!(outcome.blocks_batch);
        }
    }
}
