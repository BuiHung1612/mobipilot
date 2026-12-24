//! Batch execution (spec `agent-cli`: Batch execution), as agent-browser's
//! `batch`: quoted command strings or a JSON array of argv arrays on stdin,
//! `--bail` to stop at the first failure, and in JSON mode one array of
//! `{command, success, result, error, code?, warning?}`.

mod support;

use serde_json::{Value, json};
use support::{APP, TestEnv};

/// Whether the fake target shows its launcher, which `click @e2` leaves.
fn on_launcher(env: &TestEnv) -> bool {
    let listing = env.cli(&["snapshot", "-i"]).ok().stdout;
    listing.contains("- heading \"Home\"") && !listing.contains("login-submit")
}

#[test]
fn duration_aliases_work_inside_a_batch() {
    let env = TestEnv::start("android");
    let run = env
        .cli(&["--json", "batch", "wait --ms 1", "sleep 1", "snapshot -i"])
        .ok();
    let results = run.json();
    assert_eq!(results.as_array().unwrap().len(), 3);
    assert!(
        results
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["success"] == true)
    );
}

#[test]
fn batch_files_accept_argv_arrays_and_command_strings_without_shell_expansion() {
    let env = TestEnv::start("android");
    let path = env.path().join("commands.json");
    for input in [
        r#"[["wait", "1"], ["snapshot", "-i"]]"#,
        r#"["wait 1", "snapshot -i"]"#,
    ] {
        std::fs::write(&path, input).unwrap();
        let results = env
            .cli(&["--json", "batch", "--file", path.to_str().unwrap()])
            .ok()
            .json();
        assert_eq!(results.as_array().unwrap().len(), 2);
        assert!(
            results
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["success"] == true)
        );
    }
    std::fs::write(&path, r#"["fill 'unclosed"]"#).unwrap();
    assert!(
        env.cli(&["--json", "batch", "--file", path.to_str().unwrap()])
            .failed()
            .json()["error"]
            .as_str()
            .unwrap()
            .contains("unclosed")
    );
}

#[test]
fn a_bailing_batch_stops_after_the_failing_second_command() {
    let env = TestEnv::start("android");
    let run = env
        .cli(&[
            "--json",
            "batch",
            "--bail",
            "snapshot -i",
            "click @e99",
            "click @e2",
        ])
        .failed();
    let results = run.json();
    let results = results.as_array().expect("an array of results");
    assert_eq!(
        results.len(),
        2,
        "the third command did not run: {results:?}"
    );

    assert_eq!(results[0]["command"], json!(["snapshot", "-i"]));
    assert_eq!(results[0]["success"], true);
    assert!(
        results[0]["result"]["snapshot"]
            .as_str()
            .unwrap_or("")
            .contains("Fixture")
    );
    assert_eq!(results[0]["error"], Value::Null);

    assert_eq!(results[1]["command"], json!(["click", "@e99"]));
    assert_eq!(results[1]["success"], false);
    assert_eq!(results[1]["code"], "unknown_ref");
    assert!(results[1]["error"].as_str().unwrap_or("").contains("e99"));
    assert_eq!(results[1]["result"], json!({"dispatched": "no"}));

    assert!(on_launcher(&env), "click @e2 never ran");
}

#[test]
fn a_batch_without_bail_runs_every_command_and_still_fails() {
    let env = TestEnv::start("android");
    let run = env
        .cli(&["--json", "batch", "snapshot -i", "click @e99", "click @e2"])
        .failed();
    let results = run.json();
    let successes: Vec<&Value> = results
        .as_array()
        .expect("an array")
        .iter()
        .map(|r| &r["success"])
        .collect();
    assert_eq!(successes, [&json!(true), &json!(false), &json!(true)]);
    assert!(!on_launcher(&env), "click @e2 ran and opened the app");
}

