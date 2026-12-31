use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use mirror::backend::{BackendError, Input, InputAck, InputSink};

use super::*;
use crate::driver::{
    AppControl, AttachOptions, Driver, DriverError, Launch, Launched, Screen, Size,
};
use crate::fake::{FakeDriver, Slide, Typing};
use crate::wire::Request;

/// The fake fixture app.
const FIXTURE: &str = "dev.mobipilot.fixture.expo";

/// A fake target of `platform` whose fields take text as `typing` says
/// and show each change `latency` after its cause, with the fixture app
/// open on its Login tab.
fn login_on(platform: &str, typing: Typing, latency: Duration) -> Attached {
    let driver = FakeDriver::parse(platform)
        .unwrap()
        .with_typing(typing)
        .with_latency(latency);
    let info = driver.discover().unwrap().remove(0);
    let attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
    let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
    let open = json!({"action": "open", "app": FIXTURE}).to_string();
    super::super::run_on(&mut target, "default", &request(&open)).unwrap();
    target
}

/// A fake Simulator whose fields take text as `typing` says, with the
/// fixture app open on its Login tab.
fn login(typing: Typing) -> Attached {
    login_on("ios", typing, Duration::ZERO)
}

/// `fill` of `text` into the field `field` names.
fn fill_in(target: &mut Attached, field: &str, text: &str) -> Outcome {
    let fill = json!({"action": "fill", "target": field, "text": text}).to_string();
    super::super::run_on(target, "default", &request(&fill))
}

/// What the field `field` names holds, as `get value` reads it.
fn held(target: &mut Attached, field: &str) -> Value {
    let get = json!({"action": "get", "what": "value", "target": field}).to_string();
    super::super::run_on(target, "default", &request(&get))
        .unwrap()
        .data["value"]
        .clone()
}

/// Task 10.23: on Bluesky's search field a fill of "nobel", typed as
/// keys 15 ms apart, left "noelb" and replied success. A field that
/// takes keys out of order gets the text pasted once the read-back
/// finds its keys out of order, and the reply says so.
#[test]
fn a_fill_whose_keys_a_field_takes_out_of_order_pastes_the_text() {
    let mut target = login(Typing::Reorder);
    let reply = fill_in(&mut target, "#login-username", "nobel");
    let holds = held(&mut target, "#login-username");
    assert_eq!(
        holds, "nobel",
        "fill replied {reply:?} while the field holds {holds}"
    );
    let success = reply.unwrap();
    assert_eq!(success.data["method"], "direct", "{}", success.data);
    assert_eq!(success.data["retried"], true, "{}", success.data);
    assert_eq!(success.data["verified"], "text", "{}", success.data);
    assert_eq!(success.data["text"], "nobel", "{}", success.data);
    let warning = success.warning.unwrap_or_default();
    assert!(
        warning.contains("\"noelb\"") && warning.contains("pasted"),
        "the warning names what the keys left and the paste: {warning}"
    );
}

/// A long fill into a field that loses a key of every batch types in chunks,
/// reads each back and repeats only what is missing: the text lands as typed
/// keys, not pasted, as a title of 31 characters did not on a React Native
/// sheet. A fake field proves the logic, not an app's behavior.
#[test]
fn a_long_fill_into_a_field_that_loses_keys_types_in_verified_chunks_not_a_paste() {
    let mut target = login(Typing::Lossy);
    let text = "QA support error handling check";
    let success = fill_in(&mut target, "#login-username", text).unwrap();
    assert_eq!(held(&mut target, "#login-username"), text);
    assert_eq!(success.data["method"], "keys", "{}", success.data);
    assert_eq!(success.data["retried"], false, "{}", success.data);
    assert_eq!(success.data["verified"], "text", "{}", success.data);
}

/// Physical-ios, task 5.3: on a physical iPhone the text entered again
/// in one piece is the field's value set through the runner, not a
/// paste, and fill's warning says so.
#[test]
fn a_fill_on_an_iphone_says_it_set_the_text_rather_than_pasted_it() {
    let mut target = login_on("ios-device", Typing::Reorder, Duration::ZERO);
    let reply = fill_in(&mut target, "#login-username", "nobel");
    let success = reply.unwrap();
    assert_eq!(success.data["method"], "direct", "{}", success.data);
    assert_eq!(success.data["retried"], true, "{}", success.data);
    let warning = success.warning.unwrap_or_default();
    assert!(
        warning.contains("set it through the runner") && !warning.contains("paste"),
        "{warning}"
    );
}

/// Task 10.23: a field that keeps other text than the fill's, however
/// the text reaches it, fails the fill with `text_mismatch`, whose
/// message names what the field holds.
#[test]
fn a_fill_that_a_field_cuts_short_fails_naming_what_the_field_holds() {
    let mut target = login(Typing::Max(4));
    let reply = fill_in(&mut target, "#login-username", "nobel");
    let holds = held(&mut target, "#login-username");
    let failure = reply.expect_err(&format!("the field holds {holds}"));
    assert_eq!(failure.code, TEXT_MISMATCH, "{}", failure.message);
    assert!(
        failure.message.contains("\"nobe\""),
        "the message names what the field holds: {}",
        failure.message
    );
    let data = failure.data.unwrap_or_default();
    assert_eq!(data["value"], "nobe", "{data}");
    assert_eq!(data["masked"], false, "{data}");
}

/// Task 10.23: a secure field shows a mask character for each of its
/// own, so the read-back compares their number.
#[test]
fn a_secure_field_is_read_back_by_the_number_of_its_characters() {
    let mut target = login(Typing::Keys);
    let success = fill_in(&mut target, "#login-password", "hunter2").unwrap();
    assert_eq!(success.data["method"], "keys", "{}", success.data);
    assert_eq!(success.data["verified"], "length", "{}", success.data);
    assert_eq!(success.data["retried"], false, "{}", success.data);
    assert_eq!(held(&mut target, "#login-password"), "•••••••");
}

/// Task 10.23: a fill replies once the field shows the text, which can
/// come late, as a paste showed up to 462 ms after Command-V on the
/// Simulator.
#[test]
fn a_fill_replies_once_the_field_shows_its_text() {
    let latency = Duration::from_millis(300);
    let mut target = login_on("ios", Typing::Whole, latency);
    let success = fill_in(&mut target, "#login-username", "agent").unwrap();
    assert_eq!(held(&mut target, "#login-username"), "agent");
    assert_eq!(success.data["verified"], "text", "{}", success.data);
    assert!(
        success.data["readBackMs"]
            .as_f64()
            .is_some_and(|ms| ms >= 250.0),
        "{}",
        success.data
    );
}

/// Task 10.29: on the iOS 26.5 Simulator a paste showed 43 to 86 ms
/// after Command-V, never in the read the mirror made at once after it,
/// and the fill took it 252 to 315 ms after the paste, at the next read
/// of the field's window, 200 ms after that read. The mirror reads the
/// field's window again as the frame that shows the text arrives, so
/// the fill takes text that shows 60 ms after the entry within one read
/// of it.
#[test]
fn a_fill_takes_text_that_shows_after_the_first_read_as_its_frame_arrives() {
    let latency = Duration::from_millis(60);
    let driver = FakeDriver::parse("ios")
        .unwrap()
        .with_typing(Typing::Whole)
        .with_latency(latency);
    let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
    let success = fill_in(&mut target, "#login-username", "agent").unwrap();
    let data = &success.data;
    assert_eq!(data["method"], "direct", "{data}");
    assert_eq!(data["verified"], "text", "{data}");
    assert!(
        data["readBackMs"].as_f64().is_some_and(|ms| ms < 120.0),
        "{data}"
    );
    // Fake latency starts at dispatch; readBackMs starts after its acknowledgement.
    assert!(text_times(&sent).last().unwrap().elapsed() >= latency);
    assert_eq!(held(&mut target, "#login-username"), "agent");
}

/// The login form's fields, the text `fill` enters into each and how
/// the field shows it.
const LOGIN_FIELDS: [(&str, &str, &str); 2] = [
    ("#login-username", "agent", "text"),
    ("#login-password", "hunter2", "length"),
];

/// Task 10.30: text that goes in in one piece, set directly on Android
/// or pasted on a Simulator, gives an app that sets its field's value
/// again no keys to interleave with, so the read-back takes the first
/// read that shows it. The fake's fields show a change at once, so that
/// read comes within 100 ms, half the hold after keys.
#[test]
fn a_fill_whose_text_went_in_in_one_piece_takes_the_first_read_that_shows_it() {
    for platform in ["android", "ios"] {
        let mut target = login_on(platform, Typing::Whole, Duration::ZERO);
        for (field, text, shown) in LOGIN_FIELDS {
            let success = fill_in(&mut target, field, text).unwrap();
            let data = &success.data;
            assert_eq!(data["method"], "direct", "{platform} {field}: {data}");
            assert_eq!(data["verified"], shown, "{platform} {field}: {data}");
            assert_eq!(data["retried"], false, "{platform} {field}: {data}");
            assert_eq!(data["text"], text, "{platform} {field}: {data}");
            assert!(
                data["readBackMs"].as_f64().is_some_and(|ms| ms < 100.0),
                "{platform} {field}: {data}"
            );
        }
    }
}

/// Task 10.30: keys can interleave with an app that sets its field's
/// value again after the edit, as Bluesky's controlled search field did
/// (task 10.23), so a fill typed as keys takes the text only once the
/// field has held it since 200 ms after the entry, on either platform.
#[test]
fn a_fill_typed_as_keys_takes_the_text_once_the_field_has_held_it_200_ms() {
    for platform in ["android", "ios"] {
        let mut target = login_on(platform, Typing::Keys, Duration::ZERO);
        for (field, text, shown) in LOGIN_FIELDS {
            let success = fill_in(&mut target, field, text).unwrap();
            let data = &success.data;
            assert_eq!(data["method"], "keys", "{platform} {field}: {data}");
            assert_eq!(data["verified"], shown, "{platform} {field}: {data}");
            assert_eq!(data["retried"], false, "{platform} {field}: {data}");
            assert!(
                data["readBackMs"].as_f64().is_some_and(|ms| ms >= 200.0),
                "{platform} {field}: {data}"
            );
        }
    }
}

/// Task 10.30: the text `fill` enters again after the field showed
/// other text goes in in one piece, so the second read-back takes the
/// first read that shows it, without the hold after the keys before
/// it; the fake's field shows the paste at once, within 100 ms.
#[test]
fn a_fill_that_enters_its_text_again_in_one_piece_takes_the_first_read_that_shows_it() {
    let mut target = login(Typing::Reorder);
    let success = fill_in(&mut target, "#login-username", "nobel").unwrap();
    let data = &success.data;
    assert_eq!(data["retried"], true, "{data}");
    assert_eq!(data["method"], "direct", "{data}");
    assert_eq!(data["verified"], "text", "{data}");
    assert!(
        data["readBackMs"].as_f64().is_some_and(|ms| ms < 100.0),
        "{data}"
    );
    assert_eq!(held(&mut target, "#login-username"), "nobel");
}

/// Task 7.1 (task 6.5, N13): with the Simulator's hardware keyboard
/// disconnected, the sixth production-app run's configuration lost Shift and
/// Command, so the address field typed "@" as "2", the paste that
/// followed landed nothing, and the tap on the field in focus that
/// readied the paste left iOS's edit menu up over the screen. A fill
/// whose paste leaves the menu up dismisses it: after the fill, which
/// fails naming what the field holds, the menu is gone, the screen is
/// listed, and the field keeps its text and the focus.
#[test]
fn a_fill_whose_paste_lands_nothing_dismisses_the_edit_menu_it_left_up() {
    let mut target = login(Typing::Unshifted);
    let failure =
        fill_in(&mut target, "#login-username", "a@b").expect_err("the paste lands nothing");
    assert_eq!(failure.code, TEXT_MISMATCH, "{}", failure.message);
    assert!(failure.message.contains("\"a2b\""), "{}", failure.message);
    let listing = target
        .mirror
        .snapshot(&SnapshotOptions::interactive())
        .unwrap();
    assert!(!listing.text.contains("Paste"), "{}", listing.text);
    let field = listing
        .by_identifier("login-username")
        .unwrap_or_else(|| panic!("the field is listed:\n{}", listing.text));
    assert!(field.focused, "{}", listing.text);
    assert!(listing.by_identifier("login-submit").is_some());
    assert_eq!(held(&mut target, "#login-username"), "a2b");
}

/// Task 10.23: an empty fill clears the field, which reads back empty;
/// on Android an empty field reads as its hint, so an empty fill there
/// is not read back.
#[test]
fn an_empty_fill_reads_the_field_back_empty_except_on_android() {
    let mut target = login(Typing::Whole);
    fill_in(&mut target, "#login-username", "agent").unwrap();
    let success = fill_in(&mut target, "#login-username", "").unwrap();
    assert_eq!(success.data["verified"], "text", "{}", success.data);
    assert_eq!(held(&mut target, "#login-username"), Value::Null);

    let mut android = login_on("android", Typing::Whole, Duration::ZERO);
    fill_in(&mut android, "#login-username", "agent").unwrap();
    let success = fill_in(&mut android, "#login-username", "").unwrap();
    assert!(success.data["verified"].is_null(), "{}", success.data);
    assert!(success.data["readBackMs"].is_null(), "{}", success.data);
    assert_eq!(held(&mut android, "#login-username"), Value::Null);
}

/// Task 10.23: a field's text is the fill's when it is the text, an
/// empty read of a field named as the text (the Simulator's reader
/// leaves out a value that repeats the placeholder), or as many mask
/// characters, some of them in the text's place, as a secure field
/// shows; anything else is other text.
#[test]
fn a_field_shows_the_text_exactly_as_its_mask_or_as_an_empty_placeholder() {
    let shows = |value: Option<&str>, name: &str, text: &str| compare(value, name, text);
    assert_eq!(shows(Some("nobel"), "Search", "nobel"), Some(Shown::Text));
    assert_eq!(shows(None, "Search", ""), Some(Shown::Text));
    assert_eq!(shows(Some(""), "Search", ""), Some(Shown::Text));
    assert_eq!(shows(None, "Search", "Search"), Some(Shown::Text));
    assert_eq!(
        shows(Some("•••••••"), "Password", "hunter2"),
        Some(Shown::Length)
    );
    assert_eq!(shows(Some("●●●"), "Password", "abc"), Some(Shown::Length));
    assert_eq!(
        shows(Some("••••••2"), "Password", "hunter2"),
        Some(Shown::Length)
    );
    assert_eq!(shows(Some("noelb"), "Search", "nobel"), None);
    assert_eq!(shows(Some("••••••"), "Password", "hunter2"), None);
    assert_eq!(shows(Some("••••••x"), "Password", "hunter2"), None);
    assert_eq!(shows(None, "Search", "nobel"), None);
    assert_eq!(shows(Some("it’s"), "Username", "it's"), None);
}

/// Design D43: a name is compared by the part of it the entry changed,
/// what lies between what the names before and after share at their
/// start and their end, with the separators a name spells characters
/// with left out of it and of the text: the boxes of the production-app
/// run's code field before its label, a code after a label, a name
/// in front of a label, a cleared field's dashes, a code entered over
/// one it starts as. Other digits, digits missing, and bullets for each
/// digit, which tell nothing but the text's length, are other text.
#[test]
fn a_name_shows_the_text_in_the_part_the_entry_changed() {
    let shows = |name: &str, before: &str, text: &str| compare_name(name, before, text);
    let empty = "–, –, –, –, –, –, Verification code, required";
    let code = "1, 2, 3, 4, 5, 6, Verification code, required";
    assert_eq!(shows(code, empty, "123456"), Some(Shown::Text));
    assert_eq!(
        shows(
            "placeholder-generic-2, 1 2 3 4 5 6",
            "placeholder-generic-2",
            "123456"
        ),
        Some(Shown::Text)
    );
    assert_eq!(
        shows("Smoke Org, Name, required", "Name, required", "Smoke Org"),
        Some(Shown::Text)
    );
    assert_eq!(shows(empty, code, ""), Some(Shown::Text));
    let wrong = "1, 2, 3, 4, 9, 9, Verification code, required";
    assert_eq!(shows(wrong, empty, "123456"), None);
    // A code entered over one it starts as: the words the entry wrote
    // again count with those it changed.
    assert_eq!(shows(code, wrong, "123456"), Some(Shown::Text));
    assert_eq!(shows(wrong, code, "123456"), None);
    let short = "1, 2, 3, 4, –, –, Verification code, required";
    assert_eq!(shows(short, empty, "123456"), None);
    let masked = "•, •, •, •, •, •, Verification code, required";
    assert_eq!(shows(masked, empty, "123456"), None);
    assert_eq!(
        shows(
            "placeholder-generic-2, ••••••",
            "placeholder-generic-2",
            "123456"
        ),
        None
    );
}

/// A screen that turns to landscape once `turned` is set.
struct Turning(Arc<AtomicBool>);

impl Screen for Turning {
    fn size(&mut self) -> Result<Size, DriverError> {
        Ok(if self.0.load(Ordering::SeqCst) {
            Size {
                width: 800.0,
                height: 400.0,
            }
        } else {
            Size {
                width: 400.0,
                height: 800.0,
            }
        })
    }
}

fn request(line: &str) -> Request {
    crate::wire::parse(line).unwrap()
}

/// Notes that every input waited for its transport to activate.
struct Fresh;

impl crate::driver::InputNotes for Fresh {
    fn activation_wait(&self) -> Option<Duration> {
        Some(Duration::from_millis(12))
    }
}

/// A fake Simulator that shows every change 400 ms after its cause,
/// with the input notes `notes`, its launcher snapshotted.
fn slow_ios(notes: Option<Arc<dyn crate::driver::InputNotes>>) -> (Attached, String) {
    slow_ios_by(Duration::from_millis(400), notes)
}

