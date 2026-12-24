mod support;
#[path = "support/verified_step.rs"]
mod verified_step;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::Command;

use cli::client::{SOCKET_FILE, VERSION_FILE, daemon_version};
use serde_json::{Value, json};
use support::{CLI, TempDir, clean_env};

const CLICK: &str = r#"{"success":true,"data":{"accepted":true}}"#;
const TIMEOUT: &str = r#"{"success":false,"code":"wait_timeout","error":"wait expired"}"#;
const SNAPSHOT: &str = r#"{"success":true,"data":{"snapshot":"login screen"}}"#;

type Exchange = (&'static str, Option<&'static str>);

/// Exercise the real CLI exit and JSON without starting a daemon or touching a device.
/// None closes after reading the request, so a reply could have been lost after input.
fn run(args: &[&str], script: &[Exchange], status: i32) -> Value {
    let dir = TempDir::new();
    let socket = dir.0.join(SOCKET_FILE);
    let listener = UnixListener::bind(&socket).unwrap();
    let exe = Path::new("/bin/false"); // Never start a real daemon.
    std::fs::write(dir.0.join(VERSION_FILE), daemon_version(exe)).unwrap();
    let scripted = script.to_vec();
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for connection in listener.incoming() {
            let mut stream = connection.unwrap();
            let mut line = String::new();
            if BufReader::new(&stream).read_line(&mut line).unwrap() == 0 {
                break;
            }
            let request: Value = serde_json::from_str(&line).unwrap();
            let mut observed = |command: &Value| {
                let action = command["action"].as_str().unwrap();
                let reply = match scripted.get(seen.len()) {
                    Some((expected, reply)) if *expected == action => *reply,
                    _ => Some(r#"{"success":false,"code":"unexpected_request"}"#),
                };
                seen.push(action.to_owned());
                reply.map(|line| serde_json::from_str::<Value>(line).unwrap())
            };
            // Exact protocol tests bypass worker simulation to count actual requests.
            let raw = scripted
                .first()
                .is_some_and(|(name, _)| *name == "verified_step");
            let reply = if raw {
                observed(&request)
            } else {
                verified_step::simulate(&request, observed)
            };
            if let Some(reply) = reply {
                writeln!(stream, "{reply}").unwrap();
            }
        }
        seen
    });

    let mut cmd = Command::new(CLI);
    clean_env(&mut cmd);
    let output = cmd
        .current_dir(&dir.0)
        .env("HOME", dir.0.join("home"))
        .env("MOBIPILOT_SOCKET_DIR", &dir.0)
        .env("MOBIPILOT_DAEMON_BIN", exe)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    drop(UnixStream::connect(socket).unwrap());
    let expected: Vec<_> = script.iter().map(|(action, _)| *action).collect();
    assert_eq!(server.join().unwrap(), expected);
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(status), "{reply}");
    reply
}

fn unmet(flag: &str, wait: &'static str, diagnostic: Option<&'static str>) -> Value {
    let reply = run(
        &["click", "@e1", "--no-delta", flag, "Saved"],
        &[
            ("click", Some(CLICK)),
            ("wait", Some(wait)),
            ("snapshot", diagnostic),
        ],
        1,
    );
    assert_eq!(reply["success"], false, "{reply}");
    assert_eq!(reply["code"], "expectation_failed", "{reply}");
    assert_eq!(reply["data"], Value::Null, "existing payload shape");
    assert_eq!(reply["receipt"]["dispatch"], "accepted", "{reply}");
    reply
}