#[test]
fn a_batch_reads_a_json_array_of_argv_arrays_from_stdin() {
    let env = TestEnv::start("android");
    let run = env
        .cli_stdin(
            &["--json", "batch"],
            r##"[["snapshot", "-i"], ["click", "@e2"], ["get", "text", "#login-status"]]"##,
        )
        .ok();
    let results = run.json();
    let results = results.as_array().expect("an array");
    assert_eq!(results.len(), 3);
    assert!(results.iter().all(|r| r["success"] == true), "{results:?}");
    assert_eq!(results[2]["result"]["text"], "Signed out");
}

#[test]
fn quoted_arguments_keep_their_spaces() {
    let env = TestEnv::start("android");
    let run = env
        .cli(&[
            "--json",
            "batch",
            &format!("open {APP}"),
            r##"fill #login-username "agent smith""##,
            "get text '#login-username'",
        ])
        .ok();
    let results = run.json();
    assert_eq!(
        results[1]["command"],
        json!(["fill", "#login-username", "agent smith"])
    );
    assert_eq!(results[2]["result"]["text"], "agent smith", "{results}");
}

#[test]
fn a_human_batch_prints_each_result_with_a_blank_line_between() {
    let env = TestEnv::start("android");
    let run = env.cli(&["batch", "snapshot -i", "click @e2"]).ok();
    let (listing, click) = run
        .stdout
        .split_once("\n\n")
        .expect("a blank line between the results");
    assert_eq!(
        listing,
        "- heading \"Home\" [id=launcher-title, ref=e1]\n- button \"Fixture\" [id=launcher-fixture, ref=e2]\n- button \"Settings\" [id=launcher-settings, ref=e3]"
    );
    assert!(
        click.starts_with("✓ Done (hit button \"Fixture\", dispatch "),
        "{click}"
    );
    assert_eq!(click.lines().count(), 1, "{click}");
    let failed = env
        .cli(&["batch", "--bail", "click @e2", "snapshot -i"])
        .failed();
    assert_eq!(failed.stdout, "");
    assert!(failed.stderr.contains("✗ "), "{}", failed.stderr);
}

#[test]
fn a_command_that_does_not_parse_is_a_failed_entry_with_a_code() {
    let env = TestEnv::start("android");
    let run = env
        .cli(&[
            "--json",
            "batch",
            &format!("open {APP}"),
            "frobnicate now",
            "fill 'x",
        ])
        .failed();
    let results = run.json();
    assert_eq!(results[0]["command"], json!(["frobnicate", "now"]));
    assert_eq!(results[0]["success"], false);
    assert_eq!(results[0]["code"], "unknown_command", "{results}");
    assert_eq!(results.as_array().unwrap().len(), 2);
    assert!(
        on_launcher(&env),
        "malformed suffix must not dispatch an earlier open"
    );
    assert_eq!(results[1]["success"], false);
    assert_eq!(
        results[1]["code"], "invalid_argument",
        "an unclosed quote: {results}"
    );
}

#[test]
fn a_batch_applies_its_global_flags_to_every_command() {
    let env = TestEnv::start("android");
    env.cli(&["--session", "alice", "batch", &format!("open {APP}")])
        .ok();
    let status = env.cli(&["--json", "status"]).ok().json();
    assert_eq!(
        status["data"]["targets"][0]["claimedBy"], "alice",
        "{status}"
    );
    let nested = env
        .cli(&["--json", "batch", "batch status"])
        .failed()
        .json();
    assert_eq!(nested[0]["code"], "invalid_argument", "{nested}");
}

#[test]
fn an_empty_batch_prints_an_empty_array() {
    let env = TestEnv::start("android");
    let run = env.cli_stdin(&["--json", "batch"], "[]").ok();
    assert_eq!(run.stdout, "[]\n");
    let invalid = env
        .cli_stdin(&["--json", "batch"], "{\"not\": \"an array\"}")
        .failed();
    assert_eq!(invalid.json()["code"], "invalid_argument");
}

/// A batch on the fixture's list tab, whose rows "Row 1" and up show only
/// there; expectations wait at most 300 ms, so that a failing one is quick.
fn on_login(env: &TestEnv) {
    env.cli(&["open", APP]).ok();
}

const QUICK: [&str; 2] = ["--default-timeout", "300"];

