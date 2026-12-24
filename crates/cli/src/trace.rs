use crate::{Settings, client::Reply, receipt::Receipt};
use std::{
    fs::OpenOptions,
    hash::{BuildHasher, RandomState},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use wire::Command;

static START: OnceLock<Instant> = OnceLock::new();

/// Marks the process's start, for `process_ms`.
pub(crate) fn start() {
    START.get_or_init(Instant::now);
}

pub(crate) fn append(
    path: &Path,
    action: &str,
    settings: &Settings,
    elapsed: Duration,
    reply: &Reply,
) -> io::Result<()> {
    // This file records device dispatch, not the success of the outer socket request.
    // Inspect just the primitive metadata we publish; never clone a screen or its text.
    let inner = reply
        .data
        .pointer("/stepResultV1/action")
        .filter(|r| r["success"].is_boolean());
    let success = inner
        .and_then(|r| r["success"].as_bool())
        .unwrap_or(reply.success);
    let result_code = inner.map_or(reply.code.as_deref(), |r| r["code"].as_str());
    let has_warning = reply.warning.is_some() || inner.is_some_and(|r| r["warning"].is_string());
    let data = inner.map_or(&reply.data, |r| &r["data"]);
    let text_action = matches!(action, "fill" | "type");
    let verified =
        data["verified"] == true || matches!(data["verified"].as_str(), Some("text" | "length"));
    let record = serde_json::json!({
        "ts_ms": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis(),
        "command": action,
        "scope": "daemon_request",
        "device": settings.device,
        "elapsed_ms": elapsed.as_secs_f64() * 1000.0,
        // CLI wall time from the process's start to this record: argument
        // parsing, a daemon start and every earlier step of a batch included.
        "process_ms": START.get().map(|s| s.elapsed().as_secs_f64() * 1000.0),
        "label": settings.trace_label,
        "success": success,
        "code": result_code,
        "has_warning": has_warning,
        "verified": text_action.then_some(verified),
        "finding": if !success { "request_failed" } else if text_action && !verified { "text_unverified" } else if has_warning { "warning_present" } else { "ok" },
    });
    append_line(path, &record)
}

fn append_line(path: &Path, record: &serde_json::Value) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(format!("{record}\n").as_bytes())
}

/// Entry point whose final receipt is being recorded.
#[derive(Clone, Copy)]
pub enum Source {
    Cli,
    Mcp,
}

/// Opt-in metadata only: one terminal event per logical attempt, not per
/// socket request. CLI and MCP can append to the same file without sharing
/// counters. The pair `run_id, ordinal` identifies a row.
pub struct TerminalTrace {
    path: PathBuf,
    source: Source,
    run_id: String,
    ordinal: AtomicU64,
    warned: AtomicBool,
}

impl TerminalTrace {
    /// The caller selects a separate JSONL file for a QA run. No file is
    /// opened and no id is generated unless tracing was enabled.
    pub fn from_env(cwd: &Path, source: Source) -> Option<Self> {
        let path = std::env::var_os("MOBIPILOT_TERMINAL_TRACE").filter(|path| !path.is_empty())?;
        Some(Self {
            path: cwd.join(path),
            source,
            // A correlation key only; never use the client's session, device
            // or an environment value as an id (those may identify a person).
            run_id: format!("{:016x}", RandomState::new().hash_one(std::process::id())),
            ordinal: AtomicU64::new(1),
            warned: AtomicBool::new(false),
        })
    }

    /// Records an attempt without a protocol outcome code.
    pub fn record(&self, action: &str, success: bool, receipt: Receipt, elapsed: Duration) {
        self.record_with_code(action, success, receipt, elapsed, None);
    }

    /// Writes only fixed categories. In particular no command text, failure
    /// message, device, arguments, URL, app/UI values, or reply is accepted.
    pub fn record_with_code(
        &self,
        action: &str,
        success: bool,
        receipt: Receipt,
        elapsed: Duration,
        code: Option<&str>,
    ) {
        let action = terminal_action(action);
        let record = serde_json::json!({
            "schema_version": 1,
            "run_id": self.run_id,
            "ordinal": self.ordinal.fetch_add(1, Ordering::Relaxed),
            "source": match self.source { Source::Cli => "cli", Source::Mcp => "mcp" },
            "action": action,
            "status": if success { "success" } else { "failure" },
            "code": (!success).then(|| terminal_code(code)),
            "dispatch": receipt.dispatch,
            "verification": receipt.verification,
            "observation": receipt.observation,
            "elapsed_ms": elapsed.as_secs_f64() * 1000.0,
        });
        if append_line(&self.path, &record).is_err() && !self.warned.swap(true, Ordering::Relaxed) {
            let _ = writeln!(
                std::io::stderr().lock(),
                "mobipilot: could not append terminal trace; do not retry an action to recover its trace"
            );
        }
    }
}

pub(crate) fn terminal_action(action: &str) -> &str {
    if Command::ACTIONS.contains(&action)
        || matches!(
            action,
            "batch"
                | "snapshot_since"
                | "keyboard_show"
                | "keyboard_hide"
                | "permission"
                | "device_connect"
                | "device_pair"
                | "report"
                | "setup"
        )
    {
        action
    } else {
        "invalid"
    }
}

// A backend may set an arbitrary code. Only fixed, known QA outcomes go to
// disk; an unknown value is a category, not a string to copy or truncate.
pub(crate) fn terminal_code(code: Option<&str>) -> &str {
    match code {
        Some(
            code @ ("ambiguous_match"
            | "app_not_found"
            | "cancelled"
            | "covered_by_keyboard"
            | "daemon_stopping"
            | "daemon_timeout"
            | "daemon_unavailable"
            | "deadline_exceeded"
            | "disconnected"
            | "element_changed"
            | "element_covered"
            | "element_not_found"
            | "element_offscreen"
            | "expectation_failed"
            | "input_rejected"
            | "internal"
            | "invalid_argument"
            | "invalid_config"
            | "invalid_request"
            | "io_error"
            | "keyboard_still_visible"
            | "link_unconfirmed"
            | "no_frame"
            | "no_handler"
            | "no_target"
            | "not_in_front"
            | "settle_timeout"
            | "stale_ref"
            | "target_claimed"
            | "target_not_found"
            | "target_still_moving"
            | "text_mismatch"
            | "tree_read_failed"
            | "unexpected_change"
            | "unknown_action"
            | "unknown_command"
            | "unknown_key"
            | "unknown_ref"
            | "wait_timeout"),
        ) => code,
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::terminal_code;

    #[test]
    fn only_known_codes_are_reported() {
        assert_eq!(terminal_code(Some("unknown_ref")), "unknown_ref");
        assert_eq!(
            terminal_code(Some("element_not_found_custom_value")),
            "other"
        );
        assert_eq!(terminal_code(Some("fake_private_argument")), "other");
        assert_eq!(terminal_code(None), "other");
    }
}
