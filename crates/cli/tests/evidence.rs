mod support;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;

use cli::client::{SOCKET_FILE, VERSION_FILE, daemon_version};
use serde_json::{Value, json};
use support::{CLI, TempDir, clean_env};

struct Run {
    dir: TempDir,
    out: Value,
    code: i32,
    stderr: String,
    requests: Vec<Value>,
}

impl Run {
    fn bundle(&self) -> PathBuf {
        let items = std::fs::read_dir(self.dir.0.join("evidence"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(items.len(), 1);
        let dir = items.into_iter().next().unwrap();
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        dir
    }

    fn report(&self) -> Value {
        let file = self.bundle().join("failure.json");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
    }

    fn actions(&self) -> Vec<&str> {
        self.requests
            .iter()
            .map(|request| request["action"].as_str().unwrap())
            .collect()
    }
}

fn run(args: &[&str], script: Vec<Option<Value>>, occupied: bool) -> Run {
    let dir = TempDir::new();
    let socket = dir.0.join(SOCKET_FILE);
    let listener = UnixListener::bind(&socket).unwrap();
    let exe = Path::new("/bin/false");
    std::fs::write(dir.0.join(VERSION_FILE), daemon_version(exe)).unwrap();
    if occupied {
        std::fs::write(dir.0.join("evidence"), "keep").unwrap();
    }
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for connection in listener.incoming() {
            let mut stream = connection.unwrap();
            let mut line = String::new();
            if BufReader::new(&stream).read_line(&mut line).unwrap() == 0 {
                break;
            }
            let request: Value = serde_json::from_str(&line).unwrap();
            let result = script.get(seen.len());
            seen.push(request);
            match result {
                Some(Some(reply)) => writeln!(stream, "{reply}").unwrap(),
                Some(None) => {}
                None => {
                    writeln!(stream, r#"{{"success":false,"code":"unexpected_request"}}"#).unwrap()
                }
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
    Run {
        dir,
        out: serde_json::from_slice(&output.stdout).unwrap(),
        code: output.status.code().unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
        requests: server.join().unwrap(),
    }
}

fn batch_reply(rows: Vec<Value>) -> Value {
    let elapsed = vec![31u64; rows.len()];
    json!({"success":true,"data":{"steps":rows,"elapsedUs":elapsed}})
}

fn accepted() -> Value {
    json!({"action":{"success":true,"data":{"accepted":true}},"receipt":{"dispatch":"accepted","verification":"not_requested","observation":"not_requested"},"blocksBatch":false})
}
fn guarded() -> Value {
    let mut row = accepted();
    row["receipt"] =
        json!({"dispatch":"accepted","verification":"unmet","observation":"available"});
    row["failure"] = json!({"success":false,"code":"expectation_failed","error":"private failure message","data":null});
    row["verificationCode"] = "wait_timeout".into();
    row["blocksBatch"] = true.into();
    batch_reply(vec![row])
}

fn status(attaches: u64) -> Value {
    json!({"success":true,"data":{
        "daemon":{"pid":123},
        "targets":[
            {"id":"target-a","platform":"ios","name":"test-phone","attached":true,"attaches":attaches,"claimedBy":"s2"},
            {"id":"target-b","platform":"ios","name":"other-phone","attached":true,"attaches":1,"claimedBy":"s1"}
        ]
    }})
}

#[test]
fn a_normal_batch_sends_no_recording_or_evidence_reads_and_creates_no_artifacts() {
    // A live ref would need a preparatory snapshot if session recording were on;
    // an unmet guard would collect artifacts only if failure evidence were enabled.
    let result = run(
        &["batch", "click @e1 --no-delta --expect Missing"],
        vec![Some(guarded())],
        false,
    );
    assert_eq!(result.code, 1);
    assert_eq!(result.out[0]["code"], "expectation_failed");
    assert_eq!(result.actions(), ["batch"]);
    assert_eq!(result.requests[0]["steps"].as_array().unwrap().len(), 1);
    assert!(result.requests[0].get("evidence").is_none());
    let mut files = std::fs::read_dir(&result.dir.0)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    files.sort();
    let mut control = [
        std::ffi::OsString::from(SOCKET_FILE),
        std::ffi::OsString::from(VERSION_FILE),
        std::ffi::OsString::from("home"),
    ];
    control.sort();
    assert_eq!(files, control);
}

#[test]
fn default_failure_evidence_reuses_the_observation_and_has_only_safe_metadata() {
    let result = run(
        &[
            "--device",
            "private-device",
            "--session",
            "private-session",
            "batch",
            "--evidence-dir",
            "evidence",
            "click 'text==secret-query' --no-delta --expect 'secret-target'",
            "click @e2",
        ],
        vec![Some(guarded())],
        false,
    );
    assert_eq!(result.actions(), ["batch"]);
    assert_eq!(result.code, 1);
    assert_eq!(result.out[0]["code"], "expectation_failed");
    assert_eq!(result.out.as_array().unwrap().len(), 1);
    let report = result.report();
    assert_eq!(
        report,
        json!({
            "schema_version":1,"step":1,"action":"click","code":"expectation_failed",
            "receipt":{"dispatch":"accepted","verification":"unmet","observation":"available"},
            "snapshot_available":true,"artifacts":{"screenshot":"not_requested","logs":"not_requested"}
        })
    );
    assert_eq!(std::fs::read_dir(result.bundle()).unwrap().count(), 1);
    for private in [
        "secret-query",
        "secret-target",
        "private-device",
        "private-session",
        "private values",
        "private failure message",
    ] {
        assert!(!report.to_string().contains(private));
    }
}

#[test]
fn raw_evidence_requires_opt_in_and_uses_the_failed_steps_pinned_target() {
    let result = run(
        &[
            "--session",
            "s1",
            "batch",
            "--evidence-dir",
            "evidence",
            "--evidence-screenshot",
            "--evidence-logs",
            "click @e1 --device test-phone --platform ios --session s2 --force --no-delta --expect Saved",
        ],
        vec![
            Some(guarded()),
            Some(status(2)),
            Some(json!({"success":true,"data":{"format":"png","image":"iVBORw0KGgo="}})),
            Some(json!({"success":true,"data":{"lines":["private log line"]}})),
            Some(status(2)),
        ],
        false,
    );
    assert_eq!(
        result.actions(),
        ["batch", "status", "screenshot", "logs", "status"]
    );
    assert_eq!(result.code, 1);
    for request in &result.requests[2..4] {
        assert_eq!(request["device"], "target-a");
        assert_eq!(request["session"], "s2");
        assert_eq!(request["platform"], "ios");
        assert!(request["force"].is_null() || request["force"] == false);
    }
    assert_eq!(result.requests[2]["inline"], true);
    assert!(result.requests[2]["path"].is_null());
    assert_eq!(result.requests[3]["sinceLastAction"], true);
    let report = result.report();
    assert_eq!(
        report["artifacts"],
        json!({"screenshot":"saved","logs":"saved"})
    );
    let dir = result.bundle();
    assert_eq!(
        std::fs::read(dir.join("screenshot.png")).unwrap(),
        b"\x89PNG\r\n\x1a\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("device.log")).unwrap(),
        "private log line\n"
    );
    assert!(!report.to_string().contains("private log line"));
    for name in ["screenshot.png", "device.log"] {
        assert_eq!(
            dir.join(name).metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn changed_attachment_drops_raw_evidence_and_a_lost_input_is_never_retried() {
    let args = [
        "--session",
        "s2",
        "batch",
        "--evidence-dir",
        "evidence",
        "--evidence-screenshot",
        "click @e1 --device target-a --no-delta --expect Saved",
    ];
    let result = run(
        &args,
        vec![
            Some(guarded()),
            Some(status(2)),
            Some(json!({"success":true,"data":{"format":"png","image":"iVBORw0KGgo="}})),
            Some(status(3)),
        ],
        false,
    );
    assert_eq!(
        result.actions(),
        ["batch", "status", "screenshot", "status"]
    );
    assert_eq!(result.report()["artifacts"]["screenshot"], "target_changed");
    assert_eq!(std::fs::read_dir(result.bundle()).unwrap().count(), 1);

    let lost = run(&args, vec![None], false);
    assert_eq!(lost.actions(), ["batch"]);
    assert_eq!(lost.code, 1);
    assert_eq!(lost.report()["receipt"]["dispatch"], "unknown");
    assert_eq!(
        lost.report()["artifacts"]["screenshot"],
        "awaiting_verification"
    );
}

#[test]
fn success_writes_nothing_and_io_failure_preserves_batch_exit_and_verdict() {
    let passed = run(
        &[
            "batch",
            "--evidence-dir",
            "evidence",
            "click @e1 --no-delta",
        ],
        vec![Some(batch_reply(vec![accepted()]))],
        false,
    );
    assert_eq!(passed.code, 0);
    assert!(!passed.dir.0.join("evidence").exists());
    let failed = run(
        &[
            "batch",
            "--evidence-dir",
            "evidence",
            "click @e1 --no-delta --expect Saved",
        ],
        vec![Some(guarded())],
        true,
    );
    assert_eq!(failed.code, 1);
    assert_eq!(failed.out[0]["code"], "expectation_failed");
    assert!(failed.stderr.contains("could not save failure evidence"));
    assert_eq!(
        std::fs::read_to_string(failed.dir.0.join("evidence")).unwrap(),
        "keep"
    );
}

#[test]
fn unknown_failure_codes_and_raw_messages_are_not_written() {
    let failed = run(
        &[
            "batch",
            "--evidence-dir",
            "evidence",
            "click @e1 --no-delta",
        ],
        vec![Some(
            json!({"success":false,"code":"my-private-code","error":"private message","data":{"token":"my-private-token"}}),
        )],
        false,
    );
    assert_eq!(failed.code, 1);
    assert_eq!(failed.out[0]["code"], "my-private-code");
    let report = failed.report();
    assert_eq!(report["code"], "other");
    assert!(!report.to_string().contains("private"));
}

#[test]
fn log_only_skips_screenshot_and_discards_logs_if_the_tracked_app_changed() {
    let before = status(2);
    let mut after = status(2);
    after["data"]["targets"][0]["app"] = json!("another-app");
    let result = run(
        &[
            "--session",
            "s2",
            "batch",
            "--evidence-dir",
            "evidence",
            "--evidence-logs",
            "click @e1 --device target-a --no-delta --expect Saved",
        ],
        vec![
            Some(guarded()),
            Some(before),
            Some(json!({"success":true,"data":{"lines":["private log line"]}})),
            Some(after),
        ],
        false,
    );
    assert_eq!(result.actions(), ["batch", "status", "logs", "status"]);
    assert_eq!(
        result.report()["artifacts"],
        json!({"screenshot":"not_requested","logs":"target_changed"})
    );
    assert_eq!(std::fs::read_dir(result.bundle()).unwrap().count(), 1);
}

#[test]
fn real_cli_and_fake_daemon_save_logs_but_reject_the_fake_jpeg_placeholder() {
    let env = support::TestEnv::start("android");
    env.cli(&["open", support::APP]).ok();
    let reply = env
        .cli(&[
            "--json",
            "--default-timeout",
            "1000",
            "batch",
            "--evidence-dir",
            "evidence",
            "--evidence-screenshot",
            "--evidence-logs",
            "fill #login-password fixture-only --no-delta --expect MissingMarker",
        ])
        .failed()
        .json();
    assert_eq!(reply[0]["code"], "expectation_failed", "{reply}");
    let dir = std::fs::read_dir(env.path().join("evidence"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let report: Value =
        serde_json::from_slice(&std::fs::read(dir.join("failure.json")).unwrap()).unwrap();
    // FakeTarget's JPEG encoder returns marker text rather than an image.
    assert_eq!(
        report["artifacts"],
        json!({"screenshot":"unavailable","logs":"saved"})
    );
    assert!(!dir.join("screenshot.jpg").exists());
    // The fixture's log dates are fixed, so the host clock may affect
    // which rows are included. The mock test asserts the actual filter.
    let log = std::fs::read(dir.join("device.log")).unwrap();
    assert!(log.len() <= 32 * 1024);
}

#[test]
fn failure_metadata_does_not_collect_raw_evidence_before_later_steps() {
    let result = run(
        &[
            "batch",
            "--evidence-dir",
            "evidence",
            "--evidence-screenshot",
            "--evidence-logs",
            "click @e1 --no-delta",
            "click @e2 --no-delta",
        ],
        vec![Some(batch_reply(vec![
            json!({"action":{"success":false,"code":"unknown_ref","error":"no ref","data":{"dispatched":"no"}},"receipt":{"dispatch":"not_dispatched","verification":"not_requested","observation":"not_requested"},"blocksBatch":false}),
            accepted(),
        ]))],
        false,
    );
    assert_eq!(result.actions(), ["batch"]);
    assert_eq!(result.out.as_array().unwrap().len(), 2);
    assert_eq!(result.code, 1);
    assert_eq!(
        result.report()["artifacts"],
        json!({"screenshot":"batch_continued","logs":"batch_continued"})
    );
}

#[test]
fn malformed_secret_steps_and_whole_batch_errors_do_not_echo_private_text() {
    let malformed = run(
        &["batch", "type 'audit-private-marker' --secret --expect ''"],
        vec![],
        false,
    );
    assert_eq!(malformed.code, 1);
    assert!(malformed.requests.is_empty());
    assert!(!malformed.out.to_string().contains("audit-private-marker"));
    assert!(!malformed.stderr.contains("audit-private-marker"));
    let secret = "audit-private\"marker\\end";
    let escaped = serde_json::to_string(secret).unwrap();
    let ambiguous = run(
        &["batch", "type 'audit-private-marker' --secret"],
        vec![],
        false,
    );
    assert_eq!(ambiguous.code, 1);
    assert!(ambiguous.requests.is_empty());
    assert!(!ambiguous.out.to_string().contains("audit-private-marker"));
    let command = format!("type --secret -- '{secret}'");
    let failed = run(
        &["batch", &command, "click @e2"],
        vec![Some(
            json!({"success":false,"code":"bad_receipt","data":null,"error":format!("lost {escaped} {secret}")}),
        )],
        false,
    );
    assert_eq!(failed.code, 1);
    assert_eq!(failed.actions(), ["batch"]);
    assert_eq!(failed.requests[0]["steps"][0]["command"]["secret"], true);
    assert_eq!(failed.requests[0]["steps"][0]["command"]["text"], secret);
    for text in [failed.out.to_string(), failed.stderr] {
        assert!(!text.contains("audit-private"), "{text}");
    }
}

#[test]
fn a_lost_claim_never_collects_raw_failure_artifacts_from_a_new_attachment() {
    let action = json!({"success":true,"data":{"accepted":true}});
    let f =
        json!({"success":false,"code":"expectation_failed","error":"could not verify","data":null});
    let r = run(
        &[
            "batch",
            "--evidence-dir",
            "evidence",
            "--evidence-screenshot",
            "--evidence-logs",
            "click @e1 --expect Saved",
        ],
        vec![Some(batch_reply(vec![json!({
            "action":action,"failure":f,"verificationCode":"step_scope_lost","blocksBatch":true,
            "receipt":{"dispatch":"accepted","observation":"unavailable","verification":"unverified"}
        })]))],
        false,
    );
    assert_eq!(r.actions(), ["batch"]);
    assert_eq!(r.report()["artifacts"]["screenshot"], "no_target");
}
