//! What the screen shows: snapshots, diffs, element reads, waits and frames.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use mirror::{
    Condition, Diff, Element, FrameRequest, Selector, Settle, SettleOptions, Signal, Signals,
    Snapshot, SnapshotOptions,
};
use serde_json::{Map, Value, json};

use super::aim::{self, Aim};
use super::{Call, millis, origin, settle_max, timeout, verdict_json, verdict_warning};
use crate::driver::CaptureRequest;
use crate::imgdiff;
use crate::listing::{self, Answer};
use crate::ocr;
use crate::signals::{LastChanges, ended_by};
use crate::wire::code::{self, IO_ERROR, SCREENSHOT_DIFFERS};
use crate::wire::{Failure, Param, Success, arg, needed};
use crate::worker::{Attached, Outcome};

/// How long a snapshot's scope waits for its element to appear.
const SCOPE_WAIT: Duration = Duration::from_secs(3);

/// The snapshot options a request asks for.
pub(super) fn snapshot_options(
    interactive: bool,
    max_depth: &Param<Option<u64>>,
) -> Result<SnapshotOptions, Failure> {
    let max_depth =
        arg("maxDepth", max_depth)?.map(|depth| usize::try_from(depth).unwrap_or(usize::MAX));
    Ok(SnapshotOptions {
        interactive,
        max_depth,
        scope: None,
    })
}

/// An element as replies describe it.
pub(crate) fn element_json(element: &Element) -> Value {
    let b = element.bounds;
    json!({
        "ref": element.reference.map(|r| format!("@{r}")),
        "role": element.role.as_str(),
        "name": element.name,
        "id": element.identifier,
        "value": element.value,
        "enabled": element.enabled,
        "bounds": [b.left, b.top, b.right, b.bottom],
    })
}

pub(super) fn snapshot(target: &mut Attached, call: &Call, args: &::wire::Snapshot) -> Outcome {
    let session = call.session.as_str();
    let mut options = snapshot_options(args.interactive, &args.max_depth)?;
    let started = Instant::now();
    let read_before = target.mirror.timestamps().last_read;
    target.catch_up()?;
    if let Some(scope) = &args.scope {
        if args.delta {
            return Err(Failure::new(
                code::INVALID_ARGUMENT,
                "scope lists part of the screen and cannot be combined with delta",
            ));
        }
        let aim = crate::handlers::aim::Aim::parse(scope)?;
        let (element, _) = crate::handlers::aim::element(target, session, &aim, SCOPE_WAIT)?;
        options.scope = Some(element.id);
    }
    if !args.delta {
        let snapshot = target.mirror.snapshot(&options)?;
        // How long the target's worker took to answer, device reads
        // included, and whether it read the device at all.
        let answer = Answer {
            read_ms: millis(started.elapsed()),
            served_from_replica: target.mirror.timestamps().last_read == read_before,
            target: &target.info.id,
        };
        let mut success = listing::reply(&snapshot, &answer);
        let warning = once(&mut target.session(session).warned, success.warning);
        success.warning = context_warning(target, &snapshot, args.hints, warning);
        if !args.peek {
            remember(target, session, snapshot);
        }
        return Ok(success);
    }
    // With `delta`, the listing's delta in place of its text and refs.
    let (snapshot, delta) = delta_of(target, session, &options, args.full)?;
    let mut data = Map::new();
    data.insert("snapshot".into(), delta);
    if !snapshot.new_text.is_empty() {
        data.insert("newText".into(), json!(snapshot.new_text));
    }
    data.insert("origin".into(), origin(&snapshot).into());
    // How long the target's worker took to answer, device reads included,
    // and whether it read the device at all.
    data.insert("readMs".into(), millis(started.elapsed()).into());
    data.insert(
        "servedFromReplica".into(),
        (target.mirror.timestamps().last_read == read_before).into(),
    );
    // The mirror's replica revision, apart from the delta's own revision.
    data.insert("replicaRevision".into(), snapshot.revision.into());
    data.insert("target".into(), target.info.id.clone().into());
    data.insert("verdict".into(), verdict_json(&snapshot.verdict));
    let warning = once(
        &mut target.session(session).warned,
        verdict_warning(&snapshot.verdict),
    );
    let warning = context_warning(target, &snapshot, args.hints, warning);
    remember(target, session, snapshot);
    Ok(Success::new(Value::Object(data)).warn(warning))
}

/// The most interactive elements a tree may show for a black frame to warn.
const BLACK_MAX_CONTROLS: usize = 3;

fn context_warning(
    target: &mut Attached,
    snapshot: &Snapshot,
    hints: bool,
    warning: Option<String>,
) -> Option<String> {
    let mut notes: Vec<String> = warning.into_iter().collect();
    if let Some(modal) = target.mirror.front_modal() {
        notes.push(format!("{modal} covers the page below; act on its visible controls first; a missing control may be behind it"));
    }
    if super::act::keyboard_up(target).unwrap_or(false) {
        notes.push(
            "keyboard visible; keyboard hide dismisses it without submitting the form".into(),
        );
    }
    // A black frame is a secure window only when the tree is also nearly
    // empty of controls (a dark themed app has many) and a second read in a
    // row agrees (one frame can be a transition).
    let controls = snapshot
        .elements
        .iter()
        .filter(|e| e.actionable || e.role.is_interactive())
        .count();
    let black = target.mirror.frame_is_black() && controls <= BLACK_MAX_CONTROLS;
    let confirmed = black && target.black_seen;
    target.black_seen = black;
    if confirmed {
        notes.push("secure_surface: the screen is uniformly black while the tree answers, as a secure window (login, CAPTCHA, payment; FLAG_SECURE) draws; needs_human: ask a human to take over this step rather than retry, an agent can neither see nor reliably drive it".into());
    }
    // Controls without an accessibility name (stars, pickers, close and
    // heart icons) cannot be told apart by text. `hints` gives each one's
    // reachable center; without it a single line says they are there and how
    // to see them, since a line per control in every snapshot would drown the
    // listing the agent reads.
    let unnamed: Vec<_> = snapshot
        .elements
        .iter()
        .filter(|e| e.name.trim().is_empty() && (e.actionable || e.role.is_interactive()))
        .filter_map(|e| {
            target
                .mirror
                .visibility(e.id)
                .and_then(|v| v.reachable)
                .map(|bounds| (e, bounds.center()))
        })
        .collect();
    if hints {
        for (e, point) in unnamed.iter().take(10) {
            let reference = e
                .reference
                .map(|r| format!("@{r}"))
                .unwrap_or_else(|| "no ref".into());
            notes.push(format!("unnamed {} {reference}: reachable center {:.2},{:.2} points; prefer its ref; coordinate taps require checking the current frame", e.role, point.x, point.y));
        }
        if unnamed.len() > 10 {
            notes.push(format!(
                "{} more unnamed controls; narrow the snapshot",
                unnamed.len() - 10
            ));
        }
    } else if !unnamed.is_empty() {
        notes.push(format!(
            "{} unnamed control{} (no accessibility name); snapshot --hints gives their reachable centers",
            unnamed.len(),
            if unnamed.len() == 1 { "" } else { "s" }
        ));
    }
    (!notes.is_empty()).then(|| notes.join("; "))
}

