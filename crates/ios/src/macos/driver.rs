//! `IosDriver`: the driver traits over `idevice`, on a tokio runtime the
//! driver owns, as the Android driver's emulator controller owns one
//! (`crates/android/src/session/controller.rs`). The traits are synchronous;
//! each call blocks on the runtime, from a thread outside it.
//!
//! The logic lives in [`Core`], generic over the host so that the tests run
//! it on recorded listings and values and a fake endpoint instead of a
//! device. What the driver opens for a device, its tunnel, DVT's channels
//! over it and a lockdown session for the lock, is kept per target until the
//! target is reset; a command on a device it has not connected connects it
//! first.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use idevice::ReadWrite;
use idevice::dvt::message::Message;
use idevice::dvt::remote_server::RemoteServerClient;
use protocol::message::{Call, KeyParams, Reply, SwipeParams, TapParams};
use tokio::time::timeout;

use crate::bundle;
use crate::compat;
use crate::discovery::{self, device_entries};
use crate::driver::{Devices, Frames, Input, Lifecycle, Session};
use crate::error::{Error, Result};
use crate::frames::FrameStream;
use crate::identity::IdentityCheck;
use crate::model::{
    AttachOptions, Attached, Button, Capture, Connected, Connection, DeviceInfo, Disconnect,
    DiskImage, Dispatch, FrameOptions, FramePathStatus, InputChoice, InputPath, Installed, Key,
    LaunchOptions, Launched, MountReport, MuxEntry, Point, Release, Released, Screen, Screenshot,
    ScreenshotOptions, Swipe, TargetStatus, Terminated, Trust,
};
use crate::readiness::{self, Need, Readiness};
use crate::touch;

use super::camera;
use super::capture::{self, ScreenCapture};
use super::dvt::{self, CallError, DvtChannel};
use super::hid::{HidClients, HidInput};
use super::host::{Host, Link, UsbHost, describe};
use super::image::{self, MountLimits};
use super::runner::{self, RunnerSession, SessionLimits};
use super::tunnel::{Limits, Tunnel};

/// How long `terminate` waits for the processes to leave DVT's list: 22 ms
/// after the request in spike S9.
const TERMINATE_WAIT: Duration = Duration::from_secs(2);
/// The pause between two reads of the process list while it waits.
const TERMINATE_POLL: Duration = Duration::from_millis(10);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Drives physical iOS devices attached over USB.
pub struct IosDriver {
    core: Core<UsbHost>,
}

impl IosDriver {
    /// Starts the driver's runtime; nothing is asked of usbmuxd or a device
    /// until a method needs it.
    pub fn open() -> Result<IosDriver> {
        Ok(IosDriver {
            core: Core::new(UsbHost::new()?)?,
        })
    }

    /// Closes what the driver opened for `target`, its tunnel and the
    /// service connections over it; the next command opens them anew.
    pub fn reset_target(&self, target: &str) -> Result<()> {
        self.core.reset_target(target)
    }

    /// Forgets the host's signing identity the driver keeps, so that the
    /// next use checks it again, as a `devices` request asks.
    pub fn forget_identity(&self) {
        self.core.forget_identity();
    }
}

impl Devices for IosDriver {
    fn devices(&self) -> Result<Vec<DeviceInfo>> {
        self.core.devices()
    }

    fn require(&self, target: &str, need: Need) -> Result<DeviceInfo> {
        self.core.require(target, need)
    }

    fn connect(&self, target: &str) -> Result<Connected> {
        self.core.connect(target)
    }

    fn status(&self, target: &str) -> Result<TargetStatus> {
        self.core.status(target)
    }

    fn screen(&self, target: &str) -> Result<Screen> {
        self.core.screen(target)
    }
}

impl Session for IosDriver {
    fn attach(&self, target: &str, options: &AttachOptions) -> Result<Attached> {
        self.core.attach(target, options)
    }

    fn call(&self, target: &str, call: Call, timeout: Duration) -> Result<Reply> {
        self.core.call(target, call, timeout)
    }

    fn release(&self, target: &str) -> Result<Released> {
        self.core.release(target)
    }
}

impl Frames for IosDriver {
    fn frames(&self, target: &str, options: &FrameOptions) -> Result<FrameStream> {
        self.core.frames(target, options)
    }

    fn screenshot(&self, target: &str, options: &ScreenshotOptions) -> Result<Screenshot> {
        self.core.screenshot(target, options)
    }

    fn frame_paths(&self, target: &str) -> Result<Vec<FramePathStatus>> {
        self.core.frame_paths(target)
    }
}

impl Input for IosDriver {
    fn tap(&self, target: &str, point: Point) -> Result<Dispatch> {
        self.core
            .input(target, Gesture::Press(point, touch::TAP_HOLD))
    }

    fn press(&self, target: &str, point: Point, hold: Duration) -> Result<Dispatch> {
        self.core.input(target, Gesture::Press(point, hold))
    }

    fn swipe(&self, target: &str, swipe: &Swipe) -> Result<Dispatch> {
        self.core.input(target, Gesture::Swipe(*swipe))
    }

    fn button(&self, target: &str, button: Button) -> Result<Dispatch> {
        self.core.input(target, Gesture::Button(button))
    }

    fn key(&self, target: &str, key: Key) -> Result<Dispatch> {
        self.core.input(target, Gesture::Key(key))
    }

    fn keys(&self, target: &str, keys: &[Key]) -> Result<Dispatch> {
        self.core.input(target, Gesture::Keys(keys.to_vec()))
    }
}

impl Lifecycle for IosDriver {
    fn install(&self, target: &str, app: &Path) -> Result<Installed> {
        self.core.install(target, app)
    }

    fn launch(&self, target: &str, bundle_id: &str, options: &LaunchOptions) -> Result<Launched> {
        self.core.launch(target, bundle_id, options)
    }

    fn terminate(&self, target: &str, bundle_id: &str) -> Result<Terminated> {
        self.core.terminate(target, bundle_id)
    }

    fn running(&self, target: &str, bundle_id: &str) -> Result<Option<u32>> {
        self.core.running(target, bundle_id)
    }
}

/// What the driver keeps for one device.
pub(crate) struct Target<H: Host> {
    pub(crate) target: String,
    /// How usbmuxd lists the device this target was made for: a runner on a
    /// network-only phone is reached through the tunnel, not usbmuxd.
    connection: Connection,
    pub(crate) tunnel: Tunnel<H::Opener>,
    pub(crate) link: H::Link,
    pub(crate) test_manager: H::TestManager,
    /// The device as the last `connect` read it: its iOS version gates the
    /// input path.
    device: Option<DeviceInfo>,
    /// The screen, read from lockdown on first use.
    screen: Option<Screen>,
    /// The connections to `dtuhidd`.
    pub(crate) hid: HidClients,
    disk_image: Option<MountReport>,
    /// DVT's channels by identifier, each on a connection of its own, kept
    /// for the target's lifetime: a new connection costs 25 to 37 ms (S9).
    channels: BTreeMap<&'static str, DvtChannel>,
    /// The connection the on-demand screenshot takes first: DVT's channel,
    /// until it fails where CoreDevice's capture serves.
    pub(crate) screenshots: Capture,
    /// CoreDevice's screen capture, kept once the on-demand screenshot
    /// took it.
    pub(crate) screen_capture: Option<Box<ScreenCapture>>,
}

impl<H: Host> Target<H> {
    /// Whether the runner is reached through the tunnel: the device is
    /// listed on the network only, so usbmuxd's `Connect` would go to its
    /// network address, where the loopback listener is not.
    fn runner_over_tunnel(&self) -> bool {
        self.connection == Connection::Network
    }

    /// The runner's launch environment: empty over USB, which leaves the
    /// runner on the loopback as ever, and over the tunnel the tunnel's
    /// device-side address to listen on, and the host's, the only peer it
    /// serves, unless `MOBIPILOT_RUNNER_PEER_CHECK=off`.
    pub(crate) fn runner_env(&self) -> Result<Vec<(&'static str, String)>> {
        if !self.runner_over_tunnel() {
            return Ok(Vec::new());
        }
        let ends = self.tunnel.ends().ok_or_else(|| Error::Device {
            call: "the tunnel's addresses".into(),
            reason: "no tunnel is open".into(),
        })?;
        let peer_check = std::env::var(crate::runner::PEER_CHECK_ENV).as_deref() != Ok("off");
        Ok(ends.launch_env(peer_check))
    }

    /// A connection to the runner's `port`: through usbmuxd's `Connect` to
    /// the device's loopback over USB, through the tunnel to the device's
    /// tunnel address over Wi-Fi.
    pub(crate) async fn runner_stream(
        &mut self,
        port: u16,
    ) -> std::result::Result<Box<dyn idevice::ReadWrite>, String> {
        if self.runner_over_tunnel() {
            self.tunnel.connect_port(port).await
        } else {
            self.link.connect(port).await
        }
    }

    /// The phone's name, as its owner gave it, if the last connect read it.
    pub(crate) fn device_name(&self) -> Option<String> {
        self.device.as_ref().and_then(|device| device.name.clone())
    }

    /// What `status` reports of the target.
    fn snapshot(&self) -> TargetStatus {
        TargetStatus {
            tunnel: self.tunnel.status(),
            disk_image: self.disk_image.clone(),
            services_open: self
                .channels
                .keys()
                .copied()
                .chain(
                    self.screen_capture
                        .is_some()
                        .then_some(crate::services::SCREEN_CAPTURE),
                )
                .chain(self.hid.open())
                .collect(),
            runner: None,
        }
    }

    /// Closes the service connections kept for the target: DVT's channels,
    /// CoreDevice's screen capture and `dtuhidd`'s.
    fn close_connections(&mut self) {
        self.channels.clear();
        self.screen_capture = None;
        self.hid.close();
    }

    /// The device's screen, read from lockdown once.
    pub(crate) async fn screen(&mut self) -> Result<Screen> {
        if let Some(screen) = self.screen {
            return Ok(screen);
        }
        let screen = self.link.screen().await.map_err(|reason| Error::Device {
            call: "lockdown's com.apple.mobile.iTunes screen values".into(),
            reason,
        })?;
        self.screen = Some(screen);
        Ok(screen)
    }

    /// The device's iOS version, as `connect` read it.
    fn ios_version(&self) -> Option<&str> {
        self.device.as_ref()?.ios_version.as_deref()
    }

