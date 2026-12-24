//! The command grammar: agent-browser's where devices have the concept
//! (design D9). Global flags work before or after the command, and each has
//! an environment variable twin. Every command's help ends with examples.

use std::path::PathBuf;

use clap::builder::BoolishValueParser;
use clap::{ArgAction, Args, Parser, Subcommand};

const EXAMPLES: &str = "\
Run 'mobipilot help agent' for a compact guide to put in an agent's prompt.

Examples:
  mobipilot devices
  mobipilot open dev.mobipilot.fixture.expo
  mobipilot snapshot -i
  mobipilot click @e3
  mobipilot wait --settle
  mobipilot --json snapshot -i";

#[derive(Parser, Debug)]
#[command(
    name = "mobipilot",
    // The release and the commit, from build.rs.
    version = env!("MOBIPILOT_VERSION"),
    about = "Drive Android devices, emulators and iOS Simulators through a live UI mirror, with agent-browser's grammar.",
    disable_help_subcommand = true,
    after_help = EXAMPLES
)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Command,
}

/// A placeholder name for `--record-as`: letters, digits and underscores,
/// not starting with a digit.
fn placeholder(name: &str) -> Result<String, String> {
    let ok = !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if ok {
        Ok(name.to_owned())
    } else {
        Err("use letters, digits and underscores, not starting with a digit".to_owned())
    }
}

/// A `--trace-label`: short and plain, so a label cannot carry an input.
fn trace_label(name: &str) -> Result<String, String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if ok {
        Ok(name.to_owned())
    } else {
        Err("use 1 to 64 letters, digits, '_', '-' or '.'".to_owned())
    }
}

/// Flags every command takes.
#[derive(Args, Debug, Clone, Default)]
pub struct Global {
    /// Append redacted daemon-request timings and outcomes as JSONL (never inputs or screen contents)
    #[arg(long, global = true, value_name = "PATH")]
    pub trace: Option<PathBuf>,
    /// With --trace, a label for this step, copied into each record (letters, digits, `_`, `-`, `.`, at most 64; never an input)
    #[arg(long, global = true, value_name = "NAME", env = "MOBIPILOT_TRACE_LABEL", value_parser = trace_label)]
    pub trace_label: Option<String>,
    /// Append each succeeded action as a step of a replayable batch file (replay: batch --file PATH); typed text is written only for a field read back unmasked, else as a ${SECRET_N} placeholder; open --env and links with a query are not recorded
    #[arg(long, global = true, value_name = "PATH")]
    pub record: Option<PathBuf>,
    /// Print one JSON object: {success, data, error}, plus code and warning when set
    #[arg(long, global = true, help_heading = "Global Options", env = "MOBIPILOT_JSON", action = ArgAction::SetTrue, value_parser = BoolishValueParser::new())]
    pub json: bool,

    /// Session for claims and refs [default: scoped to git worktree and device]
    #[arg(
        long,
        global = true,
        help_heading = "Global Options",
        env = "MOBIPILOT_SESSION",
        value_name = "NAME"
    )]
    pub session: Option<String>,

    /// The target's platform: ios or android
    #[arg(long, global = true, help_heading = "Global Options", env = "MOBIPILOT_PLATFORM", value_name = "PLATFORM", value_parser = ["ios", "android"], ignore_case = true)]
    pub platform: Option<String>,

    /// The target: a Simulator UDID or adb serial as devices lists it, or a target's name
    #[arg(
        long,
        global = true,
        help_heading = "Global Options",
        env = "MOBIPILOT_DEVICE",
        value_name = "ID"
    )]
    pub device: Option<String>,

    /// Take the target over from the session that holds it
    #[arg(long, global = true, help_heading = "Global Options", env = "MOBIPILOT_FORCE", action = ArgAction::SetTrue, value_parser = BoolishValueParser::new())]
    pub force: bool,

    /// Timeout of waiting commands that name none and whose session set none, in ms [default: 10000]
    #[arg(
        long,
        global = true,
        help_heading = "Global Options",
        env = "MOBIPILOT_DEFAULT_TIMEOUT",
        value_name = "MS"
    )]
    pub default_timeout: Option<u64>,

    /// Read settings from this file alone, instead of ~/.mobipilot/config.json overlaid by ./mobipilot.json
    #[arg(
        long,
        global = true,
        help_heading = "Global Options",
        env = "MOBIPILOT_CONFIG",
        value_name = "PATH"
    )]
    pub config: Option<PathBuf>,

    /// Stop a daemon this command starts after this long without requests: ms, or a number with s, m or h; 0 never [default: 1h]
    #[arg(
        long,
        global = true,
        help_heading = "Global Options",
        env = "MOBIPILOT_IDLE_TIMEOUT_MS",
        value_name = "TIME"
    )]
    pub idle_timeout: Option<String>,

    /// Whether a daemon this command starts sends taps, swipes and frames on Android emulators through the emulator's gRPC controller when it answers (auto) or through the agent, as on a device (off) [default: auto]
    #[arg(long, global = true, help_heading = "Global Options", env = "MOBIPILOT_EMULATOR_CONTROLLER", value_name = "MODE", value_parser = ["auto", "off"], ignore_case = true)]
    pub emulator_controller: Option<String>,

    /// Directory of the daemon's socket [default: $XDG_RUNTIME_DIR/mobipilot, else ~/.mobipilot]
    #[arg(
        long,
        global = true,
        help_heading = "Global Options",
        env = "MOBIPILOT_SOCKET_DIR",
        value_name = "DIR"
    )]
    pub socket_dir: Option<PathBuf>,

    /// The daemon executable [default: mobipilot-daemon beside this executable]
    #[arg(
        long,
        global = true,
        help_heading = "Global Options",
        env = "MOBIPILOT_DAEMON_BIN",
        value_name = "PATH",
        hide = true
    )]
    pub daemon_bin: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// List connected devices, emulators and Simulators
    #[command(after_help = "\
Examples:
  mobipilot devices
  mobipilot devices --platform ios
  mobipilot --json devices")]
    Devices,

    /// Launch an app and claim its target for this session
    #[command(after_help = "\