/// The listing with `options` and, from that one listing, its delta as
/// `snapshot` with `delta` gives it: the delta against the mirror's last
/// delta snapshot, or the whole listing when `full` or when another session
/// took that snapshot, whose delta state is no base for this one.
fn delta_of(
    target: &mut Attached,
    session: &str,
    options: &SnapshotOptions,
    full: bool,
) -> Result<(Snapshot, Value), Failure> {
    let full = full || target.delta_session.as_deref() != Some(session);
    let before = target.session(session).before_action.take();
    let (mut snapshot, delta) = target.mirror.snapshot_with_delta(options, full)?;
    // New relative to the screen before the session's last input.
    // Also on a whole listing (the session's first delta): the texts still
    // compare with the screen before the input.
    if let Some(before) = before
        && options.interactive
    {
        snapshot.new_text = mirror::new_text(&before, &target.mirror.screen_texts());
    }
    target.delta_session = Some(session.to_owned());
    let delta = serde_json::from_str(&delta.to_json())
        .map_err(|e| Failure::internal(format!("the delta snapshot is not JSON: {e}")))?;
    Ok((snapshot, delta))
}

/// `warning`, but for a sibling collision the session's last snapshot
/// already warned of: identical siblings stay identical from one snapshot to
/// the next, and the verdict in the reply's data still names them. `warned`
/// is the session's last warning; any other warning, or none, is as it came.
fn once(warned: &mut Option<String>, warning: Option<String>) -> Option<String> {
    let repeated = warning.is_some()
        && warning == *warned
        && warning
            .as_deref()
            .is_some_and(|w| w.starts_with("degraded snapshot (sibling_collision):"));
    *warned = warning.clone();
    if repeated { None } else { warning }
}

/// Keeps `snapshot` as the session's last, with the latest frame change it
/// saw, and its refs as the session's.
pub(super) fn remember(target: &mut Attached, session: &str, snapshot: Snapshot) {
    let frames = target.mirror.timestamps().last_frame_change;
    let texts = if snapshot.options.interactive {
        target
            .mirror
            .screen_texts()
            .into_iter()
            .map(|t| t.name)
            .collect()
    } else {
        Vec::new()
    };
    let entry = target.session(session);
    entry.texts = texts;
    entry.before_action = None;
    entry.seen.extend(snapshot.refs());
    entry.frames = frames;
    entry.last = Some(snapshot);
}

pub(super) fn diff_snapshot(
    target: &mut Attached,
    call: &Call,
    args: &::wire::DiffSnapshot,
) -> Outcome {
    let session = call.session.as_str();
    let baseline = target.session(session).last.clone();
    let options = match &baseline {
        Some(baseline) => baseline.options,
        None => snapshot_options(args.interactive, &args.max_depth)?,
    };
    target.catch_up()?;
    let current = target.mirror.snapshot(&options)?;
    // Plain texts that were not there: an error or a toast has no ref.
    let new_text = if baseline.is_some() && options.interactive {
        let now = target.mirror.screen_texts();
        let entry = target.session(session);
        let before = entry
            .before_action
            .take()
            .unwrap_or_else(|| entry.texts.clone());
        mirror::new_text(&before, &now)
    } else {
        Vec::new()
    };
    // Without a snapshot to compare with, every element is new.
    let baseline = baseline.unwrap_or_else(|| Snapshot {
        elements: Vec::new(),
        ..current.clone()
    });
    let diff = Diff::between(&baseline, &current);
    let unchanged = current
        .elements
        .len()
        .saturating_sub(diff.added.len() + diff.changed.len());
    let modified: Vec<Value> = diff
        .changed
        .iter()
        .map(|change| {
            let mut entry = element_json(&change.after);
            entry["fields"] = change
                .fields
                .iter()
                .map(|f| f.name())
                .collect::<Vec<_>>()
                .into();
            entry
        })
        .collect();
    let mut data = json!({
        "changed": !diff.is_empty(),
        "diff": diff.text(),
        "additions": diff.added.len(),
        "removals": diff.removed.len(),
        "modifications": diff.changed.len(),
        "unchanged": unchanged,
        "added": diff.added.iter().map(element_json).collect::<Vec<_>>(),
        "removed": diff.removed.iter().map(element_json).collect::<Vec<_>>(),
        "modified": modified,
        "baseReplicaRevision": baseline.revision,
        "replicaRevision": current.revision,
        "target": target.info.id,
    });
    if !new_text.is_empty() {
        data["newText"] = json!(new_text);
    }
    let warning = context_warning(target, &current, false, None);
    remember(target, session, current);
    Ok(Success::new(data).warn(warning))
}

/// `get page`: the text of the page the target's browser shows.
fn page(target: &Attached) -> Outcome {
    let Some(web) = target.web.as_ref() else {
        return Err(Failure::new(
            code::NO_HANDLER,
            "get page reads Safari's page on a Simulator only",
        ));
    };
    let page = web.page()?;
    Ok(Success::new(json!({
        "app": page.app, "url": page.url, "title": page.title,
        "text": page.text, "truncated": page.truncated, "pages": page.pages,
    })))
}

