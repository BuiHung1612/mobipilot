# Driving the fork safely and efficiently

The current binaries are `mobipilot` and `mobipilot-daemon`; environment variables use `MOBIPILOT_*`. Old wrappers that point at `mobile-agent` binaries do not test this checkout.

## New machine: install and run

No wrapper is needed; wrappers were only local scaffolding.

- Install: `brew tap BuiHung1612/tap && brew install mobipilot` (macOS arm64), or `scripts/install.sh`, which puts `mobipilot`, `mobipilot-daemon` and `mobipilot-mcp` in `~/.local/bin` (needs a published release; until one exists, build with the section below and put `target/release` on `PATH`). The CLI finds the daemon beside itself, so `MOBIPILOT_DAEMON_BIN` is unnecessary.
- Run: `mobipilot devices`, then `mobipilot --device <UDID> snapshot -i`.
- Parallel agents, one device each: always pass the exact `--device`; device sessions already isolate refs, claims and cancel. For crash isolation too, give each agent its own daemon: `export MOBIPILOT_SOCKET_DIR=/tmp/mp-<agent>` once in that agent's shell.

## Build and verify

- Use `cargo ... -j2`, one build at a time on a shared host.
- If an older Android SDK proto fails on `platform_config`, set `MOBIPILOT_EMULATOR_PROTO=$PWD/crates/android/proto/emulator_controller.proto`.
- A host without Kotlin can use `SKIP_AGENT_BUILD=1`. That daemon embeds no Android agent; real Android use then needs a prebuilt jar. Do not report this as a full Android build.
- To build one platform only, use the daemon's features: `cargo check -p mobipilot-daemon --no-default-features --features android` (also `ios`, the physical iPhone driver, and `simulator`; combine them with commas). All three are on by default, so a plain build, `just` recipe, test run or release has every platform. A daemon built without one registers no driver for it, and `doctor` and `devices` say `not built in`; `MOBIPILOT_DRIVERS` naming it refuses to start, and a command with that `--platform` fails with `platform_not_built`. Run the whole suite with `cargo test -j2 --workspace --features mobipilot-daemon/fake-driver`, keeping the platform defaults enabled: the tests that name a platform's crate need it (`required-features`), and fake iPhones need `ios`. `just platforms` checks each combination.
- Unit/fake-driver tests do not prove behavior on a running app. Verify data, focus and the result of an action, rather than only `accepted=true` or a visible destination.

## Device and session scope

Run `devices` first; choose an already running device and consistently pass its exact UDID/serial. In a git worktree the default session is `worktree:<absolute-root>:device:<ID>` with an explicit device, else `worktree:<absolute-root>:default`; outside git it is `device:<ID>` or `default`. Refs, claims and cancel scope are isolated by worktree and device. Explicit `--session NAME` (including `default`) overrides this, also in a batch. Device aliases are not canonicalized to IDs; use the exact ID to avoid creating separate names for one device.

`device release` releases your session's claims without stopping apps; `device release --stale` releases claims idle for at least five minutes (or with no session record), excluding commands in flight. Pass an exact `--device ID` to narrow it. A dead client's session is reclaimed after the idle threshold; CLI processes are short-lived, so process exit alone does not mean a session is dead. `open APP --wait --timeout MS` requires the app's foreground tree or fails with `not_in_front`.

Simulator attach verifies Reduce Motion on and password AutoFill off before the first tree read. `MOBIPILOT_SIMULATOR_PREFS=0` on the daemon leaves these settings untouched. `doctor` reports each attempted target and `status` reports the attached target's result. The stored preferences persist after detach; they do not prove that every app honors Reduce Motion or that a running app has refreshed its cached AutoFill setting.

The daemon remains shared to avoid multiplying connections and memory. Device sessions do not isolate process crashes. For process isolation, set a private `MOBIPILOT_SOCKET_DIR` and keep it consistent. Only `shutdown` a daemon you own. Never run two agents against the same account/device concurrently.

## Read, act, verify

