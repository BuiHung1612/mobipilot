use super::*;

/// How long a tap's effects are watched for at most.
pub(super) const WATCH_MAX: Duration = Duration::from_secs(1);

/// How long the watch waits for a tap's first effect when the tap was the
/// first input of a new input session: on a Simulator the first tap after
/// dtuhidd activated changed the screen more than 300 ms after its
/// dispatch, where a warm tap's first frame follows in tens of ms.
pub(super) const FRESH_FIRST_CHANGE: Duration = Duration::from_millis(1500);

/// How long such a tap's effects are watched for at most.
pub(super) const FRESH_WATCH_MAX: Duration = Duration::from_millis(2500);

/// How much longer the watch of a tap on a Simulator waits for a first
/// effect: its windows send no change events and a tap's transition can
/// start later than the quiet window, which reported such taps as no change
/// when the screen had changed.
pub(super) const SIMULATOR_FIRST_CHANGE: Duration = Duration::from_millis(200);

/// How much longer a tap that changed nothing in its first window is
/// watched before the click says `no change`: on a real React Native app a
/// tap's navigation, or a UIKit push, showed up 0.4 to 1.1 s after it.
pub(super) const LATE_CHANGE: Duration = Duration::from_millis(700);

/// With `--wait-response`, how long the screen must have been quiet, in tree
/// and frames, after it changed, for the response to count as arrived.
pub(super) const RESPONSE_QUIET: Duration = Duration::from_millis(500);

/// The most `--wait-response` waits, in ms.
pub(super) const RESPONSE_MAX_MS: u64 = 30_000;

/// A tap waits for its element's bounds to stop moving only when the tree
/// changed within this long before it (roadmap A3), so a quiet screen pays
/// nothing.
pub(super) const STILL_FOR: Duration = Duration::from_millis(100);

/// How long the tap's wait lets the replica take in changes between two
/// looks at the element's bounds.
pub(super) const STILL_STEP: Duration = Duration::from_millis(50);
/// Steps of the same bounds after which `still` reads them again to confirm
/// (about 200 ms).
pub(super) const STILL_CONFIRM: u32 = 4;

/// How long the tap waits for the element's bounds to stop moving before
/// it fails with `target_still_moving`.
pub(super) const STILL_BUDGET: Duration = Duration::from_millis(1000);

/// How often the watch looks at what arrived; the spans come from the
/// signals' own times, not from these looks.
pub(super) const WATCH_SLICE: Duration = Duration::from_millis(5);

/// The most strokes a scroll that looks for an element takes.
pub(super) const UNTIL_STROKES: u32 = 50;

/// How long the screen may take to settle after each stroke of a scroll
/// that looks for an element, so a check never races a moving list.
pub(super) const UNTIL_SETTLE: Duration = Duration::from_millis(1500);

/// Strokes in a row that change nothing before a scroll that looks for an
/// element gives up: the content has stopped moving.
pub(super) const STILL_STROKES: u32 = 2;

/// How long a plain scroll waits at most for the screen to come to rest
/// after its last stroke: the settle's default maximum. Its strokes lift
/// moving, as a swipe's do, so the content glides on after them: on this
/// session's Simulator a list moved on for 0.7 to 1.0 s after the scroll
/// answered where the glide met the list's end, and for 2.3 to 2.5 s on a
/// list of 85 rows, while a tap during the glide, 1.5 s after the answer
/// too, stopped the list rather than reach the row under it (design D6 of
/// action-verdicts). The 1.5 s a stroke of a scroll that looks for an
/// element waits ([`UNTIL_SETTLE`]) would answer mid-glide.
pub(super) const GLIDE_SETTLE: Duration = DEFAULT_SETTLE_MAX;

/// The least share of an element in view, its centre in view too, at which
/// a scroll that looks for it stops.
pub(super) const MOSTLY: f64 = 0.5;

/// How far past the edge it came over a stroke that brings a partly shown
/// element in carries it, in points.
pub(super) const MARGIN: f64 = 8.0;

/// The fastest a stroke that brings a partly shown element in moves the
/// finger, in points a second. The stroke comes to rest before the finger
/// lifts, as every stroke of a scroll that looks for an element does; were
/// the platform still to take the finger as moving when it lifts, the
/// content would glide on the farther the faster the finger moved, and a
/// glide that carried the element out of view again would undo the stroke.
pub(super) const BRING_IN_SPEED: f64 = 400.0;

