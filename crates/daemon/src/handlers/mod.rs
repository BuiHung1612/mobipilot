//! What each action does. Target commands resolve their target, claim it
//! for the request's session, and run on the target's worker.

mod act;
mod aim;
mod batch;
mod capabilities;
mod checkpoint;
mod link;
mod step;
mod tools;
mod view;

use std::sync::Arc;
use std::time::{Duration, Instant};

use mirror::backend::Owner;
use mirror::{Degradation, Element, Role, Snapshot, SnapshotOptions, Verdict};
use protocol::snapshot::WindowType;
use serde_json::{Map, Value, json};

use crate::devices;
use crate::driver::{AttachOptions, Launch, Platform, TargetClass, TargetInfo, TargetReport};
use crate::registry::Selection;
use crate::server::Daemon;
use crate::wire::{Command, Failure, Param, Request, Success, arg, code, needed};
use crate::worker::{Attached, InFlight, Label, LastInput, Outcome};

/// How long waiting commands wait when neither they, their session nor
/// the client name a timeout.
pub(crate) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest timeout a command or session may set. The CLI keeps its
/// socket open this long plus a margin for a wait that names no timeout,
/// since it cannot know the session's default.
pub(crate) const MAX_TIMEOUT: Duration = Duration::from_secs(600);

/// What a command on a target's worker knows of its request beside its
/// parameters.
#[derive(Clone)]
pub(crate) struct Call {
    /// An optional batch claim witness: only the registry owns its strong side.
    lease: Option<std::sync::Weak<()>>,
    pub session: String,
    /// The timeout of a waiting command that names none: the session's,
    /// else the one the request carries.
    pub default_timeout: Param<Option<u64>>,
}

pub(crate) fn handle(daemon: &Daemon, request: &Request) -> Outcome {
    if let (Command::VerifiedStep(_), Some(_)) = (&request.command, &request.after_step) {
        return Err(Failure::new(
            code::INVALID_ARGUMENT,
            "nested verification is not permitted",
        ));
    }
    if let Some(after) = &request.after_step {
        if after.expect.is_some() {
            return Err(Failure::new(
                code::INVALID_ARGUMENT,
                "use verified_step for required guards; afterStep is optional observation only",
            ));
        }
        let spec = ::wire::StepSpec {
            command: Box::new(request.command.clone()),
            after: after.clone(),
        };
        spec.validate()
            .map_err(|e| Failure::new(code::INVALID_ARGUMENT, e))?;
        let deadline = after.deadline();
        let result = on_target(daemon, request, move |target, call| {
            step::pack(step::run(target, call, &spec, deadline))
        })
        .map(|(out, _)| out);
        daemon.registry().touch(&request.session);
        return result;
    }
    let outcome = match &request.command {
        Command::VerifiedStep(spec) => {
            spec.validate()
                .map_err(|e| Failure::new(code::INVALID_ARGUMENT, e))?;
            let deadline = spec.after.deadline();
            let spec = spec.clone();
            on_target(daemon, request, move |target, call| {
                step::pack(step::run(target, call, &spec, deadline))
            })
            .map(|(out, _)| out)
        }
        Command::Batch(args) => batch::handle(daemon, request, args),
        Command::Status(_) => status(daemon),
        Command::Devices(_) => devices(daemon, request),
        Command::DeviceRelease(args) => {
            let selection = selection(request)?;
            let released =
                daemon
                    .registry()
                    .release_claims(&request.session, &selection, args.stale);
            Ok(Success::new(json!({"released": released})))
        }
        Command::DeviceAcquire(args) => device_acquire(daemon, request, args),
        Command::Close(args) => close(daemon, request, args.keep),
        Command::Cancel(_) => cancel(daemon, request),
        Command::SetTimeout(args) => set_timeout(daemon, &request.session, args),
        Command::Doctor(_) => doctor(daemon),
        Command::Capabilities(_) => capabilities::capabilities(daemon, request),
        Command::Checkpoint(args) => {
            args.validate()
                .map_err(|message| Failure::new(code::INVALID_ARGUMENT, message))?;
            if request.device.as_deref().is_none_or(str::is_empty) || request.force {
                return Err(Failure::new(
                    code::INVALID_ARGUMENT,
                    "checkpoint needs one explicit device and cannot take over a claim",
                ));
            }
            let deadline = checkpoint::deadline(args)?;
            let args = args.clone();
            on_target(daemon, request, move |attached, call| {
                checkpoint::run(attached, call, &args, deadline)
            })
            .map(|(success, _)| success)
        }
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
        | Command::Scroll(_) => {
            let command = request.command.clone();
            on_target(daemon, request, move |target, call| {
                target_command(target, call, &command)
            })
            .map(|(result, _)| result)
        }
        // The server answers shutdown itself.
        Command::Shutdown(_) => Err(Failure::new(
            code::UNKNOWN_ACTION,
            "unknown action \"shutdown\"; run mobipilot --help for the commands",
        )),
    };
    daemon.registry().touch(&request.session);
    outcome
}

/// Runs the command of `request`, one that runs on a target, on `target` in
/// `session`, the request's own default timeout standing for the
/// session's: the handlers' tests call the handlers through it.
#[cfg(test)]
pub(crate) fn run_on(target: &mut Attached, session: &str, request: &Request) -> Outcome {
    let call = Call {
        lease: None,
        session: session.to_owned(),
        default_timeout: request.default_timeout.clone(),
    };
    match &request.command {
        Command::Close(args) => close_app(target, &call, args.keep),
        Command::Checkpoint(args) => {
            checkpoint::run(target, &call, args, checkpoint::deadline(args)?)
        }
        command => target_command(target, &call, command),
    }
}

/// Exactly one driver action, against the target already held by the caller.
fn target_command(target: &mut Attached, call: &Call, command: &Command) -> Outcome {
    noting_input(
        target,
        call,
        input_of(command),
        |target, call| match command {
            Command::Open(args) => open(target, call, args),
            Command::Link(args) => link::link(target, call, args),
            Command::Snapshot(args) => view::snapshot(target, call, args),
            Command::DiffSnapshot(args) => view::diff_snapshot(target, call, args),
            Command::Get(args) => view::get(target, call, args),
            Command::Wait(args) => view::wait(target, call, args),
            Command::Screenshot(args) => view::screenshot(target, call, args),
            Command::Ocr(args) => view::ocr(target, call, args),
            Command::Logs(args) => tools::logs(target, call, args),
            Command::Clipboard(args) => tools::clipboard(target, call, args),
            Command::Location(args) => tools::location(target, call, args),
            Command::Click(args) => act::click(target, call, args),
            Command::Fill(args) => fill(target, call, args),
            Command::Type(args) => type_text(target, call, args),
            Command::Press(args) => act::press(target, call, args),
            Command::Swipe(args) => act::swipe(target, call, args),
            Command::Scroll(args) => act::scroll(target, call, args),
            _ => Err(Failure::new(
                code::INVALID_ARGUMENT,
                "command cannot run inside a target step",
            )),
        },
    )
}

