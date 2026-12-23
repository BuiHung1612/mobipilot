//! Opt-in, local evidence for a single failed batch step. The default report
//! has no argument, message, UI text, session, device identifier, or path.

use std::fs::{DirBuilder, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use crate::{
    Settings,
    args::BatchArgs,
    client::Reply,
    receipt::{Dispatch, Observation, Receipt},
};

const READ_BUDGET: Duration = Duration::from_millis(800);
const LOG_LINES: u64 = 60;
const LOG_BYTES: usize = 32 * 1024;
const IMAGE_BYTES: usize = 2 * 1024 * 1024;

pub(crate) struct Target<'a> {
    pub settings: &'a Settings,
    /// Keep the normal replay-secret redaction in explicitly enabled text
    /// logs. It cannot scrub unknown secrets or the pixels of a screenshot.
    pub redact: &'a dyn Fn(Reply) -> Reply,
}

pub(crate) enum Scope<'a> {
    Ended(Option<Target<'a>>),
    Continuing,
}

#[derive(Debug, PartialEq, Eq)]
struct Owner {
    device: String,
    platform: String,
    daemon_pid: u64,
    attaches: u64,
    // The last app this worker opened, not proof of the foreground UI.
    last_opened_app: Option<String>,
}

fn owner(status: &Reply, settings: &Settings) -> Option<Owner> {
    if !status.success {
        return None;
    }
    let pid = status.data["daemon"]["pid"].as_u64()?;
    let mut targets = status.data["targets"]
        .as_array()?
        .iter()
        .filter(|t| {
            settings.platform.as_ref().is_none_or(|platform| {
                t["platform"]
                    .as_str()
                    .is_some_and(|p| p.eq_ignore_ascii_case(platform))
            })
        })
        .collect::<Vec<_>>();
    if let Some(device) = settings.device.as_deref() {
        if targets.iter().any(|t| t["id"] == device) {
            targets.retain(|t| t["id"] == device);
        } else {
            targets.retain(|t| {
                t["name"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(device))
            });
        }
    }
    // Do not guess which target the failed command addressed. If there is
    // more than one candidate, the daemon prefers its sole held target.
    targets.retain(|t| t["claimedBy"] == settings.session.as_str());
    let [target] = targets.as_slice() else {
        return None;
    };
    if target["attached"] != true {
        return None;
    }
    Some(Owner {
        device: target["id"].as_str()?.to_owned(),
        platform: target["platform"].as_str()?.to_owned(),
        daemon_pid: pid,
        attaches: target["attaches"].as_u64()?,
        last_opened_app: target["app"].as_str().map(str::to_owned),
    })
}

fn request(settings: &Settings, command: wire::Command, owner: Option<&Owner>) -> Option<Reply> {
    let mut request = crate::follow_up_request(settings, command);
    if let Some(owner) = owner {
        request.device = Some(owner.device.clone());
        request.platform = Some(owner.platform.clone());
    }
    crate::client::evidence_once(
        &settings.endpoint,
        &crate::request::line(&request),
        READ_BUDGET,
    )
}

fn held_target(settings: &Settings) -> Option<Owner> {
    owner(
        &request(settings, wire::Command::Status(wire::Status {}), None)?,
        settings,
    )
}

fn private_dir(path: &Path) -> io::Result<PathBuf> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    if !std::fs::symlink_metadata(path)?.is_dir() {
        return Err(io::Error::other(
            "evidence directory is not a real directory",
        ));
    }
    for ordinal in 0..8 {
        let id = RandomState::new().hash_one((std::process::id(), ordinal));
        let dir = path.join(format!("batch-failure-{id:016x}"));
        match DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other(
        "could not create a unique evidence directory",
    ))
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    out.write_all(bytes)
}

