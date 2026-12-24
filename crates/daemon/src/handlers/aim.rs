//! Element arguments: a ref as snapshots print it (`@e3`, `ref=e3`, `e3`)
//! or a selector: `#id` or `id=<id>` for a test identifier, `text=<text>` or
//! any other text for an element whose name or value contains it,
//! `text==<text>` for one whose whole name or value is the text, and
//! `role=<role>`.
//!
//! A session acts only on refs its own snapshots listed on the target,
//! which keeps refs isolated between sessions; the listing of the screen a
//! timeout prints, a `wait_timeout`'s or an `element_not_found`'s, is one
//! of them (real-app-fixes, design D4). A ref whose element is gone, which
//! an action or a query names, stands for its twin when the replica holds
//! one (`Mirror::twin`), the element the app rebuilt in its place, whose
//! ref the session's refs gain and the reply names in `resolved`
//! (action-verdicts, design D3); without one it fails `stale_ref`, naming
//! the dialog of system UI that holds the screen when one does
//! (pass-4-fixes, design D7). A
//! selector an action or a query names resolves any element the replica
//! holds, the first on screen and not covered before the rest, and waits up
//! to the command's timeout only for one the tree does not hold yet
//! (rn-app-fixes, designs D51 and D53): an action on a covered element, or
//! one out of view, then takes the path an action on its ref takes and is
//! refused naming the cover. Either first brings the replica up to the
//! display (`Attached::catch_up`), so an element is aimed at where it is.
//!
//! A wait for an exact text on screen, and the look of `scroll --until`,
//! go through the full listing, where every element on screen and not
//! covered is listed with its computed name and value, and wait between
//! looks while the mirror keeps the replica current.

mod repair;

use std::time::{Duration, Instant};

use mirror::Pattern;
use mirror::{
    Condition, Element, MirrorError, Rect, Ref, Role, Selector, Snapshot, SnapshotOptions,
    SnapshotSummary, Target, WaitOutcome,
};
use serde_json::{Value, json};

use crate::wire::code::{self, AMBIGUOUS_MATCH, ELEMENT_CHANGED, ELEMENT_NOT_FOUND};
use crate::wire::{Failure, Success};
use crate::worker::Attached;

/// An element argument.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Aim {
    Ref(Ref),
    Select(Selector),
    /// `text==<text>`: an element whose name or value is exactly the text.
    Exact(String),
}

/// How often an exact-text wait looks at the screen again; the mirror
/// applies what the target reports and reads what falls due in between.
const EXACT_SLICE: Duration = Duration::from_millis(10);

/// Lines of the interactive listing a timeout shows, as the mirror's own
/// wait timeouts do.
const SUMMARY_LINES: usize = 20;

const ROLES: [Role; 28] = [
    Role::Button,
    Role::Link,
    Role::Textbox,
    Role::Searchbox,
    Role::Checkbox,
    Role::Radio,
    Role::Switch,
    Role::Slider,
    Role::Combobox,
    Role::Tab,
    Role::Menuitem,
    Role::Option,
    Role::Heading,
    Role::Cell,
    Role::Listitem,
    Role::Text,
    Role::Image,
    Role::List,
    Role::Grid,
    Role::Tablist,
    Role::Toolbar,
    Role::Alert,
    Role::Dialog,
    Role::Progressbar,
    Role::Keyboard,
    Role::Webview,
    Role::Group,
    Role::Generic,
];

impl Aim {
    pub fn parse(text: &str) -> Result<Aim, Failure> {
        let trimmed = text.trim();
        if let Some(reference) = Ref::parse(trimmed) {
            return Ok(Aim::Ref(reference));
        }
        let invalid = |what: &str| {
            Failure::new(
                code::INVALID_ARGUMENT,
                format!("{text:?} is not {what}; use a ref such as @e3, #id, text=... or role=..."),
            )
        };
        if trimmed.starts_with('@') || trimmed.starts_with("ref=") {
            return Err(invalid("a ref"));
        }
        let indexed = trimmed
            .strip_prefix("nth=")
            .and_then(|rest| rest.split_once(' '));
        let shorthand = trimmed
            .strip_prefix("text=")
            .filter(|s| !s.starts_with('='))
            .and_then(|text| text.rsplit_once('#'))
            .filter(|(_, index)| !index.is_empty() && index.chars().all(|c| c.is_ascii_digit()));
        if indexed.is_some() || shorthand.is_some() {
            let (index, base) = match indexed {
                Some((index, base)) => (index, base.to_owned()),
                None => {
                    let (text, index) = shorthand.unwrap();
                    (index, format!("text={text}"))
                }
            };
            let index = index
                .parse::<usize>()
                .ok()
                .filter(|i| *i > 0)
                .ok_or_else(|| invalid("a positive one-based occurrence"))?;
            if base.trim().starts_with("nth=") {
                return Err(invalid("a single occurrence index"));
            }
            let mut selector = match Aim::parse(&base)? {
                Aim::Select(s) => s,
                Aim::Exact(text) => exact(&text),
                Aim::Ref(_) => return Err(invalid("an indexed selector, not a ref")),
            };
            if selector.ordinal.is_some() {
                return Err(invalid("a single occurrence index"));
            }
            selector.ordinal = Some(index);
            return Ok(Aim::Select(selector));
        }
        if let Some(id) = trimmed
            .strip_prefix('#')
            .or_else(|| trimmed.strip_prefix("id="))
        {
            if id.is_empty() {
                return Err(invalid("an identifier"));
            }
            return Ok(Aim::Select(Selector::identifier(id)));
        }
        if let Some(text) = trimmed.strip_prefix("text==") {
            if text.is_empty() {
                return Err(invalid("an exact text"));
            }
            return Ok(Aim::Exact(text.to_owned()));
        }
        if let Some(source) = trimmed.strip_prefix("text~=") {
            if source.is_empty() {
                return Err(invalid("a nonempty pattern"));
            }
            return Ok(Aim::Select(Selector {
                pattern: Some(pattern(source, text)?),
                ..Selector::default()
            }));
        }
        if let Some(name) = trimmed.strip_prefix("role=") {
            let (name, text) = name
                .split_once(' ')
                .map_or((name, None), |(role, rest)| (role, Some(rest.trim())));
            let role = ROLES
                .into_iter()
                .find(|role| role.as_str() == name)
                .ok_or_else(|| invalid("a role"))?;
            let mut selector = Selector {
                role: Some(role),
                ..Selector::default()
            };
            if let Some(text) = text {
                if let Some(source) = text.strip_prefix("text~=") {
                    if source.is_empty() {
                        return Err(invalid("a nonempty pattern"));
                    }
                    selector.pattern = Some(pattern(source, text)?);
                    return Ok(Aim::Select(selector));
                }
                let (text, exact) = if let Some(text) = text.strip_prefix("text==") {
                    (text, true)
                } else if let Some(text) = text.strip_prefix("text=") {
                    (text, false)
                } else {
                    return Err(invalid(
                        "a role followed by text=..., text==... or text~=...",
                    ));
                };
                if text.is_empty() {
                    return Err(invalid("a nonempty text"));
                }
                selector.text = Some(text.to_owned());
                selector.exact = exact;
            }
            return Ok(Aim::Select(selector));
        }
        let text = trimmed.strip_prefix("text=").unwrap_or(trimmed);
        if text.is_empty() {
            return Err(invalid("an element"));
        }
        Ok(Aim::Select(Selector::text(text)))
    }
}