/// The action of `command` when its input is one whose first effect a
/// settle right after it waits for (design D2 of action-verdicts): a click,
/// a fill, a type, a press, a swipe or a scroll.
fn input_of(command: &Command) -> Option<&'static str> {
    match command {
        Command::Click(_)
        | Command::Fill(_)
        | Command::Type(_)
        | Command::Press(_)
        | Command::Swipe(_)
        | Command::Scroll(_) => Some(command.action()),
        _ => None,
    }
}

/// Runs `command` for `call`'s session on `target` and, when `input` names
/// its action, keeps for the session when the last input it injected went
/// in, as the mirror timed it, also when the command failed after it went
/// in (design D2 of action-verdicts).
fn noting_input(
    target: &mut Attached,
    call: &Call,
    input: Option<&'static str>,
    command: impl FnOnce(&mut Attached, &Call) -> Outcome,
) -> Outcome {
    let before = target.mirror.timestamps().last_action;
    if input.is_some() {
        let texts = target
            .mirror
            .screen_texts()
            .into_iter()
            .map(|t| t.name)
            .collect();
        target.session(&call.session).before_action = Some(texts);
    }
    let outcome = command(target, call);
    let last = target.mirror.timestamps().last_action;
    let went_in = last != before;
    if let (Some(action), Some(at)) = (input, last)
        && went_in
    {
        let session = target.session(&call.session);
        let wall = std::time::SystemTime::now()
            .checked_sub(Instant::now().saturating_duration_since(at))
            .unwrap_or(std::time::SystemTime::now());
        session.input = Some(LastInput { action, at, wall });
        if action != "click" {
            session.stuck = None;
        }
    }
    // A click that failed, whether or not its tap went in, gives no verdict
    // on the screen, so it ends the run of repeated clicks.
    if input == Some("click") && outcome.is_err() {
        target.session(&call.session).stuck = None;
    }
    match outcome {
        Err(failure) if input.is_some() => Err(with_dispatched(failure, went_in)),
        outcome => outcome,
    }
}

/// `failure` with `data.dispatched` saying whether the input went in, so an
/// agent knows whether replaying is safe: `yes` when the mirror saw input
/// injected, `no` when it saw none, `unknown` for a failure that can come
/// after a send nobody saw: I/O, internal, cancel, shutdown, and the
/// `disconnected` and `deadline_exceeded` a backend raises when its send
/// fails part-way. `no` stays for refusals before anything was sent. A failure whose
/// data is not an object is left as it is.
fn with_dispatched(mut failure: Failure, went_in: bool) -> Failure {
    let unsure = matches!(
        failure.code.as_str(),
        code::IO_ERROR
            | code::INTERNAL
            | code::CANCELLED
            | code::DAEMON_STOPPING
            | code::DISCONNECTED
            | code::DEADLINE_EXCEEDED
    );
    let state = match (went_in, unsure) {
        (true, _) => "yes",
        (false, true) => "unknown",
        (false, false) => "no",
    };
    match &mut failure.data {
        None => failure.data = Some(serde_json::json!({ "dispatched": state })),
        Some(serde_json::Value::Object(data)) => {
            data.entry("dispatched").or_insert(state.into());
        }
        Some(_) => {}
    }
    failure
}

/// What a secret text shows as.
#[cfg(test)]
const MASK: &str = "••••••";

/// `outcome` with `secret` taken out of every string it holds, the data, the
/// warning and a failure's message and details, so that a text the request
/// named a secret reaches neither the reply nor a log of it.
fn redacted(outcome: Outcome, secret: Option<&str>) -> Outcome {
    let Some(secret) = secret.filter(|secret| !secret.is_empty()) else {
        return outcome;
    };
    match outcome {
        Ok(mut success) => {
            ::wire::redact_value(&mut success.data, secret);
            if let Some(written) = &mut success.written {
                ::wire::redact_text(written, secret);
            }
            if let Some(s) = &mut success.warning {
                ::wire::redact_text(s, secret);
            }
            Ok(success)
        }
        Err(mut failure) => {
            ::wire::redact_text(&mut failure.message, secret);
            ::wire::redact_code(&mut failure.code, secret);
            if let Some(data) = &mut failure.data {
                ::wire::redact_value(data, secret);
            }
            Err(failure)
        }
    }
}

fn fill(target: &mut Attached, call: &Call, args: &wire::Fill) -> Outcome {
    let outcome = act::fill(target, call, args);
    redacted(
        outcome,
        args.secret.then_some(args.text.as_deref()).flatten(),
    )
}

fn type_text(target: &mut Attached, call: &Call, args: &wire::TypeText) -> Outcome {
    let outcome = act::type_text(target, call, args);
    redacted(
        outcome,
        args.secret.then_some(args.text.as_deref()).flatten(),
    )
}

/// A timeout in milliseconds, at most [`MAX_TIMEOUT`].
fn bounded(key: &str, ms: u64) -> Result<Duration, Failure> {
    let timeout = Duration::from_millis(ms);
    if timeout > MAX_TIMEOUT {
        return Err(Failure::new(
            code::INVALID_ARGUMENT,
            format!(
                "{key} of {ms} ms is longer than the {} ms a timeout may be",
                MAX_TIMEOUT.as_millis()
            ),
        ));
    }
    Ok(timeout)
}

/// The timeout of a waiting command: its own `timeout`, else the default
/// the call carries (the session's, or else the client's), else
/// [`DEFAULT_TIMEOUT`].
pub(crate) fn timeout(own: &Param<Option<u64>>, call: &Call) -> Result<Duration, Failure> {
    if let Some(ms) = arg("timeout", own)? {
        return bounded("timeout", ms);
    }
    match arg("defaultTimeout", &call.default_timeout)? {
        Some(ms) => bounded("defaultTimeout", ms),
        None => Ok(DEFAULT_TIMEOUT),
    }
}

