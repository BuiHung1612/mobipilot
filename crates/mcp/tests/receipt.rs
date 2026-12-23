//! Terminal action evidence through the user's actual MCP stdio entry
//! point, with a private daemon socket so we can count calls independently
//! of the content the server claims to have sent.

mod support;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use serde_json::{Value, json};
use support::{Raw, TempDir, TestEnv, daemon_bin, is_error, ok, text};

fn scripted(
    receive: impl Fn(&Value) -> Option<Value> + Send + 'static,
    check: impl FnOnce(&mut Raw),
) -> Vec<String> {
    let env = TestEnv::start("android");
    let socket = TempDir::new();
    std::fs::write(
        socket.0.join(cli::client::VERSION_FILE),
        cli::client::daemon_version(&daemon_bin()),
    )
    .unwrap();
    let listener = UnixListener::bind(socket.0.join("daemon.sock")).unwrap();
    listener.set_nonblocking(true).unwrap();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let peer = {
        let (seen, stop) = (seen.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let mut line = String::new();
                        let read = BufReader::new(&stream).read_line(&mut line).unwrap();
                        if read == 0 {
                            continue;
                        }
                        let request = serde_json::from_str::<Value>(&line).unwrap();
                        let action = request["action"].as_str().unwrap();
                        seen.lock().unwrap().push(action.to_owned());
                        let result = if matches!(action, "status" | "close" | "cancel") {
                            Some(json!({"success":true,"data":{"targets":[]},"error":null}))
                        } else {
                            receive(&request)
                        };
                        if let Some(mut result) = result {
                            result["id"] = request["id"].clone();
                            writeln!(stream, "{result}").unwrap();
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => panic!("scripted daemon: {error}"),
                }
            }
        })
    };
    let mut client = Raw::spawn_with_env(
        &env,
        &["--structured"],
        &[("MOBIPILOT_SOCKET_DIR", socket.0.to_str().unwrap())],
    );
    check(&mut client);
    let calls = seen.lock().unwrap().clone();
    // Receipt assertions use the requests before the MCP server's exit
    // cleanup asks for status/releases its private target.
    client.close();
    stop.store(true, Ordering::Relaxed);
    peer.join().unwrap();
    calls
}

fn typed(request: &Value) -> Value {
    json!({"success":true,"data":{"accepted":true,"text":request["text"],"verified":"text"},"error":null})
}

fn failure(code: &str, error: &str) -> Value {
    json!({"success":false,"data":null,"code":code,"error":error})
}

#[test]
fn a_disconnected_guard_and_failed_diagnostic_preserve_the_input_and_bail() {
    const SECRET: &str = "synthetic-mcp-secret-diagnostic";
    let calls = scripted(
        |request| {
            Some(match request["action"].as_str().unwrap() {
                "type" => typed(request),
                "wait" => failure("disconnected", "runner went away"),
                "snapshot" => failure("tree_read_failed", "runner could not read the tree"),
                other => panic!("unexpected request after failed guard: {other}"),
            })
        },
        |client| {
            let result = client.call(
                "batch",
                json!({"bail":false,"steps":[
                    {"tool":"type","text":SECRET,"secret":true,"expect":"Receipt","snapshot":true},
                    {"tool":"click","selector":"#finish"},
                ]}),
            );
            assert!(is_error(&result), "{result}");
            assert!(result.get("structuredContent").is_none(), "{result}");
            let steps = result["_meta"]["steps"].as_array().unwrap();
            assert_eq!(steps.len(), 1, "{result}");
            let step = &steps[0];
            assert_eq!(
                step["receipt"],
                json!({"dispatch":"accepted","verification":"unverified","observation":"unavailable"}),
                "{result}"
            );
            assert_eq!(step["result"]["accepted"], true, "{result}");
            assert_eq!(step["verificationCode"], "disconnected", "{result}");
            assert_eq!(step["observationCode"], "tree_read_failed", "{result}");
            assert!(
                text(&result).contains("could not verify")
                    && text(&result).contains("without replaying"),
                "{result}"
            );
            assert!(!result.to_string().contains(SECRET), "{result}");
        },
    );
    assert_eq!(calls, ["type", "wait", "snapshot"]);
}

