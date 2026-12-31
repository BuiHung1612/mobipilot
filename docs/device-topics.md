# Device topics for agents

Read a section when the task needs it; `AGENTS.md` holds what every session needs.

## OCR: only when the tree has nothing to read

`mobipilot ocr` takes a screenshot and reads its text with Apple's Vision framework, so the daemon's host must be a Mac (`ocr_unavailable` elsewhere); any device that screenshots works. Use it when `snapshot -i` shows no usable controls: a canvas, a game, a WebView, custom-drawn UI. Where the tree works, use `snapshot`; there is no automatic fallback, you decide when to call `ocr`.

- It is slow: a tree read is 10 to 50 ms, `ocr` is hundreds of milliseconds (measured on a Mac, 2000 px image of a dense screen: `accurate` about 280 ms warm and 560 ms cold, `fast` about 115 ms, half the screen about half). It never runs inside `snapshot`, `click`, `batch` expectations or any other command.
- `--level accurate` is the default: `fast` found 66 of 113 lines on the dense screen and none at all from a 1000 px image, so use it only for large text. `--region X,Y,W,H` (device points) reads part of the screen and costs less.
- Each line is `"text" box x,y,w,h center cx,cy` in DEVICE POINTS, not screenshot pixels, whatever size the image had: `tap --points CX,CY` takes the center as printed. Boxes are the text's, not elements': the tap target may be another element beside the text, such as an icon above its label (on an iPhone home screen the center of a label did not launch the app, which showed `hit generic`, while the icon above it did). Prefer a `snapshot` ref, or `open` by bundle id, where there is one; otherwise tap, verify the result as for any coordinate tap, and re-run `ocr` after the screen changes.
- The first `ocr` after boot or heavy load can take a minute (Vision compiles its model: 71 s once on an iPhone SE run), longer than the CLI's 30 s default; set `MOBIPILOT_DEFAULT_TIMEOUT` (ms). `ocr failed ... e5rtError` or `CRImageReaderError` means the Mac is overloaded or short of memory; wait and retry.

## Logs, clipboard, location and visual checks

- `logs [--crashes] [--app ID] [--grep TEXT] [--lines N]`: read this after an action that changed nothing, since the app may have died. Android reads logcat (`--crashes` is its crash buffer; `--app` takes a package). A Simulator gives its unified log since the attach, from a `log stream` the daemon keeps (`log show` took minutes on a loaded host); `--app` takes a process name. A physical iPhone has `unsupported`.
- `clipboard [TEXT]` reads or sets the clipboard on an iOS Simulator only; Android has no shell command for it (API 36 answers "No shell command implementation") and a physical iPhone is `unsupported`. `location LAT,LON` sets an Android emulator's GPS through `adb emu geo fix` (not run against a real emulator yet) and a Simulator's through `simctl location`.
- `screenshot --diff BASELINE.png [--threshold PCT] [--ignore X,Y,W,H]` takes the screenshot at the baseline's size and fails with `screenshot_differs` when more than PCT percent of the pixels (0.1 by default) differ by more than 24 levels in a channel; the message gives the box of the changes in device points, and a picture of them (red) is written beside the screenshot. Ignore a clock or an animation with `--ignore`. A baseline from another device, orientation or scale fails on size. Save one with `screenshot baseline.png`.

## Many agents on one host: acquire a device

`device acquire` claims the first booted device nobody holds (narrow it with `--platform` or `--device`) and prints its id; pass that id as `--device` afterwards. Without `--wait MS` it fails at once with `no_free_target`, naming each holder; with it, requests queue first come, first served. `device acquire --new-simulator [--type 'iPhone 16 Pro']` creates a Simulator named `mobipilot-lease-*`, boots it (up to 180 s) and claims it; `device release`, `close` or the daemon's exit delete it, and only a Simulator with that name is ever deleted. A daemon that crashes leaves its leased Simulators behind: `xcrun simctl delete` them. The queue and the claims are per daemon, so agents with private `MOBIPILOT_SOCKET_DIR`s do not see one another's claims. Booting Simulators is heavy: do not create several on a loaded host.

## Wireless Android

`device pair HOST:PORT CODE` and `device connect HOST:PORT` (the IP address and port from the phone's Wireless debugging screen; pairing and connecting use different ports) ask the adb server on this host, which never gets started for you. On macOS the server has the Local Network permission of the app that started it, and `No route to host` while `nc` reaches the phone means that app has none: allow your terminal app in System Settings > Privacy & Security > Local Network, `adb kill-server`, and connect from that terminal. Do not run `adb` from another app (an agent's shell, an editor) meanwhile, since the first adb command starts the server under that app. The daemon never starts an adb server.

## Batches, tracing and secrets

Prefer argv arrays over shell strings. `batch --file commands.json` accepts either JSON argv arrays or JSON command strings; plain `batch` reads the same JSON from stdin. Example: `[["link","myapp://search?q=Rose Allure"],["wait","--stable"],["snapshot","-i"]]`. Links encode spaces. Use `--bail` to stop on any failure. A final snapshot makes the final state reviewable.

Batch parsing does not evaluate `$variables`, command substitutions or shell syntax. Put global flags after the command inside a quoted entry (e.g. `'open com.example.app --device ID'`), or use argv arrays. `--record FILE` writes the actions that succeeded as such a file, naming elements by `#id` or `role=... text==...` instead of refs; `fill`/`type --record-as VAR` records `${VAR}` and replay reads `VAR` from the environment, only for names the recording declares. Typed text is recorded only for a field that was identified and read back unmasked; otherwise it is a `${SECRET_N}` placeholder. `open --env` and `link` URLs with a query or fragment are not recorded. Replay substitutes `${NAME}` only for declared names and only in `fill`/`type` text. Never store credentials in batch files, logs or commits; pass them from protected shell variables directly to the input command when needed.

`--trace trace.jsonl` appends redacted JSONL daemon-request records: command name, device, elapsed milliseconds, success/code, verification/warning indicators and a safe finding category. It never logs input text, selectors, session names, screen contents, raw errors or credentials. Parallel appends are tested. The timing scope is the daemon request including its bounded retry; CLI post-action follow-ups, host image reads and human/agent thinking time are not included. Help, parse failures and local permission operations are not daemon requests and are not traced. A trace-write warning does not mean the action can safely be replayed.

Keep scratch scripts/artifacts private to each agent. Shared helper overwrites, zsh splitting, backend fixtures changed by another agent and OTP expiry/lockout time are separate from device-driver bugs. Never turn a missing fixture or an unverified app state into PASS.