pub(super) fn get(target: &mut Attached, call: &Call, args: &::wire::Get) -> Outcome {
    let what = needed("get", "what", &args.what)?;
    if what == "page" {
        return page(target);
    }
    if what == "keyboard" {
        target.catch_up()?;
        let visible = super::act::keyboard_up(target)?;
        return Ok(Success::new(
            json!({"value": if visible { "visible" } else { "hidden" }}),
        ));
    }
    let given = needed("get", "target", &args.target)?;
    let aim = Aim::parse(given)?;
    let (data, resolved) = match what {
        "text" | "value" | "box" => {
            // Any element the replica holds, in view or not (design D51),
            // a stale ref's twin for it (action-verdicts, design D3).
            let (element, resolved) =
                aim::held(target, &call.session, &aim, timeout(&args.timeout, call)?)?;
            // An element that holds a switch sharing its identifier, or that
            // such a switch holds, reads as that switch, the one a click on
            // it presses: on the second pass on real apps `get value` by the
            // identifier Settings' Bold Text switch shares with the table
            // cell around it read the cell, `no value` with the switch on,
            // and `get text` its empty name (real-app-fixes, task 5.4). Its
            // box stays the element's own.
            let element = match what {
                "box" => element,
                _ => aim::switch_of(target, &element)?
                    .map_or(element, |switch| switch.element().clone()),
            };
            let in_view = aim::in_view(target, &element);
            let b = element.bounds;
            let data = match what {
                "text" => json!({
                    "text": element.value.clone().filter(|v| !v.is_empty()).unwrap_or(element.name),
                    "inView": in_view,
                }),
                // A switch's state, or a checkbox's, as the listing has it:
                // on the demo pass `get value` on a switch returned nothing
                // (real-app-fixes, design D5).
                "value" => {
                    let mut data = json!({"value": element.value, "inView": in_view});
                    if let Some(checked) = element.checked {
                        data["checked"] = checked.into();
                    }
                    data
                }
                _ => json!({
                    "x": b.left, "y": b.top, "width": b.width(), "height": b.height(),
                    "inView": in_view,
                }),
            };
            (data, resolved)
        }
        other => {
            return Err(Failure::new(
                code::INVALID_ARGUMENT,
                format!("get takes text, value, box or page, not {other:?}"),
            ));
        }
    };
    Ok(aim::with_resolved(Success::new(data), resolved))
}

/// A signal as replies name it, with the names `endedBy` uses.
fn signal_name(signal: &Signal) -> &'static str {
    match signal {
        Signal::Tree => "tree",
        Signal::Frames => "frame",
        Signal::Progress => "progress",
    }
}

pub(super) fn wait(target: &mut Attached, call: &Call, args: &::wire::Wait) -> Outcome {
    let session = call.session.as_str();
    // The wait is what the no-progress warning tells to do before repeating.
    target.session(session).stuck = None;
    let alternatives = arg("anyText", &args.any_text)?;
    if !alternatives.is_empty()
        && (alternatives.len() > 32
            || alternatives.iter().any(|t| t.is_empty())
            || args.text.is_some()
            || args.target.is_some()
            || args.settle
            || args.change
            || arg("ms", &args.ms)?.is_some()
            || !matches!(args.state.as_str(), "visible" | "enabled"))
    {
        return Err(Failure::new(
            code::INVALID_ARGUMENT,
            "anyText takes 1 to 32 nonempty OR texts, visible/enabled only; do not combine it with text, target, time, settle or change",
        ));
    }
    if let Some(ms) = arg("ms", &args.ms)? {
        target
            .mirror
            .run_until(Instant::now() + Duration::from_millis(ms))?;
        return Ok(Success::new(json!({"waited": "time", "ms": ms})));
    }
    if args.settle {
        return settle(target, call, args);
    }
    if args.change {
        return change(target, call, args);
    }
    let (aimed, kind, given) = if !alternatives.is_empty() {
        (
            Aim::Select(Selector {
                any_text: alternatives.to_vec(),
                ..Selector::default()
            }),
            "text",
            alternatives.join(" | "),
        )
    } else {
        match args.text.as_deref() {
            Some(text) => (Aim::Select(Selector::text(text)), "text", text.to_owned()),
            None => {
                let given = args.target.as_deref().ok_or_else(|| {
                Failure::new(
                    code::INVALID_ARGUMENT,
                    "wait takes an element, a number of milliseconds, --text, --settle or --change",
                )
            })?;
                let aimed = match Aim::parse(given)? {
                    Aim::Ref(reference) => {
                        aim::check_seen(target, session, reference)?;
                        Aim::Select(Selector::reference(reference))
                    }
                    other => other,
                };
                (aimed, "selector", given.to_owned())
            }
        }
    };
    // Attached and detached ask whether the replica holds the element, in
    // view or not (design D51); visible, hidden and enabled whether it is on
    // screen.
    let condition = match args.state.as_str() {
        "visible" => Condition::Appear,
        "attached" => Condition::Attached,
        "hidden" => Condition::Disappear,
        "detached" => Condition::Detached,
        "enabled" => Condition::Enabled,
        other => {
            return Err(Failure::new(
                code::INVALID_ARGUMENT,
                format!(
                    "--state takes visible, attached, hidden, detached or enabled, not {other:?}"
                ),
            ));
        }
    };
    let timeout = timeout(&args.timeout, call)?;
    target.catch_up()?;
    let held = matches!(condition, Condition::Attached | Condition::Detached);
    let outcome = match &aimed {
        Aim::Exact(text) if held => {
            aim::wait(target, session, (&aim::exact(text), condition), timeout)?
        }
        Aim::Exact(text) => aim::wait_exact(target, session, (text, condition), timeout)?,
        Aim::Select(selector) => aim::wait(target, session, (selector, condition), timeout)?,
        Aim::Ref(reference) => aim::wait(
            target,
            session,
            (&Selector::reference(*reference), condition),
            timeout,
        )?,
    };
    let element = outcome
        .element
        .map(|element| with_ref(target, element))
        .transpose()?;
    if let Some(reference) = element.as_ref().and_then(|e| e.reference) {
        target.session(session).seen.insert(reference);
    }
    let mut data = json!({
        "waited": kind,
        "elapsedMs": millis(outcome.elapsed),
        "element": element.as_ref().map(element_json),
    });
    if let Some(element) = &element {
        data["inView"] = aim::in_view(target, element).into();
    }
    data[kind] = given.into();
    Ok(Success::new(data))
}

