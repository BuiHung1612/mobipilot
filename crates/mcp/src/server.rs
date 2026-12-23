//! The server: rmcp's handler over the tool table (design D2 and D4 of the
//! `mcp-server` change), written against the handler trait rather than
//! rmcp's tool macros, since every tool's definition comes from the table.
//! Each call is one request on the daemon's socket through the CLI's client
//! (`crates/cli/src/client.rs`): a connection of its own, with the retries
//! the CLI makes, and the reply awaited on the runtime's blocking pool, so
//! the runtime's one thread keeps serving the other requests meanwhile. The
//! daemon's version is checked on the server's first call and again only
//! after a call that found no daemon listening, which starts one of this
//! build as the CLI's first command does (`call_checked`, design D3 of
//! `profiling`).
//!
//! While a call waits for the daemon (design D7), the handler watches three
//! things beside the reply, the same for every tool: a tick every 5 s, on
//! which a client whose request carries a progress token gets a progress
//! notification naming the tool, the seconds elapsed and what the call waits
//! for; the request's cancellation token, which a client's cancellation
//! fires, on which the server sends the daemon the session's `cancel` and
//! lets the call go; and the bound, [`Options::bound`], 5 s past which a
//! call the daemon has not answered gets the same `cancel`, the daemon's
//! reply within 5 s more being its answer, else an execution error.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cli::client::{Data, Endpoint, Failure, Reply};
use cli::receipt::{Dispatch, Observation, Receipt, Verification};
use cli::trace::{Source, TerminalTrace};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, MetaObject, PaginatedRequestParams, ProgressNotificationParam,
    ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Map, Value, json};

use crate::sessions::{self, Sessions};
use crate::tools::{Call, IF_CHANGED, Profile, Tool};
use crate::{instructions, results};

#[path = "checkpoint.rs"]
mod checkpoint;

/// The server's name, as `initialize` and `server/discover` answer it.
pub const NAME: &str = "mobipilot-mcp";

/// How often a running call reports its progress.
const PROGRESS: Duration = Duration::from_secs(5);

/// How long past the bound the server waits for the daemon's reply before
/// it cancels the call, and how long after the cancel before it gives the
/// call up.
const GRACE: Duration = Duration::from_secs(5);

/// How long an expectation waits for its text after the action, in
/// ms, as the CLI's `--expect` does, and the most lines of the screen a
/// failed one names.
const EXPECT_MS: u64 = 3000;
const LISTING_LINES: usize = 60;
const LISTING_BYTES: usize = 8192;
/// An optional diagnostic must not spend the daemon client's ordinary long
/// transport timeout, restart a daemon, or delay returning a dispatch receipt.
const OBSERVE_MAX: Duration = Duration::from_secs(1);
const WAIT_REPLY_ROOM: Duration = Duration::from_secs(1);

/// How far before the bound a batch starts no further step.
const BATCH_ROOM: Duration = Duration::from_secs(10);

/// What the command line set.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// The bound of a call (design D7): less a margin, the cap of a timeout
    /// the call names, a call that names none sending none (design D7 of
    /// `real-app-fixes`); and the point past which a call the daemon has
    /// not answered is cancelled.
    pub bound: Duration,
    /// The tools served (design D10).
    pub profile: Profile,
    /// Whether each tool carries an `outputSchema`, its reply struct's, and
    /// each successful result a `structuredContent`, the reply's data
    /// (design D5).
    pub structured: bool,
}

fn warn(reply: &mut Reply, note: &str) {
    reply.warning = Some(match reply.warning.take() {
        Some(warning) => format!("{warning}; {note}"),
        None => note.to_owned(),
    });
}

/// The refusal of a call that names arguments its tool does not take.
fn unknown_reply(tool: &str, unknown: &[String]) -> Reply {
    Reply::failed(Failure::new(
        cli::code::INVALID_ARGUMENT,
        format!(
            "{tool} takes no argument named {}; see its input schema in tools/list",
            unknown.join(", ")
        ),
    ))
}

