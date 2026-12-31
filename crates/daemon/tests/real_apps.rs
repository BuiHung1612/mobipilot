//! The tests on the default apps (design D1 of the `pass-4-fixes` change):
//! one per finding of the fourth pass on real apps, designs D2 to D9, on the
//! app that showed it, through the `mobipilot` CLI against a daemon of
//! its own, as `devices.rs` drives the fixtures. A Simulator's Settings,
//! Maps, Calendar and Photos run when `MOBIPILOT_SIM_UDID` names a booted
//! Simulator, an emulator's Settings, Clock and Chrome when
//! `MOBIPILOT_ANDROID_SERIAL` names one; without them each test prints why
//! it skipped and passes. A test that needs the network, Maps' search and
//! Chrome's page, skips with that reason when the host reaches no server.
//!
//! Each test asserts the replies' fields and the listings, never a number of
//! milliseconds, since a shared runner's timers and load are not a developer
//! Mac's, and prints what it saw. A fresh device shows first-launch sheets
//! and permission alerts, which the tests answer as a person would. A
//! failing test names the finding it reproduced, which a task of the change
//! fixes; a test that passes on CI did not reproduce its finding there; and
//! design D1's "As found" records each verdict. The Simulator is left with the Expo fixture
//! on its Login tab, Bold Text off; the emulator's apps are stopped and its
//! dark theme off.

mod support;

use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
#[cfg(target_os = "macos")]
use simulator::{
    DriverOptions, ForegroundTree, Lifecycle, SimulatorDriver, Tree, TreeBackend, TreeChoice,
    TreeOptions,
};
use support::{Daemon, TempDir};

/// `eprintln!` past the test harness's capture, which leaves a passing
/// test's output out of a run's log: the lines that say what a test
/// measured, which a CI run shows whether the test passed or failed.
macro_rules! report {
    ($($arg:tt)*) => {{
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

const SIM_VAR: &str = "MOBIPILOT_SIM_UDID";
const SERIAL_VAR: &str = "MOBIPILOT_ANDROID_SERIAL";

const EXPO: &str = "dev.mobipilot.fixture.expo";
#[cfg(target_os = "macos")]
const SWIFTUI: &str = "dev.mobipilot.fixture.swiftui";

/// One test at a time drives the device.
static DEVICE: Mutex<()> = Mutex::new(());

fn device_lock() -> MutexGuard<'static, ()> {
    DEVICE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The value of `var`, or `None` after printing why `test` is skipped.
fn gate(var: &str, test: &str) -> Option<String> {
    match std::env::var(var) {
        Ok(value) if !value.trim().is_empty() => Some(value.trim().to_owned()),
        _ => {
            eprintln!("skipped {test}: set {var} to run it against a real target");
            None
        }
    }
}

/// Whether the host reaches a server on the internet; prints why `test` is
/// skipped when it does not.
fn network(test: &str) -> bool {
    let reached = ["example.com:80", "apple.com:443"].iter().any(|host| {
        host.to_socket_addrs().is_ok_and(|mut addrs| {
            addrs.any(|addr| TcpStream::connect_timeout(&addr, Duration::from_secs(5)).is_ok())
        })
    });
    if !reached {
        eprintln!("skipped {test}: the host reaches no server on the internet");
    }
    reached
}

/// The `mobipilot` binary, built beside the daemon under test.
fn cli_bin() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let dir = Path::new(support::BIN)
            .parent()
            .expect("the daemon lives in a directory");
        // Under cargo-nextest each test is a process; see crates/cli/tests/support/mod.rs.
        if std::env::var_os("MOBIPILOT_TESTS_PREBUILT").is_some() && dir.join("mobipilot").exists()
        {
            return dir.join("mobipilot");
        }
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .args(["build", "--quiet", "-p", "mobipilot", "--bin", "mobipilot"])
            .current_dir(env!("CARGO_MANIFEST_DIR"));
        if dir.file_name().is_some_and(|name| name == "release") {
            cargo.arg("--release");
        }
        let status = cargo.status().expect("cargo runs");
        assert!(status.success(), "cargo build -p mobipilot failed");
        dir.join("mobipilot")
    })
    .clone()
}

/// One CLI run in JSON mode.
#[derive(Debug)]
struct Run {
    args: Vec<String>,
    code: Option<i32>,
    reply: Value,
    stderr: String,
}

impl Run {
    fn ok(&self) -> bool {
        self.code == Some(0) && self.reply["success"] == true
    }

    /// The reply's `data`, asserting the command succeeded.
    #[track_caller]
    fn data(&self) -> Value {
        assert!(
            self.ok(),
            "`{}` failed (exit {:?}): {}\nstderr: {}",
            self.args.join(" "),
            self.code,
            self.reply,
            self.stderr
        );
        self.reply["data"].clone()
    }

    fn error(&self) -> &str {
        self.reply["error"].as_str().unwrap_or_default()
    }

    fn code(&self) -> &str {
        self.reply["code"].as_str().unwrap_or_default()
    }
}

/// A daemon without fake targets on a private socket directory, and the CLI
/// pointed at it, on one device. Dropping it shuts the daemon down.
struct Env {
    daemon: Daemon,
    home: TempDir,
    device: String,
}

impl Env {
    fn start(device: &str) -> Env {
        let mut builder = Daemon::builder().env("MOBIPILOT_IDLE_TIMEOUT_MS", "300000");
        if let Ok(jar) = std::env::var("MOBIPILOT_JAR") {
            builder = builder.env("MOBIPILOT_JAR", &jar);
        }
        let env = Env {
            daemon: builder.start(),
            home: TempDir::new(),
            device: device.to_owned(),
        };
        cli_bin();
        env
    }

