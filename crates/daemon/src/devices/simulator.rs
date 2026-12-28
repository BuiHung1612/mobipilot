//! The Simulator driver (`crates/simulator`, design D6 and D7) behind the
//! daemon's driver contract and the mirror's backend traits.
//!
//! - Discovery lists the booted Simulators of the default device set; the
//!   driver opens CoreSimulator on first use, not when the daemon starts.
//! - The tree source reads the foreground through the driver: its reader
//!   spawned into the Simulator, or the host translator, whose reads are
//!   marked fallback. Every Simulator window sends no change events, so the
//!   mirror re-reads after input, when frames change and on its poll. A
//!   read an app refuses while it launches (no process in front yet, a
//!   snapshot the runtime refused) is retried for a few seconds.
//! - The event stream carries the display's frames with the hash that
//!   leaves the status bar out, the mirror's change signal. The
//!   subscription only hashes; screenshots and encoded frames are taken
//!   from the display when asked for, at the size asked for.
//! - Input goes through the host's transport (dtuhidd, else Indigo) in
//!   points; iOS key codes are keyboard usages or consumer-page buttons.
//!   Text for a field taps it, waits for its focus and, unless keys were
//!   asked for, selects what it holds so the text replaces it, deleting it
//!   for an empty text, and for keys whose first letter is a capital, which
//!   then wait for a read that shows the field empty, since autocorrection
//!   rewrites the first word of keys typed over the selection; typed keys
//!   go at the cadence the latest read calls for, React Native's on a
//!   screen React Native draws. The input
//!   session can start ahead of the first input, which then does not wait
//!   for dtuhidd to activate.
//! - Apps launch with their launch environment, and a running app comes to
//!   the front unless a relaunch is asked for. The daemon notes a launch or
//!   a stop to the mirror as a change of the window in front, as it does
//!   for every driver.
//! - Dropping the attachment resets the target in the driver, which stops
//!   its reader and closes its input session.

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use mirror::backend::{
    Backend, BackendError, BackendInfo, EncodeRequest, EventStream, FrameMeta, FrameSource, Input,
    InputAck, InputSink, NodeHandle, ReadRequest, Release, StreamItem, SystemClock, Timed,
    TreeRead, TreeSource,
};
use mirror::{MirrorConfig, Point};
use protocol::message::{Rotation, TextMethod as WireMethod};
use protocol::snapshot::{NodeFlags, Snapshot, WindowType};
use serde_json::{Map, Value, json};
use simulator::{
    Button, Cadence, Clipboard as _, Compatibility, DeviceInfo, DeviceState, Dispatch,
    ForegroundTree, FrameOptions, FrameStream, Frames as _, ImageFormat, Input as _, Key,
    LaunchOptions, Lifecycle as _, Modifiers, ReaderStatus, ScreenshotOptions, SimulatorDriver,
    Status, Swipe, TargetStatus, TextMethod, TransportKind, Tree as _, TreeOptions, Web as _,
};

use super::tree::{find, has_focused_field, node_center};
use crate::driver::{
    AppControl, AttachOptions, Attachment, Capture, CaptureRequest, CompatibilityRow, DeviceTools,
    Driver, DriverError, FixedScreen, Image, InputNotes, InputSession, LEASE_PREFIX, Launch,
    Launched, LeaseOptions, LogLines, LogQuery, Platform, Report, Size, TargetClass, TargetInfo,
    TargetReport, WebPage, WebPages,
};
use crate::handlers::millis;
use crate::wire::code::{APP_NOT_FOUND, NO_HANDLER, UNKNOWN_KEY};

/// The driver's name, as `status`, `doctor` and `--drivers` give it.
pub(crate) const NAME: &str = "simulator";

/// How long reads retry the failures a launching app causes (no process
/// in front yet, a snapshot the runtime refused): an app answers 1.5 to
/// 2 s after its launch.
const READ_BUDGET: Duration = Duration::from_secs(5);

/// The pause between two tries of a read.
const READ_RETRY: Duration = Duration::from_millis(100);

/// How long text waits for the field it tapped to take the focus.
const FOCUS_WAIT: Duration = Duration::from_millis(1500);

/// How long text whose field was emptied first ([`empties_first`]) waits
/// for a read that shows the field empty; on the iOS 26.5 Simulator the
/// first or second read did, 48 to 102 ms after the delete (task 4.5 of
/// `rn-app-fixes`). A field that never reads empty, as one that formats its
/// text, gets the keys at the bound.
const EMPTY_WAIT: Duration = Duration::from_secs(1);

/// How long the finger of a swipe released resting rests at the end of its
/// path before it creeps on and lifts (task 10.16; the creep is the
/// Simulator driver's, see `simulator::gesture::swipe`). On the iOS 26.5
/// Simulator, 600-point swipes over 300 ms released this way moved the
/// fixtures' lists 543 to 573 points, where swipes that lifted moving moved
/// the Expo fixture's 1,522 to 1,608.
const REST: Duration = Duration::from_millis(60);

/// How long `doctor` waits for CoreSimulator: its service took over 30 s to
/// answer first on a fresh CI Mac, longer than a client waits for a reply.
const DOCTOR_WAIT: Duration = Duration::from_secs(10);

/// What `work` returns, or `None` when it takes longer than `wait`; it then
/// runs on in its thread.
fn within<T: Send + 'static>(
    wait: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (done, result) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = done.send(work());
    });
    result.recv_timeout(wait).ok()
}

/// The one row `doctor` shows when the driver has no table to give.
fn driver_row(status: &str, note: String) -> Vec<CompatibilityRow> {
    vec![CompatibilityRow {
        subject: "Simulator driver".to_owned(),
        feature: "CoreSimulator of the selected Xcode".to_owned(),
        status: status.to_owned(),
        note: Some(note),
    }]
}

/// The Simulator driver's swipe from `from` to `to` over `duration`,
/// released as `release` says.
fn swipe(from: Point, to: Point, duration: Duration, release: Release) -> Swipe {
    Swipe {
        rest: match release {
            Release::Moving => None,
            Release::Resting => Some(REST),
        },
        ..Swipe::new(point(from), point(to), duration)
    }
}

/// The usage of the `a` key, which selects everything with Command held.
const USAGE_A: u32 = 0x04;

/// The usage of the delete key, Backspace, which deletes the selection.
const USAGE_DELETE: u32 = 0x2A;

const KEYBOARD_PAGE: u32 = 0x07;
const CONSUMER_PAGE: u32 = 0x0C;

