//! Run a single action and its guarded reads under the same worker reservation.
use super::{Attached, Call, Failure, Outcome, Success, code, target_command, view};
use serde_json::{Value, json};
use std::time::Instant;
use wire::{Command, ObserveStep, StepOutcome, StepRead, StepReply, StepSpec};

pub(super) fn into_reply(out: Outcome) -> StepReply {
    match out {
        Ok(success) => {
            let data = match success.written {
                Some(raw) => match serde_json::from_str(&raw) {
                    Ok(v) => v,
                    Err(_) => {
                        return StepReply::failed(
                            code::INTERNAL,
                            "invalid encoded action data; inspect before repeating",
                        );
                    }
                },
                None => success.data,
            };
            StepReply {
                success: true,
                data,
                error: None,
                code: None,
                warning: success.warning,
            }
        }
        Err(error) => StepReply {
            success: false,
            data: error.data.unwrap_or(Value::Null),
            error: Some(error.message),
            code: Some(error.code),
            warning: None,
        },
    }
}

pub(super) fn pack(result: StepOutcome) -> Outcome {
    if result.disconnected() {
        Err(Failure::new(
            code::DISCONNECTED,
            "the target disconnected during the step",
        )
        .with_data(json!({"stepResultV1":result})))
    } else {
        let step = serde_json::to_string(&result)
            .map_err(|_| Failure::internal("could not encode step outcome"))?;
        Ok(Success::written(format!(r#"{{"stepResultV1":{step}}}"#)))
    }
}

pub(super) fn run(
    target: &mut Attached,
    call: &Call,
    spec: &StepSpec,
    deadline: Instant,
) -> StepOutcome {
    if let Err(message) = spec.validate() {
        return StepOutcome::before_dispatch(code::INVALID_ARGUMENT, message);
    }
    let deadline = deadline.min(spec.after.deadline());
    if Instant::now() >= deadline {
        return StepOutcome::before_dispatch("daemon_timeout", "step expired before dispatch");
    }
    let owns = || call.lease.as_ref().is_none_or(|w| w.strong_count() != 0);
    if !owns() {
        return StepOutcome::before_dispatch(
            "step_scope_lost",
            "target claim changed before dispatch",
        );
    }
    // Observe queued resync/disconnect events before establishing the generation.
    if let Err(e) = target.mirror.batch_ready() {
        return StepOutcome::before_dispatch(e.code(), &e.to_string());
    }
    target
        .mirror
        .step_input_scope(Some((deadline, call.lease.clone())));
    if let Err(e) = target.mirror.step_dispatch_fence() {
        target.mirror.step_input_scope(None);
        return StepOutcome::before_dispatch(e.code(), &e.to_string());
    }
    let generation = target.mirror.checkpoint_generation();
    let action = into_reply(target_command(target, call, &spec.command));
    let mut result = StepOutcome::finish(
        &spec.command,
        &spec.after,
        action,
        deadline,
        |read, budget| {
            if let Err(e) = target.mirror.step_dispatch_fence() {
                return StepReply::failed(e.code(), e.to_string());
            }
            if !owns() || target.mirror.checkpoint_generation() != generation {
                return StepReply::failed(
                    "step_scope_lost",
                    "cannot verify against a changed target claim",
                );
            }
            let start = Instant::now();
            let result = match read {
                StepRead::Wait(expect, timeout_ms) => view::wait(
                    target,
                    call,
                    &wire::Wait {
                        text: Some(expect.text.clone()),
                        state: if expect.gone { "hidden" } else { "visible" }.into(),
                        timeout: Some(timeout_ms).into(),
                        ..Default::default()
                    },
                ),
                StepRead::Screen(kind) => view::snapshot(
                    target,
                    call,
                    &wire::Snapshot {
                        interactive: true,
                        delta: kind == ObserveStep::Delta,
                        ..Default::default()
                    },
                ),
            };
            let read = into_reply(result);
            if read.code.as_deref() != Some(code::DISCONNECTED)
                && let Err(e) = target.mirror.step_dispatch_fence()
            {
                return StepReply::failed(e.code(), e.to_string());
            }
            if read.code.as_deref() != Some(code::DISCONNECTED)
                && (!owns() || target.mirror.checkpoint_generation() != generation)
            {
                return StepReply::failed(
                    "step_scope_lost",
                    "claim or target generation changed while verifying",
                );
            }
            if read.success && start.elapsed() > budget {
                StepReply::failed(
                    "daemon_timeout",
                    "verification read returned after its time budget",
                )
            } else {
                read
            }
        },
    );
    let scoped = target.mirror.step_dispatch_fence();
    target.mirror.step_input_scope(None);
    if let Err(e) = scoped {
        result.blocks_batch = true;
        // Preserve the actual action and its acknowledgement, never the purported
        // evidence from a changed attachment or a deadline which expired mid-read.
        if spec.after.expect.is_some() {
            result.expectation = Some(wire::Verification::Unverified);
            result.verification_code = Some(e.code().to_owned());
            result.receipt.verification = wire::Verification::Unverified;
        } else if result.receipt.verification != wire::Verification::NotRequested {
            result.receipt.verification = wire::Verification::Unverified;
        }
        if result.receipt.observation != wire::Observation::NotRequested {
            result.receipt.observation = wire::Observation::Unavailable;
            result.screen = None;
            result.observation_code = Some(e.code().to_owned());
        }
        if result.action.success {
            result.failure = Some(StepReply::failed(e.code(), e.to_string()));
        }
    }
    if matches!(
        result.action.code.as_deref(),
        Some("step_expired" | "step_scope_lost")
    ) || result.observation_code.as_deref() == Some("step_scope_lost")
    {
        result.blocks_batch = true;
    }
    let secret = match spec.command.as_ref() {
        Command::Fill(x) if x.secret => x.text.as_deref(),
        Command::Type(x) if x.secret => x.text.as_deref(),
        _ => None,
    };
    if let Some(secret) = secret {
        result.redact(secret);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::{
        AppControl, AttachOptions, Driver, DriverError, InputSession, Launch, Launched,
    };
    use crate::fake::FakeDriver;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct Reassign(Option<Arc<()>>);
    impl InputSession for Reassign {
        fn start(&mut self) -> Result<(), DriverError> {
            self.0.take();
            Ok(())
        }
        fn active(&mut self) -> bool {
            true
        }
    }
    struct NoDeviceInput;
    impl AppControl for NoDeviceInput {
        fn launch(&mut self, _: &str, _: &Launch, _: Instant) -> Result<Launched, DriverError> {
            panic!("launch after lost lease")
        }
        fn open_url(&mut self, _: &str, _: Option<&str>, _: Instant) -> Result<(), DriverError> {
            panic!("link after lost lease")
        }
        fn terminate(&mut self, _: &str) -> Result<(), DriverError> {
            panic!("unexpected termination")
        }
    }
    #[test]
    fn direct_driver_dispatch_is_fenced_after_starting_its_input_session() {
        for command in [
            json!({"action":"open","app":"dev.mobipilot.fixture.expo"}),
            json!({"action":"link","url":"fixture://test"}),
        ] {
            let driver = FakeDriver::parse("android").unwrap();
            let info = driver.discover().unwrap().remove(0);
            let att = driver.attach(&info, &AttachOptions::default()).unwrap();
            let mut target = Attached::new(&info, att, &Arc::new(Mutex::default()));
            let owner = Arc::new(());
            let call = Call {
                session: "fixture".into(),
                lease: Some(Arc::downgrade(&owner)),
                default_timeout: Default::default(),
            };
            target.input_session = Some(Box::new(Reassign(Some(owner))));
            target.apps = Box::new(NoDeviceInput);
            let spec = serde_json::from_value(json!({"command":command})).unwrap();
            let result = run(
                &mut target,
                &call,
                &spec,
                Instant::now() + Duration::from_secs(3),
            );
            assert_eq!(
                result.action.code.as_deref(),
                Some("step_scope_lost"),
                "{result:?}"
            );
            assert!(result.blocks_batch);
        }
    }
}
