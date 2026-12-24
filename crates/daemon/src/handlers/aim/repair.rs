//! Failure-only advice for unresolved mutation selectors. Advice is never a
//! resolution and cannot reach an input path.
use mirror::backend::Owner;
use mirror::{Element, Ref, Role, Selector, Snapshot, SnapshotOptions, WindowSummary};
use protocol::snapshot::WindowType;
use serde_json::{Value, json};

use crate::wire::Failure;
use crate::worker::Attached;

use super::levenshtein;

const MAX_LABEL: usize = 80;
const MAX_CHOICES: usize = 3;

#[derive(Clone, Copy)]
pub(super) enum Purpose {
    Tap,
    Text,
}

pub(super) enum Requested<'a> {
    Selector(&'a Selector),
    Stale(Ref),
}

// Require the same ordinary, frontmost app window in both observations.
fn application(snapshot: &Snapshot) -> Option<&WindowSummary> {
    if snapshot.foreground != Owner::Target
        || snapshot.verdict.degraded
        || snapshot.windows.iter().any(|window| window.modal)
    {
        return None;
    }
    snapshot
        .windows
        .iter()
        .find(|window| window.kind == WindowType::APPLICATION && window.owner == Owner::Target)
        .filter(|window| window.package.as_deref().is_some_and(|id| !id.is_empty()))
}

fn same_window(a: &WindowSummary, b: &WindowSummary) -> bool {
    a.id == b.id && a.package == b.package && a.title == b.title
}

fn plain(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text.chars().take(MAX_LABEL + 1).count() <= MAX_LABEL
        && !text.chars().any(char::is_control)
}

// No substring scoring, OCR, field value, or changed digits.
fn near(wanted: &str, observed: &str) -> bool {
    if !plain(wanted)
        || !plain(observed)
        || !wanted
            .chars()
            .filter(|ch| ch.is_numeric())
            .eq(observed.chars().filter(|ch| ch.is_numeric()))
    {
        return false;
    }
    let a: Vec<_> = wanted.to_lowercase().chars().collect();
    let b: Vec<_> = observed.to_lowercase().chars().collect();
    let short = a.len().min(b.len());
    if short < 5 {
        return false;
    }
    let swapped = if a.len() == b.len() {
        let changed: Vec<_> = (0..a.len()).filter(|&i| a[i] != b[i]).take(3).collect();
        matches!(changed.as_slice(), [i, j] if *j == *i + 1 && a[*i] == b[*j] && a[*j] == b[*i])
    } else {
        false
    };
    swapped || {
        let a: String = a.into_iter().collect();
        let b: String = b.into_iter().collect();
        levenshtein(&a, &b) <= if short >= 10 { 2 } else { 1 }
    }
}

fn close_to(old: &Element, now: &Element, window: &WindowSummary) -> bool {
    let a = old.bounds.center();
    let b = now.bounds.center();
    old.role == now.role
        && old.depth == now.depth
        && (a.x - b.x).hypot(a.y - b.y)
            <= 0.12 * window.bounds.width().hypot(window.bounds.height())
}

// Both selector forms are exact. In text selectors a field value counts
// only as a competing match, never as evidence or output.
fn exact_selector(candidate: &Element, listing: &Snapshot) -> Option<String> {
    if let Some(id) = candidate.identifier.as_deref().filter(|id| plain(id))
        && listing
            .elements
            .iter()
            .filter(|e| e.identifier.as_deref() == Some(id))
            .count()
            == 1
    {
        return Some(format!("#{id}"));
    }
    if plain(&candidate.name)
        && listing
            .elements
            .iter()
            .filter(|e| {
                e.role == candidate.role
                    && (e.name == candidate.name || e.value.as_deref() == Some(&candidate.name))
            })
            .count()
            == 1
    {
        return Some(format!("role={} text=={}", candidate.role, candidate.name));
    }
    None
}

fn eligible(candidate: &Element, purpose: Purpose) -> bool {
    candidate.actionable
        && candidate.enabled
        && candidate.reference.is_some()
        && match purpose {
            Purpose::Tap => candidate.role.is_interactive() || candidate.role.is_content(),
            Purpose::Text => matches!(candidate.role, Role::Textbox | Role::Searchbox),
        }
}

pub(super) struct Advice {
    origin: String,
    window: u32,
    revision: u64,
    choices: Vec<Value>,
    ambiguous: bool,
}