/// The most of what the scroll container shows along the scroll's axis
/// that a stroke looking for an element carries the content. Between two
/// looks the content moves at most three quarters of what the container
/// shows, so at one look at least the element shows whole, or at least as
/// much of it as a quarter of what the container shows; the next stroke
/// then brings it in (see [`decide`]). A stroke whose
/// finger lifts moving carried the fixtures' lists farther than they show:
/// a 600-point stroke over 300 ms, 1,103 to 1,319 points on the API 36
/// emulator, where they show about 780, and the Expo fixture's 1,522 to
/// 1,608 on the iOS 26.5 Simulator, where it shows about 730. So every
/// stroke comes to rest before the finger lifts, and the content goes no
/// farther than the finger.
pub(super) const REACH: f64 = 0.75;

/// The shortest stroke back a scroll that looks for an element takes toward
/// the content a stroke carried past what the container showed, in points:
/// it halves its stroke back while the content it comes to shares nothing
/// with the look before that stroke, and goes on from where it is once its
/// stroke would be shorter (pass-4-fixes, design D10).
pub(super) const SHORTEST_BACK: f64 = 50.0;

/// Edges within half a point of each other meet.
pub(super) const EDGE: f64 = 0.5;

/// What a tap set off, from the moment of its dispatch.
pub(super) struct Spans {
    pub(super) transient_seen: bool,
    pub(super) dispatch: Duration,
    /// To the capture of the first frame whose hash changed.
    pub(super) frame_change: Option<Duration>,
    /// To the mirror's first tree delta.
    pub(super) tree_delta: Option<Duration>,
    /// How long the effects were watched.
    pub(super) watched: Duration,
    /// True when the first change came after the first window, which a tap
    /// that changed nothing then is watched past ([`LATE_CHANGE`]).
    pub(super) late: bool,
    /// With `--wait-response`: what the wait for the response found.
    pub(super) response: Option<Response>,
    /// Why the watch stopped early: it failed, or a cancel ended it.
    pub(super) problem: Option<MirrorError>,
}

/// What `--wait-response` found, from the tap.
pub(super) struct Response {
    /// The screen changed at some point after the tap.
    pub(super) changed: bool,
    /// To the last change, when the screen then rested within the bound.
    pub(super) settled: Option<Duration>,
    /// The app still said it was working when the wait ended.
    pub(super) busy: bool,
    /// The bound.
    pub(super) bound: Duration,
}