- Start with `snapshot -i`; `snapshot --since last` or `snapshot --delta` prints changes. Refs can change after typing, keyboard transitions, sheet changes and navigation.
- Every snapshot warns about a detected modal covering the page and a visible keyboard, including diff snapshots. Missing AX controls remain missing; warnings cannot reconstruct them.
- `snapshot --hints` names unnamed actionable controls and gives centers in device points (first 10). Prefer a current ref. A `sibling_collision` warns about identity/position ambiguity, not necessarily visual coverage.
- Use `role=textbox text=Email` to distinguish an input from its label. Use `nth=2 role=button text==Delete` for the second targetable match, or `text=Delete#2`. Indices follow the current tree and do not survive reordering. `text==Delete#2` is a literal exact label.
- Coordinate taps are explicit: `tap --points 120,240`. For screenshot coordinates, first take `screenshot`, then `tap --pixels 126,251`. Pixel coordinates refer to this session's last screenshot dimensions, including downscaling, not the panel's native pixels. A changed screen size requires a fresh screenshot. Never reuse coordinates across a keyboard/layout change.

## OCR: only when the tree has nothing to read

`mobipilot ocr` takes a screenshot and reads its text with Apple's Vision framework, so the daemon's host must be a Mac (`ocr_unavailable` elsewhere); any device that screenshots works. Use it when `snapshot -i` shows no usable controls: a canvas, a game, a WebView, custom-drawn UI. Where the tree works, use `snapshot`; there is no automatic fallback, you decide when to call `ocr`.

- It is slow: a tree read is 10 to 50 ms, `ocr` is hundreds of milliseconds (measured on a Mac, 2000 px image of a dense screen: `accurate` about 280 ms warm and 560 ms cold, `fast` about 115 ms, half the screen about half). It never runs inside `snapshot`, `click`, `batch` expectations or any other command.
- `--level accurate` is the default: `fast` found 66 of 113 lines on the dense screen and none at all from a 1000 px image, so use it only for large text. `--region X,Y,W,H` (device points) reads part of the screen and costs less.
- Each line is `"text" box x,y,w,h center cx,cy` in DEVICE POINTS, not screenshot pixels, whatever size the image had: `tap --points CX,CY` takes the center as printed. Boxes are the text's, not elements': the tap target may be another element beside the text, such as an icon above its label (on an iPhone home screen the center of a label did not launch the app, which showed `hit generic`, while the icon above it did). Prefer a `snapshot` ref, or `open` by bundle id, where there is one; otherwise tap, verify the result as for any coordinate tap, and re-run `ocr` after the screen changes.
- The first `ocr` after boot or heavy load can take a minute (Vision compiles its model: 71 s once on an iPhone SE run), longer than the CLI's 30 s default; set `MOBIPILOT_DEFAULT_TIMEOUT` (ms). `ocr failed ... e5rtError` or `CRImageReaderError` means the Mac is overloaded or short of memory; wait and retry.
- `press home` through `dtuhidd` is flaky on some iPhones (worked 2 of 3 times on an iPhone SE, iOS 18.5) and replies Done on dispatch alone; verify with a snapshot, or start the daemon with `MOBIPILOT_IOS_INPUT=runner`.

## Logs, clipboard, location and visual checks

- `logs [--crashes] [--app ID] [--grep TEXT] [--lines N]`: read this after an action that changed nothing, since the app may have died. Android reads logcat (`--crashes` is its crash buffer; `--app` takes a package). A Simulator gives its unified log since the attach, from a `log stream` the daemon keeps (`log show` took minutes on a loaded host); `--app` takes a process name. A physical iPhone has `unsupported`.
- `clipboard [TEXT]` reads or sets the clipboard on an iOS Simulator only; Android has no shell command for it (API 36 answers "No shell command implementation") and a physical iPhone is `unsupported`. `location LAT,LON` sets an Android emulator's GPS through `adb emu geo fix` (not run against a real emulator yet) and a Simulator's through `simctl location`.
- `screenshot --diff BASELINE.png [--threshold PCT] [--ignore X,Y,W,H]` takes the screenshot at the baseline's size and fails with `screenshot_differs` when more than PCT percent of the pixels (0.1 by default) differ by more than 24 levels in a channel; the message gives the box of the changes in device points, and a picture of them (red) is written beside the screenshot. Ignore a clock or an animation with `--ignore`. A baseline from another device, orientation or scale fails on size. Save one with `screenshot baseline.png`.

## Many agents on one host: acquire a device

`device acquire` claims the first booted device nobody holds (narrow it with `--platform` or `--device`) and prints its id; pass that id as `--device` afterwards. Without `--wait MS` it fails at once with `no_free_target`, naming each holder; with it, requests queue first come, first served. `device acquire --new-simulator [--type 'iPhone 16 Pro']` creates a Simulator named `mobipilot-lease-*`, boots it (up to 180 s) and claims it; `device release`, `close` or the daemon's exit delete it, and only a Simulator with that name is ever deleted. A daemon that crashes leaves its leased Simulators behind: `xcrun simctl delete` them. The queue and the claims are per daemon, so agents with private `MOBIPILOT_SOCKET_DIR`s do not see one another's claims. Booting Simulators is heavy: do not create several on a loaded host.