/// Refuse malformed guards at the RPC boundary, before the tool table
/// would discard wrong types or give precedence to one of two guards.
fn refused(
    tool: &Tool,
    definition: &rmcp::model::Tool,
    args: &Map<String, Value>,
) -> Option<Reply> {
    let unknown = Tool::unknown_arguments(definition, args);
    if !unknown.is_empty() {
        return Some(unknown_reply(tool.name, &unknown));
    }
    let given = |name| args.get(name).filter(|v| !v.is_null());
    let bad_text =
        |name| given(name).is_some_and(|v| v.as_str().is_none_or(|t| t.trim().is_empty()));
    let bad_flag = |name| args.get(name).is_some_and(|v| !v.is_boolean());
    let invalid = if tool.action == "batch" {
        if args
            .get("steps")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
        {
            Some("batch needs a nonempty array of steps")
        } else if bad_flag("bail") || bad_flag("snapshot") {
            Some("batch bail and snapshot must be boolean flags")
        } else {
            checkpoint::parse(args).err()
        }
    } else if bad_text("expect") || bad_text("expectGone") {
        Some("expect and expectGone must be nonempty text")
    } else if given("expect").is_some() && given("expectGone").is_some() {
        Some("use expect or expectGone, not both")
    } else if bad_flag("snapshot") {
        Some("snapshot must be a boolean flag")
    } else if tool.action == "link"
        && (bad_text("waitFor")
            || bad_flag("expectNoop")
            || (given("waitFor").is_some() && args.get("expectNoop") == Some(&Value::Bool(true))))
    {
        Some("link takes a nonempty waitFor selector or the expectNoop boolean flag, not both")
    } else if tool.action == "open" && bad_flag("wait") {
        Some("open wait must be a boolean flag")
    } else if tool.action == "click"
        && (bad_text("expectTransient") || given("waitResponse").is_some_and(|v| !v.is_u64()))
    {
        Some("click expectTransient needs nonempty text and waitResponse takes milliseconds")
    } else {
        None
    }?;
    Some(Reply::failed(Failure::new(
        cli::code::INVALID_ARGUMENT,
        invalid,
    )))
}

/// An action result and its terminal evidence. The machine receipt does not
/// change the typed data or the success bit; even a failed guard retains
/// the result of the original action.
struct Step {
    result: CallToolResult,
    data: Value,
    code: Option<String>,
    receipt: Receipt,
    observed: bool,
    blocks_batch: bool,
}

#[derive(Default)]
struct Aftermath {
    failure: Option<Reply>,
    screen: Option<Reply>,
    verification_code: Option<String>,
    observation_code: Option<String>,
}

/// Scope a timeout diagnostic and discard excess text even when one line is huge.
fn bounded_listing(text: &str) -> String {
    let end = text.floor_char_boundary(text.len().min(LISTING_BYTES));
    let lines: Vec<_> = text[..end].lines().take(LISTING_LINES + 1).collect();
    let shown = lines.len().min(LISTING_LINES);
    let mut bounded = lines[..shown].join("\n");
    if shown < lines.len() || end < text.len() {
        bounded.push_str("\n(screen excerpt truncated)");
    }
    bounded
}

/// A text wait's daemon timeout already contains a bounded listing and
/// registered refs. Reuse it instead of taking a second screen. The last
/// separator in the first line is the daemon's, not one in the quoted
/// selector; only accept its revision header, not arbitrary error text.
fn timeout_listing(wait: &Reply) -> Option<String> {
    if wait.code.as_deref() != Some("wait_timeout") {
        return None;
    }
    if let Some(snapshot) = wait.data["snapshot"].as_str() {
        return Some(bounded_listing(snapshot));
    }
    const SEPARATOR: &str = "; the screen now shows revision ";
    let error = wait.error.as_deref()?;
    let end = error.lines().next()?.rfind(SEPARATOR)? + SEPARATOR.len();
    let evidence = &error[end..];
    let (revision, header) = evidence.lines().next()?.split_once(", ")?;
    revision.parse::<u64>().ok()?;
    if !header.contains(" windows, ") || !header.ends_with(':') {
        return None;
    }
    Some(bounded_listing(&format!("revision {evidence}")))
}

/// A host can consume these fields without changing any tool's typed result
/// schema. Text still names actionable uncertainty to clients that omit _meta.
fn receipt_meta(receipt: Receipt, code: Option<&str>, after: &Aftermath) -> Map<String, Value> {
    let mut meta = Map::new();
    meta.insert("receipt".into(), json!(receipt));
    for (key, value) in [
        ("code", code),
        ("verificationCode", after.verification_code.as_deref()),
        ("observationCode", after.observation_code.as_deref()),
    ] {
        if let Some(value) = value {
            meta.insert(key.into(), value.into());
        }
    }
    meta
}