/// How long a settle wait may last: the command's own `timeout`, else the
/// maximum of design D8. The session's default does not apply.
pub(crate) fn settle_max(own: &Param<Option<u64>>) -> Result<Duration, Failure> {
    match arg("timeout", own)? {
        Some(ms) => bounded("timeout", ms),
        None => Ok(mirror::DEFAULT_SETTLE_MAX),
    }
}

/// What `doctor` asks of the daemon: its identity, drivers, emulator
/// controller setting, the rows the drivers contribute to the compatibility
/// table and what else they add, such as the physical iPhone driver's
/// runner bundle (`iosRunner`).
fn doctor(daemon: &Daemon) -> Outcome {
    let registry = daemon.registry();
    let rows: Vec<Value> = registry
        .compatibility()
        .into_iter()
        .map(|row| {
            json!({
                "subject": row.subject,
                "feature": row.feature,
                "status": row.status,
                "note": row.note,
            })
        })
        .collect();
    let note = rows.is_empty().then_some(
        "no driver has supplied compatibility data; the Simulator driver fills this table with each Xcode and iOS runtime it was validated on",
    );
    let mut data = Map::new();
    data.insert("pid".into(), std::process::id().into());
    data.insert("release".into(), crate::paths::release().into());
    data.insert("version".into(), daemon.version.clone().into());
    data.insert("drivers".into(), registry.driver_names().into());
    // The drivers this daemon was built without, so that doctor says so
    // rather than leaving them out as if they were switched off.
    data.insert("notBuiltIn".into(), devices::not_built().into());
    data.insert(
        "emulatorController".into(),
        daemon.emulator_controller.name().into(),
    );
    data.insert("compatibility".into(), json!({"rows": rows, "note": note}));
    data.extend(registry.doctor());
    Ok(Success::new(Value::Object(data)))
}

/// Sets the session's default timeout for waiting commands.
fn set_timeout(daemon: &Daemon, session: &str, args: &::wire::SetTimeout) -> Outcome {
    let ms = arg("ms", &args.ms)?.ok_or_else(|| {
        Failure::new(
            code::INVALID_ARGUMENT,
            "set timeout needs a number of milliseconds",
        )
    })?;
    let timeout = bounded("the default timeout", ms)?;
    daemon.registry().set_default_timeout(session, timeout);
    Ok(Success::new(json!({
        "session": session,
        "defaultTimeoutMs": ms,
    })))
}

/// The target selection a request makes with `device` and `platform`.
fn selection(request: &Request) -> Result<Selection, Failure> {
    let platform = match request.platform.as_deref() {
        None => None,
        Some(text) => Some(Platform::parse(text).ok_or_else(|| {
            Failure::new(
                code::INVALID_ARGUMENT,
                format!("{text:?} is not a platform; use ios or android"),
            )
        })?),
    };
    Ok(Selection {
        device: request.device.clone(),
        platform,
    })
}

/// Resolves the request's target, claims it for the request's session and
/// runs `command` on its worker.
fn on_target<F>(
    daemon: &Daemon,
    request: &Request,
    command: F,
) -> Result<(Success, TargetInfo), Failure>
where
    F: FnOnce(&mut Attached, &Call) -> Outcome + Send + 'static,
{
    let (target, handle, call) = {
        let mut registry = daemon.registry();
        let target = registry.resolve(&request.session, &selection(request)?)?;
        registry.claim(&target, &request.session, request.force)?;
        // The session's default beats the one the client sends.
        let default_timeout = match registry.default_timeout(&request.session) {
            Some(default) => {
                Param::Valid(Some(u64::try_from(default.as_millis()).unwrap_or(u64::MAX)))
            }
            None => request.default_timeout.clone(),
        };
        let handle = registry.handle(&target)?;
        let call = Call {
            lease: (request.after_step.is_some()
                || matches!(
                    request.command,
                    Command::Batch(_) | Command::VerifiedStep(_) | Command::Checkpoint(_)
                ))
            .then(|| registry.watch_claim(&target.id)),
            session: request.session.clone(),
            default_timeout,
        };
        (target, handle, call)
    };
    let options = AttachOptions {
        force: request.force,
    };
    let action = request.command.action();
    let label = Label {
        session: request.session.clone(),
        action,
    };
    let success = handle
        .run(options, label, move |attached| command(attached, &call))
        .map_err(|failure| ended_by_cancel(failure, action))?;
    Ok((success, target))
}

/// A failure the session's `cancel` caused, its message naming `action`,
/// the command it ended; any other failure as it is.
fn ended_by_cancel(failure: Failure, action: &str) -> Failure {
    if failure.code != code::CANCELLED {
        return failure;
    }
    Failure::new(
        code::CANCELLED,
        format!(
            "{action} was cancelled: its session's cancel ended it; take a snapshot to see the screen as it left it"
        ),
    )
}

/// How long `cancel` waits for the commands it ends to be over: a wait
/// sees the cancel within the mirror's cancel slice, and a device call in
/// flight runs to its end first.
const CANCEL_WAIT: Duration = Duration::from_secs(5);

/// Ends the commands of `session` in flight on the targets it holds and
/// waits for them to be over, up to [`CANCEL_WAIT`] (design D7 of
/// mcp-server). The reply names the first by target id; one that was not
/// over by then, held in a device call, is named in a warning.
fn cancel(daemon: &Daemon, request: &Request) -> Outcome {
    let session = request.session.as_str();
    let held: Vec<(String, Arc<InFlight>)> = {
        let mut registry = daemon.registry();
        let selected = if request.device.is_some() || request.platform.is_some() {
            Some(registry.resolve(session, &selection(request)?)?.id)
        } else {
            None
        };
        registry
            .held_by(session)
            .into_iter()
            .filter(|target| selected.as_ref().is_none_or(|id| id == target))
            .filter_map(|target| registry.in_flight(&target).map(|flight| (target, flight)))
            .collect()
    };
    let raised: Vec<(String, Arc<InFlight>, u64, &'static str)> = held
        .into_iter()
        .filter_map(|(target, flight)| {
            let (number, action) = flight.raise(session)?;
            Some((target, flight, number, action))
        })
        .collect();
    let deadline = Instant::now() + CANCEL_WAIT;
    let unfinished: Vec<String> = raised
        .iter()
        .filter(|(_, flight, number, _)| !flight.wait_over(*number, deadline))
        .map(|(target, _, _, action)| format!("{action} on {target}"))
        .collect();
    let Some((target, _, _, action)) = raised.first() else {
        return Ok(Success::new(json!({
            "cancelled": false,
            "action": null,
            "target": null,
        })));
    };
    let warning = (!unfinished.is_empty()).then(|| {
        format!(
            "{} had not ended within {} s: a device call in flight runs to its end, and the command fails with cancelled once it returns",
            unfinished.join(", "),
            CANCEL_WAIT.as_secs()
        )
    });
    Ok(Success::new(json!({
        "cancelled": true,
        "action": action,
        "target": target,
    }))
    .warn(warning))
}

pub(crate) fn millis(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 1e6).round() / 1e3
}

