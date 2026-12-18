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
use std::time::Duration;

use cli::client::{Data, Endpoint, Failure, Reply};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ProgressNotificationParam, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Map, Value, json};

use crate::sessions::{self, Sessions};
use crate::tools::{Call, IF_CHANGED, Profile, Tool};
use crate::{instructions, results};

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
}

impl Server {
    pub fn new(endpoint: Endpoint, session: String, cwd: PathBuf, options: Options) -> Server {
        let tools = crate::tools::TOOLS
            .iter()
            .filter(|tool| options.profile.serves(tool))
            .map(|tool| (tool, tool.definition(options.structured)))
            .collect();
        Server(Arc::new(Shared {
            endpoint,
            checked: cli::client::Checked::default(),
            sessions: Sessions::new(session),
            options,
            cwd,
            tools,
            card: instructions::card(options.profile, options.bound),
        }))
    }

    pub fn shared(&self) -> &Shared {
        &self.0
    }

    /// Runs `call` of `tool` and answers with its result, a successful one
    /// carrying the reply's data as structured content when the server
    /// runs with `--structured`.
    async fn run(&self, tool: &'static Tool, call: Call) -> Result<CallToolResult, ErrorData> {
        let (mut result, data) = self.answer(tool, call).await?;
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
            return self.batch(call).await;
        }
        self.act(tool, call).await
    }

    /// Runs `call` of an ordinary `tool`: its request, then what the call
    /// asked of the screen once the action went in.
    async fn act(
        &self,
        tool: &'static Tool,
        mut call: Call,
    ) -> Result<(CallToolResult, Value), ErrorData> {
        let secret = (call.line.get("secret") == Some(&Value::Bool(true)))
            .then(|| {
                call.line
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .flatten();
        let mut reply = self.send(std::mem::take(&mut call.line)).await?;
        if let Some(said) = results::delivery(tool.action, &reply) {
            reply.warning = Some(match reply.warning.take() {
                Some(warning) => format!("{warning}; {said}"),
                None => said.to_owned(),
            });
        }
        if !call.capped.is_empty() {
            let capped = call.capped.join("; ");
            reply.warning = Some(match reply.warning.take() {
                Some(warning) => format!("{warning}; {capped}"),
                None => capped,
            });
        }
        if let Some(session) = &call.session {
            self.0.sessions.record(session, tool.action, &reply);
        }
        if reply.success && !call.after.is_empty() {
            // The screen that follows shows a field's value: a secret text
            // is taken out of it.
            return match self.after(&call).await? {
                Err(mut failed) => {
                    if let Some(secret) = &secret {
                        cli::redact(&mut failed, secret);
                    }
                    Ok((results::of(tool.action, &failed), failed.data))
                }
                Ok(mut screen) => {
                    if let (Some(screen), Some(secret)) = (&mut screen, &secret) {
                        cli::redact(screen, secret);
                    }
                    let result = results::of(tool.action, &reply);
                    let result = match &screen {
                        Some(screen) => results::then(result, screen),
                        None => result,
                    };
                    Ok((result, reply.data))
                }
            };
        }
        let Some(session) = &call.session else {
            return Ok((results::of(tool.action, &reply), reply.data));
        };
        if tool.action == "screenshot" && reply.success {
            let unchanged = reply.data["image"].as_str().is_some_and(|image| {
                self.0
                    .sessions
                    .screenshot(session, call.device.as_deref(), image)
            });
            let result = results::screenshot(&reply, unchanged && call.flag(IF_CHANGED));
            return Ok((result, reply.data));
        }
        Ok((results::of(tool.action, &reply), reply.data))
    }

    /// What `call` asked of the screen once its action went in: the text it
    /// expected, which a wait polls for, then the screen's delta. Neither
    /// waits for the screen to settle: the action's own reply came at its
    /// first effect, and a screen that never rests, a carousel or a banner,
    /// would cost the 3 s a settle gives up after at every step. `Err` is the
    /// failure of an expectation, with the screen as it is.
    async fn after(&self, call: &Call) -> Result<Result<Option<Reply>, Reply>, ErrorData> {
        if let Some((text, gone)) = call.after.expectation() {
            let state = if gone { "hidden" } else { "visible" };
            let waited = self
                .ask(
                    call,
                    "wait",
                    json!({"text": text, "state": state, "timeout": EXPECT_MS}),
                )
                .await?;
            if !waited.success {
                let screen = self.ask(call, "snapshot", json!({"delta": false})).await?;
                let listing = screen.data["snapshot"].as_str().unwrap_or_default();
                let listing: Vec<&str> = listing.lines().take(LISTING_LINES).collect();
                let says = if gone { "still shows" } else { "did not show" };
                return Ok(Err(Reply::failed(Failure::new(
                    cli::code::EXPECTATION_FAILED,
                    format!(
                        "{text:?} {says} within {EXPECT_MS} ms of the action; the screen shows:\n{}",
                        listing.join("\n")
                    ),
                ))));
            }
        }
        if call.after.snapshot {
            let screen = self.ask(call, "snapshot", json!({})).await?;
            return Ok(Ok(Some(screen).filter(|screen| screen.success)));
        }
        Ok(Ok(None))
    }

    /// The tool `name` called with `arguments` in `call`'s session and on
    /// its device.
    async fn ask(&self, call: &Call, name: &str, mut arguments: Value) -> Result<Reply, ErrorData> {
        let Some((tool, definition)) = self.0.tools.iter().find(|(tool, _)| tool.name == name)
        else {
            return Ok(Reply::failed(Failure::new(
                cli::code::INVALID_ARGUMENT,
                format!("{name} is not served"),
            )));
        };
        if let Some(object) = arguments.as_object_mut() {
            if let Some(session) = &call.session {
                object.insert("session".to_owned(), session.clone().into());
            }
            if let Some(device) = &call.device {
                object.insert("device".to_owned(), device.clone().into());
            }
        }
        let arguments = arguments.as_object().cloned().unwrap_or_default();
        let ask = tool.call(
            definition,
            &arguments,
            &self.0.sessions.own,
            &self.0.cwd,
            self.0.options.bound,
        );
        self.send(ask.line).await
    }

    /// Runs the steps of a `batch` in order, each as the call of its tool
    /// would be, and answers with every step's result and the screen's
    /// delta after the last. It stops at the first failure unless `bail` is
    /// false, and before a step that would start too near the bound.
    async fn batch(&self, call: Call) -> Result<(CallToolResult, Value), ErrorData> {
        let started = std::time::Instant::now();
        let steps = call.line["steps"].as_array().cloned().unwrap_or_default();
        let bail = call.line.get("bail") != Some(&Value::Bool(false));
        let snapshot = call.line.get("snapshot") != Some(&Value::Bool(false));
        let room = self.0.options.bound.saturating_sub(BATCH_ROOM);
        let total = steps.len();
        let (mut texts, mut data) = (Vec::new(), Vec::new());
        let mut failed = false;
        let mut last = None;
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
            let Some((tool, definition)) = found else {
                texts.push(format!(
                    "✗ step {n} of {total}: {name:?} is no tool a step can be"
                ));
                failed = true;
                break;
            };
            let unknown = Tool::unknown_arguments(definition, &arguments);
            if !unknown.is_empty() {
                let reply = unknown_reply(&name, &unknown);
                texts.push(format!(
                    "✗ step {n} of {total}: {}",
                    reply.error.as_deref().unwrap_or_default()
                ));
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
            let own_snapshot = step_call.after.snapshot;
            let (session, device) = (step_call.session.clone(), step_call.device.clone());
            let (result, step_data) = self.act(tool, step_call).await?;
            let ok = result.is_error != Some(true);
            texts.push(format!(
                "[{n}/{total}] {name}\n{}",
                results::text_of(&result)
            ));
            data.push(
                json!({"tool": name, "success": ok, "result": results::structured(step_data)}),
            );
            last = Some((tool, session, device, own_snapshot));
            if !ok {
                failed = true;
                if bail {
                    break;
                }
            }
        }
        if let Some((tool, session, device, own_snapshot)) = last
            && snapshot
            && !own_snapshot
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
            let screen = self.ask(&screen_call, "snapshot", json!({})).await?;
            if screen.success {
                texts.push(results::text_of(&results::of("snapshot", &screen)));
            }
        }
        let text = texts.join("\n\n");
        let result = if failed {
            CallToolResult::error(vec![ContentBlock::text(text)])
        } else {
            CallToolResult::success(vec![ContentBlock::text(text)])
        };
        Ok((result, json!({"steps": data})))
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
        let Some((tool, definition)) = self
            .0
            .tools
            .iter()
            .find(|(tool, _)| tool.name == request.name)
        else {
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
        let unknown = Tool::unknown_arguments(definition, &arguments);
        if !unknown.is_empty() {
            return Ok(results::of(tool.action, &unknown_reply(tool.name, &unknown)).into());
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