    /// Runs `args` in JSON mode on the device and prints the reply, less a
    /// listing, which `listing` prints.
    fn run(&self, args: &[&str]) -> Run {
        let mut command = Command::new(cli_bin());
        support::clean_env(&mut command);
        command
            .args(["--json", "--device", &self.device])
            .args(args)
            .env("HOME", self.home.path())
            .env("MOBIPILOT_SOCKET_DIR", &self.daemon.dir)
            .env("MOBIPILOT_DAEMON_BIN", support::BIN)
            .current_dir(self.home.path())
            .stdin(Stdio::null());
        let output = command.output().expect("the CLI runs");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let reply: Value = serde_json::from_str(stdout.trim_end()).unwrap_or_else(|e| {
            panic!(
                "`{}` printed no JSON ({e}): {stdout:?}; stderr: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        let mut shown = reply.clone();
        if let Some(data) = shown["data"].as_object_mut() {
            data.remove("snapshot");
            data.remove("refs");
        }
        eprintln!("$ {}\n  {shown}", args.join(" "));
        Run {
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            code: output.status.code(),
            reply,
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// The listing of `snapshot` with `args`, printed.
    #[track_caller]
    fn listing(&self, args: &[&str]) -> String {
        let mut all = vec!["snapshot"];
        all.extend_from_slice(args);
        let data = self.run(&all).data();
        let listing = data["snapshot"].as_str().unwrap_or_default().to_owned();
        eprintln!(
            "  origin {}:\n{}",
            data["origin"].as_str().unwrap_or("-"),
            indent(&listing)
        );
        listing
    }

    fn interactive(&self) -> String {
        self.listing(&["-i"])
    }

    fn full(&self) -> String {
        self.listing(&[])
    }

    fn settle(&self) -> Value {
        self.run(&["wait", "--settle"]).data()
    }

    /// Answers what a fresh device puts over an app: clicks the first button
    /// of the interactive listing named exactly one of `labels`, settles and
    /// looks again, up to `rounds` times. Returns the labels clicked.
    fn dismiss(&self, labels: &[&str], rounds: usize) -> Vec<String> {
        let mut clicked = Vec::new();
        for _ in 0..rounds {
            let listing = self.interactive();
            let Some((reference, label)) = labels
                .iter()
                .find_map(|label| ref_named(&listing, label).map(|r| (r, *label)))
            else {
                break;
            };
            if self.run(&["click", &reference]).ok() {
                clicked.push(label.to_owned());
            }
            self.settle();
        }
        if !clicked.is_empty() {
            eprintln!("  dismissed {clicked:?}");
        }
        clicked
    }

    fn shutdown(mut self) {
        let _ = self.run(&["shutdown"]);
        let _ = self.daemon.wait_exit(Duration::from_secs(15));
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if self.daemon.is_running() {
            if let Ok(mut stream) = UnixStream::connect(self.daemon.socket()) {
                let _ = stream.write_all(b"{\"action\":\"shutdown\"}\n");
            }
            let _ = self.daemon.wait_exit(Duration::from_secs(15));
        }
    }
}

fn indent(listing: &str) -> String {
    listing
        .lines()
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The ref of the first element of a listing named exactly `name`, as `@eN`.
fn ref_named(listing: &str, name: &str) -> Option<String> {
    let quoted = format!(" \"{name}\" [");
    listing
        .lines()
        .find(|line| line.contains(&quoted) && line.contains("ref=e"))
        .and_then(line_ref)
}

/// The ref of the first line of a listing holding `needle`, as `@eN`.
fn ref_with(listing: &str, needle: &str) -> Option<String> {
    listing
        .lines()
        .find(|line| line.contains(needle) && line.contains("ref=e"))
        .and_then(line_ref)
}

/// A listing line's ref, as `@eN`.
fn line_ref(line: &str) -> Option<String> {
    let start = line.find("ref=e")? + 5;
    let digits: String = line[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    (!digits.is_empty()).then(|| format!("@e{digits}"))
}

/// Polls `done` every half second for up to `within`.
fn eventually(within: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

// The Simulator: Settings, Maps, Calendar and Photos.

const PREFERENCES: &str = "com.apple.Preferences";
const MAPS: &str = "com.apple.Maps";
const CALENDAR: &str = "com.apple.mobilecal";
const PHOTOS: &str = "com.apple.mobileslideshow";

/// What a fresh Simulator puts over the default apps, answered as a person
/// who keeps the defaults would answer: a feature sheet's button, a
/// permission alert's refusal.
const FIRST_LAUNCH: &[&str] = &["Continue", "Not Now", "Don’t Allow", "Don't Allow"];

fn simctl(args: &[&str]) -> String {
    Command::new("xcrun")
        .arg("simctl")
        .args(args)
        .stderr(Stdio::null())
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// Stops the default apps a test opens and puts the Expo fixture back on its
/// Login tab when dropped, where the shared Simulator is left.
struct SimulatorReset {
    udid: String,
    apps: &'static [&'static str],
}

impl SimulatorReset {
    fn new(udid: &str, apps: &'static [&'static str]) -> SimulatorReset {
        for app in apps {
            simctl(&["terminate", udid, app]);
        }
        SimulatorReset {
            udid: udid.to_owned(),
            apps,
        }
    }
}

impl Drop for SimulatorReset {
    fn drop(&mut self) {
        for app in self.apps {
            simctl(&["terminate", &self.udid, app]);
        }
        let restored = Command::new("xcrun")
            .args([
                "simctl",
                "launch",
                "--terminate-running-process",
                &self.udid,
                EXPO,
            ])
            .env("SIMCTL_CHILD_FIXTURE_INITIAL_TAB", "login")
            .output();
        if !restored.is_ok_and(|out| out.status.success()) {
            eprintln!("could not put the Expo fixture back on its Login tab");
        }
    }
}

/// The Simulator's iOS, as `devices` names it.
fn ios_version(env: &Env) -> String {
    let listed = env.run(&["devices"]).data();
    listed["devices"]
        .as_array()
        .and_then(|devices| devices.iter().find(|d| d["id"] == env.device.as_str()))
        .and_then(|device| device["os"].as_str())
        .unwrap_or("iOS")
        .to_owned()
}

/// The app in front, as a listing's `origin` names it.
fn origin(env: &Env) -> String {
    let data = env.run(&["snapshot", "-i"]).data();
    data["origin"].as_str().unwrap_or_default().to_owned()
}

/// Opens `app`, answering what stands in front of it as `dismiss` does. On a
/// Simulator booted minutes before, the first read can fail while
/// accessibility starts (`no_foreground`), and a permission alert that comes
/// up while open reads the app's tree ends the read (`foreground_changed`):
/// the app, or an alert over it, is waited for, and the app opened again
/// when neither comes.
fn open_past_first_launch(env: &Env, app: &str) {
    for _ in 0..3 {
        let opened = env.run(&["open", app, "--timeout", "30000"]);
        if opened.ok() {
            break;
        }
        eprintln!(
            "  open {app} answered {}: {}",
            opened.code(),
            opened.error()
        );
        let up = eventually(Duration::from_secs(20), || {
            let data = env.run(&["snapshot", "-i"]).data();
            let listing = data["snapshot"].as_str().unwrap_or_default();
            data["origin"] == app || listing.contains("Allow")
        });
        if up {
            break;
        }
    }
    env.dismiss(FIRST_LAUNCH, 6);
}

/// Taps the centre of what `selector` names by its point, where a click on
/// it is refused: iOS 27's floating toolbars count their own buttons as
/// covered (design D9a).
#[track_caller]
fn tap_box(env: &Env, selector: &str) -> Value {
    let found = env.run(&["get", "box", selector]).data();
    let x =
        found["x"].as_f64().unwrap_or_default() + found["width"].as_f64().unwrap_or_default() / 2.0;
    let y = found["y"].as_f64().unwrap_or_default()
        + found["height"].as_f64().unwrap_or_default() / 2.0;
    env.run(&["click", &format!("{x:.0}"), &format!("{y:.0}")])
        .data()
}

/// Design D2 on the Simulator's Settings: `simctl launch` right after the
/// app's termination and a press of Home failed with `NSPOSIXErrorDomain 3`,
/// ten times across two runs of the fourth pass, a retry 3 s later working
/// every time. Ten rounds of terminate, Home and `open --relaunch`; a
/// refusal is counted, and none may stand: the driver launches once more
/// after a refusal, which the reply's `retriedAfterMs` counts.
#[test]
fn simulator_settings_a_launch_right_after_terminate_and_home_is_not_refused() {
    let test = "simulator_settings_a_launch_right_after_terminate_and_home_is_not_refused";
    let Some(udid) = gate(SIM_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let _reset = SimulatorReset::new(&udid, &[PREFERENCES]);
    let env = Env::start(&udid);
    env.run(&["open", PREFERENCES, "--timeout", "30000"]).data();
    let mut refused = Vec::new();
    let mut unsettled = 0;
    let mut retried = 0;
    for round in 1..=10 {
        simctl(&["terminate", &udid, PREFERENCES]);
        env.run(&["press", "Home"]).data();
        let opened = env.run(&["open", PREFERENCES, "--relaunch", "--timeout", "15000"]);
        if !opened.ok() {
            refused.push(format!(
                "round {round}: {} {}",
                opened.code(),
                opened.error()
            ));
            continue;
        }
        if opened.reply["data"]["retriedAfterMs"].is_number() {
            retried += 1;
        }
        if opened.reply["data"]["settled"] != true {
            unsettled += 1;
        }
    }
    eprintln!(
        "{udid}: {} of 10 launches refused, {retried} retried after a refusal, {unsettled} answered unsettled: {refused:#?}",
        refused.len()
    );
    assert!(
        refused.is_empty(),
        "D2: {} of 10 launches right after terminate and Home failed: {refused:#?}",
        refused.len()
    );
    env.shutdown();
}

/// Design D9d on a default app, the list screen under iOS 27, then the
/// switch's read-back (`real-app-fixes`): Settings' list lists its rows,
/// and after a press of Bold Text's switch `get value` reads the state the
/// switch took. Bold Text is put back off.
#[test]
fn simulator_settings_lists_its_rows_and_bold_texts_value_follows_its_switch() {
    let test = "simulator_settings_lists_its_rows_and_bold_texts_value_follows_its_switch";
    let Some(udid) = gate(SIM_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let _reset = SimulatorReset::new(&udid, &[PREFERENCES]);
    let env = Env::start(&udid);
    let ios = ios_version(&env);
    env.run(&["open", PREFERENCES, "--timeout", "30000"]).data();
    env.settle();
    let rows = env.interactive();
    assert!(
        rows.contains("\"General\"") || rows.contains("\"Accessibility\""),
        "D9d: Settings' list lists none of its rows under {ios}:\n{rows}"
    );
    env.run(&["scroll", "down", "300", "--until", "text==Accessibility"]);
    env.run(&["click", "text==Accessibility"]).data();
    env.run(&["wait", "text==Display & Text Size", "--timeout", "15000"])
        .data();
    env.run(&["click", "text==Display & Text Size"]).data();
    env.run(&["wait", "text==Bold Text", "--timeout", "15000"])
        .data();
    let before = env.run(&["get", "value", "text==Bold Text"]).data();
    let was = before["checked"].as_bool();
    let clicked = env.run(&["click", "text==Bold Text"]).data();
    env.settle();
    let after = env.run(&["get", "value", "text==Bold Text"]).data();
    eprintln!(
        "{udid}: Bold Text {was:?} then {:?} after {clicked}",
        after["checked"]
    );
    if after["checked"].as_bool() == Some(true) {
        env.run(&["click", "text==Bold Text"]);
        env.settle();
    }
    assert!(
        was.is_some() && after["checked"].as_bool() == was.map(|on| !on),
        "Bold Text's value did not follow its switch: {before} then {after}"
    );
    env.shutdown();
}

/// The Simulator driver's reads of the screen in front, in-process beside
/// the daemon's: one through the reader and one through the host translator.
/// The driver exists only on macOS, as does what uses it below.
#[cfg(target_os = "macos")]
struct Readers {
    reader: SimulatorDriver,
    translator: SimulatorDriver,
}

#[cfg(target_os = "macos")]
impl Readers {
    fn open() -> Readers {
        let only = |backend| {
            SimulatorDriver::open_with(DriverOptions {
                tree: TreeChoice::Only(backend),
                ..DriverOptions::default()
            })
            .expect("the Simulator driver opens")
        };
        Readers {
            reader: only(TreeBackend::Reader),
            translator: only(TreeBackend::Translator),
        }
    }
}

/// A read's payload, one line per window and per node, two spaces deeper per
/// level: each node's class, identifier, label, text, frame in points, flags,
/// children and scroll.
#[cfg(target_os = "macos")]
fn payload(tree: &ForegroundTree) -> String {
    fn line(
        tree: &ForegroundTree,
        node: &protocol::snapshot::Node,
        level: usize,
        out: &mut String,
    ) {
        let [x, y, width, height] = tree.frame(node);
        out.push_str(&format!(
            "{:indent$}{} id {:?} desc {:?} text {:?} frame [{x:.1}, {y:.1}, {width:.1}, {height:.1}] flags {:?} children {}{}\n",
            "",
            tree.class_of(node),
            node.res_id,
            node.desc,
            node.text,
            node.flags,
            node.children.len(),
            node.scroll.map(|scroll| format!(" scroll {scroll:?}")).unwrap_or_default(),
            indent = level * 2,
        ));
        for child in &node.children {
            line(tree, child, level + 1, out);
        }
    }
    let mut out = format!(
        "backend {:?}, degraded {:?}, foreground {:?}, {} nodes, truncated {:?}\n",
        tree.backend,
        tree.degraded,
        tree.foreground.bundle_id,
        tree.snapshot.node_count,
        tree.snapshot.truncated
    );
    for window in &tree.snapshot.windows {
        out.push_str(&format!(
            "window {} kind {:?} layer {} title {:?} modal {} flags {:?}\n",
            window.id, window.kind, window.layer, window.title, window.modal, window.flags
        ));
        if let Some(root) = &window.root {
            line(tree, root, 1, &mut out);
        }
    }
    out
}

/// One read of `driver`'s backend, retried for up to 10 s while it fails.
#[cfg(target_os = "macos")]
fn read_now(driver: &SimulatorDriver, udid: &str) -> Result<ForegroundTree, String> {
    let mut last = String::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match driver.snapshot(udid, &TreeOptions::default()) {
            Ok(tree) => return Ok(tree),
            Err(error) => last = error.to_string(),
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(last)
}

/// Prints what each stage of a read of the screen in front holds, `screen`
/// naming it: the raw trees the reader's runtime gives
/// (`simulator-reader dump`: modal views honoured, then not), the reader's
/// payload, a second payload 5 s later, the host translator's payload, and
/// the daemon's listings. Returns the daemon's full and interactive
/// listings, one after the other.
#[cfg(target_os = "macos")]
fn stages(env: &Env, readers: &Readers, udid: &str, screen: &str) -> String {
    eprintln!("==== {screen}: the reader's payload");
    let read = read_now(&readers.reader, udid);
    match &read {
        Ok(tree) => eprintln!("{}", payload(tree)),
        Err(error) => eprintln!("the reader's read failed: {error}"),
    }
    let path = readers
        .reader
        .status(udid)
        .ok()
        .and_then(|status| status.tree)
        .and_then(|tree| tree.reader)
        .map(|reader| reader.path);
    eprintln!("==== {screen}: the raw trees (simulator-reader dump)");
    match path {
        Some(path) => {
            let dump = Command::new("xcrun")
                .args(["simctl", "spawn", udid])
                .arg(&path)
                .arg("dump")
                .output()
                .expect("simctl runs");
            eprintln!(
                "exit {:?}\n{}{}",
                dump.status.code(),
                String::from_utf8_lossy(&dump.stdout),
                String::from_utf8_lossy(&dump.stderr)
            );
        }
        None => eprintln!("no reader was spawned"),
    }
    std::thread::sleep(Duration::from_secs(5));
    eprintln!("==== {screen}: the reader's payload 5 s later");
    match read_now(&readers.reader, udid) {
        Ok(tree) => eprintln!("{}", payload(&tree)),
        Err(error) => eprintln!("the reader's read failed: {error}"),
    }
    eprintln!("==== {screen}: the translator's payload");
    match read_now(&readers.translator, udid) {
        Ok(tree) => eprintln!("{}", payload(&tree)),
        Err(error) => eprintln!("the translator's read failed: {error}"),
    }
    eprintln!("==== {screen}: the daemon's listings");
    let full = env.full();
    let interactive = env.interactive();
    format!("{full}\n{interactive}")
}

/// Runs `open` with `args` until it succeeds, three times at most, 5 s
/// apart: on a Simulator booted minutes before, the first read can fail
/// while accessibility starts (`no_foreground`), as for
/// `open_past_first_launch`. The third failure fails the test.
#[cfg(target_os = "macos")]
fn open_retrying(env: &Env, args: &[&str]) {
    let mut all = vec!["open"];
    all.extend_from_slice(args);
    all.extend_from_slice(&["--timeout", "30000"]);
    for attempt in 1..=3 {
        let opened = env.run(&all);
        if opened.ok() || attempt == 3 {
            opened.data();
            return;
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// Design D9d, the list screens under iOS 27: CI's Simulator read Settings'
/// list, the SwiftUI fixture's List and Calendar's New Event form as holding
/// none of their rows. For each screen the test prints what each stage of
/// the read holds (`stages`), for a comparison with another iOS, then
/// asserts that the daemon's listings hold the rows: Settings' General or
/// Accessibility, the fixture's `row-1`, the form's Title field.
#[test]
#[cfg(target_os = "macos")]
fn simulator_list_screens_list_their_rows() {
    let test = "simulator_list_screens_list_their_rows";
    let Some(udid) = gate(SIM_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let _reset = SimulatorReset::new(&udid, &[PREFERENCES, SWIFTUI, CALENDAR]);
    let env = Env::start(&udid);
    let ios = ios_version(&env);
    let readers = Readers::open();
    let mut missing = Vec::new();

    open_retrying(&env, &[PREFERENCES]);
    env.settle();
    let settings = stages(&env, &readers, &udid, "Settings' list");
    if !settings.contains("\"General\"") && !settings.contains("\"Accessibility\"") {
        missing.push("Settings' list: neither General nor Accessibility");
    }

    open_retrying(&env, &[SWIFTUI, "--env", "FIXTURE_INITIAL_TAB=list"]);
    env.run(&["wait", "#row-1", "--timeout", "10000"]);
    env.settle();
    let list = stages(&env, &readers, &udid, "the SwiftUI fixture's List");
    if !list.contains("id=row-1") {
        missing.push("the SwiftUI fixture's List: no row-1");
    }

    open_past_first_launch(&env, CALENDAR);
    env.steady("#add-plus-button");
    tap_box(&env, "#add-plus-button");
    // The form's title reads "New Event" under iOS 27 and "New" under iOS
    // 26.5; its Cancel button is in both.
    env.run(&["wait", "text==Cancel", "--timeout", "15000"])
        .data();
    env.settle();
    let form = stages(&env, &readers, &udid, "Calendar's New Event form");
    if !form.contains("\"Title\"") {
        missing.push("Calendar's New Event form: no Title field");
    }

    assert!(
        missing.is_empty(),
        "D9d: under {ios} the listings miss the rows of {missing:#?}"
    );
    env.shutdown();
}

/// What the Simulator's reader runtime reads of the screen in front, its
/// raw trees with modal views honoured and not (`simulator-reader dump`,
/// from the path `status` names), for a failure to show the shape it met.
fn reader_dump(env: &Env, udid: &str) -> String {
    let status = env.run(&["status"]);
    let path = status.reply["data"]["targets"]
        .as_array()
        .and_then(|targets| {
            targets
                .iter()
                .find_map(|target| target["driver"]["reader"]["path"].as_str())
        })
        .map(str::to_owned);
    let Some(path) = path else {
        return "(status names no reader)".to_owned();
    };
    Command::new("xcrun")
        .args(["simctl", "spawn", udid, &path, "dump"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_else(|error| format!("(the dump did not run: {error})"))
}

/// Maps opened past its first launch with its search field's ref, and `text`
/// in the field. Its suggestions need the network.
fn maps_with(env: &Env, text: &str) -> String {
    open_past_first_launch(env, MAPS);
    env.run(&["wait", "#MapsSearchTextField", "--timeout", "20000"])
        .data();
    env.run(&["click", "#MapsSearchTextField"]).data();
    env.settle();
    env.run(&["fill", "#MapsSearchTextField", text]).data();
    env.settle();
    env.interactive()
}

/// Design D9a on the Simulator's Maps, the controls a header holds: in the
/// site's recording run `click` on the Clear of a recent place's menu was
/// refused as lying under the header while the menu showed it in plain view,
/// and the place card's close button was counted under the card's own
/// header, a tap at either's point reaching it. With "Lisbon" in the search
/// field a click on its clear button empties it; the place card that the
/// search's Enter opens closes by a click on its close button; and a click
/// on the Clear of the recent place's menu, right after the menu was
/// opened, clears the place. A part whose screen does not come, as without
/// the network, is skipped with the reason.
#[test]
fn simulator_maps_the_controls_its_headers_and_menus_hold_are_not_covered() {
    let test = "simulator_maps_the_controls_its_headers_and_menus_hold_are_not_covered";
    let Some(udid) = gate(SIM_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let _reset = SimulatorReset::new(&udid, &[MAPS]);
    let env = Env::start(&udid);
    let listing = maps_with(&env, "Lisbon");
    let full = env.full();
    let clear = ref_with(&full, "id=ClearButton")
        .or_else(|| ref_named(&full, "Clear"))
        .or_else(|| ref_named(&full, "Clear text"))
        .unwrap_or_else(|| panic!("setup: no clear button in:\n{full}\n\nsnapshot -i:\n{listing}"));
    let clicked = env.run(&["click", &clear]);
    assert!(
        clicked.ok(),
        "D9a: the click on the search field's clear button {clear} failed {}: {}",
        clicked.code(),
        clicked.error()
    );
    let value = env.run(&["get", "value", "#MapsSearchTextField"]).data();
    assert!(
        !value["value"]
            .as_str()
            .unwrap_or_default()
            .contains("Lisbon"),
        "the clear button left the field holding {value}"
    );
    if !network(test) {
        env.shutdown();
        return;
    }

    // The place card, opened by the search's Enter.
    env.run(&["fill", "#MapsSearchTextField", "Lisbon"]).data();
    env.run(&["press", "Enter"]).data();
    let card = env.run(&["wait", "#ActionRowItemTypeDirections", "--timeout", "20000"]);
    if !card.ok() {
        eprintln!("{udid}: skipped the place card and the menu: no place card came for Lisbon");
        env.shutdown();
        return;
    }
    env.settle();
    let full = env.full();
    let close = ref_with(&full, "id=CardButtonTypeClose")
        .unwrap_or_else(|| panic!("setup: the place card has no close button:\n{full}"));
    let closed = env.run(&["click", &close]);
    assert!(
        closed.ok(),
        "D9a: the click on the place card's close button {close} failed {}: {}\n{full}\n\nthe \
         reader's raw trees:\n{}",
        closed.code(),
        closed.error(),
        reader_dump(&env, &udid)
    );
    env.settle();

    // The recent place's menu, its Clear clicked as soon as it is open: the
    // search closed, Maps lists the place among its recents once relaunched.
    let results = env.interactive();
    if let Some(search_close) = results
        .lines()
        .find(|line| line.contains("- button \"Close\" [ref=e"))
        .and_then(line_ref)
    {
        env.run(&["click", &search_close]);
        env.settle();
    }
    env.run(&["open", MAPS, "--relaunch", "--timeout", "30000"]);
    env.settle();
    let home = env.interactive();
    let more = home
        .lines()
        .skip_while(|line| !line.contains("id=RecentsSection"))
        .find(|line| line.contains("\"More\" [") && line.contains("ref=e"))
        .and_then(line_ref);
    let Some(more) = more else {
        eprintln!("{udid}: skipped the menu: no recent place with a More button:\n{home}");
        env.shutdown();
        return;
    };
    env.run(&["click", &more]).data();
    let cleared = env.run(&["click", "#ClearButton", "--timeout", "5000"]);
    assert!(
        cleared.ok(),
        "D9a: the click on the Clear of the recent place's menu, right after it opened, failed \
         {}: {}",
        cleared.code(),
        cleared.error()
    );
    env.shutdown();
}

/// Design D8 on the Simulator's Maps: `wait --text Lisbon` resolved on
/// "Lisbon Airport (LIS)" beside a suggestion named "Lisbon". With "Lisbo" in
/// the search field, so that the field itself does not hold the text, the
/// wait names the element whose text is the whole text when the screen
/// holds one.
#[test]
fn simulator_maps_a_text_wait_prefers_the_element_whose_text_is_the_whole_text() {
    let test = "simulator_maps_a_text_wait_prefers_the_element_whose_text_is_the_whole_text";
    let Some(udid) = gate(SIM_VAR, test) else {
        return;
    };
    if !network(test) {
        return;
    }
    let _device = device_lock();
    let _reset = SimulatorReset::new(&udid, &[MAPS]);
    let env = Env::start(&udid);
    maps_with(&env, "Lisbo");
    let found = env
        .run(&["wait", "--text", "Lisbon", "--timeout", "20000"])
        .data();
    env.settle();
    let full = env.full();
    let whole = full
        .lines()
        .any(|line| line.contains(" \"Lisbon\" [") || line.trim_end().ends_with(": Lisbon"));
    let element = &found["element"];
    eprintln!(
        "{udid}: wait --text Lisbon found {element}; the screen holds an element whose text is \
         \"Lisbon\": {whole}"
    );
    if whole {
        assert!(
            element["name"] == "Lisbon" || element["value"] == "Lisbon",
            "D8: the wait resolved on an element whose text only contains \"Lisbon\": {found}"
        );
    } else {
        eprintln!(
            "{udid}: no element's text is \"Lisbon\" alone, so the wait's choice is not judged"
        );
    }
    env.shutdown();
}

/// Design D3 on the Simulator's Maps: `type` read a field back one keystroke
/// early once in five runs, `mobipilot.de` for `mobipilot.dev`, and
/// ticked. Five times into the emptied search field, the 15 characters of
/// `Lisbon Portugal` are read back whole.
#[test]
fn simulator_maps_type_reads_the_whole_text_back_five_times() {
    let test = "simulator_maps_type_reads_the_whole_text_back_five_times";
    let Some(udid) = gate(SIM_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let _reset = SimulatorReset::new(&udid, &[MAPS]);
    let env = Env::start(&udid);
    maps_with(&env, "");
    let text = "Lisbon Portugal";
    let mut short = Vec::new();
    for round in 1..=5 {
        env.run(&["fill", "#MapsSearchTextField", ""]).data();
        let typed = env.run(&["type", "#MapsSearchTextField", text]).data();
        if typed["text"] != text || typed["verified"] != "text" {
            short.push(format!("round {round}: {typed}"));
        }
    }
    assert!(
        short.is_empty(),
        "D3: {} of 5 read-backs were not the whole text: {short:#?}",
        short.len()
    );
    env.shutdown();
}

/// Design D6 on the Simulator's Photos, the listing after a system window
/// closes: right after "Don't Allow" on a permission alert that stood in
/// front of Photos, `snapshot -i` listed no interactive element while the
/// full listing held buttons. Calendar's location permission is reset so
/// that its alert comes up after its feature sheet, and Photos is opened
/// while the alert stands; right after the refusal the interactive listing
/// lists what the screen shows.
#[test]
fn simulator_photos_the_listing_right_after_an_alert_closes_lists_the_screen() {
    let test = "simulator_photos_the_listing_right_after_an_alert_closes_lists_the_screen";
    let Some(udid) = gate(SIM_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let _reset = SimulatorReset::new(&udid, &[CALENDAR, PHOTOS]);
    simctl(&["privacy", &udid, "reset", "location", CALENDAR]);
    let env = Env::start(&udid);
    let opened = env.run(&["open", CALENDAR, "--timeout", "30000"]);
    if !opened.ok() {
        eventually(Duration::from_secs(30), || !origin(&env).is_empty());
    }
    env.dismiss(&["Continue", "Not Now"], 3);
    let alert = env.run(&["wait", "text==Don’t Allow", "--timeout", "20000"]);
    if !alert.ok() {
        eprintln!("skipped {test}: Calendar raised no location alert on this Simulator");
        env.shutdown();
        return;
    }
    let photos = env.run(&["open", PHOTOS, "--timeout", "30000"]);
    eprintln!(
        "  open Photos answered alert {}",
        photos.reply["data"]["alert"]
    );
    env.run(&["click", "text==Don’t Allow"]).data();
    let right_after = env.interactive();
    let settled = env.settle();
    let later = env.interactive();
    let full = env.full();
    eprintln!("{udid}: the settle after the refusal: {settled}");
    // D6 is a listing empty right after the alert that fills once the screen
    // is read again; both empty is the toolbars' cover of their own buttons.
    assert!(
        right_after.contains("ref=e") || !later.contains("ref=e"),
        "D6: right after the alert closed snapshot -i listed nothing; after a settle it listed:\n\
         {later}\nand the full listing held:\n{full}"
    );
    assert!(
        later.contains("ref=e"),
        "D9a, not D6: neither listing lists the screen, whose controls the full listing holds \
         under its toolbars at visible=0%:\n{full}"
    );
    env.shutdown();
}

/// What `selector` shows: the value `get value` reads, or its text when it
/// has none, as a picker wheel's selected row names it on iOS 26.5; empty
/// when it is not there.
fn value_of(env: &Env, selector: &str) -> String {
    let reply = env.run(&["get", "value", selector]);
    if !reply.ok() {
        return String::new();
    }
    let value = reply.data()["value"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if !value.is_empty() {
        return value;
    }
    let text = env.run(&["get", "text", selector]);
    if !text.ok() {
        return String::new();
    }
    text.data()["text"].as_str().unwrap_or_default().to_owned()
}

/// Turns the picker wheel `wheel` (a ref) until what it shows starts with
/// `wanted`, a short stroke at a time, reading it after each.
fn turn_wheel(env: &Env, wheel: &str, wanted: &str, later: impl Fn(&str) -> bool) -> bool {
    let found = env.run(&["get", "box", wheel]).data();
    let x =
        found["x"].as_f64().unwrap_or_default() + found["width"].as_f64().unwrap_or_default() / 2.0;
    let y = found["y"].as_f64().unwrap_or_default()
        + found["height"].as_f64().unwrap_or_default() / 2.0;
    for _ in 0..30 {
        let now = value_of(env, wheel);
        if now.starts_with(wanted) {
            return true;
        }
        // A stroke up brings later values in.
        let (from, to) = if later(&now) {
            (y + 20.0, y - 20.0)
        } else {
            (y - 20.0, y + 20.0)
        };
        env.run(&[
            "swipe",
            &format!("{x:.0}"),
            &format!("{from:.0}"),
            &format!("{x:.0}"),
            &format!("{to:.0}"),
        ]);
        env.settle();
    }
    value_of(env, wheel).starts_with(wanted)
}

/// Whether a listing line's name is a time of day: `16:00`, `4 PM` or
/// `4:00 PM`, as the start's time is named, and not the picker holding it,
/// whose value holds the date beside the time.
fn names_a_time(line: &str) -> bool {
    let Some(name) = line.split('"').nth(1) else {
        return false;
    };
    let line = name;
    let bytes = line.as_bytes();
    let clock = bytes
        .windows(3)
        .any(|w| w[0].is_ascii_digit() && w[1] == b':' && w[2].is_ascii_digit());
    (clock || line.ends_with(" AM") || line.ends_with(" PM")) && !line.contains(',')
}

/// Tomorrow's date as Calendar's week strip names its day, `Thursday,
/// November 5`, from the host's clock, which a Simulator shares.
fn tomorrow_label() -> String {
    Command::new("date")
        .args(["-v+1d", "+%A, %B %-d"])
        .env("LC_ALL", "C")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// Design D9c on the Simulator's Calendar, a deleted event's kept node: after
/// an event running past midnight was deleted, a node for it stayed in the
/// tree that no scroll reached. On tomorrow's page, where the site's run had
/// its event, an event from 23:00 to midnight is added, its start's hour
/// turned on the start's wheels, which iOS 26.5 shows below the start's
/// time and iOS 27 behind the one button that names the start and the end,
/// then deleted. When the daemon still holds a node for it, a second
/// daemon's fresh read tells the replica's node, the tool's, from the app's,
/// which the listing keeps out of view.
#[test]
fn simulator_calendar_a_deleted_event_past_midnight_leaves_no_node() {
    let test = "simulator_calendar_a_deleted_event_past_midnight_leaves_no_node";
    let Some(udid) = gate(SIM_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let _reset = SimulatorReset::new(&udid, &[CALENDAR]);
    let env = Env::start(&udid);
    let ios = ios_version(&env);
    open_past_first_launch(&env, CALENDAR);
    // Calendar can come back on a screen it kept, an event's details among
    // them, which its back button leaves for the day's page.
    for _ in 0..3 {
        if env
            .run(&["wait", "#add-plus-button", "--timeout", "5000"])
            .ok()
        {
            break;
        }
        env.run(&["click", "#BackButton"]);
        env.settle();
    }
    env.steady("#add-plus-button");
    let tomorrow = tomorrow_label();
    let day = env.run(&["click", &format!("text={tomorrow}")]);
    report!("{udid}: tomorrow's page, {tomorrow}: {}", day.ok());
    env.settle();
    tap_box(&env, "#add-plus-button");
    // The sheet's title is "New" on iOS 26.5 and "New Event" on iOS 27;
    // both have Cancel.
    env.run(&["wait", "text==Cancel", "--timeout", "15000"])
        .data();
    env.settle();
    let mut sheet = env.full();
    let title = format!("placeholder-event-{}", std::process::id());
    let field = ref_with(&sheet, "\"Title\"").unwrap_or_else(|| {
        panic!("setup: Calendar's new event form lists no Title field under {ios}:\n{sheet}")
    });
    env.run(&["fill", &field, &title]).data();
    // iOS 27 shows the start and the end as one button, which opens them.
    if let Some(collapsed) = ref_with(&sheet, "id=date-time-collapsed-button") {
        env.run(&["click", &collapsed]).data();
        env.settle();
        sheet = env.full();
        eprintln!("{udid}: the form after the collapsed date and time opened:\n{sheet}");
    }
    // The start's time: the first control after "Starts" that names a time.
    let starts = sheet
        .lines()
        .skip_while(|line| !line.contains("Starts"))
        .filter(|line| line.contains("ref=e") && !line.contains("Starts") && names_a_time(line))
        .find_map(line_ref)
        .unwrap_or_else(|| panic!("setup: no start time under {ios} in:\n{sheet}"));
    env.run(&["click", &starts]).data();
    env.settle();
    let picker = env.full();
    // The wheels and what they show: the hour's "16 o'clock" or "4 o'clock",
    // the period's "PM" on a 12-hour clock; a date wheel may come first.
    let wheels: Vec<(String, String)> = picker
        .lines()
        .filter(|line| line.contains("- combobox") && line.contains("ref=e"))
        .filter_map(|line| {
            let reference = line_ref(line)?;
            Some((reference.clone(), value_of(&env, &reference)))
        })
        .collect();
    let hour = |value: &str| -> u32 {
        value
            .split(|c: char| !c.is_ascii_digit())
            .find(|part| !part.is_empty())
            .and_then(|part| part.parse().ok())
            .unwrap_or(0)
    };
    let hour_wheel = wheels
        .iter()
        .find(|(_, value)| value.contains("o'clock") || value.contains("o’clock"));
    let period_wheel = wheels
        .iter()
        .find(|(_, value)| value == "AM" || value == "PM");
    eprintln!("{udid}: the start's wheels {wheels:?}");
    let set = match (hour_wheel, period_wheel) {
        (Some((wheel, _)), Some((period, _))) => {
            turn_wheel(&env, wheel, "11", |now| hour(now) % 12 < 11)
                && turn_wheel(&env, period, "PM", |now| now.starts_with("AM"))
        }
        (Some((wheel, _)), None) => turn_wheel(&env, wheel, "23", |now| hour(now) < 23),
        _ => false,
    };
    let after = env.full();
    assert!(
        set,
        "setup: the start's wheels did not reach 23:00 under {ios}:\n{picker}\n\nnow:\n{after}"
    );
    let save = ref_with(&after, "id=add-button")
        .or_else(|| {
            after
                .lines()
                .find(|line| {
                    (line.contains(" \"Add\" [") || line.contains(" \"Done\" ["))
                        && !line.contains("add-plus-button")
                        && !line.contains("disabled")
                })
                .and_then(line_ref)
        })
        .unwrap_or_else(|| panic!("setup: no Add or Done in:\n{after}"));
    tap_box(&env, &save);
    env.run(&["wait", &format!("text={title}"), "--timeout", "15000"])
        .data();
    env.settle();
    // On iOS 27.0 the event lies partly under the day's floating toolbar
    // at 23:00, which no scroll moves it out from under; the click taps the
    // part in view.
    let scrolled = env.run(&[
        "scroll",
        "down",
        "400",
        "--until",
        &format!("text={title}"),
        "--timeout",
        "30000",
    ]);
    if !scrolled.ok() {
        report!(
            "{udid}: the scroll to the event stopped, {}; the click taps what of it is in view",
            scrolled.error()
        );
    }
    env.run(&["click", &format!("text={title}")]).data();
    env.run(&["wait", "text==Delete Event", "--timeout", "15000"])
        .data();
    env.run(&["click", "text==Delete Event"]).data();
    env.settle();
    let confirm = env.interactive();
    if let Some(delete) =
        ref_with(&confirm, "id=delete-alert-button").or_else(|| ref_named(&confirm, "Delete Event"))
    {
        env.run(&["click", &delete]).data();
    }
    env.settle();
    // A node for the event, whether or not a listing shows it.
    let held = |env: &Env| {
        env.run(&[
            "wait",
            &format!("text={title}"),
            "--state",
            "attached",
            "--timeout",
            "3000",
        ])
    };
    let kept = held(&env);
    let listed = env.full().contains(&title);
    report!(
        "{udid}: after the deletion the daemon holds a node for the event: {}{}; the full listing \
         lists it: {listed}",
        kept.ok(),
        if kept.ok() {
            format!(", {}", kept.reply["data"]["element"])
        } else {
            String::new()
        }
    );
    if !kept.ok() {
        env.shutdown();
        return;
    }
    // A node the app has since dropped leaves the replica at its next read,
    // a poll of a still window at the latest.
    let since = Instant::now();
    let left = env.run(&[
        "wait",
        &format!("text={title}"),
        "--state",
        "detached",
        "--timeout",
        "10000",
    ]);
    report!(
        "{udid}: the node left the daemon's replica: {}, after {} ms",
        left.ok(),
        since.elapsed().as_millis()
    );
    env.shutdown();
    if left.ok() {
        return;
    }
    let fresh = Env::start(&udid);
    let in_app = held(&fresh).ok();
    report!("{udid}: a fresh daemon's read holds the node too: {in_app}");
    assert!(
        in_app,
        "D9c: the replica kept the deleted event's node, which a fresh read does not hold"
    );
    report!(
        "{udid}: Calendar keeps a node for the deleted event, which is the app's, not the tool's"
    );
    fresh.shutdown();
}

/// Design D9a's cover rule on the Simulator's Photos: under iOS 27 the
/// interactive listing counted the controls of Photos' floating toolbar
/// under the toolbar, a bar covering what it holds. The listing lists the
/// toolbar's own buttons.
#[test]
fn simulator_photos_the_toolbars_own_buttons_are_not_covered_by_it() {
    let test = "simulator_photos_the_toolbars_own_buttons_are_not_covered_by_it";
    let Some(udid) = gate(SIM_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let _reset = SimulatorReset::new(&udid, &[PHOTOS]);
    let env = Env::start(&udid);
    open_past_first_launch(&env, PHOTOS);
    env.settle();
    let listing = env.interactive();
    let full = env.full();
    assert!(
        !listing.contains("under the toolbar"),
        "D9a: snapshot -i counts controls under Photos' toolbar:\n{listing}\n\nthe full listing:\n{full}"
    );
    env.shutdown();
}

/// Design D9e on the Simulator's Photos, the click's change window: a tap
/// whose effect came 486 ms after it answered `no change` in the fourth
/// pass. A tap on a control of Photos' toolbar, by its point, reports the
/// change it made; the settle after it is recorded.
#[test]
fn simulator_photos_a_tap_reports_the_change_it_made() {
    let test = "simulator_photos_a_tap_reports_the_change_it_made";
    let Some(udid) = gate(SIM_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let _reset = SimulatorReset::new(&udid, &[PHOTOS]);
    let env = Env::start(&udid);
    open_past_first_launch(&env, PHOTOS);
    env.settle();
    let full = env.full();
    // The toolbar's buttons, which the interactive listing may count under
    // the toolbar, are tapped by their point.
    let button = full
        .lines()
        .rev()
        .filter(|line| line.trim_start().starts_with("- button \"") && line.contains("ref=e"))
        .find_map(line_ref)
        .unwrap_or_else(|| panic!("setup: no button in Photos:\n{full}"));
    let found = env.run(&["get", "box", &button]).data();
    let x =
        found["x"].as_f64().unwrap_or_default() + found["width"].as_f64().unwrap_or_default() / 2.0;
    let y = found["y"].as_f64().unwrap_or_default()
        + found["height"].as_f64().unwrap_or_default() / 2.0;
    let clicked = env
        .run(&["click", &format!("{x:.0}"), &format!("{y:.0}")])
        .data();
    let settled = env.settle();
    report!(
        "{udid}: the tap on {button} at ({x:.0}, {y:.0}), hit {}: frameChangeMs {}, treeDeltaMs \
         {}, watchedMs {}; the settle after it: settled {}, endedBy {}",
        clicked["hit"],
        clicked["frameChangeMs"],
        clicked["treeDeltaMs"],
        clicked["watchedMs"],
        settled["settled"],
        settled["endedBy"]
    );
    assert!(
        clicked["frameChangeMs"].is_number() || clicked["treeDeltaMs"].is_number(),
        "D9e: the tap answered no change: {clicked}"
    );
    env.shutdown();
}

// The emulator: Settings, Clock and Chrome.

const SETTINGS: &str = "com.android.settings";
const CLOCK: &str = "com.google.android.deskclock";
const CHROME: &str = "com.android.chrome";

/// The Android device `serial` through the adb server.
fn android_device(serial: &str) -> android::adb::Device {
    android::adb::AdbServer::from_env().device(serial)
}

/// What a shell command printed on the device, empty when it failed.
fn shell(device: &android::adb::Device, command: &str) -> String {
    device
        .shell(command)
        .map(|out| out.stdout_text().trim().to_owned())
        .unwrap_or_default()
}

/// Whether `package` is installed; prints why `test` is skipped when not.
fn installed(device: &android::adb::Device, package: &str, test: &str) -> bool {
    let found = shell(device, &format!("pm path {package}")).contains("package:");
    if !found {
        eprintln!(
            "skipped {test}: {package} is not installed on {}",
            device.serial()
        );
    }
    found
}

/// Stops `packages` and turns the dark theme off now and when dropped.
struct AndroidReset(android::adb::Device, &'static [&'static str]);

impl AndroidReset {
    fn new(device: &android::adb::Device, packages: &'static [&'static str]) -> AndroidReset {
        let reset = AndroidReset(device.clone(), packages);
        reset.reset();
        reset
    }

    fn reset(&self) {
        shell(&self.0, "cmd uimode night no");
        for package in self.1 {
            shell(&self.0, &format!("am force-stop {package}"));
        }
    }
}

impl Drop for AndroidReset {
    fn drop(&mut self) {
        self.reset();
    }
}

impl Env {
    /// Waits for `selector` to be on screen, then for its box to read the
    /// same twice a second apart: boxes read while a dialog or a sheet
    /// animates in are those of a frame of the animation, which a
    /// software-rendered emulator draws slowly.
    #[track_caller]
    fn steady(&self, selector: &str) {
        self.run(&["wait", selector, "--timeout", "20000"]).data();
        let mut last = None;
        let steady = eventually(Duration::from_secs(10), || {
            let reply = self.run(&["get", "box", selector]);
            let now = reply.ok().then(|| {
                let data = reply.data();
                (data["x"].to_string(), data["y"].to_string())
            });
            let same = now.is_some() && now == last;
            last = now;
            std::thread::sleep(Duration::from_millis(500));
            same
        });
        assert!(steady, "setup: {selector} never held its box");
    }
}

/// Design D9e on the emulator's Settings, the click's change window: a click
/// on Dark theme's switch answered `no change in 203 ms` in the fourth pass
/// while the theme turned on after the window. The click flips the theme,
/// and its reply names the change it made, a frame change or a tree delta.
#[test]
fn android_settings_a_click_on_dark_theme_reports_the_change_it_made() {
    let test = "android_settings_a_click_on_dark_theme_reports_the_change_it_made";
    let Some(serial) = gate(SERIAL_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let device = android_device(&serial);
    let _reset = AndroidReset::new(&device, &[SETTINGS]);
    let env = Env::start(&serial);
    // Display & touch by its intent: taps on the main list's row did not
    // open it on CI's emulator while the list was still loading.
    shell(&device, "am start -W -a android.settings.DISPLAY_SETTINGS");
    env.steady("text=Dark theme");
    let full = env.full();
    let switch = full
        .lines()
        .find(|line| {
            line.contains("switch") && line.contains("Dark theme") && line.contains("ref=")
        })
        .or_else(|| {
            full.lines()
                .find(|line| line.contains("Dark theme") && line.contains("ref="))
        })
        .and_then(line_ref)
        .unwrap_or_else(|| panic!("setup: no Dark theme control with a ref in:\n{full}"));
    assert_eq!(
        shell(&device, "cmd uimode night"),
        "Night mode: no",
        "setup: the theme starts light"
    );

    let clicked = env.run(&["click", &switch]).data();
    assert_eq!(clicked["accepted"], true, "{clicked}");
    let flipped = eventually(Duration::from_secs(10), || {
        shell(&device, "cmd uimode night") == "Night mode: yes"
    });
    assert!(
        flipped,
        "setup: the click on {switch} did not turn the dark theme on: {clicked}"
    );
    report!(
        "{serial}: the click on Dark theme: frameChangeMs {}, treeDeltaMs {}, watchedMs {}",
        clicked["frameChangeMs"],
        clicked["treeDeltaMs"],
        clicked["watchedMs"]
    );
    assert!(
        clicked["frameChangeMs"].is_number() || clicked["treeDeltaMs"].is_number(),
        "D9e: the click answered no change while it turned the dark theme on: {clicked}"
    );
    env.shutdown();
}

/// Opens Clock's new alarm and puts its time picker in keyboard mode, with
/// its boxes at rest; returns the full listing. The picker opens in the mode
/// it was last left in, the dial on a fresh device.
fn clock_time_picker_in_keyboard_mode(env: &Env) -> String {
    env.run(&["open", CLOCK, "--timeout", "30000"]).data();
    env.run(&["click", "#tab_menu_alarm"]).data();
    env.steady("text==Add alarm");
    env.run(&["click", "text==Add alarm"]).data();
    env.steady("#material_timepicker_ok_button");
    let keyboard = env.run(&[
        "wait",
        "#material_textinput_timepicker",
        "--state",
        "attached",
        "--timeout",
        "1000",
    ]);
    if !keyboard.ok() {
        env.run(&["click", "#material_timepicker_mode_button"])
            .data();
    }
    env.run(&[
        "wait",
        "#material_textinput_timepicker",
        "--state",
        "attached",
        "--timeout",
        "20000",
    ])
    .data();
    env.steady("#material_timepicker_ok_button");
    env.settle();
    env.full()
}

/// The full listing's line for the time picker's minute: in keyboard mode a
/// checkbox `"0 minutes"` under the minute input's view.
fn minute_line(full: &str) -> String {
    full.lines()
        .find(|line| line.contains(" minutes\"") && line.contains("ref="))
        .unwrap_or_else(|| panic!("setup: no minute element with a ref in:\n{full}"))
        .trim()
        .to_owned()
}

/// Design D9b on the emulator's Clock, the time picker's overlay: in
/// keyboard mode the minute chip lies under the minute input's view, which
/// has no ref, and a click on its ref failed `element_covered`. The click
/// on the minute's ref reaches the minute, or the listing offers a ref that
/// does.
#[test]
fn android_clock_the_time_pickers_minute_is_reachable_by_a_ref() {
    let test = "android_clock_the_time_pickers_minute_is_reachable_by_a_ref";
    let Some(serial) = gate(SERIAL_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let device = android_device(&serial);
    if !installed(&device, CLOCK, test) {
        return;
    }
    let _reset = AndroidReset::new(&device, &[CLOCK]);
    let env = Env::start(&serial);
    let full = clock_time_picker_in_keyboard_mode(&env);
    let minute = minute_line(&full);
    let interactive = env.interactive();
    eprintln!("{serial}: the minute in the full listing: {minute}");
    let reference = line_ref(&minute).expect("the line has a ref");
    let clicked = env.run(&["click", &reference]);
    let offered = interactive.lines().any(|line| {
        line.contains("minute") && line.contains("ref=") && !line.contains("visible=0%")
    });
    assert!(
        clicked.ok() || offered,
        "D9b: the click on the minute's ref {reference} failed {} ({}), and snapshot -i offers \
         no ref for the minute:\n{interactive}",
        clicked.code(),
        clicked.error()
    );
    // The chip gives way to the minute's field, which takes the focus.
    env.settle();
    let after = env.full();
    let focused = after
        .lines()
        .skip_while(|line| !line.contains("id=material_minute_text_input"))
        .skip(1)
        .take_while(|line| !line.contains("id=material_clock_period_toggle"))
        .any(|line| line.contains("textbox [focused"));
    eprintln!(
        "{serial}: the click on the minute's ref {reference}: {}; the minute's field has the focus \
         after it: {focused}",
        if clicked.ok() { "done" } else { clicked.code() }
    );
    assert!(
        !clicked.ok() || focused,
        "the click on the minute's chip did not give the minute's field the focus:\n{after}"
    );
    let _ = env.run(&["click", "#material_timepicker_cancel_button"]);
    env.shutdown();
}

/// Design D5 on the emulator's Clock: a tap by coordinates on the time
/// picker's minute answered `hit generic (no ref)`, which tells a model
/// nothing. The hit names a labeled element under the point.
#[test]
fn android_clock_a_tap_by_coordinates_names_the_labeled_element_it_hit() {
    let test = "android_clock_a_tap_by_coordinates_names_the_labeled_element_it_hit";
    let Some(serial) = gate(SERIAL_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let device = android_device(&serial);
    if !installed(&device, CLOCK, test) {
        return;
    }
    let _reset = AndroidReset::new(&device, &[CLOCK]);
    let env = Env::start(&serial);
    let full = clock_time_picker_in_keyboard_mode(&env);
    let minute = minute_line(&full);
    let reference = line_ref(&minute).expect("the line has a ref");
    let found = env.run(&["get", "box", &reference]).data();
    let x =
        found["x"].as_f64().unwrap_or_default() + found["width"].as_f64().unwrap_or_default() / 2.0;
    let y = found["y"].as_f64().unwrap_or_default()
        + found["height"].as_f64().unwrap_or_default() / 2.0;
    let clicked = env
        .run(&["click", &format!("{x:.0}"), &format!("{y:.0}")])
        .data();
    let hit = &clicked["hit"];
    eprintln!("{serial}: a tap at ({x:.0}, {y:.0}), the minute's centre, hit {hit}");
    assert!(
        hit["role"] != "generic" || hit["name"].as_str().is_some_and(|name| !name.is_empty()),
        "D5: the tap by coordinates named a generic element without a name: {clicked}"
    );
    let _ = env.run(&["click", "#material_timepicker_cancel_button"]);
    env.shutdown();
}

/// Design D9e on the emulator's Chrome: its first run on an emulator booted
/// minutes before showed "Chrome isn't responding" dialogs in the fourth
/// pass. The first run's screens are answered, each such dialog waited
/// out and counted, and the address bar loads a page.
#[test]
fn android_chrome_the_first_run_loads_a_page_and_counts_the_dialogs_it_met() {
    let test = "android_chrome_the_first_run_loads_a_page_and_counts_the_dialogs_it_met";
    let Some(serial) = gate(SERIAL_VAR, test) else {
        return;
    };
    let _device = device_lock();
    let device = android_device(&serial);
    if !installed(&device, CHROME, test) || !network(test) {
        return;
    }
    let _reset = AndroidReset::new(&device, &[CHROME]);
    let uptime = shell(&device, "cat /proc/uptime");
    report!("{serial}: uptime {uptime} (seconds since boot, idle)");
    let env = Env::start(&serial);
    env.run(&["open", CHROME, "--timeout", "60000"]).data();
    let mut dialogs = 0;
    let mut answered = Vec::new();
    let first_run = [
        "Use without an account",
        "Accept & continue",
        "No thanks",
        "No, thanks",
        "Got it",
        "Cancel",
    ];
    let mut bar = None;
    // The first run's screens come one after another, with seconds between
    // them on a software-rendered emulator, during which the listing can
    // hold nothing.
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        env.settle();
        let listing = env.interactive();
        if listing.contains("isn't responding") || listing.contains("isn’t responding") {
            dialogs += 1;
            if let Some(wait) = ref_named(&listing, "Wait") {
                env.run(&["click", &wait]);
            }
            continue;
        }
        if let Some(found) =
            ref_with(&listing, "id=url_bar").or_else(|| ref_with(&listing, "id=search_box_text"))
        {
            bar = Some(found);
            break;
        }
        match first_run
            .iter()
            .find_map(|label| ref_named(&listing, label).map(|r| (r, *label)))
        {
            Some((reference, label)) => {
                env.run(&["click", &reference]);
                answered.push(label);
            }
            None => std::thread::sleep(Duration::from_secs(2)),
        }
    }
    let bar = bar.unwrap_or_else(|| {
        panic!("setup: no address bar after the first run's screens {answered:?}")
    });
    env.run(&["click", &bar]).data();
    // The new tab page's search box gives way to the address bar; Gboard's
    // stylus onboarding, which the emulator's taps can bring up over it, is
    // cancelled.
    let focused = eventually(Duration::from_secs(30), || {
        let listing = env.interactive();
        if let Some(cancel) = ref_named(&listing, "Cancel") {
            env.run(&["click", &cancel]);
        }
        listing.contains("id=url_bar")
    });
    assert!(focused, "setup: the address bar never came up");
    env.run(&["fill", "#url_bar", "example.com"]).data();
    env.run(&["press", "Enter"]).data();
    let page = env.run(&["wait", "--text", "Example Domain", "--timeout", "30000"]);
    report!(
        "{serial}: uptime at the start {uptime}; first run answered {answered:?}; {dialogs} \
         not-responding dialogs"
    );
    if !page.ok() {
        // Whether Chrome died, drew the page or drew nothing; device-tests.yml
        // uploads the picture.
        let picture = concat!(env!("CARGO_TARGET_TMPDIR"), "/chrome-first-run.png");
        for args in [
            &["screenshot", picture][..],
            &["snapshot"],
            &["logs", "--crashes", "--lines", "40"],
            &["logs", "--app", CHROME, "--lines", "80"],
        ] {
            report!("{}: {}", args.join(" "), env.run(args).reply);
        }
    }
    assert!(
        page.ok(),
        "the page's text never reached the listing after {dialogs} not-responding dialogs, so \
         the first run's dialogs are not the cause: {}",
        page.reply
    );
    env.shutdown();
}