/// As [`slow_ios`], showing each change `latency` after its cause.
fn slow_ios_by(
    latency: Duration,
    notes: Option<Arc<dyn crate::driver::InputNotes>>,
) -> (Attached, String) {
    let driver = FakeDriver::parse("ios").unwrap().with_latency(latency);
    let info = driver.discover().unwrap().remove(0);
    let mut attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
    attachment.input_notes = notes;
    let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
    let listing = super::super::run_on(
        &mut target,
        "default",
        &request(r#"{"action": "snapshot", "interactive": true}"#),
    )
    .unwrap()
    .into_data();
    let fixture = listing["refs"]
        .as_object()
        .and_then(|refs| {
            refs.iter()
                .find(|(_, entry)| entry["name"] == "Fixture")
                .map(|(reference, _)| format!("@{reference}"))
        })
        .expect("the launcher's Fixture button");
    (target, fixture)
}

/// A click on the launcher's Fixture button of a Simulator that shows
/// every change `latency` after its cause, with `flags` added.
fn click_fixture(latency: u64, flags: &str) -> (Value, Option<String>) {
    let (mut target, fixture) = slow_ios_by(Duration::from_millis(latency), None);
    let line = format!(r#"{{"action": "click", "target": "{fixture}"{flags}}}"#);
    let success = super::super::run_on(&mut target, "default", &request(&line)).unwrap();
    (success.data, success.warning)
}

/// A tap whose change comes after the first window (400 ms on a
/// Simulator) is reported as a late change, not as no change.
#[test]
fn a_change_after_the_first_window_is_a_late_change() {
    let (data, _) = click_fixture(800, "");
    assert_eq!(data["late"], true, "{data}");
    for span in ["frameChangeMs", "treeDeltaMs"] {
        assert!(
            data[span].as_f64().is_some_and(|ms| ms >= 800.0),
            "{span}: {data}"
        );
    }
    // A change within the first window is not late, and costs no more
    // than it took to arrive.
    let (data, _) = click_fixture(100, "");
    assert!(data.get("late").is_none(), "{data}");
    assert!(data["watchedMs"].as_f64().unwrap() < 600.0, "{data}");
}

/// A tap that changes nothing is watched at most the first window and
/// LATE_CHANGE, and says no change.
#[test]
fn an_inert_click_costs_at_most_the_late_window() {
    let mut target = login_on("ios", Typing::Whole, Duration::ZERO);
    let started = Instant::now();
    let data = click_at(&mut target, 200.0, 84.0).unwrap().data;
    let cost = started.elapsed();
    assert!(
        data.get("treeDeltaMs").is_none() && data.get("late").is_none(),
        "{data}"
    );
    let first = DEFAULT_QUIET_WINDOW + SIMULATOR_FIRST_CHANGE;
    assert!(cost >= first + LATE_CHANGE, "{cost:?}: {data}");
    assert!(
        cost < first + LATE_CHANGE + Duration::from_millis(400),
        "{cost:?}: {data}"
    );
}

/// `waitResponse` keeps waiting past the watch for a change that comes
/// seconds after the tap, and answers when it came and rested.
#[test]
fn wait_response_returns_after_a_delayed_change() {
    let (data, warning) = click_fixture(1500, r#", "waitResponse": 4000"#);
    let at = data["responseMs"].as_f64().expect("a response");
    assert!((1500.0..4000.0).contains(&at), "{data}");
    assert_eq!(warning, None, "{data}");
    assert!(data["treeDeltaMs"].as_f64().unwrap() >= 1500.0, "{data}");
}

/// Nothing within the bound: the reply says so, and does not claim a
/// response.
#[test]
fn wait_response_says_so_when_nothing_came() {
    let mut target = login_on("ios", Typing::Whole, Duration::ZERO);
    let line = r#"{"action": "click", "x": 200, "y": 84, "waitResponse": 800}"#;
    let success = super::super::run_on(&mut target, "default", &request(line)).unwrap();
    assert!(success.data.get("responseMs").is_none(), "{}", success.data);
    let warning = success.warning.expect("a warning");
    assert!(
        warning.contains("no response within 800 ms: the screen did not change"),
        "{warning}"
    );
    assert!(
        success.data["watchedMs"].as_f64().unwrap() < 1100.0,
        "{}",
        success.data
    );
}

/// Task 8.11: after a fresh input-transport activation a tap's effects
/// can come later than a warm tap's, so the click's watch waits longer
/// for the first of them.
#[test]
fn a_click_after_a_fresh_activation_watches_long_enough_for_its_late_effects() {
    let (mut fresh, fixture) = slow_ios(Some(Arc::new(Fresh)));
    let click = request(&format!(r#"{{"action": "click", "target": "{fixture}"}}"#));
    let data = super::super::run_on(&mut fresh, "default", &click)
        .unwrap()
        .data;
    for span in ["frameChangeMs", "treeDeltaMs"] {
        assert!(
            data[span].as_f64().is_some_and(|ms| ms >= 400.0),
            "{span} after a fresh activation: {data}"
        );
    }
}

/// Task 8.13: a scroll takes as few strokes as fit, all of one length,
/// so no short last stroke is left over to be a tap.
#[test]
fn a_scroll_splits_into_equal_strokes_that_fit() {
    assert_eq!(split(480.0, 700.0), (1, 480.0));
    assert_eq!(split(1000.0, 700.0), (2, 500.0));
    assert_eq!(split(703.0, 700.0), (2, 351.5), "not 700 and a 3-point tap");
    assert_eq!(split(700.4, 700.0), (1, 700.0), "half a point is left out");
    assert_eq!(split(100_000.0, 700.0), (MAX_STROKES, 700.0));
}

/// Task 8.13: strokes no longer than the platform's tap threshold are
/// refused, naming the threshold, whether the amount or the scrolled
/// area makes them short.
#[test]
fn strokes_the_platform_takes_for_taps_are_refused() {
    assert!(check_stroke(Platform::Android, 8.5, 8.5, 700.0).is_ok());
    assert!(check_stroke(Platform::Ios, 10.5, 10.5, 700.0).is_ok());
    for (platform, slop) in [(Platform::Android, "8"), (Platform::Ios, "10")] {
        let short = check_stroke(platform, 2.0, 2.0, 700.0).unwrap_err();
        assert_eq!(short.code, STROKE_TOO_SHORT);
        assert!(
            short
                .message
                .contains(&format!("scroll more than {slop} points")),
            "{}",
            short.message
        );
        let narrow = check_stroke(platform, 6.4, 300.0, 6.4).unwrap_err();
        assert_eq!(narrow.code, STROKE_TOO_SHORT);
        assert!(
            narrow.message.contains("6.4 points at most"),
            "{}",
            narrow.message
        );
    }
}

/// Task 8.11: a gesture no element anchors follows the screen as it is
/// when the command runs, so a rotated display is swiped across its
/// middle.
#[test]
fn a_swipe_without_points_follows_the_screen_as_it_is_now() {
    let driver = FakeDriver::parse("android").unwrap();
    let info = driver.discover().unwrap().remove(0);
    let mut attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
    let turned = Arc::new(AtomicBool::new(false));
    attachment.display = Box::new(Turning(Arc::clone(&turned)));
    let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
    let swipe = request(r#"{"action": "swipe", "direction": "up"}"#);
    let upright = super::super::run_on(&mut target, "default", &swipe)
        .unwrap()
        .data;
    assert_eq!(upright["from"][0], 200.0, "{upright}");
    turned.store(true, Ordering::SeqCst);
    let rotated = super::super::run_on(&mut target, "default", &swipe)
        .unwrap()
        .data;
    assert_eq!(
        rotated["from"][0], 400.0,
        "the middle of the landscape screen: {rotated}"
    );
    assert!(
        rotated["from"][1].as_f64() < Some(400.0),
        "inside the landscape screen: {rotated}"
    );
}

/// What the mirror tells of an element at `bounds` inside `viewport`,
/// its bounds cut off at `cut`.
fn seen(bounds: [f64; 4], viewport: [f64; 4], cut: Option<mirror::Direction>) -> Visibility {
    let bounds = Rect::new(bounds[0], bounds[1], bounds[2], bounds[3]);
    let viewport = Rect::new(viewport[0], viewport[1], viewport[2], viewport[3]);
    let shown = bounds.intersect(&viewport);
    Visibility {
        bounds,
        viewport,
        fraction: shown.width() * shown.height() / (bounds.width() * bounds.height()),
        cut,
        reachable: (!shown.is_empty()).then_some(shown),
    }
}

/// The Expo fixture's list on the emulator, in points.
const LIST: [f64; 4] = [0.0, 72.0, 408.0, 840.0];

/// Whether `next` is a stroke toward `finger` of `length` points.
fn is_stroke(next: Next, finger: Direction, length: f64) -> bool {
    matches!(next, Next::Stroke { finger: f, length: l } if f == finger && (l - length).abs() < 1e-9)
}

/// Task 10.15: a scroll that looks for an element stops once the
/// element's centre and at least half of it are in view, not while a
/// sliver of it shows: the frame-path run of the harness's list-scroll
/// flow stopped with `row-200` 1.2 points tall at the list's edge.
#[test]
fn a_scroll_that_looks_for_an_element_stops_once_it_is_mostly_in_view() {
    let stops = |bounds, cut| decide(&seen(bounds, LIST, cut), true, 600.0, 8.0) == Next::Stop;
    assert!(stops([0.0, 400.0, 408.0, 448.0], None), "wholly in view");
    assert!(
        stops([0.0, 811.2, 408.0, 859.2], None),
        "60% in view, its centre too"
    );
    assert!(
        !stops([0.0, 816.0, 408.0, 864.0], None),
        "half in view, its centre on the edge"
    );
    assert!(!stops([0.0, 824.0, 408.0, 872.0], None), "a third in view");
    assert!(
        !stops([0.0, 838.8, 408.0, 840.0], Some(mirror::Direction::Below)),
        "a sliver Android cut off where the list scrolls on"
    );
    assert!(
        stops([0.0, 792.0, 408.0, 840.0], None),
        "a row at the end of a list that scrolls no further"
    );
    assert!(
        stops([0.0, 72.0, 408.0, 840.0], Some(mirror::Direction::Below)),
        "an element cut off at the list's edge that fills the list"
    );
    assert!(
        stops([0.0, -500.0, 408.0, 1412.0], None),
        "a frame longer than the list that fills it, its centre in view"
    );
    assert!(
        !stops([0.0, 300.0, 408.0, 2000.0], None),
        "a frame longer than the list, its centre out of view"
    );
}

/// Task 10.15: once the element is on screen, a stroke of the step
/// could carry it past the far edge, so the next stroke only brings it
/// in, whichever way that takes.
#[test]
fn a_partly_shown_element_is_brought_in_by_one_stroke_no_longer_than_the_step() {
    let next = |bounds, cut, step| decide(&seen(bounds, LIST, cut), true, step, 8.0);
    // 28 of its 48 points lie below the list: the content moves them and
    // 8 more up, the finger 8 more than the content.
    assert!(is_stroke(
        next([0.0, 820.0, 408.0, 868.0], None, 600.0),
        Direction::Up,
        44.0
    ));
    // 32 lie above it: down.
    assert!(is_stroke(
        next([0.0, 40.0, 408.0, 88.0], None, 600.0),
        Direction::Down,
        48.0
    ));
    // A sliver cut off at the bottom, of unknown length: its middle to
    // the list's, 383.4 points up.
    let sliver = [0.0, 838.8, 408.0, 840.0];
    let below = Some(mirror::Direction::Below);
    assert!(is_stroke(next(sliver, below, 600.0), Direction::Up, 391.4));
    assert!(is_stroke(next(sliver, below, 300.0), Direction::Up, 300.0));
    let above = Some(mirror::Direction::Above);
    assert!(is_stroke(
        next([0.0, 72.0, 408.0, 80.0], above, 600.0),
        Direction::Down,
        388.0
    ));
    // Across a horizontal list, an item sticking out on the right.
    let carousel = [0.0, 100.0, 408.0, 300.0];
    let item = seen([350.0, 100.0, 550.0, 300.0], carousel, None);
    assert!(is_stroke(
        decide(&item, false, 300.0, 8.0),
        Direction::Left,
        158.0
    ));
}

/// Task 10.15: what the scroll's axis does not cut off, no stroke along
/// it brings in.
#[test]
fn no_stroke_brings_in_an_element_the_scroll_s_axis_does_not_cut_off() {
    let sliver = seen(
        [0.0, 838.8, 408.0, 840.0],
        LIST,
        Some(mirror::Direction::Below),
    );
    assert_eq!(decide(&sliver, false, 300.0, 8.0), Next::Stuck);
    let beyond_the_right_edge = seen([300.0, 400.0, 516.0, 448.0], LIST, None);
    assert_eq!(
        decide(&beyond_the_right_edge, true, 300.0, 8.0),
        Next::Stuck
    );
    let under_a_bar = seen([0.0, 400.0, 408.0, 448.0], [0.0, 400.0, 408.0, 400.0], None);
    assert_eq!(decide(&under_a_bar, true, 300.0, 8.0), Next::Stuck);
}

/// Task 10.16: a stroke that looks for an element carries the content at
/// most three quarters of what the scroll container it moves shows along
/// the scroll's axis, so no element passes through the container between
/// two looks; the tap threshold is added, since the content moves only
/// once the finger has gone that far, and the stroke is at most the step.
#[test]
fn a_stroke_that_looks_for_an_element_goes_at_most_three_quarters_of_what_its_list_shows() {
    let screen = Rect::new(0.0, 0.0, 408.0, 912.0);
    let list = Some(Rect::new(LIST[0], LIST[1], LIST[2], LIST[3]));
    assert_eq!(search_stroke(600.0, list, screen, true, 8.0), 584.0);
    assert_eq!(
        search_stroke(300.0, list, screen, true, 8.0),
        300.0,
        "the step"
    );
    let under_the_keyboard = Some(Rect::new(0.0, 72.0, 408.0, 472.0));
    assert_eq!(
        search_stroke(600.0, under_the_keyboard, screen, true, 8.0),
        308.0
    );
    let carousel = Some(Rect::new(0.0, 200.0, 408.0, 400.0));
    assert_eq!(search_stroke(600.0, carousel, screen, false, 10.0), 316.0);
    // Without a scroll container under the stroke, or with one that shows
    // nothing, the scrolled area stands for it.
    assert_eq!(search_stroke(700.0, None, screen, true, 8.0), 692.0);
    let hidden = Some(Rect::new(0.0, 400.0, 408.0, 400.0));
    assert_eq!(search_stroke(700.0, hidden, screen, true, 8.0), 692.0);
}

#[test]
fn a_stroke_that_brings_an_element_in_moves_the_finger_at_most_400_points_a_second() {
    assert_eq!(bring_in_duration(44.0), SWIPE_DURATION);
    assert_eq!(bring_in_duration(400.0), Duration::from_secs(1));
}

/// The strokes a target was sent, each from where the finger came down
/// to where it lifted, in points.
type Strokes = Arc<Mutex<Vec<(Point, Point)>>>;

/// An input sink that notes every stroke it passes on.
struct Noting {
    inner: Box<dyn InputSink>,
    strokes: Strokes,
}

impl InputSink for Noting {
    fn perform(&mut self, input: &Input) -> Result<InputAck, BackendError> {
        if let Input::Swipe { from, to, .. } = input {
            self.strokes.lock().unwrap().push((*from, *to));
        }
        self.inner.perform(input)
    }
}

/// A fake Android target with the fixture app open as `open` with `env`
/// opens it, its keyboard up over every screen when `keyboard` is set,
/// and the strokes it is sent.
fn noting_strokes(env: &[&str], keyboard: bool) -> (Attached, Strokes) {
    let driver = FakeDriver::parse("android")
        .unwrap()
        .with_keyboard(keyboard);
    let info = driver.discover().unwrap().remove(0);
    let mut attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
    let strokes = Strokes::default();
    attachment.backend.input = Box::new(Noting {
        inner: attachment.backend.input,
        strokes: Arc::clone(&strokes),
    });
    let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
    let open = json!({"action": "open", "app": FIXTURE, "env": env}).to_string();
    super::super::run_on(&mut target, "default", &request(&open)).unwrap();
    (target, strokes)
}

/// `scroll` as `params` ask it.
fn scroll_with(target: &mut Attached, params: Value) -> Outcome {
    let mut line = json!({"action": "scroll"});
    line.as_object_mut()
        .unwrap()
        .extend(params.as_object().unwrap().clone());
    super::super::run_on(target, "default", &request(&line.to_string()))
}

/// Where the fake Android keyboard starts, in points: it covers the
/// screen from there down.
const KEYBOARD_TOP: f64 = 600.0;

/// Task 10.32: on a Nexus 5X with Gboard up, `scroll --until` stroked
/// across the keyboard 50 times, each stroke starting low on its keys,
/// and glide typing entered "by" into the focused field 49 times, so
/// the screen never held still and the scroll ran out of strokes. A
/// scroll of the screen strokes through what the system bars and the
/// keyboard leave of it: with the fake keyboard over the screen below
/// 600 points, every stroke keeps above it, the field keeps its text,
/// and the scroll that looks for an element that is not there finds the
/// screen still after two strokes.
#[test]
fn a_scroll_of_the_screen_strokes_above_the_keyboard() {
    let (mut target, strokes) = noting_strokes(&[], false);
    fill_in(&mut target, "#login-username", "agent").unwrap();
    for amount in [300.0, 600.0] {
        scroll_with(&mut target, json!({"direction": "down", "amount": amount})).unwrap();
    }
    let until = scroll_with(
        &mut target,
        json!({"direction": "down", "amount": 600, "until": "#row-150", "timeout": 3000}),
    );
    let strokes = strokes.lock().unwrap().clone();
    for (from, to) in &strokes {
        assert!(
            from.y < KEYBOARD_TOP && to.y < KEYBOARD_TOP,
            "every stroke above the keyboard: {strokes:?}"
        );
    }
    assert_eq!(held(&mut target, "#login-username"), "agent");
    let failure = until.expect_err("no row on the Login tab");
    assert!(
        failure.message.contains("the content stopped moving"),
        "{}",
        failure.message
    );
    assert_eq!(failure.data.unwrap_or_default()["strokes"], 2);
}

/// Task 10.32: a list partly under the keyboard takes strokes only
/// through what the keyboard leaves of it, each at most 80% of that
/// part's height. With the fake keyboard up over the List tab below 600
/// points, `scroll --until` inside the list, which spans 24 to 840
/// points, strokes between 24 and 600: 440 points that look for row 25
/// (three quarters of the 576 that show, and the tap threshold), and
/// 200 that bring it in from under the keyboard.
#[test]
fn a_scroll_inside_a_list_partly_under_the_keyboard_strokes_through_what_shows_of_it() {
    let (mut target, strokes) = noting_strokes(&["initial_tab=list"], true);
    let found = scroll_with(
        &mut target,
        json!({"direction": "down", "amount": 600, "until": "#row-25", "target": "#list"}),
    );
    let strokes = strokes.lock().unwrap().clone();
    for (from, to) in &strokes {
        assert!(
            [from.y, to.y].iter().all(|&y| y > 24.0 && y < KEYBOARD_TOP),
            "every stroke inside the list above the keyboard: {strokes:?}"
        );
        assert!(
            (from.y - to.y).abs() <= 0.8 * (KEYBOARD_TOP - 24.0),
            "no stroke longer than 80% of what shows: {strokes:?}"
        );
    }
    let data = found.unwrap().data;
    assert_eq!(data["strokes"], 2, "{data}");
    assert_eq!(data["amount"], 440.0, "{data}");
    assert_eq!(data["visible"], 1.0, "{data}");
    let lengths: Vec<f64> = strokes.iter().map(|(from, to)| from.y - to.y).collect();
    assert_eq!(lengths, [440.0, 200.0], "{strokes:?}");
}

/// Task 10.32: an element the keyboard covers leaves no room for a
/// stroke, so a scroll inside it fails with `covered_by_keyboard`, with
/// `until` or without, before it sends any stroke: on the fake, the List
/// tab's button under the keyboard while the username field has focus.
#[test]
fn a_scroll_inside_an_element_the_keyboard_covers_fails_naming_the_keyboard() {
    let (mut target, strokes) = noting_strokes(&[], false);
    fill_in(&mut target, "#login-username", "agent").unwrap();
    for until in [None, Some("#row-1")] {
        let mut params = json!({"direction": "down", "amount": 100, "target": "#tab-list"});
        if let Some(until) = until {
            params["until"] = until.into();
        }
        let failure = scroll_with(&mut target, params).expect_err("the keyboard covers it");
        assert_eq!(failure.code, "covered_by_keyboard", "{}", failure.message);
        assert_eq!(
            failure.data.as_ref().map(|data| &data["dispatched"]),
            Some(&json!("no")),
            "a refusal before any stroke says nothing was dispatched: {failure:?}"
        );
        assert!(
            failure.message.contains("#tab-list") && failure.message.contains("press HideKeyboard"),
            "the message names what the keyboard covers and how to close it: {}",
            failure.message
        );
    }
    assert!(strokes.lock().unwrap().is_empty());
    assert_eq!(held(&mut target, "#login-username"), "agent");
}

/// The placeholder app: one screen with the shapes the production-app
/// smoke test met (`crate::fake`).
const PLACEHOLDER: &str = "dev.mobipilot.placeholder";

/// Every input a target was sent, with when it was sent.
type Sent = Arc<Mutex<Vec<(Instant, Input)>>>;

/// An input sink that notes every input it passes on, and when.
struct Recording {
    inner: Box<dyn InputSink>,
    sent: Sent,
}

impl InputSink for Recording {
    fn perform(&mut self, input: &Input) -> Result<InputAck, BackendError> {
        self.sent
            .lock()
            .unwrap()
            .push((Instant::now(), input.clone()));
        self.inner.perform(input)
    }
}

/// The first target `driver` lists, attached, with `app` open as `open`
/// with `env` opens it, and the inputs it is sent from then on.
fn recorded(driver: &FakeDriver, app: &str, env: &[&str]) -> (Attached, Sent) {
    let info = driver.discover().unwrap().remove(0);
    let mut attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
    let sent = Sent::default();
    attachment.backend.input = Box::new(Recording {
        inner: attachment.backend.input,
        sent: Arc::clone(&sent),
    });
    let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
    let open = json!({"action": "open", "app": app, "env": env}).to_string();
    super::super::run_on(&mut target, "default", &request(&open)).unwrap();
    sent.lock().unwrap().clear();
    (target, sent)
}

/// Exactly one input must leave the handler. Asserting its kind and key also
/// rejects a tap on a guessed empty area, a drag, and a Return/submit action.
fn assert_keyboard_hide_key(sent: &Sent, platform: Platform, key: &str) {
    let expected = keys::resolve(platform, key).unwrap();
    let sent = sent.lock().unwrap();
    assert!(
        matches!(sent.as_slice(), [(_, Input::Key { code, meta })]
            if *code == expected.code && *meta == expected.meta),
        "unexpected keyboard hide input: {sent:?}"
    );
}

fn keyboard_hide(target: &mut Attached) -> Outcome {
    super::super::run_on(
        target,
        "default",
        &request(r#"{"action":"press","key":"HideKeyboard"}"#),
    )
}

#[test]
fn keyboard_hide_on_ios_never_touches_app_content_when_escape_does_not_hide_it() {
    // This keyboard remains up even with no focused field, so Escape cannot
    // dismiss it. The old fallback dispatched a tap and three swipes here.
    let driver = FakeDriver::parse("ios").unwrap().with_keyboard(true);
    let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
    assert!(keyboard_up(&mut target).unwrap());

    let error = keyboard_hide(&mut target).unwrap_err();
    assert_eq!(error.code, "keyboard_still_visible");
    assert!(error.message.contains("explicit keyboard close control"));
    assert_keyboard_hide_key(&sent, Platform::Ios, "Escape");
    assert!(keyboard_up(&mut target).unwrap());
}

#[test]
fn keyboard_hide_uses_only_the_platform_key_and_a_repeat_sends_nothing() {
    for (driver, platform, key) in [
        ("ios", Platform::Ios, "Escape"),
        ("android", Platform::Android, "Back"),
    ] {
        let (mut target, sent) = sliding(driver, Slide::AtOnce, Typing::Keys);
        click_on(&mut target, "#login-username").unwrap();
        assert!(keyboard_up(&mut target).unwrap(), "{driver}");
        sent.lock().unwrap().clear();

        keyboard_hide(&mut target).unwrap();
        assert_keyboard_hide_key(&sent, platform, key);
        assert!(!keyboard_up(&mut target).unwrap(), "{driver}");

        sent.lock().unwrap().clear();
        keyboard_hide(&mut target).unwrap();
        assert!(sent.lock().unwrap().is_empty(), "{driver}");
    }
}

/// Where the taps among `sent` went, in points.
fn taps(sent: &Sent) -> Vec<Point> {
    sent.lock()
        .unwrap()
        .iter()
        .filter_map(|(_, input)| match input {
            Input::Tap { at, .. } => Some(*at),
            _ => None,
        })
        .collect()
}

/// The ref an interactive snapshot gives the element named `name`, as
/// `@eN`.
fn ref_named(target: &mut Attached, name: &str) -> String {
    let listing = super::super::run_on(
        target,
        "default",
        &request(r#"{"action": "snapshot", "interactive": true}"#),
    )
    .unwrap()
    .into_data();
    listing["refs"]
        .as_object()
        .and_then(|refs| {
            refs.iter()
                .find(|(_, entry)| entry["name"] == name)
                .map(|(reference, _)| format!("@{reference}"))
        })
        .unwrap_or_else(|| panic!("no ref for {name}: {}", listing["snapshot"]))
}

/// `click` on what `aimed` names.
fn click_on(target: &mut Attached, aimed: &str) -> Outcome {
    let click = json!({"action": "click", "target": aimed}).to_string();
    super::super::run_on(target, "default", &request(&click))
}

/// The text of the element `aimed` names, as `get text` reads it.
fn text_of(target: &mut Attached, aimed: &str) -> Value {
    let get = json!({"action": "get", "what": "text", "target": aimed}).to_string();
    super::super::run_on(target, "default", &request(&get))
        .unwrap()
        .data["text"]
        .clone()
}

/// Design D32: in the production-app smoke test the keyboard's appearance
/// moved a submit button up without an event, the replica still held its
/// old bounds, none of them in view under the keyboard, and the click
/// tapped the number pad there. On the placeholder app's screen the
/// layout moves the button above the keyboard 50 ms after the keyboard
/// came up, in no frame: a click on the button by the ref an earlier
/// snapshot gave it reads the window again and taps the button where it
/// is now, its centre at 499 points rather than 724.
#[test]
fn a_click_on_a_button_the_keyboard_moved_taps_it_where_it_is_now() {
    let driver = FakeDriver::parse("ios").unwrap();
    let (mut target, sent) = recorded(&driver, PLACEHOLDER, &[]);
    let submit = ref_named(&mut target, "Placeholder submit");
    click_on(&mut target, "#placeholder-code").unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let reply = click_on(&mut target, &submit);
    let status = text_of(&mut target, "#placeholder-status");
    assert_eq!(
        status,
        "Submitted",
        "the click pressed the button: {reply:?}, taps {:?}",
        taps(&sent)
    );
    let success = reply.unwrap();
    assert_eq!(success.data["y"], 499.0, "{}", success.data);
    assert!(success.warning.is_none(), "{:?}", success.warning);
}

/// Design D32: a button the keyboard still covers once its window was
/// read again fails the click with `element_offscreen`, the message
/// naming the button and the keyboard, and nothing is tapped.
#[test]
fn a_click_on_a_button_the_keyboard_still_covers_fails_naming_it_and_taps_nothing() {
    let driver = FakeDriver::parse("ios").unwrap();
    let (mut target, sent) = recorded(&driver, PLACEHOLDER, &[]);
    click_on(&mut target, "#placeholder-code").unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let tapped = taps(&sent).len();
    let failure = click_on(&mut target, "#placeholder-help").expect_err(&format!(
        "the keyboard covers the help button; taps {:?}",
        taps(&sent)
    ));
    assert_eq!(failure.code, "element_offscreen", "{}", failure.message);
    assert!(
        failure.message.contains("#placeholder-help")
            && failure.message.contains("\"Placeholder help\"")
            && failure.message.contains("press HideKeyboard"),
        "the message names the button and how to uncover it: {}",
        failure.message
    );
    assert_eq!(
        taps(&sent).len(),
        tapped,
        "nothing tapped: {:?}",
        taps(&sent)
    );
    assert_eq!(text_of(&mut target, "#placeholder-status"), "Not submitted");
}

/// Designs D32 and D37: a button partly in view keeps the click's
/// warning, and the tap goes to the part of it in view: the keyboard
/// covers all but the hint button's top 14 of 48 points, and the tap
/// goes to their centre, where the production-app run's taps at the centres
/// of submit buttons 1 to 35% in view hit the keyboard.
#[test]
fn a_click_on_a_button_partly_in_view_taps_the_part_in_view_with_a_warning() {
    let driver = FakeDriver::parse("ios").unwrap();
    let (mut target, sent) = recorded(&driver, PLACEHOLDER, &[]);
    click_on(&mut target, "#placeholder-code").unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let success = click_on(&mut target, "#placeholder-hint").unwrap();
    let warning = success.warning.clone().unwrap_or_default();
    assert!(
        warning.contains("#placeholder-hint was not mostly in view (29% of it in view)"),
        "{warning}"
    );
    assert_eq!(success.data["y"], 532.0, "{}", success.data);
    assert_eq!(taps(&sent).last(), Some(&Point::new(201.0, 532.0)));
    assert_eq!(text_of(&mut target, "#placeholder-status"), "Hint shown");
}

/// The placeholder app on a fake Simulator, showing `board`, one of the
/// screens of the production-app run, and the inputs it is sent.
fn on_board(board: &str) -> (Attached, Sent) {
    let driver = FakeDriver::parse("ios").unwrap();
    recorded(
        &driver,
        PLACEHOLDER,
        &[&format!("PLACEHOLDER_SCREEN={board}")],
    )
}

/// Design D37, scenario "Card partly under a sticky header" (task 3.1;
/// section 2 of the masked listings): on the feed the production-app run's
/// click on a card 30% in view tapped its centre, (201, 99), on the
/// heading of the header listed before the list, with the warning that
/// the card was not mostly in view. The click taps the centre of the
/// part of the card in view, below the header, and keeps the warning.
#[test]
fn a_click_on_a_card_partly_above_its_list_taps_the_part_in_view_with_a_warning() {
    let (mut target, sent) = on_board("feed");
    let card = ref_named(&mut target, "placeholder-button-4");
    let success = click_on(&mut target, &card).unwrap();
    assert_eq!(
        text_of(&mut target, "#placeholder-status"),
        "Tapped placeholder-id-4",
        "taps {:?}",
        taps(&sent)
    );
    assert_eq!(success.data["x"], 201.0, "{}", success.data);
    assert_eq!(success.data["y"], 139.5, "{}", success.data);
    let warning = success.warning.unwrap_or_default();
    assert!(
        warning.contains(&format!(
            "{card} was not mostly in view (30% of it in view)"
        )),
        "{warning}"
    );
}

/// Design D37, scenario "Heading half under a footer button" (task 3.1;
/// section 1a of the masked listings): on the consent screen the
/// production-app run's click on the heading half under the secondary
/// footer button tapped its centre, the button's top edge, and declined
/// the consent; its click by exact text on the 12-point text under the
/// primary button tapped that button and consented. The click on the
/// heading taps its upper half, with the warning; the click by text,
/// taking the same path, finds 3 points of the text below the primary
/// button, too few, and fails with `element_covered` naming the button,
/// tapping nothing.
#[test]
fn clicks_on_what_footer_buttons_cover_in_part_tap_what_shows_or_are_refused_naming_the_button() {
    let (mut target, sent) = on_board("consent");
    let heading = ref_named(&mut target, "placeholder-heading-9");
    let success = click_on(&mut target, &heading).unwrap();
    assert_eq!(
        text_of(&mut target, "#placeholder-status"),
        "Tapped placeholder-heading-9",
        "taps {:?}",
        taps(&sent)
    );
    assert_eq!(success.data["y"], 714.5, "{}", success.data);
    let warning = success.warning.unwrap_or_default();
    assert!(warning.contains("(50% of it in view)"), "{warning}");

    let tapped = taps(&sent).len();
    let failure = click_on(&mut target, "text==placeholder-text-8").expect_err(&format!(
        "the primary button covers the text; taps {:?}",
        taps(&sent)
    ));
    assert_eq!(failure.code, "element_covered", "{}", failure.message);
    assert!(
        failure.message.contains("button \"placeholder-button-2\""),
        "{}",
        failure.message
    );
    assert_eq!(taps(&sent).len(), tapped, "nothing tapped");
    assert_eq!(
        text_of(&mut target, "#placeholder-status"),
        "Tapped placeholder-heading-9"
    );
}

/// Designs D37, D38 and D45 (tasks 3.1 and 4.3; section 1b of the
/// masked listings, task 3.7's N6): on the creation tab the paste
/// control lies 38 of its 48 points under the disabled primary button,
/// and the second production-app run's clicks at its centre landed on that
/// button, twice; its lower 10 points lie under the footer drawn over
/// the list's lower part, outside what the list shows, and the third
/// run's click tapped them and opened nothing. The click by identifier
/// is refused with `element_covered`, naming the disabled button a tap
/// at the control's centre would hit, and taps nothing.
#[test]
fn a_click_on_a_control_whose_strip_below_a_disabled_button_lies_under_a_footer_is_refused() {
    let (mut target, sent) = on_board("creation");
    let failure = click_on(&mut target, "#placeholder-id-8").expect_err(&format!(
        "the footer covers what the disabled button leaves; taps {:?}",
        taps(&sent)
    ));
    assert_eq!(failure.code, "element_covered", "{}", failure.message);
    assert!(
        failure.message.contains("button \"placeholder-button-21\""),
        "{}",
        failure.message
    );
    assert!(taps(&sent).is_empty(), "nothing tapped: {:?}", taps(&sent));
    assert_eq!(text_of(&mut target, "#placeholder-status"), "Not tapped");
}

/// Design D48 (task 5.1; task 4.7, N6): on the creation tab as React
/// Native's accessibility lists it, the footer's view holds nothing, its
/// tabs listed after it, and the fourth production-app run's click on the
/// paste control tapped its lower 10 points, below the disabled button
/// and under the footer, opening nothing. The click by identifier is
/// refused with `element_covered`, naming the disabled button a tap at
/// the control's centre would hit, and taps nothing.
#[test]
fn a_click_on_a_control_whose_strip_lies_under_a_footer_react_native_lists_empty_is_refused() {
    let (mut target, sent) = on_board("creation-rn");
    let failure = click_on(&mut target, "#placeholder-id-8").expect_err(&format!(
        "the footer covers what the disabled button leaves; taps {:?}",
        taps(&sent)
    ));
    assert_eq!(failure.code, "element_covered", "{}", failure.message);
    assert!(
        failure.message.contains("button \"placeholder-button-21\""),
        "{}",
        failure.message
    );
    assert!(taps(&sent).is_empty(), "nothing tapped: {:?}", taps(&sent));
    assert_eq!(text_of(&mut target, "#placeholder-status"), "Not tapped");
}

/// `click` on what `aimed` names, waiting at most `timeout` ms for a
/// selector's element.
fn click_within(target: &mut Attached, aimed: &str, timeout: u64) -> Outcome {
    let click = json!({"action": "click", "target": aimed, "timeout": timeout}).to_string();
    super::super::run_on(target, "default", &request(&click))
}

/// `fill` of `text` into what `aimed` names, waiting at most `timeout`
/// ms for a selector's element.
fn fill_within(target: &mut Attached, aimed: &str, text: &str, timeout: u64) -> Outcome {
    let fill = json!({"action": "fill", "target": aimed, "text": text, "timeout": timeout});
    super::super::run_on(target, "default", &request(&fill.to_string()))
}

/// The longest a refusal by selector may take: the time a ref takes, a
/// read or two, well short of the selector's timeout of 3 s.
const REFUSED_WITHIN: Duration = Duration::from_millis(500);

/// Design D53, N12 of the fifth production-app run (task 6.2; task 5.6): a
/// click by text on a text the declined consent's secondary button
/// covers whole, as the run's 12-point text at 737 points under its
/// Decline, answered `element_not_found` after the full timeout, 10,079
/// ms, the selector waiting for the text on screen, where a ref answers
/// `element_covered` at once. The selector resolves the text the replica
/// holds, by containment or exact text, and the click takes the path a
/// ref takes: refused naming the button within a read, nothing tapped.
#[test]
fn a_click_by_text_on_a_text_a_button_covers_whole_is_refused_naming_it_at_once() {
    let (mut target, sent) = on_board("consent");
    for aimed in ["text=placeholder-text-7", "text==placeholder-text-7"] {
        let started = Instant::now();
        let failure = click_within(&mut target, aimed, 3000)
            .expect_err(&format!("{aimed}: the button covers the text"));
        let took = started.elapsed();
        assert_eq!(
            failure.code, "element_covered",
            "{aimed}: {}",
            failure.message
        );
        assert!(
            failure.message.contains("button \"placeholder-button-1\""),
            "{aimed}: {}",
            failure.message
        );
        assert!(took < REFUSED_WITHIN, "{aimed}: {took:?}");
    }
    assert!(taps(&sent).is_empty(), "nothing tapped: {:?}", taps(&sent));
    assert_eq!(text_of(&mut target, "#placeholder-status"), "Not tapped");
}

/// Design D53, N12 and N6 of the fifth production-app run (task 6.2; task
/// 5.6): on the creation tab as that run met it the footer's view holds
/// the paste control and the button beside it whole, which the
/// interactive listing leaves out, and a click by the control's
/// identifier before any scroll answered `element_not_found` after the
/// full timeout, 10,069 ms. It is refused with `element_covered` within
/// a read, and nothing is tapped; the refusal names the footer, as the
/// hint counting the control does, where the sixth run's named "the
/// overlay" (design D57; task 6.5, N6).
#[test]
fn a_click_by_identifier_on_a_control_a_view_holds_whole_is_refused_at_once() {
    let (mut target, sent) = on_board("creation-held");
    let listing = target
        .mirror
        .snapshot(&SnapshotOptions::interactive())
        .unwrap();
    assert!(
        listing.text.contains("2 of them under the footer"),
        "{}",
        listing.text
    );
    let started = Instant::now();
    let failure = click_within(&mut target, "#placeholder-id-8", 3000)
        .expect_err("the footer's view holds the control");
    let took = started.elapsed();
    assert_eq!(failure.code, "element_covered", "{}", failure.message);
    assert!(
        failure.message.contains("lies under the footer, "),
        "{}",
        failure.message
    );
    assert!(took < REFUSED_WITHIN, "{took:?}");
    assert!(taps(&sent).is_empty(), "nothing tapped: {:?}", taps(&sent));
    assert_eq!(text_of(&mut target, "#placeholder-status"), "Not tapped");
}

/// Design D53, N12 of the fifth production-app run (task 6.2; task 5.6):
/// behind a dialog the app marks modal, a fill by the identifier of the
/// field under it answered `element_not_found` after the full timeout,
/// 10,090 ms, where a click on a ref behind it answered
/// `element_covered`, "covered by the modal view", in 93 ms. The fill is
/// refused the same way within a read, and nothing is tapped or typed.
#[test]
fn a_fill_by_identifier_on_a_field_behind_a_dialog_is_refused_naming_it_at_once() {
    let (mut target, sent) = on_board("dialog");
    let started = Instant::now();
    let failure = fill_within(&mut target, "#placeholder-name", "placeholder-value", 3000)
        .expect_err("the dialog covers the field");
    let took = started.elapsed();
    assert_eq!(failure.code, "element_covered", "{}", failure.message);
    assert!(
        failure.message.contains("modal view"),
        "{}",
        failure.message
    );
    assert!(took < REFUSED_WITHIN, "{took:?}");
    assert!(taps(&sent).is_empty(), "nothing tapped: {:?}", taps(&sent));
    assert!(texts(&sent).is_empty(), "nothing typed: {:?}", texts(&sent));
}

/// Design D53: the selector waits only for an element the tree does not
/// hold yet: a click and a fill on an identifier nothing holds wait out
/// their timeout and fail with `element_not_found` naming the screen.
#[test]
fn a_selector_on_an_element_the_tree_does_not_hold_waits_its_timeout() {
    let (mut target, sent) = on_board("dialog");
    let timeout = 400;
    let started = Instant::now();
    let failure = click_within(&mut target, "#placeholder-nothing", timeout).unwrap_err();
    assert_eq!(failure.code, "element_not_found", "{}", failure.message);
    assert!(started.elapsed() >= Duration::from_millis(timeout));
    assert!(
        failure.message.contains("placeholder-button-2"),
        "{}",
        failure.message
    );
    let started = Instant::now();
    let failure = fill_within(
        &mut target,
        "#placeholder-nothing",
        "placeholder-value",
        timeout,
    )
    .unwrap_err();
    assert_eq!(failure.code, "element_not_found", "{}", failure.message);
    assert!(started.elapsed() >= Duration::from_millis(timeout));
    assert!(taps(&sent).is_empty(), "nothing tapped: {:?}", taps(&sent));
}

/// Design D48, scenario "React Native scroll view" (task 5.1): on the
/// creation tab as React Native's accessibility lists it, `scroll
/// --until` strokes through what the list shows, above the footer drawn
/// over its lower part, its strokes as long as three quarters of that,
/// so none comes down on the disabled button floating over the list's
/// last part or on the footer, either of which would take the touch and
/// move nothing, and in strokes of up to 600 points it reaches the
/// list's last button.
#[test]
fn scroll_until_strokes_inside_what_a_scroll_view_shows_above_a_footer() {
    let (mut target, sent) = on_board("creation-rn");
    let reply = scroll_with(
        &mut target,
        json!({"direction": "down", "amount": 600, "until": "text==placeholder-button-22"}),
    );
    let strokes = swipes(&sent);
    let data = reply
        .unwrap_or_else(|failure| panic!("{failure:?}; strokes {strokes:?}"))
        .data;
    assert_eq!(data["visible"], 1.0, "{data}");
    assert!(!strokes.is_empty(), "{data}");
    for (start, end) in &strokes {
        for point in [start, end] {
            assert!(
                point.y > 122.0 && point.y < 708.0,
                "inside what the list shows, above the button: {strokes:?}"
            );
        }
    }
}

/// Design D37 (task 3.1; section 1b of the masked listings): the
/// production-app run's `scroll --until` on the paste control answered at
/// once, `visible` 1.0, no stroke, while the disabled button covered
/// most of it. It judges arrival by the part a tap reaches: one stroke
/// brings the control above the button, and the reply says so.
#[test]
fn scroll_until_does_not_call_a_control_mostly_under_a_disabled_button_visible() {
    let (mut target, _) = on_board("creation");
    let data = scroll_with(
        &mut target,
        json!({"direction": "down", "until": "#placeholder-id-8"}),
    )
    .unwrap()
    .data;
    assert_eq!(data["strokes"], 1, "{data}");
    assert_eq!(data["visible"], 1.0, "{data}");
    let bottom = data["element"]["bounds"][3].as_f64().unwrap_or_default();
    assert!(bottom <= 708.0, "above the disabled button: {data}");
}

/// Design D46, N5 of the third production-app run (task 4.4; task 3.7): on
/// the creation tab `scroll down --until` the paste control failed with
/// `element_not_found`, the content having stopped moving after three
/// strokes, while a plain `scroll down 300` right after moved the content
/// 300 points. A plain scroll of 300 points lifts the finger up through
/// the list and moves its content 300 points; `scroll down --until` the
/// control strokes the same way through the same place, and the control
/// ends above the disabled button.
#[test]
fn scroll_until_on_the_creation_tab_strokes_the_way_a_plain_scroll_moves_the_list() {
    let paste_top = |target: &mut Attached| {
        target
            .mirror
            .snapshot(&SnapshotOptions::full())
            .unwrap()
            .by_identifier("placeholder-id-8")
            .map(|paste| paste.bounds.top)
    };
    let (mut plain, sent) = on_board("creation");
    scroll_with(&mut plain, json!({"direction": "down", "amount": 300})).unwrap();
    let strokes = swipes(&sent);
    assert_eq!(strokes.len(), 1, "{strokes:?}");
    let (from, to) = strokes[0];
    assert!(from.y > to.y, "the finger goes up: {strokes:?}");
    assert_eq!(paste_top(&mut plain), Some(426.0), "the content moves 300");

    let (mut target, sent) = on_board("creation");
    let reply = scroll_with(
        &mut target,
        json!({"direction": "down", "until": "#placeholder-id-8"}),
    );
    let strokes = swipes(&sent);
    let data = reply
        .unwrap_or_else(|failure| panic!("{failure:?}; strokes {strokes:?}"))
        .data;
    assert_eq!(data["visible"], 1.0, "{data}");
    assert!(!strokes.is_empty(), "{data}");
    for (start, end) in &strokes {
        assert!(
            start.y > end.y && start.x == from.x,
            "the plain scroll's way: {strokes:?}"
        );
    }
    let bottom = data["element"]["bounds"][3].as_f64().unwrap_or_default();
    assert!(bottom <= 708.0, "above the disabled button: {data}");
}

/// Design D46 (task 4.4; task 3.7's N5): with nothing drawn over the
/// creation tab's list below the disabled button, the paste control fits
/// below the button with the least movement, but the list stands at its
/// top and cannot carry its content down. `scroll down --until` the
/// control strokes the way a plain scroll does and brings the control
/// above the button, rather than stroking toward a top the list cannot
/// pass until the content stops moving.
#[test]
fn scroll_until_strokes_toward_a_side_the_list_can_carry_the_control_to() {
    let (mut target, sent) = on_board("creation-open");
    let reply = scroll_with(
        &mut target,
        json!({"direction": "down", "until": "#placeholder-id-8"}),
    );
    let strokes = swipes(&sent);
    let data = reply
        .unwrap_or_else(|failure| panic!("{failure:?}; strokes {strokes:?}"))
        .data;
    assert_eq!(data["visible"], 1.0, "{data}");
    for (start, end) in &strokes {
        assert!(start.y > end.y, "the finger goes up: {strokes:?}");
    }
    let bottom = data["element"]["bounds"][3].as_f64().unwrap_or_default();
    assert!(bottom <= 708.0, "above the disabled button: {data}");
}

/// Design D10 of pass-4-fixes: on CI's emulator the Expo fixture's rows
/// each hold a chevron named alike, and a look paired one row's chevron
/// with another's, so that `scroll --until` measured strokes carrying the
/// list several times as far as they did and made them a few points
/// long. Only what each look holds once measures the move: rows that
/// moved 96 points measure 96.
#[test]
fn what_repeats_in_a_list_does_not_measure_how_far_it_moved() {
    let row = |n: u32, top: f64| {
        [
            (format!("row-{n}"), Rect::new(0.0, top, 408.0, top + 48.0)),
            (
                "text \u{203a}".to_owned(),
                Rect::new(380.0, top + 12.0, 400.0, top + 36.0),
            ),
        ]
    };
    let was: Vec<(String, Rect)> = (1..=10)
        .flat_map(|n| row(n, 72.0 + 48.0 * f64::from(n - 1)))
        .collect();
    let now: Vec<(String, Rect)> = (3..=12)
        .flat_map(|n| row(n, 72.0 + 48.0 * f64::from(n - 1) - 96.0))
        .collect();
    assert_eq!(moved(&was, &now, true), Some(96.0));
}

/// `scroll down 600 --until` `#row-{row}` on the fixture's List of a
/// fake of `platform` whose list a stroke carries `carry` hundredths of
/// a point for each point of the finger: the reply, and how many
/// strokes went the other way.
fn scroll_to_row(platform: &str, carry: u32, row: u32) -> (Outcome, usize) {
    let driver = FakeDriver::parse(platform).unwrap().with_carry(carry);
    let tab = if platform == "android" {
        "initial_tab=list"
    } else {
        "FIXTURE_INITIAL_TAB=list"
    };
    let (mut target, sent) = recorded(&driver, FIXTURE, &[tab]);
    let until = format!("#row-{row}");
    let found = scroll_with(
        &mut target,
        json!({"direction": "down", "amount": 600, "until": until, "timeout": 60000}),
    );
    let back = sent
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, input)| matches!(input, Input::Swipe { from, to, .. } if to.y > from.y))
        .count();
    (found, back)
}

/// Design D10 of pass-4-fixes: on CI's iOS 27.0 Simulator a 600-point
/// stroke whose finger came to rest carried the SwiftUI fixture's List
/// 1,200 to 1,900 points, more than the 810 or so it shows, so a row
/// could pass between two looks, and `scroll --until` found `row-100` in
/// 1 run of 4, going on to the list's end. On the fake's list, which a
/// stroke carries three times as far as the finger, a fake Simulator's
/// scroll finds rows 100 and 200 mostly in view; on the list a stroke
/// carries as far as the finger it takes the strokes it took on both
/// platforms, none the other way, Android measuring nothing.
#[test]
fn scroll_until_finds_a_row_a_stroke_carried_farther_than_the_list_shows() {
    for row in [100, 200] {
        let (found, back) = scroll_to_row("ios", 300, row);
        let data = found
            .unwrap_or_else(|failure| {
                panic!("ios row-{row}: {} {:?}", failure.message, failure.data)
            })
            .data;
        assert!(
            data["visible"].as_f64().is_some_and(|v| v >= 0.5),
            "ios row-{row}: {data}"
        );
        eprintln!(
            "ios row-{row}, carried three times the finger: {} strokes, {back} back",
            data["strokes"]
        );
    }
    for (platform, row, strokes) in [
        ("ios", 100, 8),
        ("ios", 200, 16),
        ("android", 100, 7),
        ("android", 200, 15),
    ] {
        let (found, back) = scroll_to_row(platform, 100, row);
        let data = found.unwrap().data;
        assert_eq!(data["strokes"], strokes, "{platform} row-{row}: {data}");
        assert_eq!(back, 0, "{platform} row-{row}: {data}");
    }
}

/// Design D46 (task 4.4; task 3.7's N5): the third production-app run's
/// `scroll --until` gave up, the content having stopped moving, "after 3
/// strokes of 300 points down", and nothing in the reply said where the
/// strokes ran, the other way as it was. A scroll that looks for an
/// element and stops names its last stroke's start and end, in its
/// message and its data, and says what moved after it: on the Login tab,
/// which holds no row, nothing.
#[test]
fn a_scroll_until_that_stops_names_its_last_stroke_and_what_moved() {
    let (mut target, strokes) = noting_strokes(&[], false);
    let failure = scroll_with(
        &mut target,
        json!({"direction": "down", "amount": 600, "until": "#row-150", "timeout": 3000}),
    )
    .expect_err("no row on the Login tab");
    let strokes = strokes.lock().unwrap().clone();
    let (from, to) = *strokes.last().expect("strokes");
    assert!(
        failure.message.contains(&format!(
            "the last from {from} to {to}, after which nothing moved"
        )),
        "{}",
        failure.message
    );
    let data = failure.data.unwrap_or_default();
    assert_eq!(data["from"], json!([from.x, from.y]), "{data}");
    assert_eq!(data["to"], json!([to.x, to.y]), "{data}");
}

/// Designs D31 and D32: a footer listed after a button that lies wholly
/// under it is drawn over the button, which is also 0% in view under the
/// footer, a bar. A click on the button by the ref an earlier snapshot
/// gave it fails with `element_covered`, naming the accept button a tap
/// there would land on, without reading the windows again, which is for
/// bounds out of date, and without a tap.
#[test]
fn a_click_on_a_button_a_footer_is_drawn_over_fails_covered_without_a_read_or_a_tap() {
    let driver = FakeDriver::parse("ios").unwrap();
    let (mut target, sent) = recorded(&driver, PLACEHOLDER, &[]);
    let terms = ref_named(&mut target, "Placeholder terms");
    click_on(&mut target, "#placeholder-hint").unwrap();
    ref_named(&mut target, "Placeholder accept");
    let tapped = taps(&sent).len();
    let changed = target.mirror.timestamps().last_tree_change;
    let failure = click_on(&mut target, &terms).expect_err(&format!(
        "the footer covers the terms button; taps {:?}",
        taps(&sent)
    ));
    assert_eq!(failure.code, "element_covered", "{}", failure.message);
    assert!(
        failure.message.contains("\"Placeholder accept\""),
        "the message names what a tap there would land on: {}",
        failure.message
    );
    assert_eq!(
        taps(&sent).len(),
        tapped,
        "nothing tapped: {:?}",
        taps(&sent)
    );
    assert_eq!(
        target.mirror.timestamps().last_tree_change,
        changed,
        "the windows were not read again"
    );
    assert_eq!(text_of(&mut target, "#placeholder-status"), "Hint shown");
}

/// Design D32: `click` makes no stroke; a row of a list the keyboard
/// covers all of fails the click with `element_offscreen`, which names
/// `scroll --until`, and `scroll --until` brings the row in with one
/// stroke, after which the click opens it.
#[test]
fn a_row_under_the_keyboard_is_refused_by_click_and_brought_in_by_scroll_until() {
    for (platform, tab, row, detail) in [
        ("android", "initial_tab=list", "#row-13", "#detail-13"),
        ("ios", "FIXTURE_INITIAL_TAB=list", "#row-11", "#detail-11"),
    ] {
        let driver = FakeDriver::parse(platform).unwrap().with_keyboard(true);
        let (mut target, sent) = recorded(&driver, FIXTURE, &[tab]);
        let failure = click_on(&mut target, row).expect_err(&format!(
            "{platform}: the keyboard covers {row}; taps {:?}",
            taps(&sent)
        ));
        assert_eq!(
            failure.code, "element_offscreen",
            "{platform}: {}",
            failure.message
        );
        assert!(
            failure.message.contains(&format!("scroll --until {row}")),
            "{platform}: {}",
            failure.message
        );
        assert!(taps(&sent).is_empty(), "{platform}: {:?}", taps(&sent));
        let scrolled = scroll_with(
            &mut target,
            json!({"direction": "down", "amount": 300, "until": row, "target": "#list"}),
        )
        .unwrap()
        .data;
        assert_eq!(scrolled["strokes"], 1, "{platform}: {scrolled}");
        assert_eq!(scrolled["visible"], 1.0, "{platform}: {scrolled}");
        let opened = click_on(&mut target, row).unwrap();
        assert!(opened.warning.is_none(), "{platform}: {:?}", opened.warning);
        assert!(
            text_of(&mut target, detail)
                .as_str()
                .is_some_and(|text| text.starts_with("Detail")),
            "{platform}"
        );
    }
}

/// Where the strokes among `sent` went, from where each finger came down
/// to where it lifted.
fn swipes(sent: &Sent) -> Vec<(Point, Point)> {
    sent.lock()
        .unwrap()
        .iter()
        .filter_map(|(_, input)| match input {
            Input::Swipe { from, to, .. } => Some((*from, *to)),
            _ => None,
        })
        .collect()
}

/// Design D41 (task 3.2; section 3 of the masked listings): with the
/// keyboard up the production-app run's `scroll up 300` stroked from (201,
/// 119.5), the middle of what the keyboard left of the screen less 150
/// points, on the header listed before the list, and moved nothing. A
/// scroll of the screen with the keyboard up strokes inside what shows
/// of the scroll container there: below the header's 122 points and
/// above the keyboard's top at 539.
#[test]
fn a_scroll_with_the_keyboard_up_strokes_inside_the_list_below_its_header() {
    let (mut target, sent) = on_board("list");
    click_on(&mut target, "#placeholder-id-2").unwrap();
    let reply = scroll_with(&mut target, json!({"direction": "up", "amount": 300})).unwrap();
    let strokes = swipes(&sent);
    assert_eq!(strokes.len(), 1, "{}", reply.data);
    for (from, to) in &strokes {
        assert!(
            [from.y, to.y].iter().all(|&y| y > 122.0 && y < 539.0),
            "below the header, above the keyboard: {strokes:?}"
        );
    }
}

/// D41: under a header down to 430 points the keyboard leaves 109
/// points of the list, fewer than the 120 a stroke needs, so the scroll
/// fails with `covered_by_keyboard`, advising to close the keyboard,
/// rather than stroking the header, and strokes nothing.
#[test]
fn a_scroll_of_a_list_the_keyboard_leaves_less_than_120_points_of_fails_naming_it() {
    let (mut target, sent) = on_board("list-low");
    click_on(&mut target, "#placeholder-id-2").unwrap();
    let failure = scroll_with(&mut target, json!({"direction": "up", "amount": 300})).expect_err(
        &format!("109 points to stroke; strokes {:?}", swipes(&sent)),
    );
    assert_eq!(failure.code, "covered_by_keyboard", "{}", failure.message);
    assert!(
        failure.message.contains("close the keyboard"),
        "{}",
        failure.message
    );
    assert!(swipes(&sent).is_empty(), "{:?}", swipes(&sent));
}

/// Design D33: a React Native code input built of boxes holds its code
/// in the boxes' texts and has no value of its own, so in the production-app smoke test
/// `fill` typed the code and then failed with `text_mismatch`. A field
/// without a value is read back through its descendants' values or
/// texts, in order: six digits are verified through the six boxes, with
/// no retry and no warning. A field with a value is read back from it.
#[test]
fn a_fill_of_a_code_into_a_field_of_boxes_is_verified_through_their_texts() {
    for (platform, typing, method) in [
        ("ios", Typing::Keys, "keys"),
        ("android", Typing::Whole, "direct"),
    ] {
        let driver = FakeDriver::parse(platform).unwrap().with_typing(typing);
        let (mut target, _) = recorded(&driver, PLACEHOLDER, &[]);
        let success = fill_in(&mut target, "#placeholder-code", "123456").unwrap();
        let data = &success.data;
        assert_eq!(data["verified"], "text", "{platform}: {data}");
        assert_eq!(data["readFrom"], "descendants", "{platform}: {data}");
        assert_eq!(data["method"], method, "{platform}: {data}");
        assert_eq!(data["retried"], false, "{platform}: {data}");
        assert!(
            success.warning.is_none(),
            "{platform}: {:?}",
            success.warning
        );

        let (mut login, _) = recorded(&driver, FIXTURE, &[]);
        let success = fill_in(&mut login, "#login-username", "agent").unwrap();
        assert_eq!(
            success.data["readFrom"], "value",
            "{platform}: {}",
            success.data
        );
    }
}

/// Design D33: a field the tree shows without a value and with nothing
/// below it, as iOS shows a React Native field inside a view marked
/// accessible, takes the text, and the fill succeeds unverified, saying
/// why, once the screen has held still a settle's quiet window after the
/// entry, rather than failing with `text_mismatch`; the text goes in once.
#[test]
fn a_fill_into_a_field_with_no_value_to_read_succeeds_unverified() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform)
            .unwrap()
            .with_typing(Typing::Keys);
        let (mut target, sent) = recorded(&driver, PLACEHOLDER, &[]);
        let reply = fill_in(&mut target, "#placeholder-secret", "agent");
        let success = reply.unwrap_or_else(|failure| panic!("{platform}: {failure:?}"));
        let data = &success.data;
        assert_eq!(data["verified"], false, "{platform}: {data}");
        assert_eq!(data["reason"], "no_value_to_read", "{platform}: {data}");
        assert!(data["readFrom"].is_null(), "{platform}: {data}");
        assert_eq!(data["retried"], false, "{platform}: {data}");
        assert!(
            data["readBackMs"]
                .as_f64()
                .is_some_and(|ms| (200.0..600.0).contains(&ms)),
            "{platform}: {data}"
        );
        let texts = sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, input)| matches!(input, Input::Text { .. }))
            .count();
        assert_eq!(texts, 1, "{platform}: the text went in once");
    }
}

/// The placeholder app on a fake Simulator, showing `board`, its fields
/// taking text as `typing` says, and the inputs it is sent.
fn typed_board(board: &str, typing: Typing) -> (Attached, Sent) {
    let driver = FakeDriver::parse("ios").unwrap().with_typing(typing);
    recorded(
        &driver,
        PLACEHOLDER,
        &[&format!("PLACEHOLDER_SCREEN={board}")],
    )
}

/// Design D39 (task 3.3; section 4 of the masked listings): on the code
/// step's first visit the code field is a labelled node without traits
/// whose accessible name spells the digits it holds, neither a value nor
/// anything below it, so every fill of the production-app run answered
/// `verified: false`, `no_value_to_read`, and a wrong code went
/// unreported. The read-back takes the field's name when it changed
/// with the entry: the code is verified through it, and a field that
/// keeps four of the six digits fails with `text_mismatch` naming what
/// it holds after the retry. A name that did not change is a label and
/// is not compared: the form's secret field, whose name stays, is
/// unverified as before.
#[test]
fn a_fill_of_a_code_into_a_field_whose_name_spells_it_is_verified_through_the_name() {
    let (mut target, _) = typed_board("code", Typing::Keys);
    let success = fill_in(&mut target, "#placeholder-id-3", "123456").unwrap();
    let data = &success.data;
    assert_eq!(data["verified"], "text", "{data}: {:?}", success.warning);
    assert_eq!(data["readFrom"], "name", "{data}");
    assert_eq!(data["retried"], false, "{data}");

    let (mut short, _) = typed_board("code", Typing::Max(4));
    let failure = fill_in(&mut short, "#placeholder-id-3", "123456").unwrap_err();
    assert_eq!(failure.code, TEXT_MISMATCH, "{}", failure.message);
    assert!(
        failure.message.contains("1 2 3 4") && failure.message.contains("\"123456\""),
        "the message names both: {}",
        failure.message
    );

    let driver = FakeDriver::parse("ios").unwrap().with_typing(Typing::Keys);
    let (mut form, _) = recorded(&driver, PLACEHOLDER, &[]);
    let success = fill_in(&mut form, "#placeholder-secret", "agent").unwrap();
    assert_eq!(success.data["verified"], false, "{}", success.data);
    assert_eq!(
        success.data["reason"], "no_value_to_read",
        "{}",
        success.data
    );
}

/// Design D43, defect 3 of the third production-app run (task 4.1; task
/// 3.7): the code step's field names its six boxes before its label, a
/// dash for each empty one, "–, –, –, –, –, –, Verification code,
/// required" before the entry and "1, 2, 3, 4, 5, 6, Verification code,
/// required" after, and every fill compared the code with the whole
/// name, typed it, pasted it and failed with `text_mismatch`, the code
/// right every time. The read-back compares the part of the name the
/// entry changed, its separators left out: the code is verified through
/// the name, typed once; a field that keeps four of the six digits fails
/// naming the part that changed, not the label; and one that shows a
/// bullet for each digit, which tells only the code's length, fails
/// naming that length, keeping the code out of the message.
#[test]
fn a_fill_of_a_code_into_a_field_named_by_its_boxes_compares_what_the_entry_changed() {
    let (mut target, sent) = typed_board("code-named", Typing::Keys);
    let success = fill_in(&mut target, "#placeholder-id-3", "123456").unwrap();
    let data = &success.data;
    assert_eq!(data["verified"], "text", "{data}: {:?}", success.warning);
    assert_eq!(data["readFrom"], "name", "{data}");
    assert_eq!(data["retried"], false, "{data}");
    let texts = sent
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, input)| matches!(input, Input::Text { .. }))
        .count();
    assert_eq!(texts, 1, "the code went in once");

    let (mut short, _) = typed_board("code-named", Typing::Max(4));
    let failure = fill_in(&mut short, "#placeholder-id-3", "123456").unwrap_err();
    assert_eq!(failure.code, TEXT_MISMATCH, "{}", failure.message);
    assert!(
        failure
            .message
            .contains("holds \"1, 2, 3, 4\" where fill entered \"123456\""),
        "the message names the part that changed: {}",
        failure.message
    );
    assert_eq!(failure.data.unwrap_or_default()["value"], "1, 2, 3, 4");

    let (mut masked, _) = typed_board("code-masked", Typing::Keys);
    let failure = fill_in(&mut masked, "#placeholder-id-3", "123456").unwrap_err();
    assert_eq!(failure.code, TEXT_MISMATCH, "{}", failure.message);
    assert!(
        failure
            .message
            .contains("holds 6 masked characters where fill entered 6 characters"),
        "{}",
        failure.message
    );
    assert!(!failure.message.contains("123456"), "{}", failure.message);
}

