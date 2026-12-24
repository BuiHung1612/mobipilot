//! Single-step transport compatibility: no read or mutation can be replayed here.
use crate::client::Reply;
use wire::{AfterStep, Command, Dispatch, Observation, StepOutcome, StepReply, Verification};

/// Keep the public wire verb for optional observation only. Explicit guards
/// require an action name an older daemon will *reject*, not an ignorable field.
pub fn request(mut request: wire::Request, after: &AfterStep) -> wire::Request {
    if !after.requested() {
        return request;
    }
    if after.expect.is_some() {
        request.command = Command::VerifiedStep(wire::StepSpec {
            command: Box::new(request.command),
            after: after.clone(),
        });
    } else {
        request.after_step = Some(after.clone());
    }
    // Bound queue + attach + execution to *this* call. The deadline is set
    // before connecting/spawning: a late-running daemon must not submit input
    // after the caller's socket timeout. It uses the actual transport budget.
    let budget =
        crate::client::typed_timeout(&request).saturating_sub(std::time::Duration::from_secs(1));
    let by = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_add(budget)
        .as_millis()
        .min(u64::MAX.into()) as u64;
    let policy = match &mut request.command {
        Command::VerifiedStep(spec) => Some(&mut spec.after),
        _ => request.after_step.as_mut(),
    };
    if let Some(p) = policy {
        p.not_after_ms = Some(p.not_after_ms.map_or(by, |existing| existing.min(by)));
    }
    request
}

pub fn finish_received(command: &Command, after: &AfterStep, reply: Reply) -> StepOutcome {
    let mut action: StepReply = reply.into();
    if let Some(packed) = action.data.get_mut("stepResultV1") {
        return match serde_json::from_value::<StepOutcome>(packed.take()) {
            Ok(mut out) => {
                if !action.success
                    && (action.code.as_deref() != Some("disconnected") || !out.disconnected())
                {
                    return unconfirmed(
                        command,
                        "invalid_step_receipt",
                        "the envelope contradicted its step receipt; inspect the screen, do not replay",
                    );
                }
                out.check_evidence(command, after);
                if let Some(warning) = action.warning.take() {
                    let w = &mut out.failure.as_mut().unwrap_or(&mut out.action).warning;
                    *w = Some(w.take().map_or_else(
                        || warning.clone(),
                        |original| format!("{original}; {warning}"),
                    ));
                }
                out
            }
            Err(_) => unconfirmed(
                command,
                "invalid_step_receipt",
                "could not decode the daemon's step receipt; inspect the screen, do not replay",
            ),
        };
    }
    if after.expect.is_some() {
        if !action.success
            && action.data.is_null()
            && action.code.as_deref() == Some("unknown_action")
            && action.error.as_deref()
                == Some("unknown action \"verified_step\"; run mobipilot --help for the commands")
        {
            let mut stopped = StepOutcome::before_dispatch(
                "guard_unsupported",
                "this daemon cannot verify the action on its target; upgrade it before retrying. Nothing was dispatched",
            );
            stopped.receipt.verification = Verification::Unverified;
            return stopped;
        }
        // No trustworthy integrated receipt. Never infer success from a later
        // attachment, or retry a possibly delivered request on an old daemon.
        let code = action.code.as_deref().unwrap_or("invalid_step_receipt");
        return unconfirmed(command,code,action.error.as_deref().unwrap_or("expected a verified receipt but received an ordinary reply; do not repeat the input"));
    }
    let mut out = StepOutcome::finish(
        command,
        &AfterStep::default(),
        action,
        std::time::Instant::now(),
        |_, _| unreachable!("no guard or observation requested"),
    );
    out.check_evidence(command, after);
    if out.action.success && after.requested() && out.receipt.observation != Observation::Available
    {
        out.receipt.observation = Observation::Unavailable;
        out.observation_code = Some("observation_unsupported".into());
    }
    out
}

fn unconfirmed(command: &Command, code: &str, message: &str) -> StepOutcome {
    let action = StepReply::failed(code, message);
    let mut receipt = StepOutcome::action_receipt(command, &action);
    receipt.add_verification(Verification::Unverified);
    if receipt.dispatch != Dispatch::NotDispatched {
        receipt.dispatch = Dispatch::Unknown;
    }
    StepOutcome {
        expectation: None,
        action,
        receipt,
        failure: None,
        screen: None,
        verification_code: Some(code.into()),
        observation_code: None,
        blocks_batch: true,
    }
}
