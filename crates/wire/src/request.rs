//! The request line: the envelope ([`Request`]) and one struct of
//! parameters per action ([`Command`]), under the names the daemon reads.
//! The parameters sit at the line's top level beside the envelope's fields,
//! as agent-browser's requests carry them.
//!
//! Every parameter's default is in its type, so a request that gives none,
//! as Codex calls a tool with `{}`, reads as the daemon reads it; a request
//! leaves a parameter at its default out of the line it serializes to, which
//! the daemon reads the same. A key the action does not take is ignored.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Checkpoint;
use crate::param::{self, Param};

/// How long `wait` with `settle` waits for quiet by default, in
/// milliseconds: the mirror's quiet window.
pub const QUIET_MS: u64 = 200;

/// How far `swipe` and `scroll` move by default, in points, as
/// agent-browser's 300 pixels.
pub const DISTANCE: u16 = 300;

/// How long a swipe's stroke takes by default, in milliseconds.
pub const SWIPE_MS: u64 = 300;

/// A screenshot's default JPEG quality.
pub const QUALITY: u64 = 80;

/// A screenshot's default longest edge, in pixels.
pub const MAX_DIMENSION: u64 = 1000;

/// One request line: its envelope and its action with the action's
/// parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    /// Echoed in the reply; agent-browser's CLI sends `r` and a number.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub id: Value,
    /// The session whose claims, refs, diff baselines and default timeout
    /// the request uses.
    #[serde(
        default = "param::default_session",
        deserialize_with = "param::session"
    )]
    pub session: String,
    /// The target: a Simulator UDID or adb serial as `devices` lists it, or
    /// a target's name.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub device: Option<String>,
    /// The target's platform: `ios` or `android`.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub platform: Option<String>,
    /// Take the target over from the session that holds it.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub force: bool,
    /// The timeout of a waiting command that names none, in milliseconds,
    /// when its session has set none; 10000 without it.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    pub default_timeout: Param<Option<u64>>,
    /// Request one atomic action + postcondition/observation on the same target worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_step: Option<crate::AfterStep>,
    #[serde(flatten)]
    pub command: Command,
}

impl Request {
    /// A request for `command` in the default session, without an id.
    pub fn new(command: Command) -> Request {
        Request {
            id: Value::Null,
            session: param::default_session(),
            device: None,
            platform: None,
            force: false,
            default_timeout: Param::default(),
            after_step: None,
            command,
        }
    }
}

/// An action with its parameters, the line's `action` naming it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Command {
    Batch(crate::Batch),
    VerifiedStep(crate::StepSpec),
    Status(Status),
    Devices(Devices),
    DeviceRelease(DeviceRelease),
    DeviceAcquire(DeviceAcquire),
    Close(Close),
    Cancel(Cancel),
    SetTimeout(SetTimeout),
    Doctor(Doctor),
    Capabilities(Capabilities),
    Open(Open),
    Link(Link),
    Snapshot(Snapshot),
    DiffSnapshot(DiffSnapshot),
    Get(Get),
    Wait(Wait),
    Screenshot(Screenshot),
    Ocr(Ocr),
    Logs(Logs),
    Clipboard(Clipboard),
    Location(Location),
    Click(Click),
    Checkpoint(Checkpoint),
    Fill(Fill),
    #[serde(rename = "type")]
    Type(TypeText),
    Press(Press),
    Swipe(Swipe),
    Scroll(Scroll),
    Shutdown(Shutdown),
}

impl Command {
    /// Every action's name, as a line's `action` gives it.
    pub const ACTIONS: [&'static str; 30] = [
        "verified_step",
        "batch",
        "status",
        "devices",
        "device_release",
        "device_acquire",
        "close",
        "cancel",
        "set_timeout",
        "doctor",
        "capabilities",
        "open",
        "link",
        "snapshot",
        "diff_snapshot",
        "get",
        "wait",
        "screenshot",
        "ocr",
        "logs",
        "clipboard",
        "location",
        "click",
        "checkpoint",
        "fill",
        "type",
        "press",
        "swipe",
        "scroll",
        "shutdown",
    ];