#[test]
fn the_screen_from_a_real_wait_timeout_is_reused_without_a_snapshot_request() {
    let calls = scripted(
        |request| {
            Some(match request["action"].as_str().unwrap() {
                "type" => typed(request),
                "wait" => failure(
                    "wait_timeout",
                    "waited 3000 ms for text \"Receipt\" to appear; the screen now shows revision 42, 1 windows, 3 elements with refs, read 9 ms ago:\n- button \"Cart\" [ref=e2]",
                ),
                other => panic!("the bounded wait evidence was available: unexpected {other}"),
            })
        },
        |client| {
            let result = client.call(
                "batch",
                json!({"steps":[{"tool":"type","text":"test","expect":"Receipt"}]}),
            );
            assert!(is_error(&result), "{result}");
            let step = &result["_meta"]["steps"][0];
            assert_eq!(
                step["receipt"],
                json!({"dispatch":"accepted","verification":"unmet","observation":"available"}),
                "{result}"
            );
            assert_eq!(step["verificationCode"], "wait_timeout", "{result}");
            assert!(
                text(&result).contains("did not show") && text(&result).contains("Cart"),
                "{result}"
            );
        },
    );
    assert_eq!(calls, ["type", "wait"]);
}

#[test]
fn a_missing_optional_snapshot_does_not_fail_a_verified_action_or_change_typed_data() {
    let calls = scripted(
        |request| {
            Some(match request["action"].as_str().unwrap() {
                "type" => typed(request),
                "wait" => json!({"success":true,"data":{"waited":"text"},"error":null}),
                "snapshot" => failure("foreground_changed", "no usable screen"),
                other => panic!("unexpected: {other}"),
            })
        },
        |client| {
            let result = client.call(
                "type",
                json!({"text":"test","expect":"Receipt","snapshot":true}),
            );
            let message = ok(&result);
            assert!(
                message.contains("screen observation unavailable"),
                "{result}"
            );
            assert_eq!(
                result["_meta"]["receipt"],
                json!({"dispatch":"accepted","verification":"confirmed","observation":"unavailable"}),
                "{result}"
            );
            assert_eq!(
                result["_meta"]["observationCode"], "foreground_changed",
                "{result}"
            );
            assert_eq!(
                result["structuredContent"],
                json!({"accepted":true,"text":"test","verified":"text"}),
                "{result}"
            );
        },
    );
    assert_eq!(calls, ["type", "wait", "snapshot"]);
}

#[test]
fn a_dropped_action_reply_is_not_replayed_and_reports_unknown_delivery() {
    let calls = scripted(
        |request| {
            assert_eq!(request["action"], "type");
            None // input was read, but the connection closed before giving a reply
        },
        |client| {
            let result = client.call(
                "batch",
                json!({"bail":false,"snapshot":false,"steps":[
                    {"tool":"type","text":"test","expect":"Receipt"},
                    {"tool":"click","selector":"#never"},
                ]}),
            );
            assert!(is_error(&result), "{result}");
            assert_eq!(
                result["_meta"]["steps"][0]["receipt"]["dispatch"], "unknown",
                "{result}"
            );
            assert_eq!(
                result["_meta"]["steps"][0]["receipt"]["verification"], "unverified",
                "{result}"
            );
        },
    );
    assert_eq!(calls, ["type"]);
}

#[test]
fn an_existing_link_listing_is_returned_without_an_extra_read() {
    let calls = scripted(
        |request| {
            assert_eq!(request["action"], "link");
            Some(
                json!({"success":true,"data":{"linked":"fixture://list","target":"fake","app":"fixture","snapshot":"- button \"Cart\" [ref=e2]"},"error":null}),
            )
        },
        |client| {
            let result = client.call(
                "link",
                json!({"url":"fixture://list","expectNoop":true,"snapshot":true}),
            );
            assert!(ok(&result).contains("Cart"), "{result}");
            // No affirmative no-op evidence in this older daemon reply.
            assert_eq!(
                result["_meta"]["receipt"],
                json!({"dispatch":"accepted","verification":"unverified","observation":"available"}),
                "{result}"
            );
        },
    );
    assert_eq!(calls, ["link"]);
}

