//! Bounded checkpoints through the MCP stdio entry point on an offline fixture.

mod support;

use serde_json::{Value, json};
use support::{Raw, TestEnv, is_error, ok, text};

const APP: &str = "dev.mobipilot.placeholder";
const DEVICE: &str = "fake-checkpoint";
const SESSION: &str = "checkpoint-test";

fn envelope(mut args: Value) -> Value {
    args["device"] = json!(DEVICE);
    args["session"] = json!(SESSION);
    args
}

fn test_case(case: &str) -> (TestEnv, Raw) {
    let env = TestEnv::start_with(
        "android:fake-checkpoint",
        &[("MOBIPILOT_FAKE_LATENCY_MS", "25")],
    );
    let mut client = Raw::spawn_with(&env, &["--structured", "--call-timeout", "20"]);
    ok(&client.call(
        "open",
        envelope(json!({
            "app": APP,
            "env": ["PLACEHOLDER_SCREEN=search", format!("PLACEHOLDER_SEARCH_CASE={case}")],
            "wait": true, "relaunch": true, "timeout": 3000
        })),
    ));
    (env, client)
}

fn open_search() -> Value {
    json!({"tool":"click","selector":"#bench-open-search","expect":"Search fixture ready"})
}

fn checkpoint() -> Value {
    json!({
        "tool":"checkpoint",
        "app":APP,
        "trigger":"#bench-run-search",
        "cases":[
            {"name":"found","selector":"#checkpoint-found","verdict":"pass"},
            {"name":"empty","selector":"#checkpoint-empty","verdict":"pass"},
            {"name":"retryable","selector":"#checkpoint-retryable","verdict":"needs_agent"},
            {"name":"bad","selector":"#checkpoint-failed","verdict":"fail"}
        ],
        "recovery":{"on":"retryable","selector":"#bench-retry-search"},
        "timeout":900
    })
}

fn run(client: &mut Raw) -> Value {
    client.call(
        "batch",
        envelope(json!({"steps":[open_search(),checkpoint()]})),
    )
}

fn count(client: &mut Raw, requests: u8) {
    let listing = ok(&client.call("snapshot", envelope(json!({"full":true}))));
    assert!(
        listing
            .lines()
            .any(|line| line.contains("id=bench-search-requests")
                && line.contains(&format!("{:?}", format!("Search requests: {requests}")))),
        "independent fixture counter did not match: {listing}"
    );
}

fn step(result: &Value) -> &Value {
    let steps = result["structuredContent"]["steps"]
        .as_array()
        .or_else(|| result["_meta"]["steps"].as_array())
        .unwrap_or_else(|| panic!("missing checkpoint: {result}"));
    assert_eq!(steps.len(), 2, "{result}");
    &steps[1]
}

#[test]
fn checkpoint_takes_exactly_one_search_on_found_and_empty() {
    for mode in ["found", "empty"] {
        let (_env, mut client) = test_case(mode);
        let result = run(&mut client);
        assert!(!is_error(&result), "mode {mode}: {result}");
        let step = step(&result);
        assert_eq!(step["checkpoint"]["outcome"], mode, "{result}");
        assert_eq!(step["checkpoint"]["verdict"], "pass", "{result}");
        assert_eq!(
            step["checkpoint"]["recoveryDispatch"], "not_dispatched",
            "{result}"
        );
        assert_eq!(step["receipt"]["verification"], "confirmed", "{result}");
        count(&mut client, 1);
    }
}

#[test]
fn checkpoint_recovers_once_and_verifies_a_different_terminal_marker() {
    let (_env, mut client) = test_case("retry");
    let result = run(&mut client);
    assert!(!is_error(&result), "{result}");
    let step = step(&result);
    assert_eq!(step["checkpoint"]["outcome"], "empty", "{result}");
    assert_eq!(
        step["checkpoint"]["recoveryDispatch"], "accepted",
        "{result}"
    );
    assert_eq!(
        step["checkpoint"]["triggerDispatch"], "accepted",
        "{result}"
    );
    assert_eq!(step["checkpoint"]["recovered"], true, "{result}");
    count(&mut client, 2);
}

#[test]
fn ambiguity_stale_and_persistent_markers_never_allow_an_extra_tap() {
    for (mode, code, requests) in [
        ("both", "checkpoint_ambiguous", 1),
        ("duplicate", "checkpoint_ambiguous", 1),
        ("stale", "checkpoint_stale", 0),
        ("persistent", "checkpoint_timeout", 2),
        ("loading", "checkpoint_timeout", 1),
    ] {
        let (_env, mut client) = test_case(mode);
        let result = run(&mut client);
        assert!(is_error(&result), "mode {mode}: {result}");
        let step = step(&result);
        assert_eq!(step["code"], code, "mode {mode}: {result}");
        assert_eq!(step["checkpoint"]["verdict"], "needs_agent", "{result}");
        assert_ne!(step["receipt"]["verification"], "confirmed", "{result}");
        count(&mut client, requests);
    }
}