Waits for the launched app's first tree, up to the session's default timeout
(10000 ms), for the launch's first effect within a second of the launch, then
up to 3000 ms for its screen to settle; --timeout bounds them all. Once the
app's screen showed and settled, an app another holds the front from, as the
home screen, is launched again; one still not in front fails with
not_in_front, naming what is in front.

Examples:
  mobipilot open dev.mobipilot.fixture.expo
  mobipilot open com.example.app --relaunch
  mobipilot open com.example.app --env FIXTURE_INITIAL_TAB=list
  mobipilot --device emulator-5554 open com.example.app")]
    Open(OpenArgs),

    /// Release this session's target, or idle claims with --stale; leave apps running
    Device(DeviceArgs),

    /// Open a URL, a deep link, in the target and list the screen it leads to
    #[command(after_help = "\
Delivers the URL to the target, waits for the screen to settle (up to 3000 ms;
--timeout bounds the wait for the link's first effect and the settling), and
prints a verdict line naming the app in front, then the interactive listing
with refs, as snapshot -i does. On an iOS Simulator the first link of a scheme
per install raises SpringBoard's Open in alert: it is confirmed unless
--no-confirm, and the verdict line says so (confirmed in --json). Only an
explicit refusal for lack of a handler is no_handler. An accepted iOS URL
with no observed change is link_unconfirmed: inspect or wait, do not resend.
--wait-for SELECTOR requires a visible destination (even if already there);
--expect-noop instead expects no change and fails with unexpected_change if
the screen changes; a string that is no URL, with
invalid_argument. On a physical iPhone a URL goes to the app in front, or to
--app, and an http or https address with neither goes to Safari. The app in front becomes the session's app, as after open.

Examples:
  mobipilot link myapp://orders
  mobipilot link https://example.com/item/7 --app com.example.app
  mobipilot --platform ios link myapp://tabs/shop --no-confirm")]
    Link(LinkArgs),

    /// Stop the app this session opened and release the target
    #[command(after_help = "\
With --keep the target is released and the app keeps running, so the next
session finds it as this one left it.

Examples:
  mobipilot close
  mobipilot close --keep
  mobipilot --session alice close")]
    Close(CloseArgs),

    /// End this session's command in flight, such as a wait another shell left running
    #[command(after_help = "\
The command ends at its next wakeup, within about 100 ms, and fails with
cancelled; a tap or tree read already under way finishes first, and a click
whose tap went in completes. cancel replies once the command has ended,
naming it, and says when nothing was in flight.

Examples:
  mobipilot cancel
  mobipilot --session alice cancel")]
    Cancel,

    /// List the screen's elements, one per line with role, name and ref
    #[command(after_help = "\
Lines read - role \"name\" [attributes, ref=eN]: value. Act on the refs, then
take a new snapshot: a ref stays valid while its element stays on screen.

Examples:
  mobipilot snapshot -i
  mobipilot snapshot
  mobipilot snapshot -d 2
  mobipilot snapshot -i --delta
  mobipilot snapshot -i --since last
  mobipilot snapshot --grep '[0-9]+[.][0-9]{2}' --max-lines 20
  mobipilot --json snapshot -i")]
    Snapshot(SnapshotArgs),

    /// Tap an element (a ref such as @e3, or a selector) or a point in device points
    #[command(
        visible_alias = "tap",
        after_help = "\
Targets: @e3, ref=e3 or e3 from the last snapshot; #id; text=Sign in (contains);
text==Sign in (the whole name or value); text~=Wi-Fi|Control (regex); role=switch; or x y in device points.

The reply comes once the tap's first frame change and first tree delta have
arrived, or after 200 ms without a change, at most 1 s, and reports them from
the dispatch: dispatchMs, frameChangeMs and treeDeltaMs, the last two absent
when they did not come. The screen's delta follows at once, read at that first effect without
waiting for the screen to settle (content that comes later: --expect TEXT,
wait --text or wait --settle), so no snapshot -i is needed; --no-delta leaves
it out.

Examples:
  mobipilot click @e3
  mobipilot tap @e3
  mobipilot click '#login-submit'
  mobipilot click 'text=Sign in'
  mobipilot click 204 120
  mobipilot click @e7 --hold 800
  mobipilot click 'text=Terms' --scroll"
    )]
    Click(ClickArgs),

    /// Clear a text field and enter text into it
    #[command(after_help = "\
fill reads the field back. Text it typed that the field took otherwise is
entered again in one piece, pasted on iOS and set directly on Android, with
a warning naming what the keys left; a secure field is read back by its
length. A field that still holds other text fails with text_mismatch,
naming what it holds.

Examples:
  mobipilot fill @e2 agent
  mobipilot fill '#login-password' hunter2
  mobipilot fill @e2 ''
  mobipilot fill @e2 $'line one\nline two' --no-submit")]
    Fill(FillArgs),

    /// Type text as key events into an element, or into the focused field
    #[command(after_help = "\
Unlike fill, type keeps the field's text and adds to it. It reads a readable
field back, and enters the text once more when the first entry left the field
unchanged; --no-verify turns that off.

Examples:
  mobipilot type @e2 ' smith'
  mobipilot type 'hello world'")]
    Type(TypeArgs),

    /// Press a key such as Enter, Back, Home or Control+a
    #[command(
        visible_alias = "key",
        after_help = "\
Keys: Enter, Tab, Escape, Backspace, Delete, Space, ArrowUp, ArrowDown, ArrowLeft,
ArrowRight, Home, End, PageUp, PageDown, Back, AppSwitch and Menu (Android),
VolumeUp, VolumeDown, Power, F1 to F12, a letter or digit, modifiers joined with +
(Shift, Control, Alt, Meta), or a platform key code of two digits or more.