#[test]
fn an_open_missing_its_requested_tree_cannot_advance_a_batch() {
    let calls = scripted(
        |request| {
            assert_eq!(request["action"], "open");
            Some(
                json!({"success":true,"data":{"opened":"fixture","target":"fake","accepted":true},"error":null}),
            )
        },
        |client| {
            let result = client.call(
                "batch",
                json!({"bail":false,"snapshot":false,"steps":[
                    {"tool":"open","app":"fixture","wait":true},
                    {"tool":"click","selector":"#never"},
                ]}),
            );
            assert!(is_error(&result), "{result}");
            assert!(text(&result).contains("stopped before step 2"), "{result}");
            assert_eq!(
                result["_meta"]["steps"][0]["receipt"]["verification"], "unverified",
                "{result}"
            );
            assert_eq!(
                result["_meta"]["steps"][0]["receipt"]["dispatch"], "accepted",
                "{result}"
            );
        },
    );
    assert_eq!(calls, ["open"]);
}

#[test]
fn a_positive_guard_does_not_relabel_unreadable_input_as_verified() {
    let calls = scripted(
        |request| {
            Some(match request["action"].as_str().unwrap() {
                "fill" => {
                    json!({"success":true,"data":{"filled":"field","verified":false},"error":null})
                }
                "wait" => json!({"success":true,"data":{"waited":"text"},"error":null}),
                other => panic!("unexpected {other}"),
            })
        },
        |client| {
            let result = client.call(
                "fill",
                json!({"selector":"#field","text":"test","expect":"Receipt"}),
            );
            ok(&result); // the independent guard held, but input verification remains unavailable
            assert_eq!(
                result["_meta"]["receipt"]["verification"], "unverified",
                "{result}"
            );
        },
    );
    assert_eq!(calls, ["fill", "wait"]);
}

#[test]
fn a_plain_successful_batch_still_returns_compact_step_receipts() {
    let env = TestEnv::start("android");
    let mut client = Raw::spawn(&env);
    ok(&client.call("open", json!({"app":support::APP})));
    let result = client.call(
        "batch",
        json!({"snapshot":false,"steps":[
            {"tool":"click","selector":"#tab-list","expect":"Row 1"},
        ]}),
    );
    ok(&result);
    assert!(result.get("structuredContent").is_none(), "{result}");
    let step = &result["_meta"]["steps"][0];
    assert_eq!(step["receipt"]["verification"], "confirmed", "{result}");
    assert_eq!(step["receipt"]["dispatch"], "accepted", "{result}");
    assert!(
        step.get("result").is_none(),
        "no duplicate bulky result in plain success: {result}"
    );
    client.close();
}

#[test]
fn malformed_guards_are_refused_before_dispatch_with_a_receipt() {
    let calls = scripted(
        |request| panic!("malformed guard reached the daemon: {request}"),
        |client| {
            for (tool, args) in [
                ("type", json!({"text":"test","expect":123})),
                (
                    "type",
                    json!({"text":"test","expect":"Receipt","expectGone":"Cart"}),
                ),
                ("link", json!({"url":"fixture://list","waitFor":123})),
                ("batch", json!({"steps":{},"bail":false})),
                (
                    "batch",
                    json!({"steps":[{"tool":"type","text":"test","expect":123},{"tool":"click","selector":"#never"}]}),
                ),
            ] {
                let result = client.call(tool, args);
                assert!(is_error(&result), "{result}");
                let meta = &result["_meta"];
                let receipt = meta.get("receipt").unwrap_or(&meta["steps"][0]["receipt"]);
                assert_eq!(receipt["dispatch"], "not_dispatched", "{result}");
            }
        },
    );
    assert!(calls.is_empty(), "{calls:?}");
}

#[test]
fn checkpoint_with_a_lost_daemon_reply_does_not_replay_or_probe() {
    let calls = scripted(
        |request| {
            assert_eq!(request["action"], "checkpoint");
            assert_eq!(request["device"], "fake-device");
            assert!(request["notAfterMs"].as_u64().is_some());
            None
        },
        |client| {
            let result = client.call("batch", json!({
                "device":"fake-device",
                "steps":[{"tool":"checkpoint","app":"dev.mobipilot.placeholder","trigger":"#run",
                    "cases":[{"name":"ready","selector":"#ready","verdict":"pass"},
                             {"name":"error","selector":"#error","verdict":"fail"}]}]
            }));
            assert!(is_error(&result), "{result}");
            assert_eq!(
                result["_meta"]["steps"][0]["receipt"]["dispatch"], "unknown",
                "{result}"
            );
            assert_eq!(
                result["_meta"]["steps"][0]["checkpoint"]["verdict"], "needs_agent",
                "{result}"
            );
        },
    );
    assert_eq!(calls, ["checkpoint"]);
}