fn target_json(target: &TargetInfo) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("id".into(), target.id.clone().into());
    entry.insert("platform".into(), target.platform.id().into());
    entry.insert("class".into(), target.class.id().into());
    entry.insert("name".into(), target.name.clone().into());
    entry.insert("state".into(), target.state.clone().into());
    if let Some(transport) = &target.transport {
        entry.insert("transport".into(), transport.clone().into());
    }
    entry
}

fn status(daemon: &Daemon) -> Outcome {
    let (mut targets, reports, sessions, drivers, warning) = {
        let mut registry = daemon.registry();
        let listed = registry.targets(false);
        let mut targets = Vec::with_capacity(listed.len());
        let mut reports = Vec::with_capacity(listed.len());
        for target in &listed {
            let worker = registry.worker_status(&target.id).unwrap_or_default();
            let mut entry = target_json(target);
            entry.insert("attached".into(), worker.attached.into());
            entry.insert("attaches".into(), worker.attaches.into());
            entry.insert("frameSource".into(), worker.frames.into());
            entry.insert("app".into(), worker.app.into());
            entry.insert("claimedBy".into(), registry.holder(&target.id).into());
            if let Some(error) = worker.error {
                entry.insert("error".into(), error.into());
            }
            targets.push(entry);
            reports.push(registry.worker_report(&target.id));
        }
        let sessions: Vec<Value> = registry
            .sessions()
            .iter()
            .map(|(name, settings)| {
                json!({
                    "name": name,
                    "targets": registry.held_by(name),
                    "defaultTimeoutMs": settings.default_timeout.map(|t| t.as_millis() as u64),
                })
            })
            .collect();
        let warning = discovery_warning(registry.failures());
        (targets, reports, sessions, registry.driver_names(), warning)
    };
    // Drivers answer without the registry held: a Simulator's status asks
    // CoreSimulator.
    for (entry, report) in targets.iter_mut().zip(reports) {
        if let Some(report) = report {
            let TargetReport { lines, mut data } = report.report();
            data.insert("lines".into(), lines.into());
            entry.insert("driver".into(), Value::Object(data));
        }
    }
    let data = json!({
        "daemon": {
            "pid": std::process::id(),
            "release": crate::paths::release(),
            "version": daemon.version,
            "socket": daemon.paths.socket().to_string_lossy(),
            "uptimeMs": daemon.started.elapsed().as_millis() as u64,
            "idleTimeoutMs": daemon.idle.map(|idle| idle.as_millis() as u64),
            "drivers": drivers,
            "emulatorController": daemon.emulator_controller.name(),
        },
        "targets": targets,
        "sessions": sessions,
    });
    Ok(Success::new(data).warn(warning))
}

fn discovery_warning(failures: &[String]) -> Option<String> {
    (!failures.is_empty()).then(|| {
        format!(
            "some drivers could not list their targets: {}",
            failures.join("; ")
        )
    })
}

/// What `devices` says of the drivers this daemon was built without, which
/// list nothing: all of them, or those of `platform` when it narrows the
/// listing.
fn not_built_warning(platform: Option<Platform>) -> Option<String> {
    let absent: Vec<&str> = devices::not_built()
        .into_iter()
        .filter(|&name| match (platform, name) {
            (None, _) => true,
            (Some(Platform::Android), name) => name == "android",
            (Some(Platform::Ios), name) => name != "android",
        })
        .collect();
    (!absent.is_empty()).then(|| {
        format!(
            "not built in: {}; this daemon was built without {}, so it lists no targets of {}; \
             rebuild mobipilot-daemon with `--features` naming each",
            absent.join(", "),
            if absent.len() == 1 {
                "that platform"
            } else {
                "those platforms"
            },
            if absent.len() == 1 { "it" } else { "them" },
        )
    })
}

fn devices(daemon: &Daemon, request: &Request) -> Outcome {
    let selection = selection(request)?;
    let mut registry = daemon.registry();
    let devices: Vec<Value> = registry
        .devices()
        .iter()
        .filter(|target| selection.platform.is_none_or(|p| target.platform == p))
        .map(|target| {
            let mut entry = target_json(target);
            entry.insert("model".into(), target.model.clone().into());
            entry.insert("os".into(), target.os.clone().into());
            if let Some(advice) = &target.advice {
                entry.insert("advice".into(), advice.clone().into());
            }
            entry.insert("claimedBy".into(), registry.holder(&target.id).into());
            Value::Object(entry)
        })
        .collect();
    let absent = not_built_warning(selection.platform);
    let failures = discovery_warning(registry.failures());
    let warning = match (failures, absent) {
        (Some(failures), Some(absent)) => Some(format!("{failures}; {absent}")),
        (one, other) => one.or(other),
    };
    Ok(Success::new(json!({"devices": devices})).warn(warning))
}

