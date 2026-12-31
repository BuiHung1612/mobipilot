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
- `press Home` on an iPhone goes through the runner, since `dtuhidd` acknowledged presses that did nothing (1 of 3 on an iPhone SE, iOS 18.5). The new route has not been tried on a phone yet, so verify with a snapshot.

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

A frame stream tells the daemon the screen changed, from pixels instead of the tree; `status` names it. It never proves a result: confirm with `snapshot`, `get` or `wait --text`. Leave it on. To rule it out when a screen reads oddly, set `MOBIPILOT_ANDROID_FRAMES=off` or `MOBIPILOT_IOS_FRAMES=screenshots` before the daemon starts. Measurements: `docs/reference.md`, Frames: on or off.

## Fewer turns: batch and expect

Each model turn costs seconds; a daemon call costs milliseconds. Cut turns before you cut milliseconds.

- **Plan, then send.** When the next steps do not depend on reading the screen between them, send them together. Over MCP that is the `batch` tool: `steps: [{tool: "click", selector: "#add", expect: "Cart"}, {tool: "fill", selector: "#qty", text: "2"}, ...]`. In the CLI it is `mobipilot batch 'click #add --expect Cart' 'fill #qty 2'`. It runs in order, stops at the first failure (`bail: false` runs on), and ends with the screen's delta after the last step (`snapshot: false` leaves it out).
- **Guard each step with `expect` or `expectGone`.** After the action, the step waits up to 3 s for an element showing the text (or for none to show it). A mismatch fails with `expectation_failed`, names the text and gives the screen as it is, and the batch stops there, so one reply tells you where the plan broke and what to do next.
- **One action, one reply.** `click`, `fill`, `type`, `press`, `swipe`, `scroll`, `open` and `link` over MCP take `snapshot: true` to end their answer with the screen's delta, so no `snapshot` call follows.
- **Read the screen yourself only where the next step depends on it**: choosing among search results, reading a value, a screen you have not seen. Refs from before the batch are stale after it; take the refs from its final listing, or use stable `#id` and `text=` selectors inside it.

Links encode spaces. Batches evaluate no `$variables` or shell syntax. Never store credentials in batch files, logs or commits; pass them from protected shell variables directly to the input command.

Keep scratch files private to each agent, and never turn a missing fixture or an unverified app state into PASS.

## Read when needed: `docs/device-topics.md`

- `mobipilot ocr`, for a canvas, a game or a WebView whose `snapshot -i` shows no usable controls. Slow, Mac host only.
- `logs --crashes`, after an action that changed nothing; `clipboard`, `location`, and `screenshot --diff` against a baseline.
- `device acquire`, when several agents share one host.
- `device pair` and `device connect`, for wireless Android, with macOS's Local Network permission.
- `batch --file`, `--record` and replay, `--trace`.
