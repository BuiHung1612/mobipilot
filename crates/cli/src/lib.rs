//! The `mobipilot` CLI (design D1, D9): a thin client of the daemon. It
//! parses agent-browser's grammar, sends one JSON request per command to the
//! daemon over its Unix socket, and prints the reply as text or, with
//! `--json`, as agent-browser's envelope. It links nothing of the daemon, so
//! a command costs little more than a process start and a socket round trip.

pub mod args;
pub mod batch;
pub mod client;
pub mod config;
pub mod doctor;
mod evidence;
pub mod output;
mod privacy;
pub mod receipt;
mod record;
mod report;
pub mod request;
mod setup;
pub mod trace;
mod wireless;

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use clap::Parser;
use clap::error::ErrorKind;
use serde_json::Value;

use crate::client::{Failure, Reply};
use crate::code::{DOCTOR_FAILED, INVALID_CONFIG, UNKNOWN_COMMAND};
use crate::receipt::{Observation, Receipt, Verification};

/// The codes the CLI raises itself; the daemon's travel in its replies.
pub mod code {
    /// A usage error: a missing, extra or malformed argument.
    pub const INVALID_ARGUMENT: &str = "invalid_argument";
    /// A command the grammar does not know.
    pub const UNKNOWN_COMMAND: &str = "unknown_command";
    /// A settings file that cannot be read.
    pub const INVALID_CONFIG: &str = "invalid_config";
    /// The daemon could not be reached or started.
    pub const DAEMON_UNAVAILABLE: &str = "daemon_unavailable";
    /// The daemon did not answer in time.
    pub const DAEMON_TIMEOUT: &str = "daemon_timeout";
    /// A doctor check failed.
    pub const DOCTOR_FAILED: &str = "doctor_failed";
    /// An action's `--expect` or `--expect-gone` text was not as said.
    pub const EXPECTATION_FAILED: &str = "expectation_failed";
    /// `wait --settle --strict` stopped at its timeout, the screen still
    /// changing (pass-4-fixes, design D4).
    pub const SETTLE_TIMEOUT: &str = "settle_timeout";
}

/// The guide `help agent all` prints: under 120 lines, with a section for
/// each topic `help agent <topic>` prints alone.
pub const AGENT_GUIDE: &str = include_str!("agent-guide.txt");

/// What `help agent` prints: the loop and the commands in about 1.5 K
/// characters, for an agent's prompt.
pub const AGENT_BRIEF: &str = include_str!("agent-brief.txt");

/// The section of [`AGENT_GUIDE`] a topic names: the topic is a word of its
/// heading, as `acting` or `errors`, and the section runs to the next
/// heading, which starts in the first column.
fn guide_section(topic: &str) -> Option<String> {
    let topic = topic.to_ascii_lowercase();
    let mut sections = Vec::<(String, String)>::new();
    for line in AGENT_GUIDE.lines().skip_while(|line| *line != "The loop") {
        match sections.last_mut() {
            Some((_, text)) if line.starts_with(' ') || line.is_empty() => {
                text.push_str(line);
                text.push('\n');
            }
            _ => sections.push((line.to_ascii_lowercase(), format!("{line}\n"))),
        }
    }
    sections
        .into_iter()
        .find(|(heading, _)| {
            heading
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w == topic)
        })
        .map(|(_, text)| text.trim_end().to_owned() + "\n")
}

fn truthy(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on" | "y" | "t"
    )
}

/// Whether a command line that did not parse asked for JSON.
fn wants_json(args: &[OsString]) -> bool {
    args.iter().any(|arg| arg == "--json")
        || std::env::var("MOBIPILOT_JSON").is_ok_and(|v| truthy(&v))
        || config::load(
            std::env::var_os("MOBIPILOT_CONFIG")
                .map(std::path::PathBuf::from)
                .as_deref(),
        )
        .is_ok_and(|c| c.json == Some(true))
}

pub(crate) fn write(stream: &mut dyn Write, text: &str) {
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.flush();
}

/// Prints `reply` and returns the exit status: 0 on success, 1 on failure.
pub(crate) fn finish(json: bool, action: &str, reply: &Reply) -> i32 {
    finish_receipt(json, action, reply, None)
}

fn finish_receipt(json: bool, action: &str, reply: &Reply, receipt: Option<Receipt>) -> i32 {
    if json {
        write(
            &mut std::io::stdout().lock(),
            &format!("{}\n", output::json_line_with_receipt(reply, receipt)),
        );
    } else {
        let (out, err) = output::human(action, reply);
        write(&mut std::io::stdout().lock(), &out);
        write(&mut std::io::stderr().lock(), &err);
    }
    i32::from(!reply.success)
}