/// The fixture's list on a fake Simulator scrolled to its end, row 200
/// at its bottom and rows 1 to 186 above the screen, which the tree
/// still holds.
fn list_at_its_end() -> Attached {
    let driver = FakeDriver::parse("ios").unwrap();
    let (mut target, _) = recorded(&driver, FIXTURE, &["FIXTURE_INITIAL_TAB=list"]);
    let reply = scroll_with(
        &mut target,
        json!({"direction": "down", "amount": 600, "until": "#row-200"}),
    );
    reply.unwrap_or_else(|failure| panic!("the list scrolls to its end: {failure:?}"));
    target
}

/// A query: `get` of `what` of `aimed` or a `wait` for it in `state`,
/// waiting at most `timeout` ms.
fn query(target: &mut Attached, action: &str, what: &str, aimed: &str, timeout: u64) -> Outcome {
    let line = match action {
        "get" => json!({"action": "get", "what": what, "target": aimed, "timeout": timeout}),
        _ => json!({"action": "wait", "state": what, "target": aimed, "timeout": timeout}),
    };
    let line = line.to_string();
    match action {
        "get" => super::super::run_on(target, "default", &request(&line)),
        _ => super::super::run_on(target, "default", &request(&line)),
    }
}

/// Design D8 of pass-4-fixes, scenario "A city beside its airport": on
/// the fourth pass `wait --text Lisbon` resolved on "Lisbon Airport
/// (LIS)", listed above a suggestion named "Lisbon". On the placeholder
/// app's places board the wait names "Lisbon", and so does a click by
/// the text, which resolves its selector the same way; a text no element
/// holds alone still resolves on the first element that contains it.
#[test]
fn a_text_wait_prefers_the_element_whose_text_is_the_whole_text() {
    for platform in ["android", "ios"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, _) = recorded(&driver, PLACEHOLDER, &["PLACEHOLDER_SCREEN=places"]);
        let wait = |target: &mut Attached, text: &str| {
            let line = json!({"action": "wait", "text": text, "timeout": 2000}).to_string();
            super::super::run_on(target, "default", &request(&line))
                .unwrap_or_else(|failure| panic!("{platform}: wait {text}: {failure:?}"))
                .data
        };
        let city = wait(&mut target, "Lisbon");
        assert_eq!(city["element"]["name"], "Lisbon", "{platform}: {city}");
        assert_eq!(
            city["element"]["id"], "placeholder-id-2",
            "{platform}: {city}"
        );
        let airport = wait(&mut target, "Airport");
        assert_eq!(
            airport["element"]["name"], "Lisbon Airport (LIS)",
            "{platform}: {airport}"
        );
        click_on(&mut target, "text=Lisbon")
            .unwrap_or_else(|failure| panic!("{platform}: {failure:?}"));
        assert_eq!(
            text_of(&mut target, "#placeholder-status"),
            "Tapped placeholder-id-2",
            "{platform}: the click went to the city"
        );
    }
}

