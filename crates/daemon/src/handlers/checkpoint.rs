//! An opt-in, bounded observation and rechecked tap on a single target worker.
//! No free-form query, coordinate fallback, recursive branch, or input retry.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mirror::backend::Owner;
use mirror::{Action, Element, Role, Snapshot, SnapshotOptions, Target};
use protocol::snapshot::WindowType;
use serde_json::{Value, json};
use wire::{Checkpoint, CheckpointCase, checkpoint_identifier};

use super::{Call, aim, origin};
use crate::wire::{Failure, Success, code};
use crate::worker::{Attached, Outcome};

const POLL: Duration = Duration::from_millis(30);

#[derive(Default)]
struct Evidence {
    trigger: Delivery,
    recovery: Delivery,
    revision: Option<u64>,
    generation: Option<u64>,
}

#[derive(Clone, Copy, Default)]
enum Delivery {
    #[default]
    NotDispatched,
    Unknown,
    Rejected,
    Accepted,
}

impl Delivery {
    fn name(self) -> &'static str {
        match self {
            Self::NotDispatched => "not_dispatched",
            Self::Unknown => "unknown",
            Self::Rejected => "rejected",
            Self::Accepted => "accepted",
        }
    }
}

impl Evidence {
    fn data(&self, case: Option<&CheckpointCase>, verification: &str) -> Value {
        let dispatch = if matches!(self.trigger, Delivery::Unknown)
            || matches!(self.recovery, Delivery::Unknown)
        {
            "unknown"
        } else if matches!(self.trigger, Delivery::Accepted)
            || matches!(self.recovery, Delivery::Accepted)
        {
            "accepted"
        } else if matches!(self.trigger, Delivery::Rejected) {
            "rejected"
        } else {
            "not_dispatched"
        };
        json!({
            "outcome": case.map(|case| &case.name),
            "marker": case.map(|case| &case.selector),
            "verdict": case.map_or(wire::CheckpointVerdict::NeedsAgent, |case| case.verdict),
            "revision": self.revision,
            "recovered": matches!(self.recovery, Delivery::Accepted) && case.is_some_and(|case| case.verdict == wire::CheckpointVerdict::Pass),
            "triggerDispatch": self.trigger.name(),
            "recoveryDispatch": self.recovery.name(),
            "receipt": {
                "dispatch": dispatch,
                "observation": if case.is_some() { "available" } else { "unavailable" },
                "verification": verification
            }
        })
    }

    fn failed(&self, mut failure: Failure) -> Failure {
        // The common action fence and this checkpoint enforce the same cutoff.
        // Preserve the public checkpoint code regardless of which poll observes it first.
        if matches!(failure.code.as_str(), "step_expired" | "deadline_exceeded") {
            failure.code = "checkpoint_timeout".into();
            failure.message = "checkpoint deadline expired; no further input was sent".into();
        }
        let verification = if matches!(
            failure.code.as_str(),
            "checkpoint_timeout"
                | "checkpoint_ambiguous"
                | "checkpoint_stale"
                | "checkpoint_blocked"
                | code::NOT_IN_FRONT
        ) {
            "unmet"
        } else {
            "unverified"
        };
        failure.data = Some(self.data(None, verification));
        failure
    }
}

fn current(
    target: &mut Attached,
    args: &Checkpoint,
    evidence: &mut Evidence,
) -> Result<Snapshot, Failure> {
    // Do not use catch_up(): it can wait a system window away. A checkpoint
    // must stop instead when the app being observed loses the foreground.
    let screen = target.mirror.snapshot(&SnapshotOptions::full())?;
    let generation = target.mirror.checkpoint_generation();
    if evidence
        .generation
        .is_some_and(|before| before != generation)
    {
        return Err(Failure::new(
            "checkpoint_stale",
            "checkpoint UI generation changed; inspect the current foreground before continuing",
        ));
    }
    evidence.generation = Some(generation);
    if screen.foreground != Owner::Target || origin(&screen) != args.app {
        return Err(Failure::new(
            code::NOT_IN_FRONT,
            "checkpoint's expected app is not in the foreground",
        ));
    }
    evidence.revision = Some(screen.revision);
    if target.mirror.front_modal().is_some() {
        return Err(Failure::new(
            "checkpoint_blocked",
            "checkpoint stopped on a modal",
        ));
    }
    if screen.verdict.degraded {
        // Duplicate named elements can be a reported degradation. Keep the
        // more precise reason without accepting any match on this tree.
        named(target, &screen, args, true)?;
        for selector in args
            .trigger
            .iter()
            .chain(args.recovery.iter().map(|r| &r.selector))
        {
            matching(target, &screen, &args.app, selector, true)?;
        }
        return Err(Failure::new(
            "checkpoint_blocked",
            "checkpoint stopped on a degraded UI tree",
        ));
    }
    Ok(screen)
}