## Wireless Android

`device pair HOST:PORT CODE` and `device connect HOST:PORT` (the IP address and port from the phone's Wireless debugging screen; pairing and connecting use different ports) ask the adb server on this host, which never gets started for you. On macOS the server has the Local Network permission of the app that started it, and `No route to host` while `nc` reaches the phone means that app has none: allow your terminal app in System Settings > Privacy & Security > Local Network, `adb kill-server`, and connect from that terminal. Do not run `adb` from another app (an agent's shell, an editor) meanwhile, since the first adb command starts the server under that app. The daemon never starts an adb server.

## Text and keyboards

- `fill TARGET TEXT` replaces; `type [TARGET] TEXT` enters keys at the caret and replaces selected text; it appends only when the caret is at the end. Read-back warnings, `verified=false` or missing verification are not a pass. A field that formats or filters text may correctly trigger `text_mismatch`; inspect it before continuing.
- `type --delay 80 123456` paces keys. `type --verify-each TARGET 123456` checks every prefix and retries one character only when the previous prefix is unchanged. It requires an exposed, unmasked field value; hidden OTP fields or fields without a readable initial value are rejected before text entry. It stops before later characters on an unverifiable result. It is not a general OTP recovery guarantee.
- `keyboard status` prints `visible`/`hidden`. `keyboard hide` (`dismiss`) sends Android Back or iOS Escape only when a keyboard is detected, then checks it disappeared. It never sends Return, which could submit a form. If the keyboard remains, use the app's explicit close control.
- Long/Unicode fill may use the clipboard on iOS and show the paste banner. US-keyboard `type` cannot synthesize arbitrary Unicode. Do not replace working Unicode paste with guessed key presses.

## Waits, alerts and permissions

- `wait --stable --quiet 200` waits for the AX tree alone; animations can continue. `wait --settle` considers frames too, except Android's scrcpy frames, which time the first change only (Frames: on or off). Neither proves backend data is final.
- Repeat `--text` for OR: `wait --text Success --text Error --timeout 5000`. Multi-text waits support visible/enabled states only. `wait --ms 1500`, `wait 1500`, and `sleep 1500` are equivalent and work inside batch.
- `click TARGET --expect-transient 'Saved'` observes new text during the dispatch watch, before post-action settling can lose a toast (up to 3 seconds). The text must be absent beforehand. A timeout explicitly says the tap was already dispatched: inspect before replaying it. Toast text absent from AX cannot be detected this way.
- `alert accept 'Allow While Using App'` / `alert dismiss 'Don’t Allow'` requires the exact explicit button label and a detected system dialog. The verb never guesses consent. Do not tap through a modal.
- `--device <UDID> permission grant photos com.example.app` and `permission reset photos com.example.app` are iOS Simulator/macOS operations. Reset always requires a bundle ID; it never resets other apps. Supported services are validated against the workflow's allowlist. This host's simctl does not expose camera/notifications here. Privacy changes may terminate the app; relaunch before continuing.
- Snapshot readiness failures (`no_foreground`, `foreground_changed`, `snapshot_failed`, `busy`) get at most one read retry after 150ms. Inputs, cancellation and permanent `tree_read_failed` errors are never replayed. This does not repair a dead AX process. A `disconnected` failure means the target's connection is gone (on a physical iPhone, a runner whose restart failed): the command in flight fails and is not replayed, the daemon detaches the target, and the next command attaches it again from scratch, so re-read the screen before acting.

## Frames: on or off

A frame stream tells the daemon the screen changed, from pixels instead of the accessibility tree. Check it with `status` (`frames: scrcpy video stream`, `the phone as a camera`, or `none`); a click's reply names `first frame change` only while frames are on.