/// Design D6 of pass-4-fixes, scenario "An alert dismissed": on CI's
/// iOS 27.0 Simulator, right after a click on "Don't Allow" closed
/// Calendar's location alert, `snapshot -i` listed SpringBoard holding
/// nothing, the alert gone and the app not yet active again, and the
/// screen only after a settle; the fourth pass met the same on Photos,
/// its settle a turn later saying nothing changed. The fixture's System
/// tab brings its location prompt up over the tab, which a fake
/// Simulator gives as SpringBoard's, holding nothing for a while once a
/// tap answered it; the interactive listing right after the click on
/// its refusal lists the tab, the app in front, and a settle right after
/// names the change, on both platforms.
#[test]
fn the_listing_right_after_a_system_alert_closes_lists_the_screen_and_a_settle_names_the_change() {
    for (platform, option) in [
        ("ios", "FIXTURE_INITIAL_TAB=system"),
        ("android", "initial_tab=system"),
    ] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, _) = recorded(&driver, FIXTURE, &[option]);
        let run = |target: &mut Attached, line: Value| {
            super::super::run_on(target, "default", &request(&line.to_string()))
                .unwrap_or_else(|failure| panic!("{platform}: {line}: {failure:?}"))
                .into_data()
        };
        run(
            &mut target,
            json!({"action": "click", "target": "#system-permission"}),
        );
        let prompt = run(
            &mut target,
            json!({"action": "snapshot", "interactive": true}),
        );
        let listed = prompt["snapshot"].as_str().unwrap_or_default();
        assert!(
            listed.contains("id=permission-deny"),
            "{platform}: {listed}"
        );
        run(
            &mut target,
            json!({"action": "click", "target": "#permission-deny"}),
        );
        let right_after = run(
            &mut target,
            json!({"action": "snapshot", "interactive": true}),
        );
        let listed = right_after["snapshot"].as_str().unwrap_or_default();
        assert_eq!(right_after["origin"], FIXTURE, "{platform}: {listed}");
        assert!(
            listed.contains("id=system-permission") && listed.contains("id=tab-login"),
            "{platform}: right after the alert closed: {listed}"
        );
        let settled = run(&mut target, json!({"action": "wait", "settle": true}));
        assert_ne!(settled["endedBy"], "none", "{platform}: {settled}");
        // A settle straight after the click waits for the app too.
        let open = json!({"action": "open", "app": FIXTURE, "env": [option], "relaunch": true});
        run(&mut target, open);
        run(
            &mut target,
            json!({"action": "click", "target": "#system-permission"}),
        );
        run(
            &mut target,
            json!({"action": "click", "target": "#permission-deny"}),
        );
        let settled = run(&mut target, json!({"action": "wait", "settle": true}));
        // On iOS the app comes back during the settle, a change of the
        // tree it counts; on Android its window never left.
        let returned = platform == "android" || settled["treeChanges"].as_u64() > Some(0);
        assert!(
            returned && settled["endedBy"] != "none",
            "{platform}: {settled}"
        );
        let after = run(
            &mut target,
            json!({"action": "snapshot", "interactive": true}),
        );
        assert_eq!(
            after["origin"], FIXTURE,
            "{platform}: {}",
            after["snapshot"]
        );
    }
}

/// Design D51, N10 of the fourth production-app run (task 5.4; task 4.7):
/// on the feed scrolled to its end `get box` on an identifier and on a
/// text of rows scrolled above failed `element_not_found` after the
/// full 10 s, while the hint counted the rows above, which the tree
/// held: a selector waited for an element on screen. `get` and a `wait`
/// for presence resolve any element the replica holds, in view or not,
/// at once, and say whether it is in view.
#[test]
fn get_and_a_wait_for_presence_resolve_a_row_scrolled_above_at_once_and_say_it_is_out_of_view() {
    let mut target = list_at_its_end();
    for aimed in ["#row-3", "text==Row 3"] {
        let started = Instant::now();
        let reply = query(&mut target, "get", "box", aimed, 2000);
        let data = reply
            .unwrap_or_else(|failure| panic!("{aimed}: {failure:?}"))
            .data;
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "{aimed}: at once, not after {:?}",
            started.elapsed()
        );
        assert_eq!(data["inView"], false, "{aimed}: {data}");
        assert!(
            data["y"].as_f64().is_some_and(|y| y < 0.0),
            "{aimed}: above the screen: {data}"
        );
        assert_eq!(data["height"], 48.0, "{aimed}: {data}");
    }
    let text = query(&mut target, "get", "text", "#row-3", 2000)
        .unwrap()
        .data;
    assert_eq!(
        (&text["text"], &text["inView"]),
        (&json!("Row 3"), &json!(false))
    );
    let shown = query(&mut target, "get", "box", "#row-199", 2000)
        .unwrap()
        .data;
    assert_eq!(shown["inView"], true, "{shown}");

    let started = Instant::now();
    let waited = query(&mut target, "wait", "attached", "#row-3", 2000)
        .unwrap_or_else(|failure| panic!("{failure:?}"))
        .data;
    assert!(started.elapsed() < Duration::from_millis(500), "{waited}");
    assert_eq!(waited["element"]["id"], "row-3", "{waited}");
    assert_eq!(waited["inView"], false, "{waited}");
}

/// Design D51 (task 5.4): a wait for an element in view still waits for
/// one in view, and only an element the tree does not hold, as a row
/// once a row's detail has replaced the list, fails `element_not_found`
/// naming what the screen lists.
#[test]
fn only_an_element_the_tree_does_not_hold_is_not_found_and_a_wait_for_one_in_view_still_waits() {
    let mut target = list_at_its_end();
    let failure = query(&mut target, "wait", "visible", "#row-3", 300).unwrap_err();
    assert_eq!(failure.code, "wait_timeout", "{}", failure.message);

    click_on(&mut target, "#row-200").unwrap();
    let failure = query(&mut target, "get", "box", "#row-3", 300).unwrap_err();
    assert_eq!(failure.code, "element_not_found", "{}", failure.message);
    assert!(
        failure.message.contains("the screen shows")
            && failure
                .message
                .contains("- button \"Back\" [id=detail-back"),
        "names what is listed: {}",
        failure.message
    );
}

/// The times the texts among `sent` went out, in order.
fn text_times(sent: &Sent) -> Vec<Instant> {
    sent.lock()
        .unwrap()
        .iter()
        .filter(|(_, input)| matches!(input, Input::Text { .. }))
        .map(|(at, _)| *at)
        .collect()
}

/// Design D49, N8 of the fourth production-app run (task 5.2; task 4.7): a
/// refill of the code the code step's field already holds answered
/// `verified: false`, `no_value_to_read`, the field's name spelling the
/// same digits before the entry and after it. A fill typed as keys into
/// a field whose name spells the text already empties the field first,
/// waits for the replica to show it emptied, and compares the name the
/// entry leaves with the name of the emptied field: the code is
/// verified through the name, typed once, into the field the emptying
/// gave the focus.
#[test]
fn a_refill_of_the_code_a_field_holds_empties_it_first_and_is_verified_through_the_name() {
    for (board, targeted) in [("code-named", true), ("code-bare", false)] {
        let (mut target, sent) = typed_board(board, Typing::Keys);
        fill_in(&mut target, "#placeholder-id-3", "123456").unwrap();
        sent.lock().unwrap().clear();
        let reply = fill_in(&mut target, "#placeholder-id-3", "123456");
        let success = reply.unwrap_or_else(|failure| panic!("{board}: {failure:?}"));
        let data = &success.data;
        assert_eq!(
            data["verified"], "text",
            "{board}: {data}: {:?}",
            success.warning
        );
        assert_eq!(data["readFrom"], "name", "{board}: {data}");
        assert_eq!(data["retried"], false, "{board}: {data}");
        let entered = texts(&sent);
        assert_eq!(
            entered.len(),
            2,
            "{board}: emptied, then typed: {entered:?}"
        );
        assert_eq!(entered[0].0, "", "{board}: {entered:?}");
        assert_eq!(entered[0].1.is_some(), targeted, "{board}: {entered:?}");
        assert_eq!(entered[1], ("123456".to_owned(), None), "{board}");
    }
}

/// Design D56, N14 of the sixth production-app run (task 7.2; task 6.5):
/// with the keyboard up and the hardware keyboard disconnected, a refill
/// of the code the code step's field held on its second visit read back
/// a value, "4", rather than the field's name and failed `text_mismatch`
/// after typing and pasting, where with the hardware keyboard connected
/// the same refill verified through the name: the field's node shows a
/// value, a single box's placeholder or the last digit an emptying left,
/// which the read-back took for what the field holds. A value that did
/// not change with the entry, or that is shorter than the entry or
/// spells nothing but placeholders, is not what the field holds: a first
/// fill and a refill of the code verify through the name in both
/// keyboard states, the refill emptying the field and typing the code
/// once each, and the field holds the code.
#[test]
fn a_code_field_showing_a_placeholder_value_is_read_back_through_its_name_in_both_keyboard_states()
{
    for slide in [Slide::AtOnce, Slide::Hidden] {
        let driver = FakeDriver::parse("ios")
            .unwrap()
            .with_typing(Typing::Keys)
            .with_slide(slide);
        let (mut target, sent) =
            recorded(&driver, PLACEHOLDER, &["PLACEHOLDER_SCREEN=code-valued"]);
        let first = fill_in(&mut target, "#placeholder-id-3", "123456")
            .unwrap_or_else(|failure| panic!("{slide:?}: the first fill: {failure:?}"));
        assert_eq!(first.data["readFrom"], "name", "{slide:?}: {}", first.data);
        sent.lock().unwrap().clear();
        let refill = fill_in(&mut target, "#placeholder-id-3", "123456")
            .unwrap_or_else(|failure| panic!("{slide:?}: the refill: {failure:?}"));
        let data = &refill.data;
        assert_eq!(data["verified"], "text", "{slide:?}: {data}");
        assert_eq!(data["readFrom"], "name", "{slide:?}: {data}");
        assert_eq!(data["retried"], false, "{slide:?}: {data}");
        let entered = texts(&sent);
        assert_eq!(
            entered,
            [(String::new(), None), ("123456".to_owned(), None)],
            "{slide:?}: emptied, then typed"
        );
        let listing = target.mirror.snapshot(&SnapshotOptions::full()).unwrap();
        assert_eq!(
            listing.by_identifier("placeholder-id-3").unwrap().name,
            "1, 2, 3, 4, 5, 6, Verification code, required",
            "{slide:?}: the field holds the code"
        );
    }
}

/// Design D56 (task 7.2): the own value of a field that is not a text
/// field shows the entry only when it changed with it and is no
/// placeholder: one as long as the entry at least, more than an empty
/// box's dash or a separator, and other than the value the reading the
/// read-back compares with held; a field's mask characters, one for
/// each of the entry's, count, as a masked value is compared by its
/// length.
#[test]
fn a_value_shows_the_entry_only_when_it_changed_with_it_and_is_no_placeholder() {
    let code = "123456";
    assert!(value_shown("123456", Some(""), code));
    assert!(value_shown("123499", None, code), "a wrong code is read");
    assert!(
        value_shown("\u{2022}".repeat(6).as_str(), Some(""), code),
        "a mask for each digit"
    );
    assert!(!value_shown("4", Some("4"), code), "the run's value");
    assert!(!value_shown("\u{2013}", Some("\u{2013}"), code));
    assert!(!value_shown("6", Some("\u{2013}"), code), "shorter");
    assert!(!value_shown("\u{2013}", None, code), "a placeholder");
    assert!(!value_shown("------", Some(""), code), "dashes alone");
    assert!(!value_shown("123456", Some("123456"), code), "unchanged");
    assert!(!value_shown("", None, code));
}

/// Design D49 (task 5.2): every fill typed as keys into a field that
/// holds text empties it first, as task 4.5 did for keys whose first
/// letter is a capital: the empty entry selects what the field holds and
/// deletes it, and the keys go out once a read shows the field empty, a
/// change that shows a latency after its cause, into the field the
/// emptying gave the focus. A field that holds nothing gets its text
/// once, and so does one a paste fills, as a text too long to type is.
#[test]
fn a_keyed_fill_into_a_field_holding_text_empties_it_and_types_once_it_reads_empty() {
    let latency = Duration::from_millis(60);
    let driver = FakeDriver::parse("ios")
        .unwrap()
        .with_typing(Typing::Keys)
        .with_latency(latency);
    let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
    let first = fill_in(&mut target, "#login-username", "agent").unwrap();
    assert_eq!(first.data["verified"], "text", "{}", first.data);
    let entered = texts(&sent);
    assert_eq!(
        entered.len(),
        1,
        "an empty field gets its text once: {entered:?}"
    );
    assert_eq!(entered[0].0, "agent");

    sent.lock().unwrap().clear();
    let second = fill_in(&mut target, "#login-username", "smith").unwrap();
    assert_eq!(second.data["verified"], "text", "{}", second.data);
    assert_eq!(second.data["readFrom"], "value", "{}", second.data);
    assert_eq!(second.data["retried"], false, "{}", second.data);
    let entered = texts(&sent);
    assert_eq!(entered.len(), 2, "emptied, then typed: {entered:?}");
    assert!(
        entered[0].0.is_empty() && entered[0].1.is_some(),
        "{entered:?}"
    );
    assert_eq!(entered[1], ("smith".to_owned(), None));
    let times = text_times(&sent);
    assert!(
        times[1].duration_since(times[0]) >= latency,
        "the keys wait for the field to read empty: {:?}",
        times[1].duration_since(times[0])
    );
    assert_eq!(held(&mut target, "#login-username"), "smith");

    sent.lock().unwrap().clear();
    let long = "a".repeat(40);
    let pasted = fill_in(&mut target, "#login-username", &long).unwrap();
    assert_eq!(pasted.data["method"], "direct", "{}", pasted.data);
    assert_eq!(texts(&sent).len(), 1, "a paste keeps its path");
}

/// Design D39, N1 of the production-app run (task 3.3; section 4 of the
/// masked listings): on the code step's second visit the code field's
/// identifier named a labelled node holding a field without an area,
/// which got no ref, and `fill` and `type` by the identifier failed
/// with `invalid_argument`, while a click on it and a `type` worked. An
/// identifier that names a node taking no text and holding exactly one
/// field targets that field, which the reply names; a node holding no
/// field, or two, still fails with `invalid_argument`.
#[test]
fn fill_and_type_by_the_identifier_of_a_fields_wrapper_go_into_the_field() {
    let (mut target, _) = typed_board("code-again", Typing::Keys);
    let success = fill_in(&mut target, "#placeholder-id-3", "123456").unwrap();
    let data = &success.data;
    assert_eq!(data["verified"], "text", "{data}: {:?}", success.warning);
    assert_eq!(data["readFrom"], "value", "{data}");
    let warning = success.warning.unwrap_or_default();
    assert!(
        warning.contains("#placeholder-id-3") && warning.contains("textbox"),
        "the reply names the field: {warning}"
    );

    let (mut typing, _) = typed_board("code-again", Typing::Keys);
    let type_in = json!({"action": "type", "target": "#placeholder-id-3", "text": "42"});
    let typed =
        super::super::run_on(&mut typing, "default", &request(&type_in.to_string())).unwrap();
    assert!(typed.warning.unwrap_or_default().contains("textbox"));
    assert!(
        text_of(&mut typing, "#placeholder-id-3")
            .as_str()
            .is_some_and(|name| name.ends_with("4 2")),
        "the field took the keys"
    );

    for wrapper in ["#placeholder-id-4", "#placeholder-id-5"] {
        let failure = fill_in(&mut target, wrapper, "1").unwrap_err();
        assert_eq!(
            failure.code, "invalid_argument",
            "{wrapper}: {}",
            failure.message
        );
    }
}