fn usage_error(error: &clap::Error, json: bool) -> i32 {
    match error.kind() {
        ErrorKind::DisplayHelp
        | ErrorKind::DisplayVersion
        | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            write(&mut std::io::stdout().lock(), &error.to_string());
            0
        }
        kind => {
            let code = if kind == ErrorKind::InvalidSubcommand {
                UNKNOWN_COMMAND
            } else {
                code::INVALID_ARGUMENT
            };
            let rendered = error.to_string();
            if json {
                let message = rendered.trim().trim_start_matches("error: ").to_owned();
                finish(true, "", &Reply::failed(Failure::new(code, message)))
            } else {
                write(&mut std::io::stderr().lock(), &rendered);
                1
            }
        }
    }
}

/// A command's help, as `<command> --help` prints it.
fn help_command(words: &[String]) -> Result<String, clap::Error> {
    use clap::CommandFactory;
    let mut line = vec!["mobipilot".to_owned()];
    line.extend(words.iter().cloned());
    line.push("--help".to_owned());
    match args::Cli::try_parse_from(line) {
        Err(error) if error.kind() == ErrorKind::DisplayHelp => Ok(error.to_string()),
        Err(error) => Err(error),
        Ok(_) => Ok(args::Cli::command().render_long_help().to_string()),
    }
}

/// Prints the brief for `help agent`, the whole guide for `help agent all`,
/// a guide section for `help agent <topic>` or `help <topic>`, the top-level
/// help for `help`, or a command's help for `help <command>`, as `<command>
/// --help` prints it.
fn help_topic(topic: &[String], json: bool) -> i32 {
    use clap::CommandFactory;
    let text = match topic {
        [] => args::Cli::command().render_long_help().to_string(),
        [agent] if agent == "agent" => AGENT_BRIEF.to_owned(),
        [agent, all] if agent == "agent" && all == "all" => AGENT_GUIDE.to_owned(),
        [agent, section] if agent == "agent" => match guide_section(section) {
            Some(text) => text,
            None => {
                let message = format!("no guide section {section:?}; help agent lists them");
                return usage_error(&clap::Error::raw(ErrorKind::InvalidValue, message), json);
            }
        },
        [section]
            if args::Cli::command().find_subcommand(section).is_none()
                && guide_section(section).is_some() =>
        {
            guide_section(section).unwrap_or_default()
        }
        words => match help_command(words) {
            Ok(text) => text,
            Err(error) => return usage_error(&error, json),
        },
    };
    if json {
        let reply = Reply {
            success: true,
            data: serde_json::json!({"help": text}),
            error: None,
            code: None,
            warning: None,
        };
        return finish(true, "help", &reply);
    }
    write(&mut std::io::stdout().lock(), &text);
    0
}

/// Runs doctor's checks on this host and prints them.
fn doctor_command(settings: &Settings) -> i32 {
    let probe = doctor::System {
        endpoint: settings.endpoint.clone(),
        session: settings.session.clone(),
    };
    let report = doctor::run_checks(&probe);
    if !settings.json {
        write(&mut std::io::stdout().lock(), &report.to_text());
        return i32::from(report.failed());
    }
    let failed: Vec<&str> = report
        .checks
        .iter()
        .filter(|c| c.status == doctor::Status::Fail)
        .map(|c| c.name)
        .collect();
    let reply = Reply {
        success: failed.is_empty(),
        data: report.to_json(),
        error: (!failed.is_empty()).then(|| format!("checks failed: {}", failed.join(", "))),
        code: (!failed.is_empty()).then(|| DOCTOR_FAILED.to_owned()),
        warning: None,
    };
    finish(true, "doctor", &reply)
}

/// What a command runs with once flags, environment and config are merged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Whether device changes in a batch should derive a new session name.
    pub auto_session: bool,
    pub trace: Option<std::path::PathBuf>,
    pub trace_label: Option<String>,
    pub record: Option<std::path::PathBuf>,
    pub json: bool,
    pub session: String,
    pub platform: Option<String>,
    pub device: Option<String>,
    pub force: bool,
    /// The timeout of waiting commands that name none and whose session
    /// set none, in ms.
    pub default_timeout: Option<u64>,
    pub endpoint: client::Endpoint,
}