- **Android** takes frames from scrcpy's server when its jar is installed (`brew install scrcpy`); `MOBIPILOT_ANDROID_FRAMES=off` turns them off, no jar means off. **iPhone** takes them from the camera when macOS has given the terminal the Camera permission, else from polled screenshots: `MOBIPILOT_IOS_FRAMES=auto|camera|screenshots`. Set the variable before the daemon starts, or `shutdown` and run again.
- **What on gives, measured:** a click reports that the screen changed sooner than the tree does: Android 159 ms against 784 ms (Micelle), 72 against 97 ms (launcher); iPhone SE 48 to 231 ms against 457 to 594 ms. On Android with scrcpy that is all it gives: the quiet window of `wait --settle`, `scroll` and a click's watch counts from the tree alone, because packets keep coming after the content stops moving. It did not make a command or the screen stable sooner, and fewer clicks said "no change" when the screen had changed (0 against 2 of 48; before that fix 2 against 4).
- **What on costs:** nothing measured on Android once the jar is there (no case ran longer than with frames off, 96 steps). On an iPhone the camera path needs the Camera permission and showed no gain over polled screenshots (54 against 29 pictures a second, 4 clicks per case).
- **Not measured:** screens whose tree does not change, such as a canvas, a game or a WebView, where frames may be the only signal; a whole task's time; the stream's CPU and battery use. On such a screen do not take a returned `settle` or a missing `no change` as proof: read the screenshot, `ocr` or `wait --text`.
- **Choose:** leave frames on (the default) when the jar or permission is there. Turn them off to rule out the stream when a screen reads oddly, or when you want the same numbers on a host without it. A result is data; confirm a state change with `snapshot`, `get` or `wait --text`, not with a frame signal.

## Fewer turns: batch and expect

Each model turn costs seconds; a daemon call costs milliseconds. Cut turns before you cut milliseconds.

- **Plan, then send.** When the next steps do not depend on reading the screen between them, send them together. Over MCP that is the `batch` tool: `steps: [{tool: "click", selector: "#add", expect: "Cart"}, {tool: "fill", selector: "#qty", text: "2"}, ...]`. In the CLI it is `mobipilot batch 'click #add --expect Cart' 'fill #qty 2'`. It runs in order, stops at the first failure (`bail: false` runs on), and ends with the screen's delta after the last step (`snapshot: false` leaves it out).
- **Guard each step with `expect` or `expectGone`.** After the action, the step waits up to 3 s for an element showing the text (or for none to show it). A mismatch fails with `expectation_failed`, names the text and gives the screen as it is, and the batch stops there, so one reply tells you where the plan broke and what to do next.
- **One action, one reply.** `click`, `fill`, `type`, `press`, `swipe`, `scroll`, `open` and `link` over MCP take `snapshot: true` to end their answer with the screen's delta, so no `snapshot` call follows.
- **Read the screen yourself only where the next step depends on it**: choosing among search results, reading a value, a screen you have not seen. Refs from before the batch are stale after it; take the refs from its final listing, or use stable `#id` and `text=` selectors inside it.

## Batches, tracing and secrets

Prefer argv arrays over shell strings. `batch --file commands.json` accepts either JSON argv arrays or JSON command strings; plain `batch` reads the same JSON from stdin. Example: `[["link","myapp://search?q=Rose Allure"],["wait","--stable"],["snapshot","-i"]]`. Links encode spaces. Use `--bail` to stop on any failure. A final snapshot makes the final state reviewable.

Batch parsing does not evaluate `$variables`, command substitutions or shell syntax. Put global flags after the command inside a quoted entry (e.g. `'open com.example.app --device ID'`), or use argv arrays. `--record FILE` writes the actions that succeeded as such a file, naming elements by `#id` or `role=... text==...` instead of refs; `fill`/`type --record-as VAR` records `${VAR}` and replay reads `VAR` from the environment, only for names the recording declares. Typed text is recorded only for a field that was identified and read back unmasked; otherwise it is a `${SECRET_N}` placeholder. `open --env` and `link` URLs with a query or fragment are not recorded. Replay substitutes `${NAME}` only for declared names and only in `fill`/`type` text. Never store credentials in batch files, logs or commits; pass them from protected shell variables directly to the input command when needed.

`--trace trace.jsonl` appends redacted JSONL daemon-request records: command name, device, elapsed milliseconds, success/code, verification/warning indicators and a safe finding category. It never logs input text, selectors, session names, screen contents, raw errors or credentials. Parallel appends are tested. The timing scope is the daemon request including its bounded retry; CLI post-action follow-ups, host image reads and human/agent thinking time are not included. Help, parse failures and local permission operations are not daemon requests and are not traced. A trace-write warning does not mean the action can safely be replayed.

Keep scratch scripts/artifacts private to each agent. Shared helper overwrites, zsh splitting, backend fixtures changed by another agent and OTP expiry/lockout time are separate from device-driver bugs. Never turn a missing fixture or an unverified app state into PASS.