/// The pattern of a `text~=` selector; `whole` is the selector as written.
fn pattern(source: &str, whole: &str) -> Result<Pattern, Failure> {
    Pattern::new(source).map_err(|e| {
        Failure::new(
            code::INVALID_ARGUMENT,
            format!("{whole:?} has no valid regular expression after text~=: {e}"),
        )
    })
}

/// A stale ref that stood for its twin (design D3 of action-verdicts): the
/// ref the request named and the twin's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub stale: Ref,
    pub twin: Ref,
}

/// `success` with the twin its request's stale ref stood for, when it
/// stood for one: `resolved`, `{"stale": "@e221", "ref": "@e240"}`.
pub(crate) fn with_resolved(mut success: Success, resolved: Option<Resolved>) -> Success {
    if let (Some(resolved), Value::Object(data)) = (resolved, &mut success.data) {
        data.insert(
            "resolved".into(),
            json!({"stale": format!("@{}", resolved.stale), "ref": format!("@{}", resolved.twin)}),
        );
    }
    success
}

/// The ref an action or a query on `reference`, which `session`'s
/// snapshots must have listed, goes to: `reference` while it names its
/// element, else, once it is stale, its twin's ([`mirror::Mirror::twin`]),
/// which the session's refs gain, with the resolution. A stale ref without
/// a twin fails `stale_ref` ([`stale_failure`]); any other failure to
/// resolve the ref is left to the command, which meets it where it acts.
fn current(
    target: &mut Attached,
    session: &str,
    reference: Ref,
    purpose: Option<repair::Purpose>,
) -> Result<(Ref, Option<Resolved>), Failure> {
    check_seen(target, session, reference)?;
    let stale = match target.mirror.resolve(reference) {
        Err(stale @ MirrorError::StaleRef { .. }) => stale,
        _ => return Ok((reference, None)),
    };
    let Some(twin) = target
        .mirror
        .twin(reference)
        .and_then(|twin| twin.reference)
    else {
        let named = match &stale {
            MirrorError::StaleRef {
                was: Some((_, name)),
                ..
            } => Some(name.clone()),
            _ => None,
        };
        let failure = stale_failure(target, stale);
        return Err(if let Some(purpose) = purpose {
            match repair::observe(
                target,
                session,
                repair::Requested::Stale(reference),
                purpose,
            ) {
                Some(advice) => advice.add(failure),
                None => failure,
            }
        } else {
            suggesting(target, failure, named.as_deref())
        });
    };
    target.session(session).seen.insert(twin);
    Ok((
        twin,
        Some(Resolved {
            stale: reference,
            twin,
        }),
    ))
}

/// What a ref's element, as the session's snapshot listed it, scores against
/// the element the replica holds for it now, and the score it needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Weighed {
    pub score: f64,
    pub threshold: f64,
}

/// A move of up to this share of the screen's diagonal is a near one: 150
/// physical pixels of the roughly 3000 a phone's diagonal measures.
const NEAR: f64 = 0.05;

/// The score a near element needs, and a far one.
const NEAR_THRESHOLD: f64 = 0.55;
const FAR_THRESHOLD: f64 = 0.75;

/// Whether `now` shares `expected`'s identifier.
fn same_identifier(expected: &Element, now: &Element) -> bool {
    expected.identifier.is_some() && expected.identifier == now.identifier
}

/// Whether `now` shares one of `expected`'s texts, its name or its value.
fn same_text(expected: &Element, now: &Element) -> bool {
    let texts = |e: &Element| [Some(e.name.clone()), e.value.clone()];
    texts(expected)
        .into_iter()
        .flatten()
        .filter(|text| !text.is_empty())
        .any(|text| texts(now).contains(&Some(text)))
}

/// Weighs `now` against `expected`, the element as it was listed, in the way
/// ARTEMIS weighs the element it finds for a recorded step: the identifier
/// 0.5, the text 0.4, the overlap of the bounds 0.3 and whether the old
/// bounds hold the point a tap would go to, `now`'s centre, 0.3; a near
/// element needs 0.55, a far one 0.75. `diagonal` is the screen's, in points.
fn weigh(expected: &Element, now: &Element, diagonal: f64) -> Weighed {
    let identifier = same_identifier(expected, now);
    let text = same_text(expected, now);
    let overlap = expected.bounds.intersect(&now.bounds);
    let shared = overlap.width() * overlap.height();
    let area = |r: &Rect| r.width() * r.height();
    let union = area(&expected.bounds) + area(&now.bounds) - shared;
    let iou = if union > 0.0 { shared / union } else { 0.0 };
    let tap = now.bounds.center();
    let inside = expected.bounds.contains(tap);
    let from = expected.bounds.center();
    let displacement = (tap.x - from.x).hypot(tap.y - from.y);
    let near = displacement <= NEAR * diagonal;
    let flag = |held: bool| if held { 1.0 } else { 0.0 };
    Weighed {
        score: 0.5 * flag(identifier) + 0.4 * flag(text) + 0.3 * iou + 0.3 * flag(inside),
        threshold: if near { NEAR_THRESHOLD } else { FAR_THRESHOLD },
    }
}