/// Worktrees and explicit devices get separate claims, refs and cancellation scopes.
pub fn default_session(device: Option<&str>) -> String {
    let cwd = std::env::current_dir().unwrap_or_default();
    default_session_at(device, &cwd)
}

pub fn default_session_at(device: Option<&str>, cwd: &Path) -> String {
    let base = device.map_or_else(|| "default".to_owned(), |id| format!("device:{id}"));
    let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_owned());
    // Linked worktrees have a .git file; their common git directory would merge sessions.
    let root = cwd.ancestors().find(|path| path.join(".git").exists());
    match root {
        Some(root) => format!("worktree:{}:{base}", root.display()),
        None => base,
    }
}

/// Runs one command against the daemon: its action and the reply.
pub(crate) fn execute(command: &args::Command, settings: &Settings, cwd: &Path) -> (String, Reply) {
    if let args::Command::Screenshot(shot) = command
        && let Some(count) = shot.burst
    {
        return screenshot_burst(shot, count, settings, cwd);
    }
    if let args::Command::Keyboard(args::KeyboardArgs {
        action: args::KeyboardAction::Show { target },
    }) = command
    {
        return keyboard_show(target, settings, cwd);
    }
    let started = std::time::Instant::now();
    let request = match request::request(command, settings, cwd, client::request_id()) {
        Ok(request) => request,
        Err(failure) => return (String::new(), Reply::failed(failure)),
    };
    let action = request.command.action().to_owned();
    let mut reply = snapshot_retry(&action, || {
        client::call(&settings.endpoint, &request::line(&request)).unwrap_or_else(Reply::failed)
    });
    if let args::Command::Click(click) = command
        && click.scroll
        && reply.code.as_deref() == Some("element_offscreen")
        && let [target] = click.target.as_slice()
    {
        reply = click_after_scrolling(target, settings, cwd, reply, &request);
    }
    let strict = matches!(command, args::Command::Wait(wait) if wait.strict);
    let mut reply = if strict { strictly(reply) } else { reply };
    if let Some(path) = &settings.trace
        && let Err(error) = trace::append(
            &cwd.join(path),
            &action,
            settings,
            started.elapsed(),
            &reply,
        )
    {
        let note = format!(
            "trace append failed: {error}; the command already ran, do not retry it merely to recover the trace"
        );
        reply.warning = Some(
            reply
                .warning
                .map_or_else(|| note.clone(), |w| format!("{w}; {note}")),
        );
    }
    (action, reply)
}

/// `keyboard show TARGET`: reads the keyboard and taps the field only when it
/// is hidden, then reads it again, so it can be sent twice. Answers as
/// `keyboard status` does; fails with `keyboard_not_shown` when the tap
/// brought no keyboard.
fn keyboard_show(target: &str, settings: &Settings, cwd: &Path) -> (String, Reply) {
    let status = || {
        execute(
            &args::Command::Keyboard(args::KeyboardArgs {
                action: args::KeyboardAction::Status,
            }),
            settings,
            cwd,
        )
    };
    let (action, reply) = status();
    if !reply.success || reply.data["value"] == "visible" {
        return (action, reply);
    }
    let (_, tapped) = execute(
        &args::Command::Click(args::ClickArgs {
            expect_transient: None,
            wait_response: None,
            target: vec![target.to_owned()],
            points: None,
            pixels: None,
            hold: None,
            scroll: false,
            timeout: None,
            after: args::After {
                no_delta: true,
                ..args::After::default()
            },
        }),
        settings,
        cwd,
    );
    if !tapped.success {
        return (action, tapped);
    }
    let (action, reply) = status();
    if reply.success && reply.data["value"] != "visible" {
        let failure = Failure::new(
            "keyboard_not_shown",
            format!(
                "tapping {target} did not bring up the keyboard: it may not be a text field, or a hardware keyboard serves it; check with snapshot -i"
            ),
        );
        return (action, Reply::failed(failure));
    }
    (action, reply)
}