Examples:
  mobipilot press Enter
  mobipilot press Back
  mobipilot key Home
  mobipilot press Control+a"
    )]
    Press(PressArgs),

    /// Inspect or dismiss the on-screen keyboard without submitting a form
    #[command(
        after_help = "status only reads; hide and show are idempotent, each leaving the keyboard as asked whatever it was.\n\nExamples:\n  mobipilot keyboard status\n  mobipilot keyboard hide\n  mobipilot keyboard show @e2"
    )]
    Keyboard(KeyboardArgs),
    /// Click an explicitly named system-alert button; refuses when no system alert is present
    #[command(
        after_help = "Examples:\n  mobipilot alert accept 'Allow While Using App'\n  mobipilot alert dismiss 'Don’t Allow'"
    )]
    Alert(AlertArgs),
    /// Grant/reset one app's iOS Simulator privacy permissions (may terminate the app)
    #[command(
        after_help = "Examples:\n  mobipilot --device UDID permission grant photos com.example.app\n  mobipilot --device UDID permission reset photos com.example.app"
    )]
    Permission(PermissionArgs),

    /// Swipe the finger in a direction from the screen's center, or between two points
    #[command(after_help = "\
The direction is the finger's: swipe up moves the content up and shows what is below.

Examples:
  mobipilot swipe up
  mobipilot swipe left 200
  mobipilot swipe 200 700 200 200 --duration 500")]
    Swipe(SwipeArgs),

    /// Scroll the content up, down, left or right, or until an element is in view
    #[command(after_help = "\
The direction is the content's: scroll down shows what is below. A stroke must
be longer than a tap, more than 8 points on Android and 10 on iOS, or the
scroll fails with stroke_too_short. Without --until each stroke lifts moving,
as a swipe does, so the content glides on after the last, and the scroll
answers once the screen has come to rest, at most 3000 ms after the last
stroke: settled says whether it did, and movedOnMs how long the content moved
on after the last stroke, since a list still gliding takes a tap as a stop.
With --until, each stroke comes to rest before the finger lifts, so the list
moves only as far as the finger, and is AMOUNT long or shorter: at most three
quarters of what the list shows, plus the tap threshold, so the element
cannot pass through the list between two looks. The reply's amount is that
length. The screen settles after each stroke, and the scroll stops once the
element is mostly in view: its centre and at least half of it inside what its
list shows, less the bars over it. Once the element is on screen, the next
stroke brings it in, whichever way that takes, rather than going on by
AMOUNT. The reply's visible is the share of the element's bounds in view,
from 0 to 1 (Android reports an element its list cuts off as the part that
shows). The scroll fails with element_not_found once the content stops moving
or no stroke along its axis brings more of the element in, and waits at most
--timeout.

Examples:
  mobipilot scroll
  mobipilot scroll down 600
  mobipilot scroll up 300 -s @e7
  mobipilot scroll down 600 --until '#row-150'")]
    Scroll(ScrollArgs),

    /// Save the latest frame as a JPEG
    #[command(after_help = "\
--diff FILE compares the screen with a baseline, such as an earlier
screenshot, taken at the baseline's size: it fails with screenshot_differs
when more than --threshold percent of the pixels changed (0.1 by default),
and writes a picture of the changes, red on the screen. --ignore X,Y,W,H
leaves out a part in device points, such as the status bar's clock. For a
canvas, a game or a WebView, where the tree says nothing.

Examples:
  mobipilot screenshot
  mobipilot screenshot login.jpg
  mobipilot screenshot --max-dimension 600 --quality 70
  mobipilot click @e3 && mobipilot screenshot toast.jpg --burst 5 --interval 150
  mobipilot screenshot baseline.png
  mobipilot screenshot --diff baseline.png --ignore 0,0,402,54")]
    Screenshot(ScreenshotArgs),

    /// Read the text on the screen, with each box in device points (slow, opt-in)
    #[command(after_help = "\
For a screen whose accessibility tree is missing or useless: a canvas, a
game, a WebView, custom-drawn UI. Takes a screenshot and reads it with
Apple's Vision framework, so the daemon's host must be a Mac; any device
that screenshots works. It is slow, hundreds of milliseconds to seconds
against tens for snapshot, and runs only when you call it. Never use it
instead of snapshot where the tree works.

Each line prints its box as x,y,w,h and its center in device points, so
tap --points X,Y takes the center as it is. --region reads only part of the
screen, which is cheaper. --level fast trades accuracy for speed.

Examples:
  mobipilot ocr
  mobipilot ocr --level fast
  mobipilot ocr --region 0,600,402,274
  mobipilot tap --points 201,712")]
    Ocr(OcrArgs),

    /// Show the target's recent log lines (logcat, the Simulator's unified log)
    #[command(after_help = "\
