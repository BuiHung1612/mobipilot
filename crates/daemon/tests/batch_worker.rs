//! Exercise the real wire dispatcher and leased worker with private fake targets only.
mod support;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use support::{APP, Daemon, request_at};

fn plan(steps: Vec<Value>) -> Value {
    json!({"action":"batch","session":"qa","device":"emulator-5554","steps":steps,"bail":false,
      "budgetMs":8000,"notAfterMs":wire::Batch::deadline_ms(8000)})
}
fn step(c: Value) -> Value {
    json!({"command":c})
}
fn launcher(d: &Daemon, session: &str) -> bool {
    let v = d.request(json!({"action":"snapshot","session":session,"interactive":true}));
    assert_eq!(v["success"], true, "{v}");
    v["data"]["snapshot"]
        .as_str()
        .unwrap()
        .contains("launcher-fixture")
}

#[test]
fn a_bad_suffix_and_an_expired_plan_do_not_deliver_an_earlier_input() {
    let d = Daemon::start("android");
    let open = step(json!({"action":"open","app":APP}));
    for invalid in [
        json!({"action":"cancel"}),
        json!({"action":"location","position":"someday,far"}),
        json!({"action":"swipe","direction":"sideways"}),
        json!({"action":"open","app":APP,"env":["MISSING_EQUALS"]}),
    ] {
        let bad = d.request(plan(vec![open.clone(), step(invalid)]));
        assert_eq!(bad["code"], "invalid_argument", "{bad}");
        assert!(launcher(&d, "qa"));
    }
    let mut expired = plan(vec![open]);
    expired["notAfterMs"] = 1.into();
    let receipt = d.request(expired);
    assert_eq!(
        receipt["data"]["stop"]["code"], "deadline_exceeded",
        "{receipt}"
    );
    assert_eq!(receipt["data"]["steps"], json!([]));
    assert!(launcher(&d, "qa"));
}

#[test]
fn one_request_keeps_order_and_stops_after_the_explicit_guard_even_with_bail_false() {
    let d = Daemon::start("android");
    let r=d.request(plan(vec![
       step(json!({"action":"open","app":APP})),
       json!({"command":{"action":"click","target":"#tab-list"},"after":{"expect":{"text":"does-not-exist","gone":false,"timeoutMs":150}}}),
       step(json!({"action":"click","target":"#tab-login"}))
    ]));
    let rows = r["data"]["steps"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{r}");
    assert_eq!(rows[1]["failure"]["code"], "expectation_failed", "{r}");
    assert_eq!(rows[1]["verificationCode"], "wait_timeout", "{r}");
    assert_eq!(rows[1]["receipt"]["verification"], "unmet", "{r}");
    assert_eq!(rows[1]["receipt"]["dispatch"], "accepted");
    assert_eq!(rows[1]["blocksBatch"], true);
    let tree = d.request(json!({"action":"snapshot","session":"qa","interactive":true}));
    assert!(
        tree["data"]["snapshot"].as_str().unwrap().contains("Row 1"),
        "{tree}"
    );
}

#[test]
fn a_stolen_claim_stops_the_suffix_on_the_original_worker() {
    let d = Daemon::start("android");
    let socket = d.socket();
    let plan = plan(vec![
        step(json!({"action":"wait","ms":1200})),
        step(json!({"action":"open","app":APP})),
    ]);
    let running = std::thread::spawn(move || request_at(&socket, &plan));
    let by = Instant::now() + Duration::from_secs(4);
    loop {
        let status = d.request(json!({"action":"status"}));
        if status["data"]["targets"][0]["claimedBy"] == "qa" {
            break;
        }
        assert!(Instant::now() < by, "batch did not acquire its target");
        std::thread::sleep(Duration::from_millis(5));
    }
    let other = d.request(json!({"action":"snapshot","session":"other","force":true}));
    assert_eq!(other["success"], true, "{other}");
    let r = running.join().unwrap();
    let report = &r["data"];
    let stopped = report["stop"]["code"] == "batch_scope_lost"
        || report["steps"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["action"]["code"] == "step_scope_lost")
        });
    assert!(stopped, "{r}");
    assert!(launcher(&d, "other"));
}

#[test]
fn cancel_ends_the_plan_without_running_the_next_action() {
    let d = Daemon::start("android");
    let socket = d.socket();
    let plan = plan(vec![
        step(json!({"action":"wait","text":"never-on-fixture","timeout":6000})),
        step(json!({"action":"open","app":APP})),
    ]);
    let running = std::thread::spawn(move || request_at(&socket, &plan));
    let by = Instant::now() + Duration::from_secs(4);
    loop {
        let cancel = d.request(json!({"action":"cancel","session":"qa"}));
        if cancel["data"]["cancelled"] == true {
            break;
        }
        assert!(Instant::now() < by, "no running batch to cancel");
        std::thread::sleep(Duration::from_millis(10));
    }
    let r = running.join().unwrap();
    assert!(
        r["data"]["stop"]["code"] == "cancelled"
            || r["data"]["steps"][0]["action"]["code"] == "cancelled",
        "{r}"
    );
    assert!(launcher(&d, "qa"));
}

#[test]
fn an_outer_deadline_that_preempts_the_guard_cannot_claim_a_full_guard_timeout() {
    let d = Daemon::start("android");
    let launched = d.request(plan(vec![step(json!({"action":"open","app":APP}))]));
    assert_eq!(
        launched["data"]["steps"][0]["action"]["success"], true,
        "{launched}"
    );
    let mut bounded = plan(vec![
        json!({"command":{"action":"click","target":"#tab-list"},"after":{"expect":{"text":"does-not-exist","gone":false,"timeoutMs":3000}}}),
        step(json!({"action":"click","target":"#tab-login"})),
    ]);
    bounded["budgetMs"] = 600.into();
    bounded["notAfterMs"] = wire::Batch::deadline_ms(600).into();
    let received = d.request(bounded);
    let rows = received["data"]["steps"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{received}");
    assert_eq!(rows[0]["receipt"]["dispatch"], "accepted", "{received}");
    assert_eq!(
        rows[0]["receipt"]["verification"], "unverified",
        "{received}"
    );
    assert_eq!(rows[0]["verificationCode"], "step_expired", "{received}");
    assert_eq!(rows[0]["failure"]["code"], "step_expired", "{received}");
    let tree = d.request(json!({"action":"snapshot","session":"qa","interactive":true}));
    assert!(
        tree["data"]["snapshot"].as_str().unwrap().contains("Row 1"),
        "{tree}"
    );
}