/// `screenshot --burst N`: N screenshots `--interval` ms apart, each its own
/// request, so a toast shown for a second or two is on one of them. The
/// answer is the first screenshot's data plus `burst`, every screenshot's
/// data in order; it stops at the first failure.
fn screenshot_burst(
    shot: &args::ScreenshotArgs,
    count: u32,
    settings: &Settings,
    cwd: &Path,
) -> (String, Reply) {
    let pause = std::time::Duration::from_millis(shot.interval.unwrap_or(200));
    let mut taken: Vec<Value> = Vec::new();
    for n in 1..=count {
        let path = shot.path.as_ref().map(|path| {
            let stem = path
                .file_stem()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
            let name = match path.extension() {
                Some(ext) => format!("{stem}-{n}.{}", ext.to_string_lossy()),
                None => format!("{stem}-{n}"),
            };
            path.with_file_name(name)
        });
        let single = args::ScreenshotArgs {
            path,
            burst: None,
            interval: None,
            diff: None,
            threshold: None,
            ignore: Vec::new(),
            quality: shot.quality,
            max_dimension: shot.max_dimension,
        };
        let (action, reply) = execute(&args::Command::Screenshot(single), settings, cwd);
        if !reply.success {
            return (action, reply);
        }
        taken.push(reply.data);
        if n < count {
            std::thread::sleep(pause);
        }
    }
    let mut data = taken.first().cloned().unwrap_or(Value::Null);
    data["burst"] = Value::Array(taken);
    (
        "screenshot".into(),
        Reply {
            success: true,
            data,
            error: None,
            code: None,
            warning: None,
        },
    )
}

/// `click --scroll` after an `element_offscreen` failure: scrolls `target`
/// into view, down and then up, and sends the same tap again once. When no
/// scroll brings it in, or the second tap fails, the answer is the failure
/// of that attempt with the first one's reason added, so what stopped the
/// tap is never hidden.
fn click_after_scrolling(
    target: &str,
    settings: &Settings,
    cwd: &Path,
    first: Reply,
    request: &::wire::Request,
) -> Reply {
    let scroll = |direction: &str| {
        execute(
            &args::Command::Scroll(args::ScrollArgs {
                direction: Some(direction.to_owned()),
                amount: None,
                selector: None,
                until: Some(target.to_owned()),
                timeout: None,
                after: args::After {
                    no_delta: true,
                    ..args::After::default()
                },
            }),
            settings,
            cwd,
        )
        .1
    };
    let mut scrolled = scroll("down");
    if !scrolled.success {
        scrolled = scroll("up");
    }
    if !scrolled.success {
        let mut failed = first;
        let note = format!(
            "--scroll could not bring {target} into view: {}",
            scrolled.error.unwrap_or_default()
        );
        failed.error = Some(format!("{}; {note}", failed.error.unwrap_or_default()));
        return failed;
    }
    let mut retried =
        client::call(&settings.endpoint, &request::line(request)).unwrap_or_else(Reply::failed);
    let note = "scrolled the element into view and tapped again (click --scroll)";
    if retried.success {
        retried.warning = Some(
            retried
                .warning
                .map_or_else(|| note.to_owned(), |w| format!("{w}; {note}")),
        );
    }
    retried
}

fn snapshot_retry(action: &str, mut call: impl FnMut() -> Reply) -> Reply {
    let reply = call();
    let transient = matches!(
        reply.code.as_deref(),
        Some("no_foreground" | "foreground_changed" | "snapshot_failed" | "busy")
    );
    if reply.success || !matches!(action, "snapshot" | "diff_snapshot") || !transient {
        return reply;
    }
    std::thread::sleep(std::time::Duration::from_millis(150));
    let mut retried = call();
    let note = "retried one transient snapshot read after 150ms; no input was replayed";
    retried.warning = Some(
        retried
            .warning
            .map_or_else(|| note.to_owned(), |w| format!("{w}; {note}")),
    );
    retried
}

/// The reply of `wait --settle --strict` (pass-4-fixes, design D4): a
/// settle that stopped at its timeout, which the daemon answers as a
/// success with `settled: false` and a warning, fails with
/// `settle_timeout`, the warning its message and its data kept, so that a
/// script tells it by the exit status; any other reply as it came.
fn strictly(reply: Reply) -> Reply {
    if !reply.success || reply.data["settled"] != Value::Bool(false) {
        return reply;
    }
    let message = reply
        .warning
        .clone()
        .unwrap_or_else(|| "the screen did not settle within the wait's timeout".to_owned());
    Reply {
        success: false,
        error: Some(message),
        code: Some(code::SETTLE_TIMEOUT.to_owned()),
        warning: None,
        ..reply
    }
}

