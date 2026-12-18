//! The daemon process: startup and replacement of a daemon of another
//! version, the socket, one thread per connection, the idle exit and the
//! cleanup of the sidecar files.
//!
//! Startups serialize on a lock file. Under it a new daemon looks for one
//! already serving the socket: one of the same version stays and the new
//! one leaves; one of another version is asked to shut down (then sent
//! SIGTERM and SIGKILL if it does not) and replaced. The new daemon writes
//! its pid and version files before it binds the socket, so a client that
//! reaches the socket finds the version of the daemon behind it. A daemon
//! removes only files that are still its own when it exits, then the lock
//! file when no startup holds it, and the directory when that empties it.
//!
//! The accept loop waits on the listener and on a pipe of its own, so
//! stopping wakes it without the socket's path, which may be gone. A
//! stopping daemon accepts no more connections but keeps its socket while
//! it stops its targets, then removes the socket and its other files, and
//! only then answers the `shutdown` that stopped it: a client never meets
//! the targets or the socket of a daemon that has answered.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, PipeReader, PipeWriter, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::driver::{self, EmulatorController};
use crate::fake::Typing;
use crate::handlers;
use crate::paths::{self, Paths};
use crate::registry::{Registry, STOP_WAIT};
use crate::wire::{self, Command, Failure, Success, code};
use crate::worker::Outcome;

/// How long the daemon stays up without requests unless told otherwise.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// The longest request line the daemon reads.
const MAX_LINE: u64 = 16 << 20;

/// How long a connection may take to send its request.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a daemon of another version gets to leave on request.
const REPLACE_WAIT: Duration = Duration::from_secs(5);

/// How long a stopped daemon waits for its `shutdown` replies to go out.
const REPLY_WAIT: Duration = Duration::from_secs(1);

/// How many times a startup takes the lock again after an exiting daemon
/// removed the lock file it had opened.
const LOCK_ATTEMPTS: u32 = 10;

const SIGKILL: i32 = 9;
const SIGTERM: i32 = 15;
const EPERM: i32 = 1;

unsafe extern "C" {
    safe fn kill(pid: i32, signal: i32) -> i32;
}

/// How a daemon runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub socket_dir: PathBuf,
    /// `None` never exits for idleness.
    pub idle_timeout: Option<Duration>,
    /// Fake targets, as `MOBIPILOT_FAKE_TARGETS` lists them.
    pub fake: Option<String>,
    /// How long fake targets take to show a change.
    pub fake_latency: Duration,
    /// How long after the attach fake targets' frame streams start.
    pub fake_frame_delay: Duration,
    /// How long fake targets' fixture apps show their launch splash.
    pub fake_splash: Duration,
    /// How long after they start fake targets' input sessions activate.
    pub fake_activation: Duration,
    /// How long detaching a fake target takes.
    pub fake_stop: Duration,
    /// The longest quiet window a settle wait on a fake target uses
    /// (`MOBIPILOT_FAKE_QUIET_MS`); zero leaves the wait's own.
    pub fake_quiet: Duration,
    /// Whether fake targets' lists glide on after a stroke whose finger
    /// lifts moving.
    pub fake_fling: bool,
    /// How fake targets' fields take text whose method the target may
    /// choose.
    pub fake_typing: Typing,
    /// Device drivers to register, as `MOBIPILOT_DRIVERS` lists them;
    /// `None` registers the host's device drivers unless fake targets are
    /// named (see [`driver::device_drivers`]).
    pub drivers: Option<String>,
    /// Whether Android emulators' controllers serve taps, swipes and frames.
    pub emulator_controller: EmulatorController,
}

