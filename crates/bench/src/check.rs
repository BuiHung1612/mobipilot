//! Device-free C2 baseline: fake app tasks and the existing Criterion suites.
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{fake_devices::FakeDevices, micro, process, tasks};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub os: String,
    pub arch: String,
    pub tasks: Vec<tasks::Outcome>,
    /// Lower is better for every metric. Task elapsed time is informational:
    /// process startup and settling dominate it; Criterion owns latency gates.
    pub metrics: BTreeMap<String, f64>,
}

pub fn run(root: &Path, program: &Path, out: &Path) -> Result<Report, String> {
    let devices = FakeDevices::new(program.to_owned(), "android:emulator-5554");
    // Attach before timing a task so daemon startup is excluded.
    devices.cli(&["devices"]);
    let tasks: Vec<_> = tasks::TASKS
        .iter()
        .map(|t| tasks::run(&devices, t))
        .collect::<Result<_, _>>()?;
    drop(devices);
    fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let home = std::path::absolute(out.join("criterion")).map_err(|e| e.to_string())?;
    // Never read estimates left over from a previous invocation.
    if home.exists() {
        fs::remove_dir_all(&home).map_err(|e| e.to_string())?;
    }
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command
        .current_dir(root)
        .env("CRITERION_HOME", &home)
        .args(micro::bench_args(root))
        .args(["-j2", "--"])
        .args(micro::CRITERION_FLAGS);
    let result = process::run(&mut command, Duration::from_secs(1800))?;
    fs::write(
        out.join("micro.log"),
        format!("{}\n{}", result.stdout, result.stderr),
    )
    .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(format!(
            "microbenchmarks failed; see {}",
            out.join("micro.log").display()
        ));
    }
    let measured = micro::criterion::read(&home, &result.stdout)?;
    if measured.is_empty() {
        return Err("microbenchmarks produced no measurements".into());
    }
    let mut metrics = BTreeMap::new();
    for m in measured {
        metrics.insert(format!("{}/median_ns", m.id), m.median_ns as f64);
        if let Some(n) = m.allocations {
            metrics.insert(format!("{}/allocations", m.id), n as f64);
        }
        if let Some(n) = m.bytes_allocated {
            metrics.insert(format!("{}/bytes", m.id), n as f64);
        }
    }
    Ok(Report {
        schema_version: 1,
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        tasks,
        metrics,
    })
}

impl Report {
    pub fn compare(&self, baseline: &Self, tolerance: f64) -> Result<Vec<String>, String> {
        if !tolerance.is_finite() || tolerance < 0.0 {
            return Err("tolerance must be finite and nonnegative".into());
        }
        if self.schema_version != 1
            || baseline.schema_version != 1
            || self.os != baseline.os
            || self.arch != baseline.arch
        {
            return Err("baseline schema, OS and architecture must match this run".into());
        }
        if baseline.tasks.is_empty() || baseline.metrics.is_empty() {
            return Err("empty baseline".into());
        }
        let mut failures = Vec::new();
        for old in &baseline.tasks {
            match self.tasks.iter().find(|t| t.name == old.name) {
                None => failures.push(format!("missing task {}", old.name)),
                Some(t) => {
                    if old.passed && !t.passed {
                        failures.push(format!("{} no longer passes", t.name));
                    }
                    for (key, now, before) in [
                        ("steps_run", t.steps_run, old.steps_run),
                        ("steps_failed", t.steps_failed, old.steps_failed),
                    ] {
                        if now as f64 > before as f64 * (1.0 + tolerance / 100.0) {
                            failures.push(format!("{}/{key}: {before} -> {now}", t.name));
                        }
                    }
                }
            }
        }
        for (id, before) in &baseline.metrics {
            if !before.is_finite() || *before < 0.0 {
                return Err(format!("invalid baseline metric {id}"));
            }
            match self.metrics.get(id) {
                None => failures.push(format!("missing metric {id}")),
                Some(now) if !now.is_finite() || *now < 0.0 => {
                    return Err(format!("invalid metric {id}"));
                }
                Some(now) if *now > before * (1.0 + tolerance / 100.0) => {
                    failures.push(format!("{id}: {before} -> {now}"))
                }
                Some(_) => {}
            }
        }
        Ok(failures)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn report() -> Report {
        Report {
            schema_version: 1,
            os: "test".into(),
            arch: "test".into(),
            tasks: vec![tasks::Outcome {
                name: "login".into(),
                passed: true,
                steps_run: 3,
                steps_failed: 0,
                elapsed_ms: 10.0,
            }],
            metrics: BTreeMap::from([("decode/median_ns".into(), 100.0)]),
        }
    }
    #[test]
    fn comparison_checks_threshold_tasks_missing_and_invalid_values() {
        let baseline = report();
        let mut now = report();
        now.metrics.insert("decode/median_ns".into(), 125.0);
        assert!(now.compare(&baseline, 25.0).unwrap().is_empty());
        now.metrics.insert("decode/median_ns".into(), 126.0);
        assert_eq!(now.compare(&baseline, 25.0).unwrap().len(), 1);
        now.tasks[0].passed = false;
        assert_eq!(now.compare(&baseline, 1000.0).unwrap().len(), 1);
        now.tasks[0].passed = true;
        now.tasks[0].steps_failed = 1;
        assert_eq!(now.compare(&baseline, 1000.0).unwrap().len(), 1);
        now.tasks.clear();
        now.metrics.clear();
        assert_eq!(now.compare(&baseline, 25.0).unwrap().len(), 2);
        assert!(now.compare(&baseline, f64::NAN).is_err());
        now.os = "other".into();
        assert!(now.compare(&baseline, 25.0).is_err());
    }
}
