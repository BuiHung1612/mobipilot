use super::*;

/// How a refusal says to close a keyboard in the way. The CLI and the MCP
/// server both take the key, and it never sends Return, which can submit.
pub(super) const CLOSE_KEYBOARD: &str =
    "press HideKeyboard to close the keyboard without submitting";

pub(in crate::handlers) fn press(
    target: &mut Attached,
    _call: &Call,
    args: &::wire::Press,
) -> Outcome {
    let key = needed("press", "key", &args.key)?;
    let hiding = key == "HideKeyboard";
    if hiding {
        target.catch_up()?;
        if !keyboard_up(target)? {
            return Ok(Success::new(json!({"pressed": key})));
        }
    }
    let actual = if hiding {
        if target.info.platform == Platform::Android {
            "Back"
        } else {
            "Escape"
        }
    } else {
        key
    };
    let code = keys::resolve(target.info.platform, actual)?;
    let outcome = target.mirror.act(&Action::Key {
        code: code.code,
        meta: code.meta,
    })?;
    if !outcome.accepted {
        return Err(rejected("key"));
    }
    if hiding && !keyboard_hidden_after_key(target)? {
        return Err(Failure::new(
            "keyboard_still_visible",
            format!(
                "the keyboard is still visible after the {actual} key; no tap, swipe or Return/submit key was sent. Inspect snapshot -i and use the app's explicit keyboard close control if available"
            ),
        ));
    }
    Ok(Success::new(
        json!({"pressed": key, "code": code.code, "meta": code.meta}),
    ))
}

/// A direction a finger or the content moves in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    fn parse(text: &str) -> Result<Direction, Failure> {
        match text.to_ascii_lowercase().as_str() {
            "up" => Ok(Direction::Up),
            "down" => Ok(Direction::Down),
            "left" => Ok(Direction::Left),
            "right" => Ok(Direction::Right),
            _ => Err(Failure::new(
                code::INVALID_ARGUMENT,
                format!("{text:?} is not a direction; use up, down, left or right"),
            )),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Direction::Up => "up",
            Direction::Down => "down",
            Direction::Left => "left",
            Direction::Right => "right",
        }
    }

    fn opposite(self) -> Direction {
        match self {
            Direction::Up => Direction::Down,
            Direction::Down => Direction::Up,
            Direction::Left => Direction::Right,
            Direction::Right => Direction::Left,
        }
    }

    fn unit(self) -> (f64, f64) {
        match self {
            Direction::Up => (0.0, -1.0),
            Direction::Down => (0.0, 1.0),
            Direction::Left => (-1.0, 0.0),
            Direction::Right => (1.0, 0.0),
        }
    }

    fn vertical(self) -> bool {
        matches!(self, Direction::Up | Direction::Down)
    }
}

/// A finger stroke of `distance` points in `direction` through the center of
/// `area`, kept inside it.
pub(super) fn stroke(area: Rect, direction: Direction, distance: f64) -> (Point, Point) {
    let center = area.center();
    let (dx, dy) = direction.unit();
    let half = distance / 2.0;
    let inside = |x: f64, y: f64| {
        Point::new(
            x.clamp(area.left + 1.0, (area.right - 1.0).max(area.left + 1.0)),
            y.clamp(area.top + 1.0, (area.bottom - 1.0).max(area.top + 1.0)),
        )
    };
    (
        inside(center.x - dx * half, center.y - dy * half),
        inside(center.x + dx * half, center.y + dy * half),
    )
}

/// The screen as it is now, which a rotation turns.
pub(super) fn screen(target: &mut Attached) -> Result<Rect, Failure> {
    let size = target.display.size()?;
    Ok(Rect::new(0.0, 0.0, size.width, size.height))
}

/// What a scroll strokes: an element, or the screen.
pub(super) struct Scrolled {
    /// Its bounds, in points.
    pub(super) bounds: Rect,
    /// The element; `None` for the screen.
    pub(super) element: Option<ElementId>,
    /// How messages name it: the element as the command gave it, or the
    /// screen.
    pub(super) name: String,
}