/// The server: the daemon's endpoint, its sessions and the tools'
/// definitions, shared by every call.
#[derive(Clone)]
pub struct Server(Arc<Shared>);

pub struct Shared {
    pub endpoint: Endpoint,
    /// Whether a call found the daemon of this build serving, so that the
    /// calls after it go straight to the socket.
    checked: cli::client::Checked,
    /// The session the server minted, `mcp-<pid>`, which a call's
    /// `session` overrides, and the targets its calls' sessions hold.
    pub sessions: Sessions,
    pub options: Options,
    /// The directory relative paths are taken from.
    cwd: PathBuf,
    /// Each tool the profile serves, with its definition.
    tools: Vec<(&'static Tool, rmcp::model::Tool)>,
    /// The instructions card, as `initialize` and `server/discover` carry
    /// it.
    card: String,
    trace: Option<TerminalTrace>,
}

impl Server {
    pub fn new(endpoint: Endpoint, session: String, cwd: PathBuf, options: Options) -> Server {
        let tools = crate::tools::TOOLS
            .iter()
            .filter(|tool| options.profile.serves(tool))
            .map(|tool| (tool, tool.definition(options.structured)))
            .collect();
        let trace = TerminalTrace::from_env(&cwd, Source::Mcp);
        Server(Arc::new(Shared {
            endpoint,
            checked: cli::client::Checked::default(),
            sessions: Sessions::new(session),
            options,
            cwd,
            tools,
            card: instructions::card(options.profile, options.bound),
            trace,
        }))
    }

    pub fn shared(&self) -> &Shared {
        &self.0
    }

    /// Runs `call` of `tool` and answers with its result, a successful one
    /// carrying the reply's data as structured content when the server
    /// runs with `--structured`.
    async fn run(&self, tool: &'static Tool, call: Call) -> Result<CallToolResult, ErrorData> {
        let by = tokio::time::Instant::now() + self.0.options.bound;
        let (mut result, data) = self.answer(tool, call, by).await?;
        if self.0.options.structured && result.is_error != Some(true) {
            result.structured_content = Some(results::structured(data));
        }
        Ok(result)
    }

    /// Runs `call` of `tool`: its result, and the data a structured result
    /// carries.
    async fn answer(
        &self,
        tool: &'static Tool,
        call: Call,
        by: tokio::time::Instant,
    ) -> Result<(CallToolResult, Value), ErrorData> {
        if tool.action == "help" {
            let text = results::lines(&instructions::help());
            let data = serde_json::json!({"help": text});
            let result = CallToolResult::success(vec![ContentBlock::text(text)]);
            return Ok((result, data));
        }
        if tool.action == "doctor" {
            let probe = cli::doctor::System {
                endpoint: self.0.endpoint.clone(),
                session: call.session.unwrap_or_else(|| self.0.sessions.own.clone()),
            };
            let report = blocking(move || cli::doctor::run_checks(&probe)).await?;
            return Ok((results::doctor(&report), report.to_json()));
        }
        if tool.action == "batch" {
            return self.batch(call, by).await;
        }
        let step = self.act(tool, call, by, &[]).await;
        Ok((step.result, step.data))
    }