/// The texts among `sent`, with the node each was aimed at.
fn texts(sent: &Sent) -> Vec<(String, Option<mirror::backend::NodeHandle>)> {
    sent.lock()
        .unwrap()
        .iter()
        .filter_map(|(_, input)| match input {
            Input::Text { text, node, .. } => Some((text.clone(), *node)),
            _ => None,
        })
        .collect()
}

/// Design D44, N1 of the third production-app run (task 4.2; task 3.7): on
/// the code step's second visit the code field is a node with its
/// identifier and nothing listed below it, the app's input not in the
/// tree, so no field lies inside it for D39's rule and it gets no ref,
/// and `fill` and `type` by the identifier failed with
/// `invalid_argument`, while a click on it raised the keyboard and a
/// `type` without a target landed the code. An identifier on such a node
/// taps it, and once the keyboard is up the text goes to the input in
/// focus, untargeted: the fill reads the code back through the node's
/// name, and the reply names the node and says the keyboard carried the
/// text.
#[test]
fn fill_and_type_by_the_identifier_of_a_node_that_raises_the_keyboard_go_to_the_input_it_focuses() {
    let (mut target, sent) = typed_board("code-bare", Typing::Keys);
    let reply = fill_in(&mut target, "#placeholder-id-3", "123456");
    let success = reply.unwrap_or_else(|failure| panic!("{failure:?}"));
    let data = &success.data;
    assert_eq!(data["verified"], "text", "{data}: {:?}", success.warning);
    assert_eq!(data["readFrom"], "name", "{data}");
    let warning = success.warning.clone().unwrap_or_default();
    assert!(
        warning.contains("#placeholder-id-3") && warning.contains("keyboard"),
        "the reply names the node and the keyboard: {warning}"
    );
    assert_eq!(taps(&sent).len(), 1, "{:?}", taps(&sent));
    assert_eq!(
        texts(&sent),
        [("123456".to_owned(), None)],
        "the code went in once, to the input in focus"
    );
    assert_eq!(
        text_of(&mut target, "#placeholder-id-3"),
        "1, 2, 3, 4, 5, 6, Verification code, required"
    );

    let (mut typing, sent) = typed_board("code-bare", Typing::Keys);
    let type_in = json!({"action": "type", "target": "#placeholder-id-3", "text": "42"});
    let typed = super::super::run_on(&mut typing, "default", &request(&type_in.to_string()))
        .unwrap_or_else(|failure| panic!("{failure:?}"));
    assert!(
        typed.warning.unwrap_or_default().contains("keyboard"),
        "{}",
        typed.data
    );
    assert_eq!(texts(&sent), [("42".to_owned(), None)]);
    assert!(
        text_of(&mut typing, "#placeholder-id-3")
            .as_str()
            .is_some_and(|name| name.starts_with("4, 2, \u{2013}")),
        "the input took the keys"
    );
}

/// Design D52 and D44, N11's knock-on on N1 (task 6.1; task 5.6): with
/// a hardware keyboard connected, a tap on the code step's node holding
/// no field gives the app's input the focus and brings up the
/// keyboard's window drawing nothing, its keys below the screen, and
/// `fill` and `type` by its identifier failed with `invalid_argument`,
/// "no keyboard came up within 1000 ms of a tap on it". The window that
/// came up tells that an input took the focus: the code goes in at once
/// and reads back through the node's name.
#[test]
fn fill_by_the_identifier_of_a_node_that_brings_up_a_keyboard_drawing_nothing_types_at_once() {
    let driver = FakeDriver::parse("ios")
        .unwrap()
        .with_typing(Typing::Keys)
        .with_slide(Slide::Hidden);
    let (mut target, sent) = recorded(&driver, PLACEHOLDER, &["PLACEHOLDER_SCREEN=code-bare"]);
    let reply = fill_in(&mut target, "#placeholder-id-3", "123456");
    let success = reply.unwrap_or_else(|failure| panic!("{failure:?}"));
    let data = &success.data;
    assert_eq!(data["verified"], "text", "{data}: {:?}", success.warning);
    assert_eq!(data["readFrom"], "name", "{data}");
    assert_eq!(texts(&sent), [("123456".to_owned(), None)]);
    let waited = text_after_tap(&sent).expect("fill taps the node, then types");
    assert!(waited < Duration::from_millis(300), "{waited:?}");
}

/// Design D44: an identifier on a node that takes no text, holds no
/// field and raises no keyboard when tapped still fails with
/// `invalid_argument`, once the keyboard has had its second to come, and
/// nothing is typed; and D39's rule comes first: an identifier on a node
/// holding one field still fills that field.
#[test]
fn an_identifier_on_a_node_whose_tap_raises_no_keyboard_still_takes_no_text() {
    let (mut target, sent) = typed_board("code-again", Typing::Keys);
    let started = Instant::now();
    let failure = fill_in(&mut target, "#placeholder-id-4", "1").unwrap_err();
    let waited = started.elapsed();
    assert_eq!(failure.code, "invalid_argument", "{}", failure.message);
    assert!(waited >= KEYBOARD_WAIT, "{waited:?}");
    assert_eq!(taps(&sent).len(), 1, "{:?}", taps(&sent));
    assert!(texts(&sent).is_empty(), "{:?}", texts(&sent));

    let success = fill_in(&mut target, "#placeholder-id-3", "123456").unwrap();
    assert_eq!(success.data["readFrom"], "value", "{}", success.data);
    let warning = success.warning.unwrap_or_default();
    assert!(warning.contains("textbox"), "{warning}");
    assert!(!warning.contains("keyboard"), "{warning}");
}

/// Design D39, N2 of the production-app run (task 3.3; section 7 of the
/// masked listings): on the paste sheet a fill by the ref of the title
/// field, whose view gains a counter when the field takes the focus and
/// whose name changes once it holds text, failed with `stale_ref`
/// before anything was typed. The field keeps its ref across both, and
/// the fill by it reads the field back.
#[test]
fn a_fill_by_ref_of_a_field_whose_label_changes_reads_it_back() {
    let (mut target, _) = typed_board("sheet", Typing::Keys);
    let field = ref_named(&mut target, "placeholder-textbox-1");
    let success = fill_in(&mut target, &field, "placeholder-value").unwrap();
    let data = &success.data;
    assert_eq!(data["verified"], "text", "{data}: {:?}", success.warning);
    assert_eq!(data["readFrom"], "value", "{data}");
    assert_eq!(data["ref"], field, "{data}");
    assert_eq!(
        held(&mut target, &field),
        "placeholder-value",
        "the field holds the text under its new name"
    );
}

/// Design D33: `text_mismatch` stays for a field that reads back other
/// text after the text went in again in one piece, and names both the
/// text entered and what the field holds, read from its value or through
/// its boxes.
#[test]
fn a_fill_whose_field_reads_back_other_text_after_the_retry_fails_naming_both() {
    let driver = FakeDriver::parse("ios")
        .unwrap()
        .with_typing(Typing::Max(4));
    for (app, field, text, holds) in [
        (FIXTURE, "#login-username", "nobel", "nobe"),
        (PLACEHOLDER, "#placeholder-code", "123456", "1234"),
    ] {
        let (mut target, _) = recorded(&driver, app, &[]);
        let failure = fill_in(&mut target, field, text).unwrap_err();
        assert_eq!(failure.code, TEXT_MISMATCH, "{field}: {}", failure.message);
        assert!(
            failure.message.contains(&format!("holds \"{holds}\""))
                && failure.message.contains(&format!("\"{text}\"")),
            "{field}: the message names both: {}",
            failure.message
        );
        assert_eq!(failure.data.unwrap_or_default()["value"], holds, "{field}");
    }
}

/// A 20-character text that starts with a lower-case letter, as the
/// keys the production-app smoke test lost the first of.
const TWENTY: &str = "placeholder-entry-20";

/// A fake target of `platform` whose keyboard comes up as `slide` says
/// and whose fields take text as `typing` says, with the fixture app open
/// on its Login tab, and the inputs it is sent.
fn sliding(platform: &str, slide: Slide, typing: Typing) -> (Attached, Sent) {
    let driver = FakeDriver::parse(platform)
        .unwrap()
        .with_slide(slide)
        .with_typing(typing);
    recorded(&driver, FIXTURE, &[])
}

/// How long after the first tap among `sent` the first text went out.
fn text_after_tap(sent: &Sent) -> Option<Duration> {
    let sent = sent.lock().unwrap();
    let tap = sent
        .iter()
        .find(|(_, input)| matches!(input, Input::Tap { .. }))?
        .0;
    let text = sent
        .iter()
        .find(|(_, input)| matches!(input, Input::Text { .. }))?
        .0;
    text.checked_duration_since(tap)
}

/// Design D57 (task 7.3; task 6.5, N11): with the hardware keyboard
/// connected the sixth production-app run's code fill took a second longer
/// than with the software keyboard, 3.2 to 3.3 s against 2.3 to 2.6: a
/// number pad brings up no keyboard window under a hardware keyboard, so
/// the keyboard wait ran out. A session that has seen a keyboard window
/// drawing no keys ends its keyboard waits at the field's focus, until
/// it sees a keyboard with keys again: a fresh session's code fill waits
/// as before, and after a fill of a text field brought up a keyboard
/// window drawing nothing, the code fill types at once after its tap,
/// the code read back through the field's name.
#[test]
fn after_a_keyboard_drawing_no_keys_the_keyboard_waits_end_at_the_focus() {
    let driver = FakeDriver::parse("ios")
        .unwrap()
        .with_typing(Typing::Keys)
        .with_slide(Slide::HiddenPad);
    let (mut target, sent) = recorded(&driver, PLACEHOLDER, &["PLACEHOLDER_SCREEN=code-named"]);
    let board = |target: &mut Attached, board: &str| {
        let env = [format!("PLACEHOLDER_SCREEN={board}")];
        let open = json!({"action": "open", "app": PLACEHOLDER, "relaunch": true, "env": env});
        super::super::run_on(target, "default", &request(&open.to_string())).unwrap();
    };
    let fresh = fill_in(&mut target, "#placeholder-id-3", "123456").unwrap();
    assert_eq!(fresh.data["readFrom"], "name", "{}", fresh.data);
    let waited = text_after_tap(&sent).expect("fill taps the field, then types");
    assert!(waited >= KEYBOARD_WAIT, "a fresh session waits: {waited:?}");

    board(&mut target, "list");
    fill_in(&mut target, "#placeholder-id-2", "agent").unwrap();
    board(&mut target, "code-named");
    sent.lock().unwrap().clear();
    let success = fill_in(&mut target, "#placeholder-id-3", "123456").unwrap();
    assert_eq!(success.data["verified"], "text", "{}", success.data);
    assert_eq!(success.data["readFrom"], "name", "{}", success.data);
    let waited = text_after_tap(&sent).expect("fill taps the field, then types");
    assert!(
        waited < Duration::from_millis(300),
        "the keys go once the tap is read: {waited:?}"
    );
}

/// Design D57 (task 7.3): the keyboard waits end at the focus only until
/// a keyboard with keys is seen again, as when the Simulator's software
/// keyboard comes back: a fill that brings up a keyboard with its keys
/// puts the waits back as a fresh session has them.
#[test]
fn a_keyboard_with_keys_seen_again_puts_the_keyboard_waits_back() {
    let driver = FakeDriver::parse("ios")
        .unwrap()
        .with_typing(Typing::Keys)
        .with_slide(Slide::AtOnce);
    let (mut target, _) = recorded(&driver, FIXTURE, &[]);
    target.keys_hidden_seen = true;
    fill_in(&mut target, "#login-username", "agent").unwrap();
    assert!(!target.keys_hidden_seen);
}

/// Design D34: in the production-app smoke test the first keys typed into
/// a just-focused field were lost in 3 of 8 runs while the Simulator's
/// keyboard slid in. On iOS `fill` into a field without the focus, the
/// keyboard down, taps the field, then types once the replica shows the
/// keyboard's window: with a keyboard that comes up 400 ms after the
/// focus, and a field that loses what comes sooner, the keys go out
/// after the keyboard, within a read of it, and land whole at once.
#[test]
fn a_fill_on_ios_types_into_a_field_it_focused_once_the_keyboard_is_up() {
    let slide = Duration::from_millis(400);
    let (mut target, sent) = sliding("ios", Slide::After(slide), Typing::Keys);
    let success = fill_in(&mut target, "#login-username", TWENTY).unwrap();
    let data = &success.data;
    assert_eq!(data["retried"], false, "{data}: {:?}", success.warning);
    assert_eq!(data["method"], "keys", "{data}");
    assert_eq!(data["verified"], "text", "{data}");
    assert_eq!(held(&mut target, "#login-username"), TWENTY);
    let waited = text_after_tap(&sent).expect("fill taps the field, then types");
    assert!(
        waited >= slide && waited < slide + Duration::from_millis(350),
        "{waited:?}"
    );
}

/// Design D34: a paste is Command-V, a key the keyboard takes as it
/// takes the others, so text longer than 32 characters, which the
/// Simulator pastes, waits for the keyboard as typed text does.
#[test]
fn a_fill_on_ios_pastes_into_a_field_it_focused_once_the_keyboard_is_up() {
    let slide = Duration::from_millis(400);
    let (mut target, sent) = sliding("ios", Slide::After(slide), Typing::Keys);
    let long = "abcdefghijklmnopqrstuvwxyz0123456789";
    let success = fill_in(&mut target, "#login-username", long).unwrap();
    let data = &success.data;
    assert_eq!(data["retried"], false, "{data}: {:?}", success.warning);
    assert_eq!(data["method"], "direct", "{data}");
    assert_eq!(held(&mut target, "#login-username"), long);
    let waited = text_after_tap(&sent).expect("fill taps the field, then pastes");
    assert!(waited >= slide, "{waited:?}");
}

/// Design D34: the wait is bounded: a field whose keyboard never comes,
/// as a field with an input view of its own, gets its text 1 s after
/// the tap.
#[test]
fn a_fill_on_ios_waits_at_most_1_s_for_a_keyboard_that_never_comes() {
    let (mut target, sent) = sliding("ios", Slide::Never, Typing::Keys);
    let success = fill_in(&mut target, "#login-username", TWENTY).unwrap();
    assert_eq!(success.data["verified"], "text", "{}", success.data);
    assert_eq!(success.data["retried"], false, "{}", success.data);
    let waited = text_after_tap(&sent).expect("fill taps the field, then types");
    assert!(
        waited >= Duration::from_secs(1) && waited < Duration::from_millis(1300),
        "{waited:?}"
    );
}

/// Design D52, N11 of the fifth production-app run (task 6.1): with a
/// hardware keyboard connected iOS draws no keys, and keeps the
/// keyboard's window, drawing nothing, while a field has the focus. Its
/// keys never show, and `fill` waited out its second before typing,
/// the code fill taking 3.2 to 3.3 s against 2.2 to 2.3 with the
/// software keyboard. The focus tells instead: the keys go out once the
/// field has it, and nothing is listed under the keyboard, so a click on
/// a tab below the field taps it.
#[test]
fn a_fill_on_ios_with_a_hardware_keyboard_types_once_the_field_has_the_focus() {
    let (mut target, sent) = sliding("ios", Slide::Hidden, Typing::Keys);
    let success = fill_in(&mut target, "#login-username", TWENTY).unwrap();
    assert_eq!(success.data["verified"], "text", "{}", success.data);
    assert_eq!(success.data["retried"], false, "{}", success.data);
    assert_eq!(held(&mut target, "#login-username"), TWENTY);
    let waited = text_after_tap(&sent).expect("fill taps the field, then types");
    assert!(waited < Duration::from_millis(300), "{waited:?}");

    let listing = super::super::run_on(
        &mut target,
        "default",
        &request(r#"{"action": "snapshot", "interactive": true}"#),
    )
    .unwrap();
    let text = listing.into_data()["snapshot"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        text.contains("tab-list") && !text.contains("under the keyboard"),
        "{text}"
    );
    sent.lock().unwrap().clear();
    click_on(&mut target, "#tab-list").unwrap_or_else(|failure| panic!("{failure:?}"));
    assert_eq!(taps(&sent).len(), 1, "{:?}", taps(&sent));
}

/// Design D34: a field that has the focus with the keyboard up gets no
/// tap of fill's own and pays no wait.
#[test]
fn a_fill_on_ios_into_a_field_with_the_focus_and_the_keyboard_up_does_not_wait() {
    let slide = Duration::from_millis(600);
    let (mut target, sent) = sliding("ios", Slide::After(slide), Typing::Whole);
    fill_in(&mut target, "#login-username", "agent").unwrap();
    sent.lock().unwrap().clear();
    let started = Instant::now();
    let success = fill_in(&mut target, "#login-username", TWENTY).unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_millis(200), "{took:?}");
    assert!(taps(&sent).is_empty(), "{:?}", taps(&sent));
    assert_eq!(success.data["retried"], false, "{}", success.data);
    assert_eq!(held(&mut target, "#login-username"), TWENTY);
}

#[test]
fn a_fill_switches_focus_even_when_another_field_has_the_keyboard_up() {
    let (mut target, sent) = sliding("ios", Slide::AtOnce, Typing::Keys);
    fill_in(&mut target, "#login-username", "agent").unwrap();
    sent.lock().unwrap().clear();
    fill_in(&mut target, "#login-password", "example").unwrap();
    assert!(
        !taps(&sent).is_empty(),
        "the requested field must be focused"
    );
    assert_eq!(held(&mut target, "#login-username"), "agent");
}

/// Design D34: the wait is iOS's alone: Android's text set types
/// nothing, so `fill` there neither taps first nor waits for a keyboard,
/// even one that comes up 600 ms after the focus.
#[test]
fn a_fill_on_android_neither_taps_first_nor_waits_for_the_keyboard() {
    let slide = Duration::from_millis(600);
    let (mut target, sent) = sliding("android", Slide::After(slide), Typing::Whole);
    let started = Instant::now();
    let success = fill_in(&mut target, "#login-username", TWENTY).unwrap();
    assert!(started.elapsed() < Duration::from_millis(300));
    assert!(taps(&sent).is_empty(), "{:?}", taps(&sent));
    assert_eq!(success.data["method"], "direct", "{}", success.data);
    assert_eq!(success.data["retried"], false, "{}", success.data);
}

/// `type` of `text` into the field `field` names, or without one into
/// the focused field.
fn type_into(target: &mut Attached, field: Option<&str>, text: &str) -> Outcome {
    let mut line = json!({"action": "type", "text": text});
    if let Some(field) = field {
        line["target"] = field.into();
    }
    super::super::run_on(target, "default", &request(&line.to_string()))
}