Read this when an action seems to have done nothing: the app may have
crashed. --crashes keeps to Android's crash buffer, or to the Simulator's
error and fault lines. --app limits the lines to one Android package or
Simulator process; --grep keeps lines containing a text;
--since-last-action keeps the lines logged since this session's last click,
fill, type, press, swipe or scroll (the host's clock stands for the
target's, exact on a Simulator and an emulator). Newest lines
last, 100 at most unless --lines says more. On a Simulator the lines are those since the target attached. A
physical iPhone has no log reader here.

Examples:
  mobipilot logs --crashes
  mobipilot logs --app com.example.app --grep timeout --lines 50
  mobipilot logs --since-last-action --app com.example.app")]
    Logs(LogsArgs),

    /// Read the target's clipboard, or set it to TEXT (iOS Simulator only)
    #[command(after_help = "\
Without TEXT the clipboard is read; with TEXT it is replaced and read back.
Only on an iOS Simulator: Android has no shell command for the clipboard,
and a physical iPhone is not supported.

Examples:
  mobipilot clipboard
  mobipilot clipboard 'code 123456'")]
    Clipboard(ClipboardArgs),

    /// Set the target's GPS position (an Android emulator or a Simulator)
    #[command(after_help = "\
Examples:
  mobipilot location 21.0278,105.8342")]
    Location(LocationArgs),

    /// Wait for an element, for text, for some milliseconds, for the screen to settle or to change
    #[command(after_help = "\
Element, text and change waits end at --timeout: the session's default
(set timeout), else MOBIPILOT_DEFAULT_TIMEOUT or the config's
defaultTimeout, else 10000 ms. wait --settle ends once neither the tree nor
the frames change for the quiet window, or at --timeout, default 3000 ms;
within a second of this session's last click, fill, type, press, swipe or
scroll it first waits for that action's first effect, until a second after
the action, and input names the action. On a Simulator, once quiet, it reads
the tree the frames changed and settles again when that read finds it
changed, so a menu whose items come after a pause in its frames is listed
whole right after it (--json: rereads and readMs count those reads and their
time, for a settle slower than the screen's own change). A wait for an element or text that ends lists the
screen as snapshot -i does (up to 60 lines, with refs) unless --no-delta, so
a search needs no snapshot after it; --gone waits for the text or element to
leave. endedBy says which signal changed last (tree, frame,
both or none, after an action nothing within 1 s of it) or timeout, and
stillChanging what kept changing. A settle that stops at --timeout succeeds
with settled false, stoppedAfterMs and reason, and a warning; with --strict
it fails with settle_timeout. wait --change ends once the
listing in the options of this session's last snapshot changed from what
that snapshot showed, at once for a change that came before it, and prints
what moved (endedBy: tree, frame or both) and the delta snapshot --delta
prints; a change the listing does not show leaves it waiting. With --frames
a frame change ends it too, for a canvas, a map or a screen the tree does
not describe.

Examples:
  mobipilot wait --settle
  mobipilot wait --settle --strict
  mobipilot wait --change
  mobipilot wait --change --frames
  mobipilot wait @e5
  mobipilot wait '#spinner' --state hidden
  mobipilot wait --text 'Welcome' --timeout 5000
  mobipilot wait --text 'Loading' --gone
  mobipilot wait 500")]
    #[command(alias = "sleep")]
    Wait(WaitArgs),

    /// Read an element's text, value or bounds
    #[command(after_help = "\
Examples:
  mobipilot get text @e5
  mobipilot get value '#login-username'
  mobipilot get box @e3")]
    Get(GetArgs),

    /// Compare the screen with this session's last snapshot
    #[command(after_help = "\
Examples:
  mobipilot snapshot -i
  mobipilot click @e3
  mobipilot diff snapshot")]
    Diff(DiffArgs),

    /// Run several commands in order, from quoted arguments or a JSON array on stdin
    #[command(after_help = "\
The last command answers with the screen's delta, as it does alone (--no-delta
leaves it out); the others answer with their line. A step that takes --expect
TEXT or --expect-gone TEXT is checked right after the action, and a mismatch
fails it with expectation_failed, the screen as it is in the message, and
stops the batch, with or without --bail.

Examples:
  mobipilot batch 'snapshot -i' 'click @e3' 'wait --settle'
  mobipilot batch --bail 'open com.example.app' 'fill #user agent' 'press Enter'
  mobipilot batch 'click @e3 --expect Cart' 'click @e9 --expect-gone Cart' 'snapshot -i'
  echo '[[\"snapshot\", \"-i\"], [\"click\", \"@e2\"]]' | mobipilot --json batch")]
    Batch(BatchArgs),

    /// Report the daemon, its targets and its sessions
    #[command(after_help = "\
Examples:
  mobipilot status
  mobipilot --json status")]
    Status,

    /// Report what each connected target supports, as JSON with --json
    #[command(after_help = "\
Each capability is yes, no or unknown, with its method or source (via) and a
note. Frames stay unknown until the target is attached (any command with
--device attaches it). Use --device or --platform to name one target.

Examples:
  mobipilot capabilities
  mobipilot --json --device emulator-5554 capabilities")]
    Capabilities,

    /// Change a setting of this session
    #[command(after_help = "\
Examples:
  mobipilot set timeout 5000
  mobipilot --session alice set timeout 20000")]
    Set(SetArgs),

    /// Check the toolchains, the adb server, emulators and the daemon
    #[command(after_help = "\
Prints a line per check (ok, warn, fail or skip) with a hint where something
can be done, then the Xcode compatibility table the Simulator driver supplies.
The checks of a device driver that MOBIPILOT_DRIVERS leaves out ask the host
nothing and are skipped as not consulted: with simulator alone, no adb runs.
Exits with status 1 when a check fails; warnings do not fail it.

Examples:
  mobipilot doctor
  mobipilot --json doctor")]
    Doctor,

    /// Record test steps with their verdict and evidence, and render them as Markdown
    #[command(after_help = "\
Each step of a case is a line of DIR/CASE/report.jsonl (DIR: --dir, else
MOBIPILOT_REPORT_DIR, else ./mobipilot-report), with the step, what was
expected, what happened and a result: PASS, FAIL or BLOCKED. --screenshot
saves the screen to DIR/CASE/step-N.jpg and --logs the target's recent log
lines to step-N.log, the lines since this session's last action when it took
one. A target that cannot give the evidence leaves the step recorded with a
warning. `report show` prints the Markdown of one case or every case, and
--out writes it to a file.

Examples:
  mobipilot report add --case login --step 'tap Sign in' --expected 'home opens' --actual 'home opened' --result PASS --screenshot
  mobipilot report add --case login --step 'wrong password' --expected 'error shown' --actual 'nothing' --result FAIL --screenshot --logs --app com.example.app
  mobipilot report show --out report.md")]
    Report(ReportArgs),

    /// Register mobipilot-mcp with your agent clients (Claude Code, Codex, Cursor, Claude Desktop)
    #[command(after_help = "\
Asks which agents and which scope in a terminal; --agent and --scope answer
for a script. user scope registers it for every project, project scope for
this directory (Claude Desktop has no project scope). It writes only the
mobipilot entry of each client's own file, or runs `claude mcp add`, and
refuses a file it cannot parse. --dry-run shows what it would do, --remove
takes the entries out again, --read-only registers the server with
--tools read-only.

Examples:
  mobipilot setup
  mobipilot setup --agent claude-code --agent codex --scope user
  mobipilot setup --agent all --yes
  mobipilot setup --agent cursor --scope project --dry-run
  mobipilot setup --agent codex --remove")]
    Setup(SetupArgs),

    /// Stop the daemon; the next command starts a new one
    #[command(after_help = "\
Examples:
  mobipilot shutdown")]
    Shutdown,

    /// Print help for a command, or 'help agent' for the guide for agents
    #[command(after_help = "\
Examples:
  mobipilot help agent
  mobipilot help snapshot
  mobipilot help get text")]
    Help(HelpArgs),
}