    /// The channel `identifier`, opened on a DVT connection of its own unless
    /// it serves. DVT sends the services it publishes first, which are read
    /// before the channel opens, as `idevice`'s own process-control tool
    /// reads them.
    async fn channel(&mut self, identifier: &'static str, limits: Limits) -> Result<&DvtChannel> {
        if !self.channels.get(identifier).is_some_and(DvtChannel::alive) {
            self.channels.remove(identifier);
            let channel = self.open_channel(identifier, limits).await?;
            self.channels.insert(identifier, channel);
        }
        Ok(self
            .channels
            .get(identifier)
            .expect("the channel was just opened"))
    }

    /// A new channel `identifier` on a DVT connection of its own, not kept.
    pub(crate) async fn open_channel(
        &mut self,
        identifier: &'static str,
        limits: Limits,
    ) -> Result<DvtChannel> {
        let client = self.tunnel.connect().await?;
        dvt_channel(client, identifier, limits).await
    }

    /// Sends `call` on the channel `identifier` and returns its reply. A
    /// call whose connection was gone before it was written goes again on a
    /// new one, once, through a tunnel opened again if it dropped; so does a
    /// `repeatable` call whose connection closed before its reply.
    pub(crate) async fn call(
        &mut self,
        identifier: &'static str,
        call: dvt::Call,
        repeatable: bool,
        limits: Limits,
    ) -> Result<Message> {
        let selector = call.selector;
        let mut retried = false;
        loop {
            let channel = self.channel(identifier, limits).await?;
            let error = match channel.call(call.clone(), limits.reply).await {
                Ok(reply) => return Ok(reply),
                Err(error) => error,
            };
            self.channels.remove(identifier);
            let again = match &error {
                CallError::NotSent(_) => true,
                CallError::Closed(_) => repeatable,
                CallError::TimedOut(_) => false,
            };
            if again && !retried {
                retried = true;
                continue;
            }
            return Err(match error {
                CallError::TimedOut(after) => Error::Timeout {
                    what: format!("DVT's reply to {selector}"),
                    after,
                },
                CallError::NotSent(cause) | CallError::Closed(cause) => Error::Disconnected {
                    kind: Disconnect::Lost,
                    target: self.target.clone(),
                    cause: format!("DVT's {selector}: {cause}"),
                },
            });
        }
    }

    /// DVT's process list.
    async fn processes(&mut self, limits: Limits) -> Result<Vec<dvt::Process>> {
        let reply = self
            .call(dvt::DEVICE_INFO, dvt::running_processes(), true, limits)
            .await?;
        dvt::processes(&reply).map_err(|reason| Error::Device {
            call: "DVT's runningProcesses".into(),
            reason,
        })
    }

    /// The pids of `bundle_id`'s processes: an app's own, which DVT lists
    /// with its bundle identifier on iOS 26.6.2, and not its extensions',
    /// which have identifiers of their own.
    async fn pids(&mut self, bundle_id: &str, limits: Limits) -> Result<Vec<u32>> {
        // The list is taken in a statement of its own, so that no closure
        // over `bundle_id` lives across the wait, which would keep the
        // future from being `Send` for the runner's supervisor.
        let processes = self.processes(limits).await?;
        Ok(pids_of(&processes, bundle_id))
    }

    /// Ends `bundle_id`'s processes with SIGKILL and waits until they left
    /// the process list; returns the pids signalled.
    pub(crate) async fn terminate(&mut self, bundle_id: &str, limits: Limits) -> Result<Vec<u32>> {
        let pids = self.pids(bundle_id, limits).await?;
        for pid in &pids {
            // A signal is not sent twice: the pid could belong to another
            // process by then.
            self.call(
                dvt::PROCESS_CONTROL,
                dvt::send_signal(*pid, dvt::SIGKILL),
                false,
                limits,
            )
            .await?;
        }
        // Each pid is asked after, a small reply, where the whole list
        // takes 480 to 710 ms on the phone.
        let deadline = Instant::now() + TERMINATE_WAIT;
        for pid in &pids {
            while self.is_running(*pid, limits).await? {
                if Instant::now() >= deadline {
                    return Err(Error::Timeout {
                        what: format!("the end of {bundle_id}'s process {pid}"),
                        after: TERMINATE_WAIT,
                    });
                }
                tokio::time::sleep(TERMINATE_POLL).await;
            }
        }
        Ok(pids)
    }

    /// Whether the process `pid` runs, through DVT's `isRunningPid:`.
    async fn is_running(&mut self, pid: u32, limits: Limits) -> Result<bool> {
        let reply = self
            .call(dvt::DEVICE_INFO, dvt::is_running_pid(pid), true, limits)
            .await?;
        dvt::running_reply(&reply).map_err(|reason| Error::Device {
            call: "DVT's isRunningPid:".into(),
            reason,
        })
    }
}

/// The channel `identifier` on `client`, a new DVT connection. DVT sends the
/// services it publishes first, which are read before the channel opens, as
/// `idevice`'s own process-control tool reads them.
pub(crate) async fn dvt_channel(
    mut client: RemoteServerClient<Box<dyn ReadWrite>>,
    identifier: &'static str,
    limits: Limits,
) -> Result<DvtChannel> {
    match timeout(limits.reply, client.read_message(0)).await {
        Ok(Ok(_capabilities)) => {}
        Ok(Err(error)) => {
            return Err(Error::Device {
                call: "DVT's capabilities".into(),
                reason: describe(&error),
            });
        }
        Err(_) => {
            return Err(Error::Timeout {
                what: "DVT's capabilities".into(),
                after: limits.reply,
            });
        }
    }
    DvtChannel::open(client, identifier, limits.reply)
        .await
        .map_err(|reason| Error::Device {
            call: format!("opening DVT's {identifier}"),
            reason,
        })
}

/// How long the runner gets for one input it synthesizes.
const SYNTHESIS_TIMEOUT: Duration = Duration::from_secs(10);

/// An input the [`Input`] trait takes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Gesture {
    Press(Point, Duration),
    Swipe(Swipe),
    Button(Button),
    Key(Key),
    Keys(Vec<Key>),
}

impl Gesture {
    /// The gesture as `dtuhidd` takes it on `screen`.
    fn hid(&self, screen: &Screen) -> Result<HidInput> {
        let invalid = |reason| Error::InvalidArgument { reason };
        Ok(match self {
            Gesture::Press(point, hold) => {
                HidInput::Touches(touch::press(screen, *point, *hold).map_err(invalid)?)
            }
            Gesture::Swipe(swipe) => {
                HidInput::Touches(touch::swipe(screen, swipe).map_err(invalid)?)
            }
            Gesture::Button(button) => HidInput::Button(*button),
            Gesture::Key(key) => HidInput::Key(*key),
            Gesture::Keys(keys) => HidInput::Keys(keys.clone()),
        })
    }

    /// The gesture as the runner's protocol calls, at device pixels.
    fn calls(&self, screen: &Screen) -> Vec<Call> {
        let pixels = |point: &Point| {
            (
                (point.x * screen.scale).round() as i32,
                (point.y * screen.scale).round() as i32,
            )
        };
        let millis = |duration: &Duration| u32::try_from(duration.as_millis()).unwrap_or(u32::MAX);
        let key = |key: &Key| {
            let modifiers = key.modifiers;
            let meta = u32::from(modifiers.shift)
                | u32::from(modifiers.control) << 1
                | u32::from(modifiers.option) << 2
                | u32::from(modifiers.command) << 3;
            Call::Key(KeyParams {
                code: u32::from(key.usage),
                meta: (meta != 0).then_some(meta),
            })
        };
        match self {
            Gesture::Press(point, hold) => {
                let (x, y) = pixels(point);
                vec![Call::Tap(TapParams {
                    x,
                    y,
                    duration_ms: (*hold != touch::TAP_HOLD).then(|| millis(hold)),
                })]
            }
            Gesture::Swipe(swipe) => {
                let ((x1, y1), (x2, y2)) = (pixels(&swipe.from), pixels(&swipe.to));
                vec![Call::Swipe(SwipeParams {
                    x1,
                    y1,
                    x2,
                    y2,
                    duration_ms: millis(&swipe.duration),
                    rest_ms: (swipe.release == Release::Resting).then(|| millis(&touch::REST)),
                })]
            }
            // The runner presses a hardware button for its Consumer-page
            // usage under the page, as S10's took home.
            Gesture::Button(button) => vec![Call::Key(KeyParams {
                code: 0x000C_0000 | button.usage() as u32,
                meta: None,
            })],
            Gesture::Key(one) => vec![key(one)],
            Gesture::Keys(keys) => keys.iter().map(key).collect(),
        }
    }
}

/// Why the runner synthesizes `gesture`, or `None` where `dtuhidd` takes it;
/// `Err` where the session allows `dtuhidd` alone and `hid`, whether the
/// device's iOS takes its reports, refuses.
///
/// Home goes through an attached runner even where `dtuhidd` works: on an
/// iPhone SE with iOS 18.5 `dtuhidd` acknowledged three presses and one did
/// nothing. The screen changes as soon either way, 1,046 ms after the
/// runner's press against 1,086 ms (S10).
fn synthesis_reason(
    choice: InputChoice,
    hid: std::result::Result<(), String>,
    gesture: &Gesture,
    runner: bool,
) -> std::result::Result<Option<String>, String> {
    match (choice, hid) {
        (InputChoice::Only(InputPath::Runner), _) => Ok(Some(
            "the session asks for the runner's synthesis".to_owned(),
        )),
        (InputChoice::Only(InputPath::Hid), hid) => hid.map(|()| None),
        (InputChoice::Auto, Err(reason)) => Ok(Some(reason)),
        (InputChoice::Auto, Ok(())) => Ok((runner
            && matches!(gesture, Gesture::Button(Button::Home)))
        .then(|| "dtuhidd's home button does not always take effect".to_owned())),
    }
}

/// Delivers `gesture` through the runner's synthesis, acknowledged as the
/// runner answers each call.
async fn synthesize(
    session: &RunnerSession,
    gesture: &Gesture,
    screen: &Screen,
    requested: Instant,
) -> Result<Dispatch> {
    let calls = gesture.calls(screen);
    let mut first = None;
    for call in &calls {
        runner::call(session, call.clone(), SYNTHESIS_TIMEOUT).await?;
        first.get_or_insert_with(|| requested.elapsed());
    }
    Ok(Dispatch {
        path: InputPath::Runner,
        reports: calls.len(),
        first: first.unwrap_or_default(),
        acknowledged: requested.elapsed(),
    })
}

