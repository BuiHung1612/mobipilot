//! Outcome of one CLI or MCP step, separate from the command's result data.
//! An accepted input does not prove an expected UI condition held.

use serde::{Deserialize, Serialize};

use serde_json::Value;
/// Borrowed fields used to classify evidence without copying a UI listing.
pub trait ReplyView {
    fn ok(&self) -> bool;
    fn body(&self) -> &Value;
    fn error_code(&self) -> Option<&str>;
}

/// Whether the action's input was sent to its target.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dispatch {
    Accepted,
    Rejected,
    Unknown,
    NotDispatched,
}

/// Whether the requested postcondition was confirmed. Fallible checks
/// without a usable result are unverified, not confirmed or unmet.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verification {
    Confirmed,
    Unmet,
    Unverified,
    NotRequested,
}

/// Whether the caller received a listing or delta to inspect.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Observation {
    Available,
    Unavailable,
    NotRequested,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub dispatch: Dispatch,
    pub verification: Verification,
    pub observation: Observation,
}

impl Receipt {
    pub const NOT_DISPATCHED: Self = Self {
        dispatch: Dispatch::NotDispatched,
        verification: Verification::NotRequested,
        observation: Observation::NotRequested,
    };

    /// Keep unrelated administrative reply envelopes unchanged.
    pub fn applies_to(action: &str) -> bool {
        Self::is_input(action)
            || matches!(
                action,
                "wait" | "snapshot" | "snapshot_since" | "diff_snapshot" | "clipboard" | "location"
            )
    }

    fn is_input(action: &str) -> bool {
        matches!(
            action,
            "click"
                | "fill"
                | "type"
                | "press"
                | "swipe"
                | "scroll"
                | "link"
                | "open"
                | "keyboard_hide"
                | "keyboard_show"
        )
    }

    /// Classifies only evidence the daemon actually supplied. An old daemon
    /// or a lost reply without an input status is not proof nothing ran.
    pub fn from_reply(action: &str, reply: &impl ReplyView) -> Self {
        let code = reply.error_code();
        let dispatch = if !Self::is_input(action) {
            Dispatch::NotDispatched
        } else {
            match reply.body()["dispatched"].as_str() {
                Some("yes") => Dispatch::Accepted,
                Some("no") if code == Some("input_rejected") => Dispatch::Rejected,
                Some("no") => Dispatch::NotDispatched,
                Some("unknown") => Dispatch::Unknown,
                _ if reply.body()["delivery"] == "accepted"
                    || (action == "link"
                        && matches!(code, Some("link_unconfirmed" | "unexpected_change"))) =>
                {
                    Dispatch::Accepted
                }
                _ if reply.body()["accepted"] == false => Dispatch::Rejected,
                _ if reply.body()["accepted"] == true => Dispatch::Accepted,
                _ if reply.ok() => acknowledged(action, reply),
                _ => Dispatch::Unknown,
            }
        };
        let verification = match action {
            "fill" | "type" if code == Some("text_mismatch") => Verification::Unmet,
            "fill" | "type"
                if reply.ok()
                    && (reply.body()["verified"] == true
                        || matches!(
                            reply.body()["verified"].as_str(),
                            Some("text" | "length")
                        )) =>
            {
                Verification::Confirmed
            }
            "fill" | "type" => Verification::Unverified,
            "click" if code == Some("expectation_failed") && dispatch == Dispatch::Accepted => {
                // This is the daemon's transient expectation, not a follow-up
                // wait interrupted en route to a final client reply.
                Verification::Unmet
            }
            "click"
                if reply.ok()
                    && (reply.body()["transientVerified"] == true
                        || reply.body()["responseMs"].is_number()) =>
            {
                Verification::Confirmed
            }
            "press" | "keyboard_hide" if code == Some("keyboard_still_visible") => {
                Verification::Unmet
            }
            "press" | "keyboard_hide"
                if reply.ok() && reply.body()["pressed"] == "HideKeyboard" =>
            {
                Verification::Confirmed
            }
            "link"
                if code == Some("unexpected_change")
                    || matches!(
                        reply.body()["observation"].as_str(),
                        Some("target_not_observed" | "wrong_foreground")
                    ) =>
            {
                Verification::Unmet
            }
            // Link settlement or auto-confirming a system dialog isn't proof
            // of the URL's destination. Callers know whether they asked for a marker.
            "link" => Verification::Unverified,
            "open" if code == Some("not_in_front") => Verification::Unmet,
            "keyboard_show" if reply.ok() && reply.body()["value"] == "visible" => {
                Verification::Confirmed
            }
            "keyboard_show" => Verification::Unverified,
            "wait" if reply.body()["waited"] != "time" => Self::wait_result(Some(reply)),
            _ => Verification::NotRequested,
        };
        let observation = if Self::has_snapshot(reply) {
            Observation::Available
        } else if matches!(
            action,
            "link" | "snapshot" | "snapshot_since" | "diff_snapshot"
        ) {
            Observation::Unavailable
        } else {
            Observation::NotRequested
        };
        Self {
            dispatch,
            verification,
            observation,
        }
    }