// Computing advice neither registers a ref for the session nor sends input.
pub(super) fn observe(
    target: &mut Attached,
    session: &str,
    requested: Requested<'_>,
    purpose: Purpose,
) -> Option<Advice> {
    if target.mirror.front_modal().is_some() || target.mirror.system_dialog().is_some() {
        return None;
    }
    let listing = target.mirror.snapshot(&SnapshotOptions::full()).ok()?;
    let window = application(&listing)?;
    let before = target.session(session).last.as_ref()?;
    let old_window = application(before)?;
    if !same_window(old_window, window) {
        return None;
    }
    let old = match requested {
        Requested::Stale(reference) => Some(
            before
                .by_ref(reference)
                .filter(|element| element.window == old_window.id)?
                .clone(),
        ),
        Requested::Selector(selector) => {
            if selector.ordinal.is_some()
                || selector.pattern.is_some()
                || selector.reference.is_some()
            {
                return None;
            }
            None
        }
    };
    let mut choices = Vec::new();
    let mut candidate_count = 0;
    for e in &listing.elements {
        if e.window != window.id || !eligible(e, purpose) {
            continue;
        }
        let evidence = if let Some(old) = &old {
            if !close_to(old, e, window)
                || matches!((&old.identifier, &e.identifier), (Some(a), Some(b)) if a != b)
            {
                continue;
            }
            if old.identifier.is_some() && old.identifier == e.identifier {
                "same_identifier"
            } else if near(&old.name, &e.name) {
                "near_name"
            } else {
                continue;
            }
        } else if let Requested::Selector(selector) = &requested {
            if selector.role.is_some_and(|role| role != e.role) {
                continue;
            }
            if let Some(id) = &selector.identifier {
                if !e
                    .identifier
                    .as_deref()
                    .is_some_and(|observed| near(id, observed))
                {
                    continue;
                }
                "near_identifier"
            } else if selector
                .text
                .as_deref()
                .is_some_and(|text| near(text, &e.name))
            {
                "near_name"
            } else {
                continue;
            }
        } else {
            continue;
        };

        // A close but unsafe rival must not turn another control into the
        // only recommendation.
        candidate_count += 1;
        if choices.len() >= MAX_CHOICES || !super::in_view(target, e) {
            continue;
        }
        let Some(hit) = target.mirror.hit(e.bounds.center()) else {
            continue;
        };
        if hit.id != e.id && (hit.actionable || !target.mirror.holds(e.id, hit.id)) {
            continue;
        }
        let pick = exact_selector(e, &listing);
        let name = plain(&e.name).then_some(e.name.as_str());
        if pick.is_some() || name.is_some() {
            choices.push(json!({
                "selector": pick,
                "role": e.role.as_str(),
                "name": name,
                "evidence": evidence,
            }));
        }
    }
    if choices.is_empty()
        || (candidate_count == 1 && choices[0]["selector"].is_null())
        || (candidate_count > 1 && choices.len() < 2)
    {
        return None;
    }
    Some(Advice {
        origin: window.package.clone()?,
        window: window.id,
        revision: listing.revision,
        choices,
        ambiguous: candidate_count > 1,
    })
}

impl Advice {
    pub(super) fn add(self, mut failure: Failure) -> Failure {
        let kind = if self.ambiguous {
            "ambiguous"
        } else {
            "candidate"
        };
        let note = if self.ambiguous {
            let choices: Vec<_> = self
                .choices
                .iter()
                .filter_map(|choice| {
                    choice["selector"]
                        .as_str()
                        .or_else(|| choice["name"].as_str())
                })
                .collect();
            format!(
                "several visible controls are close ({})",
                choices.join(" | ")
            )
        } else {
            format!(
                "one visible repair candidate is {:?}",
                self.choices[0]["selector"].as_str().unwrap_or_default()
            )
        };
        failure.message.push_str(&format!(
            "; no input sent: {note}; inspect a fresh snapshot before retrying"
        ));
        let mut data = failure.data.take().unwrap_or_else(|| json!({}));
        data["selectorRepair"] = json!({
            "kind": kind,
            "origin": self.origin,
            "window": self.window,
            "revision": self.revision,
            "choices": self.choices,
        });
        failure.data = Some(data);
        failure
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_names_are_tiny_typos_not_different_products_or_substrings() {
        assert!(near("Chekcout", "Checkout"));
        assert!(near("enter usrname", "enter username"));
        assert!(!near("Row 22", "Row 23"));
        assert!(!near("Pay $10", "Pay $100"));
        assert!(!near("Checkout", "Checkout with gift card"));
        assert!(!near("Open", "Done"));
    }
}
