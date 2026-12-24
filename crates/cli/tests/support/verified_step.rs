//! Script logical device operations inside one fake worker response. These are
//! not socket exchanges. Real worker and single-wire-call regressions are separate.
use serde_json::{Value, json};
use wire::{AfterStep, Command, StepOutcome, StepRead, StepReply};

pub fn simulate(request: &Value, mut device: impl FnMut(&Value) -> Option<Value>) -> Option<Value> {
    let routed = request["action"] == "verified_step";
    if !routed && request.get("afterStep").is_none() {
        return device(request);
    }
    let after: AfterStep =
        serde_json::from_value(request[if routed { "after" } else { "afterStep" }].clone())
            .unwrap();
    let raw = if routed { &request["command"] } else { request };
    let cmd: Command = serde_json::from_value(raw.clone()).unwrap();
    let unpack = |r: Value| StepReply {
        success: r["success"] == true,
        data: r["data"].clone(),
        error: r["error"].as_str().map(str::to_owned),
        code: r["code"].as_str().map(str::to_owned),
        warning: r["warning"].as_str().map(str::to_owned),
    };
    let action = unpack(device(raw)?);
    let out = StepOutcome::finish(&cmd, &after, action, after.deadline(), |read, _| {
        let op = match read {
            StepRead::Wait(g, ms) => {
                json!({"action":"wait","text":g.text,"state":if g.gone{"hidden"}else{"visible"},"timeout":ms})
            }
            StepRead::Screen(kind) => {
                json!({"action":"snapshot","interactive":true,"delta":kind==wire::ObserveStep::Delta})
            }
        };
        device(&op)
            .filter(Value::is_object)
            .map(unpack)
            .unwrap_or_else(|| StepReply::failed("read_unavailable", "no usable device reply"))
    });
    Some(json!({"success":true,"data":{"stepResultV1":out},"error":null}))
}