/// `element`, which a wait found, with the ref the full listing gives it
/// when no snapshot has issued it one yet, so that the wait names it by a
/// ref the session can act on, as `✓ Found button "Sign in" @e4`
/// (real-app-fixes, design D5): an actionable element, or content with a
/// name, gets one. Any other element, as a plain text, is left without one,
/// and without the listing.
fn with_ref(target: &mut Attached, element: Element) -> Result<Element, Failure> {
    let bears = element.actionable || (element.role.is_content() && !element.name.is_empty());
    if element.reference.is_some() || !bears {
        return Ok(element);
    }
    let listing = target.mirror.snapshot(&SnapshotOptions::full())?;
    let reference = listing
        .elements
        .iter()
        .find(|listed| listed.id == element.id)
        .and_then(|listed| listed.reference);
    Ok(Element {
        reference,
        ..element
    })
}

/// How long after an input a settle waits for the input's first effect, a
/// change of the tree or of the frames since it, before it counts the
/// quiet window (design D2 of action-verdicts): on the second demo pass a
/// settle right after the Enter that loads a page settled at once, nothing
/// having changed yet, and one after the tap that opened a menu ended
/// before the menu's tree came.
pub(super) const EFFECT_WAIT: Duration = Duration::from_secs(1);

/// How often the wait for an input's first effect looks at what arrived;
/// the mirror keeps the replica current in between.
const EFFECT_SLICE: Duration = Duration::from_millis(5);

/// Waits until the tree, or the frames when `frames` says so, changed after
/// `since`, at most until `deadline`, a change that came before the wait
/// ending it at once; says whether one came.
fn first_change(
    target: &mut Attached,
    since: Instant,
    frames: bool,
    deadline: Instant,
) -> Result<bool, Failure> {
    loop {
        target.mirror.drain();
        let stamps = target.mirror.timestamps();
        let after = |at: Option<Instant>| at.is_some_and(|at| at > since);
        if after(stamps.last_tree_change) || (frames && after(stamps.last_frame_change)) {
            return Ok(true);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(false);
        }
        target
            .mirror
            .run_until((now + EFFECT_SLICE).min(deadline))?;
    }
}

/// Settles as `options` say after an input that went in at `input` (design
/// D2 of action-verdicts): within [`EFFECT_WAIT`] of it, the wait first
/// waits for the input's first effect, a change of the tree, or of the
/// frames unless `options` watch the tree alone, since the input, until
/// `EFFECT_WAIT` after it at most, or until `by` when that comes first;
/// then the mirror's settle counts the quiet window as it does after any
/// change, its predicate unchanged. Once it settled, the windows whose
/// frames changed since their last read began are read, as the listing
/// after the settle would read them ([`Attached::catch_up`]), and a read
/// that finds the tree changed is a change the settle counts from, so it
/// settles again, within the same maximum ([`reads_the_tree_it_settled`]).
/// The settle's elapsed time and counts of changes cover every wait. Says
/// when the input went in, if the settle waited for its effect.
pub(super) fn settle_after(
    target: &mut Attached,
    input: Option<Instant>,
    (options, by): (&SettleOptions, Option<Instant>),
) -> Result<(Settle, Option<Instant>), Failure> {
    let began = Instant::now();
    let (tree, frames) = target.mirror.changes();
    let input = input.filter(|&at| began.saturating_duration_since(at) < EFFECT_WAIT);
    if let Some(at) = input {
        let deadline = by.map_or(at + EFFECT_WAIT, |by| by.min(at + EFFECT_WAIT));
        let watched = options.signals != Signals::TreeOnly;
        first_change(target, at, watched, deadline)?;
    }
    let settling = Instant::now();
    let mut settled = target.mirror.settle(options)?;
    let (mut rereads, mut reading) = (0, Duration::ZERO);
    while settled.settled && reads_the_tree_it_settled(target) {
        let revision = target.mirror.revision();
        let read = Instant::now();
        target.catch_up()?;
        reading += read.elapsed();
        if target.mirror.revision() == revision {
            break;
        }
        rereads += 1;
        let max = options.max.saturating_sub(settling.elapsed());
        let again = target.mirror.settle(&SettleOptions { max, ..*options })?;
        settled.settled = again.settled;
        settled.still_changing = again.still_changing;
        settled.unresponsive = again.unresponsive;
    }
    let (tree_now, frames_now) = target.mirror.changes();
    settled.rereads = rereads;
    settled.reread_time = reading;
    settled.elapsed = began.elapsed();
    settled.tree_changes = tree_now - tree;
    settled.frame_changes = frames_now - frames;
    Ok((settled, input))
}

/// Whether a settle on `target` reads, once it settled, the windows whose
/// frames changed since their last read began (task 3.5 of
/// action-verdicts): on a target with a stream of frames, as a Simulator,
/// whose windows send no change events, a settle that watches the frames
/// reads no tree while it waits, so the tree the frames changed is unread
/// when the quiet window ends, and an animation that pauses longer than the
/// window ends it early. On this session's Simulator Safari's More menu
/// took its items with its last frame, 273 ms after the frame before, a
/// settle right after the tap ended in that pause, and the listing right
/// after held none of the items, two times in 15 opens; with the read and a
/// settle again from the change it found, the listing held them 22 times in
/// 22, two of those menus pausing 273 and 275 ms. A target whose frames
/// come slowly, as a physical iPhone, whose read takes about half a second
/// and which this was not measured on, keeps its settle; windows that send
/// change events leave no read to make ([`Attached::catch_up`]).
fn reads_the_tree_it_settled(target: &Attached) -> bool {
    target.frames && target.mirror.config().slow_frames.is_none()
}

/// Why a settle that stopped at its maximum stopped, as its reply's
/// `reason` says: what kept changing in its last quiet window, or the
/// screen when the settle names neither signal (pass-4-fixes, design D4).
fn gave_up(settle: &Settle) -> &'static str {
    let still = &settle.still_changing;
    if settle.unresponsive.is_some() {
        return "app_not_responding";
    }
    match (
        still.contains(&Signal::Tree),
        still.contains(&Signal::Frames),
    ) {
        (true, true) => "tree_and_frames_kept_changing",
        (true, false) => "tree_kept_changing",
        (false, true) => "frames_kept_changing",
        (false, false) if still.contains(&Signal::Progress) => "progress_indicator_showing",
        (false, false) => "screen_kept_changing",
    }
}

/// What to do about a settle that gave up, as its reply's `hint` says.
fn gave_up_hint(settle: &Settle) -> &'static str {
    match gave_up(settle) {
        "app_not_responding" => {
            "the app took over 2 s to answer a read of its screen: it may be hung or busy; \
             look at its logs, or relaunch it with open"
        }
        "progress_indicator_showing" => {
            "a spinner or progress bar that the last input brought is still on screen: \
             wait for the thing it stands for with wait text=... or a longer --timeout"
        }
        _ => {
            "the screen did not come to rest: take a snapshot to see it as it is, wait with a \
             longer --timeout, or pass --tree-only (wait --stable does the same alone) when animations or video keep the frames changing"
        }
    }
}