    /// The action's name, as the line's `action` gives it.
    pub fn action(&self) -> &'static str {
        match self {
            Command::Batch(_) => "batch",
            Command::VerifiedStep(_) => "verified_step",
            Command::Status(_) => "status",
            Command::Devices(_) => "devices",
            Command::DeviceRelease(_) => "device_release",
            Command::DeviceAcquire(_) => "device_acquire",
            Command::Close(_) => "close",
            Command::Cancel(_) => "cancel",
            Command::SetTimeout(_) => "set_timeout",
            Command::Doctor(_) => "doctor",
            Command::Capabilities(_) => "capabilities",
            Command::Open(_) => "open",
            Command::Link(_) => "link",
            Command::Snapshot(_) => "snapshot",
            Command::DiffSnapshot(_) => "diff_snapshot",
            Command::Get(_) => "get",
            Command::Wait(_) => "wait",
            Command::Screenshot(_) => "screenshot",
            Command::Ocr(_) => "ocr",
            Command::Logs(_) => "logs",
            Command::Clipboard(_) => "clipboard",
            Command::Location(_) => "location",
            Command::Click(_) => "click",
            Command::Checkpoint(_) => "checkpoint",
            Command::Fill(_) => "fill",
            Command::Type(_) => "type",
            Command::Press(_) => "press",
            Command::Swipe(_) => "swipe",
            Command::Scroll(_) => "scroll",
            Command::Shutdown(_) => "shutdown",
        }
    }
}

/// `status`: the daemon, its targets and its sessions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Status {}

/// `devices`: the connected devices, emulators and Simulators, those of the
/// request's `platform` when it names one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Devices {}

/// Release claims without stopping apps. Stale claims have been idle for 5 minutes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct DeviceRelease {
    /// Release claims idle for at least 5 minutes, excluding commands in flight.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub stale: bool,
}

/// `device_acquire`: claims a free target for the session, queueing behind
/// earlier requests when none is free, or creates a Simulator of its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
#[serde(rename_all = "camelCase")]
pub struct DeviceAcquire {
    /// How long to queue for a free target, in milliseconds; without it,
    /// fail at once when none is free.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub wait: Param<Option<u64>>,
    /// Create a Simulator for this session, booted and claimed, and delete
    /// it when the session releases it or the daemon exits.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub new_simulator: bool,
    /// With `newSimulator`: the device type, such as `iPhone 16 Pro`; that of
    /// an existing iPhone Simulator without it.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub device_type: Option<String>,
}

/// `close`: stops the app the session opened and releases its target, or
/// with `keep` releases the target and leaves the app running.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Close {
    /// Release the target without stopping the app, which keeps running
    /// for the next session to attach to.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub keep: bool,
}

/// `cancel`: ends the session's command in flight on the targets it holds,
/// which fails with `cancelled`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Cancel {}

/// `set_timeout`: sets the session's default timeout for waiting commands.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct SetTimeout {
    /// The timeout of the session's waiting commands, in milliseconds, at
    /// most 600000.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!default, with = "u64"))]
    pub ms: Param<Option<u64>>,
}

/// `doctor`: the daemon's identity, drivers and compatibility table.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Doctor {}

/// `capabilities`: what each connected target supports.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Capabilities {}

/// `open`: launches an app and claims its target for the session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Open {
    /// Require the app to be foreground before the timeout, otherwise fail.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub wait: bool,
    /// The app: an Android package or an iOS bundle id.
    #[serde(
        default,
        deserialize_with = "param::needed",
        skip_serializing_if = "String::is_empty"
    )]
    #[cfg_attr(feature = "schema", schemars(!default))]
    pub app: String,
    /// Restart the app if it is running.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub relaunch: bool,
    /// Launch environment variables as `KEY=VALUE`; intent string extras on
    /// Android.
    #[serde(
        default,
        deserialize_with = "param::list",
        skip_serializing_if = "Param::is_empty"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub env: Param<Vec<String>>,
    /// The longest wait for the app's launch and first tree, then its
    /// settling, in milliseconds; without it, the session's timeout for the
    /// launch and the tree, then 3000 to settle.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub timeout: Param<Option<u64>>,
}