impl Options {
    /// Reads `--socket-dir <dir>`, `--idle-timeout <time>`,
    /// `--fake <targets>`, `--fake-latency <time>`, `--fake-frame-delay
    /// <time>`, `--fake-splash <time>`, `--fake-activation <time>`,
    /// `--fake-stop <time>`, `--fake-fling`, `--fake-typing <mode>`,
    /// `--drivers <names>` and
    /// `--emulator-controller <auto|off>`, each falling back to its
    /// environment variable: `MOBIPILOT_SOCKET_DIR` (then the runtime
    /// directory, see [`paths::default_dir`]), `MOBIPILOT_IDLE_TIMEOUT_MS`,
    /// `MOBIPILOT_FAKE_TARGETS`, `MOBIPILOT_FAKE_LATENCY_MS`,
    /// `MOBIPILOT_FAKE_FRAME_DELAY_MS`, `MOBIPILOT_FAKE_SPLASH_MS`,
    /// `MOBIPILOT_FAKE_ACTIVATION_MS`, `MOBIPILOT_FAKE_STOP_MS`,
    /// `MOBIPILOT_FAKE_FLING` (`1`, `true`, `yes` or `on`),
    /// `MOBIPILOT_FAKE_TYPING`, `MOBIPILOT_DRIVERS` and
    /// `MOBIPILOT_EMULATOR_CONTROLLER`.
    pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Result<Options, String> {
        let mut socket_dir = None;
        let mut idle = None;
        let mut fake = None;
        let mut latency = None;
        let mut frame_delay = None;
        let mut splash = None;
        let mut activation = None;
        let mut stop = None;
        let mut fling = false;
        let mut typing = None;
        let mut drivers = None;
        let mut controller = None;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let arg = arg.to_string_lossy().into_owned();
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) if name.starts_with("--") => {
                    (name.to_owned(), Some(value.to_owned()))
                }
                _ => (arg.clone(), None),
            };
            let mut value = || -> Result<OsString, String> {
                match &inline {
                    Some(value) => Ok(OsString::from(value)),
                    None => args.next().ok_or_else(|| format!("{name} needs a value")),
                }
            };
            match name.as_str() {
                "--socket-dir" => socket_dir = Some(PathBuf::from(value()?)),
                "--idle-timeout" => idle = Some(value()?.to_string_lossy().into_owned()),
                "--fake" => fake = Some(value()?.to_string_lossy().into_owned()),
                "--fake-latency" => latency = Some(value()?.to_string_lossy().into_owned()),
                "--fake-frame-delay" => {
                    frame_delay = Some(value()?.to_string_lossy().into_owned());
                }
                "--fake-splash" => splash = Some(value()?.to_string_lossy().into_owned()),
                "--fake-activation" => {
                    activation = Some(value()?.to_string_lossy().into_owned());
                }
                "--fake-stop" => stop = Some(value()?.to_string_lossy().into_owned()),
                "--fake-fling" if inline.is_none() => fling = true,
                "--fake-typing" => typing = Some(value()?.to_string_lossy().into_owned()),
                "--drivers" => drivers = Some(value()?.to_string_lossy().into_owned()),
                "--emulator-controller" => {
                    controller = Some(value()?.to_string_lossy().into_owned());
                }
                other => return Err(format!("unknown argument {other}; see --help")),
            }
        }
        let env = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
        let idle = match idle.or_else(|| env("MOBIPILOT_IDLE_TIMEOUT_MS")) {
            Some(text) => {
                parse_duration(&text).map_err(|e| format!("idle timeout {text:?}: {e}"))?
            }
            None => DEFAULT_IDLE_TIMEOUT,
        };
        let fake_latency = match latency.or_else(|| env("MOBIPILOT_FAKE_LATENCY_MS")) {
            Some(text) => {
                parse_duration(&text).map_err(|e| format!("fake latency {text:?}: {e}"))?
            }
            None => Duration::ZERO,
        };
        let fake_time =
            |given: Option<String>, key: &str, what: &str| match given.or_else(|| env(key)) {
                Some(text) => parse_duration(&text).map_err(|e| format!("{what} {text:?}: {e}")),
                None => Ok(Duration::ZERO),
            };
        let fake_frame_delay = fake_time(
            frame_delay,
            "MOBIPILOT_FAKE_FRAME_DELAY_MS",
            "fake frame delay",
        )?;
        let fake_splash = fake_time(splash, "MOBIPILOT_FAKE_SPLASH_MS", "fake splash")?;
        let fake_activation = fake_time(
            activation,
            "MOBIPILOT_FAKE_ACTIVATION_MS",
            "fake activation",
        )?;
        let fake_stop = fake_time(stop, "MOBIPILOT_FAKE_STOP_MS", "fake stop")?;
        let fake_quiet = fake_time(None, "MOBIPILOT_FAKE_QUIET_MS", "fake quiet window")?;
        let fake_fling = fling
            || env("MOBIPILOT_FAKE_FLING").is_some_and(|text| {
                matches!(
                    text.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            });
        let fake_typing = match typing.or_else(|| env("MOBIPILOT_FAKE_TYPING")) {
            Some(text) => Typing::parse(&text)?,
            None => Typing::Whole,
        };
        let emulator_controller = match controller.or_else(|| env("MOBIPILOT_EMULATOR_CONTROLLER"))
        {
            Some(text) => EmulatorController::parse(&text)?,
            None => EmulatorController::Auto,
        };
        Ok(Options {
            socket_dir: socket_dir.unwrap_or_else(paths::default_dir),
            idle_timeout: (!idle.is_zero()).then_some(idle),
            fake: fake.or_else(|| env("MOBIPILOT_FAKE_TARGETS")),
            fake_latency,
            fake_frame_delay,
            fake_splash,
            fake_activation,
            fake_stop,
            fake_quiet,
            fake_fling,
            fake_typing,
            drivers: drivers.or_else(|| env("MOBIPILOT_DRIVERS")),
            emulator_controller,
        })
    }
}

