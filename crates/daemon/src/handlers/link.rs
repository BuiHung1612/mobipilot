//! `link`: a URL delivered to the target as a deep link, the `Open in`
//! alert of an iOS Simulator confirmed, the screen settled and listed
//! (change `link-command`).

use std::time::{Duration, Instant};

use mirror::backend::Owner;
use mirror::{Condition, MirrorError, Selector, SettleOptions, Signals, SnapshotOptions};
use serde_json::{Value, json};

use super::aim::{self, Aim};
use super::{
    Call, DEFAULT_TIMEOUT, FirstTree, bounded, first_tree, front_of, millis, origin, settle_max,
    view,
};
use crate::driver::Platform;
use crate::wire::{Failure, Success, arg, code, needed};
use crate::worker::{Attached, Outcome};

/// What the `Open in` alert's buttons are called in the languages iOS
/// ships in, compared to a button's whole name, lowercased: only a
/// fallback for an alert whose two buttons do not say which confirms. Never
/// a match on the alert's title, which names the app.
const CANCEL: &[&str] = &[
    "cancel",
    "hủy",
    "annuler",
    "abbrechen",
    "cancelar",
    "annulla",
    "キャンセル",
    "取消",
    "취소",
    "avbryt",
    "annuleren",
    "отмена",
    "iptal",
];
const OPEN: &[&str] = &[
    "open",
    "mở",
    "ouvrir",
    "öffnen",
    "abrir",
    "apri",
    "開く",
    "打开",
    "打開",
    "열기",
    "öppna",
    "openen",
    "открыть",
    "aç",
];

fn is_word(name: &str, words: &[&str]) -> bool {
    let name = name.trim().to_lowercase();
    words.contains(&name.as_str())
}

/// The ref of the button that confirms the alert `buttons` (ref, name)
/// belong to: a button named with an Open word, else the one that is not
/// Cancel of an alert of exactly two buttons one of which is Cancel. A
/// dialog that is neither, a permission alert, has none, so `link` leaves it
/// in front.
pub(crate) fn confirm_button<'a>(buttons: &[(&'a str, &str)]) -> Option<&'a str> {
    if let Some((reference, _)) = buttons.iter().find(|(_, name)| is_word(name, OPEN)) {
        return Some(reference);
    }
    match buttons {
        [(a, first), (b, second)] => match (is_word(first, CANCEL), is_word(second, CANCEL)) {
            (true, false) => Some(b),
            (false, true) => Some(a),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `url` is `scheme:` and something after it, with no whitespace or
/// control character.
fn valid_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        && !rest.is_empty()
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// The app in front and whether it is an app: not system UI.
fn front(target: &mut Attached) -> Result<(String, bool), Failure> {
    let probe = SnapshotOptions {
        interactive: true,
        max_depth: Some(1),
        scope: None,
    };
    let snapshot = target.mirror.snapshot(&probe)?;
    let app = matches!(snapshot.foreground, Owner::Target);
    Ok((origin(&snapshot), app))
}

fn interactive() -> ::wire::Snapshot {
    ::wire::Snapshot {
        interactive: true,
        ..::wire::Snapshot::default()
    }
}

/// Refs belong to the old tree. Validate a stable destination marker before
/// dispatch; its presence verifies the screen, not that the URL changed it.
struct Destination<'a> {
    selector: Selector,
    marker: &'a str,
    app: Option<&'a str>,
}

fn destination(args: &::wire::Link) -> Result<Option<Destination<'_>>, Failure> {
    let Some(marker) = args.wait_for.as_deref() else {
        return Ok(None);
    };
    if args.expect_noop {
        return Err(Failure::new(
            code::INVALID_ARGUMENT,
            "use waitFor or expectNoop, not both",
        ));
    }
    let selector = match Aim::parse(marker)? {
        Aim::Select(selector) => selector,
        Aim::Exact(text) => aim::exact(&text),
        Aim::Ref(_) => {
            return Err(Failure::new(
                code::INVALID_ARGUMENT,
                "waitFor needs a destination selector such as id=orders-title, not a ref from a previous screen",
            ));
        }
    };
    Ok(Some(Destination {
        selector,
        marker,
        app: args.app.as_deref(),
    }))
}

