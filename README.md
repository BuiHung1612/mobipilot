# Mobipilot

Drive Android devices and emulators, iOS Simulators and physical iPhones from an AI agent, with low latency per tap-and-observe step.

A daemon keeps a live mirror of each attached screen (windows, accessibility tree, latest frame) and answers snapshots, waits and settle checks from it, instead of re-reading the device and sleeping on every call. Two front ends share it:

- `mobipilot`: a CLI that follows [agent-browser](https://github.com/vercel-labs/agent-browser)'s grammar, `@eN` refs and JSON envelope.
- `mobipilot-mcp`: an MCP server exposing the same tools to Claude Code, Claude Desktop, Codex or Cursor.

> **Experimental.** The drivers use private Apple and hidden Android interfaces. This is development tooling; never ship it inside an app.

## Fork notice

Mobipilot is a renamed fork of [gesposito/mobile-agent](https://github.com/gesposito/mobile-agent). The original design and code are the original author's work; thank you for building it and releasing it under the MIT License. This fork renames it, to avoid a clash with the original, adds a CI build that publishes ready-made binaries, so that a machine installs them instead of compiling Rust, and the changes below. The fork maintains its own rollout and selectively ports applicable upstream updates; its release flow is `.github/workflows/release.yml`.

## Install (prebuilt, no Rust needed)

With Homebrew, on a Mac with Apple silicon:

```sh
brew tap BuiHung1612/tap
brew install mobipilot        # mobipilot, mobipilot-daemon, mobipilot-mcp on PATH; brew upgrade mobipilot later
mobipilot devices
```

Or from the release, from a clone of this repository and with [`gh`](https://cli.github.com) signed in (binaries are attached to each [release](https://github.com/BuiHung1612/mobipilot/releases)):

```sh
scripts/install.sh            # newest release into ~/.local/bin (BIN_DIR to change)
scripts/install.sh <tag>      # a specific release, a tag from the releases page
```

The script checks the SHA-256 sum and installs the same three binaries; the CLI starts the daemon it finds beside itself. Make sure `~/.local/bin` is on `PATH`. To check a download's build attestation, see [docs/reference.md](docs/reference.md#install).

### Add it to your agent

One command registers the MCP server with the clients you pick:

```sh
mobipilot setup                                   # asks which agents and which scope
mobipilot setup --agent claude-code --agent codex --scope user
mobipilot setup --agent all --yes                 # every client found, user scope, no questions
mobipilot setup --agent cursor --scope project --dry-run   # show the change, make none
mobipilot setup --agent codex --remove            # take the entry out again
```

Agents: `claude-code`, `codex`, `cursor`, `claude-desktop`. Scope `user` registers it for every project, `project` for the current directory (Claude Desktop has user scope only). `--read-only` registers the server with `--tools read-only`, for a client that may only look. It writes only the `mobipilot` entry of each client's own file (Claude Code through its own `claude mcp add`), keeps the rest, and leaves a file it cannot parse as it was. Restart the client, then ask it to call the `devices` tool.

By hand, the entry is the path `which mobipilot-mcp` prints as the command: `claude mcp add --transport stdio mobipilot -- "$(which mobipilot-mcp)"` for Claude Code, `[mcp_servers.mobipilot]` with `command = "..."` in `~/.codex/config.toml` for Codex, and `{"mcpServers": {"mobipilot": {"command": "..."}}}` in `~/.cursor/mcp.json` or Claude Desktop's `claude_desktop_config.json` (full path, since those apps do not read your `PATH`). A non-interactive `claude -p` needs `--allowedTools 'mcp__mobipilot__*'`. Without MCP, `mobipilot help agent` prints the CLI's guide, and [AGENTS.md](AGENTS.md) says how to work safely and with few turns. More on each client: [docs/reference.md](docs/reference.md#agent-surfaces).

### Requirements at run time

| Target | Needs |
|---|---|
| iOS Simulator, iPhone | macOS on Apple silicon, Xcode 26 or 27 (`xcode-select`) with a Simulator runtime |
| Android | `adb` from the Android SDK's platform-tools; an AVD for an emulator |

Linux is Android-only and has no prebuilt binary in this fork; build it from source.

### Physical iPhone: sign and install the runner

Only a **physical iPhone** needs this. The iOS Simulator and Android need nothing installed by you: the Simulator is read from the Mac, and Android's small agent is pushed for you.

An iPhone can only be read by an XCTest runner app running on the phone, and iOS only installs an app signed for that phone. A runner signed by someone else cannot be shared, so **the release does not contain it**: you build and sign it once, with your own Apple development certificate. It takes a clone of this repository, Xcode with the iPhoneOS SDK, and an Apple ID signed in at Xcode > Settings > Accounts.

1. On the phone: Developer Mode on (Settings > Privacy & Security), the Mac trusted over the cable, the phone unlocked.
2. From a clone: `agent-ios/build.sh --list` shows which team, certificate and profile it would use and builds nothing; `agent-ios/build.sh` builds and signs the runner into `agent-ios/dist/`. With several teams in your keychain it asks you to choose with `MOBIPILOT_IOS_TEAM=<team id>` instead of guessing.
3. Installed with Homebrew (no clone beside the binary)? Point the daemon at the bundle you just built: `export MOBIPILOT_IOS_RUNNER_APP=<clone>/agent-ios/dist/MobipilotRunner-Runner.app`.
4. `mobipilot doctor` (read-only) reports `ios-signing`, `ios-runner` and `ios-devices`. The first `mobipilot --device <udid> snapshot -i` then **installs the runner on the phone** (`dev.mobipilot.runner`) and starts it.

A free personal Apple ID has no profile for the runner until Xcode makes one, and Apple limits free profiles to 7 days (Apple's rule, not measured here); a paid team's profile lasts about a year. See [physical iPhone setup](docs/ios-setup.md) for signing and runner errors.

#### Physical iPhone over Wi-Fi

1. Connect the unlocked iPhone by cable and open **Finder > iPhone > General**. Enable **Show this iPhone when on Wi-Fi** and apply the change. Keep the Mac and iPhone on the same network.
2. Unplug the cable, keep the iPhone awake, and run `mobipilot --platform ios devices`. Check that the iPhone is `ready` and that its transport is `wifi`, not `usb`.

**Xcode sees the iPhone but Finder and Mobipilot lose it after unplugging:** Xcode's CoreDevice connection can be available even when the device service used by Mobipilot (`usbmuxd`) does not list a network entry. Reconnect the cable, turn **Show this iPhone when on Wi-Fi** off and apply, then turn it back on and apply again. Unplug and confirm the iPhone stays visible in Finder before retrying Mobipilot. This recovered discovery on the tested device even though the option had already appeared enabled; no re-pair or Mobipilot code change was needed.

**Smoke-tested on 2026-12-23, before alpha.12:** a local candidate build, older than alpha.12's execution refactor, passed on one iPhone SE (2nd generation), iOS 18.5, with Xcode 27.3 and MobipilotRunner 0.3.1, over both USB and Wi-Fi with the cable unplugged. On a signed offline test app, Mobipilot confirmed the app was in front, proved a failed batch guard stopped after exactly one tap, and distinguished a confirmed deep link from an accepted URL whose destination was not observed (`link_unconfirmed`). The Wi-Fi run had no runner restarts. Sleep/wake recovery, network changes, and other iPhone models or iOS versions were not verified in this run, and alpha.12 itself has not been revalidated on physical devices.

**Checked on 2026-12-31, on alpha.12's product code:** the fixture tests passed on an Android emulator (API 37, Compose) and on an iOS 27.0 Simulator (SwiftUI), and Chrome loaded and listed a page on the same emulator. The Expo fixture's Simulator tests were not run, and the Chrome test still fails on CI's API 36 emulator, for a reason not yet known.

## Use

```sh
mobipilot devices                                  # pick a target, then pass its exact id
mobipilot --device <id> snapshot -i                # the screen's controls, each with a ref such as @e3
mobipilot --device <id> click @e3
mobipilot --device <id> batch 'click #add --expect Cart' 'fill #qty 2'   # several steps, one call
mobipilot --device <id> link 'myapp://cart' --wait-for text=Cart   # open a deep link and check where it led
mobipilot --device <id> logs --crashes             # after an action that changed nothing (not on a physical iPhone)
mobipilot --device <id> ocr                        # only when the snapshot shows no usable controls (Mac host, slow)
mobipilot doctor                                   # toolchains, adb, Simulators and signing, when a target is missing
```

Batch the steps that do not depend on reading the screen between them; `--expect` stops the batch when the screen is not the one you planned for. `mobipilot help agent` prints the guide.

## Benchmarks

- **Batching:** three steps over wireless ADB took a median of 522 ms as one batch against 579 ms as separate commands (10 pairs, 2026-12-23). The larger saving is the model turns it avoids, which was not measured.
- **alpha.12:** no measured speedup over alpha.11. A 12-pair pilot of a pre-release build was too small and mixed to show one.
- **Against Maestro, agent-device and WebDriverAgent:** the original project's numbers are in the [reference](docs/reference.md#measured). They are not measurements of this version.

[The pilots' full tables](https://github.com/BuiHung1612/mobipilot/blob/6e4e790/README.md#benchmarks) are in the history.

## Changes from the original

Each change is recorded in the git history and [CHANGELOG.md](CHANGELOG.md). For measured results, see [Benchmarks](#benchmarks).

- **Fewer agent turns.** The MCP server has a `batch` tool that runs planned steps in order, stops at the first failure and returns the screen's delta in the same call. Action tools also take `expect`, `expectGone` and `snapshot` so an agent can verify an action and get the screen without another tool call.
- **Bounded batch checkpoints and failure diagnostics.** An opt-in [MCP checkpoint](docs/reference.md#batch-checkpoints-mcp) can distinguish named outcomes and take one declared recovery tap without another model turn. CLI batches can save [local failure evidence](docs/reference.md#local-batch-failure-evidence), and failed element actions can offer an [inspect-only selector repair](docs/reference.md#selector-repair).
- **Frame streams.** Android can use scrcpy and supported iPhones can use macOS camera capture. A frame change can signal motion before the accessibility tree updates, but it does not verify the result. See [frame measurements and limits](docs/reference.md#frames-on-or-off).
- **Android fixes.** The screen's size is read from the default display, not scrcpy's capture display (wrong screenshot scale and scroll strokes before), and scrcpy's frames never extend a settle's quiet window.
- **Acting more reliably.** Refs are re-verified before a click or fill; `ambiguous_match` names the click that picks each candidate; a stale ref says what removed it; `type --verify-each` retries a dropped key; `fill` focuses the requested field with the keyboard open; `fill` reads the field at once after the keys.
- **More ways to select and tap.** `nth=` and `text=Name#2` pick the nth match; `role=` combines with text; `tap --pixels` and `tap --points` tell screenshot pixels from device points; deep-link URLs have their spaces encoded.
- **Waits and settling.** `wait --stable` waits on the tree alone; `wait` takes several `--text` values at once; `wait` for an element or text lists the screen it found, with `--gone`; a settle ignores the caret, holds for new spinners and reports its re-reads; `click --expect-transient` sees a toast before it is gone.
- **Snapshots and keyboards.** Snapshots warn of a modal covering the page and of a visible keyboard, and `snapshot --hints` names unnamed controls; `keyboard status` and `keyboard hide`; `alert accept|dismiss` needs an exact button label; `permission grant|reset` is scoped to one app.
- **Sessions and tracing.** A device gets a session of its own by default, so refs, claims and cancel do not cross; a batch keeps an explicit session; `--trace` appends redacted JSONL request timings; errors carry a `Next:` step.
- **Batch files and timing.** `batch --file` reads argv arrays or command strings; `--ms` and `sleep` work inside a batch; `type --delay` paces keys; `--record FILE` writes the actions that succeeded as a batch file with stable selectors and `${VAR}` placeholders for any text not shown to be plain (`--record-as`), and `batch --file` replays it (Reference).
- **iPhone and Simulator.** `get page` reads Safari's page text on a Simulator through the Web Inspector; the camera path for iPhone frames allows screen-capture devices before the first AVFoundation use (it listed no phone without that).
- **Install and agent docs.** A Homebrew tap (`brew install mobipilot`) updated by each release, and `AGENTS.md` for agents: new-machine install, parallel runs, when to batch, and when to turn frames on or off.
- **Receipts and confirmed links (alpha.12).** CLI and MCP action receipts distinguish dispatch, postcondition verification, and available screen evidence. `link --wait-for` (`waitFor` over MCP) checks the destination without resending the URL. On iOS, `keyboard hide` sends Escape instead of falling back to a tap or swipe, and reports if the keyboard stays visible. The [opt-in terminal trace](docs/reference.md#terminal-action-trace) records action outcomes and timings without screen text or input values.

## Build from source

Only for `main` between releases, a change of your own, or Linux. Needs rustup (the toolchain is pinned in `rust-toolchain.toml`), and on macOS Xcode and `brew install jpeg-turbo`.

```sh
cargo build --release   # target/release/mobipilot{,-daemon,-mcp}
```

This embeds the Android agent, which needs a JDK, `kotlinc` and an Android SDK to build. For iOS only, `SKIP_AGENT_BUILD=1 cargo build --release` leaves the agent out; that daemon cannot drive Android unless `MOBIPILOT_JAR` names a prebuilt agent jar, so do not use it on Linux, where Android is the only platform. The full requirements are in [docs/reference.md](docs/reference.md#build).

## Release

CI runs only when dispatched, never on a push, a pull request or a schedule. To release `main`:

```sh
gh workflow run ci.yml --ref main                  # wait until it passes
gh workflow run release.yml --ref main -f tag=v0.1.0-alpha.N -f dry_run=false
```

The release refuses a commit without a successful CI run. Details: [docs/maintaining.md](docs/maintaining.md#releasing).

## More

- [docs/reference.md](docs/reference.md): the full reference, grown from the upstream README (usage, agent guide, measurements, limitations).
- [docs/overview.md](docs/overview.md): how it works and why.
- [docs/device-topics.md](docs/device-topics.md): OCR, logs, sharing a host, wireless Android, batch files and tracing.
- [docs/roadmap.md](docs/roadmap.md): the open work.
- [docs/maintaining.md](docs/maintaining.md) (the repository's settings), [CONTRIBUTING.md](CONTRIBUTING.md), [CHANGELOG.md](CHANGELOG.md), [SECURITY.md](SECURITY.md).

## License

MIT, as upstream: [LICENSE](LICENSE), [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