/// A rectangle's extent along the vertical axis, or the horizontal one.
pub(super) fn extent(rect: &Rect, vertical: bool) -> f64 {
    let (start, end) = along(rect, vertical);
    (end - start).max(0.0)
}

/// The longest stroke along the vertical axis, or the horizontal one, that
/// `area` takes: [`MAX_STROKE`] of its extent, and a point at least.
pub(super) fn longest_in(area: &Rect, vertical: bool) -> f64 {
    (extent(area, vertical) * MAX_STROKE).max(1.0)
}

/// What of `scrolled` a stroke along the vertical axis, or the horizontal
/// one, goes through: its bounds less the system and input-method windows
/// above it (`Mirror::uncovered`), so no stroke comes down on a system bar
/// or a keyboard across it. A keyboard takes a stroke that comes down on
/// its keys for typing: on a Nexus 5X with Gboard up, `scroll --until`
/// stroked across the keyboard 50 times, and glide typing entered text into
/// the focused field 49 times (task 10.32). A window cuts the bounds as it
/// cuts visible bounds, only where it spans them from one side to the
/// other, so one floating inside them, as Gboard's stylus toolbar, cuts
/// nothing. With the keyboard up the stroke goes through what shows of the
/// scroll container that shows the most of what is left, less a header the
/// app pins over it (design D41): the production-app run's `scroll up 300`
/// stroked the middle of what the keyboard left of the screen, on a fixed
/// header, and moved nothing. Fails with `covered_by_keyboard`, after
/// `strokes` strokes, when the keyboard leaves too little for a stroke
/// longer than a tap, where the bounds alone take one, or less than
/// [`STROKE_ROOM`] of bounds as long as that.
pub(super) fn stroke_area(
    target: &Attached,
    scrolled: &Scrolled,
    vertical: bool,
    strokes: u32,
) -> Result<Rect, Failure> {
    let uncovered = target.mirror.uncovered(scrolled.bounds, scrolled.element);
    let mut area = uncovered.area;
    if uncovered.keyboard
        && let Some(shown) = target.mirror.scroll_container_in(area, vertical)
    {
        area = area.intersect(&shown);
    }
    let platform = target.info.platform;
    let slop = tap_slop(platform);
    let short =
        longest_in(&area, vertical) <= slop && longest_in(&scrolled.bounds, vertical) > slop;
    let cramped =
        extent(&area, vertical) < STROKE_ROOM && extent(&scrolled.bounds, vertical) >= STROKE_ROOM;
    if uncovered.keyboard && (short || cramped) {
        let covered = if area.is_empty() {
            format!("the keyboard covers {}", scrolled.name)
        } else {
            format!(
                "the keyboard covers all but {} points of {}, too few for a stroke that moves it",
                points(extent(&area, vertical)),
                scrolled.name
            )
        };
        return Err(Failure::new(
            COVERED_BY_KEYBOARD,
            format!(
                "{covered}, and a stroke that came down on the keyboard would type rather than scroll; {CLOSE_KEYBOARD}, then scroll again"
            ),
        )
        .with_data(json!({"strokes": strokes})));
    }
    Ok(area)
}

/// A point parameter, `[x, y]` in points.
pub(super) fn point_param(
    key: &str,
    param: &::wire::Param<Option<[f64; 2]>>,
) -> Result<Option<Point>, Failure> {
    Ok(arg(key, param)?.map(|[x, y]| Point::new(x, y)))
}