/// Runs the CLI with `args`, the program name first, and returns the exit
/// status.
pub fn run(args: Vec<OsString>) -> i32 {
    trace::start();
    let started = Instant::now();
    let cwd = std::env::current_dir().unwrap_or_default();
    let terminal = trace::TerminalTrace::from_env(&cwd, trace::Source::Cli);
    let cli = match args::Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => {
            let exit = usage_error(&error, wants_json(&args));
            if exit != 0
                && let Some(trace) = &terminal
            {
                let code = if error.kind() == ErrorKind::InvalidSubcommand {
                    UNKNOWN_COMMAND
                } else {
                    code::INVALID_ARGUMENT
                };
                trace.record_with_code(
                    "invalid",
                    false,
                    Receipt::NOT_DISPATCHED,
                    started.elapsed(),
                    Some(code),
                );
            }
            return exit;
        }
    };
    let global = &cli.global;
    let config = match config::load(global.config.as_deref()) {
        Ok(config) => config,
        Err(message) => {
            if let Some(trace) = &terminal {
                trace.record_with_code(
                    "invalid",
                    false,
                    Receipt::NOT_DISPATCHED,
                    started.elapsed(),
                    Some(INVALID_CONFIG),
                );
            }
            let failure = Failure::new(INVALID_CONFIG, message);
            return finish(global.json, "", &Reply::failed(failure));
        }
    };
    let device = global.device.clone().or(config.device.clone());
    let auto_session = global.session.is_none() && config.session.is_none();
    let settings = Settings {
        auto_session,
        trace: global.trace.clone(),
        trace_label: global.trace_label.clone(),
        record: global.record.clone(),
        json: global.json || config.json.unwrap_or(false),
        session: global
            .session
            .clone()
            .or(config.session)
            .unwrap_or_else(|| default_session(device.as_deref())),
        platform: global.platform.clone().or(config.platform),
        device,
        force: global.force,
        default_timeout: global.default_timeout.or(config.default_timeout),
        endpoint: client::Endpoint {
            dir: client::socket_dir(global.socket_dir.as_deref()),
            daemon: global.daemon_bin.clone(),
            idle_timeout: global.idle_timeout.clone().or(config.idle_timeout),
            emulator_controller: global
                .emulator_controller
                .clone()
                .or(config.emulator_controller),
            drivers: config.drivers,
        },
    };
    match &cli.command {
        args::Command::Batch(batch) => {
            return batch::run_with_trace(batch, &settings, &cwd, terminal.as_ref());
        }
        args::Command::Help(help) => return help_topic(&help.topic, settings.json),
        args::Command::Doctor => return doctor_command(&settings),
        args::Command::Setup(setup) => return setup::run(setup),
        args::Command::Report(report) => {
            let reply = report::run(report, &settings, &cwd);
            return finish(settings.json, "report", &reply);
        }
        args::Command::Permission(permission) => {
            return finish(
                settings.json,
                "permission",
                &privacy::run(permission, &settings),
            );
        }
        args::Command::Device(device) => match &device.what {
            args::DeviceWhat::Connect { address } => {
                return finish(settings.json, "device_connect", &wireless::connect(address));
            }
            args::DeviceWhat::Pair { address, code } => {
                return finish(settings.json, "device_pair", &wireless::pair(address, code));
            }
            _ => {}
        },
        _ => {}
    }
    let pattern = match &cli.command {
        args::Command::Snapshot(snapshot) => {
            match snapshot.grep.as_deref().map(regex::Regex::new) {
                Some(Err(error)) => {
                    let failure = Failure::new(code::INVALID_ARGUMENT, format!("--grep: {error}"));
                    if let Some(trace) = &terminal {
                        trace.record_with_code(
                            "invalid",
                            false,
                            Receipt::NOT_DISPATCHED,
                            started.elapsed(),
                            Some(code::INVALID_ARGUMENT),
                        );
                    }
                    return finish(settings.json, "", &Reply::failed(failure));
                }
                Some(Ok(pattern)) => Some(pattern),
                None => None,
            }
        }
        _ => None,
    };
    let probe = record::probe(&cli.command, &settings);
    let (action, mut reply) = execute(&cli.command, &settings, &cwd);
    if let args::Command::Snapshot(snapshot) = &cli.command {
        trim_listing(&mut reply, pattern.as_ref(), snapshot.max_lines);
    }
    let action = match &cli.command {
        args::Command::Snapshot(snapshot) if snapshot.since.is_some() => "snapshot_since".into(),
        _ => action,
    };
    let (mut reply, receipt) = follow_up(&cli.command, &action, reply, &settings, true);
    record::step(&cli.command, probe, &mut reply, &settings, &cwd);
    if let Some(trace) = &terminal {
        let name = if action.is_empty() {
            "invalid"
        } else {
            &action
        };
        trace.record_with_code(
            name,
            reply.success,
            receipt,
            started.elapsed(),
            reply.code.as_deref(),
        );
    }
    finish_receipt(
        settings.json,
        &action,
        &reply,
        Receipt::applies_to(&action).then_some(receipt),
    )
}