/// What an action that changes the screen answers with besides its own line.
#[derive(Args, Debug, Clone, Default)]
pub struct After {
    /// Answer with the action's line alone, without the screen's delta (for a wait on an element or text, without the listing)
    #[arg(long, env = "MOBIPILOT_NO_DELTA", action = ArgAction::SetTrue, value_parser = BoolishValueParser::new())]
    pub no_delta: bool,
    /// After the action, wait for an element showing this text, up to the default timeout (3000 ms); else fail with expectation_failed and the screen, stopping a batch
    #[arg(long, value_name = "TEXT")]
    pub expect: Option<String>,
    /// After the action, wait for no element to show this text; else as --expect
    #[arg(long, value_name = "TEXT")]
    pub expect_gone: Option<String>,
}

#[derive(Args, Debug)]
pub struct OpenArgs {
    /// The app: an Android package or an iOS bundle id
    pub app: String,
    /// Restart the app if it is running
    #[arg(long)]
    pub relaunch: bool,
    /// Fail unless the app is foreground within --timeout (or the session timeout); not in v0.1.0-alpha.4 or earlier
    #[arg(long)]
    pub wait: bool,
    /// A launch environment variable, repeatable; an intent string extra on Android
    #[arg(long = "env", value_name = "KEY=VALUE")]
    pub env: Vec<String>,
    /// Longest wait for the app's launch and first tree, then its settling, in ms [default: the session's timeout for the launch and the tree, then 3000 to settle]
    #[arg(long, value_name = "MS")]
    pub timeout: Option<u64>,
}

#[derive(Args, Debug)]
pub struct DeviceArgs {
    #[command(subcommand)]
    pub what: DeviceWhat,
}

#[derive(Subcommand, Debug)]
pub enum DeviceWhat {
    /// Release claims without stopping apps; stale means idle for at least 5 minutes
    Release {
        #[arg(long)]
        stale: bool,
    },
    /// Claim a free device for this session, queueing when none is free
    #[command(after_help = "\
Claims the first booted device nobody holds, narrowed by --platform or
--device, and says which. Without --wait it fails at once with no_free_target
and the holders; with it, requests queue first come, first served for up to
that many ms. --new-simulator makes a Simulator of its own instead (--type
names its device type, such as 'iPhone 16 Pro'; an existing iPhone's type
without it), booted and claimed, and deleted when the session releases it
(device release, close) or the daemon exits.

Examples:
  mobipilot --platform android device acquire --wait 60000
  mobipilot device acquire --new-simulator")]
    Acquire {
        /// Queue up to MS milliseconds for a free device
        #[arg(long, value_name = "MS")]
        wait: Option<u64>,
        /// Create a Simulator for this session
        #[arg(long)]
        new_simulator: bool,
        /// With --new-simulator: the device type, such as 'iPhone 16 Pro'
        #[arg(long = "type", value_name = "NAME", requires = "new_simulator")]
        device_type: Option<String>,
    },
    /// Connect the adb server to a phone's Wireless debugging address
    Connect {
        /// HOST:PORT from the phone's Wireless debugging screen, as an IP address
        address: String,
    },
    /// Pair with a phone first: its pairing address and six-digit code
    Pair {
        /// The pairing HOST:PORT, not the connect one
        address: String,
        /// The six digits the phone shows
        code: String,
    },
}

#[derive(Args, Debug)]
pub struct LinkArgs {
    /// The URL, such as myapp://orders or https://example.com/a
    pub url: String,
    /// The app to open it in: an Android package, which restricts the intent to it
    #[arg(long, value_name = "ID")]
    pub app: Option<String>,
    /// Leave iOS's Open in alert in front instead of confirming it
    #[arg(long)]
    pub no_confirm: bool,
    /// Expect no visible change after the OS accepts the URL
    #[arg(long)]
    pub expect_noop: bool,
    /// Require a visible destination marker (e.g. id=orders-title) within the link timeout; never resend the URL
    #[arg(long, value_name = "SELECTOR", conflicts_with = "expect_noop")]
    pub wait_for: Option<String>,
    /// Settle on tree changes alone, ignoring frames, as wait --tree-only does (for screens whose animations keep the frames changing)
    #[arg(long)]
    pub tree_only: bool,
    /// Longest wait for the link's first effect and the settling, in ms [default: 3000 to settle]
    #[arg(long, value_name = "MS")]
    pub timeout: Option<u64>,
}

#[derive(Args, Debug)]
pub struct CloseArgs {
    /// Release the target and leave the app running, for the next session to attach to
    #[arg(long)]
    pub keep: bool,
}

#[derive(Args, Debug)]
pub struct SnapshotArgs {
    /// Hint at unnamed actionable controls and their centers in device points
    #[arg(long, conflicts_with = "since")]
    pub hints: bool,
    /// Only elements with refs: actionable elements and named headings, cells and list items
    #[arg(short, long)]
    pub interactive: bool,
    /// Deepest nesting level to list
    #[arg(short, long, value_name = "N")]
    pub depth: Option<u64>,
    /// List only the subtree under this element (a ref or selector), depths counted from it
    #[arg(long, value_name = "TARGET", conflicts_with_all = ["delta", "since"])]
    pub scope: Option<String>,
    /// Answer with agent-browser's delta against this session's last delta snapshot
    #[arg(long)]
    pub delta: bool,
    /// With --delta, send the whole listing
    #[arg(long, requires = "delta")]
    pub full: bool,
    /// Keep the listing's lines that match this regular expression, the texts that have no ref among them, whatever -i says
    #[arg(long, value_name = "RE")]
    pub grep: Option<String>,
    /// Keep at most this many lines, saying how many it left out
    #[arg(long, value_name = "N")]
    pub max_lines: Option<usize>,
    /// Print only what changed since this session's last snapshot, with a count of what did not: `last`
    #[arg(long, value_name = "WHEN", value_parser = ["last"], conflicts_with_all = ["delta", "full"])]
    pub since: Option<String>,
}

