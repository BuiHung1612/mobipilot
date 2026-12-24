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
use cli::receipt::{Observation, Receipt};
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

#[path = "batch_runner.rs"]
mod batch_runner;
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
    blocks_batch: bool,
}

/// A host can consume these fields without changing any tool's typed result
/// schema. Text still names actionable uncertainty to clients that omit _meta.
fn receipt_meta(
    receipt: Receipt,
    code: Option<&str>,
    verification: Option<&str>,
    observation: Option<&str>,
) -> Map<String, Value> {
    let mut meta = Map::new();
    meta.insert("receipt".into(), json!(receipt));
    for (key, value) in [
        ("code", code),
        ("verificationCode", verification),
        ("observationCode", observation),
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
        let mut secrets = previous_secrets.to_vec();
        if call.line.get("secret") == Some(&Value::Bool(true))
            && let Some(secret) = call.line.get("text").and_then(Value::as_str)
        {
            secrets.push(secret.to_owned());
        }
        let after = Self::step_after(&call, by);
        let result = match serde_json::from_value::<wire::Request>(Value::Object(std::mem::take(
            &mut call.line,
        ))) {
            Err(_) => wire::StepOutcome::before_dispatch(
                cli::code::INVALID_ARGUMENT,
                if call.session.is_none() {
                    "\"session\" must be a non-empty string"
                } else {
                    "invalid action; nothing was sent"
                },
            ),
            Ok(request) => {
                let shared = self.0.clone();
                let fallback_action = tool.action;
                let received = blocking(move || {
                    let request = cli::step::request(request, &after);
                    let reply = cli::client::call_checked_typed(
                        &shared.endpoint,
                        &request,
                        &shared.checked,
                        Data::WithoutRefs,
                    )
                    .unwrap_or_else(Reply::failed);
                    let command = if let wire::Command::VerifiedStep(spec) = &request.command {
                        spec.command.as_ref()
                    } else {
                        &request.command
                    };
                    cli::step::finish_received(command, &after, reply)
                })
                .await;
                received.unwrap_or_else(|_| {
                    let action=wire::StepReply::failed("internal","the daemon exchange failed; the input may have reached the device; do not replay");
                    let mut receipt=Receipt::from_reply(fallback_action,&action);
                    if call.after.expectation().is_some(){receipt.add_verification(wire::Verification::Unverified);}
                    wire::StepOutcome{expectation:None,action,receipt,failure:None,screen:None,verification_code:None,observation_code:None,blocks_batch:true}
                })
            }
        };
        self.render_step(tool, &call, result, started, &secrets)
    }

    fn step_after(call: &Call, by: tokio::time::Instant) -> wire::AfterStep {
        let remaining = by.saturating_duration_since(tokio::time::Instant::now());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        wire::AfterStep {
            expect: call
                .after
                .expectation()
                .map(|(text, gone)| wire::TextGuard {
                    text: text.into(),
                    gone,
                    timeout_ms: EXPECT_MS.min(remaining.as_millis() as u64),
                }),
            observe: if call.after.snapshot {
                wire::ObserveStep::Delta
            } else {
                wire::ObserveStep::None
            },
            not_after_ms: Some(
                now.saturating_add(remaining)
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64,
            ),
        }
    }

    fn render_step(
        &self,
        tool: &Tool,
        call: &Call,
        mut outcome: wire::StepOutcome,
        started: Instant,
        previous_secrets: &[String],
    ) -> Step {
        for secret in previous_secrets {
            outcome.redact(secret);
        }
        if call.line.get("secret") == Some(&Value::Bool(true))
            && let Some(secret) = call.line.get("text").and_then(Value::as_str)
        {
            outcome.redact(secret);
        }
        let wire::StepOutcome {
            expectation: _,
            action,
            receipt,
            failure,
            screen,
            verification_code,
            observation_code,
            blocks_batch,
        } = outcome;
        let mut reply: Reply = action.into();
        let failure: Option<Reply> = failure.map(Into::into);
        let screen: Option<Reply> = screen.map(Into::into);
        if let Some(said) = results::delivery(tool.action, &reply) {
            warn(&mut reply, said);
        }
        if !call.capped.is_empty() {
            warn(&mut reply, &call.capped.join("; "));
        }
        if let Some(session) = &call.session {
            self.0.sessions.record(session, tool.action, &reply);
        }
        if failure.is_none()
            && let Some(code) = &observation_code
        {
            warn(
                &mut reply,
                &format!(
                    "screen observation unavailable ({code}); the action's result is unchanged"
                ),
            );
        }
        let terminal = failure.as_ref().unwrap_or(&reply);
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
        if terminal.success
            && let Some(screen) = &screen
            && screen.success
        {
            result = results::then(result, screen);
        }
        if Receipt::applies_to(tool.action) || !call.after.is_empty() {
            let mut meta = receipt_meta(
                receipt,
                terminal.code.as_deref(),
                verification_code.as_deref(),
                observation_code.as_deref(),
            );
            if failure.is_some() {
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
        Step {
            result,
            code: terminal.code.clone(),
            data: reply.data,
            receipt,
            // Available or unavailable both mean this step already handled
            // observation, so a terminating batch must not try it again.
            blocks_batch,
        }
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
                    None,
                    None,
                )));
            }
            return Ok(result.into());
        }
        let bound = self.0.options.bound;
        let call = tool.call(
            definition,
            arguments,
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
                        let (result, receipt) = results::bound(tool, bound);
                        if let Some(trace) = &self.0.trace {
                            trace.record_with_code(
                                tool.action,
                                false,
                                receipt,
                                started.elapsed(),
                                Some(cli::code::DAEMON_TIMEOUT),
                            );
                        }
                        return Ok(result.into());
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
