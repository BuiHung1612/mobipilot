//! Plans are submitted once, queued once, and keep one worker for their lifetime.
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::{Call, checkpoint, on_target, step, view};
use crate::server::Daemon;
use crate::wire::{Failure, Request, Success, code};
use crate::worker::{Attached, Outcome};
use wire::{Batch, BatchOutcome, BatchStop, Command, Observation, StepReply};

pub(super) fn handle(daemon: &Daemon, request: &Request, plan: &Batch) -> Outcome {
    plan.validate()
        .map_err(|e| Failure::new(code::INVALID_ARGUMENT, e))?;
    if plan.checkpoint.is_some()
        && (request.device.as_deref().is_none_or(str::is_empty) || request.force)
    {
        return Err(Failure::new(
            code::INVALID_ARGUMENT,
            "checkpoint needs one explicit device and cannot take over a claim",
        ));
    }
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let left = u128::from(plan.not_after_ms)
        .saturating_sub(wall)
        .min(u128::from(plan.budget_ms)) as u64;
    let deadline = Instant::now() + Duration::from_millis(left);
    let plan = plan.clone();
    on_target(daemon, request, move |target, call| {
        run(target, call, &plan, deadline)
    })
    .map(|(s, _)| s)
}

pub(super) fn ready(
    target: &mut Attached,
    call: &Call,
    generation: &mut Option<u64>,
    deadline: Instant,
) -> Result<(), Failure> {
    if call
        .lease
        .as_ref()
        .is_some_and(|watch| watch.strong_count() == 0)
    {
        return Err(Failure::new(
            "batch_scope_lost",
            "batch stopped: its target is no longer claimed by this session",
        ));
    }
    if Instant::now() >= deadline {
        return Err(Failure::new(
            code::DEADLINE_EXCEEDED,
            "batch deadline expired; no further input was sent",
        ));
    }
    let current = target.mirror.batch_ready()?;
    if call
        .lease
        .as_ref()
        .is_some_and(|watch| watch.strong_count() == 0)
    {
        return Err(Failure::new(
            "batch_scope_lost",
            "batch stopped: its target is no longer claimed by this session",
        ));
    }
    if generation
        .replace(current)
        .is_some_and(|prior| prior != current)
    {
        return Err(Failure::new(
            "batch_stale",
            "batch attachment or UI generation changed; inspect the screen before continuing",
        ));
    }
    if Instant::now() >= deadline {
        return Err(Failure::new(
            code::DEADLINE_EXCEEDED,
            "batch deadline expired during observation; no further input was sent",
        ));
    }
    Ok(())
}

fn stop(f: Failure) -> BatchStop {
    BatchStop {
        code: f.code,
        message: f.message,
    }
}

fn secret(command: &Command) -> Option<&str> {
    match command {
        Command::Type(a) if a.secret => a.text.as_deref(),
        Command::Fill(a) if a.secret => a.text.as_deref(),
        _ => None,
    }
    .filter(|s| !s.is_empty())
}

fn redact(reply: &mut StepReply, secrets: &[&str]) {
    for &s in secrets {
        reply.redact(s);
    }
}

fn run(target: &mut Attached, call: &Call, plan: &Batch, deadline: Instant) -> Outcome {
    let mut out = BatchOutcome::default();
    let mut generation = None;
    let mut secrets = Vec::new();
    let mut disconnected = false;
    for spec in &plan.steps {
        if let Err(f) = ready(target, call, &mut generation, deadline) {
            disconnected |= f.code == code::DISCONNECTED;
            out.stop = Some(stop(f));
            break;
        }
        let started = Instant::now();
        let mut s = step::run(target, call, spec, deadline);
        if let Some(value) = secret(&spec.command) {
            secrets.push(value);
        }
        // Decide control flow from the original codes before redacting user text.
        for c in [
            s.action.code.as_deref(),
            s.verification_code.as_deref(),
            s.observation_code.as_deref(),
            s.failure.as_ref().and_then(|f| f.code.as_deref()),
            s.screen.as_ref().and_then(|f| f.code.as_deref()),
        ]
        .into_iter()
        .flatten()
        {
            disconnected |= c == code::DISCONNECTED;
            s.blocks_batch |= wire::batch_scope_error(c);
        }
        for &secret in &secrets {
            s.redact(secret);
        }
        let block = s.blocks_batch || (plan.bail && (!s.action.success || s.failure.is_some()));
        out.elapsed_us
            .push(started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64);
        out.steps.push(s);
        if block {
            break;
        }
    }
    let can_continue = out.stop.is_none()
        && out.steps.len() == plan.steps.len()
        && !out
            .steps
            .iter()
            .any(|s| s.blocks_batch || (plan.bail && (!s.action.success || s.failure.is_some())));
    if can_continue && let Some(c) = &plan.checkpoint {
        let at = deadline.min(Instant::now() + Duration::from_millis(c.timeout));
        let ans = ready(target, call, &mut generation, at)
            .and_then(|()| checkpoint::run(target, call, c, at));
        let mut r = step::into_reply(ans);
        disconnected |= r.code.as_deref() == Some(code::DISCONNECTED);
        redact(&mut r, &secrets);
        out.checkpoint = Some(r);
    } else if can_continue
        && plan.checkpoint.is_none()
        && plan.final_observation
        && !disconnected
        && out.stop.is_none()
        && let Some(last) = out.steps.last()
        && last.receipt.dispatch != wire::Dispatch::Unknown
        && !last.blocks_batch
        && last.receipt.observation == Observation::NotRequested
        && let Some(spec) = plan.steps.get(out.steps.len() - 1)
        && matches!(
            &*spec.command,
            Command::Open(_)
                | Command::Link(_)
                | Command::Click(_)
                | Command::Fill(_)
                | Command::Type(_)
                | Command::Press(_)
                | Command::Scroll(_)
                | Command::Swipe(_)
                | Command::Location(_)
                | Command::Clipboard(_)
        )
    {
        let ans = ready(target, call, &mut generation, deadline).and_then(|()| {
            let screen = view::snapshot(
                target,
                call,
                &wire::Snapshot {
                    interactive: true,
                    delta: true,
                    ..Default::default()
                },
            )?;
            ready(target, call, &mut generation, deadline)?;
            Ok(screen)
        });
        let mut r = step::into_reply(ans);
        disconnected |= r.code.as_deref() == Some(code::DISCONNECTED);
        redact(&mut r, &secrets);
        out.final_screen = Some(r);
    }
    let encoding_error = |_| Failure::internal("could not encode batch outcome");
    // The worker detaches an unhealthy backend on a disconnect error. Keep the
    // partial receipts on that error: a following call attaches afresh, never
    // as a continuation of this plan.
    if disconnected {
        Err(Failure::new(
            code::DISCONNECTED,
            "batch target disconnected; inspect partial receipts",
        )
        .with_data(serde_json::to_value(out).map_err(encoding_error)?))
    } else {
        Ok(Success::written(
            serde_json::to_string(&out).map_err(encoding_error)?,
        ))
    }
}