pub(in crate::handlers) fn swipe(
    target: &mut Attached,
    _call: &Call,
    args: &::wire::Swipe,
) -> Outcome {
    let duration = Duration::from_millis(arg("duration", &args.duration)?);
    let (from, to, swiped) = match (
        point_param("from", &args.from)?,
        point_param("to", &args.to)?,
    ) {
        (Some(from), Some(to)) => (from, to, Value::Bool(true)),
        _ => {
            let direction = Direction::parse(&args.direction)?;
            let distance = arg("distance", &args.distance)?;
            let (from, to) = stroke(screen(target)?, direction, distance);
            (from, to, direction.name().into())
        }
    };
    let outcome = target.mirror.act(&Action::Swipe {
        from,
        to,
        duration,
        release: Release::Moving,
    })?;
    if !outcome.accepted {
        return Err(rejected("swipe"));
    }
    Ok(Success::new(
        json!({"swiped": swiped, "from": at(from), "to": at(to)}),
    ))
}

pub(in crate::handlers) fn scroll(
    target: &mut Attached,
    call: &Call,
    args: &::wire::Scroll,
) -> Outcome {
    let session = call.session.as_str();
    let direction = Direction::parse(&args.direction)?;
    let amount = arg("amount", &args.amount)?;
    let mut resolved = None;
    let scrolled = match args.target.as_deref() {
        Some(given) => {
            let aim = Aim::parse(given)?;
            let (element, resolution) =
                aim::element(target, session, &aim, timeout(&args.timeout, call)?)?;
            resolved = resolution;
            Scrolled {
                bounds: element.bounds,
                element: Some(element.id),
                name: given.to_owned(),
            }
        }
        None => {
            // The replica takes in what arrived, a keyboard that came up
            // included, before it says where the strokes may come down.
            target.mirror.pump()?;
            Scrolled {
                bounds: screen(target)?,
                element: None,
                name: "the screen".to_owned(),
            }
        }
    };
    let vertical = direction.vertical();
    let area = stroke_area(target, &scrolled, vertical, 0)?;
    // The content moves in the direction, so the finger moves the other way;
    // a long scroll takes several strokes, none of them short enough to be a
    // tap.
    let longest = longest_in(&area, vertical);
    let platform = target.info.platform;
    if let Some(until) = args.until.as_deref() {
        let step = amount.max(1.0).min(longest);
        check_stroke(platform, step, amount, longest)?;
        return scroll_until(
            target,
            call,
            &args.timeout,
            (&scrolled, direction, amount),
            until,
        )
        .map(|success| aim::with_resolved(success, resolved));
    }
    let (count, step) = split(amount.max(0.0), longest);
    check_stroke(platform, step, amount, longest)?;
    let (from, to) = stroke(area, direction.opposite(), step);
    let mut strokes = 0u32;
    while strokes < count {
        let outcome = target.mirror.act(&Action::Swipe {
            from,
            to,
            duration: SWIPE_DURATION,
            release: Release::Moving,
        })?;
        if !outcome.accepted {
            return Err(rejected("scroll"));
        }
        strokes += 1;
    }
    let rest = come_to_rest(target)?;
    let warning = (!rest.settled).then(|| {
        format!(
            "the screen did not come to rest within {} ms of the last stroke: {} kept arriving, and a list still gliding takes a tap as a stop; wait --settle before a click",
            GLIDE_SETTLE.as_millis(),
            rest.still.as_deref().unwrap_or("changes")
        )
    });
    let success = Success::new(json!({
        "scrolled": true,
        "direction": direction.name(),
        "amount": amount,
        "strokes": strokes,
        "from": at(from),
        "to": at(to),
        "settled": rest.settled,
        "movedOnMs": millis(rest.moved_on),
    }))
    .warn(warning);
    Ok(aim::with_resolved(success, resolved))
}

/// How the screen came to rest after a plain scroll's strokes.
pub(super) struct Rest {
    /// Whether it settled within [`GLIDE_SETTLE`].
    pub(super) settled: bool,
    /// From the last stroke's lift to the last change of the tree or the
    /// frames the settle saw after it; zero when nothing changed after it.
    pub(super) moved_on: Duration,
    /// When not settled, what kept changing, such as `frame changes`.
    pub(super) still: Option<String>,
}