/// `link`: delivers a URL to the target, confirms the `Open in` alert of an
/// iOS Simulator and settles the screen it leads to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
#[serde(rename_all = "camelCase")]
pub struct Link {
    /// The URL: a custom scheme such as `myapp://orders`, or an `https`
    /// link.
    #[serde(
        default,
        deserialize_with = "param::needed",
        skip_serializing_if = "String::is_empty"
    )]
    #[cfg_attr(feature = "schema", schemars(!default))]
    pub url: String,
    /// The app to open it in: an Android package, which `am start -p`
    /// restricts the intent to; on iOS the app the session names for it.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub app: Option<String>,
    /// Leave the iOS `Open in` alert in front instead of confirming it.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub no_confirm: bool,
    /// The link is expected to change nothing (it leads to the screen
    /// already in front): succeed when nothing changed, fail with
    /// `unexpected_change` when something did.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub expect_noop: bool,
    /// Require a visible destination selector, even if the app is already
    /// on that screen. Does not re-deliver the URL. Mutually exclusive with expectNoop.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub wait_for: Option<String>,
    /// Settle on tree changes alone, ignoring frames, as `wait --tree-only`
    /// does: for a screen whose animations keep the frames changing.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub tree_only: bool,
    /// The longest wait for the link's first effect and the screen's
    /// settling, in milliseconds; without it, 3000 to settle.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub timeout: Param<Option<u64>>,
}

/// `snapshot`: the screen's elements, one per line with role, name and ref.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// Include center-point hints for actionable nodes with no accessible name.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub hints: bool,
    /// List only elements with refs: actionable elements and named
    /// headings, cells and list items.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub interactive: bool,
    /// The deepest nesting level to list.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub max_depth: Param<Option<u64>>,
    /// List only the subtree under the element this selector or ref names,
    /// depths counted from it; not with `delta`.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub scope: Option<String>,
    /// Answer with the delta against the session's last delta snapshot.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub delta: bool,
    /// With `delta`, send the whole listing.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub full: bool,
    /// Read without keeping the listing as the session's last snapshot or
    /// its refs (the CLI's `--record` looks at an element this way). Not in
    /// the published schema.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub peek: bool,
}

/// `diff_snapshot`: the screen compared with the session's last snapshot.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
#[serde(rename_all = "camelCase")]
pub struct DiffSnapshot {
    /// Without a last snapshot, list only elements with refs.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub interactive: bool,
    /// Without a last snapshot, the deepest nesting level to list.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub max_depth: Param<Option<u64>>,
}

/// `get`: an element's text, value or bounds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Get {
    /// What to read: `text` (the element's value, else its name), `value`,
    /// `box` (its bounds in points), or `page` (the text of the page Safari
    /// shows on a Simulator, which takes no element).
    #[serde(
        default,
        deserialize_with = "param::needed",
        skip_serializing_if = "String::is_empty"
    )]
    #[cfg_attr(feature = "schema", schemars(!default))]
    pub what: String,
    /// The element: a ref such as `@e3`, or a selector (`#id`, `text=...`,
    /// `text==...`, `text~=REGEX`, `role=...`). Not for `page`.
    #[serde(
        default,
        deserialize_with = "param::needed",
        skip_serializing_if = "String::is_empty"
    )]
    pub target: String,
    /// The longest wait for a selector's element, in milliseconds; the
    /// session's default without it, else 10000.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub timeout: Param<Option<u64>>,
}