#[test]
fn a_failed_snapshot_cannot_turn_a_failed_expect_into_a_pass() {
    let reply = unmet(
        "--expect",
        TIMEOUT,
        Some(r#"{"success":false,"code":"tree_read_failed","error":"screen unreadable"}"#),
    );
    let error = reply["error"].as_str().unwrap();
    assert!(
        error.contains("did not show") && error.contains("snapshot unavailable"),
        "{error}"
    );
    assert_eq!(reply["receipt"]["verification"], "unmet", "{reply}");
    assert_eq!(reply["receipt"]["observation"], "unavailable", "{reply}");
}

#[test]
fn a_missing_snapshot_reply_cannot_turn_a_failed_expect_gone_into_a_pass() {
    let reply = unmet("--expect-gone", TIMEOUT, None);
    let error = reply["error"].as_str().unwrap();
    assert!(
        error.contains("still shows") && error.contains("snapshot unavailable"),
        "{error}"
    );
    assert_eq!(reply["receipt"]["verification"], "unmet", "{reply}");
    assert_eq!(reply["receipt"]["observation"], "unavailable", "{reply}");
}

#[test]
fn no_usable_wait_reply_does_not_claim_that_the_text_was_seen() {
    let reply = unmet("--expect-gone", "null", Some(SNAPSHOT));
    let error = reply["error"].as_str().unwrap();
    assert!(
        error.contains("could not verify") && error.contains("Saved"),
        "{error}"
    );
    assert!(
        !error.contains("still shows") && error.contains("login screen"),
        "{error}"
    );
    assert_eq!(reply["receipt"]["verification"], "unverified", "{reply}");
    assert_eq!(reply["receipt"]["observation"], "available", "{reply}");
}

#[test]
fn an_expectation_that_passes_does_not_fabricate_a_listing_or_drop_action_data() {
    let reply = run(
        &["click", "@e1", "--no-delta", "--expect", "Saved"],
        &[
            ("click", Some(CLICK)),
            ("wait", Some(r#"{"success":true,"data":{"waited":"text"}}"#)),
        ],
        0,
    );
    assert_eq!(reply["data"], json!({"accepted": true}));
    assert_eq!(
        reply["receipt"],
        json!({
            "dispatch": "accepted",
            "verification": "confirmed",
            "observation": "not_requested",
        })
    );
}

#[test]
fn a_batch_fails_closed_but_preserves_the_receipt_of_the_action_that_ran() {
    let reply = run(
        &[
            "batch",
            "click @e1 --no-delta --expect Saved",
            "click @e2 --no-delta",
        ],
        &[
            (
                "batch",
                Some(
                    r#"{"success":false,"data":null,"code":"unknown_action","error":"unknown action \"batch\"; run mobipilot --help for the commands"}"#,
                ),
            ),
            ("click", Some(CLICK)),
            ("wait", Some(TIMEOUT)),
            ("snapshot", None),
        ],
        1,
    );
    assert_eq!(reply.as_array().unwrap().len(), 1, "{reply}");
    assert_eq!(reply[0]["result"], Value::Null, "{reply}");
    assert_eq!(reply[0]["code"], "expectation_failed", "{reply}");
    assert_eq!(reply[0]["receipt"]["dispatch"], "accepted", "{reply}");
    assert_eq!(reply[0]["receipt"]["verification"], "unmet", "{reply}");
}

#[test]
fn losing_the_reply_to_an_input_does_not_redispatch_it() {
    let reply = run(&["click", "@e1", "--no-delta"], &[("click", None)], 1);
    assert_eq!(reply["code"], "daemon_unavailable", "{reply}");
    assert_eq!(reply["receipt"]["dispatch"], "unknown", "{reply}");
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("was not sent again"),
        "{reply}"
    );
}

#[test]
fn a_read_can_still_retry_after_losing_its_first_reply() {
    let reply = run(
        &["status"],
        &[
            ("status", None),
            ("status", Some(r#"{"success":true,"data":{}}"#)),
        ],
        0,
    );
    assert_eq!(reply["success"], true, "{reply}");
    assert!(
        reply.get("receipt").is_none(),
        "unchanged administrative envelope: {reply}"
    );
}

#[test]
fn a_refusal_before_input_is_distinct_from_a_lost_receipt() {
    let reply = run(
        &["click", "#not-there", "--no-delta"],
        &[(
            "click",
            Some(r#"{"success":false,"code":"element_not_found","data":{"dispatched":"no"}}"#),
        )],
        1,
    );
    assert_eq!(reply["receipt"]["dispatch"], "not_dispatched", "{reply}");
    assert_eq!(reply["data"]["dispatched"], "no", "{reply}");
}

#[test]
fn a_link_receipt_separates_delivery_from_its_destination() {
    let destination = &["link", "fixture://orders", "--wait-for", "#orders-title"];
    let linked = run(
        destination,
        &[(
            "link",
            Some(
                r#"{"success":true,"data":{"linked":"fixture://orders","snapshot":"orders","destinationMatched":true}}"#,
            ),
        )],
        0,
    );
    assert_eq!(linked["data"]["linked"], "fixture://orders", "{linked}");
    assert_eq!(linked["receipt"]["verification"], "confirmed", "{linked}");
    assert_eq!(linked["receipt"]["observation"], "available", "{linked}");

    let unobserved = run(
        &["link", "fixture://orders"],
        &[(
            "link",
            Some(
                r#"{"success":false,"code":"link_unconfirmed","data":{"delivery":"accepted","observation":"unchanged"}}"#,
            ),
        )],
        1,
    );
    assert_eq!(
        unobserved["receipt"]["dispatch"], "accepted",
        "{unobserved}"
    );
    assert_eq!(
        unobserved["receipt"]["verification"], "unverified",
        "{unobserved}"
    );
    assert_eq!(
        unobserved["receipt"]["observation"], "unavailable",
        "{unobserved}"
    );
    assert_eq!(
        unobserved["data"]["observation"], "unchanged",
        "{unobserved}"
    );

    let wrong = run(
        destination,
        &[(
            "link",
            Some(
                r#"{"success":false,"code":"link_unconfirmed","data":{"delivery":"accepted","observation":"wrong_foreground"}}"#,
            ),
        )],
        1,
    );
    assert_eq!(wrong["receipt"]["dispatch"], "accepted", "{wrong}");
    assert_eq!(wrong["receipt"]["verification"], "unmet", "{wrong}");

    let noop = run(
        &["link", "fixture://orders"],
        &[(
            "link",
            Some(
                r#"{"success":true,"data":{"linked":"fixture://orders","snapshot":"orders","noop":true}}"#,
            ),
        )],
        0,
    );
    assert_eq!(noop["receipt"]["dispatch"], "accepted", "{noop}");
    assert_eq!(noop["receipt"]["verification"], "unverified", "{noop}");
}

#[test]
fn a_fills_read_back_may_be_unverified_even_when_the_input_and_command_succeeded() {
    let args = &["fill", "@e1", "sample", "--no-delta"];
    for (data, verification) in [
        (
            r#"{"success":true,"data":{"filled":"@e1","verified":"text"}}"#,
            "confirmed",
        ),
        (
            r#"{"success":true,"data":{"filled":"@e1","verified":"length"}}"#,
            "confirmed",
        ),
        (
            r#"{"success":true,"data":{"filled":"@e1","verified":false}}"#,
            "unverified",
        ),
    ] {
        let reply = run(args, &[("fill", Some(data))], 0);
        assert_eq!(reply["success"], true, "{reply}");
        assert_eq!(reply["receipt"]["dispatch"], "accepted", "{reply}");
        assert_eq!(reply["receipt"]["verification"], verification, "{reply}");
        assert_eq!(reply["data"]["filled"], "@e1", "{reply}");
    }
}

#[test]
fn already_hidden_keyboard_confirms_its_state_without_claiming_input_was_sent() {
    let reply = run(
        &["keyboard", "hide"],
        &[(
            "press",
            Some(r#"{"success":true,"data":{"pressed":"HideKeyboard"}}"#),
        )],
        0,
    );
    assert_eq!(reply["receipt"]["dispatch"], "not_dispatched", "{reply}");
    assert_eq!(reply["receipt"]["verification"], "confirmed", "{reply}");
}

#[test]
fn a_structured_timeout_listing_needs_no_follow_up_request() {
    let reply = run(
        &["click", "@e1", "--no-delta", "--expect", "Saved"],
        &[
            ("click", Some(CLICK)),
            (
                "wait",
                Some(
                    r#"{"success":false,"code":"wait_timeout","data":{"snapshot":"current screen"}}"#,
                ),
            ),
        ],
        1,
    );
    assert_eq!(reply["receipt"]["verification"], "unmet", "{reply}");
    assert_eq!(reply["receipt"]["observation"], "available", "{reply}");
    assert!(
        reply["error"].as_str().unwrap().contains("current screen"),
        "{reply}"
    );
}

#[test]
fn a_failed_delta_is_not_a_verified_observation() {
    let failure = run(
        &["click", "@e1"],
        &[
            ("click", Some(CLICK)),
            (
                "snapshot",
                Some(r#"{"success":false,"code":"tree_read_failed"}"#),
            ),
        ],
        0,
    );
    assert_eq!(failure["data"], json!({"accepted": true}));
    assert_eq!(failure["receipt"]["verification"], "not_requested");
    assert_eq!(failure["receipt"]["observation"], "unavailable");

    let observed = run(
        &["click", "@e1"],
        &[
            ("click", Some(CLICK)),
            (
                "snapshot",
                Some(r#"{"success":true,"data":{"snapshot":{"kind":"unchanged","revision":42}}}"#),
            ),
        ],
        0,
    );
    assert_eq!(observed["receipt"]["verification"], "not_requested");
    assert_eq!(observed["receipt"]["observation"], "available");
    assert_eq!(observed["data"]["after"]["snapshot"]["revision"], 42);
}

#[test]
fn an_old_daemon_rejects_the_guard_before_tapping_and_the_cli_never_resubmits() {
    let r = run(
        &["click", "@e1", "--expect", "Saved", "--no-delta"],
        &[(
            "verified_step",
            Some(
                r#"{"success":false,"code":"unknown_action","error":"unknown action \"verified_step\"; run mobipilot --help for the commands"}"#,
            ),
        )],
        1,
    );
    assert_eq!(r["code"], "guard_unsupported", "{r}");
    assert_eq!(r["receipt"]["dispatch"], "not_dispatched", "{r}");
}
#[test]
fn a_lost_guarded_reply_sends_exactly_one_request_and_never_claims_verification() {
    let r = run(
        &["click", "@e1", "--expect", "Saved", "--no-delta"],
        &[("verified_step", None)],
        1,
    );
    assert_eq!(r["receipt"]["dispatch"], "unknown", "{r}");
    assert_eq!(r["receipt"]["verification"], "unverified", "{r}");
}
#[test]
fn packed_verified_action_needs_exactly_one_socket_request() {
    let r = run(
        &["click", "@e1", "--expect", "Saved", "--no-delta"],
        &[(
            "verified_step",
            Some(
                r#"{"success":true,"data":{"stepResultV1":{"expectation":"confirmed","action":{"success":true,"data":{"accepted":true},"code":null,"error":null,"warning":null},"receipt":{"dispatch":"accepted","verification":"confirmed","observation":"not_requested"},"failure":null,"screen":null,"blocksBatch":false}}}"#,
            ),
        )],
        0,
    );
    assert_eq!(r["receipt"]["verification"], "confirmed", "{r}");
    assert_eq!(r["data"], json!({"accepted":true}), "{r}");
}

#[test]
fn a_lost_or_ambiguous_batch_receipt_never_runs_a_fallback_or_suffix() {
    for reply in [
        None,
        Some(
            r#"{"success":false,"code":"invalid_argument","data":{"steps":[{"action":{"success":true}}]}}"#,
        ),
        Some(
            r#"{"success":false,"code":"disconnected","data":{"steps":[{"action":{"success":true,"data":{"accepted":true}},"receipt":{"dispatch":"accepted","verification":"not_requested","observation":"not_requested"},"blocksBatch":false},{"action":{"success":true,"data":{"accepted":true}},"receipt":{"dispatch":"accepted","verification":"not_requested","observation":"not_requested"},"blocksBatch":false}],"elapsedUs":[3,3]}}"#,
        ),
        Some(r#"{"success":true,"data":{"steps":[],"elapsedUs":[]}}"#),
        Some(
            r#"{"success":false,"data":{"steps":[]},"code":"unknown_action","error":"unknown action \"batch\"; run mobipilot --help for the commands"}"#,
        ),
    ] {
        let out = run(
            &["batch", "click @e1 --no-delta", "click @e2 --no-delta"],
            &[("batch", reply)],
            1,
        );
        assert_eq!(out[0]["command"], json!(["batch"]));
        assert_eq!(out[0]["receipt"]["dispatch"], "unknown");
    }
}

#[test]
fn a_standalone_legacy_native_guard_without_its_marker_fails_closed() {
    let reply = run(
        &["open", "dev.fixture", "--wait"],
        &[(
            "open",
            Some(r#"{"success":true,"data":{"accepted":true,"app":"dev.fixture"}}"#),
        )],
        1,
    );
    assert_eq!(reply["code"], "invalid_step_receipt");
    assert_eq!(reply["receipt"]["dispatch"], "accepted");
    assert_eq!(reply["receipt"]["verification"], "unverified");
}

#[test]
fn legacy_native_guard_without_its_marker_cannot_advance_even_if_action_was_accepted() {
    let reply = run(
        &["batch", "open dev.fixture --wait", "click @e2 --no-delta"],
        &[
            (
                "batch",
                Some(
                    r#"{"success":false,"data":null,"code":"unknown_action","error":"unknown action \"batch\"; run mobipilot --help for the commands"}"#,
                ),
            ),
            (
                "open",
                Some(r#"{"success":true,"data":{"accepted":true,"app":"dev.fixture"}}"#),
            ),
        ],
        1,
    );
    assert_eq!(reply.as_array().unwrap().len(), 1);
    assert_eq!(reply[0]["receipt"]["verification"], "unverified");
}

#[test]
fn an_action_only_packed_receipt_does_not_satisfy_an_explicit_guard() {
    let r = run(
        &["click", "@e1", "--expect", "Saved", "--no-delta"],
        &[(
            "verified_step",
            Some(
                r#"{"success":true,"data":{"stepResultV1":{"action":{"success":true,"data":{"accepted":true}},"receipt":{"dispatch":"accepted","verification":"not_requested","observation":"not_requested"},"blocksBatch":false}}}"#,
            ),
        )],
        1,
    );
    assert_eq!(r["code"], "invalid_step_receipt", "{r}");
    assert_eq!(r["receipt"]["dispatch"], "accepted", "{r}");
    assert_eq!(r["receipt"]["verification"], "unverified", "{r}");
}

#[test]
fn contradictory_successful_suffix_after_missing_guard_evidence_is_not_replayed() {
    let r = run(
        &["batch", "click @e1 --expect Saved", "click @e2"],
        &[(
            "batch",
            Some(
                r#"{"success":true,"data":{"steps":[{"action":{"success":true,"data":{"accepted":true}},"receipt":{"dispatch":"accepted","verification":"confirmed","observation":"not_requested"},"blocksBatch":false},{"action":{"success":true,"data":{"accepted":true}},"receipt":{"dispatch":"accepted","verification":"not_requested","observation":"not_requested"},"blocksBatch":false}],"elapsedUs":[1,1]}}"#,
            ),
        )],
        1,
    );
    assert_eq!(r.as_array().unwrap().len(), 1);
    assert_eq!(r[0]["code"], "batch_unconfirmed");
    assert_eq!(r[0]["receipt"]["dispatch"], "unknown");
}

#[test]
fn contradictory_outer_disconnect_does_not_become_a_successful_verified_action() {
    let r = run(
        &["click", "@e1", "--expect", "Saved", "--no-delta"],
        &[(
            "verified_step",
            Some(
                r#"{"success":false,"code":"disconnected","data":{"stepResultV1":{"expectation":"confirmed","action":{"success":true,"data":{"accepted":true}},"receipt":{"dispatch":"accepted","verification":"confirmed","observation":"not_requested"},"blocksBatch":false}}}"#,
            ),
        )],
        1,
    );
    assert_eq!(r["success"], false);
    assert_eq!(r["receipt"]["dispatch"], "unknown", "{r}");
    assert_eq!(r["receipt"]["verification"], "unverified", "{r}");
}