/// Fails `element_changed` when the element `current` names is no longer the
/// one `requested` was listed for in `session`'s last snapshot, that is when
/// the element weighs below its threshold ([`weigh`]) against the listed one,
/// and says which way: `shifted` when the element is found elsewhere (its
/// ref and where it is), `occupied` when another element lies where the
/// listed one was (that element), else `disappeared`. It compares what the
/// replica already holds and reads nothing; with nothing listed for the ref,
/// no screen size to measure against or an element the replica cannot give,
/// there is nothing to compare, and the action goes on. A ref that still
/// names the node it was listed for is left to the mirror, which pairs it.
fn verify(
    target: &mut Attached,
    session: &str,
    requested: Ref,
    current: Ref,
) -> Result<(), Failure> {
    let Some(last) = target.session(session).last.as_ref() else {
        return Ok(());
    };
    let Some(expected) = last
        .elements
        .iter()
        .find(|e| e.reference == Some(requested))
    else {
        return Ok(());
    };
    let expected = expected.clone();
    let diagonal = last
        .windows
        .iter()
        .map(|w| w.bounds.width().hypot(w.bounds.height()))
        .fold(0.0, f64::max);
    if diagonal <= 0.0 {
        return Ok(());
    }
    let Ok(now) = target.mirror.resolve(current) else {
        return Ok(());
    };
    if expected.id == now.id && expected.identifier == now.identifier {
        return Ok(());
    }
    let weighed = weigh(&expected, &now, diagonal);
    if weighed.score >= weighed.threshold {
        return Ok(());
    }
    let named = format!("@{requested} ({})", describe(&expected));
    let score = format!(
        "it scores {:.2} of the {:.2} it needs",
        weighed.score, weighed.threshold
    );
    let (kind, message, data) = if same_identifier(&expected, &now) || same_text(&expected, &now) {
        let at = now.bounds.center();
        (
            "shifted",
            format!(
                "{named} is now {} at {at}, @{current}, far from where it was listed; {score}, so nothing was tapped; act on @{current} or take a new snapshot",
                describe(&now)
            ),
            json!({"ref": format!("@{current}"), "x": at.x, "y": at.y}),
        )
    } else if let Some(over) = target
        .mirror
        .hit(expected.bounds.center())
        .filter(|hit| hit.id != now.id)
    {
        let held = over
            .reference
            .filter(|reference| target.session(session).seen.contains(reference));
        (
            "occupied",
            format!(
                "{named} lay where {} is now; {score}, so nothing was tapped; take a new snapshot",
                describe(&over)
            ),
            json!({"by": {
                "role": over.role.as_str(),
                "name": over.name,
                "ref": held.map(|reference| format!("@{reference}")),
            }}),
        )
    } else {
        (
            "disappeared",
            format!(
                "{named} is gone: nothing like it lies on the screen now; {score}, so nothing was tapped; take a new snapshot"
            ),
            json!({}),
        )
    };
    let mut data = data;
    data["kind"] = kind.into();
    Err(Failure::new(ELEMENT_CHANGED, message).with_data(data))
}

/// An element as a message names it: its role and, when it has one, its name.
fn describe(element: &Element) -> String {
    if element.name.is_empty() {
        element.role.to_string()
    } else {
        format!("{} {:?}", element.role, element.name)
    }
}

/// The failure of `stale`, a stale ref without a twin: `stale_ref` as the
/// mirror words it, and while a dialog of system UI holds the screen
/// (`Mirror::system_dialog`), as a permission alert does, one that names the
/// dialog and says to dismiss it before a new snapshot, whose refs would be
/// the dialog's buttons alone: on a Simulator the reader reads system UI's
/// process while its alert shows, so the app's elements leave the replica,
/// and on the fourth pass Chrome's refs went stale under its dialogs
/// (pass-4-fixes, design D7).
fn stale_failure(target: &Attached, stale: MirrorError) -> Failure {
    let dialog = target.mirror.system_dialog();
    let (MirrorError::StaleRef { reference, was, .. }, Some(dialog)) = (&stale, dialog) else {
        return stale.into();
    };
    let what = match was {
        Some((role, name)) if !name.is_empty() => format!("{role} {name:?}"),
        Some((role, _)) => role.to_string(),
        None => "element".to_owned(),
    };
    Failure::new(
        mirror::code::STALE_REF,
        format!(
            "{reference} is stale: the {what} it named is not on the screen while {dialog} of system UI stands in front of it; dismiss the dialog first, with one of the buttons a snapshot lists, then take a new snapshot and use its refs"
        ),
    )
}

/// Fails unless `session`'s snapshots of the target listed `reference`.
pub(crate) fn check_seen(
    target: &mut Attached,
    session: &str,
    reference: Ref,
) -> Result<(), Failure> {
    let id = target.info.id.clone();
    if target.session(session).seen.contains(&reference) {
        return Ok(());
    }
    Err(Failure::new(
        mirror::code::UNKNOWN_REF,
        format!(
            "@{reference} is not a ref from session \"{session}\"'s snapshots of {id}; take a snapshot and use the refs it prints"
        ),
    ))
}

/// The first element on screen that `selector` matches, waiting up to
/// `timeout`; a timeout becomes `element_not_found` with the screen seen,
/// whose refs go to `session`.
fn find(
    target: &mut Attached,
    session: &str,
    selector: &Selector,
    timeout: Duration,
) -> Result<Element, Failure> {
    find_in(
        target,
        session,
        (selector, Condition::Appear),
        timeout,
        None,
    )
}

/// The first element that `selector` matches as `condition` looks for it,
/// waiting up to `timeout`; a timeout becomes `element_not_found` with the
/// screen seen, whose refs go to `session` ([`summary`]).
fn find_in(
    target: &mut Attached,
    session: &str,
    (selector, condition): (&Selector, Condition),
    timeout: Duration,
    purpose: Option<repair::Purpose>,
) -> Result<Element, Failure> {
    match target.mirror.wait(selector, condition, timeout) {
        Ok(outcome) => {
            let element = outcome
                .element
                .ok_or_else(|| Failure::internal("a wait for an element returned none"))?;
            unambiguous(target, session, selector, &element)?;
            Ok(element)
        }
        Err(MirrorError::WaitTimeout { waited, .. }) => {
            // Capture previous context before summary replaces it.
            let advice = purpose.and_then(|purpose| {
                repair::observe(
                    target,
                    session,
                    repair::Requested::Selector(selector),
                    purpose,
                )
            });
            let summary = summary(target, session)?;
            let failure = Failure::new(
                ELEMENT_NOT_FOUND,
                format!(
                    "no element matches {selector} after {} ms; the screen shows {summary}",
                    waited.as_millis()
                ),
            );
            Err(if let Some(advice) = advice {
                advice.add(failure)
            } else if purpose.is_none() {
                suggesting(
                    target,
                    failure,
                    selector.identifier.as_deref().or(selector.text.as_deref()),
                )
            } else {
                failure
            })
        }
        Err(error) => Err(error.into()),
    }
}

/// The most candidates an `ambiguous_match` names.
const CANDIDATES: usize = 5;

/// The least similarity, 1 minus the edit distance over the longer text's
/// length, a label or an identifier needs to be suggested for a query that
/// matched nothing.
const SUGGEST_FROM: f64 = 0.4;

/// The most suggestions a failure names.
const SUGGESTIONS: usize = 3;