/// `wait`: waits some milliseconds, for the screen to settle or to change,
/// or for an element or a text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
#[serde(rename_all = "camelCase")]
pub struct Wait {
    /// Wait for any one of these nonempty texts (OR); visible/enabled states only.
    #[serde(
        default,
        deserialize_with = "param::list",
        skip_serializing_if = "Param::is_empty"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub any_text: Param<Vec<String>>,
    /// Wait this many milliseconds.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub ms: Param<Option<u64>>,
    /// Wait until neither the tree nor the frames change for the quiet
    /// window.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub settle: bool,
    /// The quiet window of `settle`, in milliseconds.
    #[serde(
        default = "param::whole::<QUIET_MS>",
        deserialize_with = "param::whole_or::<_, QUIET_MS>",
        skip_serializing_if = "param::is_whole::<QUIET_MS>"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub quiet: Param<u64>,
    /// With `settle`, settle on tree changes alone, ignoring frames, as for
    /// video.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub tree_only: bool,
    /// Wait until the listing, in the options of the session's last
    /// snapshot, changes from the one that snapshot showed, and answer with
    /// the delta that `snapshot` with `delta` gives; a change the listing
    /// does not show leaves it waiting.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub change: bool,
    /// With `change`, end the wait at a frame change too, for a canvas, a
    /// map or a screen the tree does not describe, whose listing may then
    /// be unchanged.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub frames: bool,
    /// Wait for an element whose name or value contains this text.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub text: Option<String>,
    /// Wait for this element: a ref or a selector.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub target: Option<String>,
    /// What to wait for: `visible`, `hidden` or `enabled` on screen, or
    /// `attached` or `detached` in the tree, in view or not.
    #[serde(
        default = "param::visible",
        deserialize_with = "param::visible_or",
        skip_serializing_if = "param::is_visible"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub state: String,
    /// The longest wait, in milliseconds: the session's default without it,
    /// else 10000, and 3000 with `settle`.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub timeout: Param<Option<u64>>,
}

impl Default for Wait {
    fn default() -> Self {
        Wait {
            any_text: Param::default(),
            ms: Param::default(),
            settle: false,
            quiet: param::whole::<QUIET_MS>(),
            tree_only: false,
            change: false,
            frames: false,
            text: None,
            target: None,
            state: param::visible(),
            timeout: Param::default(),
        }
    }
}

/// `screenshot`: saves the screen as a JPEG, or returns it in the reply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
#[serde(rename_all = "camelCase")]
pub struct Screenshot {
    /// Where to save the image; a new file in the temporary directory
    /// without it.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub path: Option<String>,
    /// The JPEG quality, 1 to 100.
    #[serde(
        default = "param::whole::<QUALITY>",
        deserialize_with = "param::whole_or::<_, QUALITY>",
        skip_serializing_if = "param::is_whole::<QUALITY>"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub quality: Param<u64>,
    /// The image's longest edge, in pixels.
    #[serde(
        default = "param::whole::<MAX_DIMENSION>",
        deserialize_with = "param::whole_or::<_, MAX_DIMENSION>",
        skip_serializing_if = "param::is_whole::<MAX_DIMENSION>"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub max_dimension: Param<u64>,
    /// Return the image in the reply, base64-encoded, beside the file when
    /// `path` names one; without `path`, write no file.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub inline: bool,
    /// Compare the screen with this baseline image (a PNG or a JPEG, such
    /// as an earlier screenshot): the screenshot is taken at the baseline's
    /// size, and the command fails with `screenshot_differs` when more than
    /// `threshold` percent of the pixels changed. A picture of the changes
    /// is written beside the screenshot.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub diff: Option<String>,
    /// With `diff`: the share of changed pixels, in percent, that still
    /// passes; 0.1 without it.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub threshold: Param<Option<f64>>,
    /// With `diff`: parts of the screen to leave out, each `X,Y,W,H` in
    /// device points, such as the status bar's clock.
    #[serde(
        default,
        deserialize_with = "param::list",
        skip_serializing_if = "Param::is_empty"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub ignore: Param<Vec<String>>,
}

impl Default for Screenshot {
    fn default() -> Self {
        Screenshot {
            path: None,
            quality: param::whole::<QUALITY>(),
            max_dimension: param::whole::<MAX_DIMENSION>(),
            inline: false,
            diff: None,
            threshold: Param::default(),
            ignore: Param::default(),
        }
    }
}

/// `ocr`: reads the text on the screen from a screenshot, each item with
/// its box in device points. Slow, so only when asked for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
#[serde(rename_all = "camelCase")]
pub struct Ocr {
    /// `fast` or `accurate`; `accurate` without it.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub level: Option<String>,
    /// Read only this part of the screen, `X,Y,W,H` in device points; cheaper
    /// than the whole screen.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub region: Option<String>,
}