    /// Runs the action exactly once, then observes what came of it. Neither
    /// a failed wait nor an unavailable screen can erase its dispatch.
    async fn act(
        &self,
        tool: &'static Tool,
        mut call: Call,
        by: tokio::time::Instant,
        previous_secrets: &[String],
    ) -> Step {
        let started = Instant::now();
        let secret = (call.line.get("secret") == Some(&Value::Bool(true)))
            .then(|| {
                call.line
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .flatten();
        let flag = |key| call.line.get(key) == Some(&Value::Bool(true));
        let open_wait = tool.action == "open" && flag("wait");
        let link_wait =
            tool.action == "link" && call.line.get("waitFor").is_some_and(Value::is_string);
        let link_noop = tool.action == "link" && flag("expectNoop");
        let response_wait = tool.action == "click" && call.line.contains_key("waitResponse");
        let transient = tool.action == "click"
            && call
                .line
                .get("expectTransient")
                .is_some_and(Value::is_string);
        let mut reply = self
            .send(std::mem::take(&mut call.line))
            .await
            .unwrap_or_else(|_| {
                Reply::failed(Failure::new(
                    "internal",
                    "the daemon exchange failed; the input may have reached the device",
                ))
            });
        let mut receipt = Receipt::from_reply(tool.action, &reply);
        let guard = call.after.expectation().is_some();
        if !reply.success && guard {
            receipt.add_verification(Verification::Unverified);
        }
        let mut incomplete_native_guard = false;
        if open_wait || link_wait || link_noop {
            let observed = reply.success
                && ((open_wait && reply.data["firstTreeMs"].is_number())
                    || (link_wait && reply.data["linked"].is_string())
                    || (link_noop && reply.data["noop"] == true));
            incomplete_native_guard = !observed;
            if observed {
                receipt.verification = Verification::Confirmed;
            } else {
                receipt.add_verification(Verification::Unverified);
            }
        }
        if (response_wait && !reply.data["responseMs"].is_number())
            || (transient && reply.data["transientVerified"] != true)
        {
            incomplete_native_guard = true;
            receipt.add_verification(Verification::Unverified);
        }
        if let Some(said) = results::delivery(tool.action, &reply) {
            warn(&mut reply, said);
        }
        if !call.capped.is_empty() {
            warn(&mut reply, &call.capped.join("; "));
        }
        if let Some(session) = &call.session {
            self.0.sessions.record(session, tool.action, &reply);
        }
        let mut after = if reply.success && !call.after.is_empty() {
            self.after(&call, by, &mut receipt).await
        } else {
            Aftermath::default()
        };
        // An explicit secret in this or an earlier executed batch step can
        // be echoed by an optional listing or diagnostic of a later step.
        for secret in previous_secrets.iter().chain(secret.iter()) {
            cli::redact(&mut reply, secret);
            if let Some(failure) = &mut after.failure {
                cli::redact(failure, secret);
            }
            if let Some(screen) = &mut after.screen {
                cli::redact(screen, secret);
            }
        }
        if after.failure.is_none()
            && let Some(code) = &after.observation_code
        {
            warn(
                &mut reply,
                &format!(
                    "screen observation unavailable ({code}); the action's result is unchanged"
                ),
            );
        }
        let terminal = after.failure.as_ref().unwrap_or(&reply);
        let mut result = if tool.action == "screenshot" && terminal.success {
            let unchanged = call.session.as_ref().is_some_and(|session| {
                terminal.data["image"].as_str().is_some_and(|image| {
                    self.0
                        .sessions
                        .screenshot(session, call.device.as_deref(), image)
                })
            });
            results::screenshot(terminal, unchanged && call.flag(IF_CHANGED))
        } else {
            results::of(tool.action, terminal)
        };
        if let Some(screen) = &after.screen {
            result = results::then(result, screen);
        }
        if Receipt::applies_to(tool.action) || !call.after.is_empty() {
            let mut meta = receipt_meta(receipt, terminal.code.as_deref(), &after);
            if after.failure.is_some() {
                meta.insert(
                    "actionResult".into(),
                    results::structured(reply.data.clone()),
                );
            }
            result.meta = Some(MetaObject(meta));
        }
        if let Some(trace) = &self.0.trace {
            trace.record_with_code(
                tool.action,
                terminal.success,
                receipt,
                started.elapsed(),
                terminal.code.as_deref(),
            );
        }
        let blocks_batch = (!reply.success && receipt.dispatch == Dispatch::Unknown)
            || incomplete_native_guard
            || (guard && !terminal.success);
        Step {
            result,
            code: terminal.code.clone(),
            data: reply.data,
            receipt,
            // Available or unavailable both mean this step already handled
            // observation, so a terminating batch must not try it again.
            observed: receipt.observation != Observation::NotRequested,
            blocks_batch,
        }
    }

    /// Wait for the requested marker using the same deadline as the call.
    /// No settle, retry, or event-wait precedes the condition.
    async fn after(
        &self,
        call: &Call,
        by: tokio::time::Instant,
        receipt: &mut Receipt,
    ) -> Aftermath {
        let mut after = Aftermath::default();
        if let Some((text, gone)) = call.after.expectation() {
            let state = if gone { "hidden" } else { "visible" };
            let left = by.saturating_duration_since(tokio::time::Instant::now());
            let ms = (left.as_millis() as u64).min(EXPECT_MS);
            let waited = self
                .wait_after(
                    call,
                    json!({"text": text, "state": state, "timeout": ms}),
                    by,
                )
                .await;
            let verdict = Receipt::wait_result(Some(&waited));
            receipt.add_verification(verdict);
            if verdict != Verification::Confirmed {
                after.verification_code = waited.code.clone();
                let mut diagnostic = timeout_listing(&waited);
                if diagnostic.is_none() {
                    match self.observe(call, false, by).await {
                        Ok(screen) => {
                            diagnostic = screen.data["snapshot"].as_str().map(bounded_listing);
                        }
                        Err(code) => after.observation_code = Some(code),
                    }
                }
                receipt.observation = if diagnostic.is_some() {
                    Observation::Available
                } else {
                    Observation::Unavailable
                };
                let says = if verdict == Verification::Unmet {
                    let problem = if gone { "still shows" } else { "did not show" };
                    format!("{text:?} {problem} within {ms} ms of the action")
                } else {
                    let code = waited.code.as_deref().unwrap_or("no_usable_wait_reply");
                    format!("could not verify whether {text:?} was {state} ({code})")
                };
                let observed = diagnostic.map_or_else(
                    || {
                        let code = after
                            .observation_code
                            .as_deref()
                            .unwrap_or("no_usable_snapshot");
                        format!("screen observation unavailable ({code})")
                    },
                    |listing| format!("the screen shows:\n{listing}"),
                );
                let sent = match receipt.dispatch {
                    Dispatch::Accepted => {
                        "the action was already dispatched; inspect or wait without replaying it"
                    }
                    Dispatch::Unknown => "delivery is unknown; inspect before repeating the action",
                    _ => "inspect the current state before taking another action",
                };
                after.failure = Some(Reply::failed(Failure::new(
                    cli::code::EXPECTATION_FAILED,
                    format!("{says}; {sent}; {observed}"),
                )));
                return after;
            }
        }
        if call.after.snapshot
            && (call.after.expectation().is_some() || receipt.observation != Observation::Available)
        {
            match self.observe(call, true, by).await {
                Ok(screen) => {
                    receipt.observation = Observation::Available;
                    after.screen = Some(screen);
                }
                Err(code) => {
                    receipt.observation = Observation::Unavailable;
                    after.observation_code = Some(code);
                }
            }
        }
        after
    }

    /// Build a read request in the action's session/on the same target.
    fn read_line(&self, call: &Call, name: &str, mut args: Value) -> Option<Map<String, Value>> {
        let (tool, definition) = self.0.tools.iter().find(|(tool, _)| tool.name == name)?;
        if let Some(object) = args.as_object_mut() {
            for (key, value) in [("session", &call.session), ("device", &call.device)] {
                if let Some(value) = value {
                    object.insert(key.to_owned(), value.clone().into());
                }
            }
        }
        let args = args.as_object()?;
        Some(
            tool.call(
                definition,
                args,
                &self.0.sessions.own,
                &self.0.cwd,
                self.0.options.bound,
            )
            .line,
        )
    }

    async fn wait_after(&self, call: &Call, args: Value, by: tokio::time::Instant) -> Reply {
        let no_reply = |code: &str| {
            Reply::failed(Failure::new(
                code,
                "no usable reply from the verification wait",
            ))
        };
        let Some(line) = self.read_line(call, "wait", args) else {
            return no_reply(cli::code::INVALID_ARGUMENT);
        };
        let ms = line
            .get("timeout")
            .and_then(Value::as_u64)
            .unwrap_or(EXPECT_MS);
        let now = tokio::time::Instant::now();
        if now >= by {
            return no_reply(cli::code::DAEMON_TIMEOUT);
        }
        let deadline = by.min(now + Duration::from_millis(ms) + WAIT_REPLY_ROOM);
        match tokio::time::timeout_at(deadline, self.send(line)).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => no_reply("internal"),
            Err(_) => no_reply(cli::code::DAEMON_TIMEOUT),
        }
    }

    /// One bounded, existing-daemon-only screen read. Even when it fails
    /// the action result remains usable; no reconnect/redispatch follows.
    async fn observe(
        &self,
        call: &Call,
        delta: bool,
        by: tokio::time::Instant,
    ) -> Result<Reply, String> {
        let line = self
            .read_line(call, "snapshot", json!({"delta": delta}))
            .ok_or_else(|| "snapshot_not_served".to_owned())?;
        let now = tokio::time::Instant::now();
        let budget = OBSERVE_MAX.min(by.saturating_duration_since(now));
        if budget.is_zero() {
            return Err(cli::code::DAEMON_TIMEOUT.to_owned());
        }
        let endpoint = self.0.endpoint.clone();
        let work = blocking(move || {
            cli::client::observe_once(&endpoint, &line, Data::WithoutRefs, budget)
        });
        match tokio::time::timeout_at(now + budget, work).await {
            Ok(Ok(Some(reply))) if reply.success && Receipt::has_snapshot(&reply) => Ok(reply),
            Ok(Ok(Some(reply))) => Err(reply
                .code
                .unwrap_or_else(|| "no_usable_snapshot".to_owned())),
            _ => Err("snapshot_unavailable".to_owned()),
        }
    }

    /// Runs the steps of a `batch` in order, each as the call of its tool
    /// would be, and answers with every step's result and the screen's
    /// delta after the last. A failed guard or unknown delivery always
    /// stops; `bail: false` only continues other failures. No step starts
    /// too near the bound.
    async fn batch(
        &self,
        call: Call,
        by: tokio::time::Instant,
    ) -> Result<(CallToolResult, Value), ErrorData> {
        let started = std::time::Instant::now();
        let steps = call.line["steps"].as_array().cloned().unwrap_or_default();
        let checkpoint = checkpoint::parse(&call.line)
            .map_err(|message| ErrorData::invalid_params(message.to_owned(), None))?;
        if checkpoint.is_some() && self.0.options.profile != Profile::All {
            return Err(ErrorData::invalid_params(
                "checkpoint is not served by the read-only profile",
                None,
            ));
        }
        let bail = call.line.get("bail") != Some(&Value::Bool(false));
        let snapshot = call.line.get("snapshot") != Some(&Value::Bool(false));
        let room = self.0.options.bound.saturating_sub(BATCH_ROOM);
        let total = steps.len();
        let (mut texts, mut data) = (Vec::new(), Vec::new());
        let mut failed = false;
        let mut last = None;
        let mut secrets = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            let n = index + 1;
            if started.elapsed() >= room {
                texts.push(format!(
                    "⚠ stopped before step {n} of {total}: the server's bound of {} s is near",
                    self.0.options.bound.as_secs()
                ));
                failed = true;
                break;
            }
            let mut arguments = step.as_object().cloned().unwrap_or_default();
            let name = arguments
                .remove("tool")
                .and_then(|name| name.as_str().map(str::to_owned))
                .unwrap_or_default();
            let found = self.0.tools.iter().find(|(tool, _)| {
                tool.name == name && !crate::tools::STANDALONE.contains(&tool.name)
            });
            if name == "checkpoint" {
                let outcome = checkpoint::run(
                    self,
                    &call,
                    checkpoint.clone().expect("terminal checkpoint preflight"),
                    by,
                    &secrets,
                )
                .await;
                texts.push(format!("[{n}/{total}] checkpoint\n{}", outcome.text));
                data.push(outcome.entry);
                failed |= !outcome.pass;
                // Do not infer an outcome from a separate later listing or
                // take a second snapshot using a prefix step's device.
                last = None;
                break;
            }
            let Some((tool, definition)) = found else {
                texts.push(format!(
                    "✗ step {n} of {total}: {name:?} is no tool a step can be"
                ));
                failed = true;
                break;
            };
            if let Some(reply) = refused(tool, definition, &arguments) {
                texts.push(format!(
                    "✗ step {n} of {total}: {}",
                    reply.error.as_deref().unwrap_or_default()
                ));
                data.push(json!({
                    "tool": name, "success": false, "code": reply.code,
                    "receipt": Receipt::NOT_DISPATCHED,
                }));
                if let Some(trace) = &self.0.trace {
                    trace.record_with_code(
                        tool.action,
                        false,
                        Receipt::NOT_DISPATCHED,
                        Duration::ZERO,
                        reply.code.as_deref(),
                    );
                }
                failed = true;
                break;
            }
            for key in ["session", "device"] {
                if let Some(value) = call.line.get(key)
                    && !arguments.contains_key(key)
                {
                    arguments.insert(key.to_owned(), value.clone());
                }
            }
            let step_call = tool.call(
                definition,
                &arguments,
                &self.0.sessions.own,
                &self.0.cwd,
                self.0.options.bound,
            );
            let (session, device) = (step_call.session.clone(), step_call.device.clone());
            let secret = (step_call.line.get("secret") == Some(&Value::Bool(true)))
                .then(|| {
                    step_call
                        .line
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .flatten();
            let step = self.act(tool, step_call, by, &secrets).await;
            if let Some(secret) = secret {
                secrets.push(secret);
            }
            let ok = step.result.is_error != Some(true);
            texts.push(format!(
                "[{n}/{total}] {name}\n{}",
                results::text_of(&step.result)
            ));
            let mut entry =
                json!({"tool": name, "success": ok, "result": results::structured(step.data)});
            if Receipt::applies_to(tool.action) {
                entry["receipt"] = json!(step.receipt);
            }
            if let Some(code) = step.code {
                entry["code"] = code.into();
            }
            if let Some(meta) = step.result.meta {
                for key in ["verificationCode", "observationCode"] {
                    if let Some(value) = meta.0.get(key) {
                        entry[key] = value.clone();
                    }
                }
            }
            data.push(entry);
            last = Some((tool, session, device, step.observed));
            if step.blocks_batch {
                failed = true;
                if ok && n < total {
                    texts.push(format!(
                        "⚠ stopped before step {} of {total}: the preceding dispatch or requested condition was not confirmed",
                        n + 1
                    ));
                }
                break;
            }
            if !ok {
                failed = true;
                if bail {
                    break;
                }
            }
        }
        let mut batch_observation = None;
        if let Some((tool, session, device, observed)) = last
            && snapshot
            && !observed
            && tool.effect == crate::tools::Effect::Acts
        {
            let screen_call = Call {
                session,
                device,
                line: Map::new(),
                flags: Vec::new(),
                capped: Vec::new(),
                after: Default::default(),
            };
            match self.observe(&screen_call, true, by).await {
                Ok(mut screen) => {
                    for secret in &secrets {
                        cli::redact(&mut screen, secret);
                    }
                    texts.push(results::text_of(&results::of("snapshot", &screen)));
                    batch_observation = Some(json!({"observation": Observation::Available}));
                }
                Err(code) => {
                    texts.push(format!("⚠ final screen observation unavailable ({code}); step results are unchanged"));
                    batch_observation =
                        Some(json!({"observation": Observation::Unavailable, "code": code}));
                }
            }
        }
        let text = texts.join("\n\n");
        let mut result = if failed {
            CallToolResult::error(vec![ContentBlock::text(text)])
        } else {
            CallToolResult::success(vec![ContentBlock::text(text)])
        };
        let structured = json!({"steps": data});
        // Errors keep their existing text/absent structuredContent. Plain
        // success also has no structuredContent, so carry its small step
        // receipts without duplicating the tool results or UI listings.
        let mut meta = Map::new();
        if failed {
            meta.insert("steps".into(), structured["steps"].clone());
        } else if !self.0.options.structured {
            let compact = structured["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|step| {
                    let mut receipt = step.as_object()?.clone();
                    receipt.remove("result");
                    Some(Value::Object(receipt))
                })
                .collect::<Vec<_>>();
            if !compact.is_empty() {
                meta.insert("steps".into(), compact.into());
            }
        }
        if let Some(observation) = batch_observation {
            meta.insert("batchObservation".into(), observation);
        }
        if !meta.is_empty() {
            result.meta = Some(MetaObject(meta));
        }
        Ok((result, structured))
    }

    /// Sends one request line to the daemon and waits for its reply, as
    /// the CLI sends a command's. This is where a call waits.
    async fn send(&self, line: Map<String, Value>) -> Result<Reply, ErrorData> {
        let shared = self.0.clone();
        blocking(move || {
            cli::client::call_checked(&shared.endpoint, &line, &shared.checked, Data::WithoutRefs)
                .unwrap_or_else(Reply::failed)
        })
        .await
    }

    /// Sends the daemon `session`'s `cancel` on a connection of its own,
    /// detached from the call it ends, so that the command in flight fails
    /// with `cancelled` and the target is free for the next call.
    fn cancel(&self, session: Option<&str>) {
        let Some(session) = session else {
            return;
        };
        let endpoint = self.0.endpoint.clone();
        let session = session.to_owned();
        tokio::task::spawn_blocking(move || sessions::cancel(&endpoint, &session));
    }
}

/// Runs `work`, which blocks, on the runtime's blocking pool and awaits
/// it.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ErrorData> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| ErrorData::internal_error(format!("the call failed: {error}"), None))
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(NAME, env!("CARGO_PKG_VERSION")))
            .with_instructions(self.0.card.clone())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = self.0.tools.iter().map(|(_, tool)| tool.clone()).collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let started = Instant::now();
        let Some((tool, definition)) = self
            .0
            .tools
            .iter()
            .find(|(tool, _)| tool.name == request.name)
        else {
            if let Some(trace) = &self.0.trace {
                trace.record_with_code(
                    "invalid",
                    false,
                    Receipt::NOT_DISPATCHED,
                    started.elapsed(),
                    Some(cli::code::INVALID_ARGUMENT),
                );
            }
            let message = match crate::tools::TOOLS
                .iter()
                .find(|tool| tool.name == request.name)
            {
                Some(tool) => format!(
                    "{} is not served: this server runs with --tools read-only, which serves {}",
                    tool.name,
                    self.0
                        .tools
                        .iter()
                        .map(|(tool, _)| tool.name)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                None => format!("no tool is named {}", request.name),
            };
            return Err(ErrorData::invalid_params(message, None));
        };
        let arguments = request.arguments.unwrap_or_default();
        if let Some(reply) = refused(tool, definition, &arguments) {
            if let Some(trace) = &self.0.trace
                && tool.action != "batch"
            {
                trace.record_with_code(
                    tool.action,
                    false,
                    Receipt::NOT_DISPATCHED,
                    started.elapsed(),
                    reply.code.as_deref(),
                );
            }
            let mut result = results::of(tool.action, &reply);
            if Receipt::applies_to(tool.action) || tool.action == "batch" {
                result.meta = Some(MetaObject(receipt_meta(
                    Receipt::NOT_DISPATCHED,
                    Some(cli::code::INVALID_ARGUMENT),
                    &Aftermath::default(),
                )));
            }
            return Ok(result.into());
        }
        let bound = self.0.options.bound;
        let call = tool.call(
            definition,
            &arguments,
            &self.0.sessions.own,
            &self.0.cwd,
            bound,
        );
        let session = call.session.clone();
        let waits_for = call.waits_for();
        let token = context.meta.get_progress_token();
        let work = self.run(tool, call);
        tokio::pin!(work);
        // The first tick is due a period after the call starts, not at
        // once as an interval's own first tick is: the runtime's timer
        // rounds a deadline up to its next millisecond, so a tick due at
        // once still parks the call before its request goes out, 1.3 ms in
        // spike S15's profiles.
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + PROGRESS, PROGRESS);
        let mut elapsed = 0;
        let deadline = tokio::time::sleep(bound + GRACE);
        tokio::pin!(deadline);
        let mut cancelled = false;
        loop {
            tokio::select! {
                result = &mut work => return Ok(result?.into()),
                _ = ticks.tick() => {
                    elapsed += PROGRESS.as_secs();
                    if let Some(token) = &token {
                        let progress = ProgressNotificationParam::new(token.clone(), elapsed as f64)
                            .with_message(format!(
                                "{}: {elapsed} s elapsed, waiting for {waits_for}",
                                tool.name
                            ));
                        let _ = context.peer.notify_progress(progress).await;
                    }
                }
                () = &mut deadline => {
                    if cancelled {
                        return Ok(results::bound(tool.name, bound).into());
                    }
                    cancelled = true;
                    eprintln!(
                        "{NAME}: {} had no answer {} s past the bound of {} s; the session's cancel was sent",
                        tool.name,
                        GRACE.as_secs(),
                        bound.as_secs()
                    );
                    self.cancel(session.as_deref());
                    deadline.as_mut().reset(tokio::time::Instant::now() + GRACE);
                }
                () = context.ct.cancelled() => {
                    // The client gave the call up: rmcp drops the response.
                    eprintln!(
                        "{NAME}: the client cancelled {}; the session's cancel was sent",
                        tool.name
                    );
                    self.cancel(session.as_deref());
                    return Err(ErrorData::internal_error(
                        format!("{} was cancelled", tool.name),
                        None,
                    ));
                }
            }
        }
    }
}