#[test]
fn verify_each_checks_prefixes_and_never_sends_later_characters_after_a_drop() {
    for (typing, succeeds) in [(Typing::Keys, true), (Typing::Max(3), false)] {
        let (mut target, sent) = sliding("ios", Slide::AtOnce, typing);
        fill_in(&mut target, "#login-username", "0").unwrap();
        sent.lock().unwrap().clear();
        let line = json!({"action":"type", "target":"#login-username", "text":"1234", "verifyEach":true, "delay":1});
        let result = super::super::run_on(&mut target, "default", &request(&line.to_string()));
        if succeeds {
            assert_eq!(result.unwrap().data["verified"], "text");
            assert_eq!(held(&mut target, "#login-username"), "01234");
        } else {
            let failure = result.unwrap_err();
            assert_eq!(failure.code, TEXT_MISMATCH);
            assert_eq!(
                failure.data.as_ref().map(|data| &data["value"]),
                Some(&json!("012")),
                "the failure carries what the field holds: {failure:?}"
            );
            assert_eq!(held(&mut target, "#login-username"), "012");
            let typed: Vec<_> = texts(&sent).into_iter().map(|(text, _)| text).collect();
            assert_eq!(typed, ["1", "2", "3", "3"]);
        }
    }
    let (mut target, sent) = sliding("ios", Slide::AtOnce, Typing::Keys);
    sent.lock().unwrap().clear();
    let result = super::super::run_on(
        &mut target,
        "default",
        &request(r#"{"action":"type","text":"1234","verifyEach":true}"#),
    );
    assert_eq!(result.unwrap_err().code, code::INVALID_ARGUMENT);
    assert!(texts(&sent).is_empty());
}

#[test]
fn delayed_type_sends_each_character_once_and_preserves_the_focused_field() {
    let (mut target, sent) = sliding("ios", Slide::AtOnce, Typing::Keys);
    click_on(&mut target, "#login-username").unwrap();
    sent.lock().unwrap().clear();
    let success = super::super::run_on(
        &mut target,
        "default",
        &request(r##"{"action":"type","target":"#login-username","text":"123456","delay":20}"##),
    )
    .unwrap();
    assert_eq!(success.data["verified"], "text", "{}", success.data);
    assert_eq!(held(&mut target, "#login-username"), "123456");
    let entered = texts(&sent);
    assert_eq!(
        entered.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(),
        ["1", "2", "3", "4", "5", "6"]
    );
    assert!(entered.iter().skip(1).all(|(_, into)| into.is_none()));
    let times = text_times(&sent);
    assert!(
        times
            .windows(2)
            .all(|t| t[1].duration_since(t[0]) >= Duration::from_millis(20))
    );
}

/// Design D3 of real-app-fixes: on the demo pass `type example.com`
/// into Safari's address bar answered `✓ Done` alone. `type` reads back
/// the field it typed into, the focused one when no target names it, as
/// `fill` does, holding typed text 200 ms: the reply carries what the
/// field holds, verified as the text added to what it held, and where
/// the read-back took it from; a secure field reads back by its masked
/// characters.
#[test]
fn type_reads_back_the_field_it_typed_into_the_focused_one_without_a_target() {
    let mut target = login(Typing::Keys);
    click_on(&mut target, "#login-username").unwrap();
    let success = type_into(&mut target, None, "example.com").unwrap();
    let data = &success.data;
    assert_eq!(data["verified"], "text", "{data}: {:?}", success.warning);
    assert_eq!(data["text"], "example.com", "{data}");
    assert_eq!(data["typed"], "example.com", "{data}");
    assert_eq!(data["readFrom"], "value", "{data}");
    assert_eq!(data["reason"], Value::Null, "{data}");
    assert!(
        data["readBackMs"]
            .as_f64()
            .is_some_and(|ms| ms >= millis(READ_BACK_HOLD)),
        "typed text is held as fill holds it: {data}"
    );
    assert_eq!(success.warning, None, "{data}");

    let more = type_into(&mut target, Some("#login-username"), "/path").unwrap();
    assert_eq!(more.data["verified"], "text", "{}", more.data);
    assert_eq!(more.data["text"], "example.com/path", "{}", more.data);
    let secret = type_into(&mut target, Some("#login-password"), "hunter2").unwrap();
    assert_eq!(secret.data["verified"], "length", "{}", secret.data);
    assert_eq!(secret.data["text"], "\u{2022}".repeat(7), "{}", secret.data);
}

/// Design D3 of pass-4-fixes: on the site's recording run `type
/// mobipilot.dev` read the field back as "mobipilot.de" once in
/// five, on a loaded host, while the video showed the whole text in it
/// by the command's end: the last key landed after the read-back's
/// bound, a second after the keys went in. On a fake Simulator whose
/// fields show every key but the last once the keys went in, 60 ms
/// apart, and the last as long after them as they took to type, 1.38 s
/// for these 24 characters, `type` and `fill` read the field until it
/// holds the whole text, within the keys' own time and the read-back's
/// second: `type` verifies it with no warning, and `fill` takes it
/// without entering it again.
#[test]
fn type_and_fill_read_back_the_whole_text_when_the_last_key_lands_after_the_first_read() {
    let mut target = login(Typing::Late);
    click_on(&mut target, "#login-username").unwrap();
    let typed = type_into(&mut target, None, "mobipilot.dev/docs/cli").unwrap();
    let data = &typed.data;
    assert_eq!(data["verified"], "text", "{data}: {:?}", typed.warning);
    assert_eq!(data["text"], "mobipilot.dev/docs/cli", "{data}");
    assert_eq!(typed.warning, None, "{data}");
    let filled = fill_in(&mut target, "#login-username", "mobipilot.dev/docs/api").unwrap();
    let data = &filled.data;
    assert_eq!(data["verified"], "text", "{data}: {:?}", filled.warning);
    assert_eq!(data["method"], "keys", "{data}");
    assert_eq!(data["retried"], false, "{data}: {:?}", filled.warning);
    assert_eq!(filled.warning, None, "{data}");
    assert_eq!(
        held(&mut target, "#login-username"),
        "mobipilot.dev/docs/api"
    );
}

/// Design D3: Safari's address bar took the demo pass's `type
/// example.com` as "exampl", and Safari searched for it. A field that
/// drops keys holds less than `type` typed: the reply says what it
/// holds, unverified, and a warning names it and advises `fill`; the
/// text is typed once, since `type` adds to what a field holds and
/// typing it again would double it. What it holds is the start of the
/// text, so the reply says it is shorter than typed (design D3 of
/// pass-4-fixes), the read-back having read the field to its bound.
#[test]
fn type_into_a_field_that_drops_keys_warns_naming_what_it_holds_and_types_once() {
    let driver = FakeDriver::parse("ios")
        .unwrap()
        .with_typing(Typing::Max(6));
    let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
    click_on(&mut target, "#login-username").unwrap();
    sent.lock().unwrap().clear();
    let success = type_into(&mut target, None, "example.com").unwrap();
    let data = &success.data;
    assert_eq!(data["verified"], false, "{data}");
    assert_eq!(data["reason"], "shorter_than_typed", "{data}");
    assert_eq!(data["text"], "exampl", "{data}");
    assert_eq!(data["readFrom"], "value", "{data}");
    assert!(
        data["readBackMs"]
            .as_f64()
            .is_some_and(|ms| ms >= millis(READ_BACK_MAX)),
        "{data}"
    );
    let warning = success.warning.unwrap_or_default();
    assert!(
        warning.contains("\"exampl\"")
            && warning.contains("\"example.com\"")
            && warning.contains("shorter than typed")
            && warning.contains("fill"),
        "{warning}"
    );
    assert_eq!(
        texts(&sent),
        [("example.com".to_owned(), None)],
        "typed once"
    );
    assert_eq!(held(&mut target, "#login-username"), "exampl");
}

/// Design D3: with no field in the tree holding the focus, as on the
/// code step whose input lies outside the tree, the keys go where the
/// focus is and nothing tells what they did: the reply says the text
/// was not read back, and a warning says no field shows the focus.
#[test]
fn type_with_no_focused_field_in_the_tree_says_it_did_not_read_its_text_back() {
    let (mut target, sent) = typed_board("code-bare", Typing::Keys);
    click_on(&mut target, "#placeholder-id-3").unwrap();
    sent.lock().unwrap().clear();
    let success = type_into(&mut target, None, "42").unwrap();
    let data = &success.data;
    assert_eq!(data["verified"], Value::Null, "{data}");
    assert_eq!(data["text"], Value::Null, "{data}");
    assert_eq!(data["reason"], "no_focused_field", "{data}");
    let warning = success.warning.unwrap_or_default();
    assert!(
        warning.contains("no field") && warning.contains("focus"),
        "{warning}"
    );
    assert_eq!(texts(&sent), [("42".to_owned(), None)]);
}

/// The taps among `sent`: where each went and how long it held.
fn presses(sent: &Sent) -> Vec<(Point, Option<Duration>)> {
    sent.lock()
        .unwrap()
        .iter()
        .filter_map(|(_, input)| match input {
            Input::Tap { at, hold } => Some((*at, *hold)),
            _ => None,
        })
        .collect()
}

/// The settings app on the first target the fake `platform` lists, and
/// the inputs it is sent.
fn settings_on(platform: &str) -> (Attached, Sent) {
    let driver = FakeDriver::parse(platform).unwrap();
    let app = match platform {
        "android" => "com.android.settings",
        _ => "com.apple.Preferences",
    };
    recorded(&driver, app, &[])
}

/// Design D6 of real-app-fixes, spike S14: on the Simulator a plain
/// tap, its up within 0.1 ms of its down, flipped neither Settings' Bold
/// Text switch nor the fixture's Animate toggle, 0 of 10 each, where a
/// 40 ms hold flipped both 10 of 10; and a tap at the centre of
/// Settings' labelled switch, on its label, flipped it at no hold, where
/// one on the control inside it did. A click on a switch there holds 40
/// ms on the control inside a labelled one, whether the switch's
/// identifier, its ref or the control's ref names it, and a hold the
/// click names stands.
#[test]
fn a_click_on_a_simulator_s_switch_holds_40_ms_on_the_control_inside_it() {
    let (mut target, sent) = settings_on("ios");
    // The Wi-Fi switch spans 16 to 386 points across, from 134 to 182
    // down, its control the 63 points at its right end.
    let control = Point::new(354.5, 158.0);
    let held = Some(Duration::from_millis(40));
    click_on(&mut target, "#settings-wifi").unwrap();
    assert_eq!(presses(&sent), [(control, held)]);
    let switch = ref_named(&mut target, "Wi-Fi");
    // The control is the only element without a name.
    let inside = ref_named(&mut target, "");
    for aimed in [switch, inside] {
        sent.lock().unwrap().clear();
        click_on(&mut target, &aimed).unwrap();
        assert_eq!(presses(&sent), [(control, held)], "{aimed}");
    }
    sent.lock().unwrap().clear();
    let longer = json!({"action": "click", "target": "#settings-wifi", "hold": 300});
    super::super::run_on(&mut target, "default", &request(&longer.to_string())).unwrap();
    assert_eq!(
        presses(&sent),
        [(control, Some(Duration::from_millis(300)))]
    );
}

/// Design D6: the hold and the aim are the Simulator's: Android's
/// switches flip on a tap, and a physical iPhone's were not measured, so
/// a click on a switch there taps its centre plainly.
#[test]
fn a_click_on_a_switch_off_the_simulator_taps_its_centre_plainly() {
    for (platform, centre) in [
        ("android", Point::new(204.0, 120.0)),
        ("ios-device", Point::new(201.0, 158.0)),
    ] {
        let (mut target, sent) = settings_on(platform);
        click_on(&mut target, "#settings-wifi").unwrap();
        assert_eq!(presses(&sent), [(centre, None)], "{platform}");
    }
}

/// The listing line that starts `- <prefix>`, its leading spaces aside,
/// in the listing `options` give.
fn listed(target: &mut Attached, interactive: bool, prefix: &str) -> String {
    let line = json!({"action": "snapshot", "interactive": interactive}).to_string();
    let listing = super::super::run_on(target, "default", &request(&line))
        .unwrap()
        .into_data()["snapshot"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    listing
        .lines()
        .map(str::trim_start)
        .find(|line| line.starts_with(&format!("- {prefix}")))
        .unwrap_or_else(|| panic!("no line {prefix} in:\n{listing}"))
        .to_owned()
}

/// Design D6 of real-app-fixes, task 3.3 on the Simulator's Settings:
/// `#ENHANCE_TEXT_LEGIBILITY` named the table cell around Bold Text's
/// labelled switch, which shares the identifier with the switch and the
/// label inside it and comes first in the tree, so the click was a
/// plain tap at the cell's centre, on the label, and flipped nothing in
/// 10; On/Off Labels' named cell shares its identifier with its label
/// and its control. A click on an element that holds a switch sharing
/// its identifier, or that such a switch holds, presses that switch's
/// control held 40 ms, whichever selector named the element, and the
/// switch flips.
#[test]
fn a_click_on_an_element_holding_a_switch_that_shares_its_identifier_presses_its_control() {
    let driver = FakeDriver::parse("ios").unwrap();
    let (mut target, sent) = recorded(&driver, PLACEHOLDER, &["PLACEHOLDER_SCREEN=switches"]);
    let held = Some(Duration::from_millis(40));
    let (first, second) = (Point::new(336.5, 160.0), Point::new(330.5, 319.0));
    let on = |target: &mut Attached, name: &str| {
        listed(target, false, &format!("switch \"{name}\"")).contains("checked=true")
    };
    click_on(&mut target, "#placeholder-id-1").unwrap();
    assert_eq!(presses(&sent), [(first, held)], "the cell");
    assert!(on(&mut target, "placeholder-switch-1"));
    let label = listed(&mut target, true, "button \"placeholder-switch-1\"");
    let start = label.find("ref=e").expect("the label's ref") + 4;
    let digits: String = label[start + 1..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    sent.lock().unwrap().clear();
    click_on(&mut target, &format!("@e{digits}")).unwrap();
    assert_eq!(presses(&sent), [(first, held)], "the label: {label}");
    assert!(!on(&mut target, "placeholder-switch-1"));
    sent.lock().unwrap().clear();
    click_on(&mut target, "#placeholder-id-2").unwrap();
    assert_eq!(presses(&sent), [(second, held)], "the named cell");
    assert!(on(&mut target, "placeholder-switch-2"));
}

/// Task 5.4 of real-app-fixes, on the Simulator's Settings in the second
/// pass on real apps: `get value #ENHANCE_TEXT_LEGIBILITY` read the table
/// cell around Bold Text's labelled switch, which the identifier names
/// first, and answered `no value` with the switch on, while `click` by
/// the same identifier presses the switch's control (design D6); `get
/// text` there read the cell's empty name, and both reads of On/Off
/// Labels' named cell its value, its switch's state as a raw 0. `get
/// value` and `get text` on an element that holds a switch sharing its
/// identifier, or that such a switch holds, read that switch, the one a
/// click on the element finds: the cell by its identifier, the label
/// inside the labelled switch by its ref, and the named cell by its
/// identifier; a switch's state and name are no platform's, so on
/// Android too.
#[test]
fn get_value_and_text_of_an_element_holding_a_switch_that_shares_its_identifier_read_it() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, _) = recorded(&driver, PLACEHOLDER, &["PLACEHOLDER_SCREEN=switches"]);
        let label = listed(&mut target, true, "button \"placeholder-switch-1\"");
        let start = label.find("ref=e").expect("the label's ref") + 4;
        let digits: String = label[start + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let label = format!("@e{digits}");
        let get = |target: &mut Attached, what: &str, aimed: &str| {
            let get = json!({"action": "get", "what": what, "target": aimed});
            super::super::run_on(target, "default", &request(&get.to_string()))
                .unwrap()
                .data
        };
        let rows = [
            ("#placeholder-id-1", "placeholder-switch-1"),
            (label.as_str(), "placeholder-switch-1"),
            ("#placeholder-id-2", "placeholder-switch-2"),
        ];
        for (aimed, name) in rows {
            let read = get(&mut target, "value", aimed);
            let state = (read["value"].clone(), read["checked"].clone());
            assert_eq!(state, (Value::Null, json!(false)), "{platform}: {aimed}");
            let text = get(&mut target, "text", aimed);
            assert_eq!(text["text"], name, "{platform}: {aimed}");
        }
        // Each row's control takes the tap that flips its switch.
        for (x, y) in [(336.5, 160.0), (330.5, 319.0)] {
            let tap = json!({"action": "click", "x": x, "y": y}).to_string();
            super::super::run_on(&mut target, "default", &request(&tap)).unwrap();
        }
        for (aimed, _) in rows {
            let read = get(&mut target, "value", aimed);
            let state = (read["value"].clone(), read["checked"].clone());
            assert_eq!(state, (Value::Null, json!(true)), "{platform}: {aimed}");
        }
    }
}

/// Task 5.5 of real-app-fixes, on the Simulator in the second pass on
/// real apps: a New Event sheet's title field was `@e94` before `fill`
/// typed into it and `@e114` after, with the same identifier, role and
/// bounds and a clear button inside, the app having laid the sheet out
/// again while the text went in, and the fill answered `✓ Done (not
/// read back, typed)` with "left the screen", by its ref and by its
/// identifier. The read-back finds the field again by what identified it
/// before the entry, its identifier and role, else its bounds and role,
/// in the replica as it is: on the placeholder app's rebuilt board,
/// whose fields the app lays out again once they hold text, a fill by
/// the ref of the field without an identifier and one by the other's
/// identifier read their text back, and so does a type into the field
/// in focus.
#[test]
fn fill_and_type_read_back_a_field_whose_node_the_app_replaces_as_the_text_goes_in() {
    let rebuilt = ["PLACEHOLDER_SCREEN=rebuilt"];
    let read_back = |outcome: Outcome, held: &str, platform: &str| {
        let success = outcome.unwrap_or_else(|failure| panic!("{platform}: {failure:?}"));
        let data = &success.data;
        assert_eq!(
            data["verified"], "text",
            "{platform}: {data}: {:?}",
            success.warning
        );
        assert_eq!(data["readFrom"], "value", "{platform}: {data}");
        assert_eq!(success.warning, None, "{platform}: {data}");
        if data.get("typed").is_some() {
            assert_eq!(data["text"], held, "{platform}: {data}");
        }
    };
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, _) = recorded(&driver, PLACEHOLDER, &rebuilt);
        let plain = ref_named(&mut target, "placeholder-textbox-2");
        read_back(fill_in(&mut target, &plain, "later"), "later", platform);
        let filled = fill_in(&mut target, "#placeholder-id-1", "standup");
        read_back(filled, "standup", platform);
        assert_eq!(
            held(&mut target, "#placeholder-id-1"),
            "standup",
            "{platform}"
        );

        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, _) = recorded(&driver, PLACEHOLDER, &rebuilt);
        click_on(&mut target, "#placeholder-id-1").unwrap();
        let typed = type_into(&mut target, None, "standup");
        read_back(typed, "standup", platform);
    }
}

/// Task 5.6 of real-app-fixes, on the Simulator in the second pass on
/// real apps: with a browser's address bar in focus the interactive
/// listing counted the field under the keyboard, and a click on it, the
/// field at (20, 510) 274x48, failed `element_offscreen`, the keyboard
/// said to cover all of it. The reader bounds the keyboard's window by
/// its host, which reached from 498 points down: its first 68 points the
/// place the host keeps for the field's input accessory view, a node
/// holding nothing, which the app draws in its own window, while the
/// keyboard draws from 566. On the placeholder app's accessory board,
/// its field in focus, the interactive listing lists the field and the
/// button beside it while the button under the keys still counts under
/// the keyboard, and a click on the field taps its centre.
#[test]
fn a_field_drawn_where_the_keyboard_keeps_its_accessory_view_s_place_is_listed_and_clicked() {
    let driver = FakeDriver::parse("ios").unwrap();
    let screen = ["PLACEHOLDER_SCREEN=accessory"];
    let (mut target, sent) = recorded(&driver, PLACEHOLDER, &screen);
    click_on(&mut target, "#placeholder-id-1").unwrap();
    let line = json!({"action": "snapshot", "interactive": true}).to_string();
    let listing = super::super::run_on(&mut target, "default", &request(&line))
        .unwrap()
        .into_data()["snapshot"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    for listed in [
        "textbox \"placeholder-textbox-1\"",
        "button \"placeholder-button-2\"",
    ] {
        assert!(listing.contains(listed), "{listed} in:\n{listing}");
    }
    assert!(!listing.contains("placeholder-button-3"), "{listing}");
    assert!(
        listing.contains("(1 more actionable item under the keyboard"),
        "{listing}"
    );
    sent.lock().unwrap().clear();
    click_on(&mut target, "#placeholder-id-1").unwrap();
    assert_eq!(taps(&sent), [Point::new(157.0, 534.0)]);
}

/// `click` at the point `x`, `y`.
fn click_at(target: &mut Attached, x: f64, y: f64) -> Outcome {
    let click = json!({"action": "click", "x": x, "y": y}).to_string();
    super::super::run_on(target, "default", &request(&click))
}

/// Design D1 of action-verdicts: a click's reply names the element its
/// tap landed on as the replica held it at dispatch, by its role and
/// name and by the ref the session's snapshots listed it under, null for
/// a session whose snapshots did not, and warns of nothing when that is
/// the element the click named.
#[test]
fn a_click_names_the_element_its_tap_landed_on_and_the_session_s_ref_for_it() {
    for platform in ["android", "ios"] {
        let mut target = login_on(platform, Typing::Whole, Duration::ZERO);
        let submit = ref_named(&mut target, "Sign in");
        let success = click_on(&mut target, &submit).unwrap();
        assert_eq!(
            success.data["hit"],
            json!({"role": "button", "name": "Sign in", "ref": submit}),
            "{platform}: {}",
            success.data
        );
        assert!(
            success.warning.is_none(),
            "{platform}: {:?}",
            success.warning
        );
        let click = json!({"action": "click", "target": "#login-submit"}).to_string();
        let other = super::super::run_on(&mut target, "other", &request(&click)).unwrap();
        assert_eq!(
            other.data["hit"],
            json!({"role": "button", "name": "Sign in", "ref": null}),
            "{platform}: a session whose snapshots never listed the button: {}",
            other.data
        );
        assert!(other.warning.is_none(), "{platform}: {:?}", other.warning);
    }
}

/// Design D1 of action-verdicts: a click by coordinates names what its
/// tap landed on as a click on an element does: the element under the
/// point, nothing where no element a listing lists lies, and the keyboard
/// where it draws, as the full listing names it.
#[test]
fn a_click_by_coordinates_names_the_element_under_the_point() {
    let mut target = login_on("android", Typing::Whole, Duration::ZERO);
    let submit = ref_named(&mut target, "Sign in");
    let on = click_at(&mut target, 200.0, 256.0).unwrap();
    assert_eq!(
        on.data["hit"],
        json!({"role": "button", "name": "Sign in", "ref": submit}),
        "{}",
        on.data
    );
    assert!(on.warning.is_none(), "{:?}", on.warning);
    let between = click_at(&mut target, 200.0, 84.0).unwrap();
    assert_eq!(between.data["hit"], Value::Null, "{}", between.data);
    click_on(&mut target, "#login-username").unwrap();
    let keys = click_at(&mut target, 200.0, 700.0).unwrap();
    assert_eq!(
        keys.data["hit"],
        json!({"role": "keyboard", "name": "", "ref": null}),
        "{}",
        keys.data
    );
}

/// An input sink that fails with the code in `armed`, once one is set, as
/// a backend whose send broke part-way does.
struct Failing {
    inner: Box<dyn InputSink>,
    armed: Arc<Mutex<Option<&'static str>>>,
}

impl InputSink for Failing {
    fn perform(&mut self, input: &Input) -> Result<InputAck, BackendError> {
        match *self.armed.lock().unwrap() {
            Some(code) => Err(BackendError::new(code, "the send broke")),
            None => self.inner.perform(input),
        }
    }
}

/// `login_on` with a switch that makes every later input fail.
fn failing_input() -> (Attached, Arc<Mutex<Option<&'static str>>>) {
    let driver = FakeDriver::parse("android").unwrap();
    let info = driver.discover().unwrap().remove(0);
    let mut attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
    let armed = Arc::new(Mutex::new(None));
    attachment.backend.input = Box::new(Failing {
        inner: attachment.backend.input,
        armed: Arc::clone(&armed),
    });
    let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
    let open = json!({"action": "open", "app": FIXTURE}).to_string();
    super::super::run_on(&mut target, "default", &request(&open)).unwrap();
    (target, armed)
}

/// A1: a failure from the backend's send, after it began, says the input
/// may have gone in; a refusal before any send still says it did not.
#[test]
fn a_failure_of_the_send_itself_says_dispatched_unknown() {
    let (mut target, armed) = failing_input();
    for code in ["disconnected", "deadline_exceeded"] {
        *armed.lock().unwrap() = Some(code);
        let failure = click_at(&mut target, 200.0, 84.0).expect_err("the send fails");
        assert_eq!(failure.code, code);
        assert_eq!(
            failure.data.as_ref().unwrap()["dispatched"],
            "unknown",
            "{code}"
        );
    }
    let failure = click_on(&mut target, "#no-such-element").expect_err("no such element");
    assert_eq!(
        failure.data.as_ref().unwrap()["dispatched"],
        "no",
        "{failure:?}"
    );
}

/// A4: the same click twice with the screen unchanged warns; a click
/// that changed the screen, another target or another input resets it.
#[test]
fn a_repeated_click_with_the_screen_unchanged_warns_of_no_progress() {
    let mut target = login_on("android", Typing::Whole, Duration::ZERO);
    let quiet = |target: &mut Attached| click_at(target, 200.0, 84.0).unwrap().warning;
    assert!(quiet(&mut target).is_none(), "the first click");
    let second = quiet(&mut target).expect("the second, unchanged");
    assert!(
        second.contains("no progress: click on 200 84 twice"),
        "{second}"
    );
    let scroll = json!({"action": "scroll", "direction": "down"}).to_string();
    let _ = super::super::run_on(&mut target, "default", &request(&scroll));
    assert!(quiet(&mut target).is_none(), "another input reset it");
    click_on(&mut target, "#login-username").unwrap();
    assert!(quiet(&mut target).is_none(), "a different target");
    // An element whose click leaves the tree alone: the same ref twice.
    assert!(
        click_on(&mut target, "#login-title")
            .unwrap()
            .warning
            .is_none()
    );
    let again = click_on(&mut target, "#login-title").unwrap().warning;
    assert!(again.expect("the same ref twice").contains("no progress"));
}

/// A4: a failed click, a wait, an open and a link each end the run of
/// repeated clicks, so the next click does not warn.
#[test]
fn what_changes_the_screen_or_fails_a_click_resets_the_no_progress_run() {
    let (mut target, armed) = failing_input();
    let quiet = |target: &mut Attached| click_at(target, 200.0, 84.0).unwrap().warning;
    assert!(quiet(&mut target).is_none());
    *armed.lock().unwrap() = Some("disconnected");
    click_at(&mut target, 200.0, 84.0).expect_err("the send fails");
    *armed.lock().unwrap() = None;
    assert!(quiet(&mut target).is_none(), "a failed click reset it");
    let resets = [
        r#"{"action": "wait", "ms": 1}"#.to_owned(),
        json!({"action": "open", "app": FIXTURE}).to_string(),
        r#"{"action": "close"}"#.to_owned(),
    ];
    for line in resets {
        assert!(
            quiet(&mut target).is_some(),
            "the second, unchanged: {line}"
        );
        super::super::run_on(&mut target, "default", &request(&line)).unwrap();
        assert!(quiet(&mut target).is_none(), "reset by {line}");
    }
}

/// Design D2 of android-pass-fixes, scenario "A tap on a plain text": a
/// click by coordinates on a text that the interactive listing gives no
/// ref, the login screen's status, names the text with its ref null, as
/// on the third demo pass a tap on Safari's address field and one by
/// coordinates named nothing; a click by coordinates on the button
/// beside it names the button by the ref the session's snapshot gave it.
#[test]
fn a_click_by_coordinates_on_a_plain_text_names_it_without_a_ref() {
    // The status's centre and the submit button's, below the content's
    // top: 24 points on Android, 62 on iOS.
    for (platform, status, submit) in [("android", 316.0, 256.0), ("ios", 354.0, 294.0)] {
        let mut target = login_on(platform, Typing::Whole, Duration::ZERO);
        let button = ref_named(&mut target, "Sign in");
        let text = click_at(&mut target, 200.0, status).unwrap();
        assert_eq!(
            text.data["hit"],
            json!({"role": "text", "name": "Signed out", "ref": null}),
            "{platform}: {}",
            text.data
        );
        assert!(text.warning.is_none(), "{platform}: {:?}", text.warning);
        let on = click_at(&mut target, 200.0, submit).unwrap();
        assert_eq!(
            on.data["hit"],
            json!({"role": "button", "name": "Sign in", "ref": button}),
            "{platform}: {}",
            on.data
        );
        assert!(on.warning.is_none(), "{platform}: {:?}", on.warning);
    }
}

/// Design D5 of pass-4-fixes, scenarios "A tap on a plain text" and "A
/// tap through a generic container": on the fourth pass a tap by
/// coordinates on Clock's time picker answered `hit generic (no ref)`,
/// the minute's chip lying under a view without a label, in a container
/// that bears an identifier alone, by which the full listing lists it
/// and the tap was named. On the placeholder app's overlay board a click
/// by coordinates on the button under such a view names the button, its
/// ref null while no snapshot of the session listed it and the full
/// listing's ref once one did; on the text under the view, the text,
/// its ref null; and on the container that holds nothing, the
/// container, generic, nothing under the point being labeled.
#[test]
fn a_click_by_coordinates_names_the_deepest_labeled_element_under_the_point() {
    for platform in ["android", "ios"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let screen = ["PLACEHOLDER_SCREEN=overlay"];
        let (mut target, _) = recorded(&driver, PLACEHOLDER, &screen);
        let button = click_at(&mut target, 201.0, 174.0).unwrap();
        assert_eq!(
            button.data["hit"],
            json!({"role": "button", "name": "placeholder-button-1", "ref": null}),
            "{platform}: {}",
            button.data
        );
        assert!(button.warning.is_none(), "{platform}: {:?}", button.warning);
        let text = click_at(&mut target, 201.0, 228.0).unwrap();
        assert_eq!(
            text.data["hit"],
            json!({"role": "text", "name": "placeholder-text-1", "ref": null}),
            "{platform}: {}",
            text.data
        );
        let empty = click_at(&mut target, 201.0, 340.0).unwrap();
        assert_eq!(
            empty.data["hit"],
            json!({"role": "generic", "name": "", "ref": null}),
            "{platform}: {}",
            empty.data
        );
        // The full listing keeps the covered button at 0%, with a ref.
        let full = super::super::run_on(
            &mut target,
            "default",
            &request(r#"{"action": "snapshot", "interactive": false}"#),
        )
        .unwrap()
        .into_data();
        let listed = full["refs"]
            .as_object()
            .and_then(|refs| {
                refs.iter()
                    .find(|(_, entry)| entry["name"] == "placeholder-button-1")
                    .map(|(reference, _)| format!("@{reference}"))
            })
            .unwrap_or_else(|| panic!("{platform}: no ref in {}", full["snapshot"]));
        let again = click_at(&mut target, 201.0, 174.0).unwrap();
        assert_eq!(
            again.data["hit"],
            json!({"role": "button", "name": "placeholder-button-1", "ref": listed}),
            "{platform}: {}",
            again.data
        );
    }
}

/// Design D1 of action-verdicts, scenario "A tap that lands elsewhere":
/// after the snapshot that listed a button, a banner of system UI's comes
/// down over it in a window of its own, inset from the screen's sides, so
/// that it cuts nothing of what a tap reaches of the button, and the
/// click on the button's ref taps its centre, where the banner takes the
/// tap. The reply names the banner's button as the element hit, without a
/// ref, since no snapshot of the session listed it, and warns naming it
/// and the button; the tap went in, as the status says. Once a snapshot
/// listed the banner, a click by coordinates there names it by its ref.
#[test]
fn a_click_whose_tap_lands_on_a_view_over_its_target_names_it_and_warns() {
    for platform in ["android", "ios"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let screen = ["PLACEHOLDER_SCREEN=banner"];
        let (mut target, sent) = recorded(&driver, PLACEHOLDER, &screen);
        let under = ref_named(&mut target, "placeholder-button-1");
        let call = ref_named(&mut target, "placeholder-button-2");
        let called = click_on(&mut target, &call).unwrap();
        assert_eq!(
            called.data["hit"],
            json!({"role": "button", "name": "placeholder-button-2", "ref": call}),
            "{platform}: {}",
            called.data
        );
        assert!(called.warning.is_none(), "{platform}: {:?}", called.warning);
        let landed = click_on(&mut target, &under).unwrap();
        let coordinate = |axis: &str| landed.data[axis].as_f64().unwrap_or_default();
        let point = Point::new(coordinate("x"), coordinate("y"));
        assert_eq!(
            taps(&sent).last(),
            Some(&point),
            "{platform}: the button's centre"
        );
        assert_eq!(
            landed.data["hit"],
            json!({"role": "button", "name": "placeholder-button-5", "ref": null}),
            "{platform}: {}",
            landed.data
        );
        let warning = landed.warning.clone().unwrap_or_default();
        assert!(
            warning.contains(&format!(
                "the tap at {point} landed on button \"placeholder-button-5\""
            )) && warning.contains(&format!("not on {under} (button \"placeholder-button-1\")")),
            "{platform}: {warning}"
        );
        assert_eq!(
            text_of(&mut target, "#placeholder-status"),
            "Tapped placeholder-id-5",
            "{platform}: the banner took the tap"
        );
        let banner = ref_named(&mut target, "placeholder-button-5");
        let again = click_at(&mut target, 201.0, 164.0).unwrap();
        assert_eq!(again.data["hit"]["ref"], banner.as_str(), "{platform}");
        assert!(again.warning.is_none(), "{platform}: {:?}", again.warning);
    }
}

/// `get value` of what `aimed` names.
fn value_of(target: &mut Attached, aimed: &str) -> Outcome {
    let get = json!({"action": "get", "what": "value", "target": aimed}).to_string();
    super::super::run_on(target, "default", &request(&get))
}

/// The stale ref and the twin's ref a reply's `resolved` names.
fn resolved(success: &Success) -> (String, String) {
    let resolved = &success.data["resolved"];
    let named = |key: &str| resolved[key].as_str().unwrap_or_default().to_owned();
    (named("stale"), named("ref"))
}

/// Design D3 of action-verdicts, scenario "A rebuilt field": on the
/// second demo pass a map app's search box was stale on the call right
/// after the snapshot `open` took, the app having laid its card out
/// again with nothing in between, and the fill on its ref failed
/// `stale_ref` while the replica held the box again. On the placeholder
/// app's rebuilt board, whose fields the app lays out again once they
/// hold text, each in a new node at the same place, a get, a click and a
/// fill on the ref a field had before act on its twin: the field with an
/// identifier by its identifier and role, the other by its name, role
/// and bounds. Each reply's `resolved` names the stale ref and the
/// twin's, which the click and the fill name as their `ref` and the
/// click's hit as the session's; the session acts on the twin's ref from
/// then on, and on the stale one, which stands for the field's latest
/// node once the fill has emptied and filled it.
#[test]
fn a_stale_ref_acts_on_its_twin_by_identifier_and_role_else_by_name_role_and_bounds() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let rebuilt = ["PLACEHOLDER_SCREEN=rebuilt"];
        let (mut target, _) = recorded(&driver, PLACEHOLDER, &rebuilt);
        let first = ref_named(&mut target, "placeholder-textbox-1");
        let second = ref_named(&mut target, "placeholder-textbox-2");
        // The text puts each field in a new node, its ref left stale.
        fill_in(&mut target, "#placeholder-id-1", "standup").unwrap();
        fill_in(&mut target, &second, "later").unwrap();
        for (stale, held) in [(&first, "standup"), (&second, "later")] {
            let read = value_of(&mut target, stale)
                .unwrap_or_else(|failure| panic!("{platform}: get {stale}: {failure:?}"));
            assert_eq!(read.data["value"], held, "{platform}: {}", read.data);
            let (named, twin) = resolved(&read);
            assert_eq!(&named, stale, "{platform}: {}", read.data);
            assert!(
                twin.starts_with("@e") && &twin != stale,
                "{platform}: {}",
                read.data
            );
            let clicked = click_on(&mut target, stale)
                .unwrap_or_else(|failure| panic!("{platform}: click {stale}: {failure:?}"));
            let data = &clicked.data;
            assert_eq!(
                resolved(&clicked),
                (stale.clone(), twin.clone()),
                "{platform}: {data}"
            );
            assert_eq!(data["ref"], twin.as_str(), "{platform}: {data}");
            assert_eq!(data["hit"]["ref"], twin.as_str(), "{platform}: {data}");
            assert!(
                clicked.warning.is_none(),
                "{platform}: {:?}",
                clicked.warning
            );
            let held_by_twin = value_of(&mut target, &twin)
                .unwrap_or_else(|failure| panic!("{platform}: get {twin}: {failure:?}"));
            assert_eq!(held_by_twin.data["value"], held, "{platform}");
            assert!(
                held_by_twin.data.get("resolved").is_none(),
                "{platform}: {}",
                held_by_twin.data
            );
            let filled = fill_in(&mut target, stale, "again")
                .unwrap_or_else(|failure| panic!("{platform}: fill {stale}: {failure:?}"));
            let data = &filled.data;
            assert_eq!(
                resolved(&filled),
                (stale.clone(), twin.clone()),
                "{platform}: {data}"
            );
            assert_eq!(data["ref"], twin.as_str(), "{platform}: {data}");
            assert_eq!(data["verified"], "text", "{platform}: {data}");
            // Emptied first, then filled, the field took new nodes again.
            let again = value_of(&mut target, stale)
                .unwrap_or_else(|failure| panic!("{platform}: get {stale}: {failure:?}"));
            assert_eq!(again.data["value"], "again", "{platform}: {}", again.data);
            assert_eq!(&resolved(&again).0, stale, "{platform}: {}", again.data);
        }
    }
}