/// A boolean preference of a Simulator as its stored plist holds it, read from the
/// host (`plutil`, a few ms) instead of through `simctl spawn defaults` (about 300 ms).
/// `None` when the file or key is missing or unreadable, so the caller falls back to `defaults`.
fn stored_preference(udid: &str, domain: &str, key: &str) -> Option<bool> {
    let plist = std::path::PathBuf::from(std::env::var_os("HOME")?)
        .join("Library/Developer/CoreSimulator/Devices")
        .join(udid)
        .join("data/Library/Preferences")
        .join(format!("{domain}.plist"));
    let output = Command::new("plutil")
        .args(["-extract", key, "raw", "-o", "-"])
        .arg(plist)
        .output()
        .ok()?;
    match String::from_utf8_lossy(&output.stdout).trim() {
        "true" if output.status.success() => Some(true),
        "false" if output.status.success() => Some(false),
        _ => None,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The Simulators of the default device set.
pub(crate) struct SimulatorDevices {
    /// The driver, opened on first use: loading CoreSimulator costs about
    /// 330 ms, which a daemon that never lists a Simulator does not pay.
    driver: Arc<Mutex<Option<Arc<SimulatorDriver>>>>,
    preferences: Mutex<std::collections::BTreeMap<String, String>>,
}

impl SimulatorDevices {
    pub(crate) fn new() -> SimulatorDevices {
        SimulatorDevices {
            driver: Arc::default(),
            preferences: Mutex::new(std::collections::BTreeMap::new()),
        }
    }

    fn driver(&self) -> Result<Arc<SimulatorDriver>, DriverError> {
        SimulatorDevices::open(&self.driver)
    }

    /// The driver in `slot`, opened if it is not yet.
    fn open(
        slot: &Mutex<Option<Arc<SimulatorDriver>>>,
    ) -> Result<Arc<SimulatorDriver>, DriverError> {
        let mut slot = lock(slot);
        if let Some(driver) = slot.as_ref() {
            return Ok(Arc::clone(driver));
        }
        let driver = Arc::new(SimulatorDriver::open().map_err(|e| error(&e))?);
        *slot = Some(Arc::clone(&driver));
        Ok(driver)
    }
}

impl Driver for SimulatorDevices {
    fn name(&self) -> &str {
        NAME
    }

    fn discover(&self) -> Result<Vec<TargetInfo>, DriverError> {
        let devices = self.driver()?.devices().map_err(|e| error(&e))?;
        Ok(devices
            .into_iter()
            .filter(|device| is_target(device.state))
            .map(target_info)
            .collect())
    }

    fn lease(&self, options: &LeaseOptions) -> Result<Option<TargetInfo>, DriverError> {
        let (type_id, type_name, runtime) = lease_template(options.device_type.as_deref())?;
        let label = &options.label;
        let udid = simctl_text(&["create", label, &type_id, &runtime])?
            .trim()
            .to_owned();
        let booted = simctl_text(&["boot", &udid]).and_then(|_| boot_finished(&udid));
        if let Err(error) = booted {
            // A Simulator that cannot boot is deleted, not left behind.
            let _ = simctl_text(&["delete", &udid]);
            return Err(error);
        }
        Ok(Some(TargetInfo {
            id: udid,
            platform: Platform::Ios,
            class: TargetClass::Simulator,
            name: label.clone(),
            model: Some(type_name),
            os: Some(runtime),
            state: "booted".to_owned(),
            advice: None,
            transport: None,
            driver: NAME.to_owned(),
        }))
    }

    fn dispose(&self, id: &str) -> Result<(), DriverError> {
        // Only what this module made: its name says so.
        let listing = simctl_text(&["list", "-j", "devices"])?;
        let made = serde_json::from_str::<Value>(&listing)
            .ok()
            .and_then(|v| {
                v["devices"].as_object()?.values().find_map(|list| {
                    list.as_array()?.iter().find_map(|d| {
                        (d["udid"] == id).then(|| d["name"].as_str().unwrap_or("").to_owned())
                    })
                })
            })
            .is_some_and(|name| name.starts_with(LEASE_PREFIX));
        if !made {
            return Err(DriverError::new(
                crate::wire::code::LEASE_FAILED,
                format!("{id} is not a Simulator this daemon made, so it is not deleted"),
            ));
        }
        let _ = simctl_text(&["shutdown", id]);
        simctl_text(&["delete", id]).map(drop)
    }

    fn attach(
        &self,
        target: &TargetInfo,
        _options: &AttachOptions,
    ) -> Result<Attachment, DriverError> {
        // The checks run while the attach subscribes to frames, and are
        // joined before the first tree read: each is a `simctl spawn`.
        let udid = target.id.clone();
        let skipped = std::env::var("MOBIPILOT_SIMULATOR_PREFS").is_ok_and(|value| value == "0");
        let checking = std::thread::spawn(move || {
            super::simulator_settings::apply(
                skipped,
                |domain, key| stored_preference(&udid, domain, key),
                |args| {
                    let mut command = Command::new("xcrun");
                    command
                        .args(["simctl", "spawn", &udid, "defaults"])
                        .args(args);
                    let output = output_within(command, spawn_timeout(), &udid).map_err(
                        |error| match error {
                            Spawn::Hung(error) => error,
                            Spawn::Failed(text) => DriverError::new("simulator_preferences", text),
                        },
                    )?;
                    if !output.status.success() {
                        return Err(DriverError::new(
                            "simulator_preferences",
                            String::from_utf8_lossy(&output.stderr).trim(),
                        ));
                    }
                    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
                },
            )
        });
        let verified = || {
            let preferences = checking.join().unwrap_or_else(|_| {
                Err(DriverError::new(
                    "simulator_preferences",
                    "the preference check panicked",
                ))
            });
            let report = match &preferences {
                Ok(message) => (*message).to_owned(),
                Err(error) => format!("failed: {}", error.message),
            };
            lock(&self.preferences).insert(target.id.clone(), report.clone());
            preferences.map(|_| report)
        };
        attach(self.driver()?, &target.id, verified)
    }

    fn doctor(&self) -> Map<String, Value> {
        Map::from_iter([(
            "simulatorPreferences".into(),
            json!({
                "policy": "Reduce Motion on, password AutoFill off; MOBIPILOT_SIMULATOR_PREFS=0 skips",
                "targets": *lock(&self.preferences),
            }),
        )])
    }

    fn compatibility(&self) -> Vec<CompatibilityRow> {
        let slot = Arc::clone(&self.driver);
        let table = within(DOCTOR_WAIT, move || {
            SimulatorDevices::open(&slot)
                .and_then(|driver| driver.compatibility().map_err(|e| error(&e)))
        });
        match table {
            Some(Ok(table)) => doctor_rows(&table),
            Some(Err(failure)) => driver_row("unsupported", failure.message),
            None => driver_row(
                "unknown",
                format!(
                    "CoreSimulator did not answer within {} s and may still be starting; run doctor again",
                    DOCTOR_WAIT.as_secs()
                ),
            ),
        }
    }
}

/// What the parts of one target's backend share.
#[derive(Default)]
struct Shared {
    preferences: String,
    /// The latest read and its scale, where text finds the field a handle
    /// names.
    last: Mutex<Option<(Snapshot, f64)>>,
    /// The latest frame the event stream delivered.
    latest: Mutex<Option<FrameMeta>>,
    frames: AtomicU64,
    /// A region the mirror asked the subscription to leave out of its hash,
    /// until the event stream hands it over.
    ignore: Mutex<Option<Option<mirror::backend::FrameRegion>>>,
    /// Why the frame subscription could not start.
    frame_error: Mutex<Option<String>>,
    /// How long the last input waited for its transport to activate.
    activation: Mutex<Option<Duration>>,
    /// Whether the input session was started ahead of any input, so the
    /// next input is its first.
    started_ahead: AtomicBool,
}

impl Shared {
    fn remember(&self, tree: &ForegroundTree) {
        *lock(&self.last) = Some((tree.snapshot.clone(), tree.scale));
    }

    fn center(&self, handle: NodeHandle) -> Option<Point> {
        let last = lock(&self.last);
        let (snapshot, scale) = last.as_ref()?;
        node_center(snapshot, *scale, handle)
    }

    /// The cadence for keys typed into a field of the latest read: React
    /// Native's on a screen React Native draws, the native one otherwise and
    /// before any read.
    fn cadence(&self) -> Cadence {
        lock(&self.last)
            .as_ref()
            .map_or(Cadence::NATIVE, |(snapshot, _)| Cadence::for_read(snapshot))
    }
}

/// Resets the target in the driver when dropped, which stops its reader and
/// closes its input session.
struct Detach {
    driver: Arc<SimulatorDriver>,
    udid: String,
}

impl Drop for Detach {
    fn drop(&mut self) {
        let _ = self.driver.reset_target(&self.udid);
    }
}

fn attach(
    driver: Arc<SimulatorDriver>,
    udid: &str,
    verified: impl FnOnce() -> Result<String, DriverError>,
) -> Result<Attachment, DriverError> {
    let udid = udid.to_owned();
    // Created first, so a failure below stops what the attach started.
    let detach = Detach {
        driver: Arc::clone(&driver),
        udid: udid.clone(),
    };
    let options = FrameOptions {
        encode: false,
        ..FrameOptions::default()
    };
    let (stream, frame_error) = match driver.frames(&udid, &options) {
        Ok(stream) => (Some(stream), None),
        Err(failure) => (None, Some(failure.to_string())),
    };
    // Reads of the tree come after the preferences are verified.
    let shared = Arc::new(Shared {
        preferences: verified()?,
        frame_error: Mutex::new(frame_error),
        ..Shared::default()
    });
    // The first read spawns the reader and gives the screen's size.
    let first = read(&driver, &udid)?;
    let display = display_of(&first).ok_or_else(|| {
        DriverError::new(
            "no_display",
            format!("the first read of {udid} named no window to take the screen size from"),
        )
    })?;
    shared.remember(&first);
    let frames = stream.is_some().then(|| {
        Box::new(DisplayFrames {
            driver: Arc::clone(&driver),
            udid: udid.clone(),
            shared: Arc::clone(&shared),
        }) as Box<dyn FrameSource>
    });
    Ok(Attachment {
        backend: Backend {
            tree: Box::new(ReaderTree {
                driver: Arc::clone(&driver),
                udid: udid.clone(),
                shared: Arc::clone(&shared),
            }),
            events: Box::new(DisplayEvents {
                stream,
                shared: Arc::clone(&shared),
            }),
            frames,
            input: Box::new(HostInput {
                driver: Arc::clone(&driver),
                udid: udid.clone(),
                shared: Arc::clone(&shared),
            }),
            clock: Box::new(SystemClock),
        },
        apps: Box::new(Apps {
            driver: Arc::clone(&driver),
            udid: udid.clone(),
            _detach: detach,
        }),
        display: Box::new(FixedScreen(display)),
        config: MirrorConfig::default(),
        capture: Some(Box::new(Screenshots {
            driver: Arc::clone(&driver),
            udid: udid.clone(),
        })),
        report: Some(Arc::new(StatusReport {
            driver: Arc::clone(&driver),
            udid: udid.clone(),
            shared: Arc::clone(&shared),
            plan: OnceLock::new(),
        })),
        input_notes: Some(Arc::new(Activations(Arc::clone(&shared)))),
        input_session: Some(Box::new(Session {
            driver: Arc::clone(&driver),
            udid: udid.clone(),
            shared,
        })),
        web: Some(Box::new(Pages {
            driver: Arc::clone(&driver),
            udid: udid.clone(),
        })),
        tools: Some(Box::new(Tools {
            tail: LogTail::start(&udid),
            driver,
            udid,
        })),
    })
}

/// Reads the foreground's tree, retrying for [`READ_BUDGET`] the failures
/// a launching app causes.
fn read(driver: &SimulatorDriver, udid: &str) -> Result<ForegroundTree, DriverError> {
    let deadline = Instant::now() + READ_BUDGET;
    loop {
        match driver.snapshot(udid, &TreeOptions::default()) {
            Ok(tree) => return Ok(tree),
            Err(failure) if failure.retryable() && Instant::now() + READ_RETRY < deadline => {
                thread::sleep(READ_RETRY);
            }
            Err(failure) => return Err(error(&failure)),
        }
    }
}

struct ReaderTree {
    driver: Arc<SimulatorDriver>,
    udid: String,
    shared: Arc<Shared>,
}

impl TreeSource for ReaderTree {
    /// Every read covers the whole foreground: the owner's window and the
    /// keyboard's.
    fn read(&mut self, _request: &ReadRequest) -> Result<TreeRead, BackendError> {
        let tree = read(&self.driver, &self.udid)?;
        self.shared.remember(&tree);
        Ok(TreeRead {
            backend: BackendInfo::new(tree.backend.name(), tree.backend.fallback()),
            scale: tree.scale,
            snapshot: tree.snapshot,
        })
    }
}

struct DisplayEvents {
    /// `None` when the display could not be subscribed to.
    stream: Option<FrameStream>,
    shared: Arc<Shared>,
}

impl EventStream for DisplayEvents {
    fn next(&mut self, deadline: Instant) -> Option<Timed<StreamItem>> {
        let wait = deadline.saturating_duration_since(Instant::now());
        if let (Some(stream), Some(region)) = (&self.stream, lock(&self.shared.ignore).take()) {
            stream.ignore_region(region.map(|region| simulator::IgnoreRegion {
                left: region.left,
                top: region.top,
                right: region.right,
                bottom: region.bottom,
            }));
        }
        let frame = self.stream.as_ref().and_then(|stream| stream.next(wait));
        let Some(frame) = frame else {
            // A stream that ended, or none at all, still waits out the
            // deadline, as the mirror expects.
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            return None;
        };
        let meta = FrameMeta {
            seq: frame.sequence,
            at: frame.captured,
            hash: frame.content_hash,
            width: frame.width,
            height: frame.height,
            rotation: Rotation::R0,
        };
        *lock(&self.shared.latest) = Some(meta);
        self.shared.frames.fetch_add(1, Ordering::Relaxed);
        Some(Timed {
            at: Instant::now(),
            item: StreamItem::Frame(meta),
        })
    }
}

struct DisplayFrames {
    driver: Arc<SimulatorDriver>,
    udid: String,
    shared: Arc<Shared>,
}

impl FrameSource for DisplayFrames {
    fn ignore_region(&mut self, region: Option<mirror::backend::FrameRegion>) {
        *lock(&self.shared.ignore) = Some(region);
    }

    fn latest(&self) -> Option<FrameMeta> {
        *lock(&self.shared.latest)
    }

    /// The subscription only hashes, so the display is read again at the
    /// size asked for: the frame on screen now, which a still display
    /// leaves equal to the latest delivered.
    fn encode(&mut self, request: &EncodeRequest) -> Result<Vec<u8>, BackendError> {
        let options = ScreenshotOptions {
            max_dimension: request.width.max(request.height),
            quality: request.quality,
            format: ImageFormat::Jpeg,
        };
        self.driver
            .screenshot(&self.udid, &options)
            .map(|shot| shot.data)
            .map_err(|e| error(&e))
    }
}

struct HostInput {
    driver: Arc<SimulatorDriver>,
    udid: String,
    shared: Arc<Shared>,
}

fn point(at: Point) -> simulator::Point {
    simulator::Point::new(at.x, at.y)
}

impl HostInput {
    /// The input went in: notes how long it waited for its transport to
    /// activate, no time at all for the first input of a session started
    /// ahead of it, whose effects can come as late.
    fn accepted(&self, dispatch: simulator::Result<Dispatch>) -> Result<InputAck, BackendError> {
        let dispatch = dispatch.map_err(|e| error(&e))?;
        let first = self.shared.started_ahead.swap(false, Ordering::SeqCst);
        *lock(&self.shared.activation) =
            dispatch.activation_wait.or(first.then_some(Duration::ZERO));
        Ok(InputAck {
            accepted: true,
            method: None,
        })
    }
}

impl InputSink for HostInput {
    fn perform(&mut self, input: &Input) -> Result<InputAck, BackendError> {
        *lock(&self.shared.activation) = None;
        let (driver, udid) = (&self.driver, self.udid.as_str());
        match input {
            Input::Tap { at, hold: None } => self.accepted(driver.tap(udid, point(*at))),
            Input::Tap {
                at,
                hold: Some(hold),
            } => self.accepted(driver.press(udid, point(*at), *hold)),
            Input::Swipe {
                from,
                to,
                duration,
                release,
            } => self.accepted(driver.swipe(udid, &swipe(*from, *to, *duration, *release))),
            Input::Key { code, meta } => match ios_key(*code, *meta)? {
                IosKey::Key(key) => self.accepted(driver.key(udid, key)),
                IosKey::Button(button) => self.accepted(driver.button(udid, button)),
            },
            Input::Text { text, node, method } => self.text(text, *node, *method),
        }
    }
}

impl HostInput {
    /// Enters `text` into the field `node` names, tapping it first, or into
    /// the focused field. Unless keys were asked for, what the field holds
    /// is selected first so the text replaces it, and deleted for an empty
    /// text.
    fn text(
        &mut self,
        text: &str,
        node: Option<NodeHandle>,
        method: WireMethod,
    ) -> Result<InputAck, BackendError> {
        let (driver, udid) = (&self.driver, self.udid.as_str());
        for step in readying(node.is_some(), text, method) {
            match step {
                Readying::Focus => {
                    let center = node.and_then(|handle| self.shared.center(handle));
                    let center = center.ok_or_else(|| {
                        BackendError::new(
                            mirror::code::STALE_REF,
                            "the field is not in the latest read of the screen; take a snapshot",
                        )
                    })?;
                    driver.tap(udid, point(center)).map_err(|e| error(&e))?;
                    self.wait_for_focus();
                }
                Readying::Key(key) => {
                    driver.key(udid, key).map_err(|e| error(&e))?;
                }
                Readying::WaitEmpty => self.wait_for_empty(),
            }
        }
        // An empty text leaves nothing to type or paste once the field is
        // readied.
        let entered = if text.is_empty() {
            TextMethod::Keyboard
        } else {
            driver
                .type_text_at(udid, text, text_method(method), self.shared.cadence())
                .map_err(|e| error(&e))?
                .method
        };
        Ok(InputAck {
            accepted: true,
            method: Some(wire_method(entered)),
        })
    }

    /// Reads the screen until an editable node has the focus, at most
    /// [`FOCUS_WAIT`]: the tap that gave it has to reach the app first.
    fn wait_for_focus(&self) {
        let deadline = Instant::now() + FOCUS_WAIT;
        while Instant::now() < deadline {
            if let Ok(tree) = self.driver.snapshot(&self.udid, &TreeOptions::default()) {
                self.shared.remember(&tree);
                if has_focused_field(&tree.snapshot) {
                    return;
                }
            }
            thread::sleep(READ_RETRY);
        }
    }

    /// Reads the screen until the focused field shows nothing, at most
    /// [`EMPTY_WAIT`]: the delete that emptied it has to reach the app
    /// first.
    fn wait_for_empty(&self) {
        let deadline = Instant::now() + EMPTY_WAIT;
        while Instant::now() < deadline {
            match self.driver.snapshot(&self.udid, &TreeOptions::default()) {
                Ok(tree) => {
                    self.shared.remember(&tree);
                    if focused_text(&tree.snapshot).is_none() {
                        return;
                    }
                }
                Err(_) => thread::sleep(READ_RETRY),
            }
        }
    }
}

/// One step [`HostInput::text`] takes to ready a field before it types or
/// pastes a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Readying {
    /// Tap the field the input names and wait for a field to take the focus.
    Focus,
    /// Press a key.
    Key(Key),
    /// Read until the field in focus shows nothing.
    WaitEmpty,
}

/// The steps that ready a field for `text`, entered as `method`: the tap
/// that gives the field the focus when the input names it (`targeted`), the
/// keys that ready it ([`readying_keys`]) and the wait for an empty read
/// when the text calls for one ([`empties_first`]). Text into the field in
/// focus is readied as text into a field the input names, but for the tap:
/// `fill` enters its text so once it has emptied a field, and for an
/// identifier on a node that holds no field (rn-app-fixes, design D49).
fn readying(targeted: bool, text: &str, method: WireMethod) -> Vec<Readying> {
    let mut steps = Vec::new();
    if targeted {
        steps.push(Readying::Focus);
    }
    steps.extend(readying_keys(text, method).into_iter().map(Readying::Key));
    if empties_first(text, method) {
        steps.push(Readying::WaitEmpty);
    }
    steps
}

/// The keys that ready a field text tapped for `text`, entered as `method`
/// asks: unless keys were asked for, Command-A selects what the field holds,
/// so the text replaces it, and for an empty text, which types or pastes
/// nothing, and for keys whose first letter is a capital
/// ([`empties_first`]), the delete key then deletes what it selected.
fn readying_keys(text: &str, method: WireMethod) -> Vec<Key> {
    if method == WireMethod::KEYS {
        return Vec::new();
    }
    let select_all = Key {
        usage: USAGE_A,
        modifiers: Modifiers {
            command: true,
            ..Modifiers::default()
        },
    };
    if text.is_empty() || empties_first(text, method) {
        vec![select_all, Key::usage(USAGE_DELETE)]
    } else {
        vec![select_all]
    }
}

/// Whether text that replaces what a field holds goes in only once a read
/// shows the field empty: keys whose first letter is a capital (task 4.5
/// of `rn-app-fixes`). Typed over what Command-A selected in the field just
/// tapped, keys were rewritten at the first space by autocorrection, the
/// first word's capital lost ("smoke Org" for "Smoke Org"), in 74 of 80
/// SwiftUI entries and 62 of 68 React Native ones on the iOS 26.5
/// Simulator, whatever the field's auto-capitalization, and in none of 12
/// without autocorrection; with the selection deleted and a read showing
/// the field empty first, in none of 160. A lower-case first letter kept
/// its case in 146 of 148 entries over the selection, a paste types no
/// keys, and `type` selects nothing.
fn empties_first(text: &str, method: WireMethod) -> bool {
    method != WireMethod::KEYS
        && text.starts_with(|c: char| c.is_ascii_uppercase())
        && text_method(method).resolve(text) == TextMethod::Keyboard
}

/// What the focused editable node of an application window of `snapshot`
/// shows; `None` when no node has the focus or it shows nothing.
fn focused_text(snapshot: &Snapshot) -> Option<&str> {
    let focused = NodeFlags::FOCUSED | NodeFlags::EDITABLE;
    snapshot
        .windows
        .iter()
        .filter(|window| window.kind != WindowType::INPUT_METHOD)
        .filter_map(|window| window.root.as_ref())
        .find_map(|root| find(root, |node| node.flags.contains(focused)))
        .and_then(|node| node.text.as_deref())
        .filter(|text| !text.is_empty())
}

/// The Simulator's input session, which the driver opens on the first
/// input or ahead of it (`open_input`) and dtuhidd activates a while later
/// (9 ms once dtuhidd runs, 270 to 330 ms for the first session of a boot,
/// spike S3).
struct Session {
    driver: Arc<SimulatorDriver>,
    udid: String,
    shared: Arc<Shared>,
}

impl InputSession for Session {
    /// Opens the session without any input, which sends dtuhidd its
    /// activation probe, and returns without waiting for the reply.
    fn start(&mut self) -> Result<(), DriverError> {
        let status = self.driver.status(&self.udid).map_err(|e| error(&e))?;
        if status.input.is_some() {
            return Ok(());
        }
        self.driver
            .open_input(&self.udid, Duration::ZERO)
            .map_err(|e| error(&e))?;
        self.shared.started_ahead.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Active once dtuhidd answered its probe; Indigo needs no activation.
    fn active(&mut self) -> bool {
        self.driver.status(&self.udid).is_ok_and(|status| {
            status.input.is_some_and(|input| {
                input.activation.is_some() || input.transport != TransportKind::Dtuhid
            })
        })
    }
}

/// What the Simulator's input transport said about the last input.
struct Activations(Arc<Shared>);

impl InputNotes for Activations {
    fn activation_wait(&self) -> Option<Duration> {
        *lock(&self.0.activation)
    }
}

struct Apps {
    driver: Arc<SimulatorDriver>,
    udid: String,
    _detach: Detach,
}

impl AppControl for Apps {
    fn launch(&mut self, app: &str, launch: &Launch, _: Instant) -> Result<Launched, DriverError> {
        let options = LaunchOptions {
            arguments: Vec::new(),
            environment: launch.env.clone(),
            terminate_running: launch.relaunch,
        };
        match self.driver.launch(&self.udid, app, &options) {
            Ok(launched) => Ok(Launched {
                retried_after: launched.retried_after,
            }),
            Err(failure) if installed(&self.udid, app) == Some(false) => Err(DriverError::new(
                APP_NOT_FOUND,
                format!(
                    "{app} is not installed on Simulator {}; install it with xcrun simctl install ({failure})",
                    self.udid
                ),
            )),
            Err(failure) => Err(error(&failure)),
        }
    }

    fn open_url(&mut self, url: &str, _: Option<&str>, _: Instant) -> Result<(), DriverError> {
        self.driver
            .open_url(&self.udid, url)
            .map_err(|failure| open_url_error(&failure))
    }

    fn terminate(&mut self, app: &str) -> Result<(), DriverError> {
        self.driver
            .terminate(&self.udid, app)
            .map_err(|e| error(&e))
    }
}

/// How CoreSimulator words its refusal of a URL no app handles: measured on
/// iOS 26.5 for an unregistered scheme, `LSApplicationWorkspaceErrorDomain`
/// 115; `kLSApplicationNotFoundErr`, -10814, is the older form.
const NO_APPLICATION: [&str; 2] = ["LSApplicationWorkspaceErrorDomain 115", "-10814"];

/// A failed `openURL:` as `link` reports it: `no_handler` for the refusal of
/// a URL nothing registered, else the driver's error.
fn open_url_error(failure: &simulator::Error) -> DriverError {
    let text = failure.to_string();
    if NO_APPLICATION.iter().any(|marker| text.contains(marker)) {
        return DriverError::new(
            NO_HANDLER,
            format!("no app on the Simulator handles the URL ({text})"),
        );
    }
    error(failure)
}

/// Whether `app` is installed on the Simulator, as `simctl` finds its
/// container; `None` when `simctl` cannot say.
fn installed(udid: &str, app: &str) -> Option<bool> {
    Command::new("xcrun")
        .args(["simctl", "get_app_container", udid, app])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()
        .map(|status| status.success())
}

struct Screenshots {
    driver: Arc<SimulatorDriver>,
    udid: String,
}

impl Capture for Screenshots {
    fn screenshot(&mut self, request: &CaptureRequest) -> Result<Image, DriverError> {
        let options = ScreenshotOptions {
            max_dimension: request.max_dimension,
            quality: request.quality,
            format: ImageFormat::Jpeg,
        };
        let shot = self
            .driver
            .screenshot(&self.udid, &options)
            .map_err(|e| error(&e))?;
        Ok(Image {
            data: shot.data,
            width: shot.width,
            height: shot.height,
            format: "jpeg",
        })
    }
}

struct Pages {
    driver: Arc<SimulatorDriver>,
    udid: String,
}

impl WebPages for Pages {
    fn page(&self) -> Result<WebPage, DriverError> {
        let page = self.driver.page_text(&self.udid).map_err(|e| error(&e))?;
        Ok(WebPage {
            app: page.app,
            url: page.url,
            title: page.title,
            text: page.text,
            truncated: page.truncated,
            pages: page.pages,
        })
    }
}

/// `xcrun simctl ARGS`: its stdout, or the failure with its stderr.
/// Why a `simctl spawn` gave no output.
enum Spawn {
    /// It did not finish in time: the Simulator hangs.
    Hung(DriverError),
    Failed(String),
}

/// How long a `simctl spawn` on a booted Simulator may take before the
/// Simulator counts as hung: `MOBIPILOT_SIMULATOR_SPAWN_TIMEOUT_MS`, else
/// 20 s (a healthy one answers in about 300 ms, a loaded host in seconds).
fn spawn_timeout() -> Duration {
    let ms = std::env::var("MOBIPILOT_SIMULATOR_SPAWN_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .unwrap_or(20_000);
    Duration::from_millis(ms)
}

/// Runs `command` to its output, killing it at `limit` and naming the
/// Simulator `udid` as unresponsive, with the way to revive it.
fn output_within(
    mut command: Command,
    limit: Duration,
    udid: &str,
) -> Result<std::process::Output, Spawn> {
    use std::io::Read;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Spawn::Failed(e.to_string()))?;
    let mut pipes = (child.stdout.take(), child.stderr.take());
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = pipes.0.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let mut errors = Vec::new();
        if let Some(pipe) = pipes.1.as_mut() {
            let _ = pipe.read_to_end(&mut errors);
        }
        (bytes, errors)
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Spawn::Hung(DriverError::new(
                    crate::wire::code::SIMULATOR_UNRESPONSIVE,
                    format!(
                        "Simulator {udid} did not answer a command within {} ms: it hangs. Restart it with `xcrun simctl shutdown {udid} && xcrun simctl boot {udid}` (only if no other agent uses it), or pick another with `mobipilot devices`",
                        limit.as_millis()
                    ),
                )));
            }
            Err(e) => return Err(Spawn::Failed(e.to_string())),
        }
    };
    let (stdout, stderr) = out.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn simctl_text(args: &[&str]) -> Result<String, DriverError> {
    let out = Command::new("xcrun")
        .arg("simctl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            DriverError::new(
                crate::wire::code::LEASE_FAILED,
                format!("cannot run xcrun simctl: {e}"),
            )
        })?;
    if !out.status.success() {
        return Err(DriverError::new(
            crate::wire::code::LEASE_FAILED,
            format!(
                "simctl {} failed: {}",
                args.first().copied().unwrap_or(""),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// How long a leased Simulator gets to finish booting; a loaded host took
/// over six minutes, which is a failure to report, not to wait out.
const LEASE_BOOT: Duration = Duration::from_secs(180);

/// Waits for `simctl bootstatus -b` up to [`LEASE_BOOT`], killing it after.
fn boot_finished(udid: &str) -> Result<(), DriverError> {
    let lease_failed = |what: String| DriverError::new(crate::wire::code::LEASE_FAILED, what);
    let mut child = Command::new("xcrun")
        .args(["simctl", "bootstatus", udid, "-b"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| lease_failed(format!("cannot run xcrun simctl bootstatus: {e}")))?;
    let deadline = Instant::now() + LEASE_BOOT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(lease_failed(format!(
                    "the Simulator's boot failed: {status}"
                )));
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(500)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(lease_failed(format!(
                    "the Simulator did not finish booting within {} s; the host is overloaded",
                    LEASE_BOOT.as_secs()
                )));
            }
            Err(e) => return Err(lease_failed(e.to_string())),
        }
    }
}

/// The device type (identifier and name) and runtime (identifier) a leased
/// Simulator is made of: the type `wanted` names, else that of an iPhone
/// Simulator that exists; the runtime of a booted iPhone, which is known to
/// work, else the newest one an iPhone has.
fn lease_template(wanted: Option<&str>) -> Result<(String, String, String), DriverError> {
    let none = |what: &str| {
        DriverError::new(
            crate::wire::code::LEASE_FAILED,
            format!(
                "no iPhone Simulator exists to copy {what} from; pass --type and create one in Xcode"
            ),
        )
    };
    let listing: Value =
        serde_json::from_str(&simctl_text(&["list", "-j", "devices", "available"])?)
            .map_err(|e| DriverError::new(crate::wire::code::LEASE_FAILED, e.to_string()))?;
    // (runtime, device) of every iPhone, booted ones and newer runtimes first.
    let mut phones: Vec<(String, Value)> = listing["devices"]
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(runtime, list)| {
            list.as_array()
                .into_iter()
                .flatten()
                .filter(|d| {
                    d["deviceTypeIdentifier"]
                        .as_str()
                        .is_some_and(|id| id.contains("iPhone"))
                })
                .map(move |d| (runtime.clone(), d.clone()))
        })
        .collect();
    phones.sort_by(|a, b| {
        let booted = |d: &Value| d["state"] == "Booted";
        booted(&b.1).cmp(&booted(&a.1)).then(b.0.cmp(&a.0))
    });
    let (runtime, phone) = phones.first().ok_or_else(|| none("a runtime"))?;
    let runtime = runtime.clone();
    let types: Value = serde_json::from_str(&simctl_text(&["list", "-j", "devicetypes"])?)
        .map_err(|e| DriverError::new(crate::wire::code::LEASE_FAILED, e.to_string()))?;
    let types = types["devicetypes"].as_array().cloned().unwrap_or_default();
    let (type_id, type_name) = match wanted {
        Some(name) => types
            .iter()
            .find(|t| {
                t["name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
                    || t["identifier"] == name
            })
            .map(|t| {
                (
                    t["identifier"].as_str().unwrap_or("").to_owned(),
                    t["name"].as_str().unwrap_or("").to_owned(),
                )
            })
            .ok_or_else(|| {
                DriverError::new(
                    crate::wire::code::LEASE_FAILED,
                    format!(
                        "no device type named {name:?}; xcrun simctl list devicetypes names them"
                    ),
                )
            })?,
        None => {
            let id = phone["deviceTypeIdentifier"]
                .as_str()
                .ok_or_else(|| none("a device type"))?;
            let name = types
                .iter()
                .find(|t| t["identifier"] == id)
                .and_then(|t| t["name"].as_str())
                .unwrap_or(id);
            (id.to_owned(), name.to_owned())
        }
    };
    Ok((type_id, type_name, runtime))
}

/// Logs, clipboard and location through `xcrun simctl`.
struct Tools {
    driver: Arc<SimulatorDriver>,
    udid: String,
    tail: LogTail,
}

/// How many log lines the tail keeps.
const LOG_KEEP: usize = 5000;

/// The Simulator's unified log from the attach on, the newest lines kept.
/// `log show` took minutes to read the last ten seconds on a host with a
/// large log store, so a `log stream` runs beside the attachment instead.
struct LogTail {
    lines: Arc<Mutex<std::collections::VecDeque<String>>>,
    child: Option<std::process::Child>,
}

impl LogTail {
    fn start(udid: &str) -> LogTail {
        use std::io::BufRead as _;
        let lines = Arc::new(Mutex::new(std::collections::VecDeque::new()));
        let child = Command::new("xcrun")
            .args([
                "simctl", "spawn", udid, "log", "stream", "--style", "compact",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()
            .map(|mut child| {
                if let Some(out) = child.stdout.take() {
                    let lines = Arc::clone(&lines);
                    thread::spawn(move || {
                        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                            let mut lines = lines.lock().unwrap_or_else(PoisonError::into_inner);
                            if lines.len() == LOG_KEEP {
                                lines.pop_front();
                            }
                            lines.push_back(line);
                        }
                    });
                }
                child
            });
        LogTail { lines, child }
    }

    fn snapshot(&self) -> Vec<String> {
        let lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        lines.iter().cloned().collect()
    }
}

impl Drop for LogTail {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Whether a compact-style log line is an error or a fault: its type column,
/// after the date and the time, is `E` or `F`.
fn is_crash_line(line: &str) -> bool {
    matches!(line.split_whitespace().nth(2), Some("E" | "F"))
}

impl Tools {
    /// Runs `xcrun simctl ARGS`, feeding it `stdin`; its stdout on success.
    fn simctl(&self, args: &[&str], stdin: Option<&str>) -> Result<String, DriverError> {
        use std::io::Write as _;
        let fail = |what: String| DriverError::new(crate::wire::code::INTERNAL, what);
        let mut child = Command::new("xcrun")
            .arg("simctl")
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| fail(format!("cannot run xcrun simctl: {e}")))?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            pipe.write_all(text.as_bytes())
                .map_err(|e| fail(format!("simctl {}: {e}", args[0])))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| fail(format!("simctl {}: {e}", args[0])))?;
        if !out.status.success() {
            return Err(fail(format!(
                "simctl {} failed: {}",
                args[0],
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl DeviceTools for Tools {
    fn logs(&mut self, query: &LogQuery) -> Result<LogLines, DriverError> {
        if self.tail.child.is_none() {
            return Err(DriverError::new(
                crate::wire::code::INTERNAL,
                "cannot run xcrun simctl spawn ... log stream",
            ));
        }
        let process = query.app.as_ref().map(|app| format!("{app}["));
        let raw = self.tail.snapshot().into_iter().filter(|line| {
            process.as_ref().is_none_or(|p| line.contains(p.as_str()))
                && (!query.crashes || is_crash_line(line))
        });
        Ok(query.finish(raw, "log stream since the attach"))
    }

    fn clipboard(&mut self, set: Option<&str>) -> Result<String, DriverError> {
        if let Some(text) = set {
            // `simctl pbcopy` goes to a bridge that ignores it once the
            // guest's dtpasteboardd runs; the driver sets it there.
            self.driver
                .set_clipboard(&self.udid, text)
                .map_err(|e| error(&e))?;
        }
        self.simctl(&["pbpaste", &self.udid], None)
    }

    fn location(&mut self, latitude: f64, longitude: f64) -> Result<(), DriverError> {
        self.simctl(
            &[
                "location",
                &self.udid,
                "set",
                &format!("{latitude},{longitude}"),
            ],
            None,
        )
        .map(drop)
    }
}

struct StatusReport {
    driver: Arc<SimulatorDriver>,
    udid: String,
    shared: Arc<Shared>,
    /// The host's input transports in the order the driver tries them,
    /// read from its compatibility table once asked for.
    plan: OnceLock<Option<String>>,
}

impl StatusReport {
    fn plan(&self) -> Option<&str> {
        self.plan
            .get_or_init(|| {
                let table = self.driver.compatibility().ok()?;
                table
                    .rows
                    .into_iter()
                    .find(|row| row.component == "input transport")
                    .map(|row| row.detected)
            })
            .as_deref()
    }
}

impl Report for StatusReport {
    fn report(&self) -> TargetReport {
        match self.driver.status(&self.udid) {
            Ok(status) => {
                let plan = if status.input.is_none() {
                    self.plan()
                } else {
                    None
                };
                let frame_error = lock(&self.shared.frame_error).clone();
                let mut report = status_report(
                    &status,
                    plan,
                    self.shared.frames.load(Ordering::Relaxed),
                    frame_error.as_deref(),
                );
                report.lines.push(format!(
                    "Simulator preferences: {}",
                    self.shared.preferences
                ));
                report.data.insert(
                    "simulatorPreferences".into(),
                    self.shared.preferences.clone().into(),
                );
                report
            }
            Err(failure) => {
                let mut data = Map::new();
                data.insert("error".into(), failure.to_string().into());
                TargetReport {
                    lines: vec![format!("status: {failure}")],
                    data,
                }
            }
        }
    }
}

/// What an iOS key code of `keys.rs` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IosKey {
    /// A key of the keyboard page, with its modifiers.
    Key(Key),
    /// A button of the consumer page.
    Button(Button),
}

/// Whether a Simulator in `state` is a target: booted ones only, since
/// only they run apps and take input.
pub(crate) fn is_target(state: DeviceState) -> bool {
    state == DeviceState::Booted
}

/// A Simulator as `devices` lists it.
pub(crate) fn target_info(device: DeviceInfo) -> TargetInfo {
    TargetInfo {
        id: device.udid,
        platform: Platform::Ios,
        class: TargetClass::Simulator,
        name: device.name,
        model: device.device_type.map(|device_type| device_type.name),
        os: device.runtime.map(|runtime| runtime.name),
        state: device.state.to_string().to_ascii_lowercase(),
        advice: None,
        transport: None,
        driver: NAME.to_owned(),
    }
}

/// The key or button `code` names: `(page << 16) | usage`, keyboard keys
/// on page 7 (or no page) with `meta` holding the HID modifier byte, and
/// buttons on the consumer page 0x0C.
pub(crate) fn ios_key(code: u32, meta: Option<u32>) -> Result<IosKey, DriverError> {
    let (page, usage) = (code >> 16, code & 0xFFFF);
    let unknown = || {
        DriverError::new(
            UNKNOWN_KEY,
            format!(
                "{code:#x} is no key or button a Simulator takes: keyboard usages (page 7) and \
                 the consumer page's Home, Power, VolumeUp, VolumeDown and Siri"
            ),
        )
    };
    match page {
        0 | KEYBOARD_PAGE => Ok(IosKey::Key(Key {
            usage,
            modifiers: modifiers(meta.unwrap_or(0)),
        })),
        CONSUMER_PAGE => Ok(IosKey::Button(match usage {
            0x40 => Button::Home,
            0x30 => Button::Lock,
            0xE9 => Button::VolumeUp,
            0xEA => Button::VolumeDown,
            0xCF => Button::Siri,
            _ => return Err(unknown()),
        })),
        _ => Err(unknown()),
    }
}

/// The modifiers the HID modifier byte holds, the right-hand keys counting
/// as the left ones.
fn modifiers(meta: u32) -> Modifiers {
    let held = |left: u32| meta & (left | left << 4) != 0;
    Modifiers {
        control: held(0x01),
        shift: held(0x02),
        option: held(0x04),
        command: held(0x08),
    }
}

/// A Simulator driver error as the protocol carries it, with its code and
/// retryable flag.
pub(crate) fn error(error: &simulator::Error) -> DriverError {
    DriverError {
        code: error.code().to_owned(),
        message: error.to_string(),
        retryable: error.retryable(),
    }
}

/// The Simulator driver's compatibility table as `doctor`'s rows: the
/// host's components, then every private call and where it was validated.
pub(crate) fn doctor_rows(table: &Compatibility) -> Vec<CompatibilityRow> {
    let status = |status: Status| match status {
        Status::Validated => "validated",
        Status::Supported => "supported",
        Status::Limited => "limited",
        Status::Unsupported => "unsupported",
    };
    let components = table.rows.iter().map(|row| CompatibilityRow {
        subject: format!("{} {}", row.component, row.detected),
        feature: row.expected.clone(),
        status: status(row.status).to_owned(),
        note: (!row.note.is_empty()).then(|| row.note.clone()),
    });
    let calls = table.call_sites.iter().map(|site| CompatibilityRow {
        subject: site.validated_on.to_owned(),
        feature: format!("{} ({})", site.call, site.image),
        status: "validated".to_owned(),
        note: None,
    });
    components.chain(calls).collect()
}

fn reader_json(reader: &ReaderStatus) -> Value {
    json!({
        "name": reader.name,
        "pid": reader.pid,
        "path": reader.path.to_string_lossy(),
        "readyMs": reader.ready_in.map(millis),
        "state": reader.state.to_string(),
        "spawns": reader.spawns,
    })
}

/// What `status` shows about an attached Simulator: its input transport,
/// or the host's plan before the first input, how its tree is read and by
/// which reader, its frames, and what took it out of service.
pub(crate) fn status_report(
    status: &TargetStatus,
    plan: Option<&str>,
    frames: u64,
    frame_error: Option<&str>,
) -> TargetReport {
    let mut data = Map::new();
    let mut lines = Vec::new();
    match &status.input {
        Some(input) => {
            let mut line = format!("input: {} ({})", input.transport, input.reason);
            if let Some(activation) = input.activation {
                line.push_str(&format!(", activated in {:.1} ms", millis(activation)));
            }
            let plural = if input.connections == 1 { "" } else { "s" };
            line.push_str(&format!(", {} connection{plural}", input.connections));
            lines.push(line);
            data.insert("input".into(), input.transport.to_string().into());
            data.insert("inputReason".into(), input.reason.clone().into());
            data.insert("activationMs".into(), input.activation.map(millis).into());
            data.insert("connections".into(), input.connections.into());
        }
        None => {
            lines.push(match plan {
                Some(plan) => format!("input: {plan}, opened with the first input"),
                None => "input: opened with the first input".to_owned(),
            });
            data.insert("input".into(), Value::Null);
        }
    }
    data.insert("inputPlan".into(), plan.into());
    match &status.tree {
        Some(tree) => {
            let fallback = if tree.backend.fallback() {
                " (fallback)"
            } else {
                ""
            };
            lines.push(format!("tree: {}{fallback}: {}", tree.backend, tree.reason));
            if let Some(reader) = &tree.reader {
                let ready = reader.ready_in.map_or_else(
                    || "not ready".to_owned(),
                    |ready| format!("ready {:.1} ms after its spawn", millis(ready)),
                );
                let spawns = if reader.spawns == 1 {
                    "spawn"
                } else {
                    "spawns"
                };
                lines.push(format!(
                    "reader: {}, pid {}, {}, {ready}, {} {spawns}, from {}",
                    reader.name,
                    reader.pid,
                    reader.state,
                    reader.spawns,
                    reader.path.display()
                ));
            }
            data.insert("tree".into(), tree.backend.name().into());
            data.insert("treeReason".into(), tree.reason.clone().into());
            data.insert(
                "reader".into(),
                tree.reader.as_ref().map_or(Value::Null, reader_json),
            );
        }
        None => {
            lines.push("tree: not read yet".to_owned());
            data.insert("tree".into(), Value::Null);
            data.insert("reader".into(), Value::Null);
        }
    }
    let mut line = format!("frames: {frames} received from the display");
    if let Some(failure) = frame_error {
        line.push_str(&format!(
            "; the display could not be subscribed to: {failure}"
        ));
    }
    lines.push(line);
    data.insert("framesReceived".into(), frames.into());
    data.insert("frameError".into(), frame_error.into());
    match &status.unavailable {
        Some(diagnostics) => {
            lines.push(format!(
                "unavailable: {} {} (with {})",
                diagnostics.call, diagnostics.failure, diagnostics.host
            ));
            data.insert(
                "unavailable".into(),
                json!({
                    "call": diagnostics.call,
                    "failure": diagnostics.failure,
                    "host": diagnostics.host,
                }),
            );
        }
        None => {
            data.insert("unavailable".into(), Value::Null);
        }
    }
    TargetReport { lines, data }
}

/// The screen in points: the largest window of a read over its scale.
pub(crate) fn display_of(tree: &ForegroundTree) -> Option<Size> {
    let area = |b: &protocol::snapshot::Bounds| {
        i64::from(b.right - b.left).max(0) * i64::from(b.bottom - b.top).max(0)
    };
    let window = tree
        .snapshot
        .windows
        .iter()
        .max_by_key(|window| area(&window.bounds))?;
    let bounds = window.bounds;
    let width = f64::from(bounds.right - bounds.left);
    let height = f64::from(bounds.bottom - bounds.top);
    (width > 0.0 && height > 0.0 && tree.scale > 0.0).then(|| Size {
        width: width / tree.scale,
        height: height / tree.scale,
    })
}

/// How text goes into a field for a request's method: key events when it
/// asks for keys, a paste, which sets the text in one operation, when it
/// asks for direct setting, the driver's choice otherwise.
pub(crate) fn text_method(method: WireMethod) -> TextMethod {
    if method == WireMethod::KEYS {
        TextMethod::Keyboard
    } else if method == WireMethod::DIRECT {
        TextMethod::Paste
    } else {
        TextMethod::Auto
    }
}

/// The method a reply names for how the driver entered text: a paste sets
/// the text in one operation, as direct setting does.
pub(crate) fn wire_method(method: TextMethod) -> WireMethod {
    match method {
        TextMethod::Keyboard => WireMethod::KEYS,
        TextMethod::Paste => WireMethod::DIRECT,
        TextMethod::Auto => WireMethod::AUTO,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_command_that_outlasts_its_limit_is_killed_and_names_the_simulator() {
        let mut slow = Command::new("sleep");
        slow.arg("5");
        let started = Instant::now();
        let Err(Spawn::Hung(error)) = output_within(slow, Duration::from_millis(100), "UDID-1")
        else {
            panic!("the command should have hung");
        };
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(error.code, "simulator_unresponsive");
        assert!(error.message.contains("UDID-1") && error.message.contains("simctl shutdown"));
        let mut quick = Command::new("echo");
        quick.arg("hi");
        let Ok(output) = output_within(quick, Duration::from_secs(5), "UDID-1") else {
            panic!("echo should finish");
        };
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hi");
    }

    #[test]
    fn a_url_no_app_registered_fails_no_handler() {
        let refused = |domain: &str, code: i64| simulator::Error::Framework {
            call: "-[SimDevice openURL:error:]".to_owned(),
            failure: simulator::Failure::NsError {
                domain: domain.to_owned(),
                code,
                description: "Simulator device failed to open x://y.".to_owned(),
            },
        };
        let none = super::open_url_error(&refused("LSApplicationWorkspaceErrorDomain", 115));
        assert_eq!(none.code, crate::wire::code::NO_HANDLER);
        let other = super::open_url_error(&refused("NSPOSIXErrorDomain", 3));
        assert_ne!(other.code, crate::wire::code::NO_HANDLER);
    }

    #[test]
    fn a_compact_log_line_is_a_crash_line_when_its_type_is_error_or_fault() {
        let line =
            |ty: &str| format!("2026-12-11 11:14:16.859 {ty}  runningboardd[80111:9a7db5] x");
        assert!(is_crash_line(&line("E")) && is_crash_line(&line("F")));
        assert!(!is_crash_line(&line("Df")) && !is_crash_line(&line("I")));
        assert!(!is_crash_line(
            "Timestamp               Ty Process[PID:TID]"
        ));
    }

    use super::*;
    use std::path::PathBuf;
    use std::time::SystemTime;

    use protocol::snapshot::{
        Bounds, Node, NodeFlags, Truncation, Window, WindowFlags, WindowType,
    };
    use simulator::{
        CallSite, DeviceTypeInfo, InputStatus, Modifiers, ReaderState, ReaderStatus, Row,
        RuntimeInfo, Status, TransportKind, TreeBackend, TreeFailure, TreeStatus,
    };

    fn device(state: DeviceState) -> DeviceInfo {
        DeviceInfo {
            udid: "7B292E1E-7A29-41A5-9C69-2ABA1CEB3683".into(),
            name: "mobipilot-spike".into(),
            state,
            runtime: Some(RuntimeInfo {
                name: "iOS 26.5".into(),
                version: "26.5".into(),
                build: "23F77".into(),
                identifier: "com.apple.CoreSimulator.SimRuntime.iOS-26-5".into(),
            }),
            device_type: Some(DeviceTypeInfo {
                name: "iPhone 17".into(),
                identifier: "com.apple.CoreSimulator.SimDeviceType.iPhone-17".into(),
            }),
        }
    }

    /// Task 10.16: a swipe released resting rests 60 ms at its end, which
    /// the Simulator driver follows with its creep; one released moving
    /// lifts at once.
    #[test]
    fn a_swipe_released_resting_rests_60_ms_before_the_finger_lifts() {
        let (from, to) = (Point::new(201.0, 700.0), Point::new(201.0, 150.0));
        let duration = Duration::from_millis(300);
        let moving = swipe(from, to, duration, Release::Moving);
        assert_eq!(moving.rest, None);
        assert_eq!(moving.duration, duration);
        let resting = swipe(from, to, duration, Release::Resting);
        assert_eq!(resting.rest, Some(Duration::from_millis(60)));
        assert_eq!((resting.from.y, resting.to.y), (700.0, 150.0));
    }

    #[test]
    fn booted_simulators_are_listed_with_their_runtime_model_and_state() {
        assert!(is_target(DeviceState::Booted));
        for state in [
            DeviceState::Shutdown,
            DeviceState::Booting,
            DeviceState::ShuttingDown,
            DeviceState::Creating,
        ] {
            assert!(!is_target(state), "{state}");
        }
        let target = target_info(device(DeviceState::Booted));
        assert_eq!(target.id, "7B292E1E-7A29-41A5-9C69-2ABA1CEB3683");
        assert_eq!(target.platform, crate::driver::Platform::Ios);
        assert_eq!(target.class, crate::driver::TargetClass::Simulator);
        assert_eq!(target.name, "mobipilot-spike");
        assert_eq!(target.model.as_deref(), Some("iPhone 17"));
        assert_eq!(target.os.as_deref(), Some("iOS 26.5"));
        assert_eq!(target.state, "booted");
        assert_eq!(target.advice, None);
        assert_eq!(target.driver, NAME);
    }

    #[test]
    fn keyboard_codes_become_keys_and_consumer_codes_buttons() {
        let key = |usage, modifiers| IosKey::Key(Key { usage, modifiers });
        assert_eq!(
            ios_key(0x07 << 16 | 0x28, None).unwrap(),
            key(0x28, Modifiers::default())
        );
        assert_eq!(
            ios_key(0x04, Some(0x08 | 0x02)).unwrap(),
            key(
                0x04,
                Modifiers {
                    shift: true,
                    command: true,
                    ..Modifiers::default()
                }
            ),
            "a code without a page is a keyboard usage"
        );
        assert_eq!(
            ios_key(0x07 << 16 | 0x04, Some(0x01 | 0x40)).unwrap(),
            key(
                0x04,
                Modifiers {
                    control: true,
                    option: true,
                    ..Modifiers::default()
                }
            ),
            "right-hand modifiers count as the left ones"
        );
        let button = |code: u32| ios_key(0x0C << 16 | code, None).unwrap();
        assert_eq!(button(0x40), IosKey::Button(Button::Home));
        assert_eq!(button(0x30), IosKey::Button(Button::Lock));
        assert_eq!(button(0xE9), IosKey::Button(Button::VolumeUp));
        assert_eq!(button(0xEA), IosKey::Button(Button::VolumeDown));
        for unknown in [0x0C << 16 | 0x99, 0x09 << 16 | 0x01] {
            let refused = ios_key(unknown, None).unwrap_err();
            assert_eq!(refused.code, "unknown_key", "{refused:?}");
        }
    }

    #[test]
    fn driver_errors_keep_their_code_and_retryable_flag() {
        let early = error(&simulator::Error::Tree {
            kind: TreeFailure::NoForeground,
            message: "starting".into(),
        });
        assert_eq!(early.code, "no_foreground");
        assert!(early.retryable);
        assert!(early.message.contains("starting"), "{early:?}");
        let gone = error(&simulator::Error::NotFound { target: "X".into() });
        assert_eq!(gone.code, "not_found");
        assert!(!gone.retryable);
    }

    #[test]
    fn doctor_stops_waiting_for_work_that_does_not_answer() {
        assert_eq!(within(Duration::from_secs(30), || 7), Some(7));
        let (_open, held) = std::sync::mpsc::channel::<()>();
        assert_eq!(
            within(Duration::from_millis(20), move || held.recv().is_ok()),
            None
        );
    }

    #[test]
    fn the_compatibility_table_becomes_doctor_rows_with_every_private_call() {
        let table = Compatibility {
            rows: vec![Row {
                component: "Xcode".into(),
                detected: "27.0 (27A266a)".into(),
                expected: "Xcode 26.0 up to but not including 28".into(),
                status: Status::Validated,
                note: "validated on Xcode 27.0".into(),
            }],
            call_sites: vec![CallSite {
                call: "-[SimDevice lookup:error:]",
                image: "CoreSimulator",
                validated_on: "Xcode 27.0, CoreSimulator 1171.7, iOS 26.5: spike S3",
            }],
        };
        let rows = doctor_rows(&table);
        assert_eq!(
            rows,
            [
                CompatibilityRow {
                    subject: "Xcode 27.0 (27A266a)".into(),
                    feature: "Xcode 26.0 up to but not including 28".into(),
                    status: "validated".into(),
                    note: Some("validated on Xcode 27.0".into()),
                },
                CompatibilityRow {
                    subject: "Xcode 27.0, CoreSimulator 1171.7, iOS 26.5: spike S3".into(),
                    feature: "-[SimDevice lookup:error:] (CoreSimulator)".into(),
                    status: "validated".into(),
                    note: None,
                },
            ]
        );
    }

    fn status(input: Option<InputStatus>) -> TargetStatus {
        TargetStatus {
            device: device(DeviceState::Booted),
            input,
            tree: Some(TreeStatus {
                backend: TreeBackend::Reader,
                reason: "simulator-reader runs in the Simulator".into(),
                reader: Some(ReaderStatus {
                    name: "simulator-reader 0.1.0".into(),
                    path: PathBuf::from("/cache/simulator-reader-00ff"),
                    pid: 4242,
                    spawned_at: SystemTime::UNIX_EPOCH,
                    ready_in: Some(Duration::from_micros(292_400)),
                    state: ReaderState::Ready,
                    spawns: 1,
                }),
            }),
            unavailable: None,
        }
    }

    /// Spec scenarios "Two runtimes on one host" and "Spawned helper is
    /// reported" (simulator-driver): the status names the transport and
    /// the reader with its readiness time.
    #[test]
    fn the_status_names_the_transport_and_the_reader_with_its_readiness() {
        let report = status_report(
            &status(Some(InputStatus {
                transport: TransportKind::Dtuhid,
                activation: Some(Duration::from_micros(9_100)),
                connections: 1,
                reason: "CoreSimulator 1171.7 is 1155.4 or later".into(),
            })),
            Some("dtuhidd, then Indigo"),
            34,
            None,
        );
        let data = serde_json::Value::Object(report.data.clone());
        assert_eq!(data["input"], "dtuhidd", "{data}");
        assert_eq!(data["activationMs"], 9.1, "{data}");
        assert_eq!(data["connections"], 1, "{data}");
        assert_eq!(data["tree"], "simulator-reader", "{data}");
        assert_eq!(data["reader"]["pid"], 4242, "{data}");
        assert_eq!(data["reader"]["readyMs"], 292.4, "{data}");
        assert_eq!(data["reader"]["state"], "ready", "{data}");
        assert_eq!(data["framesReceived"], 34, "{data}");
        let text = report.lines.join("\n");
        assert!(
            text.contains("input: dtuhidd") && text.contains("1155.4"),
            "{text}"
        );
        assert!(
            text.contains("simulator-reader 0.1.0") && text.contains("292.4 ms"),
            "{text}"
        );
        assert!(text.contains("frames: 34"), "{text}");

        let before = status_report(&status(None), Some("dtuhidd, then Indigo"), 0, Some("gone"));
        let data = serde_json::Value::Object(before.data.clone());
        assert_eq!(data["input"], serde_json::Value::Null, "{data}");
        assert_eq!(data["inputPlan"], "dtuhidd, then Indigo", "{data}");
        let text = before.lines.join("\n");
        assert!(
            text.contains("input: dtuhidd, then Indigo") && text.contains("gone"),
            "{text}"
        );
    }

    fn node(id: u32, bounds: Bounds, children: Vec<Node>) -> Node {
        Node {
            id,
            class: 0,
            res_pkg: None,
            res_id: None,
            text: None,
            desc: None,
            bounds,
            flags: NodeFlags::ENABLED | NodeFlags::VISIBLE,
            children,
            scroll: None,
        }
    }

    fn window(id: u32, kind: WindowType, bounds: Bounds, root: Node) -> Window {
        Window {
            id,
            kind,
            layer: 0,
            package: None,
            title: Some("Fixture".into()),
            bounds,
            flags: WindowFlags::default(),
            root: Some(root),
            emits_events: Some(false),
            owner: None,
            modal: false,
        }
    }

    fn read() -> Snapshot {
        let screen = Bounds::new(0, 0, 1206, 2622);
        Snapshot {
            strings: vec!["XCUIElementTypeButton".into()],
            windows: vec![
                window(
                    7,
                    WindowType::INPUT_METHOD,
                    Bounds::new(0, 1700, 1206, 2622),
                    node(1, Bounds::new(0, 1700, 1206, 2622), Vec::new()),
                ),
                window(
                    4242,
                    WindowType::APPLICATION,
                    screen,
                    node(
                        2,
                        screen,
                        vec![node(3, Bounds::new(48, 534, 274, 637), Vec::new())],
                    ),
                ),
            ],
            node_count: 3,
            truncated: Truncation::default(),
            seq: 0,
        }
    }

    #[test]
    fn the_display_is_the_largest_window_in_points() {
        let tree = ForegroundTree::new(
            read(),
            3.0,
            TreeBackend::Reader,
            None,
            Duration::from_millis(14),
        )
        .expect("a foreground");
        assert_eq!(
            display_of(&tree),
            Some(Size {
                width: 402.0,
                height: 874.0
            })
        );
    }

    #[test]
    fn a_node_handle_is_found_in_the_read_that_numbered_it() {
        let snapshot = read();
        let center = |window, node| node_center(&snapshot, 3.0, NodeHandle { window, node });
        assert_eq!(center(4242, 3), Some(Point::new(161.0 / 3.0, 585.5 / 3.0)));
        assert_eq!(center(7, 3), None, "the node is in another window");
        assert_eq!(center(4242, 9), None);
    }

    /// Task 3.5 of `rn-app-fixes`: keys typed after a read whose classes
    /// name React Native's views go at React Native's cadence; after a read
    /// without them, or before any read, at the native cadence.
    #[test]
    fn text_is_typed_at_the_cadence_the_latest_read_calls_for() {
        let shared = Shared::default();
        assert_eq!(shared.cadence(), Cadence::NATIVE, "before any read");
        let tree = |strings: &[&str]| {
            let snapshot = Snapshot {
                strings: strings.iter().map(|&class| class.to_owned()).collect(),
                ..read()
            };
            ForegroundTree::new(
                snapshot,
                3.0,
                TreeBackend::Reader,
                None,
                Duration::from_millis(14),
            )
            .expect("a foreground")
        };
        shared.remember(&tree(&["XCUIElementTypeButton"]));
        assert_eq!(shared.cadence(), Cadence::NATIVE, "after a native read");
        shared.remember(&tree(&["XCUIElementTypeButton", "RCTViewComponentView"]));
        assert_eq!(
            shared.cadence(),
            Cadence::REACT_NATIVE,
            "after a read of React Native's views"
        );
        shared.remember(&tree(&["XCUIElementTypeButton"]));
        assert_eq!(
            shared.cadence(),
            Cadence::NATIVE,
            "after a native read again"
        );
    }

    /// Task 10.23: text replaces what a field holds, so an empty text, for
    /// which nothing is typed or pasted, deletes what Command-A selected;
    /// keys add to the field and ready nothing.
    #[test]
    fn an_empty_text_deletes_what_the_field_held() {
        let select_all = Key {
            usage: USAGE_A,
            modifiers: Modifiers {
                command: true,
                ..Modifiers::default()
            },
        };
        let delete = Key::usage(USAGE_DELETE);
        for method in [WireMethod::AUTO, WireMethod::DIRECT] {
            assert_eq!(readying_keys("agent", method), [select_all], "{method:?}");
            assert_eq!(
                readying_keys("", method),
                [select_all, delete],
                "{method:?}"
            );
        }
        assert_eq!(readying_keys("agent", WireMethod::KEYS), []);
        assert_eq!(readying_keys("", WireMethod::KEYS), []);
    }

    /// Design D49 of `rn-app-fixes` (task 5.2): text `fill` enters into the
    /// field in focus, as it does once it has emptied a field and for an
    /// identifier on a node that holds no field or one without an area,
    /// replaces what that field holds as text into a field it taps does:
    /// Command-A selects it, the delete key empties it for an empty text,
    /// and keys whose first letter is a capital wait for an empty read;
    /// only the tap is left out. Keys `type` adds ready nothing.
    #[test]
    fn text_into_the_field_in_focus_is_readied_as_text_into_a_field_it_taps() {
        for method in [WireMethod::AUTO, WireMethod::DIRECT, WireMethod::KEYS] {
            for text in ["agent", "", "Smoke Org"] {
                let tapped = readying(true, text, method);
                assert_eq!(
                    tapped.first(),
                    Some(&Readying::Focus),
                    "{text:?} {method:?}"
                );
                assert_eq!(
                    readying(false, text, method),
                    tapped[1..],
                    "{text:?} {method:?}"
                );
            }
        }
    }

    /// A fake of the Simulator's keyboard in a field with autocorrection
    /// on, as task 4.5 of `rn-app-fixes` measured it on iOS 26.5: keys
    /// typed over what Command-A selected in a field just tapped are
    /// rewritten at the first space by autocorrection, the first letter
    /// without its capital, whatever the field's auto-capitalization
    /// ("smoke Org" for "Smoke Org"), while keys typed once a read has
    /// shown the field empty land as sent.
    #[derive(Default)]
    struct FakeKeyboard {
        /// What the field shows.
        text: String,
        /// Whether Command-A selected what it shows.
        selected: bool,
        /// Whether the keyboard's own copy of the word being typed is out
        /// of step with the field: from Command-A until a read shows the
        /// field empty.
        stale: bool,
    }

    impl FakeKeyboard {
        /// A field just tapped that holds `text`.
        fn holding(text: &str) -> FakeKeyboard {
            FakeKeyboard {
                text: text.to_owned(),
                ..FakeKeyboard::default()
            }
        }

        fn press(&mut self, key: Key) {
            if key.usage == USAGE_A && key.modifiers.command {
                self.selected = true;
                self.stale = true;
                return;
            }
            let replaced = std::mem::take(&mut self.selected);
            if replaced {
                self.text.clear();
            }
            match key.usage {
                USAGE_DELETE if !replaced => {
                    self.text.pop();
                }
                USAGE_DELETE => {}
                0x2C => {
                    if std::mem::take(&mut self.stale) {
                        self.text = self.text.to_lowercase();
                    }
                    self.text.push(' ');
                }
                usage @ 0x04..=0x1D => {
                    let letter = char::from(b'a' + (usage - 0x04) as u8);
                    self.text.push(if key.modifiers.shift {
                        letter.to_ascii_uppercase()
                    } else {
                        letter
                    });
                }
                usage => panic!("the fake types letters and spaces, not usage {usage:#x}"),
            }
        }

        /// A read of the field, as the reader gives it: what the field
        /// shows, none when it is empty, which puts the keyboard back in
        /// step.
        fn read(&mut self) -> Snapshot {
            if self.text.is_empty() {
                self.stale = false;
            }
            let mut field = node(3, Bounds::new(48, 534, 274, 637), Vec::new());
            field.flags |= NodeFlags::EDITABLE | NodeFlags::FOCUSED;
            field.text = (!self.text.is_empty()).then(|| self.text.clone());
            let mut snapshot = read();
            snapshot.windows[1].root.as_mut().expect("a root").children = vec![field];
            snapshot
        }
    }

    /// Enters `text` into the fake's field as `HostInput::text` enters
    /// `fill`'s text into a field it tapped: the readying keys, the reads
    /// until the field shows nothing when the text calls for them, at most
    /// ten, then the text's keys.
    fn fill_fake(keyboard: &mut FakeKeyboard, text: &str) {
        for key in readying_keys(text, WireMethod::AUTO) {
            keyboard.press(key);
        }
        if empties_first(text, WireMethod::AUTO) {
            for _ in 0..10 {
                if focused_text(&keyboard.read()).is_none() {
                    break;
                }
            }
        }
        for character in text.chars() {
            keyboard.press(Key::character(character).expect("a key types it"));
        }
    }

    /// Task 4.5 of `rn-app-fixes`: a `fill` of "Smoke Org" over what the
    /// field held typed "smoke Org" in the production-app run, four times out
    /// of four, autocorrection rewriting the first word at the space; the
    /// field's selection deleted and a read showing it empty first, the
    /// keys land as sent. A lower-case first letter loses nothing to the
    /// rewrite.
    #[test]
    fn a_capital_first_letter_lands_when_fill_types_over_what_the_field_held() {
        for held in ["Smoke Org", "smoke Org", "Hello World", "x"] {
            let mut keyboard = FakeKeyboard::holding(held);
            fill_fake(&mut keyboard, "Smoke Org");
            assert_eq!(keyboard.text, "Smoke Org", "over {held:?}");
            let mut keyboard = FakeKeyboard::holding(held);
            fill_fake(&mut keyboard, "smoke org");
            assert_eq!(keyboard.text, "smoke org", "over {held:?}");
        }
    }

    /// The rule is gated on keys whose first letter is a capital: a
    /// lower-case or non-letter first character, a paste (direct text, or
    /// a text too long or with a character no key types) and `type`, which
    /// selects nothing, keep the readying they had.
    #[test]
    fn only_keys_whose_first_letter_is_a_capital_empty_the_field_first() {
        let select_all = Key {
            usage: USAGE_A,
            modifiers: Modifiers {
                command: true,
                ..Modifiers::default()
            },
        };
        let delete = Key::usage(USAGE_DELETE);
        assert!(empties_first("Smoke Org", WireMethod::AUTO));
        assert_eq!(
            readying_keys("Smoke Org", WireMethod::AUTO),
            [select_all, delete]
        );
        let long = format!("Smoke Org {}", "a".repeat(40));
        for (text, method) in [
            ("smoke Org", WireMethod::AUTO),
            ("1 Smoke Org", WireMethod::AUTO),
            ("Smoke Org", WireMethod::DIRECT),
            (long.as_str(), WireMethod::AUTO),
            ("Smoké Org", WireMethod::AUTO),
        ] {
            assert!(!empties_first(text, method), "{text:?} {method:?}");
            assert_eq!(readying_keys(text, method), [select_all], "{text:?}");
        }
        assert!(!empties_first("Smoke Org", WireMethod::KEYS));
        assert_eq!(readying_keys("Smoke Org", WireMethod::KEYS), []);
    }

    /// The wait for an empty field reads the focused field of the
    /// application's window, never the keyboard's keys.
    #[test]
    fn the_focused_field_shows_its_text_or_nothing() {
        let mut keyboard = FakeKeyboard::holding("Smoke Org");
        assert_eq!(focused_text(&keyboard.read()), Some("Smoke Org"));
        keyboard.text.clear();
        assert_eq!(focused_text(&keyboard.read()), None);
        let mut snapshot = FakeKeyboard::holding("Smoke Org").read();
        let field = &mut snapshot.windows[1].root.as_mut().expect("a root").children[0];
        field.flags = NodeFlags::ENABLED | NodeFlags::VISIBLE | NodeFlags::EDITABLE;
        let mut key = node(1, Bounds::new(0, 1700, 120, 1860), Vec::new());
        key.flags |= NodeFlags::EDITABLE | NodeFlags::FOCUSED;
        key.text = Some("q".into());
        snapshot.windows[0].root = Some(key);
        assert_eq!(focused_text(&snapshot), None, "no field has the focus");
    }

    /// Task 10.23: direct text goes in in one piece, so a field that took
    /// keys out of order takes it whole; a Simulator pastes it.
    #[test]
    fn keys_are_typed_direct_text_is_pasted_and_a_paste_reads_as_direct_setting() {
        assert_eq!(text_method(WireMethod::KEYS), TextMethod::Keyboard);
        assert_eq!(text_method(WireMethod::AUTO), TextMethod::Auto);
        assert_eq!(text_method(WireMethod::DIRECT), TextMethod::Paste);
        assert_eq!(wire_method(TextMethod::Keyboard), WireMethod::KEYS);
        assert_eq!(wire_method(TextMethod::Paste), WireMethod::DIRECT);
    }
}