fn unconfirmed(observation: &str, marker: Option<&str>) -> Failure {
    let mut data = json!({"delivery": "accepted", "observation": observation});
    let cause = if let Some(marker) = marker {
        data["waitFor"] = marker.into();
        "the requested screen marker was not observed"
    } else {
        "no change was observed; the destination might already be open"
    };
    Failure::new(
        code::LINK_UNCONFIRMED,
        format!("the OS accepted the URL once, but {cause}; inspect the screen or wait for a destination marker without sending the URL again"),
    ).with_data(data)
}

/// A route or its first-use confirmation can arrive after the ordinary
/// first-effect watch. Only observe after dispatch, except to confirm the
/// same Open in dialog at most once. An unrelated change never satisfies a marker.
fn wait_destination(
    target: &mut Attached,
    call: &Call,
    expected: &Destination<'_>,
    by: Instant,
    auto_confirm: bool,
    confirmed: &mut bool,
) -> Result<(), Failure> {
    target.catch_up()?;
    loop {
        let left = by.saturating_duration_since(Instant::now());
        let check_alert = auto_confirm && !*confirmed;
        let slice = if check_alert {
            left.min(Duration::from_millis(250))
        } else {
            left
        };
        match target
            .mirror
            .wait(&expected.selector, Condition::Appear, slice)
        {
            Ok(_) => {
                if let Some(required) = expected.app {
                    let (name, is_app) = front(target)?;
                    if !is_app || name != required {
                        // A common label on another app's screen is not proof.
                        let now = Instant::now();
                        if now >= by {
                            return Err(unconfirmed("wrong_foreground", Some(expected.marker)));
                        }
                        target
                            .mirror
                            .run_until((now + Duration::from_millis(100)).min(by))?;
                        continue;
                    }
                }
                return Ok(());
            }
            Err(MirrorError::WaitTimeout { .. }) if Instant::now() >= by => {
                return Err(unconfirmed("target_not_observed", Some(expected.marker)));
            }
            Err(MirrorError::WaitTimeout { .. }) => {
                if check_alert && confirm_alert(target, call, by)? {
                    *confirmed = true;
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn confirm_alert(target: &mut Attached, call: &Call, by: Instant) -> Result<bool, Failure> {
    if Instant::now() >= by || target.mirror.system_dialog().is_none() {
        return Ok(false);
    }
    let listing = view::snapshot(target, call, &interactive())?;
    let Some(button) = alert_button(&listing) else {
        return Ok(false);
    };
    let Some(left) = by.checked_duration_since(Instant::now()) else {
        return Ok(false);
    };
    super::act::click(
        target,
        call,
        &::wire::Click {
            target: Some(format!("@{button}")),
            timeout: Some(left.as_millis() as u64).into(),
            ..::wire::Click::default()
        },
    )?;
    Ok(true)
}

pub(super) fn link(target: &mut Attached, call: &Call, args: &::wire::Link) -> Outcome {
    let session = call.session.as_str();
    target.session(session).stuck = None;
    let raw = needed("link", "url", &args.url)?;
    let encoded = raw.replace(' ', "%20");
    let url = encoded.as_str();
    if !valid_url(url) {
        return Err(Failure::new(
            code::INVALID_ARGUMENT,
            format!("{url:?} is not a URL: give a scheme, a colon and the rest, as myapp://orders"),
        ));
    }
    let explicit = arg("timeout", &args.timeout)?
        .map(|ms| bounded("timeout", ms))
        .transpose()?;
    settle_max(&args.timeout)?;
    let expected = destination(args)?;
    let started = Instant::now();
    let by = started + explicit.unwrap_or(DEFAULT_TIMEOUT);
    let signals = if args.tree_only {
        Signals::TreeOnly
    } else {
        Signals::TreeAndFrames
    };
    let ios = target.info.platform == Platform::Ios;
    let before = front_of(target)?;
    // An iPhone's URL goes to an app by bundle id, so the one in front is
    // the default; the Simulator and Android ignore or name it themselves.
    let fronting = if ios && args.app.is_none() {
        Some(front(target)?)
            .filter(|(_, is_app)| *is_app)
            .map(|(app, _)| app)
    } else {
        None
    };
    if let Some(input) = target.input_session.as_mut() {
        let _ = input.start();
    }
    target.mirror.note_window_change();
    let delivering = Instant::now();
    target
        .apps
        .open_url(url, args.app.as_deref().or(fronting.as_deref()), by)?;
    let mut settle = settle_by(target, Some(delivering), (started, explicit), signals)?;
    let auto_confirm = ios && !args.no_confirm;
    let mut confirmed = auto_confirm && confirm_alert(target, call, by)?;
    if confirmed {
        settle = settle_by(target, Some(Instant::now()), (started, explicit), signals)?;
    }
    if let Some(expected) = &expected {
        wait_destination(target, call, expected, by, auto_confirm, &mut confirmed)?;
        // The first settle may describe the screen before a delayed route.
        // Settle the one just observed without a second first-effect wait.
        settle = settle_by(target, None, (started, Some(by - started)), signals)?;
    }
    let mut dialog = target.mirror.system_dialog();
    let (app, is_app) = front(target)?;
    let noop = expected.is_none()
        && !confirmed
        && dialog.is_none()
        && settle.changes == 0
        && app == before;
    if args.expect_noop && !noop {
        return Err(Failure::new(
            code::UNEXPECTED_CHANGE,
            format!(
                "{url} was expected to change nothing, but the screen changed ({} changes, {app} in front); take a snapshot to see it",
                settle.changes
            ),
        ));
    }
    if ios && noop && !args.expect_noop {
        return Err(unconfirmed("unchanged", None));
    }
    // A cold-started app answers with its launch splash, which lists nothing
    // to act on: wait, within the call's bound, for the first screen with
    // content, then settle on it. One probe costs a read when the screen has
    // content already.
    let mut splash = false;
    if is_app
        && !app.is_empty()
        && dialog.is_none()
        && matches!(
            first_tree(target, &app, None, Instant::now())?,
            FirstTree::Splash
        )
    {
        match first_tree(target, &app, None, by)? {
            FirstTree::Shown(_) => {
                settle = settle_by(target, Some(Instant::now()), (started, explicit), signals)?;
                dialog = target.mirror.system_dialog();
            }
            _ => splash = true,
        }
    }
    let named = args
        .app
        .clone()
        .filter(|_| is_app)
        .unwrap_or_else(|| app.clone());
    if is_app && !named.is_empty() {
        target.session(session).app = Some(named.clone());
        target.set_app(Some(named));
    }
    let elapsed = delivering.elapsed();
    let listed = view::snapshot(target, call, &interactive())?;
    let mut data: Value = match &listed.written {
        Some(json) => serde_json::from_str(json).map_err(|e| Failure::internal(e.to_string()))?,
        None => listed.data.clone(),
    };
    data["linked"] = url.into();
    data["app"] = app.clone().into();
    data["confirmed"] = confirmed.into();
    data["settled"] = settle.settled.into();
    if noop {
        data["noop"] = true.into();
    }
    data["elapsedMs"] = millis(elapsed).into();
    let mut warnings: Vec<String> = listed.warning.into_iter().collect();
    if splash {
        warnings.push(format!(
            "{app} showed only its launch splash until the call's bound; wait for one of its elements before you act"
        ));
    }
    if let Some(dialog) = &dialog {
        data["alert"] = json!(dialog);
        warnings.push(format!(
            "{dialog} stands in front of {app}; answer it before you act on the app: a snapshot lists its buttons"
        ));
    } else if !settle.settled {
        warnings.push("the screen did not settle; wait --settle before you act on it".to_owned());
    }
    Ok(Success::new(data).warn((!warnings.is_empty()).then(|| warnings.join("; "))))
}

/// The ref of the confirming button of the alert `listing`, the snapshot's
/// reply, lists.
fn alert_button(listing: &Success) -> Option<String> {
    let value: Value = match &listing.written {
        Some(json) => serde_json::from_str(json).ok()?,
        None => listing.data.clone(),
    };
    let refs = value["refs"].as_object()?;
    let buttons: Vec<(&str, &str)> = refs
        .iter()
        .filter(|(_, node)| node["role"] == "button")
        .map(|(reference, node)| {
            (
                reference.trim_start_matches('@'),
                node["name"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    confirm_button(&buttons).map(str::to_owned)
}

struct Settled {
    settled: bool,
    changes: u64,
}

fn settle_by(
    target: &mut Attached,
    since: Option<Instant>,
    (started, explicit): (Instant, Option<std::time::Duration>),
    signals: Signals,
) -> Result<Settled, Failure> {
    let max = match explicit {
        Some(total) => (started + total).saturating_duration_since(Instant::now()),
        None => mirror::DEFAULT_SETTLE_MAX,
    };
    let options = SettleOptions {
        max,
        signals,
        ..SettleOptions::default()
    };
    let by = explicit.map(|total| started + total);
    let (settle, _) = view::settle_after(target, since, (&options, by))?;
    Ok(Settled {
        settled: settle.settled,
        changes: settle.tree_changes + settle.frame_changes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::{AppControl, AttachOptions, Driver, DriverError, Launch, Launched};
    use crate::fake::FakeDriver;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    /// Count at the delivery boundary: an idempotent fake UI alone would
    /// conceal an incorrect second open_url call.
    struct Counted(Box<dyn AppControl>, Arc<AtomicUsize>);

    impl AppControl for Counted {
        fn launch(
            &mut self,
            app: &str,
            how: &Launch,
            deadline: Instant,
        ) -> Result<Launched, DriverError> {
            self.0.launch(app, how, deadline)
        }
        fn open_url(
            &mut self,
            url: &str,
            app: Option<&str>,
            deadline: Instant,
        ) -> Result<(), DriverError> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.open_url(url, app, deadline)
        }
        fn terminate(&mut self, app: &str) -> Result<(), DriverError> {
            self.0.terminate(app)
        }
    }

    #[test]
    fn every_route_is_dispatched_once_even_when_not_observed_or_delayed() {
        let driver = FakeDriver::parse("ios")
            .unwrap()
            .with_latency(Duration::from_millis(1400));
        let info = driver.discover().unwrap().remove(0);
        let mut attached = driver.attach(&info, &AttachOptions::default()).unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        attached.apps = Box::new(Counted(attached.apps, count.clone()));
        let mut target = Attached::new(&info, attached, &Arc::new(Mutex::default()));
        let cases = [
            (
                json!({"action":"link","url":"fixture://system","app":"not.a.fixture","waitFor":"#system-permission"}),
                Some(code::NO_HANDLER),
            ),
            (
                json!({"action":"link","url":"fixture://system","waitFor":"#system-permission","timeout":8000}),
                None,
            ),
            (
                json!({"action":"link","url":"fixture://system","waitFor":"#system-permission"}),
                None,
            ),
            (
                json!({"action":"link","url":"fixture://system","waitFor":"#not-a-screen","timeout":500}),
                Some(code::LINK_UNCONFIRMED),
            ),
        ];
        for (i, (args, error)) in cases.iter().enumerate() {
            let req = crate::wire::parse(&args.to_string()).unwrap();
            let result = super::super::run_on(&mut target, "default", &req);
            assert_eq!(
                result.as_ref().err().map(|e| e.code.as_str()),
                *error,
                "{args}: {result:?}"
            );
            assert_eq!(count.load(Ordering::Relaxed), i + 1, "{args}: redispatched");
        }
    }

    #[test]
    fn the_confirming_button_is_the_open_one_or_the_other_of_cancel_and_one() {
        assert_eq!(
            confirm_button(&[("e1", "Cancel"), ("e2", "Open")]),
            Some("e2")
        );
        assert_eq!(confirm_button(&[("e1", "Mở"), ("e2", "Hủy")]), Some("e1"));
        assert_eq!(
            confirm_button(&[("e1", "Abbrechen"), ("e2", "Weiter")]),
            Some("e2")
        );
        assert_eq!(
            confirm_button(&[("e1", "Weiter"), ("e2", "Abbrechen")]),
            Some("e1")
        );
    }

    #[test]
    fn a_permission_alert_has_no_confirming_button() {
        assert_eq!(
            confirm_button(&[("e1", "Allow While Using App"), ("e2", "Don’t Allow")]),
            None
        );
        assert_eq!(
            confirm_button(&[("e1", "Allow Once"), ("e2", "Allow"), ("e3", "Don’t Allow")]),
            None
        );
        assert_eq!(confirm_button(&[("e1", "Open Settings")]), None);
    }

    #[test]
    fn a_url_is_a_scheme_a_colon_and_the_rest_without_blanks() {
        for good in [
            "myapp://orders",
            "https://a.test/b?c=d&e=f",
            "tel:+123",
            "a+b.c-d:x",
        ] {
            assert!(valid_url(good), "{good}");
        }
        for bad in [
            "orders",
            "://x",
            "1a://x",
            "a:",
            "a b://x",
            "fixture://a b",
            "a://x\n",
        ] {
            assert!(!valid_url(bad), "{bad:?}");
        }
    }
}