/// A snapshot's listing cut to the lines that match `pattern` and to
/// `max_lines` of them, with a line that says how many it left out.
fn trim_listing(reply: &mut Reply, pattern: Option<&regex::Regex>, max_lines: Option<usize>) {
    let Some(listing) = reply.data["snapshot"].as_str() else {
        return;
    };
    if pattern.is_none() && max_lines.is_none() {
        return;
    }
    let mut lines: Vec<&str> = listing
        .lines()
        .filter(|line| pattern.is_none_or(|p| p.is_match(line)))
        .collect();
    let matching = if pattern.is_some() { "matching " } else { "" };
    let mut note = None;
    if let Some(max) = max_lines.filter(|max| *max < lines.len()) {
        note = Some(format!("({} more {matching}lines)", lines.len() - max));
        lines.truncate(max);
    } else if lines.is_empty() {
        note = Some("(no matching lines)".to_owned());
    }
    let mut trimmed = lines.join("\n");
    if let Some(note) = note {
        if !trimmed.is_empty() {
            trimmed.push('\n');
        }
        trimmed.push_str(&note);
    }
    reply.data["snapshot"] = trimmed.into();
}

/// The flags of an action that changes the screen, which answers with the
/// delta of what it led to.
fn after(command: &args::Command) -> Option<&args::After> {
    use args::Command::{Click, Fill, Press, Scroll, Swipe, Type};
    match command {
        Click(a) => Some(&a.after),
        Fill(a) => Some(&a.after),
        Type(a) => Some(&a.after),
        Press(a) => Some(&a.after),
        Swipe(a) => Some(&a.after),
        Scroll(a) => Some(&a.after),
        _ => None,
    }
}

/// What a secret text shows as.
pub const MASK: &str = "••••••";

/// `reply` with `secret` taken out of every string it holds, so that a text
/// an agent named a secret reaches neither the reply nor the screen listing
/// that follows an action, which shows a field's value.
pub fn redact(reply: &mut Reply, secret: &str) {
    if secret.is_empty() {
        return;
    }
    fn walk(value: &mut Value, secret: &str) {
        match value {
            Value::String(text) => *text = text.replace(secret, MASK),
            Value::Array(items) => items.iter_mut().for_each(|item| walk(item, secret)),
            Value::Object(map) => map.values_mut().for_each(|item| walk(item, secret)),
            _ => {}
        }
    }
    walk(&mut reply.data, secret);
    for text in [&mut reply.error, &mut reply.warning].into_iter().flatten() {
        *text = text.replace(secret, MASK);
    }
}

/// The text of a `fill` or `type` that named it a secret.
fn secret_of(command: &args::Command) -> Option<&str> {
    match command {
        args::Command::Fill(a) if a.secret => Some(&a.text),
        args::Command::Type(a) if a.secret => a.args.last().map(String::as_str),
        _ => None,
    }
}

/// A terminal reply and its input receipt, even when verification replaced
/// the original action reply. Secret text never reaches output or a trace.
pub(crate) fn follow_up(
    command: &args::Command,
    action: &str,
    reply: Reply,
    settings: &Settings,
    delta: bool,
) -> (Reply, Receipt) {
    let (mut followed, receipt) = followed(command, action, reply, settings, delta);
    if let Some(secret) = secret_of(command) {
        redact(&mut followed, secret);
    }
    (followed, receipt)
}