fn open(target: &mut Attached, call: &Call, args: &::wire::Open) -> Outcome {
    let session = call.session.as_str();
    target.session(session).stuck = None;
    let app = needed("open", "app", &args.app)?.to_owned();
    let mut env = Vec::new();
    for pair in arg("env", &args.env)? {
        let (key, value) = pair.split_once('=').ok_or_else(|| {
            Failure::new(
                code::INVALID_ARGUMENT,
                format!("--env takes KEY=VALUE, not {pair:?}"),
            )
        })?;
        env.push((key.to_owned(), value.to_owned()));
    }
    let launch = Launch {
        relaunch: args.relaunch,
        env,
    };
    // An explicit timeout bounds the whole wait; without one, the app gets
    // the waiting commands' default to show its first tree, as a slow cold
    // read of a large screen needs, and the settle after it the maximum of
    // design D8.
    let explicit = arg("timeout", &args.timeout)?
        .map(|ms| bounded("timeout", ms))
        .transpose()?;
    let explicit = if args.wait {
        Some(explicit.unwrap_or(timeout(&args.timeout, call)?))
    } else {
        explicit
    };
    let started = Instant::now();
    let first_wait = match explicit {
        Some(total) => total,
        None => timeout(&args.timeout, call)?,
    };
    // An input session that activates on the first input, as a Simulator's
    // dtuhidd session does, starts now and activates while the app
    // launches, so the first click does not wait for it; the click reports
    // a session that cannot start.
    if let Some(input) = target.input_session.as_mut() {
        let _ = input.start();
    }
    // Whatever the driver, the launch changes the window in front: every
    // window is read again when the tree is next needed, and the settle
    // below counts the launch as a tree change, so it waits for an app that
    // draws late. The change is noted before the launch, so that what the
    // target shows from the launch on is the launch's own effect.
    target.mirror.note_window_change();
    // The launch takes the open's own deadline, as Android's `am start -W`,
    // which waits for the app's first frame, needs on an emulator short of
    // memory (android-pass-fixes, design D1).
    let launching = Instant::now();
    let by = started + first_wait;
    let by = target
        .mirror
        .step_dispatch_fence()?
        .map_or(by, |cap| cap.min(by));
    let mut retried_after = target.apps.launch(&app, &launch, by)?.retried_after;
    let launched = Instant::now();
    target.session(session).app = Some(app.clone());
    target.set_app(Some(app.clone()));
    // A relaunched app's tree is the one a read after the launch shows: the
    // one before it was the process the relaunch stopped.
    let fresh = launch.relaunch.then_some(launched);
    let first = first_tree(target, &app, fresh, started + first_wait)?;
    let shown = match first {
        FirstTree::Shown(at) => Some(at),
        FirstTree::Splash | FirstTree::Alert(_) | FirstTree::NotShown => None,
    };
    // The first frame is no change, so the first click would report no
    // frame change if its effects came before the frame stream's first
    // frame, which an emulator delivers a while after the attach.
    let frame_deadline = match explicit {
        Some(total) => started + total.min(FIRST_FRAME_WAIT),
        None => started + FIRST_FRAME_WAIT,
    };
    let primed = first_frame(target, frame_deadline)?;
    let settled = match shown {
        Some(_) => settle_launch(target, launching, (started, explicit))?,
        None => false,
    };
    // The app whose screen showed is in front once that screen settled,
    // unless a dialog of system UI stands in front of it (design D4 of
    // action-verdicts); an app that showed no screen yet, the launcher still
    // in front of a slow one, is named in a warning below.
    let showed = matches!(first, FirstTree::Shown(_)) && target.mirror.system_dialog().is_none();
    let (first, shown, settled) = if showed {
        in_front(
            target,
            (&app, &launch, first_wait),
            (first, shown, settled, &mut retried_after),
            (started, explicit),
        )?
    } else {
        (first, shown, settled)
    };
    let session_deadline = match explicit {
        Some(total) => started + total.min(SESSION_WAIT),
        None => started + SESSION_WAIT,
    };
    input_active(target, session_deadline)?;
    if args.wait
        && (!matches!(first, FirstTree::Shown(_))
            || target.mirror.system_dialog().is_some()
            || front_of(target)? != app)
    {
        return Err(Failure::new(
            code::NOT_IN_FRONT,
            format!(
                "{app} did not become foreground within {} ms; take a snapshot before acting",
                first_wait.as_millis()
            ),
        ));
    }
    // The dialog in front of the app: the one the wait for its screen met,
    // or one that came in front while the screen settled, as a permission
    // alert does once the app asks.
    let dialog = match &first {
        FirstTree::Alert(dialog) => Some(dialog.clone()),
        FirstTree::Shown(_) => target.mirror.system_dialog(),
        FirstTree::Splash | FirstTree::NotShown => None,
    };
    let mut warnings = Vec::new();
    match (&first, settled) {
        (FirstTree::NotShown, _) => warnings.push(format!(
            "{app} did not show its screen within {} ms; take a snapshot to see what is in front",
            first_wait.as_millis()
        )),
        (FirstTree::Splash, _) => warnings.push(format!(
            "{app} showed only its launch splash for {} ms; wait for one of its elements before you act",
            first_wait.as_millis()
        )),
        (FirstTree::Shown(_), false) if dialog.is_none() => warnings.push(format!(
            "{app} showed its screen, which did not settle; wait --settle before you act on it"
        )),
        (FirstTree::Alert(_) | FirstTree::Shown(_), _) => {}
    }
    if let Some(dialog) = &dialog {
        warnings.push(format!(
            "{dialog} stands in front of {app}; answer it before you act on the app: a snapshot lists its buttons"
        ));
    }
    if !primed {
        warnings.push(format!(
            "no frame came from the target's frame source within {} ms, so changes may show in the tree only",
            frame_deadline.saturating_duration_since(started).as_millis()
        ));
    }
    let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
    let mut data = json!({
        "opened": app,
        "target": target.info.id,
        "settled": settled,
        "elapsedMs": millis(started.elapsed()),
        "firstTreeMs": shown.map(|at| millis(at.saturating_duration_since(started))),
    });
    if let Some(dialog) = dialog {
        data["alert"] = dialog.into();
    }
    if let Some(wait) = retried_after {
        data["retriedAfterMs"] = millis(wait).into();
    }
    Ok(Success::new(data).warn(warning))
}

/// Settles the screen after the launch made at `launching` as `open` does,
/// waiting for the launch's first effect as a settle after an input waits
/// for one (design D2 of action-verdicts): a replica that showed the app
/// before the launch, as when the app was in front, shows its screen at
/// once, before the target has shown what the launch did. The explicit
/// timeout from `started` bounds the wait when one is given, else the
/// settle's maximum does; says whether the screen settled.
fn settle_launch(
    target: &mut Attached,
    launching: Instant,
    (started, explicit): (Instant, Option<Duration>),
) -> Result<bool, Failure> {
    let max = match explicit {
        Some(total) => (started + total).saturating_duration_since(Instant::now()),
        None => mirror::DEFAULT_SETTLE_MAX,
    };
    let options = mirror::SettleOptions {
        max,
        ..mirror::SettleOptions::default()
    };
    let by = explicit.map(|total| started + total);
    Ok(view::settle_after(target, Some(launching), (&options, by))?
        .0
        .settled)
}

/// How long after the launch that brings a running app to the front `open`
/// waits for the app's screen: on a Simulator a launch of a running app
/// behind the home screen showed its screen 163 to 177 ms after it
/// (action-verdicts, task 2.4).
const ACTIVATE_WAIT: Duration = Duration::from_secs(2);