/// The help of a selector's timeout.
const SELECTOR_TIMEOUT: &str = "Longest wait for a selector's element, in ms [default: the session's, else MOBIPILOT_DEFAULT_TIMEOUT, else 10000]";

#[derive(Args, Debug)]
pub struct ClickArgs {
    /// Observe text appearing after dispatch, before it can vanish during settle (up to 3s)
    #[arg(long, value_name = "TEXT")]
    pub expect_transient: Option<String>,
    /// After the watch, wait up to MS (default 5000, at most 30000) after the tap for the app's response: the screen changed, then rested 500 ms with nothing busy; says `no response within MS ms` otherwise
    #[arg(long, value_name = "MS", num_args = 0..=1, default_missing_value = "5000")]
    pub wait_response: Option<u64>,
    /// A ref (@e3, ref=e3, e3), a selector (#id, text=..., text==..., text~=REGEX, role=...) or x and y in device points
    #[arg(required_unless_present_any = ["points", "pixels"], num_args = 1..=2, value_name = "TARGET")]
    pub target: Vec<String>,
    /// Tap X,Y in device points
    #[arg(long, value_name = "X,Y", conflicts_with_all = ["target", "pixels"], allow_hyphen_values = true)]
    pub points: Option<String>,
    /// Tap X,Y in this session's last screenshot pixels; take a screenshot first
    #[arg(long, value_name = "X,Y", conflicts_with_all = ["target", "points"], allow_hyphen_values = true)]
    pub pixels: Option<String>,
    /// Hold that long, in ms: a long press
    #[arg(long, value_name = "MS")]
    pub hold: Option<u64>,
    /// When the element is out of view (element_offscreen), scroll it into view (down, else up) and tap again, once; the failure stays when that does not bring it in
    #[arg(long, conflicts_with_all = ["points", "pixels"])]
    pub scroll: bool,
    #[arg(long, value_name = "MS", help = SELECTOR_TIMEOUT)]
    pub timeout: Option<u64>,
    #[command(flatten)]
    pub after: After,
}

#[derive(Args, Debug)]
pub struct FillArgs {
    /// The field: a ref or a selector
    pub target: String,
    /// The text that replaces the field's content
    #[arg(allow_hyphen_values = true)]
    pub text: String,
    /// Remove line breaks from the text so it cannot press the field's return key and submit the form (without it a line break is typed, as before)
    #[arg(long)]
    pub no_submit: bool,
    /// The text is a secret: the reply and warnings show •••••• in its place
    #[arg(long)]
    pub secret: bool,
    /// With --record, write ${VAR} instead of the text; replay reads VAR from the environment
    #[arg(long, value_name = "VAR", value_parser = placeholder)]
    pub record_as: Option<String>,
    #[arg(long, value_name = "MS", help = SELECTOR_TIMEOUT)]
    pub timeout: Option<u64>,
    #[command(flatten)]
    pub after: After,
}

#[derive(Args, Debug)]
pub struct TypeArgs {
    /// Verify each character on an unmasked readable field; retry an unchanged prefix once
    #[arg(long)]
    pub verify_each: bool,
    /// Do not verify the typed text or retry an entry that changed nothing; type reads a readable field back and retries once by default
    #[arg(long)]
    pub no_verify: bool,
    /// [TARGET] TEXT: the field as a ref or selector, then the text; without a field, the focused one
    #[arg(required = true, num_args = 1..=2, allow_hyphen_values = true, value_name = "ARGS")]
    pub args: Vec<String>,
    /// Delay between characters, in milliseconds, for inputs that drop rapid keys
    #[arg(long, value_name = "MS")]
    pub delay: Option<u64>,
    /// The text is a secret: the reply and warnings show •••••• in its place
    #[arg(long)]
    pub secret: bool,
    /// With --record, write ${VAR} instead of the text; replay reads VAR from the environment
    #[arg(long, value_name = "VAR", value_parser = placeholder)]
    pub record_as: Option<String>,
    #[arg(long, value_name = "MS", help = SELECTOR_TIMEOUT)]
    pub timeout: Option<u64>,
    #[command(flatten)]
    pub after: After,
}

#[derive(Args, Debug)]
pub struct PressArgs {
    /// A key name, a letter or digit, modifiers joined with +, or a platform key code
    pub key: String,
    #[command(flatten)]
    pub after: After,
}

#[derive(Args, Debug)]
pub struct KeyboardArgs {
    #[command(subcommand)]
    pub action: KeyboardAction,
}

#[derive(Subcommand, Debug)]
pub enum KeyboardAction {
    /// Print visible or hidden; reads only, never changes the keyboard
    Status,
    /// Close the keyboard if it is open, without Return; a no-op when it is closed
    #[command(alias = "dismiss")]
    Hide,
    /// Open the keyboard by tapping a field; a no-op when it is already open
    Show {
        /// The field to tap: a ref or a selector
        target: String,
    },
}

#[derive(Args, Debug)]
pub struct AlertArgs {
    #[command(subcommand)]
    pub action: AlertAction,
}

#[derive(Subcommand, Debug)]
pub enum AlertAction {
    Accept { label: String },
    Dismiss { label: String },
}