fn followed(
    command: &args::Command,
    action: &str,
    reply: Reply,
    settings: &Settings,
    delta: bool,
) -> (Reply, Receipt) {
    let receipt_action = if matches!(
        command,
        args::Command::Keyboard(args::KeyboardArgs {
            action: args::KeyboardAction::Show { .. },
        })
    ) {
        "keyboard_show"
    } else {
        action
    };
    let mut receipt = Receipt::from_reply(receipt_action, &reply);
    let expected = expectation(command);
    match command {
        args::Command::Link(link)
            if reply.success
                && ((link.wait_for.is_some() && reply.data["linked"].is_string())
                    || (link.expect_noop && reply.data["noop"] == true)) =>
        {
            receipt.verification = Verification::Confirmed;
        }
        args::Command::Open(open) if open.wait && reply.success => {
            receipt.verification = if reply.data["firstTreeMs"].is_number() {
                Verification::Confirmed
            } else {
                Verification::Unverified
            };
        }
        args::Command::Click(click) => {
            if (click.wait_response.is_some() && !reply.data["responseMs"].is_number())
                || (click.expect_transient.is_some() && reply.data["transientVerified"] != true)
            {
                receipt.add_verification(Verification::Unverified);
            }
        }
        _ => {}
    }
    if !reply.success {
        if expected.is_some() {
            receipt.add_verification(Verification::Unverified);
        }
        return (reply, receipt);
    }
    if let Some((text, gone)) = expected {
        let (verdict, failure) = check_expectation(text, gone, action, settings);
        receipt.add_verification(verdict);
        if let Some((reply, observation)) = failure {
            receipt.observation = observation;
            return (reply, receipt);
        }
    }
    let observed = match command {
        args::Command::Wait(wait) => !wait.after.no_delta && waits_on(wait),
        _ => after(command).is_some_and(|flags| !flags.no_delta),
    };
    if !delta || !observed {
        return (reply, receipt);
    }
    let reply = if matches!(command, args::Command::Wait(_)) {
        with_listing(reply, settings)
    } else {
        with_delta(reply, settings)
    };
    receipt.observation = if Receipt::has_snapshot(&reply) {
        Observation::Available
    } else {
        Observation::Unavailable
    };
    (reply, receipt)
}

/// The condition the caller explicitly wants verified after an action.
fn expectation(command: &args::Command) -> Option<(&str, bool)> {
    let flags = match command {
        args::Command::Wait(wait) => &wait.after,
        _ => after(command)?,
    };
    match (&flags.expect, &flags.expect_gone) {
        (Some(text), _) => Some((text, false)),
        (None, Some(text)) => Some((text, true)),
        _ => None,
    }
}

/// How long `--expect` waits when no timeout is set, in ms.
const EXPECT_MS: u64 = 3000;

/// The postcondition's verdict and, on failure, the reply and whether a
/// separate listing could be read. A diagnostic is never grounds for a pass.
fn check_expectation(
    text: &str,
    gone: bool,
    action: &str,
    settings: &Settings,
) -> (Verification, Option<(Reply, Observation)>) {
    let timeout = settings.default_timeout.unwrap_or(EXPECT_MS);
    let state = if gone { "hidden" } else { "visible" };
    let waited = ask(
        settings,
        wire::Command::Wait(wire::Wait {
            text: Some(text.to_owned()),
            state: state.to_owned(),
            timeout: Some(timeout).into(),
            ..wire::Wait::default()
        }),
    );
    let verdict = Receipt::wait_result(waited.as_ref());
    let says = match verdict {
        Verification::Confirmed => return (verdict, None),
        Verification::Unmet => {
            let observation = if gone { "still shows" } else { "did not show" };
            format!("{text:?} {observation} within {timeout} ms of the action")
        }
        _ => {
            let reason = waited
                .as_ref()
                .and_then(|r| r.code.as_deref())
                .unwrap_or("no usable wait reply");
            format!("could not verify that {text:?} was {state} ({reason})")
        }
    };
    let diagnostic = waited
        .filter(|wait| {
            wait.code.as_deref() == Some("wait_timeout") && wait.data["snapshot"].is_string()
        })
        .or_else(|| {
            let request = follow_up_request(
                settings,
                wire::Command::Snapshot(wire::Snapshot {
                    interactive: true,
                    ..wire::Snapshot::default()
                }),
            );
            client::observe_once(
                &settings.endpoint,
                &request::line(&request),
                client::Data::Whole,
                Duration::from_millis(500),
            )
            .filter(|r| r.success)
        })
        .and_then(|mut screen| {
            trim_listing(&mut screen, None, Some(WAIT_LISTING_LINES));
            screen.data["snapshot"]
                .as_str()
                .map(|listing| format!("the screen shows:\n{}", listing.trim_end()))
        });
    let observation = if diagnostic.is_some() {
        Observation::Available
    } else {
        Observation::Unavailable
    };
    let reply = Reply::failed(Failure::new(
        code::EXPECTATION_FAILED,
        format!(
            "after {action}, {says}; {}",
            diagnostic
                .as_deref()
                .unwrap_or("screen snapshot unavailable")
        ),
    ));
    (verdict, Some((reply, observation)))
}

fn follow_up_request(settings: &Settings, command: wire::Command) -> wire::Request {
    let mut request = request::bare(command, &settings.session, client::request_id());
    request.platform = settings.platform.as_ref().map(|p| p.to_ascii_lowercase());
    request.device = settings.device.clone();
    request.default_timeout = settings.default_timeout.into();
    request
}

