//! Bounded checkpoint carried by the MCP batch as one daemon worker request.

use serde::{Deserialize, Serialize};

/// Number of cases, time budget and string bounds are checked before any input.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Checkpoint {
    pub app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    pub cases: Vec<CheckpointCase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<CheckpointRecovery>,
    #[serde(default = "default_timeout")]
    pub timeout: u64,
    /// MCP supplies this wire-only absolute cutoff so queuing/attach consumes
    /// the caller's budget. It is not a public batch argument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointCase {
    pub name: String,
    pub selector: String,
    pub verdict: CheckpointVerdict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointVerdict {
    Pass,
    Fail,
    NeedsAgent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointRecovery {
    pub on: String,
    pub selector: String,
}

fn default_timeout() -> u64 {
    5000
}

fn token(value: &str, max: usize, specials: &str) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || specials.contains(c))
}

/// The checkpoint subset is an exact accessibility identifier, not a ref,
/// regular expression, label, coordinate, alert selector, or compound query.
pub fn checkpoint_identifier(selector: &str) -> Option<&str> {
    selector
        .strip_prefix('#')
        .filter(|id| token(id, 128, "-_.:/"))
}

impl Checkpoint {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !token(&self.app, 128, "-_.") {
            return Err("checkpoint needs an explicit app bundle or package id");
        }
        if !(1..=30_000).contains(&self.timeout) {
            return Err("checkpoint timeout must be 1 to 30000 milliseconds");
        }
        if !(2..=6).contains(&self.cases.len()) {
            return Err("checkpoint needs 2 to 6 named cases");
        }
        for (index, case) in self.cases.iter().enumerate() {
            if !token(&case.name, 48, "-_") || checkpoint_identifier(&case.selector).is_none() {
                return Err("checkpoint cases need a simple name and an exact #id selector");
            }
            if self.cases[..index]
                .iter()
                .any(|previous| previous.name == case.name || previous.selector == case.selector)
            {
                return Err("checkpoint case names and selectors must be unique");
            }
        }
        if self.trigger.as_deref().is_some_and(|selector| {
            checkpoint_identifier(selector).is_none()
                || self.cases.iter().any(|case| case.selector == selector)
        }) {
            return Err("checkpoint trigger needs an exact #id distinct from the case markers");
        }
        if let Some(recovery) = &self.recovery {
            if self.trigger.is_none()
                || checkpoint_identifier(&recovery.selector).is_none()
                || self.trigger.as_deref() == Some(recovery.selector.as_str())
                || self
                    .cases
                    .iter()
                    .any(|case| case.selector == recovery.selector)
                || !self.cases.iter().any(|case| {
                    case.name == recovery.on && case.verdict == CheckpointVerdict::NeedsAgent
                })
                || !self
                    .cases
                    .iter()
                    .any(|case| case.verdict == CheckpointVerdict::Pass)
            {
                return Err(
                    "recovery needs a trigger, a distinct exact #id, a needs_agent case, and a terminal pass case",
                );
            }
        }
        Ok(())
    }
}