/// The pids of `bundle_id`'s processes in `processes`.
fn pids_of(processes: &[dvt::Process], bundle_id: &str) -> Vec<u32> {
    processes
        .iter()
        .filter(|process| process.bundle_id.as_deref() == Some(bundle_id))
        .map(|process| process.pid)
        .collect()
}

/// The slots of a host's devices.
type Slots<H> = HashMap<String, Arc<Slot<H>>>;

/// A device's state, behind the lock its commands take, and what `status`
/// reports, which it reads without that lock while a command runs.
pub(crate) struct Slot<H: Host> {
    pub(crate) state: tokio::sync::Mutex<Target<H>>,
    snapshot: Mutex<TargetStatus>,
    /// The runner's session, from `attach` until `release`, outside the
    /// target's lock so that a call to the runner leaves the lock free.
    runner: Mutex<Option<Arc<RunnerSession>>>,
    /// usbmuxd's number for the device when the slot was made: what its
    /// tunnel, link and test manager reach. A replugged device comes back
    /// under another, and those fail with "bad device".
    device_id: u32,
    /// Set when the device dropped: the next command reads usbmuxd's
    /// listing again before it uses the slot.
    stale: std::sync::atomic::AtomicBool,
}

impl<H: Host> Slot<H> {
    /// The runner's session, when one is attached.
    pub(crate) fn runner(&self) -> Option<Arc<RunnerSession>> {
        lock(&self.runner).clone()
    }
}

/// The driver's state and logic over a host.
pub(crate) struct Core<H: Host> {
    /// Declared before the runtime, so that what the targets keep open is
    /// dropped while the tasks serving it can still end on their own.
    targets: Mutex<Slots<H>>,
    pub(crate) host: H,
    /// The host's signing identity as last found: checked once, and again
    /// after a check that failed or once forgotten (design D26 of
    /// physical-ios), since it does not change within a daemon's life and
    /// each check runs `security` twice.
    identity: Mutex<Option<IdentityCheck>>,
    runtime: tokio::runtime::Runtime,
    limits: Limits,
    mount_limits: MountLimits,
    session_limits: SessionLimits,
    /// Where frames come from: the camera when allowed, else screenshots.
    camera: camera::Mode,
}

impl<H: Host> Drop for Core<H> {
    /// Ends every runner's supervisor before the runtime it drives goes.
    fn drop(&mut self) {
        let slots: Vec<_> = lock(&self.targets).values().cloned().collect();
        for slot in slots {
            if let Some(supervisor) = slot.runner().and_then(|session| session.stop()) {
                let _ = supervisor.join();
            }
        }
    }
}