/// `command` asked of the daemon for the session's target; `None` when it
/// could not be had.
fn ask(settings: &Settings, command: wire::Command) -> Option<Reply> {
    let request = follow_up_request(settings, command);
    client::call(&settings.endpoint, &request::line(&request)).ok()
}

/// Whether `wait` is for an element or text rather than a time, a settle
/// or a change.
fn waits_on(wait: &args::WaitArgs) -> bool {
    !wait.settle
        && !wait.change
        && (!wait.text.is_empty()
            || wait
                .target
                .as_ref()
                .is_some_and(|t| t.parse::<u64>().is_err()))
}

/// The most lines of the listing a wait adds to its answer.
const WAIT_LISTING_LINES: usize = 60;

/// `reply` of a wait that found its element or text, with the screen's
/// interactive listing and its refs, so that what a search or a load brought
/// needs no snapshot of its own. A listing that cannot be had leaves the
/// reply as it was.
fn with_listing(mut reply: Reply, settings: &Settings) -> Reply {
    let Some(mut listing) = ask(
        settings,
        wire::Command::Snapshot(wire::Snapshot {
            interactive: true,
            ..wire::Snapshot::default()
        }),
    )
    .filter(|r| r.success && r.data["snapshot"].is_string()) else {
        return reply;
    };
    trim_listing(&mut listing, None, Some(WAIT_LISTING_LINES));
    if let Value::Object(data) = &mut reply.data {
        data.insert(
            "after".to_owned(),
            serde_json::json!({"snapshot": listing.data["snapshot"]}),
        );
    }
    reply
}

/// `reply` with `after`: the screen's delta, as `snapshot -i --delta` gives
/// it, so that an agent needs no snapshot after an action. It is read right
/// after the action's first effect, which the action's own reply waited for,
/// and not after a settle: a frame signal says the screen changed, not that
/// it stopped, and a screen that never rests, a carousel or a banner, made
/// every action wait the 3 s a settle gives up after. An agent that needs
/// content that comes later asks for it, with `--expect TEXT`, `wait --text`
/// or `wait --settle`. A delta that cannot be had leaves the reply as it
/// was.
fn with_delta(mut reply: Reply, settings: &Settings) -> Reply {
    let delta = wire::Command::Snapshot(wire::Snapshot {
        interactive: true,
        delta: true,
        ..wire::Snapshot::default()
    });
    let Some(delta) = ask(settings, delta).filter(|r| r.success && Receipt::has_snapshot(r)) else {
        return reply;
    };
    if let Value::Object(data) = &mut reply.data {
        let mut after = serde_json::json!({"snapshot": delta.data["snapshot"]});
        if let Some(new_text) = delta.data.get("newText") {
            after["newText"] = new_text.clone();
        }
        data.insert("after".to_owned(), after);
    }
    reply
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_secret_is_taken_out_of_the_reply_and_the_listing_after_it() {
        let mut reply = super::client::Reply {
            success: true,
            data: serde_json::json!({"text": "pw1", "after": {"snapshot": "- searchbox \"Search\": pw1"}}),
            error: None,
            code: None,
            warning: Some("field shows pw1".into()),
        };
        super::redact(&mut reply, "pw1");
        assert!(!reply.data.to_string().contains("pw1"), "{}", reply.data);
        assert_eq!(reply.warning.as_deref(), Some("field shows ••••••"));
    }

    #[test]
    fn only_known_transient_snapshot_reads_are_retried_once() {
        use super::*;
        for (action, code, expected_calls) in [
            ("snapshot", "snapshot_failed", 2),
            ("snapshot", "tree_read_failed", 1),
            ("click", "snapshot_failed", 1),
            ("snapshot", "cancelled", 1),
        ] {
            let mut calls = 0;
            let reply = snapshot_retry(action, || {
                calls += 1;
                Reply::failed(Failure::new(code, "test read failure"))
            });
            assert_eq!(calls, expected_calls);
            assert!(!reply.success);
        }
        let mut calls = 0;
        let reply = snapshot_retry("snapshot", || {
            calls += 1;
            if calls == 1 {
                Reply::failed(Failure::new("no_foreground", "app launching"))
            } else {
                Reply {
                    success: true,
                    data: Value::Null,
                    error: None,
                    code: None,
                    warning: None,
                }
            }
        });
        assert!(reply.success);
        assert_eq!(calls, 2);
        assert!(reply.warning.unwrap().contains("no input was replayed"));
    }
}