    /// Multiple requested checks must all hold. A disproved one outweighs
    /// an inconclusive one; a missing check never counts as confirmed.
    pub fn add_verification(&mut self, other: Verification) {
        self.verification = match (self.verification, other) {
            (Verification::Unmet, _) | (_, Verification::Unmet) => Verification::Unmet,
            (Verification::Unverified, _) | (_, Verification::Unverified) => {
                Verification::Unverified
            }
            (Verification::Confirmed, _) | (_, Verification::Confirmed) => Verification::Confirmed,
            _ => Verification::NotRequested,
        };
    }

    /// Only a real wait timeout disproves the predicate. Transport or tree
    /// errors prove that verification was not possible.
    pub fn wait_result(reply: Option<&impl ReplyView>) -> Verification {
        match reply {
            Some(wait) if wait.ok() && wait.body()["settled"] != false => Verification::Confirmed,
            Some(wait)
                if wait.ok()
                    || matches!(wait.error_code(), Some("wait_timeout" | "settle_timeout")) =>
            {
                Verification::Unmet
            }
            _ => Verification::Unverified,
        }
    }

    /// A usable snapshot is a listing string or the structured delta.
    pub fn has_snapshot(reply: &impl ReplyView) -> bool {
        let has_listing = |list: &serde_json::Value| {
            list.is_string()
                || (list["revision"].is_u64()
                    && matches!(list["kind"].as_str(), Some("full" | "unchanged" | "delta")))
        };
        has_listing(&reply.body()["snapshot"]) || has_listing(&reply.body()["after"]["snapshot"])
    }
}

// These typed success fields are returned only after the corresponding
// driver or OS accepted the input. A completed call alone is not proof.
fn acknowledged(action: &str, reply: &impl ReplyView) -> Dispatch {
    let data = reply.body();
    match action {
        "press" | "keyboard_hide"
            if data["pressed"] == "HideKeyboard" && data["code"].is_null() =>
        {
            return Dispatch::NotDispatched;
        }
        "scroll" if data["strokes"].as_u64() == Some(0) => return Dispatch::NotDispatched,
        _ => {}
    }
    let accepted = match action {
        "fill" => data["filled"].is_string(),
        "type" => data["typed"].is_string(),
        "press" | "keyboard_hide" => data["pressed"].is_string() && data["code"].is_number(),
        "swipe" => data["swiped"].is_string() || data["swiped"] == true,
        "scroll" => data["strokes"].as_u64().is_some_and(|count| count > 0),
        // The daemon invokes open_url before reporting linked, including
        // no-op links. This attests delivery, not a change of destination.
        "link" => data["linked"].is_string(),
        // An open reply can describe an app that was already running.
        // It does not give a separate delivery receipt.
        _ => false,
    };
    if accepted {
        Dispatch::Accepted
    } else {
        Dispatch::Unknown
    }
}
