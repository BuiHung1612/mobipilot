//! A logical step. One input may be followed by reads, never by another input.
//! The same evidence reducer serves the worker and old-daemon compatibility.
use crate::{Command, Dispatch, Observation, Receipt, Verification};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StepSpec {
    #[serde(deserialize_with = "nested_command")]
    pub command: Box<Command>,
    #[serde(default)]
    pub after: AfterStep,
}

/// The legacy flat protocol intentionally ignores extra keys and loosely reads
/// flags. A nested step must never quietly discard target routing or loosen a guard.
fn nested_command<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Box<Command>, D::Error> {
    use serde::de::Error;
    let raw = Value::deserialize(d)?;
    let obj = raw
        .as_object()
        .ok_or_else(|| D::Error::custom("step command must be an object"))?;
    if [
        "id",
        "device",
        "session",
        "platform",
        "force",
        "afterStep",
        "defaultTimeout",
        "notAfterMs",
    ]
    .iter()
    .any(|k| obj.contains_key(*k))
    {
        return Err(D::Error::custom(
            "step cannot override its envelope, target or deadline",
        ));
    }
    if obj
        .get("action")
        .and_then(Value::as_str)
        .is_none_or(|a| matches!(a, "batch" | "verified_step" | "checkpoint"))
    {
        return Err(D::Error::custom("step cannot nest another operation"));
    }
    for key in ["waitFor", "expectTransient"] {
        if obj
            .get(key)
            .is_some_and(|v| v.as_str().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(D::Error::custom("step guard must be nonempty text"));
        }
    }
    for key in [
        "expectNoop",
        "secret",
        "noVerify",
        "verifyEach",
        "noConfirm",
        "pixels",
        "wait",
        "relaunch",
        "noSubmit",
        "interactive",
        "settle",
        "change",
        "frames",
        "inline",
        "crashes",
        "peek",
        "delta",
        "full",
        "treeOnly",
    ] {
        if obj.get(key).is_some_and(|v| !v.is_boolean()) {
            return Err(D::Error::custom("step flag must be a boolean"));
        }
    }
    serde_json::from_value(raw)
        .map(Box::new)
        .map_err(D::Error::custom)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AfterStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<TextGuard>,
    #[serde(default)]
    pub observe: ObserveStep,
    /// Client cutoff across queue, attach, action and verification (local socket, same host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after_ms: Option<u64>,
}