#[derive(Args, Debug)]
pub struct SetupArgs {
    /// The client: claude-code, codex, cursor, claude-desktop or all; repeat for several [default: ask, else every one found]
    #[arg(long, value_name = "AGENT", value_parser = ["claude-code", "codex", "cursor", "claude-desktop", "all"])]
    pub agent: Vec<String>,
    /// user (every project) or project (this directory) [default: ask, else user]
    #[arg(long, value_parser = ["user", "project"])]
    pub scope: Option<String>,
    /// Take the mobipilot entry out instead
    #[arg(long)]
    pub remove: bool,
    /// Show what would change and change nothing
    #[arg(long)]
    pub dry_run: bool,
    /// Register the server with --tools read-only: it observes the device and acts on nothing
    #[arg(long)]
    pub read_only: bool,
    /// Ask nothing: every client found, user scope unless --scope says otherwise
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct PermissionArgs {
    #[arg(value_parser = ["grant", "reset"])]
    pub operation: String,
    pub service: String,
    /// Always required, including reset: never resets other apps
    pub app: String,
}

#[derive(Args, Debug)]
pub struct SwipeArgs {
    /// DIRECTION [DISTANCE] (up, down, left or right, then points, default 300), or X1 Y1 X2 Y2
    #[arg(required = true, num_args = 1..=4, value_name = "ARGS")]
    pub args: Vec<String>,
    /// How long the stroke takes, in ms [default: 300]
    #[arg(long, value_name = "MS")]
    pub duration: Option<u64>,
    #[command(flatten)]
    pub after: After,
}

#[derive(Args, Debug)]
pub struct ScrollArgs {
    /// up, down, left or right [default: down]
    pub direction: Option<String>,
    /// How far the content moves, in points [default: 300]
    pub amount: Option<f64>,
    /// Scroll inside this element (a ref or a selector) instead of the screen
    #[arg(short, long, value_name = "TARGET")]
    pub selector: Option<String>,
    /// Keep scrolling until this element (a ref or a selector) is mostly in view
    #[arg(long, value_name = "TARGET")]
    pub until: Option<String>,
    #[arg(long, value_name = "MS", help = SELECTOR_TIMEOUT)]
    pub timeout: Option<u64>,
    #[command(flatten)]
    pub after: After,
}

#[derive(Args, Debug)]
pub struct ScreenshotArgs {
    /// Where to save the JPEG [default: a new file in the temporary directory]
    pub path: Option<PathBuf>,
    /// JPEG quality, 1 to 100 [default: 80]
    #[arg(long, value_name = "N")]
    pub quality: Option<u8>,
    /// Longest edge in pixels [default: 1000]
    #[arg(long, value_name = "PX")]
    pub max_dimension: Option<u32>,
    /// Take N screenshots in a row (2 to 30), saved as NAME-1.jpg, NAME-2.jpg and so on, to catch a toast or a transition that is gone before a snapshot
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(2..=30), conflicts_with = "diff")]
    pub burst: Option<u32>,
    /// With --burst, the pause between two screenshots, in ms [default: 200]
    #[arg(long, value_name = "MS", requires = "burst")]
    pub interval: Option<u64>,
    /// Compare with this baseline image and fail when the screen differs
    #[arg(long, value_name = "FILE")]
    pub diff: Option<PathBuf>,
    /// With --diff: the share of changed pixels, in percent, that passes [default: 0.1]
    #[arg(long, value_name = "PERCENT", requires = "diff")]
    pub threshold: Option<f64>,
    /// With --diff: leave out X,Y,W,H of the screen in device points; repeatable
    #[arg(
        long,
        value_name = "X,Y,W,H",
        requires = "diff",
        allow_hyphen_values = true
    )]
    pub ignore: Vec<String>,
}

#[derive(Args, Debug)]
pub struct OcrArgs {
    /// fast or accurate [default: accurate]
    #[arg(long, value_name = "LEVEL")]
    pub level: Option<String>,
    /// Read only X,Y,W,H of the screen, in device points
    #[arg(long, value_name = "X,Y,W,H", allow_hyphen_values = true)]
    pub region: Option<String>,
}

#[derive(Args, Debug)]
pub struct LogsArgs {
    /// Only this Android package or Simulator process
    #[arg(long, value_name = "APP")]
    pub app: Option<String>,
    /// Only lines containing TEXT, case ignored
    #[arg(long, value_name = "TEXT")]
    pub grep: Option<String>,
    /// The newest N lines [default: 100]
    #[arg(long, value_name = "N")]
    pub lines: Option<u64>,
    /// Only crashes
    #[arg(long)]
    pub crashes: bool,
    /// Only lines logged since this session's last click, fill, type, press, swipe or scroll (by the host's clock)
    #[arg(long)]
    pub since_last_action: bool,
}

#[derive(Args, Debug)]
pub struct ClipboardArgs {
    /// The text to set; without it the clipboard is read
    #[arg(value_name = "TEXT", allow_hyphen_values = true)]
    pub text: Option<String>,
}

#[derive(Args, Debug)]
pub struct LocationArgs {
    /// LAT,LON in decimal degrees
    #[arg(value_name = "LAT,LON", allow_hyphen_values = true)]
    pub position: String,
}

#[derive(Args, Debug)]
pub struct WaitArgs {
    /// An element (a ref or a selector) or a number of milliseconds
    pub target: Option<String>,
    /// Wait for this many milliseconds (also: wait MS or sleep MS)
    #[arg(long, value_name = "MS", conflicts_with_all = ["target", "text", "settle", "change", "state", "gone"])]
    pub ms: Option<u64>,
    /// Wait for this text; repeat --text for success OR error (visible/enabled only)
    #[arg(long, conflicts_with = "target")]
    pub text: Vec<String>,
    /// What to wait for: visible (the default), hidden or enabled on screen, attached or detached in the tree, in view or not
    #[arg(long, value_name = "STATE")]
    pub state: Option<String>,
    /// Wait until no element shows the element or text: --state hidden
    #[arg(long, conflicts_with = "state", conflicts_with_all = ["settle", "change"])]
    pub gone: bool,
    /// Wait until neither the tree nor the frames change for the quiet window
    #[arg(long, conflicts_with_all = ["target", "text"])]
    pub settle: bool,
    /// Wait for the accessibility tree alone to become stable (ignores frame animation)
    #[arg(long, conflicts_with_all = ["target", "text", "ms", "change", "settle"])]
    pub stable: bool,
    /// The quiet window of --settle, in ms [default: 200]
    #[arg(long, value_name = "MS")]
    pub quiet: Option<u64>,
    /// Settle on tree changes alone, ignoring frames (for video); MOBIPILOT_SETTLE_TREE_ONLY=1 does it for every settle, an action's included
    #[arg(long, requires = "settle")]
    pub tree_only: bool,
    /// With --settle, fail with settle_timeout when the screen did not settle by --timeout, rather than succeed with settled false and a warning
    #[arg(long, requires = "settle")]
    pub strict: bool,
    /// Wait until the listing in the options of this session's last snapshot changes, then print the delta
    #[arg(long, conflicts_with_all = ["target", "text", "settle"])]
    pub change: bool,
    /// With --change, end the wait at a frame change too, for a canvas, a map or a screen the tree does not describe
    #[arg(long, requires = "change")]
    pub frames: bool,
    /// Longest wait, in ms [default: the session's, else MOBIPILOT_DEFAULT_TIMEOUT, else 10000; with --settle 3000]
    #[arg(long, value_name = "MS")]
    pub timeout: Option<u64>,
    #[command(flatten)]
    pub after: After,
}