/// Waits for the screen to come to rest after a plain scroll's strokes,
/// which lift moving, so the content glides on after them (design D6 of
/// action-verdicts): the mirror's settle, its quiet window counted from the
/// last stroke or the last change since, at most [`GLIDE_SETTLE`], then a
/// read of what the glide left, as a scroll that looks for an element does
/// after each stroke, so that the next command aims at where the content
/// came to rest.
pub(super) fn come_to_rest(target: &mut Attached) -> Result<Rest, Failure> {
    let lifted = target.mirror.timestamps().last_action;
    let settle = target.mirror.settle(&SettleOptions {
        max: GLIDE_SETTLE,
        ..SettleOptions::default()
    })?;
    let stamps = target.mirror.timestamps();
    let moved_on = lifted
        .and_then(|lifted| {
            let last = stamps.last_frame_change.max(stamps.last_tree_change)?;
            Some(last.saturating_duration_since(lifted))
        })
        .unwrap_or_default();
    target.catch_up()?;
    target.mirror.pump()?;
    Ok(Rest {
        settled: settle.settled,
        moved_on,
        still: settle.reason(),
    })
}

/// A rectangle's start and end along the vertical axis, or the horizontal
/// one.
pub(super) fn along(rect: &Rect, vertical: bool) -> (f64, f64) {
    if vertical {
        (rect.top, rect.bottom)
    } else {
        (rect.left, rect.right)
    }
}

/// Whether the edge an element's bounds are cut off at lies across the
/// vertical axis, or the horizontal one.
pub(super) fn cut_along(seen: &Visibility, vertical: bool) -> bool {
    seen.cut.is_some_and(|edge| {
        matches!(edge, mirror::Direction::Above | mirror::Direction::Below) == vertical
    })
}

/// Whether an element is mostly in view for a scroll along the vertical
/// axis, or the horizontal one: its centre inside the visible bounds, and
/// at least [`MOSTLY`] of it inside them with its bounds cut off at no edge
/// where more of it may lie beyond (see [`Visibility::cut`]); or, longer
/// than the visible bounds along the axis, or cut off along it, filling
/// them along the axis, so that no more of it can show.
pub(super) fn mostly_in_view(seen: &Visibility, vertical: bool) -> bool {
    if !seen.viewport.contains(seen.bounds.center()) {
        return false;
    }
    let (start, end) = along(&seen.bounds, vertical);
    let (view_start, view_end) = along(&seen.viewport, vertical);
    let (shown_start, shown_end) = along(&seen.bounds.intersect(&seen.viewport), vertical);
    let fills = shown_start <= view_start + EDGE && shown_end >= view_end - EDGE;
    let longer = end - start > view_end - view_start + EDGE || cut_along(seen, vertical);
    (fills && longer) || (seen.cut.is_none() && seen.fraction >= MOSTLY)
}

/// What a scroll that looks for an element does once the element is on
/// screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Next {
    /// The element is mostly in view: the scroll stops.
    Stop,
    /// A finger stroke of `length` points toward `finger` brings the element
    /// in.
    Stroke { finger: Direction, length: f64 },
    /// No stroke along the scroll's axis brings more of the element in.
    Stuck,
}