/// Watches the effects of a tap dispatched at `start`, when the replica
/// was at `revision`: until the first frame change (when the target has
/// frames) and the first tree delta have both arrived, or until nothing has
/// changed for the settle quiet window since the tap or the last change,
/// or for [`WATCH_MAX`]. After a `fresh` activation of the input transport
/// the first change is awaited up to [`FRESH_FIRST_CHANGE`] and the watch
/// lasts up to [`FRESH_WATCH_MAX`]. The mirror keeps reading meanwhile, so
/// a window without change events is re-read as it would be for a
/// snapshot, and times every change: what arrived counts once drained.
pub(super) fn watch(
    target: &mut Attached,
    start: Instant,
    revision: u64,
    dispatch: Duration,
    fresh: bool,
    transient: Option<&str>,
    wait_response: Option<Duration>,
) -> Spans {
    let (first_wait, mut max) = if fresh {
        (FRESH_FIRST_CHANGE, FRESH_WATCH_MAX)
    } else if target.info.class == TargetClass::Simulator {
        (DEFAULT_QUIET_WINDOW + SIMULATOR_FIRST_CHANGE, WATCH_MAX)
    } else {
        (DEFAULT_QUIET_WINDOW, WATCH_MAX)
    };
    if transient.is_some() {
        max = Duration::from_secs(3);
    }
    // A tap that changed nothing in the first window is watched on for
    // LATE_CHANGE; a change that comes then ends the watch as any does, so
    // taps that change the screen pay nothing. `--wait-response` waits on
    // anyway.
    let late_wait = if transient.is_none() && wait_response.is_none() {
        LATE_CHANGE
    } else {
        Duration::ZERO
    };
    max = max.max(first_wait + late_wait);
    let first_frame_change =
        |target: &Attached| target.mirror.frame_changes_since(start).first().copied();
    let tree_delta = |target: &Attached| {
        target
            .mirror
            .deltas()
            .iter()
            .find(|delta| delta.revision > revision)
            .map(|delta| delta.at)
    };
    let mut problem = None;
    let mut transient_seen = false;
    let (frame, tree) = loop {
        target.mirror.drain();
        let frame = first_frame_change(target);
        let tree = tree_delta(target);
        if let Some(text) = transient {
            match target.mirror.text_visible(text) {
                Ok(seen) => transient_seen |= seen,
                Err(error) => {
                    problem = Some(error);
                    break (frame, tree);
                }
            }
        }
        if transient_seen
            || (transient.is_none() && tree.is_some() && (frame.is_some() || !target.frames))
        {
            break (frame, tree);
        }
        let now = Instant::now();
        // The last tree change covers events, noted window changes and the
        // reads that found a delta, which all came after the tap's dispatch
        // when they came after `start`.
        let stamps = target.mirror.timestamps();
        let since_start = |at: Option<Instant>| at.filter(|&at| at >= start);
        let last_change =
            since_start(stamps.last_frame_change).max(since_start(stamps.last_tree_change));
        // Quiet since the tap: the first change may still come; quiet since
        // a change: the effects are over.
        let quiet_until = match last_change {
            Some(at) => at.max(start) + DEFAULT_QUIET_WINDOW,
            None => start + first_wait + late_wait,
        };
        let deadline = start + max;
        if (transient.is_none() && now >= quiet_until) || now >= deadline {
            break (frame, tree);
        }
        if let Err(error) = target.mirror.run_until((now + WATCH_SLICE).min(deadline)) {
            problem = Some(error);
            target.mirror.drain();
            break (first_frame_change(target), tree_delta(target));
        }
    };
    // Frames changed but the tree read has not followed yet: read it now,
    // as a snapshot would, rather than report a screen that changed as one
    // whose tree did not.
    let (frame, tree) = if problem.is_none() && frame.is_some() && tree.is_none() {
        match target.mirror.reread_now() {
            Ok(()) => (frame, tree_delta(target)),
            Err(error) => {
                problem = Some(error);
                (frame, tree)
            }
        }
    } else {
        (frame, tree)
    };
    let response = match wait_response {
        Some(bound) if problem.is_none() => {
            Some(await_response(target, start, bound, &mut problem))
        }
        _ => None,
    };
    let (frame, tree) = if response.is_some() {
        target.mirror.drain();
        (first_frame_change(target), tree_delta(target))
    } else {
        (frame, tree)
    };
    let span = |at: Option<Instant>| at.map(|at| at.saturating_duration_since(start));
    let first = span(frame).into_iter().chain(span(tree)).min();
    Spans {
        transient_seen,
        dispatch,
        frame_change: span(frame),
        tree_delta: span(tree),
        watched: start.elapsed(),
        late: first.is_some_and(|first| first > first_wait),
        response,
        problem,
    }
}

/// After the watch of a tap dispatched at `start`: keeps the replica current
/// until the screen has changed and then been quiet, in tree and frames, for
/// [`RESPONSE_QUIET`] with no sign that the app is working
/// ([`mirror::Mirror::busy`]), or until `bound` after the tap. A screen that
/// changed and rests with no busy sign is a response; one that has not
/// changed at all is waited on, since a response over the network may come
/// seconds after a tap.
pub(super) fn await_response(
    target: &mut Attached,
    start: Instant,
    bound: Duration,
    problem: &mut Option<MirrorError>,
) -> Response {
    let deadline = start + bound;
    loop {
        target.mirror.drain();
        if let Err(error) = target.mirror.reread_now() {
            *problem = Some(error);
        }
        let stamps = target.mirror.timestamps();
        let since_start = |at: Option<Instant>| at.filter(|&at| at >= start);
        let last = since_start(stamps.last_frame_change).max(since_start(stamps.last_tree_change));
        let busy = target.mirror.busy();
        let now = Instant::now();
        if let Some(last) = last
            && !busy
            && now >= last + RESPONSE_QUIET
        {
            return Response {
                changed: true,
                settled: Some(last.duration_since(start)),
                busy,
                bound,
            };
        }
        if now >= deadline || problem.is_some() {
            return Response {
                changed: last.is_some(),
                settled: None,
                busy,
                bound,
            };
        }
        if let Err(error) = target.mirror.run_until((now + WATCH_SLICE).min(deadline)) {
            *problem = Some(error);
        }
    }
}

pub(super) fn rejected(what: &str) -> Failure {
    Failure::new(
        INPUT_REJECTED,
        format!("the target did not accept the {what}; take a snapshot to see the screen"),
    )
}

pub(super) fn at(point: Point) -> Value {
    json!([point.x, point.y])
}

pub(super) fn reference_json(reference: Option<mirror::Ref>) -> Value {
    reference.map_or(Value::Null, |r| format!("@{r}").into())
}