/// Parses a duration as agent-browser's `--idle-timeout` does: whole
/// milliseconds, or a whole number with `s`, `m` or `h`.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let (number, unit) = match text.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => (&text[..i], &text[i..]),
        _ => (text, ""),
    };
    let n: u64 = number
        .parse()
        .map_err(|_| "expected whole milliseconds, or a number with s, m or h".to_owned())?;
    let ms = match unit {
        "" => Some(n),
        "s" => n.checked_mul(1000),
        "m" => n.checked_mul(60_000),
        "h" => n.checked_mul(3_600_000),
        _ => {
            return Err(format!(
                "unknown unit {unit:?}; use s, m, h or none for milliseconds"
            ));
        }
    };
    ms.map(Duration::from_millis)
        .ok_or_else(|| "the duration is too long".to_owned())
}

/// How [`run`] ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    /// The daemon served until shut down or idle.
    Stopped,
    /// A daemon of this version already serves the socket and keeps it.
    AlreadyRunning { pid: Option<u32> },
}

/// The state every connection shares.
pub(crate) struct Daemon {
    registry: Mutex<Registry>,
    pub paths: Paths,
    pub version: String,
    pub started: Instant,
    pub idle: Option<Duration>,
    /// Whether Android emulators' controllers serve taps, swipes and frames.
    pub emulator_controller: EmulatorController,
    activity: Mutex<Activity>,
    changed: Condvar,
    stopping: AtomicBool,
    /// Wakes the accept loop: a byte written here ends its wait.
    wake: PipeWriter,
    halt: Mutex<Halt>,
    halt_changed: Condvar,
}

struct Activity {
    last: Instant,
    in_flight: usize,
    /// When each request in flight began, by the ticket `begin` gave it, so
    /// that the watchdog can tell a request that never ends.
    begun: std::collections::BTreeMap<u64, Instant>,
    tickets: u64,
}

/// How long past the longest timeout a request may run before the watchdog
/// takes the daemon down: a request that old holds a thread the daemon
/// cannot get back, and the CLI starts a fresh daemon on its next command.
const STUCK_GRACE: Duration = Duration::from_secs(120);

/// The daemon's stop, as the `shutdown` requests waiting on it see it.
#[derive(Default)]
struct Halt {
    /// Set once the targets have stopped and the socket and other files are
    /// gone: the targets that had not stopped within the wait.
    unstopped: Option<Vec<String>>,
    /// `shutdown` requests yet to write their reply.
    replying: usize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Daemon {
    pub fn registry(&self) -> MutexGuard<'_, Registry> {
        lock(&self.registry)
    }

    fn begin(&self) -> u64 {
        let mut activity = lock(&self.activity);
        let now = Instant::now();
        activity.in_flight += 1;
        activity.last = now;
        activity.tickets += 1;
        let ticket = activity.tickets;
        activity.begun.insert(ticket, now);
        ticket
    }