/// What a scroll along the vertical axis, or the horizontal one, does about
/// an element on screen that is in view as `seen` says, in strokes of at
/// most `step` points on a platform that takes strokes of `slop` points or
/// less for taps. An element not mostly in view is brought in by one
/// stroke, whichever way that takes, no longer than the step: one that
/// sticks out of the visible bounds just far enough to carry it [`MARGIN`]
/// points inside, and one whose bounds end at an edge where more of it may
/// lie beyond (Android's clipped bounds), or that is longer than the
/// visible bounds, far enough to carry its middle to theirs. The slop is
/// added, since the content moves only once the finger has gone that far.
pub(super) fn decide(seen: &Visibility, vertical: bool, step: f64, slop: f64) -> Next {
    if mostly_in_view(seen, vertical) {
        return Next::Stop;
    }
    let (start, end) = along(&seen.bounds, vertical);
    let (view_start, view_end) = along(&seen.viewport, vertical);
    if view_end - view_start <= 0.0 {
        return Next::Stuck;
    }
    // How far the content must move toward the axis's start, up or left;
    // negative toward its end.
    let shift = if cut_along(seen, vertical) || end - start > view_end - view_start - 2.0 * MARGIN {
        (start + end) / 2.0 - (view_start + view_end) / 2.0
    } else if end > view_end {
        end - view_end + MARGIN
    } else if start < view_start {
        start - view_start - MARGIN
    } else {
        0.0
    };
    if shift.abs() < 1.0 {
        return Next::Stuck;
    }
    let finger = match (vertical, shift > 0.0) {
        (true, true) => Direction::Up,
        (true, false) => Direction::Down,
        (false, true) => Direction::Left,
        (false, false) => Direction::Right,
    };
    Next::Stroke {
        finger,
        length: (shift.abs() + slop).min(step),
    }
}

/// How long a stroke that looks for an element is, in a scroll along the
/// vertical axis, or the horizontal one, of `area` in strokes of at most
/// `step` points on a platform that takes strokes of `slop` points or less
/// for taps: the step, and at most [`REACH`] of the extent along the axis of
/// `viewport`, the visible bounds of the scroll container the stroke moves,
/// or of `area` when there is none or it shows nothing, with the slop added,
/// since the content moves only once the finger has gone that far.
pub(super) fn search_stroke(
    step: f64,
    viewport: Option<Rect>,
    area: Rect,
    vertical: bool,
    slop: f64,
) -> f64 {
    let shown = viewport
        .map(|viewport| extent(&viewport, vertical))
        .filter(|&shown| shown > 0.0)
        .unwrap_or_else(|| extent(&area, vertical));
    (REACH * shown + slop).min(step)
}

/// How long a stroke of `length` points that brings an element in takes:
/// as long as a swipe, or longer, so the finger moves at most
/// [`BRING_IN_SPEED`].
pub(super) fn bring_in_duration(length: f64) -> Duration {
    SWIPE_DURATION.max(Duration::from_secs_f64(length / BRING_IN_SPEED))
}

/// A share from 0 to 1 as replies give it: to a hundredth.
pub(super) fn share(fraction: f64) -> f64 {
    (fraction * 100.0).round() / 100.0
}

/// How much of an element is in view, in words: the edge its bounds are
/// cut off at while more of it may lie beyond, else its share in view.
pub(super) fn in_view(seen: &Visibility) -> String {
    let edge = |edge: mirror::Direction| match edge {
        mirror::Direction::Above => "top",
        mirror::Direction::Below => "bottom",
        mirror::Direction::Left => "left",
        mirror::Direction::Right => "right",
    };
    match seen.cut {
        Some(cut) => format!(
            "cut off at the {} edge of its scroll container, which scrolls on",
            edge(cut)
        ),
        None => format!("{}% of it in view", (seen.fraction * 100.0).round()),
    }
}