/// How much of `element`, which `given` names, is in view before `action`,
/// the command, taps it, and where the tap goes: the centre of the largest
/// part of it a tap reaches, inside its visible bounds and under no view
/// drawn over it, at least 8 points on each side (design D37), which the
/// mirror aims a tap on a ref at, and a tap aimed at a point here, as for
/// an element a selector found without a ref. A covered element is not a
/// matter of bounds out of date: a modal, or a view drawn over all of it,
/// or over so much of it that no such part is left (design D31, D38),
/// takes the tap, so the mirror refuses a tap on its ref with
/// `element_covered`, naming what a tap at its centre would land on, and
/// nothing is read again or tapped; a point aimed at one fails the same
/// way here. Nothing a tap reaches of an uncovered element can be bounds
/// the replica holds from before a layout change that no event reported and
/// no read has seen yet: in the production-app smoke test the keyboard moved
/// a submit button up, the replica kept its old bounds under the keyboard,
/// and the click tapped the number pad there (design D32). So the
/// element's window is read again once, and the tap goes where that read
/// has the element. The mirror reads a window on demand only after text it
/// entered (task 10.29), so the read covers every window, as every read of
/// a Simulator's reader does. Fails with `element_offscreen`, naming the
/// element, when nothing of it a tap reaches is in view after the read, and
/// with `element_not_found` when a selector's element has left the screen.
pub(super) fn sight(
    target: &mut Attached,
    action: &str,
    element: &Element,
    given: &str,
    aimed: &mut Target,
) -> Result<Option<Visibility>, Failure> {
    still(target, element, given)?;
    if let Some(refused) = covered(target, element, given, aimed, false) {
        return refused;
    }
    let Some(seen) = target.mirror.visibility(element.id) else {
        return Ok(None);
    };
    if let Some(part) = seen.reachable {
        if let Target::Point(point) = aimed {
            *point = part.center();
        }
        return Ok(Some(seen));
    }
    target.mirror.note_window_change();
    target.mirror.pump()?;
    if let Some(refused) = covered(target, element, given, aimed, true) {
        return refused;
    }
    let Some(seen) = target.mirror.visibility(element.id) else {
        return match aimed {
            // The mirror fails the tap with stale_ref.
            Target::Ref(_) => Ok(None),
            Target::Point(_) => Err(Failure::new(
                code::ELEMENT_NOT_FOUND,
                format!(
                    "{given} left the screen when its window was read again; take a snapshot to see the screen"
                ),
            )),
        };
    };
    let Some(part) = seen.reachable else {
        return Err(offscreen(target, action, element, given, &seen));
    };
    if let Target::Point(point) = aimed {
        *point = part.center();
    }
    Ok(Some(seen))
}

/// Before a tap on `element`, which `given` names: when the tree changed
/// within [`STILL_FOR`], lets the replica take in changes in steps of
/// [`STILL_STEP`] until the element's bounds are the same on two reads in a
/// row, and fails with `target_still_moving` when they are not within
/// [`STILL_BUDGET`]; nothing is tapped then. A tap on bounds mid-animation
/// lands where the element was.
pub(super) fn still(target: &mut Attached, element: &Element, given: &str) -> Result<(), Failure> {
    let changed = |target: &Attached| {
        let stamps = target.mirror.timestamps();
        stamps.last_tree_change.max(stamps.last_frame_change)
    };
    let recent = |target: &Attached| changed(target).is_some_and(|at| at.elapsed() < STILL_FOR);
    if !recent(target) {
        return Ok(());
    }
    let bounds = |target: &Attached| target.mirror.visibility(element.id).map(|s| s.bounds);
    let read = |target: &Attached| target.mirror.timestamps().last_read;
    let deadline = Instant::now() + STILL_BUDGET;
    let mut last = bounds(target);
    let mut last_read = read(target);
    let mut equal = 0;
    while Instant::now() < deadline {
        target
            .mirror
            .run_until((Instant::now() + STILL_STEP).min(deadline))?;
        let now = bounds(target);
        // The same bounds count once a read took them in again, or nothing
        // changed for a while (a Simulator's list gliding on sends no tree
        // event, and the replica reads it only after its frames settle).
        let seen = read(target);
        equal = if now == last { equal + 1 } else { 0 };
        if now == last && (seen != last_read || !recent(target)) {
            return Ok(());
        }
        // Frames that never stop (a spinner, a video) under a button that
        // does not move, or a glide the replica has not read: after
        // STILL_CONFIRM the same bounds are read again, once, to tell which.
        if equal >= STILL_CONFIRM {
            target.mirror.note_window_change();
            target.mirror.pump()?;
            let fresh = bounds(target);
            if fresh == now {
                return Ok(());
            }
            equal = 0;
            last = fresh;
            last_read = read(target);
            continue;
        }
        last = now;
        last_read = seen;
    }
    Err(Failure::new(
        TARGET_STILL_MOVING,
        format!(
            "{given} kept moving for {} ms, so nothing was tapped; wait --stable, then click again",
            STILL_BUDGET.as_millis()
        ),
    ))
}

