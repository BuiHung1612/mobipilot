//! Actions: taps, text, keys and gestures, injected through the mirror so
//! it knows to re-read windows that send no change events.

use std::time::{Duration, Instant};

use mirror::backend::Release;
use mirror::{
    Action, Condition, DEFAULT_QUIET_WINDOW, DEFAULT_SETTLE_MAX, Element, ElementId, MirrorError,
    Point, Rect, Ref, Role, Selector, SettleOptions, SnapshotOptions, Target, Timestamps,
    Visibility,
};
use protocol::message::TextMethod;
use serde_json::{Map, Value, json};

use super::aim::{self, Aim, Resolved, TextTarget};
use super::view::element_json;
use super::{Call, millis, timeout};
use crate::driver::{Platform, TargetClass};
use crate::keys;
use crate::wire::code::{
    self, COVERED_BY_KEYBOARD, INPUT_REJECTED, STROKE_TOO_SHORT, TARGET_STILL_MOVING, TEXT_MISMATCH,
};
use crate::wire::{Failure, Success, arg, needed};
use crate::worker::{Attached, Outcome};

/// How long a swipe takes when the command names no duration, and each of
/// a scroll's strokes.
const SWIPE_DURATION: Duration = Duration::from_millis(::wire::SWIPE_MS);

/// The least of the scrolled area a scroll strokes through with the keyboard
/// up, along the scroll's axis, in points (design D41): less, and what the
/// keyboard and a header pinned over the list leave holds no stroke that
/// moves the list's content, and the scroll asks to close the keyboard.
const STROKE_ROOM: f64 = 120.0;

/// The longest stroke of a scroll, as a share of the scrolled area.
const MAX_STROKE: f64 = 0.8;

/// The most strokes a scroll takes.
const MAX_STROKES: u32 = 20;

/// What a scroll leaves out rather than make a stroke of it, in points.
const SUB_POINT: f64 = 0.5;

/// The longest stroke `platform` still takes for a tap, in points; a
/// scroll's strokes must be longer. Android's is its touch slop,
/// `config_viewConfigurationTouchSlop`, which the API 36 emulator's
/// framework declares as 8 dp (the mirror's points on Android); on the
/// Compose fixture's list, strokes of up to 8 points opened the row they
/// started on and 9 points scrolled. UIKit's scroll views start to pan
/// only past 10 points: on the Simulator, strokes of up to 10 points opened
/// the Expo fixture's row and 11 points scrolled.
fn tap_slop(platform: Platform) -> f64 {
    match platform {
        Platform::Android => 8.0,
        Platform::Ios => 10.0,
    }
}

/// How `platform` is named in messages.
fn platform_name(platform: Platform) -> &'static str {
    match platform {
        Platform::Android => "Android",
        Platform::Ios => "iOS",
    }
}

/// Points as messages give them: to a tenth.
fn points(value: f64) -> String {
    format!("{}", (value * 10.0).round() / 10.0)
}

/// How a scroll of `amount` points goes when a stroke may be `longest`
/// points at most: as few strokes as fit, all of one length, so no short
/// last stroke is left over, and at most [`MAX_STROKES`] of them. A
/// remainder of [`SUB_POINT`] or less is left out.
fn split(amount: f64, longest: f64) -> (u32, f64) {
    let count = ((amount - SUB_POINT) / longest)
        .ceil()
        .clamp(1.0, f64::from(MAX_STROKES));
    // At most MAX_STROKES, so the cast keeps the value.
    let strokes = count as u32;
    (strokes, (amount / count).min(longest))
}

/// Refuses strokes of `step` points that `platform` takes for taps; the
/// scroll asked for `amount` points in strokes of at most `longest`.
fn check_stroke(platform: Platform, step: f64, amount: f64, longest: f64) -> Result<(), Failure> {
    let slop = tap_slop(platform);
    if step > slop {
        return Ok(());
    }
    let name = platform_name(platform);
    let message = if longest <= slop || amount > slop {
        format!(
            "the scrolled area takes strokes of {} points at most (80% of its extent), no longer than the {} points {name} takes for a tap, so they would tap what lies under them; scroll the screen or a larger element",
            points(longest),
            points(slop),
        )
    } else {
        format!(
            "a scroll stroke of {} points is no longer than the {} points {name} takes for a tap, so it would tap what lies under it; scroll more than {} points",
            points(step),
            points(slop),
            points(slop),
        )
    };
    Err(Failure::new(STROKE_TOO_SHORT, message).with_data(json!({"stroke": step, "tapSlop": slop})))
}

mod click;
mod gesture;
#[cfg(test)]
mod tests;
mod text;
mod watch;

pub(super) use self::click::click;
use self::gesture::*;
pub(super) use self::gesture::{press, scroll, swipe};
use self::text::keyboard_hidden_after_key;
#[cfg(test)]
use self::text::*;
pub(super) use self::text::{fill, keyboard_up, type_text};
pub(super) use self::watch::within_reach;
use self::watch::*;