/// Scrolls `scrolled` `direction` in strokes of at most `amount` points
/// until the element `until` names is on screen, not covered and mostly in
/// view (see [`mostly_in_view`]), letting the screen settle after each
/// stroke so a check never races a moving list. Each stroke goes through
/// what the system bars and the keyboard leave of `scrolled` as the screen
/// is then (see [`stroke_area`]), since a stroke can bring the keyboard up
/// or send it away, and is at most [`MAX_STROKE`] of that. Every stroke
/// comes to rest before the finger lifts, so the content goes no farther
/// than the finger, and a stroke that looks for the element carries the
/// content at most [`REACH`] of what the scroll container it moves shows
/// (see [`search_stroke`]), so the element cannot pass through the
/// container between two looks. Once the element is on screen, each further
/// stroke brings it in rather than going on by the step (see [`decide`]).
/// Fails with `element_not_found` once the content stops moving or no
/// stroke along the axis brings more of the element in, after
/// [`UNTIL_STROKES`] strokes, or at the command's timeout; an element on
/// screen then gives its share in view as `data.visible`, and the failure
/// names the last stroke's start and end, as `data.from` and `data.to`, and
/// what moved after it ([`after_stroke`]): the third production-app run's scroll
/// stopped after strokes that went the other way, which its reply did not
/// say (rn-app-fixes, design D46).
///
/// On iOS strokes are sized by how far they carry the content
/// (pass-4-fixes, design D10): two looks that share elements of the scroll container
/// ([`Mirror::scroll_content`]) measure how far the content moved for each
/// point of the finger, never taken below 1, and the next strokes are that
/// much shorter, as on CI's iOS 27.0 Simulator, where a stroke whose finger
/// came to rest still carried the fixture's List 2 to 3.2 times as far. A
/// stroke after which the container shares nothing with the look before
/// it, the element not on screen at either, carried the content past what
/// the container showed: the scroll strokes back by half that stroke, and
/// by half again while it shares nothing with that look, then goes on with
/// strokes no longer than the content they carry lets the container show.
///
/// [`Mirror::scroll_content`]: mirror::Mirror::scroll_content
pub(super) fn scroll_until(
    target: &mut Attached,
    call: &Call,
    own_timeout: &::wire::Param<Option<u64>>,
    (scrolled, direction, amount): (&Scrolled, Direction, f64),
    until: &str,
) -> Outcome {
    let session = call.session.as_str();
    let aim = Aim::parse(until)?;
    let deadline = Instant::now() + timeout(own_timeout, call)?;
    let vertical = direction.vertical();
    let platform = target.info.platform;
    let slop = tap_slop(platform);
    let mut strokes = 0u32;
    let mut still = 0u32;
    let mut last = None;
    // Where the element was when the last stroke went, and whether the
    // screen changed after it.
    let (mut was, mut changed) = (None, false);
    let mut carriage = Carriage::default();
    loop {
        target.catch_up()?;
        let found = aim::on_screen(target, session, &aim)?;
        let seen = found
            .as_ref()
            .and_then(|element| target.mirror.visibility(element.id));
        let area = stroke_area(target, scrolled, vertical, strokes)?;
        let longest = longest_in(&area, vertical);
        let step = amount.max(1.0).min(longest);
        check_stroke(platform, step, amount, longest)?;
        let next = seen.map(|seen| decide(&seen, vertical, step, slop));
        let viewport = target.mirror.scroll_viewport(area.center(), vertical);
        // Measured where a stroke was seen carrying the content past the
        // finger, iOS 27.0's Simulator; Android's lists follow the finger,
        // and a software-rendered emulator's looks can lag the stroke.
        if platform == Platform::Ios {
            let content = target.mirror.scroll_content(area.center(), vertical);
            let shown = viewport
                .map(|viewport| extent(&viewport, vertical))
                .filter(|&shown| shown > 0.0)
                .unwrap_or_else(|| extent(&area, vertical));
            carriage.look(content, found.is_some(), changed, shown, vertical);
        }
        let reach = carriage.shorter(search_stroke(step, viewport, area, vertical, slop), slop);
        if let (Some(Next::Stop), Some(element), Some(seen)) = (next, &found, &seen) {
            if let Some(reference) = element.reference {
                target.session(session).seen.insert(reference);
            }
            let (from, to) = last.unzip();
            return Ok(Success::new(json!({
                "scrolled": strokes > 0,
                "direction": direction.name(),
                "amount": reach,
                "strokes": strokes,
                "until": until,
                "visible": share(seen.fraction),
                "element": element_json(element),
                "from": from.map(at),
                "to": to.map(at),
            })));
        }
        let now = Instant::now();
        let reason = if next == Some(Next::Stuck) {
            Some(format!(
                "scrolling {} does not bring more of it in",
                if vertical {
                    "up or down"
                } else {
                    "left or right"
                }
            ))
        } else if still >= STILL_STROKES {
            Some("the content stopped moving".to_owned())
        } else if strokes >= UNTIL_STROKES {
            Some(format!("{UNTIL_STROKES} strokes are the most it takes"))
        } else if now >= deadline {
            Some(format!(
                "the {} ms timeout passed",
                timeout(own_timeout, call)?.as_millis()
            ))
        } else {
            None
        };
        if let Some(reason) = reason {
            let count = if strokes == 1 { "stroke" } else { "strokes" };
            let last_one = last.map_or_else(String::new, |(from, to)| {
                let now = found.as_ref().map(|element| element.bounds);
                format!(
                    ", the last from {from} to {to}, {}",
                    after_stroke(was, now, changed, vertical)
                )
            });
            let (place, mut data) = match seen {
                Some(seen) => (
                    format!("on screen but not mostly in view ({})", in_view(&seen)),
                    json!({"strokes": strokes, "until": until, "visible": share(seen.fraction)}),
                ),
                None => (
                    "not on screen".to_owned(),
                    json!({"strokes": strokes, "until": until}),
                ),
            };
            if let Some((from, to)) = last {
                data["from"] = at(from);
                data["to"] = at(to);
            }
            let message = format!(
                "{until} was {place} after {strokes} {count} scrolling {}{last_one}: {reason}; take a snapshot to see where the content is",
                direction.name()
            );
            return Err(Failure::new(code::ELEMENT_NOT_FOUND, message).with_data(data));
        }
        let (finger, length, duration) = match (next, carriage.back) {
            (Some(Next::Stroke { finger, length }), _) => {
                let length = carriage.shorter(length, slop);
                (finger, length, bring_in_duration(length))
            }
            (_, Some(back)) => (direction, back, SWIPE_DURATION),
            _ => (direction.opposite(), reach, SWIPE_DURATION),
        };
        let searching = !matches!(next, Some(Next::Stroke { .. }));
        let revision = target.mirror.revision();
        let (from, to) = stroke(area, finger, length);
        let outcome = target.mirror.act(&Action::Swipe {
            from,
            to,
            duration,
            release: Release::Resting,
        })?;
        if !outcome.accepted {
            return Err(rejected("scroll"));
        }
        strokes += 1;
        last = Some((from, to));
        was = found.as_ref().map(|element| element.bounds);
        carriage.stroked(searching.then_some(length));
        target.mirror.settle(&SettleOptions {
            max: UNTIL_SETTLE.min(deadline.saturating_duration_since(Instant::now())),
            ..SettleOptions::default()
        })?;
        target.catch_up()?;
        // The replica shows whether the stroke moved the content once the
        // reads it called for have run, such as the full read after a
        // window event.
        target.mirror.pump()?;
        changed = target.mirror.revision() != revision;
        if changed {
            still = 0;
        } else {
            still += 1;
        }
    }
}

