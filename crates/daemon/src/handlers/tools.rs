//! `logs`, `clipboard` and `location`: what a driver's [`DeviceTools`] offer
//! beside the screen.
//!
//! [`DeviceTools`]: crate::driver::DeviceTools

use serde_json::json;

use super::Call;
use crate::driver::{LogQuery, unsupported};
use crate::wire::{Failure, Success, arg, code, needed};
use crate::worker::{Attached, Outcome};

/// How many lines `logs` returns without `lines`.
const DEFAULT_LINES: u64 = 100;

fn tools<'a>(
    target: &'a mut Attached,
    what: &str,
) -> Result<&'a mut dyn crate::driver::DeviceTools, Failure> {
    match target.tools.as_mut() {
        Some(tools) => Ok(tools.as_mut()),
        None => Err(unsupported(what).into()),
    }
}

pub(super) fn logs(target: &mut Attached, call: &Call, args: &::wire::Logs) -> Outcome {
    let lines = arg("lines", &args.lines)?.unwrap_or(DEFAULT_LINES);
    if lines == 0 {
        return Err(Failure::new(
            code::INVALID_ARGUMENT,
            "--lines must be at least 1",
        ));
    }
    let since = if args.since_last_action {
        let input = target.session(&call.session).input.ok_or_else(|| {
            Failure::new(
                code::INVALID_ARGUMENT,
                "--since-last-action needs an action this session took on the target first (click, fill, type, press, swipe or scroll)",
            )
        })?;
        // A second of slack for the action's own log lines.
        Some(crate::driver::local_stamp(
            input.wall - std::time::Duration::from_secs(1),
        ))
    } else {
        None
    };
    let query = LogQuery {
        since,
        app: args.app.clone(),
        grep: args.grep.clone(),
        lines: usize::try_from(lines).unwrap_or(usize::MAX),
        crashes: args.crashes,
    };
    let logs = tools(target, "logs")?.logs(&query)?;
    Ok(Success::new(json!({
        "lines": logs.lines,
        "truncated": logs.truncated,
        "source": logs.source,
    })))
}

pub(super) fn clipboard(target: &mut Attached, _call: &Call, args: &::wire::Clipboard) -> Outcome {
    let text = tools(target, "clipboard")?.clipboard(args.text.as_deref())?;
    Ok(Success::new(json!({
        "action": if args.text.is_some() { "set" } else { "get" },
        "text": text,
    })))
}

/// `LAT,LON` in decimal degrees.
fn parse_position(text: &str) -> Result<(f64, f64), Failure> {
    let bad = || {
        Failure::new(
            code::INVALID_ARGUMENT,
            format!(
                "position takes LAT,LON in decimal degrees, such as 21.0278,105.8342, not {text:?}"
            ),
        )
    };
    let (lat, lon) = text.split_once(',').ok_or_else(bad)?;
    let lat: f64 = lat.trim().parse().map_err(|_| bad())?;
    let lon: f64 = lon.trim().parse().map_err(|_| bad())?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(bad());
    }
    Ok((lat, lon))
}

pub(super) fn location(target: &mut Attached, _call: &Call, args: &::wire::Location) -> Outcome {
    let (latitude, longitude) = parse_position(needed("location", "position", &args.position)?)?;
    tools(target, "location")?.location(latitude, longitude)?;
    Ok(Success::new(
        json!({"latitude": latitude, "longitude": longitude}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_is_lat_comma_lon_within_range() {
        assert_eq!(
            parse_position("21.0278, 105.8342").unwrap(),
            (21.0278, 105.8342)
        );
        assert_eq!(parse_position("-33.8,-70").unwrap(), (-33.8, -70.0));
        for bad in ["", "1", "a,b", "91,0", "0,181", "1,2,3"] {
            assert!(parse_position(bad).is_err(), "{bad:?}");
        }
    }
}