/// `logs`: the target's recent log lines, newest last: logcat on Android,
/// the unified log on a Simulator.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
#[serde(rename_all = "camelCase")]
pub struct Logs {
    /// Only this app's lines: an Android package or an iOS process name.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub app: Option<String>,
    /// Keep only lines containing this text, case ignored.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub grep: Option<String>,
    /// How many lines to return at most, the newest; 100 without it.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub lines: Param<Option<u64>>,
    /// Only crashes: Android's crash buffer, a Simulator's fatal and error
    /// lines. Use it after an action that left the screen unchanged, to see
    /// whether the app died.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub crashes: bool,
    /// Only the lines logged since this session's last click, fill, type,
    /// press, swipe or scroll, by the host's clock (a phone whose clock is
    /// off shows the wrong window). Fails when the session has done none.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub since_last_action: bool,
}

/// `clipboard`: reads the target's clipboard, or sets it to `text`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
#[serde(rename_all = "camelCase")]
pub struct Clipboard {
    /// The text to put on the clipboard; without it, the clipboard is read.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub text: Option<String>,
}

/// `location`: sets the target's GPS position.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
#[serde(rename_all = "camelCase")]
pub struct Location {
    /// `LAT,LON` in decimal degrees, such as `21.0278,105.8342`.
    #[serde(
        default,
        deserialize_with = "param::needed",
        skip_serializing_if = "String::is_empty"
    )]
    #[cfg_attr(feature = "schema", schemars(!default))]
    pub position: String,
}

/// `click`: taps an element or a point, and replies once the tap's first
/// frame change and tree delta have come.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Click {
    /// Observe this text after dispatch before settling, up to three seconds; must be absent before the tap.
    #[serde(
        rename = "expectTransient",
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub expect_transient: Option<String>,
    /// Interpret x/y in the session's last screenshot pixels, not device points.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub pixels: bool,
    /// The element: a ref such as `@e3`, or a selector (`#id`, `text=...`,
    /// `text==...`, `text~=REGEX`, `role=...`); not given when `x` and `y` give a point.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub target: Option<String>,
    /// The point's x in device points, with `y`.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub x: Param<Option<f64>>,
    /// The point's y in device points, with `x`.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub y: Param<Option<f64>>,
    /// Hold that long, in milliseconds: a long press.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub hold: Param<Option<u64>>,
    /// After the usual watch, keep waiting for the app's response (a
    /// network answer, say) up to this many milliseconds after the tap, 5000
    /// is a fair bound, at most 30000: until the screen has changed and then
    /// rested, tree and frames, for 500 ms with no progress indicator, busy
    /// control or loading text showing. The reply says `no response within
    /// N ms` when it did not come.
    #[serde(
        rename = "waitResponse",
        default,
        skip_serializing_if = "Param::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub wait_response: Param<Option<u64>>,
    /// The longest wait for a selector's element, in milliseconds; the
    /// session's default without it, else 10000.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub timeout: Param<Option<u64>>,
}

/// `fill`: clears a text field, enters the text and reads it back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Fill {
    /// The field: a ref or a selector.
    #[serde(
        default,
        deserialize_with = "param::needed",
        skip_serializing_if = "String::is_empty"
    )]
    #[cfg_attr(feature = "schema", schemars(!default))]
    pub target: String,
    /// The text that replaces the field's content; empty clears it.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!default, required))]
    pub text: Option<String>,
    /// The text is a secret: the reply, its warnings and the daemon's log
    /// show `••••••` where it appears, and no read-back text is returned.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub secret: bool,
    /// Take every line break out of the text before it goes in, so that it
    /// cannot press the field's return key and submit the form; the reply
    /// warns how many were removed. Without it a line break is typed.
    #[serde(
        rename = "noSubmit",
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub no_submit: bool,
    /// The longest wait for a selector's element, in milliseconds; the
    /// session's default without it, else 10000.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub timeout: Param<Option<u64>>,
}