impl AfterStep {
    pub fn requested(&self) -> bool {
        self.expect.is_some() || self.observe != ObserveStep::None
    }
    pub fn deadline(&self) -> Instant {
        let max = Duration::from_secs(1230);
        let left = self.not_after_ms.map_or(max, |cutoff| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            Duration::from_millis(cutoff.saturating_sub(now as u64)).min(max)
        });
        Instant::now() + left
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextGuard {
    pub text: String,
    pub gone: bool,
    pub timeout_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObserveStep {
    #[default]
    None,
    Full,
    Delta,
}

impl StepSpec {
    pub fn validate(&self) -> Result<(), &'static str> {
        match self.command.as_ref() {
            Command::Open(_)
            | Command::Link(_)
            | Command::Snapshot(_)
            | Command::DiffSnapshot(_)
            | Command::Get(_)
            | Command::Wait(_)
            | Command::Screenshot(_)
            | Command::Ocr(_)
            | Command::Logs(_)
            | Command::Clipboard(_)
            | Command::Location(_)
            | Command::Click(_)
            | Command::Fill(_)
            | Command::Type(_)
            | Command::Press(_)
            | Command::Swipe(_)
            | Command::Scroll(_) => (),
            _ => {
                return Err(
                    "step must name a target command, not an administrative, nested or checkpoint command",
                );
            }
        }
        // Reject malformed static argument shapes before a batch dispatches its
        // prefix. Device state (selector existence, bounds, app, key support)
        // remains the individual driver's responsibility.
        let bounded =
            |ms: &crate::Param<Option<u64>>| ms.get().is_ok_and(|v| v.is_none_or(|n| n <= 600_000));
        let present = |s: Option<&str>| s.is_some_and(|s| !s.trim().is_empty());
        let ok = match self.command.as_ref() {
            Command::Open(o) => {
                !o.app.trim().is_empty() && o.env.get().is_ok_and(|v|v.iter().all(|e|e.split_once('=').is_some())) && bounded(&o.timeout)
            }
            Command::Link(l) => {
                valid_step_url(&l.url)
                    && bounded(&l.timeout)
                    && l.wait_for
                        .as_deref()
                        .is_none_or(|t| !t.trim().is_empty() && !t.starts_with("@e"))
                    && !(l.expect_noop && l.wait_for.is_some())
            }
            Command::Click(c) => {
                let pair = matches!((c.x.get(), c.y.get()), (Ok(Some(_)), Ok(Some(_))));
                let no_point = matches!((c.x.get(), c.y.get()), (Ok(None), Ok(None)));
                ((pair && c.target.is_none()) || (no_point && present(c.target.as_deref())))
                    && c.hold.get().is_ok()
                    && bounded(&c.timeout)
                    && c.wait_response.get().is_ok_and(|v|v.is_none_or(|ms|ms<=30000))
                    && c.expect_transient
                        .as_deref()
                        .is_none_or(|t| !t.trim().is_empty())
            }
            Command::Fill(f) => {
                !f.target.trim().is_empty() && f.text.is_some() && bounded(&f.timeout)
            }
            Command::Type(t) => t.text.is_some() && t.delay.get().is_ok() && bounded(&t.timeout),
            Command::Press(p) => !p.key.trim().is_empty(),
            Command::Swipe(s) => {
                (s.from.get().is_ok_and(Option::is_some) || matches!(s.direction.as_str(),"up"|"down"|"left"|"right")) && s.distance.get().is_ok()
                    && s.duration.get().is_ok()
                    && matches!(
                        (s.from.get(), s.to.get()),
                        (Ok(None), Ok(None)) | (Ok(Some(_)), Ok(Some(_)))
                    )
            }
            Command::Scroll(s) => {
                matches!(s.direction.as_str(), "up" | "down" | "left" | "right")
                    && s.amount.get().is_ok()
                    && bounded(&s.timeout)
            }
            Command::Wait(w) => {
                w.any_text.get().is_ok_and(|vs|vs.is_empty() || (vs.len()<=32 && vs.iter().all(|s|!s.is_empty()) && !w.settle && !w.change && w.ms.is_none() && w.target.is_none() && w.text.is_none() && matches!(w.state.as_str(),"visible"|"enabled")))
                    && bounded(&w.timeout)
                    && bounded(&w.ms)
                    && w.quiet.get().is_ok()
                    && matches!(
                        w.state.as_str(),
                        "visible" | "hidden" | "enabled" | "attached" | "detached"
                    )
                    && (w.change
                        || w.settle
                        || !w.ms.is_none()
                        || w.text.is_some()
                        || w.target.is_some()
                        || !w.any_text.is_empty())
            }
            Command::Get(g) => (matches!(g.what.as_str(),"page"|"keyboard") || (matches!(g.what.as_str(),"text"|"box"|"value") && !g.target.trim().is_empty())) && bounded(&g.timeout),
            Command::Location(l)=>location_coordinates(&l.position).is_some(),
            Command::Ocr(o)=>o.level.as_deref().is_none_or(|v|matches!(v,"fast"|"accurate")) && o.region.as_deref().is_none_or(|v|{
                let mut nums=v.split(',').map(|s|s.trim().parse::<f64>().ok().filter(|n|n.is_finite()));
                matches!((nums.next(),nums.next(),nums.next(),nums.next(),nums.next()),(Some(Some(x)),Some(Some(y)),Some(Some(w)),Some(Some(h)),None) if x>=0. && y>=0. && w>0. && h>0.)
            }),
            Command::Snapshot(s) => s.max_depth.get().is_ok(),
            Command::DiffSnapshot(s) => s.max_depth.get().is_ok(),
            Command::Screenshot(s) => {
                s.quality.get().is_ok()
                    && s.max_dimension.get().is_ok()
                    && s.threshold.get().is_ok()
                    && s.ignore.get().is_ok()
            }
            Command::Logs(l) => l.lines.get().is_ok(),
            _ => true,
        };
        if !ok {
            return Err("step contains invalid action arguments; nothing has been dispatched");
        }
        if let Some(guard) = &self.after.expect
            && (guard.text.trim().is_empty() || guard.timeout_ms > 600_000)
        {
            return Err("step expectation needs nonempty text and timeout at most 600000 ms");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepReply {
    pub success: bool,
    pub data: Value,
    pub error: Option<String>,
    pub code: Option<String>,
    pub warning: Option<String>,
}
impl crate::ReplyView for StepReply {
    fn ok(&self) -> bool {
        self.success
    }
    fn body(&self) -> &Value {
        &self.data
    }
    fn error_code(&self) -> Option<&str> {
        self.code.as_deref()
    }
}

impl StepReply {
    pub fn failed(code: &str, message: impl Into<String>) -> Self {
        Self {
            success: false,
            data: Value::Null,
            error: Some(message.into()),
            code: Some(code.into()),
            warning: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepOutcome {
    /// Explicit guard evidence, distinct from native action read-back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expectation: Option<Verification>,
    pub action: StepReply,
    pub receipt: Receipt,
    pub failure: Option<StepReply>,
    pub screen: Option<StepReply>,
    pub verification_code: Option<String>,
    pub observation_code: Option<String>,
    pub blocks_batch: bool,
}

/// The action already happened (or failed). The reducer can only ask for a
/// read, bounded by the caller's monotonic deadline. It cannot replay input.
pub enum StepRead<'a> {
    Wait(&'a TextGuard, u64),
    Screen(ObserveStep),
}

impl StepOutcome {
    pub fn before_dispatch(code: &str, message: &str) -> Self {
        Self {
            expectation: None,
            action: StepReply::failed(code, message),
            receipt: Receipt::NOT_DISPATCHED,
            failure: None,
            screen: None,
            verification_code: None,
            observation_code: None,
            blocks_batch: true,
        }
    }

    pub fn finish(
        command: &Command,
        after: &AfterStep,
        action: StepReply,
        deadline: Instant,
        mut read: impl FnMut(StepRead<'_>, Duration) -> StepReply,
    ) -> Self {
        let mut receipt = Self::action_receipt(command, &action);
        let mut incomplete = false;
        if let Some(complete) = Self::native_marker(command, &action) {
            if action.success && complete {
                receipt.verification = Verification::Confirmed;
            } else {
                receipt.add_verification(Verification::Unverified);
                incomplete = true;
            }
        }
        if !action.success && after.expect.is_some() {
            receipt.add_verification(Verification::Unverified);
        }
        let blocks_batch = incomplete
            || (!action.success
                && (receipt.dispatch == Dispatch::Unknown || after.expect.is_some()));
        let mut out = Self {
            expectation: None,
            action,
            receipt,
            blocks_batch,
            failure: None,
            screen: None,
            verification_code: None,
            observation_code: None,
        };
        if !out.action.success {
            return out;
        }
        let mut run_read = |op: StepRead<'_>, ms: Duration| -> StepReply {
            let budget = ms.min(deadline.saturating_duration_since(Instant::now()));
            if budget.is_zero() {
                return StepReply::failed("daemon_timeout", "no verification budget remains");
            }
            let r = read(op, budget);
            if Instant::now() > deadline && r.success {
                StepReply::failed(
                    "daemon_timeout",
                    "read returned after the operation deadline",
                )
            } else {
                r
            }
        };
        if let Some(expect) = &after.expect {
            let timeout_ms = expect.timeout_ms.min(
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u64,
            );
            let waited = run_read(
                StepRead::Wait(expect, timeout_ms),
                Duration::from_millis(timeout_ms.saturating_add(1000)),
            );
            let verdict = if waited.success && waited.data["waited"] != "text" {
                Verification::Unverified
            } else {
                Receipt::wait_result(Some(&waited))
            };
            // If the outer deadline shortened this wait, a timeout cannot
            // disprove the requested predicate over its full time window.
            if verdict == Verification::Unmet && timeout_ms < expect.timeout_ms {
                out.expectation = Some(Verification::Unverified);
                out.receipt.add_verification(Verification::Unverified);
                out.receipt.observation = Observation::Unavailable;
                out.verification_code = Some("step_expired".into());
                out.observation_code = Some("step_expired".into());
                out.failure = Some(StepReply::failed(
                    "step_expired",
                    "operation deadline preempted the requested guard; inspect the target without repeating the action",
                ));
                out.blocks_batch = true;
                return out;
            }
            out.expectation = Some(verdict);
            out.receipt.add_verification(verdict);
            if verdict != Verification::Confirmed {
                out.verification_code = waited.code.clone();
                let mut diagnostic = timeout_listing(&waited);
                if diagnostic.is_none() {
                    let screen =
                        run_read(StepRead::Screen(ObserveStep::Full), Duration::from_secs(1));
                    if screen.success {
                        diagnostic = screen.data["snapshot"].as_str().map(bounded_listing);
                    }
                    if diagnostic.is_none() {
                        out.observation_code =
                            Some(screen.code.unwrap_or_else(|| "no_usable_snapshot".into()));
                    }
                }
                out.receipt.observation = if diagnostic.is_some() {
                    Observation::Available
                } else {
                    Observation::Unavailable
                };
                let problem = match verdict {
                    Verification::Unmet => format!(
                        "{:?} {} within {} ms of the action",
                        expect.text,
                        if expect.gone {
                            "still shows"
                        } else {
                            "did not show"
                        },
                        timeout_ms
                    ),
                    _ => format!(
                        "could not verify whether {:?} was {} ({})",
                        expect.text,
                        if expect.gone { "hidden" } else { "visible" },
                        waited.code.as_deref().unwrap_or("no_usable_wait_reply")
                    ),
                };
                let observation = diagnostic.map_or_else(
                    || {
                        format!(
                            "screen snapshot unavailable ({})",
                            out.observation_code
                                .as_deref()
                                .unwrap_or("no_usable_snapshot")
                        )
                    },
                    |s| format!("the screen shows:\n{s}"),
                );
                let advice = match out.receipt.dispatch {
                    Dispatch::Accepted => {
                        "the action was already dispatched; inspect or wait without replaying it"
                    }
                    Dispatch::Unknown => "delivery is unknown; inspect before repeating the action",
                    _ => "inspect the current state before taking another action",
                };
                out.failure = Some(StepReply::failed(
                    "expectation_failed",
                    format!(
                        "after {}, {problem}; {advice}; {observation}",
                        command.action()
                    ),
                ));
                out.blocks_batch = true;
                return out;
            }
        }
        if after.observe != ObserveStep::None
            && (after.expect.is_some() || out.receipt.observation != Observation::Available)
        {
            let screen = run_read(StepRead::Screen(after.observe), Duration::from_secs(1));
            if screen.success && Receipt::has_snapshot(&screen) {
                out.receipt.observation = Observation::Available;
                out.screen = Some(screen);
            } else {
                out.receipt.observation = Observation::Unavailable;
                out.observation_code =
                    Some(screen.code.unwrap_or_else(|| "no_usable_snapshot".into()));
            }
        }
        out
    }
}

fn bounded_listing(text: &str) -> String {
    let end = text.floor_char_boundary(text.len().min(8192));
    let mut lines = text[..end].lines();
    let mut out = lines.by_ref().take(60).collect::<Vec<_>>().join("\n");
    if lines.next().is_some() || end < text.len() {
        out.push_str("\n(screen excerpt truncated)");
    }
    out
}

/// Prefer the timeout's registered refs rather than inspecting a different screen.
fn timeout_listing(wait: &StepReply) -> Option<String> {
    if wait.code.as_deref() != Some("wait_timeout") {
        return None;
    }
    if let Some(s) = wait.data["snapshot"].as_str() {
        return Some(bounded_listing(s));
    }
    const SEP: &str = "; the screen now shows revision ";
    let e = wait.error.as_deref()?;
    let start = e.lines().next()?.rfind(SEP)? + SEP.len();
    let evidence = &e[start..];
    let (revision, header) = evidence.lines().next()?.split_once(", ")?;
    revision.parse::<u64>().ok()?;
    (header.contains(" windows, ") && header.ends_with(':'))
        .then(|| bounded_listing(&format!("revision {evidence}")))
}

impl StepOutcome {
    pub fn disconnected(&self) -> bool {
        self.action.code.as_deref() == Some("disconnected")
            || self.failure.as_ref().and_then(|r| r.code.as_deref()) == Some("disconnected")
            || self.screen.as_ref().and_then(|r| r.code.as_deref()) == Some("disconnected")
            || self.verification_code.as_deref() == Some("disconnected")
            || self.observation_code.as_deref() == Some("disconnected")
    }
    /// Location and clipboard *writes* are inputs, but a clipboard read is not.
    pub fn action_receipt(command: &Command, action: &StepReply) -> Receipt {
        let mut receipt = Receipt::from_reply(command.action(), action);
        let acknowledged = match command {
            Command::Clipboard(c) if c.text.is_some() => Some(action.data["action"] == "set"),
            Command::Location(_) => {
                Some(action.data["latitude"].is_number() && action.data["longitude"].is_number())
            }
            _ => None,
        };
        if let Some(ack) = acknowledged {
            receipt.dispatch = match action.data["dispatched"].as_str() {
                Some("no") => Dispatch::NotDispatched,
                Some("yes") => Dispatch::Accepted,
                _ if action.success && ack => Dispatch::Accepted,
                _ => Dispatch::Unknown,
            };
        }
        receipt
    }

    /// Native waits produce evidence in the action, not in the after-step guard.
    fn native_marker(command: &Command, action: &StepReply) -> Option<bool> {
        let data = &action.data;
        match command {
            Command::Open(o) if o.wait => {
                Some(data["firstTreeMs"].as_f64().is_some_and(|ms| ms >= 0.0))
            }
            Command::Link(l) if l.wait_for.is_some() => Some(
                data["destinationMatched"] == true
                    && data["linked"].as_str() == Some(l.url.as_str()),
            ),
            Command::Link(l) if l.expect_noop => Some(data["noop"] == true),
            Command::Click(c) if !c.wait_response.is_none() || c.expect_transient.is_some() => {
                Some(
                    (c.wait_response.is_none()
                        || data["responseMs"].as_f64().is_some_and(|ms| ms >= 0.0))
                        && (c.expect_transient.is_none() || data["transientVerified"] == true),
                )
            }
            _ => None,
        }
    }

    /// A peer's claimed verification must agree with the requested guard and
    /// the actual native postcondition fields, never just an ACK.
    pub fn check_evidence(&mut self, command: &Command, after: &AfterStep) {
        if !self.action.success || self.failure.is_some() {
            return;
        }
        let bad_expect = after.expect.is_some()
            && (self.expectation != Some(Verification::Confirmed)
                || matches!(
                    self.receipt.verification,
                    Verification::NotRequested | Verification::Unmet
                ));
        let bad_native = Self::native_marker(command, &self.action) == Some(false);
        if bad_expect || bad_native {
            self.failure = Some(StepReply::failed(
                "invalid_step_receipt",
                "missing requested guard evidence; inspect the screen, do not replay",
            ));
            self.receipt.add_verification(Verification::Unverified);
            if bad_expect {
                self.expectation = Some(Verification::Unverified);
            }
            self.verification_code = Some("invalid_step_receipt".into());
            self.blocks_batch = true;
        }
    }

    /// Later screens, CLI/MCP diagnostics and per-step metadata can echo a secret.
    pub fn redact(&mut self, secret: &str) {
        if secret.is_empty() {
            return;
        }
        let mask = Secret::new(secret);
        for r in std::iter::once(&mut self.action)
            .chain(self.failure.iter_mut())
            .chain(self.screen.iter_mut())
        {
            r.redact_with(&mask);
        }
        for s in [&mut self.verification_code, &mut self.observation_code]
            .into_iter()
            .flatten()
        {
            if !crate::batch_scope_error(s) {
                mask.text(s);
            }
        }
    }
}

const MASK: &str = "••••••";
/// The display forms the tool itself emits: plain text, debug-quoted text,
/// listings containing JSON strings, and one further level of JSON encoding.
struct Secret(Vec<String>);
impl Secret {
    fn new(secret: &str) -> Self {
        fn inner(s: String) -> String {
            s[1..s.len() - 1].to_owned()
        }
        let mut forms = vec![
            secret.to_owned(),
            inner(format!("{secret:?}")),
            inner(serde_json::to_string(secret).expect("string serializes")),
        ];
        for value in forms.clone() {
            forms.push(inner(
                serde_json::to_string(&value).expect("string serializes"),
            ));
        }
        forms.retain(|s| !s.is_empty());
        forms.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        forms.dedup();
        Self(forms)
    }
    fn text(&self, text: &mut String) {
        for pattern in &self.0 {
            if text.contains(pattern) {
                *text = text.replace(pattern, MASK);
            }
        }
    }
    fn value(&self, value: &mut Value) {
        match value {
            Value::String(s) => self.text(s),
            Value::Array(a) => a.iter_mut().for_each(|v| self.value(v)),
            Value::Object(m) => {
                if m.keys().any(|k| self.0.iter().any(|p| k.contains(p))) {
                    for (mut k, mut v) in std::mem::take(m) {
                        self.text(&mut k);
                        self.value(&mut v);
                        m.insert(k, v);
                    }
                } else {
                    m.values_mut().for_each(|v| self.value(v));
                }
            }
            _ => (),
        }
    }
}
pub fn redact_text(text: &mut String, secret: &str) {
    if !secret.is_empty() {
        Secret::new(secret).text(text);
    }
}
/// A fixed protocol scope code (e.g. disconnected) controls whether a worker
/// detaches. A coincidental substring match is not user-provided text.
pub fn redact_code(code: &mut String, secret: &str) {
    if !crate::batch_scope_error(code) {
        redact_text(code, secret);
    }
}
impl StepReply {
    pub fn redact(&mut self, secret: &str) {
        if !secret.is_empty() {
            self.redact_with(&Secret::new(secret));
        }
    }
    fn redact_with(&mut self, mask: &Secret) {
        mask.value(&mut self.data);
        if let Some(code) = &mut self.code
            && !crate::batch_scope_error(code)
        {
            mask.text(code);
        }
        for t in [&mut self.error, &mut self.warning].into_iter().flatten() {
            mask.text(t);
        }
    }
}

/// Shared by the wire preflight and actual device handler.
pub fn location_coordinates(text: &str) -> Option<(f64, f64)> {
    let (lat, lon) = text.split_once(',')?;
    let lat: f64 = lat.trim().parse().ok()?;
    let lon: f64 = lon.trim().parse().ok()?;
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
}

pub fn valid_step_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        && !rest.is_empty()
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub fn redact_value(v: &mut Value, secret: &str) {
    if !secret.is_empty() {
        Secret::new(secret).value(v);
    }
}