/// The app in front as the replica has it now, as a snapshot's `origin`
/// names it.
fn front_of(target: &mut Attached) -> Result<String, Failure> {
    let probe = SnapshotOptions {
        interactive: true,
        max_depth: Some(1),
        scope: None,
    };
    Ok(origin(&target.mirror.snapshot(&probe)?))
}

/// Leaves `app`, which `launch` launched and whose screen showed, in front
/// once that screen settled (design D4 of action-verdicts), as the
/// replica's foreground owner tells: on a Simulator `open` right after
/// `press home` launched a running app while the home screen's go-home
/// animation ran, the app's screen showed, and the home screen took the
/// front back as the animation ended, three times in three, while a second
/// launch of the running app brought it to the front three times in three.
/// So an app another holds the front from is launched again, which brings a
/// running app to the front on every driver, within the explicit timeout's
/// deadline when one is given, else `wait`, the first launch's, from its own
/// start, and the wait for its screen, at most [`ACTIVATE_WAIT`] within the
/// explicit timeout from `started` when one is given, and the settle after
/// it run again; an app still not in front fails with `not_in_front`, naming
/// it and what is in front. Gives the first tree, when the app's screen
/// showed and whether it settled, those after the second launch when one
/// was made, whose wait before a launch the target refused once sets
/// `retried_after` when the first launch's did not.
fn in_front(
    target: &mut Attached,
    (app, launch, wait): (&str, &Launch, Duration),
    (first, shown, settled, retried_after): (
        FirstTree,
        Option<Instant>,
        bool,
        &mut Option<Duration>,
    ),
    (started, explicit): (Instant, Option<Duration>),
) -> Result<(FirstTree, Option<Instant>, bool), Failure> {
    if front_of(target)? == app {
        return Ok((first, shown, settled));
    }
    target.mirror.note_window_change();
    let launching = Instant::now();
    let again = Launch {
        relaunch: false,
        env: launch.env.clone(),
    };
    let launch_deadline = match explicit {
        Some(total) => started + total,
        None => launching + wait,
    };
    let launch_deadline = target
        .mirror
        .step_dispatch_fence()?
        .map_or(launch_deadline, |cap| cap.min(launch_deadline));
    let launched = target.apps.launch(app, &again, launch_deadline)?;
    *retried_after = retried_after.or(launched.retried_after);
    let deadline = match explicit {
        Some(total) => (started + total).min(launching + ACTIVATE_WAIT),
        None => launching + ACTIVATE_WAIT,
    };
    let first = first_tree(target, app, None, deadline)?;
    let shown = match first {
        FirstTree::Shown(at) => Some(at),
        FirstTree::Splash | FirstTree::Alert(_) | FirstTree::NotShown => None,
    };
    let settled = match shown {
        Some(_) => settle_launch(target, launching, (started, explicit))?,
        None => false,
    };
    let front = front_of(target)?;
    if front == app || matches!(first, FirstTree::Alert(_)) {
        return Ok((first, shown, settled));
    }
    let front = if front.is_empty() {
        "no app".to_owned()
    } else {
        front
    };
    Err(Failure::new(
        code::NOT_IN_FRONT,
        format!(
            "{app} did not come to the front: {front} stays in front of it after its launch and a second one; take a snapshot to see what is on the screen"
        ),
    ))
}

/// How often `open` looks for the launched app's screen; the mirror keeps
/// the replica current in between.
const OPEN_SLICE: Duration = Duration::from_millis(10);

/// How long after its start `open` waits for the target's frame stream to
/// deliver its first frame. An emulator's arrived within 500 ms of the
/// attach on a still launcher (spike S7: 22 to 146 ms after subscribing),
/// a Simulator's with the subscription.
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(2);

/// How long after its start `open` lets the target's input session
/// activate: dtuhidd's first session of a boot took 270 to 330 ms (spike
/// S3), and 957 ms under load in the Bluesky run of the React Native smoke test
/// (reports/10.4-rn-smoke.md).
const SESSION_WAIT: Duration = Duration::from_secs(2);

/// Waits until `deadline` for the target's input session, if it has one,
/// to be active, so the first input does not wait for it.
fn input_active(target: &mut Attached, deadline: Instant) -> Result<(), Failure> {
    loop {
        let Some(input) = target.input_session.as_mut() else {
            return Ok(());
        };
        if input.active() {
            return Ok(());
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        target.mirror.run_until((now + OPEN_SLICE).min(deadline))?;
    }
}

/// Waits until `deadline` for the mirror to take in the first frame of a
/// target with a frame source; says whether it has taken one in.
fn first_frame(target: &mut Attached, deadline: Instant) -> Result<bool, Failure> {
    if !target.frames {
        return Ok(true);
    }
    loop {
        target.mirror.drain();
        if target.mirror.timestamps().last_frame.is_some() {
            return Ok(true);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(false);
        }
        target.mirror.run_until((now + OPEN_SLICE).min(deadline))?;
    }
}

/// What `open` found of the launched app.
enum FirstTree {
    /// Its screen showed at this instant.
    Shown(Instant),
    /// Only its launch splash showed within the budget.
    Splash,
    /// A dialog of system UI stood in front of it, named so (real-app-fixes,
    /// design D5).
    Alert(String),
    /// It did not show.
    NotShown,
}

/// Waits until `deadline` for the replica to show `app` in front with more
/// than its root and more than a launch splash, read after `fresh` when
/// given; says when it did. A dialog of system UI in front of the screen,
/// as a permission alert the app's launch brings up, ends the wait at once
/// (`Mirror::system_dialog`): on the demo pass `open` waited out the call's
/// bound behind the location alert in front of the app, while the next
/// action was the model's, on the alert.
fn first_tree(
    target: &mut Attached,
    app: &str,
    fresh: Option<Instant>,
    deadline: Instant,
) -> Result<FirstTree, Failure> {
    // Only what is in front and whether it is sparse matter, not the
    // listing, so one level is enough.
    let probe = SnapshotOptions {
        interactive: true,
        max_depth: Some(1),
        scope: None,
    };
    let mut splash = false;
    loop {
        let snapshot = target.mirror.snapshot(&probe)?;
        let read_after = fresh.is_none_or(|launched| {
            target
                .mirror
                .timestamps()
                .last_read
                .is_some_and(|read| read.started >= launched)
        });
        if read_after && shows(&snapshot, app) {
            // A splash lists nothing interactive; only then does the full
            // listing say whether the app shows more than one.
            let listed = in_app_windows(&snapshot).any(|element| !dev_overlay(element));
            if listed || !is_splash(&target.mirror.snapshot(&SnapshotOptions::full())?) {
                return Ok(FirstTree::Shown(Instant::now()));
            }
            splash = true;
        }
        if read_after && let Some(dialog) = target.mirror.system_dialog() {
            return Ok(FirstTree::Alert(dialog));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(if splash {
                FirstTree::Splash
            } else {
                FirstTree::NotShown
            });
        }
        target.mirror.run_until((now + OPEN_SLICE).min(deadline))?;
    }
}

/// The elements `snapshot` lists in the target's own application windows.
fn in_app_windows(snapshot: &Snapshot) -> impl Iterator<Item = &Element> {
    let windows: Vec<u32> = snapshot
        .windows
        .iter()
        .filter(|w| w.kind == WindowType::APPLICATION && w.owner == Owner::Target)
        .map(|w| w.id)
        .collect();
    snapshot
        .elements
        .iter()
        .filter(move |element| windows.contains(&element.window))
}

/// Whether `listing`, a full listing, shows only a launch splash in the
/// app's windows: nothing listed, as the Expo fixture's empty React Native
/// root view reads, or a single image, as Bluesky's
/// `image [id=SplashScreenLegacy]`, or any element whose identifier or
/// class says splash, as a React Native BootSplash's images beside the dev
/// client's "Downloading 100%" text do (the caller has found nothing
/// interactive in the app's windows).
fn is_splash(listing: &Snapshot) -> bool {
    splash_like(in_app_windows(listing).filter(|element| !dev_overlay(element)))
}

/// React Native's development-only LogBox badge, which a debug build shows
/// over a splash or a blank screen and which lists as an interactive
/// element: it is no content of the app.
fn dev_overlay(element: &Element) -> bool {
    element
        .name
        .to_ascii_lowercase()
        .contains("open debugger to view warnings")
}

fn splash_like<'a>(mut listed: impl Iterator<Item = &'a Element>) -> bool {
    let says_splash = |text: &str| text.to_ascii_lowercase().contains("splash");
    let names_splash = |element: &Element| {
        element.identifier.as_deref().is_some_and(says_splash) || says_splash(&element.class)
    };
    let (first, second) = (listed.next(), listed.next());
    match (first, second) {
        (None, _) => true,
        (Some(only), None) => only.role == Role::Image || names_splash(only),
        (Some(a), Some(b)) => names_splash(a) || names_splash(b) || listed.any(names_splash),
    }
}