/// Fails `ambiguous_match` when `selector`, a text that need only be
/// contained or an identifier, matches several elements on screen as well
/// as `chosen`, which the mirror picked by its preference (a whole text
/// before one that contains it, the first on screen and not covered): the
/// listing's elements in the same tier, nested elements of one control
/// counted once, name at most [`CANDIDATES`] with their refs, which the
/// session gains. Left alone when `chosen` is not on screen, the listing
/// cannot be had, or the selector names an exact text, a role or a ref.
fn unambiguous(
    target: &mut Attached,
    session: &str,
    selector: &Selector,
    chosen: &Element,
) -> Result<(), Failure> {
    if selector.ordinal.is_some() {
        return Ok(());
    }
    let by_text = by_text_only(selector) || selector.pattern.is_some();
    if selector.reference.is_some() || !(by_text || selector.identifier.is_some()) {
        return Ok(());
    }
    let Ok(listing) = target.mirror.snapshot(&SnapshotOptions::full()) else {
        return Ok(());
    };
    let text = selector
        .text
        .as_deref()
        .map(|text| text.trim().to_lowercase());
    let whole = |e: &Element| {
        text.as_deref().is_none_or(|text| {
            let holds = |shown: &str| shown.trim().to_lowercase() == text;
            holds(&e.name) || e.value.as_deref().is_some_and(holds)
        })
    };
    let matches = |e: &Element| {
        selector.text.as_deref().is_none_or(|text| {
            e.name.contains(text) || e.value.as_deref().is_some_and(|v| v.contains(text))
        }) && selector
            .identifier
            .as_deref()
            .is_none_or(|id| e.identifier.as_deref() == Some(id))
            && selector.pattern.as_ref().is_none_or(|p| {
                p.is_match(&e.name) || e.value.as_deref().is_some_and(|v| p.is_match(v))
            })
            && selector.role.is_none_or(|role| e.role == role)
    };
    if !listing.elements.iter().any(|e| e.id == chosen.id) {
        return Ok(());
    }
    let tier = whole(chosen);
    let mut tied: Vec<&Element> = Vec::new();
    for e in listing
        .elements
        .iter()
        .filter(|e| matches(e) && whole(e) == tier)
    {
        let nested = tied
            .iter()
            .any(|t| target.mirror.holds(t.id, e.id) || target.mirror.holds(e.id, t.id));
        if !nested {
            tied.push(e);
        }
    }
    if tied.len() < 2 {
        return Ok(());
    }
    let label = |e: &Element| {
        [
            Some(e.name.as_str()),
            e.value.as_deref(),
            e.identifier.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find(|text| !text.is_empty())
        .unwrap_or_default()
        .to_owned()
    };
    let labels: Vec<String> = tied.iter().map(|e| label(e)).collect();
    let apart = apart(&labels.iter().map(String::as_str).collect::<Vec<_>>());
    let candidates: Vec<Value> = tied
        .iter()
        .enumerate()
        .take(CANDIDATES)
        .map(|(i, e)| {
            json!({
                "ref": e.reference.map(|r| format!("@{r}")),
                "role": e.role.as_str(),
                "label": labels[i],
                "use": apart[i],
            })
        })
        .collect();
    let named: Vec<String> = tied
        .iter()
        .take(CANDIDATES)
        .map(|e| match e.reference {
            Some(reference) => format!("@{reference} {}", describe(e)),
            None => describe(e),
        })
        .collect();
    let count = tied.len();
    let first = tied.first().and_then(|e| e.reference);
    let by_ref = first.map_or(String::new(), |r| format!(" (click @{r})"));
    let sets_apart: Vec<&str> = apart
        .iter()
        .take(CANDIDATES)
        .filter_map(|a| a.as_deref())
        .collect();
    let by_text = if sets_apart.is_empty() {
        String::new()
    } else {
        format!(", by what sets it apart ({})", sets_apart.join(" | "))
    };
    let inside = match first {
        Some(r) if by_text_only(selector) => format!(
            "; a text that is only part of an element's name is tapped at the element's centre, not where it is drawn: for a control inside it, click X Y within its bounds (get box @{r})"
        ),
        _ => String::new(),
    };
    let message = format!(
        "{selector} matches {count} elements on screen equally, {}{}; pick one by its ref{by_ref}{by_text}, its #id or text== for its whole text{inside}",
        named.join(", "),
        if count > CANDIDATES { ", ..." } else { "" }
    );
    super::view::remember(target, session, listing);
    Err(Failure::new(AMBIGUOUS_MATCH, message)
        .with_data(json!({"count": count, "candidates": candidates})))
}

/// For each name of candidates, the selector that picks it and none of the
/// others, if any: the first of its comma-separated parts that no other name
/// has (`text=Rose Allure`), or its whole name when that is the part
/// (`text==Plain`), since a text that is contained would match its twins.
fn apart(names: &[&str]) -> Vec<Option<String>> {
    let parts = |name: &str| -> Vec<String> {
        name.split(',')
            .map(|part| part.trim().to_owned())
            .filter(|part| !part.is_empty())
            .collect()
    };
    names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let others: Vec<Vec<String>> = names
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, other)| parts(other))
                .collect();
            parts(name)
                .into_iter()
                .find(|part| !others.iter().any(|o| o.contains(part)))
                .map(|part| {
                    if part == name.trim() {
                        format!("text=={part}")
                    } else {
                        format!("text={part}")
                    }
                })
        })
        .collect()
}

/// Whether `selector` picks by a contained text alone.
fn by_text_only(selector: &Selector) -> bool {
    selector.text.is_some() && !selector.exact && selector.identifier.is_none()
}

/// The edit distance of two texts, by insertions, deletions and
/// substitutions of a character.
fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(x != *y))
                .min(above + 1)
                .min(row[j] + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

/// How alike two texts are, case aside, from 0 to 1: the whole of them, or,
/// for a query of 4 characters or more that a longer label nearly contains
/// ("Sign in" against "Sign in to continue"), how closely the best part of
/// the label matches it, held to 0.8 so that a whole match still ranks first.
fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (short, long) = (a.chars().count(), b.chars().count());
    let longest = short.max(long);
    if longest == 0 {
        return 0.0;
    }
    let whole = 1.0 - levenshtein(&a, &b) as f64 / longest as f64;
    if short < 4 || long <= short {
        return whole;
    }
    whole.max(0.8 * (1.0 - nearest_part(&a, &b) as f64 / short as f64))
}

/// The least edit distance of `needle` to any part of `haystack`.
fn nearest_part(needle: &str, haystack: &str) -> usize {
    let h: Vec<char> = haystack.chars().collect();
    let mut row: Vec<usize> = vec![0; h.len() + 1];
    for (i, x) in needle.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in h.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(x != *y))
                .min(above + 1)
                .min(row[j] + 1);
            diagonal = above;
        }
    }
    row.into_iter().min().unwrap_or(needle.chars().count())
}