/// What a scroll that looks for an element knows of how far its strokes
/// carry the content of the scroll container they move (pass-4-fixes,
/// design D10; see [`scroll_until`]).
pub(super) struct Carriage {
    /// How far the content moves for each point of the finger, as two looks
    /// that shared an element measured it after a stroke looking for the
    /// element, 1 at least.
    pub(super) per_point: f64,
    /// What the container held at the look before the last stroke.
    pub(super) before: Vec<(String, Rect)>,
    /// What it held at the last look that shares content with every look
    /// before it, while the scroll strokes back toward it.
    pub(super) anchor: Vec<(String, Rect)>,
    /// The length of the next stroke back, while the scroll looks for the
    /// content a stroke carried past what the container showed.
    pub(super) back: Option<f64>,
    /// The length of the last stroke when it looked for the element, rather
    /// than bring it in.
    pub(super) searched: Option<f64>,
}

impl Default for Carriage {
    fn default() -> Carriage {
        Carriage {
            per_point: 1.0,
            before: Vec::new(),
            anchor: Vec::new(),
            back: None,
            searched: None,
        }
    }
}

impl Carriage {
    /// Takes in what the container holds now, `content`, after the last
    /// stroke, which `changed` the screen or not, the element on screen or
    /// not (`found`), the container showing `shown` points along the axis.
    fn look(
        &mut self,
        content: Vec<(String, Rect)>,
        found: bool,
        changed: bool,
        shown: f64,
        vertical: bool,
    ) {
        let before = std::mem::take(&mut self.before);
        let mut passed = false;
        if let (Some(length), true) = (self.searched, changed) {
            match moved(&before, &content, vertical) {
                Some(moved) if moved >= 1.0 => self.per_point = (moved / length).max(1.0),
                None if self.back.is_none()
                    && !found
                    && !before.is_empty()
                    && !content.is_empty() =>
                {
                    // The stroke carried the content past what the
                    // container showed, farther than it shows.
                    self.per_point = self.per_point.max(shown / length);
                    self.anchor = before.clone();
                    self.back = Some(length / 2.0);
                    passed = true;
                }
                _ => {}
            }
        }
        if let (Some(back), false) = (self.back, passed) {
            if found || !changed || moved(&self.anchor, &content, vertical).is_some() {
                self.back = None;
            } else if moved(&before, &content, vertical).is_none() {
                // The stroke back carried the content past what the
                // container showed too.
                self.back = (back / 2.0 >= SHORTEST_BACK).then_some(back / 2.0);
            }
        }
        self.before = content;
    }

