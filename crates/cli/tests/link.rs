//! `link` (change `link-command`): a URL delivered to the target, the
//! `Open in` alert of an iOS Simulator confirmed unless `--no-confirm`, the
//! screen settled and listed, and the codes of a link nothing handles.

mod support;

use support::{APP, TestEnv};

#[test]
fn a_link_on_android_opens_the_screen_it_names_and_claims_the_app() {
    let env = TestEnv::start("android");
    let run = env.cli(&["link", "fixture://system"]).ok();
    let first = run.stdout.lines().next().unwrap_or_default();
    assert!(
        first.starts_with(&format!(
            "✓ Linked fixture://system, {APP} in front on emulator-5554"
        )),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("id=system-permission"),
        "{}",
        run.stdout
    );
    let status = env.cli(&["--json", "status"]).ok().json();
    assert_eq!(status["data"]["targets"][0]["app"], APP, "{status}");
}

#[test]
fn a_link_on_ios_confirms_the_open_in_alert_and_says_so() {
    let env = TestEnv::start("ios");
    let reply = env.cli(&["--json", "link", "fixture://list"]).ok().json();
    let data = &reply["data"];
    assert_eq!(data["linked"], "fixture://list", "{reply}");
    assert_eq!(data["confirmed"], true, "{reply}");
    assert_eq!(data["app"], APP, "{reply}");
    assert_eq!(data["settled"], true, "{reply}");
    assert!(
        data["snapshot"].as_str().unwrap_or("").contains("row-"),
        "{reply}"
    );
    assert!(data.get("alert").is_none(), "{reply}");
    let human = env.cli(&["link", "fixture://big"]).ok().stdout;
    assert!(
        !human.contains("confirmed"),
        "the alert comes once: {human}"
    );
}

#[test]
fn no_confirm_leaves_the_alert_in_front() {
    let env = TestEnv::start("ios");
    let run = env
        .cli(&["--json", "link", "fixture://list", "--no-confirm"])
        .ok();
    let reply = run.json();
    let data = &reply["data"];
    assert_eq!(data["confirmed"], false, "{reply}");
    assert!(
        data["alert"].as_str().unwrap_or("").contains("Open in"),
        "{reply}"
    );
    assert!(
        run.stderr.is_empty() || run.stderr.contains("Open in"),
        "{}",
        run.stderr
    );
    let listing = env.cli(&["snapshot", "-i"]).ok().stdout;
    assert!(listing.contains("Open"), "the alert is still up: {listing}");
}

#[test]
fn explicit_driver_rejection_is_no_handler_even_with_a_destination() {
    for fake in ["android", "ios"] {
        let env = TestEnv::start(fake);
        let reply = env
            .cli(&[
                "--json",
                "link",
                "fixture://system",
                "--app",
                "not.a.fixture",
                "--wait-for",
                "#system-permission",
            ])
            .failed()
            .json();
        assert_eq!(reply["code"], "no_handler", "{fake}: {reply}");
        assert_ne!(reply["data"]["delivery"], "accepted", "{reply}");
    }
}

#[test]
fn accepted_without_an_observed_effect_is_not_a_driver_rejection() {
    let env = TestEnv::start("ios");
    let reply = env
        .cli(&["--json", "link", "nothing-registers-this://x"])
        .failed()
        .json();
    assert_eq!(reply["code"], "link_unconfirmed", "{reply}");
    assert_eq!(reply["data"]["delivery"], "accepted", "{reply}");
    assert_eq!(reply["data"]["observation"], "unchanged", "{reply}");
}

#[test]
fn waiting_for_a_marker_succeeds_on_the_screen_already_in_front() {
    let env = TestEnv::start("ios");
    env.cli(&["link", "fixture://system"]).ok();
    let reply = env
        .cli(&[
            "--json",
            "link",
            "fixture://system",
            "--app",
            APP,
            "--wait-for",
            "#system-permission",
        ])
        .ok()
        .json();
    assert_eq!(reply["data"]["app"], APP, "{reply}");
    assert_eq!(reply["data"]["confirmed"], false, "{reply}");
    assert!(
        reply["data"]["snapshot"]
            .as_str()
            .unwrap()
            .contains("system-permission"),
        "{reply}"
    );
}