/// `type`: types text as key events into an element, or into the focused
/// field, keeping what the field holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct TypeText {
    /// The text is a secret: the reply, its warnings and the daemon's log
    /// show `••••••` where it appears, and no read-back text is returned.
    #[serde(
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub secret: bool,
    /// Verify each character on a readable unmasked field and retry one unchanged prefix once.
    #[serde(
        rename = "verifyEach",
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub verify_each: bool,
    /// Do not verify the typed text or retry an entry that left the field unchanged (type verifies a readable field by default).
    #[serde(
        rename = "noVerify",
        default,
        deserialize_with = "param::flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub no_verify: bool,
    /// Delay between characters in milliseconds; absent or zero sends one text event.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub delay: Param<Option<u64>>,
    /// The text to type.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!default, required))]
    pub text: Option<String>,
    /// The field: a ref or a selector; the focused field without it.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub target: Option<String>,
    /// The longest wait for a selector's element, in milliseconds; the
    /// session's default without it, else 10000.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub timeout: Param<Option<u64>>,
}

/// `press`: presses a key.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Press {
    /// A key name such as `Enter`, `Back` or `Home`, `HideKeyboard` to close
    /// the on-screen keyboard without submitting, a letter or digit,
    /// modifiers joined with `+` as in `Control+a`, or a platform key code.
    #[serde(
        default,
        deserialize_with = "param::needed",
        skip_serializing_if = "String::is_empty"
    )]
    #[cfg_attr(feature = "schema", schemars(!default))]
    pub key: String,
}

/// `swipe`: moves the finger in a direction from the screen's center, or
/// between two points.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Swipe {
    /// The finger's direction: `up`, `down`, `left` or `right`; `up` moves
    /// the content up and shows what is below.
    #[serde(
        default = "param::up",
        deserialize_with = "param::up_or",
        skip_serializing_if = "param::is_up"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub direction: String,
    /// How far the finger moves in `direction`, in points.
    #[serde(
        default = "param::points::<DISTANCE>",
        deserialize_with = "param::points_or::<_, DISTANCE>",
        skip_serializing_if = "param::is_points::<DISTANCE>"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub distance: Param<f64>,
    /// Where the stroke starts, `[x, y]` in points, with `to`, instead of a
    /// direction.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub from: Param<Option<[f64; 2]>>,
    /// Where the stroke ends, `[x, y]` in points, with `from`.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub to: Param<Option<[f64; 2]>>,
    /// How long the stroke takes, in milliseconds.
    #[serde(
        default = "param::whole::<SWIPE_MS>",
        deserialize_with = "param::whole_or::<_, SWIPE_MS>",
        skip_serializing_if = "param::is_whole::<SWIPE_MS>"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub duration: Param<u64>,
}

impl Default for Swipe {
    fn default() -> Self {
        Swipe {
            direction: param::up(),
            distance: param::points::<DISTANCE>(),
            from: Param::default(),
            to: Param::default(),
            duration: param::whole::<SWIPE_MS>(),
        }
    }
}

/// `scroll`: scrolls the content, or until an element is mostly in view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Scroll {
    /// The content's direction: `up`, `down`, `left` or `right`; `down`
    /// shows what is below.
    #[serde(
        default = "param::down",
        deserialize_with = "param::down_or",
        skip_serializing_if = "param::is_down"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub direction: String,
    /// How far the content moves, in points; with `until`, the longest
    /// stroke.
    #[serde(
        default = "param::points::<DISTANCE>",
        deserialize_with = "param::points_or::<_, DISTANCE>",
        skip_serializing_if = "param::is_points::<DISTANCE>"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub amount: Param<f64>,
    /// Scroll inside this element, a ref or a selector, instead of the
    /// screen.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub target: Option<String>,
    /// Scroll until this element, a ref or a selector, is mostly in view.
    #[serde(
        default,
        deserialize_with = "param::text",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub until: Option<String>,
    /// The longest wait for `target` and `until`, in milliseconds; the
    /// session's default without it, else 10000.
    #[serde(default, skip_serializing_if = "Param::is_none")]
    #[cfg_attr(feature = "schema", schemars(!skip_serializing_if))]
    pub timeout: Param<Option<u64>>,
}

impl Default for Scroll {
    fn default() -> Self {
        Scroll {
            direction: param::down(),
            amount: param::points::<DISTANCE>(),
            target: None,
            until: None,
            timeout: Param::default(),
        }
    }
}

/// `shutdown`: stops the daemon's targets, then the daemon.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(transform = crate::param::soft_wraps))]
pub struct Shutdown {}