impl<H: Host> Core<H> {
    pub(crate) fn new(host: H) -> Result<Core<H>> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("ios-driver")
            .enable_all()
            .build()
            .map_err(|error| Error::Io {
                what: "starting the iOS driver's runtime".into(),
                reason: error.to_string(),
            })?;
        Ok(Core {
            targets: Mutex::new(HashMap::new()),
            host,
            identity: Mutex::new(None),
            runtime,
            limits: Limits::default(),
            mount_limits: MountLimits::default(),
            session_limits: SessionLimits::default(),
            camera: camera::Mode::from_env(),
        })
    }

    /// Frames from screenshots only, so that the tests never ask the host's
    /// camera permission.
    #[cfg(test)]
    pub(crate) fn without_camera(mut self) -> Core<H> {
        self.camera = camera::Mode::Screenshots;
        self
    }

    /// Shorter waits, for the tests.
    #[cfg(test)]
    pub(crate) fn with_limits(mut self, limits: Limits, mount_limits: MountLimits) -> Core<H> {
        self.limits = limits;
        self.mount_limits = mount_limits;
        self
    }

    /// Shorter waits of the runner's start, for the tests.
    #[cfg(test)]
    pub(crate) fn with_session_limits(mut self, limits: SessionLimits) -> Core<H> {
        self.session_limits = limits;
        self
    }

    /// The host's signing identity: the one kept, else checked, and kept
    /// when found.
    fn identity(&self) -> IdentityCheck {
        let mut kept = lock(&self.identity);
        if let Some(found) = kept.as_ref() {
            return found.clone();
        }
        let checked = self.host.identity();
        if checked.ok() {
            *kept = Some(checked.clone());
        }
        checked
    }

    /// Forgets the signing identity kept, so that the next use checks it.
    pub(crate) fn forget_identity(&self) {
        *lock(&self.identity) = None;
    }

    pub(crate) fn devices(&self) -> Result<Vec<DeviceInfo>> {
        self.runtime.block_on(async {
            let entries = device_entries(self.host.list().await?);
            let identity = self.identity();
            let mut devices = Vec::with_capacity(entries.len());
            for entry in &entries {
                let (values, probe) = self.host.probe(entry).await;
                devices.push(discovery::device_info(
                    &entry.udid,
                    &entry.connection,
                    &values,
                    probe,
                    &identity,
                ));
            }
            Ok(devices)
        })
    }

    pub(crate) fn require(&self, target: &str, need: Need) -> Result<DeviceInfo> {
        self.runtime.block_on(async {
            let entry = self.entry(target).await?;
            let (values, probe) = self.host.probe(&entry).await;
            let identity = self.identity();
            let info = discovery::device_info(target, &entry.connection, &values, probe, &identity);
            readiness::assess(info.ios_version.as_deref(), &info.probe, &identity, need).map_err(
                |readiness| Error::NotReady {
                    target: target.to_owned(),
                    readiness,
                },
            )?;
            Ok(info)
        })
    }

    /// Gets the device ready for its developer services: fails on what
    /// stands in the way, mounts the developer disk image when it is
    /// missing, then opens the tunnel and DVT's process control unless they
    /// are open.
    pub(crate) fn connect(&self, target: &str) -> Result<Connected> {
        self.runtime
            .block_on(self.connect_target(target))
            .map(|(_, connected)| connected)
    }

    async fn connect_target(&self, target: &str) -> Result<(Arc<Slot<H>>, Connected)> {
        let entry = match self.entry(target).await {
            // A phone the driver held that left usbmuxd's listing is
            // disconnected, not an identifier the driver does not know.
            Err(Error::NotFound { .. }) if lock(&self.targets).contains_key(target) => {
                return Err(Error::Disconnected {
                    target: target.to_owned(),
                    kind: Disconnect::Unplugged,
                    cause: "usbmuxd does not list it".into(),
                });
            }
            entry => entry?,
        };
        let identity = self.identity();
        let not_ready = |readiness| Error::NotReady {
            target: target.to_owned(),
            readiness,
        };
        let (values, probe) = self.host.probe(&entry).await;
        let mut device =
            discovery::device_info(target, &entry.connection, &values, probe, &identity);
        let assess = |device: &DeviceInfo| {
            readiness::assess(
                device.ios_version.as_deref(),
                &device.probe,
                &identity,
                Need::DiskImage,
            )
        };
        let disk_image = match assess(&device) {
            Ok(()) => MountReport {
                image: device
                    .probe
                    .disk_image
                    .clone()
                    .unwrap_or(DiskImage::NotMounted),
                attempts: Vec::new(),
            },
            Err(Readiness::DiskImageUnmounted) => {
                let mounter = self.host.mounter(&entry, &device);
                let report = image::ensure_mounted(&mounter, self.mount_limits, target)
                    .await
                    .map_err(|failure| Error::DiskImage {
                        target: target.to_owned(),
                        attempts: failure.attempts,
                        offline: failure.offline,
                    })?;
                let (values, probe) = self.host.probe(&entry).await;
                device =
                    discovery::device_info(target, &entry.connection, &values, probe, &identity);
                assess(&device).map_err(not_ready)?;
                report
            }
            Err(readiness) => return Err(not_ready(readiness)),
        };
        let slot = self.slot(&entry);
        let mut state = slot.state.lock().await;
        state.disk_image = Some(disk_image.clone());
        state.device = Some(device.clone());
        let opened = match state.tunnel.open().await {
            Ok(()) => state
                .channel(dvt::PROCESS_CONTROL, self.limits)
                .await
                .map(|_| ()),
            Err(error) => Err(error),
        };
        *lock(&slot.snapshot) = state.snapshot();
        opened?;
        let tunnel = state.tunnel.status().expect("an open tunnel");
        drop(state);
        Ok((
            slot,
            Connected {
                device,
                tunnel,
                disk_image,
            },
        ))
    }

    /// The state of `target`, connecting it first when the driver holds
    /// none for it, or holds one its device dropped from.
    async fn connected(&self, target: &str) -> Result<Arc<Slot<H>>> {
        let held = lock(&self.targets).get(target).cloned();
        match held {
            Some(slot) if !slot.stale.load(std::sync::atomic::Ordering::SeqCst) => Ok(slot),
            _ => Ok(self.connect_target(target).await?.0),
        }
    }

    pub(crate) fn install(&self, target: &str, app: &Path) -> Result<Installed> {
        let bundle = bundle::inspect(app).map_err(|reason| Error::InvalidBundle {
            path: app.display().to_string(),
            reason,
        })?;
        self.contained(target, async {
            let slot = self.connected(target).await?;
            let state = slot.state.lock().await;
            let started = Instant::now();
            state
                .link
                .install(app)
                .await
                .map_err(|reason| Error::InstallFailed {
                    bundle_id: bundle.bundle_id.clone(),
                    reason,
                })?;
            Ok(Installed {
                bundle_id: bundle.bundle_id,
                elapsed: started.elapsed(),
            })
        })
    }

    pub(crate) fn launch(
        &self,
        target: &str,
        bundle_id: &str,
        options: &LaunchOptions,
    ) -> Result<Launched> {
        self.contained(target, async {
            let started = Instant::now();
            let slot = self.connected(target).await?;
            let mut state = slot.state.lock().await;
            // The lock first (design D19): on a locked phone DVT refuses with
            // an error it does not explain, and CoreDevice's app service
            // refused at some moments and launched behind the lock screen at
            // others (S9), so a launch is not tried.
            match state.link.password_protected().await {
                Ok(false) => {}
                Ok(true) => {
                    return Err(Error::NotReady {
                        target: target.to_owned(),
                        readiness: Readiness::Locked,
                    });
                }
                Err(cause) => {
                    return Err(Error::Disconnected {
                        kind: Disconnect::Lost,
                        target: target.to_owned(),
                        cause: format!("reading lockdown's PasswordProtected: {cause}"),
                    });
                }
            }
            // A running instance is ended first, as terminate ends it,
            // rather than with DVT's KillExisting: an app relaunched that way
            // kept a black window on iOS 26.6.2 (S11, and the SwiftUI
            // fixture in task 3.8), where one launched after its end drew.
            if options.terminate_running {
                state.terminate(bundle_id, self.limits).await?;
            }
            let fresh = LaunchOptions {
                terminate_running: false,
                ..options.clone()
            };
            let reply = state
                .call(
                    dvt::PROCESS_CONTROL,
                    dvt::launch(bundle_id, &fresh),
                    false,
                    self.limits,
                )
                .await;
            *lock(&slot.snapshot) = state.snapshot();
            match dvt::launched_pid(&reply?) {
                Ok(pid) => Ok(Launched {
                    pid,
                    elapsed: started.elapsed(),
                }),
                // DVT's refusal does not say whether the app is installed;
                // the installation proxy does.
                Err(reason) => match state.link.installed(bundle_id).await {
                    Ok(false) => Err(Error::AppNotInstalled {
                        target: target.to_owned(),
                        bundle_id: bundle_id.to_owned(),
                    }),
                    _ => Err(Error::LaunchFailed {
                        bundle_id: bundle_id.to_owned(),
                        reason,
                    }),
                },
            }
        })
    }

    pub(crate) fn terminate(&self, target: &str, bundle_id: &str) -> Result<Terminated> {
        self.contained(target, async {
            let started = Instant::now();
            let slot = self.connected(target).await?;
            let mut state = slot.state.lock().await;
            let pids = state.terminate(bundle_id, self.limits).await;
            *lock(&slot.snapshot) = state.snapshot();
            Ok(Terminated {
                pids: pids?,
                elapsed: started.elapsed(),
            })
        })
    }

    pub(crate) fn running(&self, target: &str, bundle_id: &str) -> Result<Option<u32>> {
        self.contained(target, async {
            let slot = self.connected(target).await?;
            let mut state = slot.state.lock().await;
            let pids = state.pids(bundle_id, self.limits).await;
            *lock(&slot.snapshot) = state.snapshot();
            Ok(pids?.first().copied())
        })
    }

    /// Starts the runner's session on `target` (design D20): connects the
    /// device, checks it is unlocked with a signing identity on the host,
    /// starts the runner and hands it to a supervisor. A session that
    /// serves, or is on its way to, is kept.
    pub(crate) fn attach(&self, target: &str, options: &AttachOptions) -> Result<Attached> {
        self.contained(target, async {
            let started = Instant::now();
            let (slot, connected) = self.connect_target(target).await?;
            let identity = self.identity();
            let device = &connected.device;
            readiness::assess(
                device.ios_version.as_deref(),
                &device.probe,
                &identity,
                Need::Session,
            )
            .map_err(|readiness| Error::NotReady {
                target: target.to_owned(),
                readiness,
            })?;
            if let Some(session) = slot.runner()
                && session.serving()
            {
                return Ok(Attached {
                    runner: session.status(),
                    elapsed: started.elapsed(),
                });
            }
            let session = RunnerSession::new(target, options);
            *lock(&slot.runner) = Some(Arc::clone(&session));
            let deadline = started + options.timeout;
            let live = {
                let mut state = slot.state.lock().await;
                let live = runner::start(
                    &mut state,
                    &session,
                    self.session_limits,
                    self.limits,
                    deadline,
                )
                .await;
                *lock(&slot.snapshot) = state.snapshot();
                live
            };
            match live {
                Ok(live) => {
                    session.ready(&live);
                    let handle = self.runtime.handle().clone();
                    let (watched, supervised) = (Arc::downgrade(&slot), Arc::clone(&session));
                    let (session_limits, limits) = (self.session_limits, self.limits);
                    let supervisor = std::thread::Builder::new()
                        .name("ios-runner".into())
                        .spawn(move || {
                            handle.block_on(runner::supervise(
                                watched,
                                supervised,
                                live,
                                session_limits,
                                limits,
                            ));
                        })
                        .map_err(|error| Error::Io {
                            what: "starting the runner's supervisor".into(),
                            reason: error.to_string(),
                        })?;
                    session.set_supervisor(supervisor);
                    Ok(Attached {
                        runner: session.status(),
                        elapsed: started.elapsed(),
                    })
                }
                Err(error) => {
                    session.fail(&error);
                    Err(error)
                }
            }
        })
    }

    /// Sends `call` to the runner of `target`, within `timeout`.
    pub(crate) fn call(&self, target: &str, call: Call, timeout: Duration) -> Result<Reply> {
        let session = lock(&self.targets)
            .get(target)
            .and_then(|slot| slot.runner())
            .ok_or_else(|| Error::NotAttached {
                target: target.to_owned(),
            })?;
        self.contained(target, runner::call(&session, call, timeout))
    }

    /// Ends the runner's session on `target`.
    pub(crate) fn release(&self, target: &str) -> Result<Released> {
        let started = Instant::now();
        let not_attached = || Error::NotAttached {
            target: target.to_owned(),
        };
        let slot = lock(&self.targets)
            .get(target)
            .cloned()
            .ok_or_else(not_attached)?;
        let session = lock(&slot.runner).take().ok_or_else(not_attached)?;
        if let Some(supervisor) = session.stop() {
            let _ = supervisor.join();
        }
        self.runtime.block_on(async {
            let ended = runner::stop(&slot, &session, self.limits).await?;
            Ok(Released {
                ended,
                elapsed: started.elapsed(),
            })
        })
    }

    /// What the driver holds for `target`; nothing for a device it has not
    /// connected to. It reads a snapshot, so it answers while a command on
    /// the target runs.
    pub(crate) fn status(&self, target: &str) -> Result<TargetStatus> {
        let slot = lock(&self.targets).get(target).cloned();
        Ok(slot.map_or_else(TargetStatus::default, |slot| {
            let mut status = lock(&slot.snapshot).clone();
            status.runner = slot.runner().map(|session| session.status());
            status
        }))
    }

    /// Closes what the driver opened for `target`, the runner's session
    /// with its supervisor included; the runner process is left to the next
    /// attach, which ends it first.
    pub(crate) fn reset_target(&self, target: &str) -> Result<()> {
        let Some(slot) = lock(&self.targets).remove(target) else {
            return Ok(());
        };
        if let Some(supervisor) = lock(&slot.runner).take().and_then(|session| session.stop()) {
            let _ = supervisor.join();
        }
        self.runtime.block_on(async {
            let mut state = slot.state.lock().await;
            state.close_connections();
            state.tunnel.close().await;
        });
        Ok(())
    }

    /// Subscribes to `target`'s frames: screenshots polled on DVT and
    /// CoreDevice, each poller opening its connection again through the
    /// target's tunnel when its captures fail.
    pub(crate) fn frames(&self, target: &str, options: &FrameOptions) -> Result<FrameStream> {
        self.contained(target, async {
            let slot = self.connected(target).await?;
            let reopen = capture::reopener(
                Arc::downgrade(&slot),
                self.runtime.handle().clone(),
                self.limits,
            );
            let mut state = slot.state.lock().await;
            let stream = state
                .frames(
                    options,
                    self.camera,
                    self.limits,
                    self.runtime.handle(),
                    reopen,
                )
                .await;
            *lock(&slot.snapshot) = state.snapshot();
            stream
        })
    }

    /// `target`'s screen now.
    pub(crate) fn screenshot(
        &self,
        target: &str,
        options: &ScreenshotOptions,
    ) -> Result<Screenshot> {
        self.runtime.block_on(async {
            let slot = self.connected(target).await?;
            let mut state = slot.state.lock().await;
            let shot = state.screenshot(options, self.limits).await;
            *lock(&slot.snapshot) = state.snapshot();
            shot
        })
    }

    /// `target`'s screen, read from lockdown once per connection.
    pub(crate) fn screen(&self, target: &str) -> Result<Screen> {
        self.contained(target, async {
            let slot = self.connected(target).await?;
            let mut state = slot.state.lock().await;
            state.screen().await
        })
    }

    /// Which frame path serves `target`, and why the others do not.
    pub(crate) fn frame_paths(&self, target: &str) -> Result<Vec<FramePathStatus>> {
        self.contained(target, async {
            let slot = self.connected(target).await?;
            let mut state = slot.state.lock().await;
            state.frame_paths(self.limits).await
        })
    }

    /// Delivers `gesture` to `target`: through `dtuhidd` where the device's
    /// iOS takes its reports without a display stream, through the runner's
    /// synthesis otherwise when a runner is attached, or the one way the
    /// attached session asks for.
    pub(crate) fn input(&self, target: &str, gesture: Gesture) -> Result<Dispatch> {
        self.contained(target, async {
            let requested = Instant::now();
            let slot = self.connected(target).await?;
            let mut state = slot.state.lock().await;
            // Input on a locked phone would reach the lock screen: the lock
            // is read first, one value on the session kept for it.
            match state.link.password_protected().await {
                Ok(false) => {}
                Ok(true) => {
                    return Err(Error::Disconnected {
                        target: target.to_owned(),
                        kind: Disconnect::Locked,
                        cause: "lockdown's PasswordProtected reads true".into(),
                    });
                }
                Err(cause) => {
                    return Err(Error::Disconnected {
                        target: target.to_owned(),
                        kind: Disconnect::Lost,
                        cause: format!("reading lockdown's PasswordProtected: {cause}"),
                    });
                }
            }
            let screen = state.screen().await?;
            let session = slot.runner();
            let choice = session
                .as_ref()
                .map_or(InputChoice::Auto, |session| session.options.input);
            // Why the runner synthesizes the gesture, when it does.
            let synthesized = synthesis_reason(
                choice,
                compat::hid_input(state.ios_version()),
                &gesture,
                session.is_some(),
            )
            .map_err(|reason| Error::InputUnavailable {
                target: target.to_owned(),
                reason,
            })?;
            if let Some(reason) = synthesized {
                drop(state);
                let Some(session) = session else {
                    return Err(Error::InputUnavailable {
                        target: target.to_owned(),
                        reason,
                    });
                };
                return synthesize(&session, &gesture, &screen, requested).await;
            }
            let input = gesture.hid(&screen)?;
            let dispatched = state.send_hid(&input, requested).await;
            *lock(&slot.snapshot) = state.snapshot();
            dispatched
        })
    }

    /// Runs `command` for `target` on the driver's runtime and contains a
    /// disconnect it fails with.
    fn contained<T>(&self, target: &str, command: impl Future<Output = Result<T>>) -> Result<T> {
        self.runtime.block_on(async {
            let result = command.await;
            self.contain(target, result).await
        })
    }

    /// Contains a failure of `target` (spec `ios-device-driver`, "Failure
    /// containment"): a disconnect is told apart as unplugged, locked,
    /// rebooted or lost, and unless the phone is only locked, what the
    /// driver held open for it is closed, so that the next attach starts
    /// over. No other target is touched.
    async fn contain<T>(&self, target: &str, result: Result<T>) -> Result<T> {
        let Err(Error::Disconnected { cause, .. }) = result else {
            return result;
        };
        let kind = self.diagnose(target).await;
        let error = Error::Disconnected {
            target: target.to_owned(),
            kind,
            cause,
        };
        if kind != Disconnect::Locked {
            self.drop_connections(target, &error).await;
        }
        Err(error)
    }

    /// Marks `target`'s slot as one its device dropped from.
    fn mark_stale(&self, target: &str) {
        if let Some(slot) = lock(&self.targets).get(target) {
            slot.stale.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Why `target` dropped: gone from usbmuxd's listing; back without the
    /// disk image, or refusing lockdown until its first unlock, as after a
    /// restart; locked; or lost while it stays ready. One probe, about
    /// 50 ms, on failure paths only.
    async fn diagnose(&self, target: &str) -> Disconnect {
        let Ok(entry) = self.entry(target).await else {
            return Disconnect::Unplugged;
        };
        let (_, probe) = self.host.probe(&entry).await;
        match (&probe.trust, &probe.disk_image, probe.password_protected) {
            (Trust::Unreachable(reason), _, _) if reason.contains("locked") => Disconnect::Rebooted,
            (_, Some(DiskImage::NotMounted), _) => Disconnect::Rebooted,
            (_, _, Some(true)) => Disconnect::Locked,
            _ => Disconnect::Lost,
        }
    }

    /// [`Core::diagnose`] from a thread outside the runtime, for the tests.
    #[cfg(test)]
    pub(crate) fn runtime_block_on_diagnose(&self, target: &str) -> Option<Disconnect> {
        Some(self.runtime.block_on(self.diagnose(target)))
    }

    /// Closes what the driver holds open for `target` after it dropped: its
    /// runner's session fails with `error` and its supervisor ends, and its
    /// tunnel, DVT's channels and `dtuhidd`'s connections close.
    async fn drop_connections(&self, target: &str, error: &Error) {
        let Some(slot) = lock(&self.targets).get(target).cloned() else {
            return;
        };
        if let Some(session) = slot.runner() {
            session.fail(error);
            // The supervisor ends at the signal on its own thread; it is
            // not waited for here, inside the runtime.
            drop(session.stop());
        }
        let mut state = slot.state.lock().await;
        state.close_connections();
        state.tunnel.close().await;
        *lock(&slot.snapshot) = state.snapshot();
        drop(state);
        self.mark_stale(target);
    }

    /// The state the driver keeps for the device of `entry`, made on first
    /// use, and made anew when usbmuxd lists the device under another
    /// number than the slot was made for: it was replugged, and what the old
    /// slot reaches answers "bad device". The old slot's runner session ends.
    fn slot(&self, entry: &MuxEntry) -> Arc<Slot<H>> {
        let mut targets = lock(&self.targets);
        if let Some(held) = targets.get(&entry.udid) {
            if held.device_id == entry.device_id {
                held.stale.store(false, std::sync::atomic::Ordering::SeqCst);
                return Arc::clone(held);
            }
            if let Some(session) = held.runner() {
                // The supervisor ends at the signal on its own thread.
                drop(session.stop());
            }
            targets.remove(&entry.udid);
        }
        let slot = targets.entry(entry.udid.clone()).or_insert_with(|| {
            Arc::new(Slot {
                state: tokio::sync::Mutex::new(Target {
                    target: entry.udid.clone(),
                    connection: entry.connection.clone(),
                    tunnel: Tunnel::new(&entry.udid, self.host.opener(entry), self.limits),
                    link: self.host.link(entry),
                    test_manager: self.host.test_manager(entry),
                    device: None,
                    screen: None,
                    hid: HidClients::default(),
                    disk_image: None,
                    channels: BTreeMap::new(),
                    screenshots: Capture::Dvt,
                    screen_capture: None,
                }),
                snapshot: Mutex::new(TargetStatus::default()),
                runner: Mutex::new(None),
                device_id: entry.device_id,
                stale: std::sync::atomic::AtomicBool::new(false),
            })
        });
        Arc::clone(slot)
    }

    /// The entry, USB or else Wi-Fi, of the device whose identifier is
    /// `target`.
    async fn entry(&self, target: &str) -> Result<MuxEntry> {
        device_entries(self.host.list().await?)
            .into_iter()
            .find(|entry| entry.udid == target)
            .ok_or_else(|| Error::NotFound {
                target: target.to_owned(),
            })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use plist::{Dictionary, Value};

    use super::*;
    use crate::discovery::tests::{identity, recorded_images, recorded_values};
    use crate::discovery::{DEVELOPER_MODE_KEY, LOCK_KEY, probe as probe_from};
    use crate::identity::IdentityCheck;
    use crate::macos::dvt::{IS_RUNNING_PID, LAUNCH, PROCESS_CONTROL, SEND_SIGNAL};
    use crate::macos::fake::{Arg, FakeDevice, FakeLink, FakeMounter, FakeOpener};
    use crate::macos::fake_runner::FakeTestManager;
    use crate::model::{DiskImage, MountPath, Probe, Trust};
    use crate::readiness::Readiness;
    use crate::services;

    pub(crate) const PHONE: &str = "placeholder-udid-phone";

    /// What the fake host's image mounter lists.
    #[derive(Clone)]
    pub(crate) enum Images {
        /// What the probe's image mounter answered, or `None` when it was
        /// not asked.
        Fixed(Option<std::result::Result<Vec<Value>, String>>),
        /// What the fake mounter has mounted so far.
        Mounter,
    }

    /// A host that answers with recorded values instead of usbmuxd and
    /// lockdown, and whose phone is a fake device behind a fake tunnel.
    pub(crate) struct FakeHost {
        pub(crate) listing: std::result::Result<Vec<MuxEntry>, String>,
        pub(crate) values: Dictionary,
        pub(crate) trust: Trust,
        pub(crate) images: Images,
        pub(crate) identity: IdentityCheck,
        /// What the next identity checks answer, first first, before
        /// `identity`.
        pub(crate) identities: Mutex<std::collections::VecDeque<IdentityCheck>>,
        /// How many times the identity was checked.
        pub(crate) identity_checks: std::sync::atomic::AtomicU32,
        pub(crate) device: Arc<FakeDevice>,
        pub(crate) mounter: FakeMounter,
        pub(crate) probed: Mutex<Vec<MuxEntry>>,
        pub(crate) test_manager: FakeTestManager,
        /// More phones on the same host, ready, each with its own device.
        pub(crate) others: Vec<Other>,
    }

    /// Another phone of a fake host.
    pub(crate) struct Other {
        pub(crate) udid: String,
        pub(crate) device: Arc<FakeDevice>,
        pub(crate) test_manager: FakeTestManager,
    }

    impl Other {
        pub(crate) fn new(udid: &str) -> Other {
            let device = FakeDevice::recorded();
            Other {
                udid: udid.to_owned(),
                test_manager: FakeTestManager::new(&device),
                device,
            }
        }
    }

    impl FakeHost {
        /// The recorded phone, ready, listed on the network and on USB as
        /// Wi-Fi sync lists it.
        pub(crate) fn ready() -> FakeHost {
            let device = FakeDevice::recorded();
            FakeHost {
                test_manager: FakeTestManager::new(&device),
                listing: Ok(vec![
                    MuxEntry {
                        udid: PHONE.into(),
                        device_id: 2,
                        connection: Connection::Network,
                    },
                    MuxEntry {
                        udid: PHONE.into(),
                        device_id: 1,
                        connection: Connection::Usb,
                    },
                ]),
                values: recorded_values(),
                trust: Trust::Trusted,
                images: Images::Fixed(Some(Ok(recorded_images()))),
                identity: identity(),
                identities: Mutex::new(std::collections::VecDeque::new()),
                identity_checks: std::sync::atomic::AtomicU32::new(0),
                device,
                mounter: FakeMounter::new(true, Err("not called".into()), Err("not called".into())),
                probed: Mutex::new(Vec::new()),
                others: Vec::new(),
            }
        }

        /// The recorded phone, ready, listed on the network only, as with
        /// the cable out and Wi-Fi sync on.
        pub(crate) fn wifi_only() -> FakeHost {
            let mut host = FakeHost::ready();
            // The fake device serves the number it was plugged in under.
            host.listing = Ok(vec![MuxEntry {
                udid: PHONE.into(),
                device_id: host.device.usb_id(),
                connection: Connection::Network,
            }]);
            host
        }

        /// The device of `udid`: the phone's or another's.
        pub(crate) fn device_of(&self, udid: &str) -> &Arc<FakeDevice> {
            self.others
                .iter()
                .find(|other| other.udid == udid)
                .map_or(&self.device, |other| &other.device)
        }

        /// Restarts the phone: it leaves the listing and comes back locked,
        /// without the developer disk image or the runner's process.
        pub(crate) fn reboot(&self) {
            self.device.unplug();
            self.device.kill_runner();
            self.mounter.unmount();
            self.device.set_locked(true);
            self.device.plug_in();
        }

        /// The recorded phone with `values` changed, `trust` and `images`.
        pub(crate) fn with(
            changes: &[(&str, Value)],
            trust: Trust,
            images: Option<std::result::Result<Vec<Value>, String>>,
        ) -> FakeHost {
            let mut values = recorded_values();
            for (key, value) in changes {
                values.insert((*key).to_owned(), value.clone());
            }
            FakeHost {
                values,
                trust,
                images: Images::Fixed(images),
                ..FakeHost::ready()
            }
        }

        /// The recorded phone as `device`, its test manager starting the
        /// runners of `device`.
        pub(crate) fn with_device(device: Arc<FakeDevice>) -> FakeHost {
            FakeHost {
                test_manager: FakeTestManager::new(&device),
                device,
                ..FakeHost::ready()
            }
        }

        /// The recorded phone without the disk image, which `mounter`
        /// mounts as it says.
        pub(crate) fn unmounted(mounter: FakeMounter) -> FakeHost {
            FakeHost {
                images: Images::Mounter,
                mounter,
                ..FakeHost::ready()
            }
        }
    }

    impl Host for FakeHost {
        type Opener = FakeOpener;
        type Mounter = FakeMounter;
        type Link = FakeLink;
        type TestManager = FakeTestManager;

        async fn list(&self) -> Result<Vec<MuxEntry>> {
            let mut listing = self
                .listing
                .clone()
                .map_err(|reason| Error::Usbmuxd { reason })?;
            // A phone that is away leaves the listing, and comes back under
            // a new number.
            listing.retain(|entry| entry.udid != PHONE || !self.device.gone());
            for entry in &mut listing {
                if entry.udid == PHONE && entry.connection == Connection::Usb {
                    entry.device_id = self.device.usb_id();
                }
            }
            for other in &self.others {
                if !other.device.gone() {
                    listing.push(MuxEntry {
                        udid: other.udid.clone(),
                        device_id: other.device.usb_id(),
                        connection: Connection::Usb,
                    });
                }
            }
            Ok(listing)
        }

        async fn probe(&self, entry: &MuxEntry) -> (Dictionary, Probe) {
            self.probed.lock().expect("probed").push(entry.clone());
            if let Some(other) = self.others.iter().find(|other| other.udid == entry.udid) {
                let mut values = recorded_values();
                values.insert(LOCK_KEY.into(), Value::Boolean(other.device.locked()));
                let probe = probe_from(&values, Trust::Trusted, Some(Ok(recorded_images())));
                return (values, probe);
            }
            if entry.udid != PHONE {
                return (
                    Dictionary::new(),
                    Probe::untrusted(Trust::Unreachable("unknown".into())),
                );
            }
            let images = match &self.images {
                Images::Fixed(images) => images.clone(),
                Images::Mounter => Some(Ok(self.mounter.listing())),
            };
            // The lock as the device has it now, when it was locked since.
            let mut values = self.values.clone();
            if self.device.locked() {
                values.insert(LOCK_KEY.into(), Value::Boolean(true));
            }
            let probe = probe_from(&values, self.trust.clone(), images);
            (values, probe)
        }

        fn identity(&self) -> IdentityCheck {
            self.identity_checks
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.identities
                .lock()
                .expect("identities")
                .pop_front()
                .unwrap_or_else(|| self.identity.clone())
        }

        fn opener(&self, entry: &MuxEntry) -> FakeOpener {
            FakeOpener::for_entry(self.device_of(&entry.udid), entry.device_id)
        }

        fn mounter(&self, _entry: &MuxEntry, _device: &DeviceInfo) -> FakeMounter {
            self.mounter.clone()
        }

        fn link(&self, entry: &MuxEntry) -> FakeLink {
            FakeLink::for_entry(self.device_of(&entry.udid), entry.device_id)
        }

        fn test_manager(&self, entry: &MuxEntry) -> FakeTestManager {
            self.others
                .iter()
                .find(|other| other.udid == entry.udid)
                .map_or(&self.test_manager, |other| &other.test_manager)
                .for_entry(entry.device_id)
        }
    }

    pub(crate) const SHORT: Limits = Limits {
        open: Duration::from_millis(500),
        connect: Duration::from_millis(500),
        reply: Duration::from_millis(500),
    };

    pub(crate) const SHORT_MOUNTS: MountLimits = MountLimits {
        idevice: Duration::from_millis(200),
        devicectl: Duration::from_millis(200),
    };

    pub(crate) const SHORT_SESSION: SessionLimits = SessionLimits {
        poll: Duration::from_millis(5),
        hello: Duration::from_millis(500),
        approval_grace: Duration::from_millis(100),
        retry_pause: Duration::from_millis(10),
        stall_silence: runner::STALL_SILENCE,
    };

    pub(crate) fn core(host: FakeHost) -> Core<FakeHost> {
        Core::new(host)
            .expect("the runtime starts")
            .with_limits(SHORT, SHORT_MOUNTS)
            .with_session_limits(SHORT_SESSION)
            .without_camera()
    }

    #[test]
    fn home_goes_through_an_attached_runner_and_other_input_through_dtuhidd() {
        let home = Gesture::Button(Button::Home);
        let lock = Gesture::Button(Button::Lock);
        let reason = |choice, gesture, runner| synthesis_reason(choice, Ok(()), gesture, runner);
        assert!(reason(InputChoice::Auto, &home, true).unwrap().is_some());
        assert_eq!(reason(InputChoice::Auto, &home, false), Ok(None));
        assert_eq!(reason(InputChoice::Auto, &lock, true), Ok(None));
        let only = InputChoice::Only(InputPath::Hid);
        assert_eq!(reason(only, &home, true), Ok(None));
        let refused = || Err("no reports".to_owned());
        assert!(synthesis_reason(only, refused(), &home, true).is_err());
        assert_eq!(
            synthesis_reason(InputChoice::Auto, refused(), &lock, true),
            Ok(Some("no reports".to_owned()))
        );
    }

    #[test]
    fn a_ready_phone_is_listed_once_with_its_identifier_name_model_and_version() {
        let core = core(FakeHost::ready());
        let devices = core.devices().expect("devices");
        assert_eq!(devices.len(), 1, "{devices:?}");
        let phone = &devices[0];
        assert_eq!(phone.udid, PHONE);
        assert_eq!(phone.name.as_deref(), Some("placeholder-iphone"));
        assert_eq!(phone.model.as_deref(), Some("iPhone14,6"));
        assert_eq!(phone.ios_version.as_deref(), Some("26.6.2"));
        assert_eq!(phone.readiness, Readiness::Ready);
        let probed = core.host.probed.lock().expect("probed").clone();
        assert_eq!(probed.len(), 1, "probed once: {probed:?}");
        assert_eq!(
            probed[0].connection,
            Connection::Usb,
            "through its USB entry"
        );
        assert_eq!(probed[0].device_id, 1);
        assert_eq!(phone.connection, Connection::Usb);
    }

    #[test]
    fn a_phone_listed_on_the_network_only_is_listed_probed_and_connected_over_wifi() {
        let core = core(FakeHost::wifi_only());
        let devices = core.devices().expect("devices");
        assert_eq!(devices.len(), 1, "{devices:?}");
        assert_eq!(devices[0].connection, Connection::Network);
        assert_eq!(devices[0].connection.transport(), "wifi");
        assert_eq!(devices[0].readiness, Readiness::Ready);
        let probed = core.host.probed.lock().expect("probed").clone();
        assert_eq!(probed[0].connection, Connection::Network);
        // Lockdown, the tunnel and the services need no runner.
        core.require(PHONE, Need::Session).expect("ready");
        let connected = core.connect(PHONE).expect("the tunnel opens over Wi-Fi");
        assert_eq!(connected.device.connection, Connection::Network);
    }

    /// Each unready phone, with the code a command on it fails with.
    fn unready() -> Vec<(FakeHost, &'static str)> {
        vec![
            (FakeHost::with(&[], Trust::NotPaired, None), "not_trusted"),
            (FakeHost::with(&[], Trust::Refused, None), "not_trusted"),
            (
                FakeHost::with(
                    &[(DEVELOPER_MODE_KEY, Value::Boolean(false))],
                    Trust::Trusted,
                    None,
                ),
                "developer_mode_off",
            ),
            (
                FakeHost::with(&[], Trust::Trusted, Some(Ok(Vec::new()))),
                "disk_image_unmounted",
            ),
            (
                FakeHost::with(
                    &[(LOCK_KEY, Value::Boolean(true))],
                    Trust::Trusted,
                    Some(Ok(recorded_images())),
                ),
                "device_locked",
            ),
            (
                FakeHost {
                    identity: IdentityCheck::NoTeam,
                    ..FakeHost::ready()
                },
                "no_signing_identity",
            ),
            (
                FakeHost::with(
                    &[("ProductVersion", Value::String("16.7.10".into()))],
                    Trust::Trusted,
                    Some(Ok(recorded_images())),
                ),
                "unsupported_ios",
            ),
        ]
    }

    #[test]
    fn an_unready_phone_is_listed_in_its_state_with_the_step_to_take() {
        for (host, code) in unready() {
            let devices = core(host).devices().expect("devices");
            assert_eq!(devices.len(), 1, "{code}");
            let state = &devices[0].readiness;
            assert_eq!(state.code(), code);
            assert!(!state.message().is_empty(), "{code}");
        }
    }

    #[test]
    fn a_command_on_an_unready_phone_fails_with_a_code_naming_the_state() {
        for (host, code) in unready() {
            let error = core(host).require(PHONE, Need::Session).expect_err(code);
            assert_eq!(error.code(), code, "{error}");
            assert!(error.to_string().contains(PHONE), "{error}");
        }
        let ready = core(FakeHost::ready())
            .require(PHONE, Need::Session)
            .expect("a ready phone");
        assert_eq!(ready.readiness, Readiness::Ready);
    }

    /// Physical-ios, task 9.2 (design D26): the host's signing identity is
    /// checked once per driver: a listing checks it, and the attach and the
    /// commands after it take the identity kept, until `forget_identity`,
    /// which a `devices` request asks for, makes the next listing check it
    /// again. A check that failed is not kept: the next use checks again.
    /// Each check ran `security` twice on the request's path, 162.7 ms at
    /// p50 for a listing with the SE.
    #[test]
    fn the_signing_identity_is_checked_once_and_again_after_a_failure_or_when_forgotten() {
        let host = FakeHost::ready();
        host.device.install_runner("0.1.0");
        host.identities
            .lock()
            .expect("identities")
            .push_back(IdentityCheck::Unreadable(
                "security find-identity -v -p codesigning did not finish within 5s and was ended"
                    .into(),
            ));
        let core = core(host);
        let checks = |core: &Core<FakeHost>| {
            core.host
                .identity_checks
                .load(std::sync::atomic::Ordering::SeqCst)
        };
        let failed = core.devices().expect("devices");
        assert_eq!(failed[0].readiness.code(), "no_signing_identity");
        assert!(
            failed[0].readiness.message().contains("within 5s"),
            "{}",
            failed[0].readiness.message()
        );
        assert_eq!(checks(&core), 1);
        let listed = core.devices().expect("devices");
        assert_eq!(listed[0].readiness, Readiness::Ready);
        assert_eq!(checks(&core), 2, "a failed check is not kept");
        core.require(PHONE, Need::Session).expect("ready");
        let options = AttachOptions {
            runner: crate::model::RunnerSpec::new("0.1.0"),
            target_app: None,
            timeout: Duration::from_secs(5),
            input: InputChoice::Auto,
        };
        core.attach(PHONE, &options).expect("attaches");
        core.devices().expect("devices");
        assert_eq!(checks(&core), 2, "the identity found is kept");
        core.forget_identity();
        core.devices().expect("devices");
        assert_eq!(checks(&core), 3, "checked again once forgotten");
        core.release(PHONE).expect("releases");
    }

    #[test]
    fn a_command_needs_only_what_its_operation_needs() {
        let locked = FakeHost::with(
            &[(LOCK_KEY, Value::Boolean(true))],
            Trust::Trusted,
            Some(Ok(recorded_images())),
        );
        let core = core(locked);
        let info = core
            .require(PHONE, Need::DiskImage)
            .expect("the tunnel's services need no unlock");
        assert_eq!(info.readiness, Readiness::Locked, "still listed as locked");
        assert_eq!(
            core.require(PHONE, Need::Unlocked)
                .expect_err("a launch needs it unlocked")
                .code(),
            "device_locked"
        );
    }

    #[test]
    fn an_identifier_no_device_has_is_not_found_and_names_are_not_identifiers() {
        let core = core(FakeHost::ready());
        for target in ["placeholder-udid-other", "placeholder-iphone", ""] {
            let error = core.require(target, Need::Trust).expect_err(target);
            assert_eq!(error.code(), "not_found", "{target}: {error}");
        }
    }

    /// Task 5.1: the screen is the device's pixels and scale as lockdown
    /// gives them, which put the runner's tree, in pixels, into points: 750
    /// by 1334 pixels at a scale of 2 on the SE, 375 by 667 points.
    #[test]
    fn the_screen_is_the_devices_pixels_and_scale_from_lockdown() {
        let core = core(FakeHost::ready());
        let screen = core.screen(PHONE).expect("the screen");
        assert_eq!(
            (screen.width, screen.height, screen.scale),
            (750, 1334, 2.0)
        );
        assert_eq!(screen.points(), (375.0, 667.0));
        let unknown = core
            .screen("placeholder-udid-other")
            .expect_err("no such device");
        assert_eq!(unknown.code(), "not_found", "{unknown}");
    }

    #[test]
    fn usbmuxd_that_cannot_be_asked_is_reported() {
        let host = FakeHost {
            listing: Err("connecting to /var/run/usbmuxd: no such file".into()),
            ..FakeHost::ready()
        };
        let error = core(host).devices().expect_err("no usbmuxd");
        assert_eq!(error.code(), "usbmuxd_unavailable");
        assert!(error.to_string().contains("no such file"), "{error}");
    }

    #[test]
    fn connecting_a_ready_phone_opens_the_tunnel_and_lists_its_services() {
        let core = core(FakeHost::ready());
        assert_eq!(core.status(PHONE).expect("status"), TargetStatus::default());
        let connected = core.connect(PHONE).expect("connects");
        assert_eq!(connected.device.udid, PHONE);
        assert!(connected.disk_image.attempts.is_empty(), "already mounted");
        assert!(matches!(
            connected.disk_image.image,
            DiskImage::Mounted { .. }
        ));
        assert_eq!(connected.tunnel.opens, 1);
        assert_eq!(connected.tunnel.services.len(), 82);
        assert!(connected.tunnel.missing.is_empty());
        let status = core.status(PHONE).expect("status");
        assert_eq!(status.tunnel.as_ref(), Some(&connected.tunnel));
        assert_eq!(status.disk_image.as_ref(), Some(&connected.disk_image));
        assert_eq!(
            status.services_open,
            vec![PROCESS_CONTROL],
            "DVT's process control is opened and kept"
        );
        let dvt = core.host.device.port(services::DVT).expect("DVT's port");
        assert_eq!(
            core.host.device.connections(),
            vec![core.host.device.rsd_port(), dvt]
        );
        let again = core.connect(PHONE).expect("connects again");
        assert_eq!(again.tunnel.opens, 1, "the tunnel is kept");
        assert_eq!(core.host.device.opens(), 1);
        assert_eq!(
            core.host.device.connections(),
            vec![core.host.device.rsd_port(), dvt],
            "and DVT's connection with it"
        );
    }

    #[test]
    fn connecting_a_locked_phone_opens_the_tunnel_since_its_services_need_no_unlock() {
        let core = core(FakeHost::with(
            &[(LOCK_KEY, Value::Boolean(true))],
            Trust::Trusted,
            Some(Ok(recorded_images())),
        ));
        let connected = core.connect(PHONE).expect("connects");
        assert_eq!(connected.device.readiness, Readiness::Locked);
        assert_eq!(connected.tunnel.opens, 1);
    }

    #[test]
    fn connecting_a_phone_that_is_not_ready_opens_nothing_and_names_its_state() {
        for (host, code) in [
            (FakeHost::with(&[], Trust::NotPaired, None), "not_trusted"),
            (
                FakeHost::with(
                    &[(DEVELOPER_MODE_KEY, Value::Boolean(false))],
                    Trust::Trusted,
                    None,
                ),
                "developer_mode_off",
            ),
        ] {
            let core = core(host);
            let error = core.connect(PHONE).expect_err(code);
            assert_eq!(error.code(), code, "{error}");
            assert_eq!(core.host.device.opens(), 0, "{code}: no tunnel");
            assert_eq!(
                core.host.mounter.calls(),
                Vec::<&str>::new(),
                "{code}: no mount"
            );
            assert_eq!(core.status(PHONE).expect("status"), TargetStatus::default());
        }
    }

    #[test]
    fn a_phone_without_the_disk_image_has_it_mounted_before_the_tunnel_opens() {
        let core = core(FakeHost::unmounted(FakeMounter::new(
            false,
            Ok(()),
            Err("not called".into()),
        )));
        let connected = core.connect(PHONE).expect("mounted and connected");
        assert_eq!(connected.disk_image.attempts.len(), 1);
        assert_eq!(connected.disk_image.attempts[0].path, MountPath::Idevice);
        assert!(matches!(
            connected.disk_image.image,
            DiskImage::Mounted { .. }
        ));
        assert_eq!(connected.device.readiness, Readiness::Ready);
        assert_eq!(connected.tunnel.opens, 1);
        assert_eq!(
            core.status(PHONE).expect("status").disk_image,
            Some(connected.disk_image)
        );
    }

    #[test]
    fn a_mount_that_fails_offline_fails_naming_the_signing_server_and_opens_nothing() {
        let core = core(FakeHost::unmounted(FakeMounter::new(
            false,
            Err("HTTP request failed: dns error".into()),
            Err("devicectl exited with 1: The Internet connection appears to be offline.".into()),
        )));
        let error = core.connect(PHONE).expect_err("not mounted");
        assert_eq!(error.code(), "disk_image_unmounted");
        assert!(error.to_string().contains("signing server"), "{error}");
        assert_eq!(core.host.device.opens(), 0);
    }

    #[test]
    fn missing_services_are_reported_with_the_tunnel() {
        let host = FakeHost::with_device(FakeDevice::without(&[
            services::HID_INDIGO,
            services::HID_UNIVERSAL,
        ]));
        let connected = core(host).connect(PHONE).expect("connects");
        assert_eq!(
            connected.tunnel.missing,
            vec![services::HID_INDIGO, services::HID_UNIVERSAL]
        );
    }

    #[test]
    fn reset_closes_the_tunnel_and_the_next_connect_opens_a_new_one() {
        let core = core(FakeHost::ready());
        core.connect(PHONE).expect("connects");
        core.reset_target(PHONE).expect("resets");
        assert_eq!(core.status(PHONE).expect("status"), TargetStatus::default());
        assert_eq!(core.host.device.closed(), 1);
        assert_eq!(core.host.device.connections().len(), 2, "RSD's and DVT's");
        let connected = core.connect(PHONE).expect("connects again");
        assert_eq!(connected.tunnel.opens, 1, "a new target's first tunnel");
        assert_eq!(core.host.device.opens(), 2);
        core.reset_target("placeholder-udid-other")
            .expect("resetting what was never opened does nothing");
    }

    #[test]
    fn connecting_an_unknown_identifier_is_not_found() {
        let error = core(FakeHost::ready())
            .connect("placeholder-udid-other")
            .expect_err("no such device");
        assert_eq!(error.code(), "not_found");
    }

    const SWIFTUI: &str = "dev.mobipilot.fixture.swiftui";

    /// A bundle laid out as a signed device build of the SwiftUI fixture,
    /// removed when dropped.
    struct App {
        root: std::path::PathBuf,
        path: std::path::PathBuf,
    }

    impl App {
        fn new(test: &str, platform: &str) -> App {
            let root =
                std::env::temp_dir().join(format!("ios-driver-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let path = root.join("FixtureSwiftUI.app");
            std::fs::create_dir_all(path.join("_CodeSignature")).expect("the bundle");
            let mut info = Dictionary::new();
            info.insert("CFBundleIdentifier".into(), Value::String(SWIFTUI.into()));
            info.insert(
                "CFBundleExecutable".into(),
                Value::String("FixtureSwiftUI".into()),
            );
            info.insert(
                "CFBundleSupportedPlatforms".into(),
                Value::Array(vec![Value::String(platform.into())]),
            );
            plist::to_file_binary(path.join("Info.plist"), &info).expect("Info.plist");
            std::fs::write(path.join("FixtureSwiftUI"), b"\xca\xfe").expect("the executable");
            std::fs::write(path.join("_CodeSignature/CodeResources"), b"<plist/>")
                .expect("the signature");
            std::fs::write(path.join("embedded.mobileprovision"), b"profile").expect("the profile");
            App { root, path }
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// The selectors DVT's process control took, in order.
    fn control_calls(device: &FakeDevice) -> Vec<String> {
        device
            .dvt_calls()
            .into_iter()
            .filter(|call| call.service == PROCESS_CONTROL)
            .map(|call| call.selector)
            .collect()
    }

    #[test]
    fn install_checks_the_bundle_uploads_it_and_reports_its_identifier_and_time() {
        let core = core(FakeHost::ready());
        let app = App::new("install", "iPhoneOS");
        let installed = core.install(PHONE, &app.path).expect("installs");
        assert_eq!(installed.bundle_id, SWIFTUI);
        assert_eq!(core.host.device.installs(), vec![app.path.clone()]);
        assert_eq!(core.running(PHONE, SWIFTUI).expect("running"), None);
    }

    #[test]
    fn a_bundle_a_device_does_not_take_is_refused_before_anything_is_asked_of_it() {
        let core = core(FakeHost::ready());
        let app = App::new("simulator-build", "iPhoneSimulator");
        let error = core
            .install(PHONE, &app.path)
            .expect_err("a Simulator build");
        assert_eq!(error.code(), "invalid_bundle", "{error}");
        assert!(error.to_string().contains("Simulator"), "{error}");
        assert!(core.host.device.installs().is_empty());
        assert_eq!(
            core.host.device.opens(),
            0,
            "nothing was asked of the device"
        );
    }

    #[test]
    fn an_install_the_installation_proxy_refuses_says_why() {
        let core = core(FakeHost::ready());
        core.host
            .device
            .fail_installs("ApplicationVerificationFailed: the profile does not list this device");
        let app = App::new("refused", "iPhoneOS");
        let error = core.install(PHONE, &app.path).expect_err("refused");
        assert_eq!(error.code(), "install_failed");
        assert!(
            error.to_string().contains("does not list this device"),
            "{error}"
        );
    }

    #[test]
    fn a_launch_reads_the_lock_then_launches_through_process_control_and_returns_the_pid() {
        let core = core(FakeHost::ready());
        core.host.device.install_app(SWIFTUI, "FixtureSwiftUI");
        let options = LaunchOptions::new()
            .env("FIXTURE_INITIAL_TAB", "Big")
            .terminating_running();
        let launched = core.launch(PHONE, SWIFTUI, &options).expect("launches");
        assert_eq!(core.host.device.lock_reads(), 1, "the lock is read first");
        assert_eq!(core.host.device.running(SWIFTUI), vec![launched.pid]);
        assert_eq!(control_calls(&core.host.device), vec![LAUNCH]);
        assert_eq!(
            core.running(PHONE, SWIFTUI).expect("running"),
            Some(launched.pid)
        );
        let again = core
            .launch(PHONE, SWIFTUI, &options)
            .expect("launches again");
        assert_eq!(core.host.device.lock_reads(), 2, "before every launch");
        assert_ne!(again.pid, launched.pid, "a new process");
        assert_eq!(core.host.device.running(SWIFTUI), vec![again.pid]);
    }

    #[test]
    fn a_relaunch_ends_the_running_instance_itself_rather_than_with_kill_existing() {
        // DVT's KillExisting relaunch left the app's window black on the
        // phone (S11, and the fixture in task 3.8's device check); a launch
        // after the instance ended drew.
        let core = core(FakeHost::ready());
        core.host.device.install_app(SWIFTUI, "FixtureSwiftUI");
        let options = LaunchOptions::new().terminating_running();
        let first = core.launch(PHONE, SWIFTUI, &options).expect("launches");
        let again = core.launch(PHONE, SWIFTUI, &options).expect("relaunches");
        let calls: Vec<_> = core
            .host
            .device
            .dvt_calls()
            .into_iter()
            .filter(|call| call.service == PROCESS_CONTROL)
            .collect();
        let selectors: Vec<&str> = calls.iter().map(|call| call.selector.as_str()).collect();
        assert_eq!(
            selectors,
            vec![LAUNCH, SEND_SIGNAL, LAUNCH],
            "the running instance is signalled before the second launch"
        );
        assert_eq!(
            calls[1].args.get(1),
            Some(&Arg::Archived(Value::Integer(i64::from(first.pid).into())))
        );
        for launch in [&calls[0], &calls[2]] {
            match launch.args.get(4) {
                Some(Arg::Archived(Value::Dictionary(launch_options))) => assert_eq!(
                    launch_options.get("KillExisting"),
                    Some(&Value::Boolean(false))
                ),
                other => panic!("the launch's options: {other:?}"),
            }
        }
        assert_eq!(core.host.device.running(SWIFTUI), vec![again.pid]);
    }

    #[test]
    fn a_launch_on_a_locked_phone_is_refused_without_being_tried() {
        let core = core(FakeHost::ready());
        core.host.device.install_app(SWIFTUI, "FixtureSwiftUI");
        core.host.device.set_locked(true);
        let error = core
            .launch(PHONE, SWIFTUI, &LaunchOptions::new())
            .expect_err("locked");
        assert_eq!(error.code(), "device_locked", "{error}");
        assert!(
            control_calls(&core.host.device).is_empty(),
            "DVT was not asked"
        );
        core.host.device.set_locked(false);
        core.launch(PHONE, SWIFTUI, &LaunchOptions::new())
            .expect("unlocked, it launches");
    }

    #[test]
    fn launching_an_app_that_is_not_installed_fails_as_not_installed() {
        let core = core(FakeHost::ready());
        let error = core
            .launch(
                PHONE,
                "dev.mobipilot.placeholder.missing",
                &LaunchOptions::new(),
            )
            .expect_err("not installed");
        assert_eq!(error.code(), "app_not_installed", "{error}");
        assert!(
            error
                .to_string()
                .contains("dev.mobipilot.placeholder.missing"),
            "{error}"
        );
    }

    #[test]
    fn a_refused_launch_of_an_installed_app_says_why() {
        let core = core(FakeHost::ready());
        core.host.device.install_app(SWIFTUI, "FixtureSwiftUI");
        core.host.device.refuse_launches();
        let error = core
            .launch(PHONE, SWIFTUI, &LaunchOptions::new())
            .expect_err("refused");
        assert_eq!(error.code(), "launch_failed", "{error}");
        assert!(
            error
                .to_string()
                .contains("FBSOpenApplicationServiceErrorDomain"),
            "{error}"
        );
    }

    #[test]
    fn terminate_signals_the_apps_process_and_returns_once_it_is_gone() {
        let core = core(FakeHost::ready());
        core.host.device.install_app(SWIFTUI, "FixtureSwiftUI");
        let launched = core
            .launch(PHONE, SWIFTUI, &LaunchOptions::new())
            .expect("launches");
        let terminated = core.terminate(PHONE, SWIFTUI).expect("terminates");
        // What terminate asked, before the checks below ask anything more.
        let calls = core.host.device.dvt_calls();
        assert_eq!(terminated.pids, vec![launched.pid]);
        assert!(core.host.device.running(SWIFTUI).is_empty());
        assert_eq!(core.running(PHONE, SWIFTUI).expect("running"), None);
        let signalled = calls
            .iter()
            .position(|call| call.selector == SEND_SIGNAL)
            .expect("a signal");
        let after: Vec<&str> = calls[signalled + 1..]
            .iter()
            .map(|call| call.selector.as_str())
            .collect();
        assert!(
            !after.is_empty() && after.iter().all(|selector| *selector == IS_RUNNING_PID),
            "the end is waited for pid by pid, not on the whole list: {after:?}"
        );
        let signal = calls[signalled].clone();
        assert_eq!(
            signal.args,
            vec![
                Arg::Archived(Value::Integer(9.into())),
                Arg::Archived(Value::Integer(i64::from(launched.pid).into())),
            ]
        );
    }

    #[test]
    fn terminating_an_app_that_is_not_running_signals_nothing() {
        let core = core(FakeHost::ready());
        core.host.device.install_app(SWIFTUI, "FixtureSwiftUI");
        let terminated = core.terminate(PHONE, SWIFTUI).expect("nothing to do");
        assert!(terminated.pids.is_empty());
        assert!(!control_calls(&core.host.device).contains(&SEND_SIGNAL.to_owned()));
    }

    #[test]
    fn a_call_after_the_tunnel_dropped_goes_through_a_new_tunnel() {
        let core = core(FakeHost::ready());
        core.host.device.install_app(SWIFTUI, "FixtureSwiftUI");
        let launched = core
            .launch(PHONE, SWIFTUI, &LaunchOptions::new())
            .expect("launches");
        core.host.device.drop_tunnel();
        assert_eq!(
            core.running(PHONE, SWIFTUI).expect("served again"),
            Some(launched.pid)
        );
        core.terminate(PHONE, SWIFTUI)
            .expect("process control is served again too");
        assert_eq!(core.host.device.opens(), 2);
        let status = core.status(PHONE).expect("status");
        assert_eq!(status.tunnel.map(|tunnel| tunnel.opens), Some(2));
    }

    #[test]
    fn a_launch_whose_dvt_never_answers_times_out() {
        let core = core(FakeHost::ready());
        core.host.device.install_app(SWIFTUI, "FixtureSwiftUI");
        core.connect(PHONE).expect("connects");
        core.host.device.silence_dvt();
        let error = core
            .launch(PHONE, SWIFTUI, &LaunchOptions::new())
            .expect_err("no reply");
        assert_eq!(error.code(), "timeout", "{error}");
    }

    #[test]
    fn a_command_on_a_phone_that_is_not_ready_fails_with_its_state() {
        let host = FakeHost::with(
            &[(DEVELOPER_MODE_KEY, Value::Boolean(false))],
            Trust::Trusted,
            None,
        );
        let core = core(host);
        let error = core
            .launch(PHONE, SWIFTUI, &LaunchOptions::new())
            .expect_err("developer mode is off");
        assert_eq!(error.code(), "developer_mode_off");
        let error = core.running(PHONE, SWIFTUI).expect_err("still off");
        assert_eq!(error.code(), "developer_mode_off");
    }
}