/// How many reads of its tree `driver`'s target was asked for while a
/// call on it ran, with what the call answered.
fn counted(
    driver: &FakeDriver,
    target: &mut Attached,
    call: impl FnOnce(&mut Attached) -> Outcome,
) -> (usize, Success) {
    let before = driver.tree_reads();
    let outcome = call(target);
    let reads = driver.tree_reads() - before;
    (
        reads,
        outcome.unwrap_or_else(|failure| panic!("{failure:?}")),
    )
}

/// Puts the rebuilt board's field named `name` in new nodes: empties it
/// and fills it again, each of which the app lays out anew, leaving
/// every ref it had stale.
fn rebuild(target: &mut Attached, name: &str) {
    let field = ref_named(target, name);
    fill_in(target, &field, "").unwrap();
    let field = ref_named(target, name);
    fill_in(target, &field, "standup").unwrap();
}

/// Design D3 of android-pass-fixes: a twin costs what its lookup costs.
/// On the third demo pass a click and a fill on a stale ref took 2.38
/// and 2.62 s end to end; on this session's Simulator the stale check
/// and the lookup took 0.1 to 0.2 ms of a fill of a map app's search
/// box, the rest of its 1.6 to 2.5 s being the fill's own read after
/// the tap that focused the box, its keys and its read-back, which the
/// same fill on a ref that needed no twin took as well. The lookup reads
/// nothing, so on the placeholder app's rebuilt board a click and a fill
/// on the ref a field had before it took a new node make as many reads
/// of the fake's tree as the same call on the twin's ref, in each of
/// three rounds, on both platforms, for the field with an identifier and
/// the one without, each call made on the field holding text and in
/// focus. The reads are counted rather than timed, so a read before the
/// lookup shows however fast the host runs the calls; a wait that reads
/// nothing is not in the count.
#[test]
fn a_call_on_a_stale_ref_takes_what_the_same_call_on_its_twin_takes() {
    let rebuilt = ["PLACEHOLDER_SCREEN=rebuilt"];
    for platform in ["ios", "android"] {
        for name in ["placeholder-textbox-1", "placeholder-textbox-2"] {
            let driver = FakeDriver::parse(platform).unwrap();
            let (mut target, _) = recorded(&driver, PLACEHOLDER, &rebuilt);
            let mut stale = ref_named(&mut target, name);
            rebuild(&mut target, name);
            for round in 1..=3 {
                let twin = ref_named(&mut target, name);
                let (plain, on_twin) =
                    counted(&driver, &mut target, |target| click_on(target, &twin));
                assert!(on_twin.data.get("resolved").is_none(), "{platform}");
                let (stood_for, on_stale) =
                    counted(&driver, &mut target, |target| click_on(target, &stale));
                assert_eq!(
                    resolved(&on_stale),
                    (stale.clone(), twin.clone()),
                    "{platform}: {}",
                    on_stale.data
                );
                assert_eq!(
                    stood_for, plain,
                    "{platform} {name}, round {round}: reads of the tree by a click on a stale ref, then on its twin's ref"
                );
                let (plain, on_twin) = counted(&driver, &mut target, |target| {
                    fill_in(target, &twin, "plain")
                });
                assert!(on_twin.data.get("resolved").is_none(), "{platform}");
                rebuild(&mut target, name);
                let newest = ref_named(&mut target, name);
                let (stood_for, on_stale) = counted(&driver, &mut target, |target| {
                    fill_in(target, &twin, "twin")
                });
                assert_eq!(
                    resolved(&on_stale),
                    (twin.clone(), newest.clone()),
                    "{platform}: {}",
                    on_stale.data
                );
                assert_eq!(on_stale.data["verified"], "text", "{platform}");
                assert_eq!(
                    stood_for, plain,
                    "{platform} {name}, round {round}: reads of the tree by a fill on a stale ref, then on its twin's ref"
                );
                rebuild(&mut target, name);
                stale = newest;
            }
        }
    }
}

/// Design D3 of action-verdicts: a ref whose element is gone without a
/// twin in the replica, no element of its role and identifier nor of its
/// role, name and bounds, fails `stale_ref` with its advice, as the
/// rebuilt board's fields do once the placeholder app was relaunched on
/// its form.
#[test]
fn a_stale_ref_without_a_twin_fails_stale_ref() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let rebuilt = ["PLACEHOLDER_SCREEN=rebuilt"];
        let (mut target, _) = recorded(&driver, PLACEHOLDER, &rebuilt);
        let first = ref_named(&mut target, "placeholder-textbox-1");
        let second = ref_named(&mut target, "placeholder-textbox-2");
        let open = json!({"action": "open", "app": PLACEHOLDER, "relaunch": true}).to_string();
        super::super::run_on(&mut target, "default", &request(&open)).unwrap();
        for failed in [
            click_on(&mut target, &first),
            fill_in(&mut target, &second, "later"),
            value_of(&mut target, &first),
        ] {
            let failure = failed.unwrap_err();
            assert_eq!(failure.code, "stale_ref", "{platform}: {}", failure.message);
            assert!(
                failure.message.contains("Take a new snapshot"),
                "{platform}: {}",
                failure.message
            );
        }
    }
}

/// Refs are never reused: across a screen change and a relaunch, a ref
/// from before never names another element, even one that now sits at
/// its old coordinates, and an action on it fails `stale_ref` without
/// sending a tap or any other input.
#[test]
fn a_stale_ref_never_names_another_element_and_its_action_sends_nothing() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
        let username = ref_named(&mut target, "Username");
        let old = mirror::Ref::parse(&username).unwrap();
        let centre = target.mirror.resolve(old).unwrap().bounds.center();
        click_on(&mut target, "#tab-list").unwrap();
        let after_tab = ref_named(&mut target, "Row 1");
        let in_its_place = target.mirror.hit(centre);
        assert!(
            in_its_place.as_ref().is_some_and(|e| e.name != "Username"),
            "{platform}: another element sits at the old centre: {in_its_place:?}"
        );
        let newest = mirror::Ref::parse(&after_tab).unwrap();
        assert!(newest > old, "{platform}: {newest} is issued after {old}");
        sent.lock().unwrap().clear();
        assert!(
            matches!(
                target.mirror.resolve(old),
                Err(mirror::MirrorError::StaleRef { .. })
            ),
            "{platform}: the old ref resolves to nothing"
        );
        for failed in [
            click_on(&mut target, &username),
            fill_in(&mut target, &username, "agent"),
            value_of(&mut target, &username),
        ] {
            let failure = failed.unwrap_err();
            assert_eq!(failure.code, "stale_ref", "{platform}: {}", failure.message);
            assert!(
                failure.message.contains("Take a new snapshot"),
                "{platform}: {}",
                failure.message
            );
        }
        assert!(
            sent.lock().unwrap().is_empty(),
            "{platform}: a stale ref sent {:?}",
            taps(&sent)
        );
        // A relaunch resyncs the replica and gives the form's controls
        // new refs; the old one still never names another control: it
        // stands, as a twin, only for the field of its own identifier.
        let open = json!({"action": "open", "app": FIXTURE, "relaunch": true}).to_string();
        super::super::run_on(&mut target, "default", &request(&open)).unwrap();
        let fresh = ref_named(&mut target, "Username");
        assert!(
            mirror::Ref::parse(&fresh).unwrap() > newest,
            "{platform}: the relaunched field gets a new ref, not {username}"
        );
        let twin = click_on(&mut target, &username).unwrap();
        assert_eq!(resolved(&twin), (username.clone(), fresh), "{platform}");
        assert_eq!(twin.data["hit"]["name"], "Username", "{platform}");
    }
}

/// The rebuilt board with a stale ref on its first field, whose twin the
/// replica holds, and the session's last snapshot edited so that the
/// element the ref was listed as is `listed`, as the board's second
/// field is bounded (`other`) and the twin is.
fn listed_as_something_else(
    platform: &str,
    listed: impl FnOnce(&mut Element, Rect),
) -> (Attached, Sent, String, Element) {
    let driver = FakeDriver::parse(platform).unwrap();
    let rebuilt = ["PLACEHOLDER_SCREEN=rebuilt"];
    let (mut target, sent) = recorded(&driver, PLACEHOLDER, &rebuilt);
    let stale = ref_named(&mut target, "placeholder-textbox-1");
    let second = ref_named(&mut target, "placeholder-textbox-2");
    let other = target
        .mirror
        .resolve(mirror::Ref::parse(&second).unwrap())
        .unwrap()
        .bounds;
    fill_in(&mut target, "#placeholder-id-1", "standup").unwrap();
    let twin = target
        .mirror
        .twin(mirror::Ref::parse(&stale).unwrap())
        .unwrap();
    let last = target.session("default").last.as_mut().unwrap();
    let stale_ref = mirror::Ref::parse(&stale);
    let entry = last
        .elements
        .iter_mut()
        .find(|e| e.reference == stale_ref)
        .unwrap();
    listed(entry, other);
    sent.lock().unwrap().clear();
    (target, sent, stale, twin)
}

/// Item 3: a click or a fill on a ref whose element the replica now holds
/// in another node (its twin) first weighs the element against what the
/// session's snapshot listed for the ref. Below the threshold nothing is
/// tapped or typed, and the failure is `element_changed`, classified:
/// `shifted` when the element is found elsewhere, naming its ref and
/// where it is, `occupied` when another element now lies where the ref's
/// element was listed, `disappeared` otherwise.
#[test]
fn an_action_on_a_ref_whose_element_changed_is_refused_with_its_kind_and_sends_nothing() {
    let far = Rect::new(5000.0, 5000.0, 5100.0, 5050.0);
    for platform in ["ios", "android"] {
        let (mut target, sent, stale, twin) = listed_as_something_else(platform, |e, _| {
            e.name = "Ghost".into();
            e.bounds = far;
        });
        for failed in [
            click_on(&mut target, &stale),
            fill_in(&mut target, &stale, "x"),
        ] {
            let failure = failed.unwrap_err();
            assert_eq!(failure.code, "element_changed", "{platform}: {failure:?}");
            let data = failure.data.unwrap();
            assert_eq!(data["kind"], "shifted", "{platform}: {data}");
            assert_eq!(
                data["ref"],
                format!("@{}", twin.reference.unwrap()),
                "{data}"
            );
            assert!(data["x"].is_number() && data["y"].is_number(), "{data}");
        }
        assert!(
            sent.lock().unwrap().is_empty(),
            "{platform}: {:?}",
            taps(&sent)
        );

        let (mut target, sent, stale, _) = listed_as_something_else(platform, |e, other| {
            e.identifier = None;
            e.name = "Ghost".into();
            e.bounds = other;
        });
        let failure = click_on(&mut target, &stale).unwrap_err();
        assert_eq!(failure.code, "element_changed", "{platform}: {failure:?}");
        let data = failure.data.unwrap();
        assert_eq!(data["kind"], "occupied", "{platform}: {data}");
        assert_eq!(data["by"]["role"], "textbox", "{platform}: {data}");
        assert!(
            data["by"]["name"]
                .as_str()
                .is_some_and(|name| name.contains("textbox-2")),
            "{platform}: {data}"
        );
        assert!(sent.lock().unwrap().is_empty(), "{platform}");

        let (mut target, sent, stale, _) = listed_as_something_else(platform, |e, _| {
            e.identifier = Some("gone".into());
            e.name = "Gone".into();
            e.bounds = far;
        });
        for failed in [
            click_on(&mut target, &stale),
            fill_in(&mut target, &stale, "x"),
        ] {
            let failure = failed.unwrap_err();
            assert_eq!(failure.code, "element_changed", "{platform}: {failure:?}");
            assert_eq!(failure.data.unwrap()["kind"], "disappeared", "{platform}");
        }
        assert!(sent.lock().unwrap().is_empty(), "{platform}");
    }
}

/// Item 3: the check never turns a would-be success into a failure: with
/// nothing listed for the ref in the session's snapshot there is nothing
/// to compare, and the click goes to the twin as it always did; so does
/// one whose twin scores above the threshold.
#[test]
fn a_ref_nothing_was_listed_for_is_acted_on_and_so_is_one_that_still_matches() {
    for platform in ["ios", "android"] {
        let (mut target, sent, stale, _) = listed_as_something_else(platform, |_, _| {});
        let clicked = click_on(&mut target, &stale).unwrap();
        assert!(clicked.data.get("resolved").is_some(), "{platform}");
        assert_eq!(taps(&sent).len(), 1, "{platform}");

        let (mut target, sent, stale, _) = listed_as_something_else(platform, |e, _| {
            e.name = "Renamed".into();
        });
        click_on(&mut target, &stale).unwrap();
        assert_eq!(taps(&sent).len(), 1, "{platform}");

        let (mut target, sent, stale, _) = listed_as_something_else(platform, |_, _| {});
        target.session("default").last = None;
        click_on(&mut target, &stale).unwrap();
        fill_in(&mut target, &stale, "x").unwrap();
        assert!(!taps(&sent).is_empty(), "{platform}");
    }
}

/// Item 4a: a text selector that several elements on screen match
/// equally, none the whole text, is not picked blindly: it fails
/// `ambiguous_match` with at most 5 candidates (ref, role, label) and
/// nothing is tapped or typed. The preferences that separate candidates
/// stand: a whole text before one that only contains it, and nested
/// elements of one control count once.
#[test]
fn a_text_selector_several_elements_match_equally_is_ambiguous_and_taps_nothing() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
        click_on(&mut target, "#tab-list").unwrap();
        sent.lock().unwrap().clear();
        for failed in [
            click_on(&mut target, "text=Row"),
            fill_in(&mut target, "text=Row", "x"),
        ] {
            let failure = failed.unwrap_err();
            assert_eq!(failure.code, "ambiguous_match", "{platform}: {failure:?}");
            let data = failure.data.unwrap();
            let candidates = data["candidates"].as_array().unwrap();
            assert!((2..=5).contains(&candidates.len()), "{platform}: {data}");
            for candidate in candidates {
                assert!(
                    candidate["ref"]
                        .as_str()
                        .is_some_and(|r| r.starts_with("@e"))
                        && candidate["role"].is_string()
                        && candidate["label"]
                            .as_str()
                            .is_some_and(|l| l.starts_with("Row")),
                    "{platform}: {candidate}"
                );
            }
            assert!(data["count"].as_u64() > Some(5), "{platform}: {data}");
        }
        assert!(
            sent.lock().unwrap().is_empty(),
            "{platform}: {:?}",
            taps(&sent)
        );
        // The whole text separates one of them, and the first ref a
        // listing gave one is acted on as before.
        for row in ["text=Row 1", "text==Row 2", "#row-3"] {
            click_on(&mut target, row).unwrap();
            click_on(&mut target, "#detail-back").unwrap();
        }
        assert_eq!(taps(&sent).len(), 6, "{platform}");
    }
}

/// An `ambiguous_match` says what to type next in one reading: the ref
/// to click, the `text==` or `text=` that sets each candidate apart,
/// and that a text inside a larger element is tapped at its centre
/// (the bench's agents spent 3 or 4 turns on screenshots finding a
/// button inside a product tile).
#[test]
fn an_ambiguous_match_names_the_command_that_picks_each_candidate() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, _) = recorded(&driver, FIXTURE, &[]);
        click_on(&mut target, "#tab-list").unwrap();
        let failure = click_on(&mut target, "text=Row").unwrap_err();
        assert_eq!(failure.code, "ambiguous_match", "{platform}");
        let message = &failure.message;
        assert!(message.contains("click @e"), "{platform}: {message}");
        assert!(message.contains("text==Row 1"), "{platform}: {message}");
        assert!(message.contains("get box @e"), "{platform}: {message}");
        let data = failure.data.unwrap();
        assert_eq!(data["candidates"][0]["use"], "text==Row 1", "{data}");
    }
}

/// A text that only one of the matching elements shows in full view,
/// the rest lying off the screen (rows 50 to 59 of 200 beside the one
/// at the top), is not ambiguous: the element a tap reaches is clicked.
#[test]
fn a_text_whose_other_matches_are_all_off_screen_picks_the_one_in_view() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
        click_on(&mut target, "#tab-list").unwrap();
        sent.lock().unwrap().clear();
        click_on(&mut target, "text=ow 5").unwrap_or_else(|f| panic!("{platform}: {f:?}"));
        assert_eq!(taps(&sent).len(), 1, "{platform}");
    }
}

/// A failed mutation can suggest an exact selector using the previous
/// observation, but cannot send input or treat a fuzzy label as a match.
#[test]
fn selector_repair_is_manual_and_preserves_role_and_window() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
        for (aimed, selector, role, evidence) in [
            (
                "role=textbox text=Usrname",
                "#login-username",
                "textbox",
                "near_name",
            ),
            ("text==Usernam", "#login-username", "textbox", "near_name"),
            ("#tab-logn", "#tab-login", "button", "near_identifier"),
        ] {
            super::super::run_on(
                &mut target,
                "default",
                &request(r#"{"action":"snapshot","interactive":true}"#),
            )
            .unwrap();
            let failure = click_within(&mut target, aimed, 100).unwrap_err();
            assert_eq!(failure.code, "element_not_found", "{platform}: {aimed}");
            assert!(failure.message.contains("no input sent"), "{failure:?}");
            assert!(
                failure.message.contains("inspect a fresh snapshot"),
                "{failure:?}"
            );
            let data = failure.data.unwrap();
            let repair = &data["selectorRepair"];
            assert_eq!(repair["kind"], "candidate", "{platform}: {data}");
            assert_eq!(repair["origin"], FIXTURE, "{platform}: {data}");
            assert!(repair["revision"].is_u64(), "{platform}: {data}");
            assert!(repair["window"].is_u64(), "{platform}: {data}");
            assert_eq!(
                repair["choices"][0]["selector"], selector,
                "{platform}: {data}"
            );
            assert_eq!(repair["choices"][0]["role"], role, "{platform}: {data}");
            assert_eq!(
                repair["choices"][0]["evidence"], evidence,
                "{platform}: {data}"
            );
            assert!(sent.lock().unwrap().is_empty(), "{platform}: {aimed}");
        }
        for aimed in ["role=button text=Usrname", "text=qqqqqqqqqqqq"] {
            let failure = click_within(&mut target, aimed, 100).unwrap_err();
            assert_eq!(failure.code, "element_not_found", "{platform}: {aimed}");
            assert!(
                failure
                    .data
                    .is_none_or(|d| d.get("selectorRepair").is_none())
            );
            assert!(
                !failure.message.contains("repair candidate"),
                "{}",
                failure.message
            );
            assert!(sent.lock().unwrap().is_empty(), "{platform}: {aimed}");
        }
    }
}