fn belongs(screen: &Snapshot, element: &Element, app: &str) -> bool {
    screen.window(element.window).is_some_and(|window| {
        window.owner == Owner::Target
            && window.kind == WindowType::APPLICATION
            && window.package.as_deref() == Some(app)
    })
}

fn matching<'a>(
    target: &Attached,
    screen: &'a Snapshot,
    app: &str,
    selector: &str,
    visible: bool,
) -> Result<Option<&'a Element>, Failure> {
    let id = checkpoint_identifier(selector).expect("checkpoint validated");
    let mut found = screen.elements.iter().filter(|element| {
        belongs(screen, element, app)
            && element.identifier.as_deref() == Some(id)
            && (!visible || aim::in_view(target, element))
    });
    let first = found.next();
    if first.is_some() && found.next().is_some() {
        return Err(Failure::new(
            "checkpoint_ambiguous",
            "checkpoint selector matches multiple elements",
        ));
    }
    Ok(first)
}

fn named<'a>(
    target: &Attached,
    screen: &Snapshot,
    args: &'a Checkpoint,
    visible: bool,
) -> Result<Option<&'a CheckpointCase>, Failure> {
    let mut found = None;
    for case in &args.cases {
        if matching(target, screen, &args.app, &case.selector, visible)?.is_some()
            && found.replace(case).is_some()
        {
            return Err(Failure::new(
                "checkpoint_ambiguous",
                "multiple checkpoint cases are present in the same tree",
            ));
        }
    }
    Ok(found)
}

fn tap(
    target: &mut Attached,
    screen: &Snapshot,
    app: &str,
    selector: &str,
    deadline: Instant,
    delivery: &mut Delivery,
) -> Result<(), Failure> {
    let element = matching(target, screen, app, selector, true)?
        .filter(|element| element.enabled && element.actionable && element.role == Role::Button)
        .ok_or_else(|| {
            Failure::new(
                "checkpoint_blocked",
                "checkpoint requires one visible, enabled, actionable button",
            )
        })?;
    let reference = element
        .reference
        .ok_or_else(|| Failure::new("checkpoint_blocked", "checkpoint button has no live ref"))?;
    // Invalidation after taking the witness aborts; no selector or point
    // fallback can retarget an observation-dependent tap.
    *delivery = Delivery::Unknown;
    match target.mirror.act_at_revision(
        &Action::Tap {
            target: Target::Ref(reference),
            hold: None,
        },
        screen.revision,
        deadline,
        app,
    )? {
        Some(outcome) if outcome.accepted => {
            *delivery = Delivery::Accepted;
            Ok(())
        }
        Some(_) => {
            *delivery = Delivery::Rejected;
            Err(Failure::new(
                "input_rejected",
                "checkpoint tap was rejected",
            ))
        }
        None => {
            *delivery = Delivery::NotDispatched;
            Err(Failure::new(
                "checkpoint_stale",
                "checkpoint tree changed or its budget expired before dispatch",
            ))
        }
    }
}

/// Resolve the caller's cutoff before target queuing/attach. Clamp to the
/// declared budget and retain a monotonic instant for all worker checks.
pub(super) fn deadline(args: &Checkpoint) -> Result<Instant, Failure> {
    let not_after = args.not_after_ms.ok_or_else(|| {
        Failure::new(
            code::INVALID_ARGUMENT,
            "checkpoint's caller deadline is missing",
        )
    })?;
    let wall_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let remaining = u128::from(not_after).saturating_sub(wall_ms);
    Ok(Instant::now() + Duration::from_millis(remaining.min(u128::from(args.timeout)) as u64))
}