/// `wait` with `settle`, after the session's last input when it came less
/// than [`EFFECT_WAIT`] ago, whose first effect the wait waits for
/// ([`settle_after`]): the reply names the input's action in `input`, and
/// in `endedBy` the signal that changed last since the input, `none` when
/// nothing changed within a second of it (design D2 of action-verdicts);
/// without such an input, the signal the settle ended on, as the quiet
/// window counted it. A settle that stopped at its maximum succeeds, with
/// a warning, as a spinner that keeps turning is no failure for a model,
/// and says so to a script beside `settled: false`: `stoppedAfterMs`, how
/// long it waited, and `reason`, what kept changing ([`gave_up`];
/// pass-4-fixes, design D4); the CLI's `wait --settle --strict` fails it.
fn settle(target: &mut Attached, call: &Call, args: &::wire::Wait) -> Outcome {
    let max = settle_max(&args.timeout)?;
    let quiet = Duration::from_millis(arg("quiet", &args.quiet)?);
    let signals = if args.tree_only {
        Signals::TreeOnly
    } else {
        Signals::TreeAndFrames
    };
    let began = Instant::now();
    let input = target.session(&call.session).input;
    let options = SettleOptions {
        quiet,
        max,
        signals,
    };
    let (settled, after) = settle_after(target, input.map(|input| input.at), (&options, None))?;
    let input = input.filter(|_| after.is_some());
    // The changes as the settle predicate counted them.
    let last = LastChanges::of(
        &target.mirror.timestamps(),
        target.frames && signals != Signals::TreeOnly,
    );
    let ended = ended_by(settled.settled, last, after.unwrap_or(began), quiet);
    let warning = (!settled.settled).then(|| match settled.unresponsive {
        Some(_) => settled.reason().unwrap_or_default(),
        None => format!(
            "the screen did not settle within {} ms: {} kept arriving",
            max.as_millis(),
            settled.reason().unwrap_or_else(|| "changes".to_owned())
        ),
    });
    let mut data = json!({
        "waited": "settle",
        "settled": settled.settled,
        "endedBy": ended.name(),
        "elapsedMs": millis(settled.elapsed),
        "stillChanging": settled.still_changing.iter().map(signal_name).collect::<Vec<_>>(),
        "treeChanges": settled.tree_changes,
        "frameChanges": settled.frame_changes,
        "rereads": settled.rereads,
        "readMs": millis(settled.reread_time),
    });
    if let Some(input) = input {
        data["input"] = input.action.into();
    }
    if !settled.settled {
        data["stoppedAfterMs"] = millis(settled.elapsed).into();
        data["reason"] = gave_up(&settled).into();
        data["hint"] = gave_up_hint(&settled).into();
    }
    Ok(Success::new(data).warn(warning))
}

/// How often a change wait looks whether the replica's revision or the
/// frames moved; the mirror keeps the replica current in between.
const CHANGE_SLICE: Duration = Duration::from_millis(5);

/// What a session's last snapshot saw: the replica's revision it listed and
/// the latest frame change.
struct Seen {
    revision: u64,
    frames: Option<Instant>,
}

impl Seen {
    /// Whether the frames of `target` changed since.
    fn frames_moved(&self, target: &Attached) -> bool {
        target.mirror.timestamps().last_frame_change > self.frames
    }
}

/// What moved since a session's last snapshot: its listing, and the frames.
#[derive(Clone, Copy)]
struct Moved {
    listing: bool,
    frames: bool,
}

impl Moved {
    /// As `endedBy` names it, with the names a settle's reply uses, a
    /// change of the listing being the tree's.
    fn name(self) -> &'static str {
        match (self.listing, self.frames) {
            (true, true) => "both",
            (true, false) => "tree",
            _ => "frame",
        }
    }
}

/// Whether `current` lists other lines than the last snapshot of
/// `session`, which lists none for a session that took no snapshot.
fn listing_moved(target: &mut Attached, session: &str, current: &Snapshot) -> bool {
    target
        .session(session)
        .last
        .as_ref()
        .is_none_or(|last| last.text != current.text)
}

/// `wait` with `change` (design D8 of mcp-server): waits until the listing
/// in the options of the session's last snapshot (interactive for a session
/// that took none) differs from the one that snapshot showed, and with
/// `frames` until the frames moved too, a change that came before the wait
/// ending it at once. The listing is taken again only when the replica's
/// revision moved since the wait last took it, so a change that the listing
/// does not show leaves the wait running. It answers with the delta
/// `snapshot` with `delta` gives in those options, which becomes the
/// session's last snapshot as a snapshot does.
fn change(target: &mut Attached, call: &Call, args: &::wire::Wait) -> Outcome {
    let session = call.session.as_str();
    let timeout = timeout(&args.timeout, call)?;
    let started = Instant::now();
    let deadline = started + timeout;
    let (seen, options) = {
        let entry = target.session(session);
        let seen = entry.last.as_ref().map(|last| Seen {
            revision: last.revision,
            frames: entry.frames,
        });
        let options = entry
            .last
            .as_ref()
            .map_or_else(SnapshotOptions::interactive, |last| last.options);
        (seen, options)
    };
    // A session that took no snapshot has seen no listing.
    let mut listing = seen.is_none();
    if let Some(seen) = &seen {
        // The revision at which the wait last took the listing.
        let mut look = seen.revision;
        loop {
            target.mirror.drain();
            if args.frames && seen.frames_moved(target) {
                break;
            }
            if target.mirror.revision() > look {
                let current = target.mirror.snapshot(&options)?;
                look = current.revision;
                if listing_moved(target, session, &current) {
                    listing = true;
                    break;
                }
            }
            let now = Instant::now();
            if now >= deadline {
                let unchanged = if args.frames {
                    "neither its listing nor the frames changed"
                } else {
                    "its listing did not change"
                };
                return Err(Failure::new(
                    mirror::code::WAIT_TIMEOUT,
                    format!(
                        "waited {} ms for a change since the session's last snapshot; {unchanged}, so that snapshot still shows the screen",
                        timeout.as_millis()
                    ),
                ));
            }
            target
                .mirror
                .run_until((now + CHANGE_SLICE).min(deadline))?;
        }
    }
    // Frames that moved call for the read that shows what they show, and an
    // event that arrived for the read it calls for.
    target.catch_up()?;
    target.mirror.pump()?;
    let elapsed = started.elapsed();
    let (snapshot, delta) = delta_of(target, session, &options, false)?;
    let moved = Moved {
        listing: listing || listing_moved(target, session, &snapshot),
        frames: seen.as_ref().is_some_and(|seen| seen.frames_moved(target)),
    };
    let warning = once(
        &mut target.session(session).warned,
        verdict_warning(&snapshot.verdict),
    );
    let new_text = snapshot.new_text.clone();
    remember(target, session, snapshot);
    let mut data = json!({
        "waited": "change",
        "endedBy": moved.name(),
        "elapsedMs": millis(elapsed),
        "snapshot": delta,
    });
    if !new_text.is_empty() {
        data["newText"] = json!(new_text);
    }
    Ok(Success::new(data).warn(warning))
}