/// Whether `snapshot` shows `app` in front with more than its root.
fn shows(snapshot: &Snapshot, app: &str) -> bool {
    origin(snapshot) == app
        && !snapshot
            .verdict
            .reasons
            .iter()
            .any(|reason| matches!(reason, Degradation::SparseTree { .. }))
}

/// Closes the session's app and releases its target; with `keep`, releases
/// the target and leaves the app running (design D9 of mcp-server).
/// How often a request queueing in `device acquire` looks again.
const ACQUIRE_POLL: Duration = Duration::from_millis(300);

/// How many booted Simulators `device acquire --new-simulator` allows:
/// `MOBIPILOT_MAX_SIMULATORS`, else 3; 0 allows none, which refuses always.
fn max_simulators() -> usize {
    std::env::var("MOBIPILOT_MAX_SIMULATORS")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(3)
}

/// Refuses to make another Simulator while `max_simulators` are booted,
/// naming each with its holder and how to free one. Every booted Simulator
/// counts, whoever booted it: they all load the host.
fn refuse_past_simulator_limit(daemon: &Daemon) -> Result<(), Failure> {
    let limit = max_simulators();
    let mut registry = daemon.registry();
    let booted: Vec<TargetInfo> = registry
        .targets(true)
        .into_iter()
        .filter(|target| target.class == TargetClass::Simulator)
        .collect();
    if booted.len() < limit {
        return Ok(());
    }
    let listing = booted
        .iter()
        .map(|target| match registry.holder(&target.id) {
            Some(holder) => format!("{} ({}, held by {holder})", target.id, target.name),
            None => format!(
                "{} ({}, free: `xcrun simctl shutdown {}` frees it)",
                target.id, target.name, target.id
            ),
        })
        .collect::<Vec<_>>()
        .join("; ");
    Err(Failure::new(
        code::SIMULATOR_LIMIT,
        format!(
            "{} Simulators are booted, the limit is {limit} (MOBIPILOT_MAX_SIMULATORS on the daemon): {listing}. Reuse a free one with `device acquire`, or shut one down that no agent uses and ask again",
            booted.len()
        ),
    ))
}

/// `device acquire`: claims a free target, queueing up to `wait`, or leases
/// a Simulator of the session's own.
fn device_acquire(daemon: &Daemon, request: &Request, args: &::wire::DeviceAcquire) -> Outcome {
    let selection = selection(request)?;
    let started = Instant::now();
    let reply = |target: &TargetInfo, created: bool| {
        Success::new(json!({
            "id": target.id,
            "platform": target.platform.id(),
            "class": target.class.id(),
            "name": target.name,
            "created": created,
            "waitedMs": millis(started.elapsed()),
        }))
    };
    if args.new_simulator {
        let label = format!(
            "{}{}",
            crate::driver::LEASE_PREFIX,
            request
                .session
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(12)
                .chain(format!("-{}", started.elapsed().subsec_nanos()).chars())
                .collect::<String>()
        );
        let options = crate::driver::LeaseOptions {
            device_type: args.device_type.clone(),
            label,
        };
        refuse_past_simulator_limit(daemon)?;
        // The registry's lock is not held while a Simulator is made.
        let drivers = daemon.registry().drivers();
        for driver in drivers {
            if let Some(platform) = selection.platform
                && platform != Platform::Ios
            {
                break;
            }
            if let Some(target) = driver.lease(&options)? {
                daemon
                    .registry()
                    .adopt_lease(driver, &target, &request.session)?;
                return Ok(reply(&target, true));
            }
        }
        return Err(Failure::new(
            code::LEASE_FAILED,
            "no driver of this daemon can make a target: --new-simulator needs the Simulator driver on a Mac, and no --platform android",
        ));
    }
    let wait = Duration::from_millis(arg("wait", &args.wait)?.unwrap_or(0)).min(MAX_TIMEOUT);
    let ticket = daemon.registry().enqueue(&selection);
    let mut fresh = true;
    loop {
        {
            let mut registry = daemon.registry();
            match registry.try_acquire(&request.session, &selection, ticket, fresh) {
                Ok(Some(target)) => {
                    registry.dequeue(ticket);
                    return Ok(reply(&target, false));
                }
                Ok(None) => {}
                Err(failure) => {
                    registry.dequeue(ticket);
                    return Err(failure);
                }
            }
            if started.elapsed() >= wait || daemon.stopping() {
                registry.dequeue(ticket);
                return Err(registry.busy(&selection));
            }
        }
        fresh = false;
        std::thread::sleep(ACQUIRE_POLL.min(wait.saturating_sub(started.elapsed())));
    }
}