fn screenshot(reply: Reply) -> Option<(&'static str, Vec<u8>)> {
    if !reply.success {
        return None;
    }
    let encoded = reply.data["image"].as_str()?;
    if encoded.len() > IMAGE_BYTES.div_ceil(3) * 4 {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    if bytes.len() > IMAGE_BYTES {
        return None;
    }
    match reply.data["format"].as_str() {
        Some("png") if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => Some(("screenshot.png", bytes)),
        Some("jpeg") if bytes.starts_with(b"\xff\xd8") => Some(("screenshot.jpg", bytes)),
        _ => None,
    }
}

fn lines(reply: Reply) -> Option<Vec<u8>> {
    if !reply.success {
        return None;
    }
    let mut text = String::new();
    for line in reply.data["lines"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .take(LOG_LINES as usize)
    {
        let left = LOG_BYTES.saturating_sub(text.len());
        if left < 2 {
            break;
        }
        let at = line.floor_char_boundary((left - 1).min(line.len()));
        text.push_str(&line[..at]);
        text.push('\n');
        if at < line.len() {
            break;
        }
    }
    Some(text.into_bytes())
}

fn optional_artifacts(args: &BatchArgs, dir: &Path, scope: Scope<'_>, receipt: Receipt) -> Value {
    let progress = |on, why| if on { why } else { "not_requested" };
    let outcomes = |why| {
        json!({
            "screenshot": progress(args.evidence_screenshot, why),
            "logs": progress(args.evidence_logs, why),
        })
    };
    if !args.evidence_screenshot && !args.evidence_logs {
        return outcomes("not_requested");
    }
    // A screenshot updates the session's pixel-to-point scale. Do not
    // change that (or spend time collecting evidence) before later steps.
    let Scope::Ended(target) = scope else {
        return outcomes("batch_continued");
    };
    // An uncertain input may still be running; do not queue an extra
    // diagnostic for that step or announce that the capture is its result.
    if receipt.dispatch == Dispatch::Unknown {
        return outcomes("awaiting_verification");
    }
    let Some(target) = target else {
        return outcomes("no_target");
    };
    let Some(pinned) = held_target(target.settings) else {
        return outcomes("target_unverified");
    };
    let shot = args
        .evidence_screenshot
        .then(|| {
            request(
                target.settings,
                wire::Command::Screenshot(wire::Screenshot {
                    inline: true,
                    max_dimension: 800.into(),
                    ..wire::Screenshot::default()
                }),
                Some(&pinned),
            )
            .and_then(screenshot)
        })
        .flatten();
    let log = args
        .evidence_logs
        .then(|| {
            request(
                target.settings,
                wire::Command::Logs(wire::Logs {
                    lines: Some(LOG_LINES).into(),
                    since_last_action: true,
                    ..wire::Logs::default()
                }),
                Some(&pinned),
            )
            .map(target.redact)
            .and_then(lines)
        })
        .flatten();
    // Validate again before saving raw artifacts. A target released,
    // restarted or reattached while collecting is not the failed session's
    // original attachment. It is safer to drop the capture.
    if held_target(target.settings).as_ref() != Some(&pinned) {
        return outcomes("target_changed");
    }
    let save = |file: Option<(&str, Vec<u8>)>, on| match file {
        Some((name, bytes)) if write_private(&dir.join(name), &bytes).is_ok() => "saved",
        Some(_) => "write_failed",
        None => progress(on, "unavailable"),
    };
    json!({
        "screenshot": save(shot, args.evidence_screenshot),
        "logs": save(log.map(|bytes| ("device.log", bytes)), args.evidence_logs),
    })
}

/// Best effort only. The batch's existing output, exit and failure policy
/// remain authoritative if evidence cannot be saved.
pub(crate) fn capture(
    args: &BatchArgs,
    cwd: &Path,
    step: Option<usize>,
    action: &str,
    reply: &Reply,
    receipt: Receipt,
    scope: Scope<'_>,
) {
    let Some(base) = args.evidence_dir.as_ref() else {
        return;
    };
    let saved = (|| -> io::Result<PathBuf> {
        let dir = private_dir(&cwd.join(base))?;
        let artifacts = optional_artifacts(args, &dir, scope, receipt);
        let report = json!({
            "schema_version": 1,
            "step": step,
            "action": crate::trace::terminal_action(action),
            "code": crate::trace::terminal_code(reply.code.as_deref()),
            "receipt": receipt,
            "snapshot_available": Receipt::has_snapshot(reply) || receipt.observation == Observation::Available,
            "artifacts": artifacts,
        });
        write_private(&dir.join("failure.json"), format!("{report}\n").as_bytes())?;
        Ok(dir)
    })();
    let message = match saved {
        Ok(dir) => format!("mobipilot: failure evidence saved at {:?}\n", dir),
        Err(_) => "mobipilot: could not save failure evidence; do not retry input to recover it\n"
            .to_owned(),
    };
    crate::write(&mut io::stderr().lock(), &message);
}