/// Refuses `element`, which `given` names for text that `action`, the
/// command, enters, when a selector found it where no tap reaches it,
/// covered or out of view, as the path of a tap on it ([`sight`]) refuses
/// it: with `element_covered` naming what a tap at its centre would land on,
/// or with `element_offscreen` once its window was read again (rn-app-fixes,
/// design D53). An element the read brings into view is let through.
pub(in crate::handlers) fn within_reach(
    target: &mut Attached,
    action: &str,
    element: &Element,
    given: &str,
) -> Result<(), Failure> {
    let reached = target
        .mirror
        .visibility(element.id)
        .is_some_and(|seen| seen.reachable.is_some());
    if reached {
        return Ok(());
    }
    let mut aimed = Target::Point(element.bounds.center());
    sight(target, action, element, given, &mut aimed).map(drop)
}

/// The refusal of a tap on `element`, which `given` names, aimed as
/// `aimed`, when something covers it ([`mirror::Mirror::covered_by`]): for a
/// ref the mirror's own, which `sight` leaves to it; for a point,
/// `element_covered` naming what a tap at the element's centre would land
/// on, with advice to bring the element out from under it rather than to
/// press it, which on a consent screen accepts the consent. The keyboard
/// covers nothing until the windows were `read_again`: its coming up moves
/// a layout without an event (design D32), and the read finds the element
/// where it is.
pub(super) fn covered(
    target: &Attached,
    element: &Element,
    given: &str,
    aimed: &Target,
    read_again: bool,
) -> Option<Result<Option<Visibility>, Failure>> {
    let by = target.mirror.covered_by(element.id)?;
    if !read_again && by == mirror::KEYBOARD {
        return None;
    }
    Some(match aimed {
        Target::Ref(_) => Ok(None),
        Target::Point(_) => Err(Failure::new(
            mirror::code::ELEMENT_COVERED,
            format!(
                "{given} lies under the {by}, which a tap there would land on; scroll it out from under the {by}, or close what covers it, then take a new snapshot{}",
                mirror::dev_overlay_advice(&by).unwrap_or_default()
            ),
        )),
    })
}

/// The failure of `action`, the command, on `element`, which `given` names,
/// nothing of which a tap reaches in view as `seen` has it after its window
/// was read again, none of it or too little for a tap: the message names
/// the element, what keeps it out of view and how to bring it in.
pub(super) fn offscreen(
    target: &Attached,
    action: &str,
    element: &Element,
    given: &str,
    seen: &Visibility,
) -> Failure {
    let named = if element.name.is_empty() {
        format!("{given} ({})", element.role)
    } else {
        format!("{given} ({} {:?})", element.role, element.name)
    };
    let keyboard = target
        .mirror
        .uncovered(seen.bounds, Some(element.id))
        .keyboard;
    // A sliver in view tells the list it lies in where the rest does not.
    let shown = seen.bounds.intersect(&seen.viewport);
    let centre = if shown.is_empty() {
        seen.bounds.center()
    } else {
        shown.center()
    };
    let scrolls = target.mirror.scroll_viewport(centre, true).is_some()
        || target.mirror.scroll_viewport(centre, false).is_some();
    let sliver = seen.fraction > 0.0;
    let covers = if sliver {
        "the keyboard covers all but a sliver of it"
    } else {
        "the keyboard covers all of it"
    };
    let lies = if sliver {
        "too little of it for a tap lies"
    } else {
        "none of it lies"
    };
    let (why, advice) = match (keyboard, scrolls) {
        (true, true) => (
            covers.to_owned(),
            format!("{CLOSE_KEYBOARD}, or scroll --until {given} brings it above the keyboard"),
        ),
        (true, false) => (covers.to_owned(), CLOSE_KEYBOARD.to_owned()),
        (false, true) => (
            format!("{lies} in what shows of its list"),
            format!("scroll --until {given} brings it into view"),
        ),
        (false, false) => (
            format!("{lies} in what shows of its window"),
            "take a snapshot to see what lies over it".to_owned(),
        ),
    };
    Failure::new(
        mirror::code::ELEMENT_OFFSCREEN,
        format!(
            "{named} is out of view: {why}, also when its window was read again, so a tap there would not reach it; {advice}, then {action} it again"
        ),
    )
    .with_data(json!({"ref": reference_json(element.reference), "visible": 0.0}))
}