    /// Notes the stroke just sent, `searched` its length when it looked for
    /// the element.
    fn stroked(&mut self, searched: Option<f64>) {
        self.searched = searched;
    }

    /// A stroke of `length` points, a platform taking `slop` of them before
    /// the content moves, shortened to carry the content as far as `length`
    /// points of the finger would carry it as far as the finger.
    fn shorter(&self, length: f64, slop: f64) -> f64 {
        ((length - slop).max(0.0) / self.per_point + slop).min(length)
    }
}

/// How far the elements two looks at a scroll container, `was` and `now`,
/// both hold moved along the vertical axis, or the horizontal one: the
/// farthest any of them did, in points; `None` when they hold none in
/// common. Only what each look holds once counts, as a row's identifier
/// does, since what repeats, as the chevron the Expo fixture draws in every
/// row, cannot say which of its copies is which.
pub(super) fn moved(was: &[(String, Rect)], now: &[(String, Rect)], vertical: bool) -> Option<f64> {
    let once = |look: &[(String, Rect)], what: &str| {
        look.iter().filter(|(other, _)| other == what).count() == 1
    };
    now.iter()
        .filter(|(what, _)| once(now, what) && once(was, what))
        .filter_map(|(what, rect)| {
            was.iter().find(|(old, _)| old == what).map(|(_, old)| {
                if vertical {
                    (rect.top - old.top).abs()
                } else {
                    (rect.left - old.left).abs()
                }
            })
        })
        .reduce(f64::max)
}

/// What moved after a scroll's last stroke, as its failure says it: the
/// element, `was` where it was before the stroke and `now` where it is,
/// along the vertical axis or the horizontal one, or else the screen, when
/// it `changed`, or nothing.
pub(super) fn after_stroke(
    was: Option<Rect>,
    now: Option<Rect>,
    changed: bool,
    vertical: bool,
) -> String {
    if let (Some(was), Some(now)) = (was, now) {
        let shift = if vertical {
            now.top - was.top
        } else {
            now.left - was.left
        };
        if shift.abs() >= EDGE {
            let way = match (vertical, shift > 0.0) {
                (true, true) => "down",
                (true, false) => "up",
                (false, true) => "right",
                (false, false) => "left",
            };
            return format!("after which it moved {} points {way}", points(shift.abs()));
        }
    }
    if changed {
        "after which the screen changed".to_owned()
    } else {
        "after which nothing moved".to_owned()
    }
}