fn close(daemon: &Daemon, request: &Request, keep: bool) -> Outcome {
    // A target the daemon does not hold attached has no session with an app
    // to stop (the session's app lives in the attachment), so attaching it
    // only to find that out costs the attach: the frame stream, the
    // Simulator's preference checks and a first tree read, 600 ms and more.
    let idle = {
        let mut registry = daemon.registry();
        let target = registry.resolve(&request.session, &selection(request)?)?;
        (!registry.is_attached(&target.id)).then_some(target)
    };
    if let Some(target) = idle {
        let mut registry = daemon.registry();
        registry.release(&target.id, &request.session);
        let mut data = json!({"closed": true, "app": Value::Null, "target": target.id});
        if keep {
            data["kept"] = true.into();
        }
        return Ok(Success::new(data));
    }
    let (success, target) = on_target(daemon, request, move |attached, call| {
        close_app(attached, call, keep)
    })?;
    daemon.registry().release(&target.id, &request.session);
    Ok(success)
}

/// Stops the app the session's `open` launched, or with `keep` forgets it
/// and leaves it running, so that the session's next `close` stops nothing
/// and `status` still names the app on the target.
fn close_app(target: &mut Attached, call: &Call, keep: bool) -> Outcome {
    target.session(&call.session).stuck = None;
    let app = target.session(&call.session).app.take();
    if let Some(app) = app.as_deref().filter(|_| !keep) {
        target.apps.terminate(app)?;
        // As for a launch: the window in front changed.
        target.mirror.note_window_change();
        target.set_app(None);
    }
    let mut data = json!({
        "closed": true,
        "app": app,
        "target": target.info.id,
    });
    if keep {
        data["kept"] = true.into();
    }
    Ok(Success::new(data))
}

/// The app in front, as agent-browser's `origin` names the page: system UI
/// that owns the foreground, else the package of the top-most application
/// window.
pub(crate) fn origin(snapshot: &Snapshot) -> String {
    match &snapshot.foreground {
        Owner::System(name) => name.clone(),
        Owner::Target => snapshot
            .windows
            .iter()
            .find(|w| {
                w.kind == protocol::snapshot::WindowType::APPLICATION && w.owner == Owner::Target
            })
            .and_then(|w| w.package.clone())
            .unwrap_or_default(),
    }
}

pub(crate) fn verdict_json(verdict: &Verdict) -> Value {
    json!({
        "backend": verdict.backend.name,
        "fallback": verdict.backend.fallback,
        "degraded": verdict.degraded,
        "reasons": verdict
            .reasons
            .iter()
            .map(|reason| json!({"code": reason.code(), "advice": reason.advice()}))
            .collect::<Vec<_>>(),
    })
}

/// The warning a degraded snapshot carries.
pub(crate) fn verdict_warning(verdict: &Verdict) -> Option<String> {
    if !verdict.degraded {
        return None;
    }
    let codes: Vec<&str> = verdict.reasons.iter().map(Degradation::code).collect();
    Some(format!(
        "degraded snapshot ({}): {}",
        codes.join(", "),
        verdict.advice().join("; ")
    ))
}

#[cfg(test)]
mod splash_tests {
    use super::*;

    fn el(role: Role, identifier: Option<&str>, name: &str) -> Element {
        Element {
            id: mirror::ElementId(1),
            reference: None,
            role,
            name: name.to_owned(),
            identifier: identifier.map(str::to_owned),
            value: None,
            bounds: mirror::Rect::new(0.0, 0.0, 10.0, 10.0),
            enabled: true,
            focused: false,
            selected: false,
            checked: None,
            visible: None,
            actionable: false,
            window: 0,
            depth: 0,
            class: String::new(),
        }
    }

    #[test]
    fn a_react_native_boot_splash_of_images_and_a_download_text_is_a_splash() {
        let boot = [
            el(Role::Image, Some("BootSplashBackground"), ""),
            el(Role::Image, Some("BootSplashLogo-00a0d4"), ""),
            el(Role::Text, None, "Downloading 100%"),
        ];
        assert!(splash_like(boot.iter()));
        assert!(splash_like([].iter()));
        assert!(splash_like(
            [el(Role::Image, Some("SplashScreenLegacy"), "")].iter()
        ));
    }

    #[test]
    fn the_dev_warning_badge_is_no_content() {
        let badge = el(Role::Generic, None, "!, Open debugger to view warnings.");
        assert!(dev_overlay(&badge));
        assert!(!dev_overlay(&el(Role::Text, None, "Welcome")));
    }

    #[test]
    fn a_screen_with_content_and_no_splash_name_is_not_a_splash() {
        let text_only = [
            el(Role::Text, None, "Welcome"),
            el(Role::Text, None, "Your orders"),
            el(Role::Image, Some("hero"), ""),
        ];
        assert!(!splash_like(text_only.iter()));
        assert!(!splash_like([el(Role::Text, None, "Welcome")].iter()));
    }
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    #[test]
    fn a_secret_reaches_neither_the_data_nor_the_warning_nor_a_failure() {
        let success = Success::new(json!({"typed": "hunter2", "text": "x hunter2", "n": 1}))
            .warn(Some("field showed hunter2".into()));
        let shown = redacted(Ok(success), Some("hunter2")).unwrap();
        assert_eq!(
            shown.data,
            json!({"typed": MASK, "text": format!("x {MASK}"), "n": 1})
        );
        assert_eq!(
            shown.warning.as_deref(),
            Some(format!("field showed {MASK}").as_str())
        );
        let failure =
            Failure::new(code::INTERNAL, "hunter2 failed").with_data(json!({"a": ["hunter2"]}));
        let shown = redacted(Err(failure), Some("hunter2")).unwrap_err();
        assert_eq!(shown.message, format!("{MASK} failed"));
        assert_eq!(shown.data, Some(json!({"a": [MASK]})));
        let plain = redacted(Ok(Success::new(json!({"typed": "hunter2"}))), None).unwrap();
        assert_eq!(plain.data["typed"], "hunter2");
    }
}