fn within(deadline: Instant) -> Result<(), Failure> {
    if Instant::now() >= deadline {
        return Err(Failure::new(
            "checkpoint_timeout",
            "no unique checkpoint outcome was verified before the deadline",
        ));
    }
    Ok(())
}

fn inner<'a>(
    target: &mut Attached,
    args: &'a Checkpoint,
    evidence: &mut Evidence,
    deadline: Instant,
) -> Result<&'a CheckpointCase, Failure> {
    within(deadline)?;
    if args.trigger.is_some() {
        target.mirror.checkpoint_refresh()?;
    }
    let mut screen = current(target, args, evidence)?;
    within(deadline)?;
    let mut trigger_revision = None;
    if let Some(trigger) = &args.trigger {
        // A case left over from a previous operation is never a witness for
        // this input, even if an unrelated UI event increments the revision.
        if named(target, &screen, args, false)?.is_some() {
            return Err(Failure::new(
                "checkpoint_stale",
                "an outcome marker was already present before the trigger; nothing was tapped",
            ));
        }
        trigger_revision = Some(screen.revision);
        tap(
            target,
            &screen,
            &args.app,
            trigger,
            deadline,
            &mut evidence.trigger,
        )?;
        screen = current(target, args, evidence)?;
    }
    let mut recovered_case = None;
    loop {
        within(deadline)?;
        let observed = named(target, &screen, args, true)?;
        if let Some(case) = observed.filter(|case| {
            trigger_revision.is_none_or(|before| before != screen.revision)
                && recovered_case.is_none_or(|name| name != case.name)
        }) {
            // Discovery can use the cached mirror. A candidate verdict or
            // mutating branch must survive a new full read for this decision.
            target.mirror.checkpoint_refresh()?;
            let verified = current(target, args, evidence)?;
            within(deadline)?;
            if named(target, &verified, args, true)?.is_none_or(|actual| actual.name != case.name) {
                return Err(Failure::new(
                    "checkpoint_stale",
                    "the checkpoint marker changed during its confirming read",
                ));
            }
            if let Some(recovery) = args
                .recovery
                .as_ref()
                .filter(|recovery| recovered_case.is_none() && recovery.on == case.name)
            {
                tap(
                    target,
                    &verified,
                    &args.app,
                    &recovery.selector,
                    deadline,
                    &mut evidence.recovery,
                )?;
                recovered_case = Some(case.name.as_str());
            } else {
                return Ok(case);
            }
        }
        // The previously seen retryable error may remain during loading.
        // Never recover twice; a remaining marker cannot be a pass.
        let now = Instant::now();
        within(deadline)?;
        target.mirror.run_until((now + POLL).min(deadline))?;
        screen = current(target, args, evidence)?;
    }
}

pub(super) fn run(
    target: &mut Attached,
    call: &Call,
    args: &Checkpoint,
    deadline: Instant,
) -> Outcome {
    args.validate()
        .map_err(|message| Failure::new(code::INVALID_ARGUMENT, message))?;
    let mut evidence = Evidence::default();
    // Preserve the session's last-input bookkeeping, while the richer
    // checkpoint receipt supersedes the legacy single-action dispatch field.
    target
        .mirror
        .step_input_scope(Some((deadline, call.lease.clone())));
    let outcome = super::noting_input(
        target,
        call,
        args.trigger.as_ref().map(|_| "checkpoint"),
        |target, _| match inner(target, args, &mut evidence, deadline) {
            Ok(case) => {
                super::batch::ready(target, call, &mut evidence.generation, deadline)
                    .map_err(|f| evidence.failed(f))?;
                Ok(Success::new(evidence.data(Some(case), "confirmed")))
            }
            Err(failure) => Err(evidence.failed(failure)),
        },
    )
    .map_err(|mut failure| {
        if let Some(data) = failure.data.as_mut().and_then(Value::as_object_mut) {
            data.remove("dispatched");
        }
        failure
    });
    target.mirror.step_input_scope(None);
    outcome
}