/// `failure` with the labels and identifiers on the screen now that
/// resemble `query` best, at least [`SUGGEST_FROM`] alike: a `did you mean`
/// in its message, as selectors to name them by (`text=Login`,
/// `#tab-login`), and `didYouMean` in its data. `failure` itself when
/// `query` is none, nothing resembles it or the screen cannot be had.
fn suggesting(target: &mut Attached, failure: Failure, query: Option<&str>) -> Failure {
    let Some(query) = query.filter(|query| !query.is_empty()) else {
        return failure;
    };
    let Ok(listing) = target.mirror.snapshot(&SnapshotOptions::full()) else {
        return failure;
    };
    let mut scored: Vec<(f64, String)> = Vec::new();
    for e in &listing.elements {
        let named = [Some(e.name.as_str()), e.value.as_deref()]
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .map(|text| (text, format!("text={text}")));
        let identified = e
            .identifier
            .iter()
            .map(|id| (id.as_str(), format!("#{id}")));
        for (shown, selector) in named.chain(identified) {
            let alike = similarity(query, shown);
            if alike >= SUGGEST_FROM && !scored.iter().any(|(_, known)| *known == selector) {
                scored.push((alike, selector));
            }
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let suggestions: Vec<String> = scored
        .into_iter()
        .take(SUGGESTIONS)
        .map(|(_, selector)| selector)
        .collect();
    let [first, rest @ ..] = suggestions.as_slice() else {
        return failure;
    };
    let mut message = format!("{}; did you mean {first}", failure.message);
    for other in rest {
        message.push_str(&format!(" or {other}"));
    }
    message.push('?');
    let mut data = failure.data.clone().unwrap_or_else(|| json!({}));
    data["didYouMean"] = json!(suggestions);
    Failure {
        message,
        data: Some(data),
        ..failure
    }
}

/// Waits until an element matching `selector` meets `condition`, as the
/// mirror's wait does, up to `timeout`; its timeout fails with
/// `wait_timeout` and the screen seen, whose refs go to `session`
/// ([`summary`]).
pub(crate) fn wait(
    target: &mut Attached,
    session: &str,
    (selector, condition): (&Selector, Condition),
    timeout: Duration,
) -> Result<WaitOutcome, Failure> {
    match target.mirror.wait(selector, condition, timeout) {
        Ok(outcome) => Ok(outcome),
        Err(MirrorError::WaitTimeout { waited, .. }) => {
            let summary = summary(target, session)?;
            // A wait for something to go away has no label to get wrong.
            let query = matches!(
                condition,
                Condition::Appear | Condition::Enabled | Condition::Attached
            )
            .then(|| selector.identifier.as_deref().or(selector.text.as_deref()))
            .flatten();
            Err(suggesting(
                target,
                Failure::new(
                    mirror::code::WAIT_TIMEOUT,
                    format!(
                        "waited {} ms for {selector} to {}; the screen now shows {summary}",
                        waited.as_millis(),
                        condition.name()
                    ),
                ),
                query,
            ))
        }
        Err(error) => Err(error.into()),
    }
}

/// The element an argument names as the replica holds it, in view or not,
/// as a query reads it (rn-app-fixes, design D51): a ref's element, or its
/// twin's for a stale ref ([`current`]), with the resolution, or the first
/// the replica holds that a selector matches, waiting up to `timeout` for
/// one; a timeout becomes `element_not_found` with the screen seen. On
/// the fourth production-app run's feed scrolled to its end, `get box` on rows
/// scrolled above, which the tree held, waited out its 10 s for a match on
/// screen.
pub(crate) fn held(
    target: &mut Attached,
    session: &str,
    aim: &Aim,
    timeout: Duration,
) -> Result<(Element, Option<Resolved>), Failure> {
    target.catch_up()?;
    match aim {
        Aim::Ref(reference) => {
            let (reference, resolved) = current(target, session, *reference, None)?;
            Ok((target.mirror.resolve(reference)?, resolved))
        }
        Aim::Select(selector) => find_in(
            target,
            session,
            (selector, Condition::Attached),
            timeout,
            None,
        )
        .map(|e| (e, None)),
        Aim::Exact(text) => {
            let selector = exact(text);
            find_in(
                target,
                session,
                (&selector, Condition::Attached),
                timeout,
                None,
            )
            .map(|e| (e, None))
        }
    }
}

/// A selector for an element whose whole name or value is `text`.
pub(crate) fn exact(text: &str) -> Selector {
    Selector {
        text: Some(text.to_owned()),
        exact: true,
        ..Selector::default()
    }
}

/// Whether `element` is in view: a tap reaches part of it, inside what its
/// scroll containers show and from under what covers it.
pub(crate) fn in_view(target: &Attached, element: &Element) -> bool {
    target
        .mirror
        .visibility(element.id)
        .is_some_and(|seen| seen.fraction > 0.0)
}

/// The switch an element stands for, as the full listing holds it
/// (real-app-fixes, design D6): `click` presses its control
/// ([`Switch::control`]), and `get value` and `get text` read it.
pub(crate) struct Switch {
    listing: Vec<Element>,
    at: usize,
}

impl Switch {
    /// The switch itself.
    pub(crate) fn element(&self) -> &Element {
        &self.listing[self.at]
    }

    /// The control the switch draws: the first switch the listing lists
    /// below it, as the Simulator's reader gives UIKit's switch cells and
    /// SwiftUI's toggles, or the switch itself.
    pub(crate) fn control(&self) -> &Element {
        let control = below(&self.listing, self.at)
            .find(|&k| self.listing[k].role == Role::Switch)
            .unwrap_or(self.at);
        &self.listing[control]
    }
}

/// The places of the elements `elements` lists below the one at `at`.
fn below(elements: &[Element], at: usize) -> impl Iterator<Item = usize> + '_ {
    let depth = elements[at].depth;
    (at + 1..elements.len()).take_while(move |&k| elements[k].depth > depth)
}

/// The switch `element` stands for, from the full listing (real-app-fixes,
/// design D6): `element` itself when it is a switch, else the first switch
/// below it that shares its identifier, as the table cell around Settings'
/// Bold Text switch, else the nearest switch above it that shares it, as
/// the label inside that switch. `None` when `element` is no switch and no
/// switch shares its identifier so, or the listing does not hold it. In
/// task 3.3 the identifier the switch shares named the table cell around
/// it, whose centre, on the label, flipped it 0 times in 10; in the second
/// pass on real apps `get value` by that identifier read the cell, which
/// holds no state, while the switch was on.
pub(crate) fn switch_of(
    target: &mut Attached,
    element: &Element,
) -> Result<Option<Switch>, Failure> {
    if element.role != Role::Switch && element.identifier.is_none() {
        return Ok(None);
    }
    let listing = target.mirror.snapshot(&SnapshotOptions::full())?.elements;
    let Some(at) = listing.iter().position(|listed| listed.id == element.id) else {
        return Ok(None);
    };
    let shares = |k: &usize| {
        listing[*k].role == Role::Switch && listing[*k].identifier == element.identifier
    };
    let switch = if element.role == Role::Switch {
        Some(at)
    } else {
        below(&listing, at).find(shares).or_else(|| {
            let mut depth = listing[at].depth;
            (0..at)
                .rev()
                .filter(|&k| {
                    let above = listing[k].depth < depth;
                    if above {
                        depth = listing[k].depth;
                    }
                    above
                })
                .find(shares)
        })
    };
    Ok(switch.map(|at| Switch { listing, at }))
}

/// The element an argument names, as the replica shows it now: for a stale
/// ref its twin's ([`current`]), with the resolution.
pub(crate) fn element(
    target: &mut Attached,
    session: &str,
    aim: &Aim,
    timeout: Duration,
) -> Result<(Element, Option<Resolved>), Failure> {
    target.catch_up()?;
    match aim {
        Aim::Ref(reference) => {
            let (reference, resolved) = current(target, session, *reference, None)?;
            Ok((target.mirror.resolve(reference)?, resolved))
        }
        Aim::Select(selector) => find(target, session, selector, timeout).map(|e| (e, None)),
        Aim::Exact(text) => find_exact(target, session, text, timeout).map(|e| (e, None)),
    }
}

/// Where an action lands, as [`action_target`] gives it: where the tap
/// goes, the ref it names, the element a selector matched and the twin a
/// stale ref stood for.
pub(crate) type Landing = (Target, Option<Ref>, Option<Element>, Option<Resolved>);

/// Where an action on an argument lands: a ref, which the mirror checks
/// for being stale, covered or scrolled away, the twin's for a stale ref
/// ([`current`]), with the resolution, or for a selector the center of the
/// element it matched among those the replica holds, on screen or not
/// ([`find_held`]); with the element a selector matched.
pub(crate) fn action_target(
    target: &mut Attached,
    session: &str,
    aim: &Aim,
    timeout: Duration,
) -> Result<Landing, Failure> {
    target.catch_up()?;
    let (aimed, reference, found) = match aim {
        Aim::Ref(reference) => {
            let (current, resolved) =
                current(target, session, *reference, Some(repair::Purpose::Tap))?;
            verify(target, session, *reference, current)?;
            return Ok((Target::Ref(current), Some(current), None, resolved));
        }
        Aim::Select(selector) => aimed_at(find_held(
            target,
            session,
            selector,
            timeout,
            repair::Purpose::Tap,
        )?),
        Aim::Exact(text) => aimed_at(find_held(
            target,
            session,
            &exact(text),
            timeout,
            repair::Purpose::Tap,
        )?),
    };
    Ok((aimed, reference, found, None))
}

/// The element an action's selector names, as the replica holds it
/// (rn-app-fixes, design D53): the first on screen and not covered that
/// `selector` matches, else the first the replica holds, in view or not,
/// within one read, as a query finds it; only for an element the tree does
/// not hold yet does it wait, up to `timeout`, a timeout becoming
/// `element_not_found` with the screen seen. On the fifth production-app run a
/// click by text on a text a button covered whole, a click by identifier on
/// a control a footer's view held and a fill by identifier on a field
/// behind a dialog waited out their 10 s for the element on screen and
/// failed `element_not_found`, where their refs answered `element_covered`
/// in 51 to 93 ms.
fn find_held(
    target: &mut Attached,
    session: &str,
    selector: &Selector,
    timeout: Duration,
    purpose: repair::Purpose,
) -> Result<Element, Failure> {
    find_in(
        target,
        session,
        (selector, Condition::Attached),
        timeout,
        Some(purpose),
    )
}

/// Where an action on a found element lands: its ref, which the mirror
/// checks, else its center; with the element.
fn aimed_at(element: Element) -> (Target, Option<Ref>, Option<Element>) {
    match element.reference {
        Some(reference) => (Target::Ref(reference), Some(reference), Some(element)),
        None => (Target::Point(element.bounds.center()), None, Some(element)),
    }
}

/// Where text for an argument goes.
pub(crate) enum TextTarget {
    /// The element a ref names.
    Field(Ref),
    /// The one field inside the node an identifier named, with that node
    /// (rn-app-fixes, design D39).
    Within(Ref, Element),
    /// The node an identifier named, which takes no text, holds no field and
    /// has no ref, with the selector that found it: the text goes to the
    /// input a tap on it gives the focus, if the keyboard comes up (design
    /// D44).
    Raising(Element, Selector),
}

/// Where text for the element an argument names goes, for text entry, as
/// `action`, the command given `given`, enters it: its ref, which a
/// selector's element, found among those the replica holds ([`find_held`]),
/// gets from an interactive listing if no snapshot listed it, once a tap
/// reaches it: one covered, or out of view, is refused as a tap on it is
/// (`act::within_reach`, rn-app-fixes design D53). An identifier that names
/// a node taking no text and holding exactly one field gives the field's
/// ref, with the node it named (design D39): on the production-app run's code
/// step the identifier named a React Native code input's view, around a
/// field without an area. One that names such a node holding no field and
/// without a ref gives the node, for the input a tap on it focuses (design
/// D44): on the third production-app run's second visit the code input's view
/// held nothing, the app's input not in the tree. A stale ref gives its
/// twin's ([`current`]), with the resolution.
pub(crate) fn text_ref(
    target: &mut Attached,
    session: &str,
    (aim, given, action): (&Aim, &str, &str),
    timeout: Duration,
) -> Result<(TextTarget, Option<Resolved>), Failure> {
    target.catch_up()?;
    match aim {
        Aim::Ref(reference) => {
            let (current, resolved) =
                current(target, session, *reference, Some(repair::Purpose::Text))?;
            verify(target, session, *reference, current)?;
            Ok((TextTarget::Field(current), resolved))
        }
        Aim::Select(selector) => {
            selected_text_ref(target, session, (selector, given, action), timeout)
                .map(|aimed| (aimed, None))
        }
        Aim::Exact(text) => {
            let element = find_held(
                target,
                session,
                &exact(text),
                timeout,
                repair::Purpose::Text,
            )?;
            super::act::within_reach(target, action, &element, given)?;
            let reference = listed_ref(target, &element, &format!("exact text {text:?}"))?;
            Ok((TextTarget::Field(reference), None))
        }
    }
}

/// Where text for the element `selector` names goes, as [`text_ref`] has
/// it.
fn selected_text_ref(
    target: &mut Attached,
    session: &str,
    (selector, given, action): (&Selector, &str, &str),
    timeout: Duration,
) -> Result<TextTarget, Failure> {
    let element = find_held(target, session, selector, timeout, repair::Purpose::Text)?;
    super::act::within_reach(target, action, &element, given)?;
    let takes_text = matches!(element.role, Role::Textbox | Role::Searchbox);
    if selector.identifier.is_none() || takes_text {
        return Ok(TextTarget::Field(listed_ref(
            target,
            &element,
            &selector.to_string(),
        )?));
    }
    if let Some(field) = target.mirror.field_within(element.id)
        && let Some(reference) = field.reference
    {
        return Ok(TextTarget::Within(reference, element));
    }
    match listed_ref(target, &element, &selector.to_string()) {
        Ok(reference) => Ok(TextTarget::Field(reference)),
        Err(_) if target.mirror.fields_within(element.id) == Some(0) => {
            Ok(TextTarget::Raising(element, selector.clone()))
        }
        Err(failure) => Err(failure),
    }
}

/// The ref of `element`, from an interactive listing if no snapshot listed
/// it; `described` names the argument that found it.
fn listed_ref(target: &mut Attached, element: &Element, described: &str) -> Result<Ref, Failure> {
    if let Some(reference) = element.reference {
        return Ok(reference);
    }
    let listing = target.mirror.snapshot(&SnapshotOptions::interactive())?;
    listing
        .elements
        .iter()
        .find(|listed| listed.id == element.id)
        .and_then(|listed| listed.reference)
        .ok_or_else(|| {
            Failure::new(
                code::INVALID_ARGUMENT,
                format!("{described} matches a {} that takes no text", element.role),
            )
        })
}

/// Whether `element`'s whole name or value is `text`.
fn is_exactly(element: &Element, text: &str) -> bool {
    element.name == text || element.value.as_deref() == Some(text)
}

/// The first element of the full listing, on screen and not covered, whose
/// name or value is exactly `text`, and enabled when `enabled` says so.
fn exact_on_screen(
    target: &mut Attached,
    text: &str,
    enabled: bool,
) -> Result<Option<Element>, Failure> {
    let listing = target.mirror.snapshot(&SnapshotOptions::full())?;
    Ok(listing
        .elements
        .into_iter()
        .find(|element| is_exactly(element, text) && (!enabled || element.enabled)))
}

/// Waits until an element whose name or value is exactly `text` meets
/// `condition`, looking again every [`EXACT_SLICE`]; fails at `timeout`
/// with `wait_timeout` and a summary of the screen, as the mirror's waits
/// do, whose refs go to `session` ([`summary`]).
pub(crate) fn wait_exact(
    target: &mut Attached,
    session: &str,
    (text, condition): (&str, Condition),
    timeout: Duration,
) -> Result<WaitOutcome, Failure> {
    let started = Instant::now();
    let deadline = started + timeout;
    loop {
        let found = exact_on_screen(target, text, condition == Condition::Enabled)?;
        let holds = match condition {
            Condition::Disappear | Condition::Detached => found.is_none(),
            Condition::Appear | Condition::Enabled | Condition::Attached => found.is_some(),
        };
        if holds {
            return Ok(WaitOutcome {
                elapsed: started.elapsed(),
                element: found,
            });
        }
        let now = Instant::now();
        if now >= deadline {
            let summary = summary(target, session)?;
            let failure = Failure::new(
                mirror::code::WAIT_TIMEOUT,
                format!(
                    "waited {} ms for exact text {text:?} to {}; the screen now shows {summary}",
                    now.duration_since(started).as_millis(),
                    condition.name()
                ),
            );
            return Err(match condition {
                Condition::Disappear | Condition::Detached => failure,
                _ => suggesting(target, failure, Some(text)),
            });
        }
        target.mirror.run_until((now + EXACT_SLICE).min(deadline))?;
    }
}

/// The first element on screen whose name or value is exactly `text`,
/// waiting up to `timeout`; a timeout becomes `element_not_found` with the
/// screen seen.
fn find_exact(
    target: &mut Attached,
    session: &str,
    text: &str,
    timeout: Duration,
) -> Result<Element, Failure> {
    match wait_exact(target, session, (text, Condition::Appear), timeout) {
        Ok(outcome) => outcome
            .element
            .ok_or_else(|| Failure::internal("a wait for an element returned none")),
        Err(failure) if failure.code == mirror::code::WAIT_TIMEOUT => Err(suggesting(
            target,
            Failure::new(
                ELEMENT_NOT_FOUND,
                failure.message.replacen(
                    &format!("for exact text {text:?} to appear"),
                    &format!("for an element whose name or value is exactly {text:?}"),
                    1,
                ),
            ),
            Some(text),
        )),
        Err(failure) => Err(failure),
    }
}

/// The screen as a timeout shows it: the replica's revision, its windows,
/// the elements with refs and the first lines of the interactive listing,
/// whose refs go to `session`, the listing becoming its last snapshot as a
/// snapshot does, so that a ref the timeout prints is one the session can
/// act on (real-app-fixes, design D4).
fn summary(target: &mut Attached, session: &str) -> Result<SnapshotSummary, Failure> {
    let snapshot: Snapshot = target.mirror.snapshot(&SnapshotOptions::interactive())?;
    let lines: Vec<String> = snapshot.text.lines().map(str::to_owned).collect();
    let age = snapshot
        .windows
        .iter()
        .map(|window| window.source.age)
        .min()
        .unwrap_or_default();
    let summary = SnapshotSummary {
        revision: snapshot.revision,
        age,
        windows: snapshot.windows.len(),
        elements: snapshot.refs().len(),
        omitted: lines.len().saturating_sub(SUMMARY_LINES),
        lines: lines.into_iter().take(SUMMARY_LINES).collect(),
        verdict: snapshot.verdict.clone(),
    };
    super::view::remember(target, session, snapshot);
    Ok(summary)
}

/// The element `aim` names if it is on screen now, not covered and not
/// scrolled away, without waiting.
pub(crate) fn on_screen(
    target: &mut Attached,
    session: &str,
    aim: &Aim,
) -> Result<Option<Element>, Failure> {
    let selector = match aim {
        Aim::Ref(reference) => {
            check_seen(target, session, *reference)?;
            Selector::reference(*reference)
        }
        Aim::Select(selector) => selector.clone(),
        Aim::Exact(text) => return exact_on_screen(target, text, false),
    };
    match target
        .mirror
        .wait(&selector, Condition::Appear, Duration::ZERO)
    {
        Ok(outcome) => Ok(outcome.element),
        Err(MirrorError::WaitTimeout { .. }) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_that_nearly_contains_the_query_is_alike_but_less_than_the_whole() {
        assert!(similarity("Sign in", "Sign in to continue") >= SUGGEST_FROM);
        assert!(similarity("Sign in", "Sign in to continue") < similarity("Sign in", "Sign in"));
        assert!(similarity("Singn in", "Sign in to continue") >= SUGGEST_FROM);
        assert!(similarity("Checkout", "Order history and settings") < SUGGEST_FROM);
        assert_eq!(nearest_part("abc", "xxabcxx"), 0);
    }

    #[test]
    fn text_double_equals_is_an_exact_text_selector() {
        assert_eq!(
            Aim::parse("text==Row 1").unwrap(),
            Aim::Exact("Row 1".into())
        );
        assert_eq!(
            Aim::parse(" text==Sign in ").unwrap(),
            Aim::Exact("Sign in".into())
        );
        assert_eq!(
            Aim::parse("text==a=b").unwrap(),
            Aim::Exact("a=b".into()),
            "only the first == separates"
        );
        assert_eq!(
            Aim::parse("text=Row 1").unwrap(),
            Aim::Select(Selector::text("Row 1"))
        );
    }

    #[test]
    fn a_text_pattern_selects_by_regular_expression() {
        let Aim::Select(selector) = Aim::parse("text~=Wi-Fi|Control Center").unwrap() else {
            panic!("not a selector");
        };
        assert_eq!(
            selector.pattern,
            Some(Pattern::new("Wi-Fi|Control Center").unwrap())
        );
        assert_eq!(selector.text, None);
        let Aim::Select(narrowed) = Aim::parse("role=button text~=^Al+ow$").unwrap() else {
            panic!("not a selector");
        };
        assert_eq!(narrowed.role, Some(Role::Button));
        assert!(Aim::parse("nth=2 text~=a|b").is_ok());
        for empty in ["text~=", "role=button text~="] {
            assert_eq!(
                Aim::parse(empty).unwrap_err().code,
                code::INVALID_ARGUMENT,
                "{empty}"
            );
        }
    }

    #[test]
    fn a_role_can_be_narrowed_by_contained_or_exact_text() {
        assert_eq!(
            Aim::parse("role=textbox text=Email").unwrap(),
            Aim::Select(Selector::text("Email").with_role(Role::Textbox))
        );
        assert_eq!(
            Aim::parse("role=button text==Allow").unwrap(),
            Aim::Select(Selector {
                role: Some(Role::Button),
                text: Some("Allow".into()),
                exact: true,
                ..Selector::default()
            })
        );
        assert!(Aim::parse("role=button text=").is_err());
        assert!(Aim::parse("role=button unknown=Allow").is_err());
    }

    #[test]
    fn arguments_are_refs_identifiers_texts_or_roles() {
        for text in ["@e3", "ref=e3", "e3", " @e3 "] {
            assert_eq!(Aim::parse(text).unwrap(), Aim::Ref(Ref(3)), "{text}");
        }
        assert_eq!(
            Aim::parse("#login-submit").unwrap(),
            Aim::Select(Selector::identifier("login-submit"))
        );
        assert_eq!(
            Aim::parse("id=x").unwrap(),
            Aim::Select(Selector::identifier("x"))
        );
        assert_eq!(
            Aim::parse("text=Sign in").unwrap(),
            Aim::Select(Selector::text("Sign in"))
        );
        assert_eq!(
            Aim::parse("Sign in").unwrap(),
            Aim::Select(Selector::text("Sign in"))
        );
        assert_eq!(
            Aim::parse("role=switch").unwrap(),
            Aim::Select(Selector {
                role: Some(Role::Switch),
                ..Selector::default()
            })
        );
        for bad in [
            "@x1",
            "ref=",
            "#",
            "role=nothing",
            "  ",
            "text==",
            "text~=(",
            "role=button text~=[",
        ] {
            assert_eq!(
                Aim::parse(bad).unwrap_err().code,
                code::INVALID_ARGUMENT,
                "{bad}"
            );
        }
    }

    fn el(id: u64, identifier: Option<&str>, name: &str, bounds: [f64; 4]) -> Element {
        Element {
            id: mirror::ElementId(id),
            reference: None,
            role: Role::Textbox,
            name: name.to_owned(),
            identifier: identifier.map(str::to_owned),
            value: None,
            bounds: mirror::Rect::new(bounds[0], bounds[1], bounds[2], bounds[3]),
            enabled: true,
            focused: false,
            selected: false,
            checked: None,
            visible: None,
            actionable: true,
            window: 0,
            depth: 0,
            class: String::new(),
        }
    }

    fn weighs(expected: &Element, now: &Element, diagonal: f64, score: f64, threshold: f64) {
        let weighed = weigh(expected, now, diagonal);
        assert!(
            (weighed.score - score).abs() < 1e-9 && weighed.threshold == threshold,
            "{weighed:?}, wanted {score} against {threshold}"
        );
    }

    #[test]
    fn the_weighted_score_adds_identifier_text_overlap_and_the_tap_point() {
        let at = el(1, Some("a"), "Name", [0.0, 0.0, 100.0, 50.0]);
        weighs(&at, &at, 1000.0, 1.5, 0.55);
        // Only the identifier matches, moved to the far side of the screen.
        let far = el(2, Some("a"), "Other", [0.0, 800.0, 100.0, 850.0]);
        weighs(&at, &far, 1000.0, 0.5, 0.75);
        // Only the text matches and the element moved a little: the tap
        // point (the new centre) lies outside the old bounds.
        let near = el(3, None, "Name", [0.0, 60.0, 100.0, 110.0]);
        weighs(&at, &near, 3000.0, 0.4, 0.55);
        // Half overlapping boxes score their intersection over union; two
        // empty names and two missing identifiers match nothing.
        let nameless = el(4, None, "", [0.0, 0.0, 100.0, 50.0]);
        let half = el(5, None, "", [0.0, 25.0, 100.0, 75.0]);
        weighs(&nameless, &half, 1000.0, 0.1, 0.55);
    }

    #[test]
    fn a_move_of_150_pixels_in_a_3000_pixel_diagonal_is_still_near() {
        let at = el(1, None, "x", [0.0, 0.0, 10.0, 10.0]);
        let near = el(2, None, "y", [0.0, 150.0, 10.0, 160.0]);
        let away = el(3, None, "y", [0.0, 151.0, 10.0, 161.0]);
        assert_eq!(weigh(&at, &near, 3000.0).threshold, 0.55);
        assert_eq!(weigh(&at, &away, 3000.0).threshold, 0.75);
        // The distance counts against the screen's diagonal.
        assert_eq!(weigh(&at, &away, 6000.0).threshold, 0.55);
    }

    #[test]
    fn similarity_is_one_minus_the_edit_distance_over_the_longer_text() {
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("", "abc"), 3);
        assert_eq!(levenshtein("same", "same"), 0);
        assert!((similarity("Usrname", "username") - 0.875).abs() < 1e-9);
        assert_eq!(similarity("", ""), 0.0);
        assert!(similarity("qqqqqqqq", "Username") < SUGGEST_FROM);
    }

    #[test]
    fn a_candidate_is_set_apart_by_the_part_of_its_name_the_others_lack() {
        let names = [
            "SET, Rose Allure, 4.3, ADD TO CART",
            "SET, Orange Sunrise, 4.3, ADD TO CART",
            "Plain",
            "SET, Rose Allure, 4.3, ADD TO CART",
        ];
        assert_eq!(
            super::apart(&names),
            [
                None,
                Some("text=Orange Sunrise".to_owned()),
                Some("text==Plain".to_owned()),
                None,
            ],
            "twins have nothing between them, a whole name is said whole"
        );
    }
}