    fn end(&self, ticket: u64) {
        let mut activity = lock(&self.activity);
        activity.in_flight -= 1;
        activity.begun.remove(&ticket);
        activity.last = Instant::now();
        self.changed.notify_all();
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Stops accepting connections: the accept loop wakes on a byte in its
    /// pipe, whether or not the socket's path still exists.
    fn stop(&self) {
        if !self.stopping.swap(true, Ordering::SeqCst) {
            self.changed.notify_all();
            let _ = (&self.wake).write_all(&[1]);
        }
    }

    /// Stops the daemon for a `shutdown` request and waits until it has
    /// stopped its targets and removed its socket and other files. Returns
    /// the targets that had not stopped within the wait; the caller then
    /// replies and calls [`Daemon::replied`].
    fn shut_down(&self) -> Vec<String> {
        lock(&self.halt).replying += 1;
        self.stop();
        let mut halt = lock(&self.halt);
        loop {
            if let Some(unstopped) = &halt.unstopped {
                return unstopped.clone();
            }
            halt = self
                .halt_changed
                .wait(halt)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// A `shutdown` request's reply is out, or could not be written.
    fn replied(&self) {
        lock(&self.halt).replying -= 1;
        self.halt_changed.notify_all();
    }

    /// Hands how the stop went to the `shutdown` requests waiting on it,
    /// then waits up to [`REPLY_WAIT`] for their replies to go out.
    fn halted(&self, unstopped: Vec<String>) {
        let deadline = Instant::now() + REPLY_WAIT;
        let mut halt = lock(&self.halt);
        halt.unstopped = Some(unstopped);
        self.halt_changed.notify_all();
        while halt.replying > 0 {
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            halt = self
                .halt_changed
                .wait_timeout(halt, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// Runs a daemon until it is shut down or stays idle for its timeout.
pub fn run(options: Options) -> Result<Exit, String> {
    let drivers = driver::registered(&driver::Registration {
        fake: options.fake.as_deref(),
        fake_latency: options.fake_latency,
        fake_frame_delay: options.fake_frame_delay,
        fake_splash: options.fake_splash,
        fake_activation: options.fake_activation,
        fake_stop: options.fake_stop,
        fake_quiet: options.fake_quiet,
        fake_fling: options.fake_fling,
        fake_typing: options.fake_typing,
        drivers: options.drivers.as_deref(),
        state_dir: &options.socket_dir,
        emulator_controller: options.emulator_controller,
    })?;
    let paths = Paths::new(options.socket_dir);
    paths.check_socket_len()?;
    let version = paths::own_version();
    let lock_file = take_lock(&paths)?;
    if let Ok(stream) = UnixStream::connect(paths.socket()) {
        let pid = read_pid(&paths);
        let recorded = fs::read_to_string(paths.version()).unwrap_or_default();
        let recorded = paths::recorded_version(&recorded);
        if recorded == version {
            return Ok(Exit::AlreadyRunning { pid });
        }
        replace(&paths, stream, pid, recorded);
    }
    for file in [paths.socket(), paths.pid(), paths.version()] {
        let _ = fs::remove_file(file);
    }
    write_file(&paths.pid(), &format!("{}\n", std::process::id()))?;
    write_file(&paths.version(), &paths::version_file_text(&version))?;
    let listener = UnixListener::bind(paths.socket())
        .map_err(|e| format!("cannot listen on {}: {e}", paths.socket().display()))?;
    let socket_id = file_id(&paths.socket());
    drop(lock_file);
    let (woken, wake) = std::io::pipe().map_err(|e| format!("cannot create a pipe: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("cannot listen on {}: {e}", paths.socket().display()))?;

    let daemon = Arc::new(Daemon {
        registry: Mutex::new(Registry::new(drivers)),
        paths: paths.clone(),
        version: version.clone(),
        started: Instant::now(),
        idle: options.idle_timeout,
        emulator_controller: options.emulator_controller,
        activity: Mutex::new(Activity {
            last: Instant::now(),
            in_flight: 0,
            begun: Default::default(),
            tickets: 0,
        }),
        changed: Condvar::new(),
        stopping: AtomicBool::new(false),
        wake,
        halt: Mutex::new(Halt::default()),
        halt_changed: Condvar::new(),
    });
    eprintln!(
        "mobipilot-daemon: serving {} (pid {}, release {}, version {version})",
        paths.socket().display(),
        std::process::id(),
        paths::release()
    );
    if let Some(idle) = daemon.idle {
        let watched = Arc::clone(&daemon);
        std::thread::spawn(move || watch_idle(&watched, idle));
    }
    let watched = Arc::clone(&daemon);
    // MOBIPILOT_WATCHDOG_MS replaces the limit, for a test of the watchdog.
    let limit = std::env::var("MOBIPILOT_WATCHDOG_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(
            crate::handlers::MAX_TIMEOUT + STUCK_GRACE,
            Duration::from_millis,
        );
    std::thread::spawn(move || watch_stuck(&watched, limit));
    while !daemon.stopping() {
        match ready(&listener, &woken) {
            Ok(Ready::Woken) => break,
            Ok(Ready::Connection) => {}
            Err(error) => {
                eprintln!("mobipilot-daemon: waiting for connections failed: {error}");
                break;
            }
        }
        match listener.accept() {
            Ok((stream, _)) => {
                // A connection accepted from a non-blocking listener is
                // non-blocking on macOS; serving reads with timeouts.
                let _ = stream.set_nonblocking(false);
                let served = Arc::clone(&daemon);
                std::thread::spawn(move || serve(&served, stream));
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => eprintln!("mobipilot-daemon: accept failed: {error}"),
        }
    }
    // The listener stays open, accepting nothing, while the targets stop: a
    // client that connects meanwhile waits and is then turned away, rather
    // than finding no daemon and starting one beside targets still held.
    let unstopped = daemon.registry().stop();
    if !unstopped.is_empty() {
        eprintln!(
            "mobipilot-daemon: {} had not stopped within {} s; exiting without waiting further",
            unstopped.join(", "),
            STOP_WAIT.as_secs()
        );
    }
    if socket_id.is_some() && file_id(&paths.socket()) == socket_id {
        let _ = fs::remove_file(paths.socket());
    }
    drop(listener);
    if read_pid(&paths) == Some(std::process::id()) {
        let _ = fs::remove_file(paths.version());
        let _ = fs::remove_file(paths.pid());
    }
    release_dir(&paths);
    daemon.halted(unstopped);
    Ok(Exit::Stopped)
}

/// What the accept loop woke for.
enum Ready {
    /// A connection is waiting on the listener.
    Connection,
    /// The pipe has a byte: the daemon is stopping.
    Woken,
}

/// Waits until `listener` has a connection or `woken` has a byte.
fn ready(listener: &UnixListener, woken: &PipeReader) -> std::io::Result<Ready> {
    let mut fds = [
        libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: woken.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    loop {
        // SAFETY: `fds` is an array of two initialized pollfd structures
        // that outlives the call, and its length goes with it.
        let found = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
        if found >= 0 {
            break;
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != ErrorKind::Interrupted {
            return Err(error);
        }
    }
    if fds[1].revents != 0 {
        Ok(Ready::Woken)
    } else {
        Ok(Ready::Connection)
    }
}

/// Takes the lock that serializes startups, creating the directory and
/// the lock file as needed. An exiting daemon removes the lock file under
/// the lock, so a startup that locked a file no longer at the path takes
/// the lock again: two startups never hold locks on different files.
fn take_lock(paths: &Paths) -> Result<File, String> {
    for _ in 0..LOCK_ATTEMPTS {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(paths.dir())
            .map_err(|e| format!("cannot create {}: {e}", paths.dir().display()))?;
        let file = match File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(paths.lock())
        {
            Ok(file) => file,
            // The directory went with an exiting daemon's lock file.
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!("cannot open {}: {error}", paths.lock().display()));
            }
        };
        file.lock()
            .map_err(|e| format!("cannot lock {}: {e}", paths.lock().display()))?;
        if same_file(&file, &paths.lock()) {
            return Ok(file);
        }
    }
    Err(format!(
        "cannot lock {}: daemons exiting at the same time kept removing it",
        paths.lock().display()
    ))
}

/// Removes the lock file, unless a startup holds it, and then the
/// directory, if nothing else is in it, so a daemon on a directory of its
/// own, such as a test's under the temporary directory, leaves nothing.
fn release_dir(paths: &Paths) {
    let Ok(file) = File::options().write(true).open(paths.lock()) else {
        return;
    };
    if file.try_lock().is_err() || !same_file(&file, &paths.lock()) {
        return;
    }
    let _ = fs::remove_file(paths.lock());
    // Fails, leaving it, when anything else is in it.
    let _ = fs::remove_dir(paths.dir());
}

/// Whether `path` names the file `file` has open.
fn same_file(file: &File, path: &Path) -> bool {
    match (file.metadata(), fs::metadata(path)) {
        (Ok(open), Ok(named)) => open.dev() == named.dev() && open.ino() == named.ino(),
        _ => false,
    }
}

/// Writes a sidecar file whole, through a temporary file and a rename.
fn write_file(path: &Path, contents: &str) -> Result<(), String> {
    let temporary = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&temporary, contents)
        .and_then(|()| fs::rename(&temporary, path))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn read_pid(paths: &Paths) -> Option<u32> {
    fs::read_to_string(paths.pid()).ok()?.trim().parse().ok()
}

/// The device and inode of a file, to tell our socket from a successor's.
fn file_id(path: &Path) -> Option<(u64, u64)> {
    fs::symlink_metadata(path)
        .ok()
        .map(|meta| (meta.dev(), meta.ino()))
}

fn process_exists(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(EPERM)
}

/// Waits up to `limit` for `done`.
fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Asks the daemon of another version on `stream` to shut down and waits
/// for it to finish its cleanup; signals it if it does not.
fn replace(paths: &Paths, mut stream: UnixStream, pid: Option<u32>, recorded: &str) {
    eprintln!(
        "mobipilot-daemon: replacing the daemon of version {recorded:?} (pid {})",
        pid.map_or_else(|| "unknown".to_owned(), |pid| pid.to_string())
    );
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.write_all(b"{\"id\":\"replace\",\"action\":\"shutdown\"}\n");
    let mut reply = String::new();
    let _ = BufReader::new(&stream).read_line(&mut reply);
    drop(stream);
    let gone = || match pid {
        Some(pid) => !process_exists(pid) || read_pid(paths) != Some(pid),
        None => UnixStream::connect(paths.socket()).is_err(),
    };
    if wait_for(REPLACE_WAIT, gone) {
        return;
    }
    let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()) else {
        return;
    };
    kill(pid, SIGTERM);
    if !wait_for(Duration::from_secs(1), gone) {
        kill(pid, SIGKILL);
        wait_for(Duration::from_secs(1), gone);
    }
}

/// The age of the oldest request in flight, if any.
fn oldest(daemon: &Daemon) -> Option<Duration> {
    lock(&daemon.activity)
        .begun
        .values()
        .min()
        .map(Instant::elapsed)
}

/// Ends the process when a request has run longer than `limit`, the longest
/// a request may take: the thread serving it is stuck beyond what a cancel
/// reaches. It runs on a thread of its own and ends the process itself, not
/// through the registry, whose lock the stuck request may hold. The socket
/// and files are removed first, so the next command starts a fresh daemon;
/// the targets' claims go with the process, and the apps keep running.
fn watch_stuck(daemon: &Daemon, limit: Duration) {
    loop {
        std::thread::sleep(Duration::from_secs(10).min(limit / 2));
        if daemon.stopping() {
            return;
        }
        let Some(age) = oldest(daemon).filter(|age| *age > limit) else {
            continue;
        };
        let _ = writeln!(
            std::io::stderr(),
            "mobipilot-daemon: a request has run for {} s, past the {} s limit; exiting so the next command starts a fresh daemon",
            age.as_secs(),
            limit.as_secs()
        );
        let paths = &daemon.paths;
        if read_pid(paths) == Some(std::process::id()) {
            for file in [paths.socket(), paths.pid(), paths.version()] {
                let _ = fs::remove_file(file);
            }
        }
        std::process::exit(1);
    }
}

/// Exits the daemon once no request has run for `idle`.
fn watch_idle(daemon: &Daemon, idle: Duration) {
    let mut activity = lock(&daemon.activity);
    loop {
        if daemon.stopping() {
            return;
        }
        if activity.in_flight > 0 {
            activity = daemon
                .changed
                .wait(activity)
                .unwrap_or_else(PoisonError::into_inner);
            continue;
        }
        let deadline = activity.last + idle;
        let now = Instant::now();
        if now >= deadline {
            drop(activity);
            // Not eprintln!, which panics when the write fails, as it does
            // to a pipe whose reader is gone: this thread would end before
            // it stops the daemon, which would then serve on forever.
            let _ = writeln!(
                std::io::stderr(),
                "mobipilot-daemon: no requests for {} ms, exiting",
                idle.as_millis()
            );
            daemon.stop();
            return;
        }
        activity = daemon
            .changed
            .wait_timeout(activity, deadline - now)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

/// Serves one connection: request lines in, reply lines out.
fn serve(daemon: &Daemon, stream: UnixStream) {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(READ_TIMEOUT));
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    let mut writer = stream;
    loop {
        let mut line = String::new();
        match reader.by_ref().take(MAX_LINE).read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let ticket = daemon.begin();
        let reply = respond(daemon, line);
        let written = writer.write_all(reply.line.as_bytes()).is_ok();
        daemon.end(ticket);
        if reply.shutdown {
            daemon.replied();
            return;
        }
        if reply.close || !written {
            return;
        }
    }
}

struct Reply {
    line: String,
    /// The reply to `shutdown`, written once the daemon has stopped; the
    /// daemon exits once it is out.
    shutdown: bool,
    /// Close the connection once the reply is out.
    close: bool,
}

fn respond(daemon: &Daemon, line: &str) -> Reply {
    if wire::looks_like_http(line) {
        let refusal: Outcome = Err(Failure::new(
            code::INVALID_REQUEST,
            "this socket speaks newline-delimited JSON, not HTTP",
        ));
        return Reply {
            line: wire::reply_line(&serde_json::Value::Null, &refusal),
            shutdown: false,
            close: true,
        };
    }
    let request = match wire::parse(line) {
        Ok(request) => request,
        Err(failure) => {
            let id = failure.id.clone().unwrap_or(serde_json::Value::Null);
            return Reply {
                line: wire::reply_line(&id, &Err(failure)),
                shutdown: false,
                close: false,
            };
        }
    };
    if matches!(request.command, Command::Shutdown(_)) {
        let unstopped = daemon.shut_down();
        return Reply {
            line: wire::reply_line(&request.id, &Ok(stopped(&unstopped))),
            shutdown: true,
            close: true,
        };
    }
    let outcome = handlers::handle(daemon, &request);
    Reply {
        line: wire::reply_line(&request.id, &outcome),
        shutdown: false,
        close: false,
    }
}

/// What `shutdown` answers once the daemon has stopped: `stopped`, and the
/// targets that had not stopped within the wait, if any, in `notStopped`
/// and a warning.
fn stopped(unstopped: &[String]) -> Success {
    if unstopped.is_empty() {
        return Success::new(json!({"stopped": true}));
    }
    Success::new(json!({"stopped": true, "notStopped": unstopped})).warn(Some(format!(
        "{} had not stopped within {} s, and the daemon stopped waiting; an agent it started there may still run",
        unstopped.join(", "),
        STOP_WAIT.as_secs()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_as_agent_browser_reads_idle_timeouts() {
        assert_eq!(parse_duration("10"), Ok(Duration::from_millis(10)));
        assert_eq!(parse_duration("10s"), Ok(Duration::from_secs(10)));
        assert_eq!(parse_duration("3m"), Ok(Duration::from_secs(180)));
        assert_eq!(parse_duration("1h"), Ok(Duration::from_secs(3600)));
        assert_eq!(parse_duration("0"), Ok(Duration::ZERO));
        assert!(parse_duration("10M").is_err());
        assert!(parse_duration("10x").is_err());
        assert!(parse_duration("").is_err());
        assert!(parse_duration("s").is_err());
    }

    #[test]
    fn flags_override_the_environment_and_zero_disables_the_idle_exit() {
        let options = Options::from_args(
            [
                "--socket-dir",
                "/tmp/x",
                "--idle-timeout=0",
                "--fake",
                "ios",
                "--fake-frame-delay",
                "2s",
                "--fake-splash=800",
                "--fake-activation",
                "1s",
                "--fake-stop=600",
                "--fake-fling",
                "--fake-typing",
                "reorder",
            ]
            .map(OsString::from),
        )
        .unwrap();
        assert_eq!(options.socket_dir, PathBuf::from("/tmp/x"));
        assert_eq!(options.idle_timeout, None);
        assert_eq!(options.fake.as_deref(), Some("ios"));
        assert_eq!(options.fake_frame_delay, Duration::from_secs(2));
        assert_eq!(options.fake_splash, Duration::from_millis(800));
        assert_eq!(options.fake_activation, Duration::from_secs(1));
        assert_eq!(options.fake_stop, Duration::from_millis(600));
        assert!(options.fake_fling);
        assert_eq!(options.fake_typing, Typing::Reorder);
        assert!(Options::from_args([OsString::from("--bogus")]).is_err());
        assert!(Options::from_args(["--fake-typing", "slow"].map(OsString::from)).is_err());
    }

    /// A fresh directory under the temporary directory, not created.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("daemon-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// Task 8.14: an exiting daemon removes the lock file and then the
    /// directory, but not while a startup holds the lock, and not a
    /// directory that holds anything else.
    #[test]
    fn an_exiting_daemon_removes_the_lock_unless_a_startup_holds_it() {
        let dir = scratch("release");
        let paths = Paths::new(&dir);
        let starting = take_lock(&paths).unwrap();
        release_dir(&paths);
        assert!(paths.lock().exists(), "a startup holds the lock");
        drop(starting);
        fs::write(paths.log(), "started\n").unwrap();
        release_dir(&paths);
        assert!(!paths.lock().exists());
        assert!(dir.exists(), "the log keeps the directory");
        fs::remove_file(paths.log()).unwrap();
        drop(take_lock(&paths).unwrap());
        release_dir(&paths);
        assert!(!dir.exists(), "nothing else was in it");
    }

    /// Task 8.14: a startup waiting on the lock of a file an exiting daemon
    /// removes takes the lock again on the file at the path, so no two
    /// startups hold locks on different files.
    #[test]
    fn a_startup_takes_the_lock_again_after_an_exit_removed_its_file() {
        let dir = scratch("retake");
        let paths = Paths::new(&dir);
        let exiting = take_lock(&paths).unwrap();
        let starting = std::thread::spawn({
            let paths = paths.clone();
            move || take_lock(&paths)
        });
        // The startup has opened the file and waits on its lock meanwhile.
        std::thread::sleep(Duration::from_millis(100));
        fs::remove_file(paths.lock()).unwrap();
        fs::remove_dir(&dir).unwrap();
        drop(exiting);
        let taken = starting.join().unwrap().unwrap();
        assert!(same_file(&taken, &paths.lock()));
        drop(taken);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_drivers_flag_names_the_device_drivers_to_register() {
        let options =
            Options::from_args(["--drivers", "android", "--fake=ios"].map(OsString::from)).unwrap();
        assert_eq!(options.drivers.as_deref(), Some("android"));
        assert_eq!(options.fake.as_deref(), Some("ios"));
        let inline = Options::from_args([OsString::from("--drivers=none")]).unwrap();
        assert_eq!(inline.drivers.as_deref(), Some("none"));
        assert!(Options::from_args([OsString::from("--drivers")]).is_err());
    }

    /// Task 10.12: `--emulator-controller off` leaves Android emulators'
    /// controllers unused; another value is refused, naming both.
    #[test]
    fn the_emulator_controller_flag_takes_auto_or_off() {
        let off = Options::from_args(["--emulator-controller", "off"].map(OsString::from)).unwrap();
        assert_eq!(off.emulator_controller, EmulatorController::Off);
        let inline = Options::from_args([OsString::from("--emulator-controller=auto")]).unwrap();
        assert_eq!(inline.emulator_controller, EmulatorController::Auto);
        let refused =
            Options::from_args(["--emulator-controller", "sometimes"].map(OsString::from))
                .unwrap_err();
        assert!(
            refused.contains("sometimes") && refused.contains("auto") && refused.contains("off"),
            "{refused}"
        );
        assert!(Options::from_args([OsString::from("--emulator-controller")]).is_err());
    }
}