#[test]
fn a_step_that_shows_its_expected_text_lets_the_batch_go_on() {
    let env = TestEnv::start("android");
    on_login(&env);
    let mut line = vec!["--json"];
    line.extend(QUICK);
    line.extend([
        "batch",
        "click '#tab-list' --expect 'Row 1'",
        "click '#tab-login' --expect-gone 'Row 1'",
        "get text '#login-status'",
    ]);
    let results = env.cli(&line).ok().json();
    let successes: Vec<&Value> = results
        .as_array()
        .expect("an array")
        .iter()
        .map(|r| &r["success"])
        .collect();
    assert_eq!(successes, [&json!(true); 3], "{results}");
}

#[test]
fn a_step_whose_expected_text_does_not_show_stops_the_batch_and_names_the_screen() {
    let env = TestEnv::start("android");
    on_login(&env);
    let mut line = vec!["--json"];
    line.extend(QUICK);
    line.extend([
        "batch",
        "click '#tab-list' --expect 'Never there'",
        "click '#tab-login'",
    ]);
    let results = env.cli(&line).failed().json();
    let results = results.as_array().expect("an array");
    assert_eq!(results.len(), 1, "no --bail needed: {results:?}");
    assert_eq!(results[0]["success"], false);
    assert_eq!(results[0]["code"], "expectation_failed", "{results:?}");
    let error = results[0]["error"].as_str().unwrap_or_default();
    assert!(error.contains("Never there"), "{error}");
    assert!(
        error.contains("Row 1"),
        "the message gives the screen as it is: {error}"
    );
    let listing = env.cli(&["snapshot", "-i"]).ok().stdout;
    assert!(listing.contains("Row 1"), "the second step never ran");
}

#[test]
fn a_step_whose_text_stays_on_screen_fails_its_expect_gone() {
    let env = TestEnv::start("android");
    on_login(&env);
    let mut line = vec!["--json"];
    line.extend(QUICK);
    line.extend(["batch", "click '#tab-list' --expect-gone 'Row 1'"]);
    let results = env.cli(&line).failed().json();
    assert_eq!(results[0]["code"], "expectation_failed", "{results}");
    assert!(
        results[0]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("still"),
        "{results}"
    );
}

#[test]
fn an_action_outside_a_batch_takes_the_same_expectations() {
    let env = TestEnv::start("android");
    on_login(&env);
    let run = env
        .cli(&[
            "--default-timeout",
            "300",
            "--json",
            "click",
            "#tab-list",
            "--expect",
            "Never there",
        ])
        .failed();
    assert_eq!(run.json()["code"], "expectation_failed");
}

#[test]
fn the_last_step_of_a_batch_answers_with_the_screen_s_delta() {
    let env = TestEnv::start("android");
    on_login(&env);
    let run = env.cli_env(
        &["batch", "click '#tab-list'", "click '#tab-login'"],
        &[("MOBIPILOT_NO_DELTA", "0")],
    );
    let out = run.ok().stdout;
    let (first, last) = out.split_once("\n\n").expect("two results");
    assert_eq!(
        first.lines().count(),
        1,
        "a middle step stays one line: {first}"
    );
    assert!(
        last.lines().count() > 1,
        "the last step lists the screen: {last}"
    );
}

#[test]
fn mixed_device_and_session_steps_never_get_folded_onto_the_first_target() {
    let env = TestEnv::start("android:A,android:B");
    let r = env
        .cli(&[
            "--json",
            "batch",
            &format!("open {APP} --device A --session red"),
            "snapshot -i --device B --session blue",
        ])
        .ok()
        .json();
    assert_eq!(r.as_array().unwrap().len(), 2);
    assert!(
        r[1]["result"]["snapshot"]
            .as_str()
            .unwrap()
            .contains("launcher-fixture"),
        "{r}"
    );
    let targets = env.cli(&["--json", "status"]).ok().json()["data"]["targets"]
        .as_array()
        .unwrap()
        .clone();
    for (id, session) in [("A", "red"), ("B", "blue")] {
        let t = targets.iter().find(|v| v["id"] == id).unwrap();
        assert_eq!(t["claimedBy"], session);
    }
}