#[test]
fn a_delayed_first_use_alert_and_destination_are_observed_with_one_link() {
    // Both the alert and its eventual route appear after the one-second
    // first-effect watch. The link itself is sent only once.
    let env = TestEnv::start_with("ios", &[("MOBIPILOT_FAKE_LATENCY_MS", "1400")]);
    let reply = env
        .cli(&[
            "--json",
            "link",
            "fixture://system",
            "--wait-for",
            "#system-permission",
            "--timeout",
            "8000",
        ])
        .ok()
        .json();
    assert_eq!(reply["data"]["confirmed"], true, "{reply}");
    assert_eq!(reply["data"]["app"], APP, "{reply}");
    assert!(
        reply["data"]["snapshot"]
            .as_str()
            .unwrap()
            .contains("system-permission"),
        "{reply}"
    );
    assert!(
        reply["data"]["elapsedMs"].as_f64().unwrap() >= 1000.0,
        "{reply}"
    );
}

#[test]
fn an_unrelated_screen_change_does_not_satisfy_the_destination() {
    let env = TestEnv::start("ios");
    let reply = env
        .cli(&[
            "--json",
            "link",
            "fixture://list",
            "--wait-for",
            "#system-permission",
            "--timeout",
            "1500",
        ])
        .failed()
        .json();
    assert_eq!(reply["code"], "link_unconfirmed", "{reply}");
    assert_eq!(reply["data"]["delivery"], "accepted", "{reply}");
    assert_eq!(
        reply["data"]["observation"], "target_not_observed",
        "{reply}"
    );
    assert_eq!(reply["data"]["waitFor"], "#system-permission", "{reply}");
    assert!(env.cli(&["snapshot", "-i"]).ok().stdout.contains("row-"));
}

#[test]
fn transient_refs_are_refused_before_the_first_link_is_dispatched() {
    let env = TestEnv::start("ios");
    let reply = env
        .cli(&["--json", "link", "fixture://system", "--wait-for", "@e1"])
        .failed()
        .json();
    assert_eq!(reply["code"], "invalid_argument", "{reply}");
    let first = env.cli(&["--json", "link", "fixture://system"]).ok().json();
    assert_eq!(first["data"]["confirmed"], true, "{first}");
}

#[test]
fn expect_noop_turns_a_link_that_changes_nothing_into_a_success_and_a_change_into_a_failure() {
    let env = TestEnv::start("ios");
    let reply = env
        .cli(&[
            "--json",
            "link",
            "nothing-registers-this://x",
            "--expect-noop",
        ])
        .ok()
        .json();
    assert_eq!(reply["data"]["noop"], true, "{reply}");
    let human = env
        .cli(&["link", "nothing-registers-this://x", "--expect-noop"])
        .ok()
        .stdout;
    assert!(human.contains("changed nothing, as expected"), "{human}");
    let changed = env
        .cli(&["--json", "link", "fixture://list", "--expect-noop"])
        .failed()
        .json();
    assert_eq!(changed["code"], "unexpected_change", "{changed}");
}

#[test]
fn a_string_that_is_no_url_is_refused_before_the_target_is_touched() {
    let env = TestEnv::start("android");
    for bad in ["not a url", "orders", "://x", "fixture://list\n"] {
        let reply = env.cli(&["--json", "link", bad]).failed().json();
        assert_eq!(reply["code"], "invalid_argument", "{bad}: {reply}");
    }
}

#[test]
fn link_encodes_spaces_without_changing_existing_escapes_or_query_delimiters() {
    let env = TestEnv::start("android");
    let reply = env
        .cli(&[
            "--json",
            "link",
            "fixture://list?q=Rose Allure%20Set&tag=a+b",
        ])
        .ok()
        .json();
    assert_eq!(
        reply["data"]["linked"],
        "fixture://list?q=Rose%20Allure%20Set&tag=a+b"
    );
}

#[test]
fn link_runs_in_a_batch_and_app_names_the_handler() {
    let env = TestEnv::start("android");
    let run = env
        .cli(&[
            "--json",
            "batch",
            "--bail",
            "link fixture://list --app dev.mobipilot.fixture.compose",
        ])
        .ok();
    let results = run.json();
    assert_eq!(results[0]["success"], true, "{results}");
    assert_eq!(
        results[0]["result"]["app"], "dev.mobipilot.fixture.compose",
        "{results}"
    );
}