pub(super) fn screenshot(target: &mut Attached, call: &Call, args: &::wire::Screenshot) -> Outcome {
    let max_dimension =
        u32::try_from(arg("maxDimension", &args.max_dimension)?).unwrap_or(u32::MAX);
    let quality = u8::try_from(arg("quality", &args.quality)?).unwrap_or(u8::MAX);
    let baseline = args.diff.as_deref().map(read_baseline).transpose()?;
    // A comparison is only meaningful at the baseline's size.
    let max_dimension = baseline
        .as_ref()
        .map_or(max_dimension, |base| base.width.max(base.height));
    let shot = shoot(target, max_dimension, quality)?;
    // The path names the file; without one, a new file in the temporary
    // directory, unless the image goes in the reply alone (design D6 of
    // mcp-server).
    let path = match args.path.as_deref() {
        Some(path) => Some(PathBuf::from(path)),
        None if args.inline => None,
        None => {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_millis());
            let name: String = target
                .info
                .id
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let extension = if shot.format == "png" { "png" } else { "jpg" };
            Some(std::env::temp_dir().join(format!("mobipilot-{name}-{stamp}.{extension}")))
        }
    };
    if let Some(path) = &path {
        std::fs::write(path, &shot.data).map_err(|e| {
            Failure::new(
                IO_ERROR,
                format!("cannot write the screenshot to {}: {e}", path.display()),
            )
        })?;
    }
    // The screen's size in points beside the image's pixels: on the demo
    // pass a model took a 460x1000 screenshot's pixels for the 402x874
    // points a click takes (real-app-fixes, design D5).
    let points = target.display.size()?;
    target.session(&call.session).last_screenshot =
        Some((shot.width, shot.height, points.width, points.height));
    let mut data = json!({
        "path": path.as_ref().map(|path| path.to_string_lossy()),
        "format": shot.format,
        "width": shot.width,
        "height": shot.height,
        "points": {"width": points.width, "height": points.height},
        "quality": shot.quality,
        "seq": shot.seq,
        "ageMs": millis(shot.age),
        "source": shot.source,
    });
    if args.inline {
        data["image"] = BASE64.encode(&shot.data).into();
        data["mimeType"] = if shot.format == "png" {
            "image/png"
        } else {
            "image/jpeg"
        }
        .into();
    }
    if let (Some(base), Some(name)) = (baseline, args.diff.as_deref()) {
        let threshold = arg("threshold", &args.threshold)?.unwrap_or(DIFF_THRESHOLD);
        if !(0.0..=100.0).contains(&threshold) {
            return Err(Failure::new(
                code::INVALID_ARGUMENT,
                "--threshold is a percentage from 0 to 100",
            ));
        }
        let ignore = arg("ignore", &args.ignore)?
            .iter()
            .map(|text| {
                parse_area(
                    text,
                    (points.width, points.height),
                    (shot.width, shot.height),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let image = diff_image_path(path.as_deref());
        let compared = compare_with(&base, &shot, name, threshold, &ignore, &image, points)?;
        data["diff"] = compared;
    }
    // A secure window (Android's FLAG_SECURE: login, payment) is captured as
    // a black frame while the tree still answers.
    let warning = target.mirror.frame_is_black().then(|| {
        "secure_surface: the screenshot is uniformly black, as a secure window (FLAG_SECURE) draws; the image shows nothing of it, so read the screen with snapshot -i, which the tree still answers, or ask a human to take over this step if snapshot lists no controls".to_owned()
    });
    Ok(Success::new(data).warn(warning))
}

/// The share of changed pixels, in percent, that `screenshot --diff` passes
/// without `--threshold`.
const DIFF_THRESHOLD: f64 = 0.1;

fn read_baseline(name: &str) -> Result<imgdiff::Rgb, Failure> {
    let bytes = std::fs::read(name)
        .map_err(|e| Failure::new(IO_ERROR, format!("cannot read the baseline {name}: {e}")))?;
    imgdiff::decode(&bytes).map_err(|e| {
        Failure::new(
            code::INVALID_ARGUMENT,
            format!("the baseline {name} is no usable image: {e}"),
        )
    })
}

/// `X,Y,W,H` in device points as the pixel area it covers in an image of
/// `image` pixels showing a screen of `screen` points.
fn parse_area(text: &str, screen: (f64, f64), image: (u32, u32)) -> Result<imgdiff::Area, Failure> {
    let bad = || {
        Failure::new(
            code::INVALID_ARGUMENT,
            format!(
                "--ignore takes X,Y,W,H inside the {}x{}-point screen, not {text:?}",
                screen.0, screen.1
            ),
        )
    };
    let numbers: Vec<f64> = text
        .split(',')
        .map(|part| part.trim().parse().map_err(|_| bad()))
        .collect::<Result<_, _>>()?;
    let [x, y, w, h] = numbers[..] else {
        return Err(bad());
    };
    if x < 0.0
        || y < 0.0
        || w <= 0.0
        || h <= 0.0
        || x + w > screen.0 + 0.5
        || y + h > screen.1 + 0.5
    {
        return Err(bad());
    }
    let (sx, sy) = (f64::from(image.0) / screen.0, f64::from(image.1) / screen.1);
    // Rounded outward, so an ignored area is never smaller than asked.
    let (x0, y0) = ((x * sx).floor() as u32, (y * sy).floor() as u32);
    let (x1, y1) = (((x + w) * sx).ceil() as u32, ((y + h) * sy).ceil() as u32);
    Ok((x0, y0, x1 - x0, y1 - y0))
}

/// Where the picture of the changes goes: beside the screenshot, else in
/// the temporary directory.
fn diff_image_path(shot: Option<&Path>) -> PathBuf {
    match shot {
        Some(path) => path.with_extension("diff.png"),
        None => {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_millis());
            std::env::temp_dir().join(format!("mobipilot-diff-{stamp}.png"))
        }
    }
}

/// Compares `shot` with `base`: the reply's `diff` when at most `threshold`
/// percent changed, else the `screenshot_differs` failure.
fn compare_with(
    base: &imgdiff::Rgb,
    shot: &Shot,
    name: &str,
    threshold: f64,
    ignore: &[imgdiff::Area],
    image: &Path,
    points: crate::driver::Size,
) -> Result<Value, Failure> {
    let now = imgdiff::decode(&shot.data)
        .map_err(|e| Failure::internal(format!("cannot read the screenshot back: {e}")))?;
    if (base.width, base.height) != (now.width, now.height) {
        return Err(Failure::new(
            SCREENSHOT_DIFFERS,
            format!(
                "the baseline {name} is {}x{} pixels and the screen {}x{} at the same longest edge: it is of another device, orientation or scale",
                base.width, base.height, now.width, now.height
            ),
        ));
    }
    let (diff, overlay) = imgdiff::compare(base, &now, ignore);
    let png = imgdiff::encode_png(&overlay).map_err(Failure::internal)?;
    std::fs::write(image, png)
        .map_err(|e| Failure::new(IO_ERROR, format!("cannot write {}: {e}", image.display())))?;
    let (sx, sy) = (
        points.width / f64::from(now.width),
        points.height / f64::from(now.height),
    );
    let bounds = diff.bounds.map(|(x, y, w, h)| {
        [
            f64::from(x) * sx,
            f64::from(y) * sy,
            f64::from(w) * sx,
            f64::from(h) * sy,
        ]
        .map(|v| (v * 10.0).round() / 10.0)
    });
    let percent = diff.percent();
    if percent > threshold {
        let at = bounds.map_or(String::new(), |b| {
            format!(
                ", inside the box {},{},{},{} in device points",
                b[0], b[1], b[2], b[3]
            )
        });
        return Err(Failure::new(
            SCREENSHOT_DIFFERS,
            format!(
                "the screen differs from {name}: {percent:.2}% of {} pixels changed (limit {threshold}%){at}; the changes are in {}",
                diff.compared,
                image.display()
            ),
        ));
    }
    Ok(json!({
        "baseline": name,
        "changedPercent": percent,
        "changedPixels": diff.changed,
        "comparedPixels": diff.compared,
        "bounds": bounds,
        "image": image.to_string_lossy(),
    }))
}

/// The longest edge, in pixels, of the image `ocr` reads: the screen's own
/// size on most phones, more detail than `screenshot`'s default for small
/// text.
const OCR_MAX_DIMENSION: u32 = 2000;

pub(super) fn ocr(target: &mut Attached, _call: &Call, args: &::wire::Ocr) -> Outcome {
    let accurate = match args.level.as_deref() {
        None | Some("accurate") => true,
        Some("fast") => false,
        Some(other) => {
            return Err(Failure::new(
                code::INVALID_ARGUMENT,
                format!("--level takes fast or accurate, not {other:?}"),
            ));
        }
    };
    let screen = target.display.size()?;
    let screen = (screen.width, screen.height);
    let region = args
        .region
        .as_deref()
        .map(|text| parse_region(text, screen))
        .transpose()?;
    let started = Instant::now();
    let shot = shoot(target, OCR_MAX_DIMENSION, 90)?;
    let captured = started.elapsed();
    let started = Instant::now();
    let items = ocr::recognize(&shot.data, accurate, region, screen).map_err(|failed| match failed {
        ocr::Failed::Unavailable => Failure::new(
            code::OCR_UNAVAILABLE,
            "ocr needs Apple's Vision framework, so the daemon's host must be a Mac; read the screenshot instead",
        ),
        ocr::Failed::Engine(message) => Failure::new(code::OCR_FAILED, format!("ocr failed: {message}")),
    })?;
    let recognized = started.elapsed();
    Ok(Success::new(json!({
        "items": items.iter().map(|item| json!({
            "text": item.text,
            "confidence": item.confidence,
            "x": item.rect.x,
            "y": item.rect.y,
            "width": item.rect.width,
            "height": item.rect.height,
            "center": [item.rect.x + item.rect.width / 2.0, item.rect.y + item.rect.height / 2.0],
        })).collect::<Vec<_>>(),
        "points": {"width": screen.0, "height": screen.1},
        "level": if accurate { "accurate" } else { "fast" },
        "captureMs": millis(captured),
        "recognizeMs": millis(recognized),
    })))
}

/// `X,Y,W,H` in device points as the fractions of the screen Vision takes.
fn parse_region(text: &str, screen: (f64, f64)) -> Result<ocr::Fractions, Failure> {
    let bad = || {
        Failure::new(
            code::INVALID_ARGUMENT,
            format!(
                "--region takes X,Y,W,H inside the {}x{}-point screen, not {text:?}",
                screen.0, screen.1
            ),
        )
    };
    let numbers: Vec<f64> = text
        .split(',')
        .map(|part| part.trim().parse().map_err(|_| bad()))
        .collect::<Result<_, _>>()?;
    let [x, y, width, height] = numbers[..] else {
        return Err(bad());
    };
    ocr::region_fractions(
        ocr::Rect {
            x,
            y,
            width,
            height,
        },
        screen,
    )
    .ok_or_else(bad)
}

/// The screen as an image: the driver's own screenshot when it takes one,
/// else the mirror's latest frame.
fn shoot(target: &mut Attached, max_dimension: u32, quality: u8) -> Result<Shot, Failure> {
    Ok(match target.capture.as_mut() {
        Some(capture) => {
            let quality = quality.clamp(1, 100);
            let image = capture.screenshot(&CaptureRequest {
                max_dimension: max_dimension.max(1),
                quality,
            })?;
            Shot {
                data: image.data,
                format: image.format,
                width: image.width,
                height: image.height,
                quality,
                seq: None,
                age: Duration::ZERO,
                source: "capture",
            }
        }
        None => {
            let frame = target.mirror.frame(&FrameRequest {
                max_dimension: Some(max_dimension),
                quality: Some(quality),
            })?;
            Shot {
                data: frame.data,
                format: "jpeg",
                width: frame.width,
                height: frame.height,
                quality: frame.quality,
                seq: Some(frame.seq),
                age: frame.age,
                source: "frame",
            }
        }
    })
}

/// An encoded screenshot, from the driver or the latest frame.
struct Shot {
    data: Vec<u8>,
    /// `jpeg` or `png`.
    format: &'static str,
    width: u32,
    height: u32,
    quality: u8,
    /// The frame's number, for a frame.
    seq: Option<u64>,
    age: Duration,
    /// `capture` or `frame`.
    source: &'static str,
}

#[cfg(test)]
mod tests {
    use super::once;

    const SIBLINGS: &str = "degraded snapshot (sibling_collision): e12, e13 are identical siblings";

    #[test]
    fn unnamed_actionable_nodes_get_a_note_by_default_and_point_hints_when_requested() {
        use crate::{
            driver::{AttachOptions, Driver},
            fake::FakeDriver,
            worker::Attached,
        };
        use std::sync::{Arc, Mutex};
        let driver = FakeDriver::parse("android").unwrap();
        let info = driver.discover().unwrap().remove(0);
        let attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
        let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
        let mut snapshot = target
            .mirror
            .snapshot(&mirror::SnapshotOptions::full())
            .unwrap();
        let button = snapshot
            .elements
            .iter_mut()
            .find(|e| e.role == mirror::Role::Button)
            .unwrap();
        button.name.clear();
        let note = super::context_warning(&mut target, &snapshot, false, None).unwrap();
        assert!(
            note.contains("unnamed control")
                && note.contains("--hints")
                && !note.contains("points"),
            "{note}"
        );
        let warning = super::context_warning(&mut target, &snapshot, true, None).unwrap();
        assert!(
            warning.contains("unnamed button") && warning.contains("points"),
            "{warning}"
        );
    }

    /// A5: uniformly black frames with a live tree warn `secure_surface`
    /// and `needs_human`; ordinary frames do not.
    #[test]
    fn a_black_frame_warns_that_a_human_must_take_over() {
        use crate::{
            driver::{AttachOptions, Driver},
            fake::FakeDriver,
            worker::Attached,
        };
        use std::sync::{Arc, Mutex};
        for (black, warned) in [(false, false), (true, true)] {
            let driver = FakeDriver::parse("android")
                .unwrap()
                .with_black_frames(black)
                .with_frame_delay(std::time::Duration::from_millis(1));
            let info = driver.discover().unwrap().remove(0);
            let attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
            let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
            let snapshot = target
                .mirror
                .snapshot(&mirror::SnapshotOptions::full())
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(50));
            let first = super::context_warning(&mut target, &snapshot, false, None);
            assert!(
                !first.unwrap_or_default().contains("secure_surface"),
                "one black read is not enough, black={black}"
            );
            let warning = super::context_warning(&mut target, &snapshot, false, None);
            let text = warning.unwrap_or_default();
            assert_eq!(
                text.contains("secure_surface") && text.contains("needs_human"),
                warned,
                "black={black}: {text}"
            );
        }
    }

    /// A screenshot of a black frame says it may be a secure window and
    /// points to snapshot; an ordinary frame carries no such warning.
    #[test]
    fn a_black_screenshot_points_to_snapshot() {
        use crate::{
            driver::{AttachOptions, Driver},
            fake::FakeDriver,
            worker::Attached,
        };
        use std::sync::{Arc, Mutex};
        for (black, warned) in [(false, false), (true, true)] {
            let driver = FakeDriver::parse("android")
                .unwrap()
                .with_black_frames(black)
                .with_frame_delay(std::time::Duration::from_millis(1));
            let info = driver.discover().unwrap().remove(0);
            let attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
            let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
            std::thread::sleep(std::time::Duration::from_millis(50));
            let request = crate::wire::parse(r#"{"action": "screenshot"}"#).unwrap();
            let shot = super::super::run_on(&mut target, "default", &request).unwrap();
            let warning = shot.warning.unwrap_or_default();
            assert_eq!(
                warning.contains("secure_surface") && warning.contains("snapshot -i"),
                warned,
                "black={black}: {warning}"
            );
        }
    }

    /// A5: a black themed app whose tree is full of controls is not a secure
    /// surface, however many reads see the black frame.
    #[test]
    fn a_black_frame_over_a_populated_tree_does_not_warn() {
        use crate::{
            driver::{AttachOptions, Driver},
            fake::FakeDriver,
            worker::Attached,
        };
        use std::sync::{Arc, Mutex};
        let driver = FakeDriver::parse("android")
            .unwrap()
            .with_black_frames(true)
            .with_frame_delay(std::time::Duration::from_millis(1));
        let info = driver.discover().unwrap().remove(0);
        let attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
        let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
        let open = r#"{"action": "open", "app": "dev.mobipilot.fixture.expo"}"#;
        let request = crate::wire::parse(open).unwrap();
        super::super::run_on(&mut target, "default", &request).unwrap();
        let snapshot = target
            .mirror
            .snapshot(&mirror::SnapshotOptions::full())
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        for _ in 0..3 {
            let warning = super::context_warning(&mut target, &snapshot, false, None);
            assert!(!warning.unwrap_or_default().contains("secure_surface"));
        }
    }

    #[test]
    fn a_sibling_collision_warns_once_until_it_changes_or_goes_away() {
        let mut warned = None;
        assert_eq!(
            once(&mut warned, Some(SIBLINGS.into())).as_deref(),
            Some(SIBLINGS)
        );
        assert_eq!(once(&mut warned, Some(SIBLINGS.into())), None);
        let other = "degraded snapshot (sibling_collision): e14, e15 are identical siblings";
        assert_eq!(
            once(&mut warned, Some(other.into())).as_deref(),
            Some(other)
        );
        assert_eq!(once(&mut warned, None), None);
        assert_eq!(
            once(&mut warned, Some(other.into())).as_deref(),
            Some(other)
        );
    }

    #[test]
    fn any_other_degradation_warns_every_time() {
        let mut warned = None;
        let truncated = "degraded snapshot (truncated): cut";
        assert!(once(&mut warned, Some(truncated.into())).is_some());
        assert!(once(&mut warned, Some(truncated.into())).is_some());
    }
}