#[test]
fn foreground_drift_stops_and_known_non_pass_is_not_an_operational_failure() {
    let (_env, mut client) = test_case("drift");
    let drift = run(&mut client);
    assert!(is_error(&drift), "{drift}");
    assert_eq!(step(&drift)["code"], "not_in_front", "{drift}");
    assert_eq!(
        step(&drift)["checkpoint"]["triggerDispatch"],
        "accepted",
        "{drift}"
    );
    assert_eq!(
        step(&drift)["checkpoint"]["recoveryDispatch"],
        "not_dispatched",
        "{drift}"
    );
    let (_env, mut client) = test_case("failed");
    let fail = run(&mut client);
    assert!(is_error(&fail), "{fail}");
    assert_eq!(step(&fail)["code"], "checkpoint_failed", "{fail}");
    assert_eq!(step(&fail)["checkpoint"]["verdict"], "fail", "{fail}");
    assert_eq!(
        step(&fail)["receipt"]["verification"],
        "confirmed",
        "{fail}"
    );
    count(&mut client, 1);
}

#[test]
fn malformed_checkpoint_and_overrides_are_refused_before_prefix_actions() {
    let (_env, mut client) = test_case("retry");
    let mut invalid = checkpoint();
    invalid["cases"][1]["name"] = json!("found");
    let mut override_step = open_search();
    override_step["device"] = json!("other");
    let mut with_deadline = checkpoint();
    with_deadline["notAfterMs"] = json!(999);
    for arguments in [
        json!({"steps":[open_search(),invalid]}),
        json!({"steps":[override_step,checkpoint()]}),
        json!({"steps":[open_search(),checkpoint()],"bail":false}),
        json!({"steps":[open_search(),checkpoint(),open_search()]}),
        json!({"steps":[open_search(),with_deadline]}),
    ] {
        let result = client.call("batch", envelope(arguments));
        assert!(is_error(&result), "{result}");
        assert_eq!(
            result["_meta"]["receipt"]["dispatch"], "not_dispatched",
            "{result}"
        );
        assert!(
            ok(&client.call("snapshot", envelope(json!({"full":true})))).contains("Browse fixture"),
            "{result}"
        );
        count(&mut client, 0);
    }
    let read_only = Raw::spawn_with(&_env, &["--tools", "read-only"]);
    let mut read_only = read_only;
    assert!(
        read_only
            .try_call(
                "batch",
                envelope(json!({"steps":[open_search(),checkpoint()]}))
            )
            .unwrap_err()
            .contains("read-only")
    );
    assert!(
        read_only
            .try_call("checkpoint", checkpoint())
            .unwrap_err()
            .contains("no tool is named")
    );
}

#[test]
fn expired_wire_checkpoint_never_taps_even_with_a_valid_app() {
    let (env, mut client) = test_case("retry");
    ok(&client.call(
        "click",
        envelope(json!({"selector":"#bench-open-search","expect":"Search fixture ready"})),
    ));
    let mut args = envelope(checkpoint());
    args.as_object_mut().unwrap().remove("tool");
    args["action"] = json!("checkpoint");
    args["notAfterMs"] = json!(1);
    let response = env.request(args);
    assert_eq!(response["code"], "checkpoint_timeout", "{response}");
    assert_eq!(
        response["data"]["receipt"]["dispatch"], "not_dispatched",
        "{response}"
    );
    count(&mut client, 0);
}

#[test]
fn read_only_checkpoint_reports_preexisting_case_without_input() {
    let (_env, mut client) = test_case("stale");
    let mut read = checkpoint();
    read.as_object_mut().unwrap().remove("trigger");
    read.as_object_mut().unwrap().remove("recovery");
    let result = client.call("batch", envelope(json!({"steps":[open_search(),read]})));
    assert!(is_error(&result), "{result}");
    assert!(text(&result).contains("checkpoint_needs_agent"), "{result}");
    assert_eq!(
        step(&result)["receipt"]["dispatch"],
        "not_dispatched",
        "{result}"
    );
    assert_eq!(
        step(&result)["receipt"]["verification"],
        "confirmed",
        "{result}"
    );
    count(&mut client, 0);
}
