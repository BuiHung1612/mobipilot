//! Simulator-only preferences, applied before reading or launching an app.

use super::super::driver::DriverError;

const SETTINGS: [(&str, &str, bool); 2] = [
    ("com.apple.Accessibility", "ReduceMotionEnabled", true),
    ("com.apple.WebUI", "AutoFillPasswords", false),
];

/// Reads each setting and writes the ones that differ, verified by a
/// read-back. The settings are independent and each `defaults` call is a
/// `simctl spawn`, about 300 ms, and two of them in flight take about twice
/// that, so a setting the Simulator's stored preferences already hold at the
/// wanted value (`stored`, a host-side read) is accepted without any call.
pub(super) fn apply(
    skipped: bool,
    stored: impl Fn(&str, &str) -> Option<bool> + Sync,
    defaults: impl Fn(&[&str]) -> Result<String, DriverError> + Sync,
) -> Result<&'static str, DriverError> {
    if skipped {
        return Ok("skipped (MOBIPILOT_SIMULATOR_PREFS=0)");
    }
    let (stored, defaults) = (&stored, &defaults);
    std::thread::scope(|scope| {
        let each: Vec<_> = SETTINGS
            .iter()
            .map(|&setting| scope.spawn(move || ensure(setting, stored, defaults)))
            .collect();
        for handle in each {
            handle.join().unwrap_or_else(|_| {
                Err(DriverError::new(
                    "simulator_preferences",
                    "a preference check panicked",
                ))
            })?;
        }
        Ok(())
    })?;
    Ok("applied: Reduce Motion on, password AutoFill off (preferences verified)")
}

fn ensure(
    (domain, key, enabled): (&str, &str, bool),
    stored: &impl Fn(&str, &str) -> Option<bool>,
    defaults: &impl Fn(&[&str]) -> Result<String, DriverError>,
) -> Result<(), DriverError> {
    if stored(domain, key) == Some(enabled) {
        return Ok(());
    }
    let expected = if enabled { "1" } else { "0" };
    let read = defaults(&["read", domain, key]);
    if let Err(hung) = &read
        && hung.code == crate::wire::code::SIMULATOR_UNRESPONSIVE
    {
        return Err(hung.clone());
    }
    if read.ok().as_deref().map(str::trim) == Some(expected) {
        return Ok(());
    }
    defaults(&[
        "write",
        domain,
        key,
        "-bool",
        if enabled { "true" } else { "false" },
    ])?;
    let actual = defaults(&["read", domain, key])?;
    if actual.trim() != expected {
        return Err(DriverError::new(
            "simulator_preferences",
            format!("{domain}.{key} did not read back as {expected}"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[test]
    fn a_hung_simulator_fails_at_once_with_its_own_code() {
        let calls = Mutex::new(0);
        let hung = |_: &[&str]| {
            *calls.lock().unwrap() += 1;
            Err(DriverError::new(
                crate::wire::code::SIMULATOR_UNRESPONSIVE,
                "hangs",
            ))
        };
        let error = apply(false, |_, _| None, hung).unwrap_err();
        assert_eq!(error.code, "simulator_unresponsive");
        // One read per setting; no write follows a read that hung.
        assert_eq!(*calls.lock().unwrap(), 2);
    }

    #[test]
    fn fake_defaults_are_verified_idempotent_and_skippable() {
        let stored = Mutex::new(HashMap::new());
        let writes = Mutex::new(0);
        let run = |args: &[&str]| {
            let key = (args[1].to_owned(), args[2].to_owned());
            let mut stored = stored.lock().unwrap();
            if args[0] == "write" {
                stored.insert(key, if args[4] == "true" { "1" } else { "0" }.to_owned());
                *writes.lock().unwrap() += 1;
                Ok(String::new())
            } else {
                stored
                    .get(&key)
                    .cloned()
                    .ok_or_else(|| DriverError::new("missing", "unset"))
            }
        };
        assert!(
            apply(false, |_, _| None, run)
                .unwrap()
                .starts_with("applied")
        );
        assert!(
            apply(false, |_, _| None, run)
                .unwrap()
                .starts_with("applied")
        );
        assert_eq!(*writes.lock().unwrap(), 2);
        let stored = stored.into_inner().unwrap();
        assert_eq!(
            stored[&(
                "com.apple.Accessibility".into(),
                "ReduceMotionEnabled".into()
            )],
            "1"
        );
        assert_eq!(
            stored[&("com.apple.WebUI".into(), "AutoFillPasswords".into())],
            "0"
        );
        assert!(
            apply(true, |_, _| None, |_| panic!("skip must not call defaults"))
                .unwrap()
                .starts_with("skipped")
        );
    }

    #[test]
    fn a_failed_write_or_readback_is_not_reported_as_applied() {
        assert!(
            apply(
                false,
                |_, _| None,
                |_| Err(DriverError::new("failed", "defaults failed"))
            )
            .is_err()
        );
        assert!(apply(false, |_, _| None, |_| Ok("0".into())).is_err());
    }

    #[test]
    fn stored_preferences_at_the_wanted_values_need_no_simulator_call() {
        let wanted = |_: &str, key: &str| Some(key == "ReduceMotionEnabled");
        let report = apply(false, wanted, |_| panic!("no simctl spawn expected")).unwrap();
        assert!(report.starts_with("applied"));
    }

    #[test]
    fn a_stored_value_that_differs_still_goes_through_defaults() {
        let calls = Mutex::new(0);
        let stale = |_: &str, _: &str| Some(false);
        let run = |args: &[&str]| {
            *calls.lock().unwrap() += 1;
            // Reads answer the wanted value after the write: Reduce Motion 1, AutoFill 0.
            Ok(if args[2] == "ReduceMotionEnabled" {
                "1"
            } else {
                "0"
            }
            .to_owned())
        };
        apply(false, stale, run).unwrap();
        // Reduce Motion: stored false != true, so read (matches) = 1 call; AutoFill: stored matches.
        assert_eq!(*calls.lock().unwrap(), 1);
    }
}