#[derive(Args, Debug)]
pub struct GetArgs {
    #[command(subcommand)]
    pub what: GetWhat,
}

#[derive(Subcommand, Debug)]
pub enum GetWhat {
    /// An element's value, else its name
    #[command(after_help = "\
Examples:
  mobipilot get text @e5
  mobipilot get text '#login-status'")]
    Text(ElementArg),
    /// A field's value
    #[command(after_help = "\
Examples:
  mobipilot get value @e2")]
    Value(ElementArg),
    /// An element's bounds in device points: x, y, width and height
    #[command(after_help = "\
Examples:
  mobipilot get box @e3")]
    Box(ElementArg),
    /// The text of the page Safari shows on a Simulator, with its address and title
    #[command(after_help = "\
Examples:
  mobipilot get page")]
    Page,
}

#[derive(Args, Debug)]
pub struct ElementArg {
    /// A ref or a selector
    pub target: String,
    #[arg(long, value_name = "MS", help = SELECTOR_TIMEOUT)]
    pub timeout: Option<u64>,
}

#[derive(Args, Debug)]
pub struct DiffArgs {
    #[command(subcommand)]
    pub what: DiffWhat,
}

#[derive(Subcommand, Debug)]
pub enum DiffWhat {
    /// Compare the screen with this session's last snapshot, element by element
    #[command(after_help = "\
Examples:
  mobipilot diff snapshot
  mobipilot --json diff snapshot")]
    Snapshot(DiffSnapshotArgs),
}

#[derive(Args, Debug)]
pub struct DiffSnapshotArgs {
    /// Without a last snapshot, list only elements with refs
    #[arg(short, long)]
    pub interactive: bool,
    /// Without a last snapshot, the deepest nesting level to list
    #[arg(short, long, value_name = "N")]
    pub depth: Option<u64>,
}

#[derive(Args, Debug)]
pub struct BatchArgs {
    /// Read a JSON array of argv arrays or command strings from a file
    #[arg(long, value_name = "PATH", conflicts_with = "commands")]
    pub file: Option<PathBuf>,
    /// Stop at the first command that fails
    #[arg(long)]
    pub bail: bool,
    /// Save a private local bundle with metadata from the first failed step
    #[arg(long, value_name = "DIR")]
    pub evidence_dir: Option<PathBuf>,
    /// Include one screenshot when the failed step's target can be identified (may contain sensitive UI)
    #[arg(long, requires = "evidence_dir")]
    pub evidence_screenshot: bool,
    /// Include bounded device logs since the session's last action (may contain sensitive data)
    #[arg(long, requires = "evidence_dir")]
    pub evidence_logs: bool,
    /// Commands as quoted strings, such as "snapshot -i"; without any, a JSON array of argv arrays on stdin
    #[arg(value_name = "COMMAND")]
    pub commands: Vec<String>,
}

#[derive(Args, Debug)]
pub struct SetArgs {
    #[command(subcommand)]
    pub what: SetWhat,
}

#[derive(Subcommand, Debug)]
pub enum SetWhat {
    /// The default timeout of this session's waiting commands, in ms, at most 600000
    #[command(after_help = "\
Examples:
  mobipilot set timeout 5000")]
    Timeout {
        /// Milliseconds
        ms: u64,
    },
}

#[derive(Args, Debug)]
pub struct HelpArgs {
    /// agent for the guide, or a command such as snapshot or get text
    #[arg(value_name = "TOPIC")]
    pub topic: Vec<String>,
}

#[derive(Args, Debug)]
pub struct ReportArgs {
    #[command(subcommand)]
    pub what: ReportWhat,
}

#[derive(Subcommand, Debug)]
pub enum ReportWhat {
    /// Record one step of a case
    Add(ReportAdd),
    /// Print the Markdown of one case or every case
    Show(ReportShow),
}

#[derive(Args, Debug)]
pub struct ReportAdd {
    /// The case's name: letters, digits, `_`, `-` and `.`
    #[arg(long)]
    pub case: String,
    /// What was done
    #[arg(long)]
    pub step: String,
    /// What should happen
    #[arg(long)]
    pub expected: String,
    /// What happened
    #[arg(long)]
    pub actual: String,
    /// The verdict
    #[arg(long, value_parser = ["PASS", "FAIL", "BLOCKED"], ignore_case = true)]
    pub result: String,
    /// Save a screenshot as evidence
    #[arg(long)]
    pub screenshot: bool,
    /// Save the target's recent log lines as evidence
    #[arg(long)]
    pub logs: bool,
    /// With --logs, only this Android package or Simulator process
    #[arg(long, value_name = "APP", requires = "logs")]
    pub app: Option<String>,
    /// The report's directory [default: MOBIPILOT_REPORT_DIR, else ./mobipilot-report]
    #[arg(long, value_name = "DIR")]
    pub dir: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct ReportShow {
    /// One case [default: every case in the directory]
    #[arg(long)]
    pub case: Option<String>,
    /// Also write the Markdown to this file
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
    /// The report's directory [default: MOBIPILOT_REPORT_DIR, else ./mobipilot-report]
    #[arg(long, value_name = "DIR")]
    pub dir: Option<PathBuf>,
}