#[test]
fn selector_repair_does_not_cross_a_foreground_app_change() {
    let driver = FakeDriver::parse("ios").unwrap();
    let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
    super::super::run_on(
        &mut target,
        "default",
        &request(r#"{"action":"snapshot","interactive":true}"#),
    )
    .unwrap();
    let existing = target.session("default").last.as_mut().unwrap();
    let window = existing
        .windows
        .iter_mut()
        .find(|window| window.package.as_deref() == Some(FIXTURE))
        .unwrap();
    // Model an older session observation of the same coordinates on a
    // different app; the live mirror still shows the fixture mismatch.
    window.package = Some("example.other".into());
    let failure = click_within(&mut target, "text=Usrname", 100).unwrap_err();
    assert_eq!(failure.code, "element_not_found");
    assert!(
        failure
            .data
            .is_none_or(|d| d.get("selectorRepair").is_none())
    );
    assert!(sent.lock().unwrap().is_empty());
}

#[test]
fn selector_repair_lists_two_near_controls_but_never_chooses_one() {
    let driver = FakeDriver::parse("ios").unwrap();
    let (mut target, sent) = recorded(&driver, PLACEHOLDER, &[]);
    super::super::run_on(
        &mut target,
        "default",
        &request(r#"{"action":"snapshot","interactive":true}"#),
    )
    .unwrap();
    let failure = click_within(&mut target, "role=button text=Placeholder hilt", 100).unwrap_err();
    assert_eq!(failure.code, "element_not_found", "{failure:?}");
    assert!(
        failure
            .message
            .contains("several visible controls are close"),
        "{failure:?}"
    );
    let repair = &failure.data.unwrap()["selectorRepair"];
    assert_eq!(repair["kind"], "ambiguous", "{repair}");
    let choices = repair["choices"].as_array().unwrap();
    assert_eq!(choices.len(), 2, "{repair}");
    assert!(
        choices.iter().any(|c| c["selector"] == "#placeholder-hint"),
        "{repair}"
    );
    assert!(
        choices.iter().any(|c| c["selector"] == "#placeholder-help"),
        "{repair}"
    );
    assert!(sent.lock().unwrap().is_empty());
}

/// A `wait --text` that times out names the labels on the screen closest to
/// what it waited for, as a selector that matches nothing does, and says
/// nothing for a text like nothing there.
#[test]
fn a_text_wait_that_times_out_suggests_the_closest_visible_texts() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, _) = recorded(&driver, FIXTURE, &[]);
        let wait = |target: &mut Attached, args: serde_json::Value| {
            super::super::run_on(target, "default", &request(&args.to_string())).unwrap_err()
        };
        for (args, suggested) in [
            (
                json!({"action": "wait", "text": "Usrname", "timeout": 100}),
                "text=Username",
            ),
            (
                json!({"action": "wait", "target": "text==Usernam", "timeout": 100}),
                "text=Username",
            ),
        ] {
            let failure = wait(&mut target, args.clone());
            assert_eq!(failure.code, "wait_timeout", "{platform}: {args}");
            assert!(
                failure
                    .message
                    .contains(&format!("did you mean {suggested}")),
                "{platform}: {args}: {}",
                failure.message
            );
            assert_eq!(failure.data.unwrap()["didYouMean"][0], suggested);
        }
        let failure = wait(
            &mut target,
            json!({"action": "wait", "text": "qqqqqqqqqqqq", "timeout": 100}),
        );
        assert_eq!(failure.code, "wait_timeout", "{platform}");
        assert!(
            !failure.message.contains("did you mean"),
            "{}",
            failure.message
        );
    }
}

/// Item 4c: the replies of a sample flow on a fake target (an interactive
/// snapshot, a click, a fill and a wait), as the wire prints them, stay
/// within the size they had when the budget was set, plus 5 percent, so
/// that what an agent reads cannot grow without this test saying so.
#[test]
fn the_replies_of_a_sample_flow_stay_within_their_byte_budget() {
    // 1775 bytes when set (snapshot 1051, click 258, fill 206, wait 260),
    // plus 5 percent.
    const BUDGET: usize = 1864;
    let driver = FakeDriver::parse("ios").unwrap();
    let (mut target, _) = recorded(&driver, FIXTURE, &[]);
    let mut total = 0;
    for line in [
        json!({"action": "snapshot", "interactive": true}),
        json!({"action": "click", "target": "#login-username"}),
        json!({"action": "fill", "target": "#login-username", "text": "agent"}),
        json!({"action": "wait", "text": "Username", "timeout": 2000}),
    ] {
        let reply = super::super::run_on(&mut target, "default", &request(&line.to_string()));
        let printed = crate::wire::reply_line(&json!("r"), &reply);
        assert!(reply.is_ok(), "{line}: {printed}");
        total += printed.len();
    }
    assert!(
        total <= BUDGET,
        "the flow's replies are {total} bytes, over {BUDGET}"
    );
}

/// Item 4d: observing never turns an action that went in into a failure.
/// A cancel raised as the tap goes ends the watch of its effects, which
/// the reply warns of, and the ref checks and the suggestions that read
/// the replica give way to the action rather than fail it.
#[test]
fn an_observation_that_fails_after_a_successful_action_leaves_it_a_success() {
    for platform in ["ios", "android"] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
        let username = ref_named(&mut target, "Username");
        let flag = Arc::new(AtomicBool::new(false));
        target.mirror.cancel_on(Arc::clone(&flag));
        flag.store(true, Ordering::SeqCst);
        let reply = click_on(&mut target, &username);
        flag.store(false, Ordering::SeqCst);
        let success = reply.unwrap_or_else(|failure| panic!("{platform}: {failure:?}"));
        assert_eq!(taps(&sent).len(), 1, "{platform}");
        assert!(
            success
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("watch")),
            "{platform}: {:?}",
            success.warning
        );
    }
}

/// Design D7 of pass-4-fixes: a stale ref without a twin while a dialog
/// of system UI holds the screen fails `stale_ref` naming the dialog and
/// saying to dismiss it, as Chrome's refs went stale under its dialogs
/// on the fourth pass. On the fixture, a ref the Login tab's snapshot
/// gave, after a move to the System tab and the location prompt: on iOS
/// the prompt is SpringBoard's, whose tree the Simulator's reader reads
/// in place of the app's, on Android the permission controller's
/// dialog over the app. Once the prompt is answered the ref fails as
/// any stale ref without a twin does, naming no dialog.
#[test]
fn a_stale_ref_without_a_twin_under_a_system_dialog_names_the_dialog() {
    for (platform, dialog) in [
        (
            "ios",
            "alert \"Allow “FixtureSwiftUI” to use your location?\"",
        ),
        ("android", "dialog \"Permission\""),
    ] {
        let driver = FakeDriver::parse(platform).unwrap();
        let (mut target, _) = recorded(&driver, FIXTURE, &[]);
        let username = ref_named(&mut target, "Username");
        click_on(&mut target, "#tab-system").unwrap();
        click_on(&mut target, "#system-permission").unwrap();
        let get = json!({"action": "get", "what": "value", "target": username}).to_string();
        for failed in [
            click_on(&mut target, &username),
            fill_in(&mut target, &username, "agent"),
            super::super::run_on(&mut target, "default", &request(&get)),
        ] {
            let failure = failed.unwrap_err();
            assert_eq!(failure.code, "stale_ref", "{platform}: {}", failure.message);
            assert!(
                failure.message.contains(dialog) && failure.message.contains("dismiss"),
                "{platform}: {}",
                failure.message
            );
        }
        click_on(&mut target, "#permission-deny").unwrap();
        let failure = click_on(&mut target, &username).unwrap_err();
        assert_eq!(failure.code, "stale_ref", "{platform}: {}", failure.message);
        assert!(
            !failure.message.contains("dismiss"),
            "{platform}: {}",
            failure.message
        );
    }
}

/// Design D3 of action-verdicts, scenario "A rebuilt field", as the
/// Simulator showed it: a fill on a map app's search field, by the ref
/// the snapshot right after `open` gave it, failed `stale_ref`, the tap
/// that gave the field the focus having raised its card and put the
/// field in a new node before the text went in. On the placeholder
/// app's raised board a fill by the field's ref, and one by its
/// identifier, enter the text into the field where the raised card
/// holds it and read it back. On iOS, where the fill taps the field
/// before its text, the text goes into the field's twin, by identifier
/// and role, whose ref the reply gives, and the fill by the ref names
/// both refs in `resolved`; on Android the text goes in with the focus,
/// before the field moves.
#[test]
fn a_fill_whose_focus_tap_puts_the_field_in_a_new_node_enters_the_text_into_its_twin() {
    let raised = ["PLACEHOLDER_SCREEN=raised"];
    for platform in ["ios", "android"] {
        for by_ref in [true, false] {
            let driver = FakeDriver::parse(platform).unwrap();
            let (mut target, _) = recorded(&driver, PLACEHOLDER, &raised);
            let field = ref_named(&mut target, "placeholder-textbox-1");
            let aimed = if by_ref {
                field.clone()
            } else {
                "#placeholder-id-1".to_owned()
            };
            let filled = fill_in(&mut target, &aimed, "coffee")
                .unwrap_or_else(|failure| panic!("{platform}: fill {aimed}: {failure:?}"));
            let data = &filled.data;
            assert_eq!(data["verified"], "text", "{platform} {aimed}: {data}");
            assert_eq!(
                held(&mut target, "#placeholder-id-1"),
                "coffee",
                "{platform} {aimed}"
            );
            if platform == "android" {
                assert!(data.get("resolved").is_none(), "{platform}: {data}");
                continue;
            }
            let twin = ref_named(&mut target, "placeholder-textbox-1");
            assert_ne!(twin, field, "{platform}: the field took a new node");
            assert_eq!(data["ref"], twin.as_str(), "{platform} {aimed}: {data}");
            match by_ref {
                true => assert_eq!(
                    resolved(&filled),
                    (field.clone(), twin.clone()),
                    "{platform}: {data}"
                ),
                false => assert!(data.get("resolved").is_none(), "{platform}: {data}"),
            }
        }
    }
}

/// A fake target of `platform` whose launcher takes the front back from
/// the first `returns` launches of a running app made while it is in
/// front, the fixture app opened, then sent home and settled.
fn sent_home(platform: &str, returns: u32) -> Attached {
    let driver = FakeDriver::parse(platform)
        .unwrap()
        .with_home_returns(returns);
    let info = driver.discover().unwrap().remove(0);
    let attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
    let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
    for line in [
        json!({"action": "open", "app": FIXTURE}),
        json!({"action": "press", "key": "Home"}),
        json!({"action": "wait", "settle": true}),
    ] {
        super::super::run_on(&mut target, "default", &request(&line.to_string())).unwrap();
    }
    target
}

/// The app in front, as a snapshot's `origin` names it.
fn front(target: &mut Attached) -> Value {
    let line = json!({"action": "snapshot", "interactive": true}).to_string();
    super::super::run_on(target, "default", &request(&line))
        .unwrap()
        .into_data()["origin"]
        .clone()
}

/// The apps of a target, recording the deadline of each launch.
struct Deadlined {
    inner: Box<dyn AppControl>,
    deadlines: Arc<Mutex<Vec<Instant>>>,
}

impl AppControl for Deadlined {
    fn launch(
        &mut self,
        app: &str,
        launch: &Launch,
        deadline: Instant,
    ) -> Result<Launched, DriverError> {
        self.deadlines.lock().unwrap().push(deadline);
        self.inner.launch(app, launch, deadline)
    }

    fn terminate(&mut self, app: &str) -> Result<(), DriverError> {
        self.inner.terminate(app)
    }
}

/// The apps of a target whose first launch the target refused, the
/// driver launching the app again after `wait`, as the Simulator driver
/// does once CoreSimulator refused a launch with `NSPOSIXErrorDomain` 3.
struct Refused {
    inner: Box<dyn AppControl>,
    wait: Option<Duration>,
}

impl AppControl for Refused {
    fn launch(
        &mut self,
        app: &str,
        launch: &Launch,
        deadline: Instant,
    ) -> Result<Launched, DriverError> {
        self.inner.launch(app, launch, deadline)?;
        Ok(Launched {
            retried_after: self.wait.take(),
        })
    }

    fn terminate(&mut self, app: &str) -> Result<(), DriverError> {
        self.inner.terminate(app)
    }
}

/// Design D2 of pass-4-fixes: an open whose launch the driver made again
/// after the target refused the first says so, with the wait before the
/// second launch, and one whose launch went through says nothing of it.
#[test]
fn an_open_whose_launch_the_driver_retried_says_after_what_wait() {
    let driver = FakeDriver::parse("ios").unwrap();
    let info = driver.discover().unwrap().remove(0);
    let mut attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
    attachment.apps = Box::new(Refused {
        inner: attachment.apps,
        wait: Some(Duration::from_secs(3)),
    });
    let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
    let open = json!({"action": "open", "app": FIXTURE, "relaunch": true}).to_string();
    let retried = super::super::run_on(&mut target, "default", &request(&open))
        .unwrap()
        .into_data();
    assert_eq!(retried["retriedAfterMs"], 3000.0, "{retried}");
    let again = super::super::run_on(&mut target, "default", &request(&open))
        .unwrap()
        .into_data();
    assert!(again.get("retriedAfterMs").is_none(), "{again}");
}

/// Design D1 of android-pass-fixes: `open` launches the app within its
/// own deadline, its start plus its timeout, the waiting commands'
/// default when it names none, so that an Android launch slower than the
/// adb client's read timeout completes within what `open` was given.
#[test]
fn open_launches_the_app_within_its_own_deadline() {
    for (timeout, budget) in [
        (Some(30_000), Duration::from_secs(30)),
        (Some(3_000), Duration::from_secs(3)),
        (None, super::super::DEFAULT_TIMEOUT),
    ] {
        let driver = FakeDriver::parse("android").unwrap();
        let info = driver.discover().unwrap().remove(0);
        let mut attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
        let deadlines = Arc::new(Mutex::new(Vec::new()));
        attachment.apps = Box::new(Deadlined {
            inner: attachment.apps,
            deadlines: Arc::clone(&deadlines),
        });
        let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
        let mut open = json!({"action": "open", "app": FIXTURE});
        if let Some(ms) = timeout {
            open["timeout"] = ms.into();
        }
        let before = Instant::now();
        super::super::run_on(&mut target, "default", &request(&open.to_string())).unwrap();
        let after = Instant::now();
        let deadlines = deadlines.lock().unwrap();
        assert_eq!(deadlines.len(), 1, "{timeout:?}: one launch");
        assert!(
            deadlines[0] >= before + budget && deadlines[0] <= after + budget,
            "{timeout:?}: the launch's deadline came {:?} after the open began, its budget {budget:?}",
            deadlines[0].saturating_duration_since(before)
        );
    }
}

/// Design D1 of android-pass-fixes: the second launch that brings a
/// running app to the front (design D4 of action-verdicts) takes the
/// explicit timeout's deadline, the first launch's, and without one the
/// first launch's wait again from its own start.
#[test]
fn a_second_launch_takes_the_explicit_deadline_else_the_wait_again_from_its_start() {
    for timeout in [Some(30_000), None] {
        let driver = FakeDriver::parse("android").unwrap().with_home_returns(1);
        let info = driver.discover().unwrap().remove(0);
        let mut attachment = driver.attach(&info, &AttachOptions::default()).unwrap();
        let deadlines = Arc::new(Mutex::new(Vec::new()));
        attachment.apps = Box::new(Deadlined {
            inner: attachment.apps,
            deadlines: Arc::clone(&deadlines),
        });
        let mut target = Attached::new(&info, attachment, &Arc::new(Mutex::default()));
        for line in [
            json!({"action": "open", "app": FIXTURE}),
            json!({"action": "press", "key": "Home"}),
            json!({"action": "wait", "settle": true}),
        ] {
            super::super::run_on(&mut target, "default", &request(&line.to_string())).unwrap();
        }
        deadlines.lock().unwrap().clear();
        let mut open = json!({"action": "open", "app": FIXTURE});
        if let Some(ms) = timeout {
            open["timeout"] = ms.into();
        }
        let before = Instant::now();
        super::super::run_on(&mut target, "default", &request(&open.to_string())).unwrap();
        let took = before.elapsed();
        let deadlines = deadlines.lock().unwrap();
        assert_eq!(deadlines.len(), 2, "{timeout:?}: a launch and a second one");
        let later = deadlines[1].saturating_duration_since(deadlines[0]);
        match timeout {
            Some(_) => assert_eq!(deadlines[1], deadlines[0], "{timeout:?}"),
            None => assert!(
                deadlines[1] > deadlines[0] && later < took,
                "{timeout:?}: the second deadline {later:?} after the first, the open taking {took:?}"
            ),
        }
    }
}

/// Design D4 of action-verdicts, scenario "Open behind the home screen":
/// on this session's Simulator `open` of a running app right after
/// `press home` answered opened and settled while the home screen took
/// the front back as its animation ended, three times in three, and a
/// second launch of the app brought it to the front. On a fake whose
/// launcher takes the front back from the first launch of a running app,
/// `open` launches the app again once the screen settled with the
/// launcher in front, and answers with the app in front, on both
/// platforms.
#[test]
fn open_launches_again_a_running_app_the_home_screen_took_the_front_back_from() {
    for platform in ["ios", "android"] {
        let mut target = sent_home(platform, 1);
        assert_ne!(front(&mut target), FIXTURE, "{platform}: the launcher");
        let line = json!({"action": "open", "app": FIXTURE}).to_string();
        let opened = super::super::run_on(&mut target, "default", &request(&line))
            .unwrap_or_else(|failure| panic!("{platform}: {failure:?}"));
        assert_eq!(opened.data["opened"], FIXTURE, "{platform}");
        assert_eq!(front(&mut target), FIXTURE, "{platform}: {}", opened.data);
    }
}

/// Design D4 of action-verdicts: a running app that stays behind the
/// home screen after its second launch too fails `open` with
/// `not_in_front`, naming the app and what is in front, SpringBoard on
/// iOS and the launcher's package on Android, rather than answering
/// opened.
#[test]
fn open_of_an_app_the_home_screen_keeps_behind_fails_not_in_front_naming_what_is() {
    for (platform, home) in [("ios", "SpringBoard"), ("android", "com.android.launcher3")] {
        let mut target = sent_home(platform, 2);
        let line = json!({"action": "open", "app": FIXTURE}).to_string();
        let failure = super::super::run_on(&mut target, "default", &request(&line))
            .expect_err("open of an app left behind");
        assert_eq!(
            failure.code, "not_in_front",
            "{platform}: {}",
            failure.message
        );
        assert!(
            failure.message.contains(home) && failure.message.contains(FIXTURE),
            "{platform}: {}",
            failure.message
        );
    }
}

/// The rows an interactive snapshot lists, by number, with their refs.
fn listed_rows(target: &mut Attached) -> Vec<(u32, String)> {
    let listing = super::super::run_on(
        target,
        "default",
        &request(r#"{"action": "snapshot", "interactive": true}"#),
    )
    .unwrap()
    .into_data();
    let mut rows: Vec<(u32, String)> = listing["refs"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(reference, entry)| {
            let n = entry["name"].as_str()?.strip_prefix("Row ")?.parse().ok()?;
            Some((n, format!("@{reference}")))
        })
        .collect();
    rows.sort();
    rows
}

/// Design D6 of action-verdicts (task 3.4): on this session's Simulator
/// a plain scroll's strokes lifted moving, so the list glided on after
/// the reply, 0.7 to 1.0 s where it met its end and 2.3 to 2.5 s on a
/// list of 85 rows, and a tap during the glide stopped the list and
/// opened nothing, three times in three. On a fake whose list glides on
/// as far and as long as its platform's fling carries it, 555 ms on
/// Android and 2.3 s on iOS after a stroke of 300 points over 300 ms,
/// `scroll` answers once the list has come to rest, saying so and how
/// long it moved on after the stroke, and a click right after on a row
/// the listing then shows opens the row, on both platforms.
#[test]
fn a_plain_scroll_answers_once_a_gliding_list_came_to_rest_so_a_click_right_after_opens_a_row() {
    for (platform, glide) in [("android", 555.2), ("ios", 2300.3)] {
        let driver = FakeDriver::parse(platform).unwrap().with_fling(true);
        let (mut target, _) = recorded(&driver, FIXTURE, &[]);
        click_on(&mut target, "#tab-list").unwrap();
        let scrolled =
            scroll_with(&mut target, json!({"direction": "down", "amount": 300})).unwrap();
        let data = &scrolled.data;
        assert_eq!(data["settled"], true, "{platform}: {data}");
        // The last moves of a glide that slows to a stop are less than a
        // pixel, which no frame shows.
        let moved_on = data["movedOnMs"].as_f64().unwrap_or(-1.0);
        assert!(
            (glide - 100.0..glide + 250.0).contains(&moved_on),
            "{platform}: the list glided on for about {glide} ms after the stroke: {data}"
        );
        assert!(
            scrolled.warning.is_none(),
            "{platform}: {:?}",
            scrolled.warning
        );
        let rows = listed_rows(&mut target);
        let (n, row) = rows[rows.len() / 2].clone();
        click_on(&mut target, &row).unwrap();
        let opened = query(
            &mut target,
            "wait",
            "visible",
            &format!("#detail-{n}"),
            1000,
        );
        assert!(
            opened.is_ok(),
            "{platform}: row {n} opened, from rows {rows:?}: {opened:?}"
        );
    }
}

/// Roadmap A3: a click on a row of a list that is still gliding waits
/// for the row's bounds to stop (Android's glide ends within the 1 s
/// budget, so the row opens), and fails `target_still_moving` with
/// nothing tapped where the glide outlasts it (iOS's, 2.3 s).
#[test]
fn a_click_on_a_row_of_a_gliding_list_waits_for_it_or_refuses() {
    for (platform, moves_on) in [("android", false), ("ios", true)] {
        let driver = FakeDriver::parse(platform).unwrap().with_fling(true);
        let (mut target, sent) = recorded(&driver, FIXTURE, &[]);
        click_on(&mut target, "#tab-list").unwrap();
        let swipe = request(
            r#"{"action": "swipe", "from": [200, 600], "to": [200, 300], "duration": 300}"#,
        );
        super::super::run_on(&mut target, "default", &swipe).unwrap();
        let rows = listed_rows(&mut target);
        let (n, row) = rows[rows.len() / 2].clone();
        sent.lock().unwrap().clear();
        let clicked = click_on(&mut target, &row);
        if moves_on {
            let failure = clicked.expect_err("the glide outlasts the wait");
            assert_eq!(
                failure.code, "target_still_moving",
                "{platform}: {failure:?}"
            );
            assert!(taps(&sent).is_empty(), "{platform}: nothing was tapped");
        } else {
            clicked.unwrap();
            let opened = query(
                &mut target,
                "wait",
                "visible",
                &format!("#detail-{n}"),
                1000,
            );
            assert!(opened.is_ok(), "{platform}: row {n} opened: {opened:?}");
        }
    }
}

/// Design D2 of action-verdicts (task 3.5): on this session's Simulator
/// Safari's More menu took its items with its last frame, 273 ms after
/// the frame before, and a settle right after the tap that opened it
/// ended in that pause, the tree its frames had changed unread, so the
/// listing right after held none of the items. On a fake Simulator's
/// menu board, whose menu takes its frame's full size 100 ms after the
/// tap and its items 300 ms after that, a settle right after the tap
/// ends only once the items are in, which the listing right after
/// names.
#[test]
fn a_settle_right_after_a_tap_ends_once_the_tree_holds_what_its_frames_showed() {
    let driver = FakeDriver::parse("ios").unwrap();
    let screen = ["PLACEHOLDER_SCREEN=menu"];
    let (mut target, _) = recorded(&driver, PLACEHOLDER, &screen);
    click_on(&mut target, "#placeholder-id-2").unwrap();
    let settle = json!({"action": "wait", "settle": true}).to_string();
    let settled = super::super::run_on(&mut target, "default", &request(&settle)).unwrap();
    assert_eq!(settled.data["settled"], true, "{}", settled.data);
    let listing = super::super::run_on(
        &mut target,
        "default",
        &request(r#"{"action": "snapshot", "interactive": true}"#),
    )
    .unwrap()
    .into_data();
    let text = listing["snapshot"].as_str().unwrap_or_default();
    assert!(
        text.contains("placeholder-item-1") && text.contains("placeholder-item-3"),
        "the menu's items, after the settle {}:\n{text}",
        settled.data
    );
}

/// Design D6 of action-verdicts: a plain scroll whose list moves as far
/// as the finger and no farther comes to rest as its last stroke ends,
/// so it answers one quiet window after that stroke, saying the content
/// moved on for no time after it, on both platforms.
#[test]
fn a_plain_scroll_without_a_glide_answers_one_quiet_window_after_its_stroke() {
    for platform in ["android", "ios"] {
        let mut target = login_on(platform, Typing::Whole, Duration::ZERO);
        click_on(&mut target, "#tab-list").unwrap();
        let settle = json!({"action": "wait", "settle": true}).to_string();
        super::super::run_on(&mut target, "default", &request(&settle)).unwrap();
        let started = Instant::now();
        let scrolled =
            scroll_with(&mut target, json!({"direction": "down", "amount": 300})).unwrap();
        let data = &scrolled.data;
        assert_eq!(data["settled"], true, "{platform}: {data}");
        let moved_on = data["movedOnMs"].as_f64().unwrap_or(-1.0);
        assert!((0.0..20.0).contains(&moved_on), "{platform}: {data}");
        assert!(
            started.elapsed() >= DEFAULT_QUIET_WINDOW,
            "{platform}: a quiet window after the stroke, not {:?}",
            started.elapsed()
        );
    }
}
