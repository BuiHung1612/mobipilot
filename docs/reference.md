# mobipilot

mobipilot drives Android devices, Android emulators, iOS Simulators and physical iPhones for AI agents, and is designed around the latency of each tap-and-observe step. A daemon keeps a live mirror of every attached screen (its windows, accessibility tree and latest frame), updates it from the platform's change events and frame callbacks, and answers snapshots, waits and settle checks from that mirror instead of reading the device and sleeping on every request. On Android, a single-dex agent pushed over adb runs as the shell user under `app_process` and holds the device's UI automation role: no APK is installed and no instrumentation runs. On the iOS Simulator the driver works from the host: input goes through the Simulator's dtuhidd HID service, frames come from the display's IOSurface, and the accessibility tree comes from a Rust reader that the daemon spawns into the Simulator, with no XCTest runner and nothing installed. A physical iPhone's tree can be read only from an XCTest runner, so there a Rust runner built in this repository, started through the phone's test manager and kept for the session, serves the tree and text entry over the same device protocol, while the driver does the rest from the host: input through the developer disk image's dtuhidd, frames from screenshots it polls, and the phone's services over a CoreDevice tunnel it opens in its own process, without root or a helper. The `mobipilot` CLI follows agent-browser's command grammar, `@eN` refs and JSON envelope, so prompts and skills written for agent-browser carry over where devices have the same concepts, and the `mobipilot-mcp` server gives an MCP client the same tools, refs and replies (Agent surfaces).

**Status.** Experimental and pre-release: alphas of the three binaries are released on GitHub for Macs with Apple silicon and through a Homebrew tap (Install), Linux builds from source, and `main` is the version CI builds and tests on macOS and Linux; the command-line and MCP interfaces may change between alphas. The drivers rely on private Apple and hidden Android interfaces, which makes this development tooling, never something to ship inside an app (Status and limitations). It is under the MIT License (`LICENSE`, `THIRD-PARTY-NOTICES.md`); `CONTRIBUTING.md` says how a change is made and checked, `SECURITY.md` how to report a vulnerability, and `CHANGELOG.md` what has changed.

## Supported platforms

| Platform | Status | Tested on |
|---|---|---|
| macOS host | Simulator, Android and physical iPhone drivers, the iPhone's only when `MOBIPILOT_DRIVERS` names `ios` | macOS 26.6.2, Apple M1 Max |
| Linux host | Android driver only; the Simulator and iPhone drivers build as stubs | CI builds and tests it on `ubuntu-latest`, without a device |
| Xcode | for the Simulator driver, 26.0 up to, not including, 28; other versions are refused with `unsupported_xcode`. The iPhone's runner is built from Xcode's `XCTRunner.app` and iPhoneOS SDK, tried with 27.0 alone | Xcode 27.0 (27A266a); CI also builds with Xcode 26 |
| iOS Simulator | booted Simulators; no gate on the runtime version | iOS 26.5 (23F77), iPhone 17; iOS 27.0 in CI's device tests, on the `xcode-27` image |
| Android emulator | fast path through the emulator's gRPC controller when it answers, the agent's path with `--emulator-controller off` | API 36, arm64, Pixel 8 profile, Android Emulator 37.1.11 |
| Android agent | minimum API 26: the dex is built with `--min-api 26`, and a platform member that exists only from a later level is read behind a check of the level (`agent-android/src/dev/mobipilot/agent/Levels.kt`) | API 36 on the emulator; API 27 (Android 8.1) on a Nexus 5X, from agent 0.4.3 |
| Physical Android device | through the same agent, without a frame stream: taps and screenshots go through the agent | a Nexus 5X on Android 8.1 (API 27), a `user` build (`reports/10.3-physical-android.md`) |
| Physical iPhone | on USB, through a runner signed for a paid development team (Quick start); iOS 17.4 up to, not including, 27, other versions refused with `unsupported_ios`; input from the host from iOS 18, through the runner below it; built and measured for iOS 26, whose dtuhidd takes the host's input without a display stream, while iOS 27's, which needs one, is a later path (`crates/ios/README.md`, Compatibility) | an iPhone SE (3rd generation) on iOS 26.6.2 under Xcode 27.0, with `idevice` 0.1.68 (`reports/11.1-ios-device.md`) |

CI (`.github/workflows/ci.yml`) and the device tests (`.github/workflows/device-tests.yml`) run only when dispatched, before a release. CI builds, lints and tests on Linux and on macOS with Xcode 26, on fakes. The device tests run the workspace on a fresh iPhone 17 Simulator of the `xcode-27` image and on an API 36 emulator. Nothing in CI runs against a phone. Input on Xcode 26 would be touch only, and has not been tried on a device (`crates/simulator/README.md`, Compatibility).

## Install

Experimental, pre-release: the drivers use private Apple Simulator frameworks, Apple's developer services on an iPhone and hidden Android APIs; the command-line and MCP interfaces may change between alphas.

Two ways on a Mac with Apple silicon, the first the shorter:

**Homebrew.** `brew tap BuiHung1612/tap && brew install mobipilot` puts the three commands on `PATH`, and each release updates the formula. Register the MCP server with your client as Agent surfaces says, or as the README's Add it to your agent does, with `/opt/homebrew/bin/mobipilot-mcp` as the command.

**The release's tarballs.** Each pre-release on the [releases page](https://github.com/BuiHung1612/mobipilot/releases) holds a tarball per target, `mobipilot-<version>-<target>.tar.gz`, with `mobipilot`, `mobipilot-daemon`, `mobipilot-mcp`, `THIRD-PARTY-NOTICES.md` and the four files' `SHA256SUMS`, and beside it the tarball's own sum, `<tarball>.sha256`. This fork's releases are built by `.github/workflows/release.yml`, whose tarball is `mobipilot-aarch64-apple-darwin.tar.gz` (no version in its name, no `SHA256SUMS`). The tarball and its three binaries carry a build provenance attestation, which the workflow itself verified before publishing (`scripts/verify-release.sh`). To check one yourself, `gh` signed in:

```sh
gh release download <tag> -R BuiHung1612/mobipilot -p 'mobipilot-aarch64-apple-darwin.tar.gz*'   # <tag>: from the releases page
shasum -a 256 -c mobipilot-aarch64-apple-darwin.tar.gz.sha256
gh attestation verify mobipilot-aarch64-apple-darwin.tar.gz -R BuiHung1612/mobipilot \
  --signer-workflow BuiHung1612/mobipilot/.github/workflows/release.yml --deny-self-hosted-runners
```

The repository was renamed from `mobile-agent` to `mobipilot` after `v0.1.0-alpha.6`. Attestations are bound to the name the release was built under, so for `v0.1.0-alpha.6` and earlier use `-R BuiHung1612/mobile-agent` and `--signer-workflow BuiHung1612/mobile-agent/.github/workflows/release.yml` (GitHub still redirects the old name; checked on alpha.6). Releases after the rename verify with the `mobipilot` names above.

This proves the tarball was built by that workflow in this repository on a GitHub-hosted runner; it does not prove the source is free of defects. A release made with `scripts/release.sh` carries no attestation, and such a release can be replaced.

| Target | Host | Drives |
|---|---|---|
| `aarch64-apple-darwin` | a Mac with Apple silicon | iOS Simulators and physical iPhones, through Xcode with an iOS Simulator runtime, and Android |

This is the only target a release carries; Linux has no prebuilt binary (build it from source, below).

With GitHub's CLI, `gh`, signed in (`<tag>` is a tag from the releases page, and the tarball's name does not change from one release to the next):

```sh
target=aarch64-apple-darwin
name="mobipilot-$target"
gh release download <tag> -R BuiHung1612/mobipilot -p "$name.tar.gz" -p "$name.tar.gz.sha256"
shasum -a 256 -c "$name.tar.gz.sha256"
tar -xzf "$name.tar.gz"
mkdir -p ~/.local/bin
cp "$name/mobipilot" "$name/mobipilot-daemon" "$name/mobipilot-mcp" ~/.local/bin/
export PATH="$HOME/.local/bin:$PATH"       # and in the shell's profile; the CLI starts the daemon it finds beside itself
mobipilot --version                        # mobipilot <tag> (<the commit's first 12 digits>)
```

- This fork's pre-releases are built by `release.yml` and carry a build provenance attestation: check it with the `gh attestation verify` command above. A release from `scripts/release.sh` has none; its sum is all there is to check.
- The binaries are signed ad hoc by the linker, not notarized. A browser marks what it downloads as quarantined, and macOS may then refuse to run them; `gh`, as above, and `curl -LO https://github.com/BuiHung1612/mobipilot/releases/download/v$version/$name.tar.gz` mark nothing.
- On the Mac, the Simulator and iPhone drivers need Xcode 26 or 27, selected with `xcode-select`, with an iOS Simulator runtime (Supported platforms); the Mac's binaries are built on GitHub's `xcode-27` image, with its Xcode 27, and the daemon carries the Simulator reader and the Android agent. A physical iPhone also needs the runner, built and signed for a development team from a checkout of the same version and named by an absolute path in `MOBIPILOT_IOS_RUNNER_APP` (Quick start; `agent-ios/README.md`). Android needs the SDK's `platform-tools` (Quick start).
- Linux hosts drive Android only: the Simulator and iPhone drivers are stubs there (Supported platforms).

## Build

The alternative to Install: the three binaries built from a checkout, for `main` between alphas, a change of your own or a target the releases do not carry.

Requirements:

- **Rust.** Install rustup. It takes the toolchain from `rust-toolchain.toml`: the version pinned there, with clippy, rustfmt and the `aarch64-apple-ios-sim` target. Run `rustup toolchain install` in the checkout, as CI does, to install them before the first build, or when cargo reports that the pinned toolchain is not installed; `rustup show active-toolchain` there names the toolchain in use.
- **macOS, for the Simulator.** Xcode 26 or 27, selected with `xcode-select`, with an iOS Simulator runtime; and libjpeg-turbo, `brew install jpeg-turbo`, which the frame encoder links statically from Homebrew's Apple silicon prefix (`.cargo/config.toml`; set `TURBOJPEG_LIB_DIR` and `TURBOJPEG_INCLUDE_DIR` for another prefix).
- **The Android agent.** The daemon's build compiles the agent with `agent-android/build.sh` (kotlinc and R8, no Gradle) and embeds the jar, so it needs a JDK 17 or newer with `java` and `jar` on `PATH` (tested with Temurin 21), the Kotlin compiler, `kotlinc` on `PATH` or `KOTLIN_HOME` set to the compiler's home, the directory holding `bin/kotlinc` and `lib/` (tested with 2.4.20), and an Android SDK at `ANDROID_HOME`, by default `$HOME/Library/Android/sdk`, with `platforms;android-36` and a `build-tools` package (CI installs 37.0.0). On Linux, set `ANDROID_HOME`.
- **Android at run time.** The SDK's `platform-tools`, whose adb server the driver talks to on port 5037, and for an emulator, the `emulator` package and an AVD.
- **The iPhone's runner.** `agent-ios/build.sh`, which `just agent-ios-build` runs, builds the runner for `aarch64-apple-ios`, the second target `rust-toolchain.toml` names, links it into a copy of Xcode's `XCTRunner.app` with the iPhoneOS SDK's `clang` and signs it with `codesign` for the team `MOBIPILOT_IOS_TEAM` names, with no `xcodebuild` project, into the git-ignored `agent-ios/dist/` (`agent-ios/README.md`, Building and signing). It needs Xcode 27.0's iPhoneOS SDK, the only one tried, and the team's identity and profile (Quick start). The daemon installs that bundle from the workspace it was built in, or the one `MOBIPILOT_IOS_RUNNER_APP` names, when the phone's runner is missing or says hello with another version (`crates/daemon/README.md`, The physical iPhone driver).

From the checkout:

```sh
cargo build --release                      # target/release/mobipilot, mobipilot-daemon and mobipilot-mcp
export PATH="$PWD/target/release:$PATH"    # the CLI starts the daemon it finds beside itself
```

- `cargo build --profile profiling` builds the release code with line-level debug information and nothing stripped, into `target/profiling/`, for a sampling profiler such as Instruments' Time Profiler, which then names inlined functions and lines; release builds strip the debug information (spike S15, `docs/spikes/s15-profiles.md`).
- `SKIP_AGENT_BUILD=1 cargo build --release` builds without the Android toolchain. That daemon deploys an agent only from a jar that `MOBIPILOT_JAR` names at run time; `MOBIPILOT_JAR` set at build time embeds that jar instead of building one.
- The Simulator's tree reader is cross-compiled for `aarch64-apple-ios-sim` during the build and embedded in the daemon, behind the `reader` feature of `crates/simulator`, which is on by default. The daemon spawns it into each booted Simulator it attaches. Without that Rust target the build warns and embeds no reader, and tree reads fall back to the slower host translator, marked degraded; `doctor` shows which one a build has.
- Contributors: every dependency install goes through Socket Firewall. Install it with `npm i -g sfw`, then prefix installs with it: `sfw cargo fetch`, `sfw cargo add`, `sfw cargo install just`. `just validate` runs the checks a change must pass: build, clippy with warnings denied, format check, the publish scan (`just check-public`: no machine path, device identifier, team id, email, host model or private term in a tracked file, and gitleaks' rules when it is installed), the workflows' lint and audit (actionlint and zizmor, when installed), the dependencies' check (`cargo deny`, when installed), tests, the checks of the repository's own scripts, the agent build, the iPhone runner's build, the Kotlin codec cross-check, the fixture scripts' checks with fake build tools and the fixture builds (with the SwiftUI and Expo fixtures' device builds when `MOBIPILOT_IOS_TEAM` is set). The tests that need a Simulator, an emulator or an iPhone skip unless their environment names one (`crates/daemon/README.md`, `crates/simulator/README.md`, `crates/ios/README.md`).

## Crates

The workspace's packages carry the names the original published on crates.io; this fork publishes none. Each library keeps the short name the code imports, and each binary its name.

| Package | Directory | Library | What it holds |
|---|---|---|---|
| `mobipilot` | `crates/cli` | `cli` | the CLI, binary `mobipilot` |
| `mobipilot-daemon` | `crates/daemon` | `daemon` | the daemon, binary `mobipilot-daemon` |
| `mobipilot-mcp` | `crates/mcp` | none | the MCP server, binary `mobipilot-mcp` |
| `mobipilot-wire` | `crates/wire` | `wire` | the daemon's requests and replies as types |
| `mobipilot-protocol` | `crates/protocol` | `protocol` | the device protocol between the daemon and the device agents |
| `mobipilot-mirror` | `crates/mirror` | `mirror` | the live UI replica of a target |
| `mobipilot-android` | `crates/android` | `android` | the Android driver |
| `mobipilot-simulator` | `crates/simulator` | `simulator` | the iOS Simulator driver |
| `mobipilot-simulator-reader` | `crates/simulator/reader` | `simulator_reader` | the Simulator's tree reader, binary `simulator-reader`, and the tree conversion the iPhone's runner shares |
| `mobipilot-ios` | `crates/ios` | `ios` | the physical iPhone driver |
| `mobipilot-ios-runner` | `agent-ios` | `agent_ios` | the iPhone runner's agent, which `agent-ios/build.sh` links into the signed runner |

A build of the packages, as `cargo install mobipilot-daemon` makes from a published crate, has three differences from a checkout's: the daemon embeds no Android agent, whose sources are outside its package, and deploys one only from the jar `MOBIPILOT_JAR` names; the Simulator driver embeds no tree reader, a package of its own, and reads trees through the host translator unless `MOBIPILOT_READER` names a reader built in a checkout; and on macOS libjpeg-turbo is found only where `TURBOJPEG_LIB_DIR` and `TURBOJPEG_INCLUDE_DIR` name it, since `.cargo/config.toml` is the checkout's (`crates/simulator/README.md`, From the crate's package; `crates/daemon/README.md`). Every release daemon embeds the agent, and the Mac's also the reader and libjpeg-turbo (Install).

## Quick start

The daemon attaches to targets that are already running; it boots nothing. For Android, put the SDK's tools on `PATH`, start an adb server, and start an emulator with its gRPC control endpoint, whose port is the console port plus 3000, or connect a device with USB debugging on and its prompt accepted:

```sh
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
export PATH="$ANDROID_HOME/platform-tools:$ANDROID_HOME/emulator:$PATH"
adb start-server
emulator -avd <name> -grpc 8554 -grpc-use-token      # in a terminal of its own
```

Without the control endpoint, taps and screenshots go through the agent and there is no frame stream; `doctor` and `status` say how to enable it on a running emulator: `adb -s emulator-5554 emu grpc 8554`. Emulator 37.1.11 serves the endpoint even when started without `-grpc` (only `-ports` leaves it off), so to take the agent's path on an emulator that serves it, as a physical device does, start the daemon with `--emulator-controller off` or `MOBIPILOT_EMULATOR_CONTROLLER=off`; `status` and `doctor` report the setting. For the iOS Simulator, boot one in Simulator.app or with `xcrun simctl boot <name or UDID>`.

**iPhone frames from the camera.** On a Mac the phone can be a capture device: CoreMediaIO's screen-capture allowance makes a cabled iPhone listed to AVFoundation, as QuickTime Player records one, and its BGRA pictures go through the same frame pipeline as screenshots, compared by thumbnails since the stream is lossy. macOS asks for the Camera permission for the process that starts the daemon (the terminal or app, not the daemon), and a prompt nobody expects is the wrong default, so `MOBIPILOT_IOS_FRAMES` is `auto` by default: the camera is used when the permission was already given and screenshots are polled otherwise, `status` saying which and why (`frames: the phone as a camera`, or the camera left out with its reason); `camera` asks for the permission and does not fall back, `screenshots` never looks. `MOBIPILOT_IOS_CAMERA_THRESHOLD` (default 12 levels) is how far a thumbnail cell may move on a still screen: raise it if a still screen reports frames. The thresholds and the phone's lookup (by UDID, else by name) follow serve-sim's and stim's accounts of the same path (`docs/research/ios-device.md`) and were run on an iPhone SE (2020) on iOS 18.5 over USB, 2026-12-07: the camera path gave 54 pictures a second against 29 for polled screenshots, and clicks reported their first frame change at a median of 48 to 210 ms (camera) and 113 to 231 ms (screenshots) beside a first tree delta of 480 to 590 ms in both, from 4 clicks per case run one mode after the other, so not a measured gain over polled screenshots. The process must call `AllowScreenCaptureDevices` before its first use of AVFoundation, even a permission check, or the phone is never listed; the phone's usbmuxd entry also dropped several times over the session, with and without the camera, until the cable was replugged, a cause not found.

**Android frames from scrcpy.** A device, or an emulator on the agent's path, has no frame stream of its own. When a scrcpy installation's server jar is at hand (`scrcpy-server` beside a Homebrew or distribution package, `SCRCPY_SERVER_PATH`, or `MOBIPILOT_SCRCPY_SERVER` naming the jar), the driver pushes it, starts it as the shell user with audio and control off and reads only the video socket's packet headers: a packet is a frame the display posted, so each counts as a changed frame, which gives clicks their `frameChangeMs`, and screenshots stay the agent's. The stream is never decoded, so a frame that repeats the screen's content counts as a change, and packets keep coming after the content has stopped moving; so these frames time only the first change after an input, and the quiet window of a settle, a scroll's rest and a click's watch is counted from the tree alone (`MirrorConfig.frames_extend_quiet`, false for this source). With the frames also ending the quiet window, link, scroll and click took 0.9 to 1.9 s longer than without them on a physical Android phone (Micelle, 96 steps); with the tree alone, none of the four cases took longer than without frames. `MOBIPILOT_ANDROID_FRAMES=off` turns it off, and `status` names the path (`frames: scrcpy video stream`) or why it failed; without a jar nothing changes. It is built from scrcpy 4.1's protocol (`doc/develop.md`), tested against a fake server, and run on a physical Android phone over wireless adb with the 4.1 and 5.0.1 servers, 2026-12-07. There each click reported its `first frame change` at a median of 72 ms (p90 79 ms, 60 clicks) beside a first tree delta at 97 ms; with `MOBIPILOT_ANDROID_FRAMES=off` only the tree delta came. That run did not show a gain in settle or in a click's total time, and no screen with a long animation was measured.

For a physical iPhone, the daemon registers its driver only when `MOBIPILOT_DRIVERS` names `ios` (`MOBIPILOT_DRIVERS=ios` drives iPhones alone): its listing checks the runner's signing identity and probes each phone through lockdown, and a phone whose lockdown does not answer holds the listing for 10 s, so a daemon that drives no phone pays for neither (`crates/daemon/README.md`, Drivers). The rest are the maintainer's steps, done once by hand, since nothing here signs in to an account or registers a device (`agent-ios/README.md`, Requirements):

- On the Mac: a paid development team's Apple Development identity in the login keychain and an iOS development provisioning profile for the App ID `dev.mobipilot.*` that includes the phone, both made in Xcode; the team's identifier exported as `MOBIPILOT_IOS_TEAM`; and the runner built with `just agent-ios-build`.
- On the phone: Developer Mode on (Settings > Privacy & Security, then the restart it asks for), the Mac trusted, the phone unlocked on USB, and "Enable UI Automation" approved with the passcode when a runner's start asks for it. XCTest waits 60 s for the approval, and the driver then reports `automation_not_enabled`. The SE asked again from time to time, also with Settings > Developer > Enable UI Automation turned on (2026-10-10): one approval lasted the eight hours of task 9.6's runs, and the next start, about an hour after them, asked again (task 9.9).

`devices` lists each phone in its readiness state, `ready` or the first step it lacks (`not_trusted`, `developer_mode_off`, `disk_image_unmounted`, `device_locked`, `no_signing_identity`, `unsupported_ios`), and `doctor` names the step, with its `ios-signing`, `ios-runner` and `ios-devices` checks and the iPhone driver's rows in the compatibility table: the supported range, then each call site with the iOS and Xcode it was validated on (`crates/ios/README.md`, Compatibility). The driver mounts the developer disk image when the phone lacks it and installs the runner itself.

Settings ships with every device, so it needs no fixture app. Type, using the refs your own listing prints:

```sh
mobipilot doctor                         # toolchains, adb server, emulators, Xcode compatibility
mobipilot devices                        # connected targets and their state
mobipilot --json capabilities            # what each target supports, so unsupported actions are not tried
mobipilot open com.apple.Preferences     # on Android: mobipilot open com.android.settings
mobipilot snapshot -i                    # actionable elements, each with a ref
mobipilot click @e11                     # a ref from that listing, General in the run below
mobipilot wait --settle
mobipilot --json snapshot -i
mobipilot close                          # stop the app and release the target
mobipilot shutdown                       # stop the daemon; it returns once its targets have stopped
```

With several targets connected, give `open` a `--platform android|ios`, or a `--device <id>` when targets share a platform; the session then keeps using the target it holds. The first command starts the daemon, which exits after an hour without requests (`--idle-timeout`). `shutdown` replies once the daemon has stopped its targets, an Android agent or a Simulator's reader, and removed its socket, and names a target that had not stopped within 5 s in `data.notStopped`. `mobipilot status` reports the daemon, its targets and, for each attached target, the paths its input, frames and tree take.

A run on an iOS 26.5 Simulator, trimmed where `…` stands. In `doctor`, ⚠ marks a warning, which does not fail it; `sfw` and `just` matter only to contributors. Ref numbers are never reused, and `open` lists the screen while it waits for the app, so the first listing need not start at e1. The degraded verdict is the quality check at work: Settings' search field holds two identical Dictate buttons that only their position tells apart.

```
$ mobipilot doctor
✓ daemon               running, pid 11976, version 0.1.0+640310.18d934c42feb802c
✓ drivers              simulator, android
✓ xcode                Xcode 27.0 (27A266a) at /Applications/Xcode.app/Contents/Developer
✓ simulator-runtimes   iOS 26.5
✓ android-sdk          $HOME/Library/Android/sdk, adb 1.0.41 (37.0.1-15733141)
✓ adb-server           running on port 5037, protocol 41
✓ emulator-control     gRPC control: emulator-5554 on port 8554
⚠ sfw                  sfw is not on PATH
    hint: install it with npm i -g sfw; every install goes through Socket Firewall
✓ just                 just 1.58.0
✓ xcode-compatibility  29 validated combinations, listed below

Xcode compatibility:
  Xcode 27.0 (27A266a)  Xcode 26.0 up to but not including 28  validated  validated on Xcode 27.0; the CI matrix also builds on Xcode 26
  CoreSimulator 1171.7  1155.4 or later for dtuhidd  validated  input through dtuhidd
  …
$ mobipilot devices
B0647CDD-575F-45E9-9398-F6F5AFF23C1F  ios      simulator         iPhone 17           booted
7B292E1E-7A29-41A5-9C69-2ABA1CEB3683  ios      simulator         mobipilot-spike  booted
emulator-5554                         android  android-emulator  sdk_gphone64_arm64  device
$ mobipilot --device 7B292E1E-7A29-41A5-9C69-2ABA1CEB3683 open com.apple.Preferences
✓ Opened com.apple.Preferences on 7B292E1E-7A29-41A5-9C69-2ABA1CEB3683
$ mobipilot snapshot -i
- heading "Settings" [ref=e9]
- button "Apple Account, Sign in to access your iCloud data, the App Store, Apple services, and more." [id=com.apple.settings.primaryAppleAccount, ref=e10]
- button "Ready for Apple Intelligence" [id=com.apple.settings.followUpItem.com.apple.icloud.gm, ref=e24]
- button "General" [id=com.apple.settings.general, ref=e11]
- button "Accessibility" [id=com.apple.settings.accessibility, ref=e12]
…
- button "Screen Time" [id=com.apple.settings.screenTime, ref=e19]
(more items below, scroll down to reveal)
- searchbox "Search" [ref=e21]
  - button "Dictate" [id=Dictate, ref=e22]
  - button "Dictate" [id=Dictate, ref=e23]
⚠ degraded snapshot (sibling_collision): e22, e23 are identical siblings told apart only by position; take a new snapshot right before acting on one of them
$ mobipilot click @e11
✓ Done (hit button "General", dispatch 0.1 ms, first frame change 346.0 ms, first tree delta 445.4 ms)
$ mobipilot wait --settle
✓ Settled after 1054.8 ms: frames changed last
$ mobipilot --json snapshot -i
{"success":true,"data":{"origin":"com.apple.Preferences","readMs":0.073,"refs":{"e25":{"name":"Settings","role":"button"},"e26":{"name":"General","role":"heading"},…},"removedRefs":["@e9","@e10",…,"@e24"],"replicaRevision":7,"servedFromReplica":true,"snapshot":"- button \"Settings\" [id=BackButton, ref=e25]\n- heading \"General\" [ref=e26]\n…","target":"7B292E1E-7A29-41A5-9C69-2ABA1CEB3683","verdict":{"backend":"simulator-reader","degraded":false,"fallback":false,"reasons":[]}},"error":null}
$ mobipilot close
✓ Closed com.apple.Preferences and released 7B292E1E-7A29-41A5-9C69-2ABA1CEB3683
$ mobipilot shutdown
✓ Daemon stopped
```

The Android half was verified on the API 36 emulator on 2026-09-28, with a release build made as above (trimmed):

```
$ mobipilot doctor
…
✓ android-sdk          $HOME/Library/Android/sdk, adb 1.0.41 (37.0.1-15733141)
✓ adb-server           running on port 5037, protocol 41
✓ emulator-control     gRPC control: emulator-5554 on port 8554
…
$ mobipilot devices
emulator-5554  android  android-emulator  sdk_gphone64_arm64  device
$ mobipilot --platform android open com.android.settings
✓ Opened com.android.settings on emulator-5554
$ mobipilot snapshot -i
- button "Search Settings" [id=search_action_bar, ref=e1]
(1 more item above, scroll up to reveal)
- button "Network & internet Mobile, Wi‑Fi, hotspot" [ref=e3]
…
(11 more actionable items below, scroll down to reveal)
$ mobipilot close
✓ Closed com.android.settings and released emulator-5554
$ mobipilot shutdown
✓ Daemon stopped
```

## Agent guide

**What a guarded step guarantees.** A CLI `click "#save" --expect Saved` or an MCP `click` with `expect: "Saved"` sends one `verified_step` request. The daemon holds the same target worker while it performs the command, checks the text, and collects the requested screen. A tap can be accepted and its expected result still be unmet or unverified; inspect that receipt before doing anything else. A missing reply never triggers another tap. An older daemon that explicitly rejects this verb returns `guard_unsupported` without dispatching input: update the CLI/MCP and daemon together. With *optional* screen observation only, old daemons can still execute an action; a missing observation is reported as unavailable, not silently reconstructed from a different attachment.

`mobipilot help agent` prints a compact form of this section for an agent's prompt (`crates/cli/src/agent-guide.txt`), and every command's `--help` ends with examples and states its defaults. The JSON examples below come from a daemon serving fake targets (`crates/daemon/README.md`, The fake driver): a launcher, a Settings app with one Wi-Fi switch and the fixture app, whose timings are not a device's.

```sh
mobipilot snapshot -i       # 1. list actionable elements with their refs
mobipilot click @e3         # 2. act on a ref from that snapshot
mobipilot wait --settle     # 3. let the screen settle
mobipilot snapshot -i       # 4. snapshot again before the next action
```

**Output.** `--json` (or `MOBIPILOT_JSON=1`) prints one line per command in agent-browser's envelope: `success`, `data`, `error`, then `code` and `warning` only when set. Every failure exits with status 1 and carries a snake_case `code`; in JSON mode its message travels in the envelope on stdout, without `--json` it goes to stderr. A `warning` marks a success not to take at face value: a degraded snapshot, an `open` whose screen did not settle, a settle that timed out, a click on an element partly but not mostly in view, a click whose tap landed on another element than the one it named, a `fill` or a `type` whose field showed nothing to read back, a `type` whose field holds other text than the keys added or that found no field with the focus, an `open` that met a dialog of system UI in front of the app, a `shutdown` that left a target stopping.

```json
{"success":false,"data":null,"error":"e4 is stale: the button \"Fixture\" it named is no longer on the screen (a ref belongs to the listing it came from, and an earlier action, as a click before this one on the same line, changed the screen). Take a new snapshot (snapshot -i) and use its refs, or aim by a selector","code":"stale_ref"}
```

**Snapshots.** A line reads `- role "name" [attributes, ref=eN]: value`. `snapshot -i` lists only elements with refs: actionable elements and named headings, cells and list items. `snapshot` lists every element, texts and system bars included, and `-d N` limits the depth, ending the listing with a line such as `(3+ deeper elements not listed: depth limit 1; raise --depth to list them)` when it cut something. `--scope TARGET` (a ref or selector, `scope` over MCP, not with `--delta` or `--since`) lists only the subtree under the element it names, its depths counted from that element, with the same refs the whole listing gives; a scope that matches nothing fails `element_not_found`. A line in parentheses, such as `(12 more actionable items below, scroll down to reveal)`, or `(more items below, scroll down to reveal)` when the scroll range gives no count, stands for content scrolled out of view, and `(2 more actionable items under the keyboard, close it to reveal)` for what lies wholly under the keyboard, which `snapshot -i` leaves out; an element partly under it carries `visible=35%`, the share of it that shows. What a dialog hides is left out; `snapshot -i` also leaves out what a tap reaches none of, as behind a header, under a footer or under a view drawn over it whole, counting it in its list's line with what covers it named as a refused action names it, as in `(6 more actionable items above, 3 of them behind the header, scroll up to reveal)`, and both listings mark what a tap reaches part of with `visible=`, whatever covers the rest, `snapshot` keeping what a tap reaches none of at `visible=0%` and its lines counting only what it leaves out, so that the covered counts of `snapshot -i` are the elements `snapshot` shows at `visible=0%`; a view listed before a list across its top is its header, named or not. The keyboard covers what it draws: on iOS the band across the top of its window that the keyboard keeps empty for the input accessory view of the field in focus, which the app draws in its own window, as Safari draws its address bar above the keys, covers nothing, and a keyboard window that draws no keys, as while a hardware keyboard is connected to a Simulator, covers nothing and gets no line; iOS's edit menu covers only the strip it draws on. Every tab of a tab bar has a ref, the selected one marked `selected`. In `data`, `snapshot` holds the listing, `refs` maps `eN` to `{role, name}`, `removedRefs` names the refs the previous snapshot listed that are gone, `origin` is the app in front, and `verdict` gives the `backend`, whether the read is `degraded` or came from a `fallback`, and the `reasons` with advice (`fallback_backend`, `truncated`, `sparse_tree`, `sibling_collision`, `agent_warning`, `disconnected`); a degraded verdict also sets `warning`. `readMs` is how long the daemon took to answer, device reads included, and `servedFromReplica` is true when the mirror answered without reading the device. Windows that send no change events, every Simulator and iPhone window and Jetpack Compose windows on Android, are re-read after each injected action, when frames change and on a 1 s poll, an iPhone's every 10 s while its frames hold still, so a snapshot right after an action can wait for that read.

**Delta snapshots.** `snapshot --delta` answers with agent-browser's delta object, relative to this session's last delta snapshot. Its `kind` is `full` (the whole listing, and always the first time), `unchanged`, or `delta`, which carries ref `changes` (`add`, `remove`, or `replace` of the role or name) and a `treeChange` splice (`startLine`, `deleteCount`, `lines`) that rebuilds the new listing from the previous one. Without `--json` a `delta` prints as lines, as the server's results carry it: a header naming the lines of the last delta snapshot's listing it replaces, counted from 1, then the lines that take their place as the listing prints them, and `removed refs: @e5, @e6` for the refs it removed, as `delta (revision 34 from 33): lines 3 to 5 replaced by` and Bold Text's three lines with `checked=true` after a flip of that switch in Settings (`action-verdicts`). The whole listing comes back when the delta would be 70% of its size or more, or when the options, the replica or the app in front changed; `--full` asks for it. An interactive delta (after an action, `snapshot -i --delta`, `snapshot -i --since last`, `wait --change`) also carries `newText` in `data`, printed as `new text: "Invalid email or password"`: up to 3 plain texts, which have no ref (an error, a toast), that the screen did not show before the session's last input (an action's own delta) or, for a standalone `snapshot -i --delta`, in the previous listing of that kind, 80 characters each, without repeats and without texts that have no letter (clocks, counters). In a `batch`, each step's baseline is the screen right before that step, so the closing delta (and the delta of a `click --wait-response` step, which shows its own) names what that step brought, not what the whole batch did. When more than 3 qualify, the ones that read as a message (invalid, error, failed, incorrect, required, wrong, try again, not found, unable, expired, denied, success, saved, ...) come first, then the topmost, listed in screen order, and a last `(+N more)` counts the texts left out (in JSON the last `newText` entry is that string). It never holds a field's own text, so what you typed or a masked value is not in it, and it reads application windows only. It is absent when nothing new showed, on the first listing and on `snapshot` without `-i`, which lists every text. The delta object itself is unchanged. `diff snapshot` instead compares the screen with this session's last snapshot element by element.

```json
{"success":true,"data":{"origin":"com.android.settings","readMs":0.123,"replicaRevision":5,"servedFromReplica":true,"snapshot":{"baseRevision":1,"kind":"unchanged","revision":2},"target":"emulator-5554","verdict":{"backend":"fake","degraded":false,"fallback":false,"reasons":[]}},"error":null}
```

**Refs.** Write `@e3`; `ref=e3` and `e3` work too, and a number is never reused. A ref names one control for as long as it stays on screen: its element and, for an element without an identifier, also its accessible name, or else its role and its place among its siblings, so a field whose label changes once it holds text keeps its ref. When the element goes, even briefly (another screen, a relaunch, a sheet that hides the screen beneath it), or an element without an identifier changes both its name and its place, the next snapshot gives it a fresh ref. An action or a `get` on the old one acts on the element the app rebuilt in its place, its twin, the one of its role and identifier, else of its role, name and bounds, and names both refs, first in its line and in the reply's `resolved`, as a fill by the ref of Maps' search field, whose own tap put the field in a new node, answered `✓ Done (@e381 now @e395, read back "Lisbon", typed)`, the session acting on the twin's ref from then on; without a twin it fails with `stale_ref` (`action-verdicts`; `reports/12.3-action-verdicts.md`). Finding the twin reads nothing and costs 0.1 to 0.2 ms on a Simulator; such a fill takes its 1.6 to 2.5 s with or without one, in the read after its focus tap, its keys and its read-back (`android-pass-fixes`). A resync after an event sequence gap, a reconnection or a fall back to another tree backend rebuilds the mirror and makes every earlier ref stale. A ref from another session's snapshots fails with `unknown_ref`; an element under a dialog, or with less than 8 points a side left from under a view drawn over it on iOS (a fixed footer, a floating button, a sticky header, a disabled button), a bar or the keyboard, fails with `element_covered` naming what a tap at its centre would land on, and one with nothing a tap reaches in view after a fresh read with `element_offscreen`. Refs never wait.

**Acting and reading.**

| Command | Does |
|---|---|
| `open com.example.app --wait --timeout 10000` | launches and requires the app's foreground tree within the timeout (the session timeout by default); fails `not_in_front` if only a splash or another app remains. A system dialog fails immediately so it can be answered explicitly. The launch is already dispatched: inspect the screen before retrying. Over MCP: `open {app: "com.example.app", wait: true, timeout: 10000}` |
| `device release`, `device release --stale` | releases claims without stopping apps. Without `--stale`, only your session's claims; with it, claims whose session has no record or has been idle at least five minutes. Commands in flight are excluded. An exact `--device ID` or `--platform` narrows the CLI selection; over MCP use `device_release {stale: true, device: "ID"}`. Reply: `released`, an array of target ids. No claim removed is a successful empty array. Dead clients become stale after the same idle threshold; CLI process exit alone does not end a session |
| `link myapp://orders`, `link https://example.com/a --app com.example.app`, `link myapp://orders --no-confirm` | opens a URL in the target as a deep link and lists the screen it leads to as `snapshot -i` does, after a verdict line naming the app in front (`✓ Linked myapp://orders, com.example.app in front on <target> (settled in 640 ms)`; `--json`: `linked`, `app`, `confirmed`, `settled`, `elapsedMs`, `alert`, then the listing's `snapshot`, `refs` and `origin`). It waits for the first effect and the settling as `open` does, at most 3000 ms or `--timeout`. On an iOS Simulator the URL goes in through `-[SimDevice openURL:error:]` in the daemon's own process, and the `Open in "<App>"?` alert SpringBoard raises the first time a scheme opens after an install is found in the tree and confirmed, by its Open button, or its non-Cancel button beside a Cancel, in the languages iOS ships in, and `confirmed` says so; `--no-confirm` leaves it in front, named in `alert` and a warning, as does any other system dialog it cannot tell is that alert. On a physical iPhone it is `xcrun devicectl device process launch --device ID --payload-url URL APP` (one argv item each, no `--terminate-existing`, so a running app receives the URL): `APP` is `--app` or else the app in front, and with neither the call fails `invalid_argument`; an app that is not installed is `app_not_found`; a missing `devicectl`, a locked or unpaired phone is `io_error` naming the step; CoreDevice does not say whether the app handles the scheme: acceptance with no observed change is `link_unconfirmed`, not proof of a missing handler. On either platform, `--wait-for '#orders-title'` (MCP `waitFor`) requires a visible destination marker, in the named foreground app if `--app` is supplied; a marker already on screen counts and does not prove that the link caused it. Destination observation uses the remaining link timeout (10 s overall by default) and never sends the URL again. On Android it is `am start -W -a android.intent.action.VIEW -d URL`, with `-p` the `--app` package, each argument quoted for the device's shell: with two apps registered for a scheme the system's `Open with` chooser comes up, which `--app` avoids. The app in front becomes the session's app, as after `open`; the claim and `--force` are `open`'s |
| `click @e4`, `click 200 480`, `click @e4 --hold 800` | taps a ref, a selector or a point in device points; holds for a long press. A point off the screen fails with `invalid_argument`, naming the screen's size in points, since a screenshot's pixels are scaled. On a Simulator a switch takes a press held 40 ms on its control, unless `--hold` names another, the hold spike S14 found to flip UIKit's switch and SwiftUI's toggle where a plain tap did not, and so does an element that holds a switch sharing its identifier or lies in one, as a settings row's cell or label (`real-app-fixes`) |
| `fill @e2 agent` | replaces a field's text and reads it back; the reply's `method` says whether it was set `direct` or typed as `keys`. Typed text counts once the field has held it 200 ms, since an app that sets its field's value again can interleave with the keys; text set or pasted in one piece counts at the first read that shows it (task 10.30). Text typed that the field took otherwise is entered again in one piece, pasted on a Simulator and set directly on an iPhone and on Android, with a warning naming what the keys left and `retried: true`; a field that still holds other text fails with `text_mismatch` (task 10.23). The read-back takes the field's value, or what lies inside it (`readFrom: descendants`, a code field's boxes), or else the part of its name the entry changed, separators left out (`readFrom: name`, a code field that names its boxes, each its digit or a dash, before its label), and a field that shows nothing to read succeeds with `verified: false`, `reason: no_value_to_read` and a warning. On a Simulator `direct` is a paste, which replaces the pasteboard; on an iPhone, through its runner, and on Android a set. A field `fill` focuses itself on iOS gets its keys once the keyboard window is up, and an identifier on a view that takes no text but holds one field fills that field, named in a warning, while one on such a view holding no field taps it and enters the text where the keyboard it brings up types (`rn-app-fixes`); a field whose node the app replaces while the text goes in, as a sheet laid out again, is read back where the screen holds it now, found by its identifier and role, else by its bounds and role (`real-app-fixes`) |
| `type @e2 ' smith'` | adds key events to the field, or to the focused one when no target is given, and reads the field back as `fill` does, the text verified once the field shows it added to what it held: `✓ Done (read back "example.com", typed)` names what the field holds. One that holds other text, as a field that dropped keys, is named in a warning that advises `fill`, and the text is not typed again, since `type` adds to what a field holds; with no field in the tree holding the focus the line says `not read back`, `reason: no_focused_field`, beside a warning (`real-app-fixes`) |
| `press Enter` | presses a key, such as `Home`, `Back` on Android, a letter, or modifiers joined with `+` as in `Control+a` |
| `swipe up`, `swipe 200 700 200 200` | moves the finger in a direction or between two points |
| `get text @e5`, `get value @e2`, `get box @e4` | reads an element's text, value or bounds, in view or not: `inView` says which. A switch's or a checkbox's value is its state, `checked`, printed `on` or `off`, and an element with neither prints `no value`; the text and value of an element that holds a switch sharing its identifier, or lies in one, as a settings row's cell or label, are that switch's, and its box stays its own (`real-app-fixes`) |
| `get page` | the text of the page Safari shows on a booted Simulator, with its address, title and whether the text was cut short (200,000 characters), read through Safari's Web Inspector socket (`RWI_LISTEN_SOCKET`); for Safari and web views the accessibility tree describes poorly. Not available on Android or iPhone (`no_handler`) |
| `screenshot [path]` | saves the latest frame as a JPEG, quality 80 and longest edge 1000 px by default, and says its pixels beside the screen's size in points, which a click takes: `✓ Screenshot saved to /tmp/shot.jpg (460x1000 of a 402x874-point screen)`, the reply's `points` beside its `width` and `height` |

**Did you mean.** An `element_not_found`, or a `stale_ref` with no twin, names the labels and identifiers on the screen that resemble what it looked for, at least 0.4 alike by edit distance (`did you mean text=Username`), in its message and `data.didYouMean`.

**Selectors.** Where a ref goes, a selector works too: `#id` or `id=...` for a test identifier, `text=...` or bare text for a name or value that contains the text, `text==...` for one that is exactly the text, `text~=PATTERN` for one whose name or value matches the regular expression anywhere (`text~=Wi-Fi|Control Center`; an empty or invalid pattern is `invalid_argument`; several equal matches are `ambiguous_match` as with `text=`, and there is no `#N` suffix, so pick one with `nth=2 text~=...`), `role=...`. A selector names any element the screen's tree holds, in view or not, one on screen and not covered first, and waits up to the timeout only while it holds none; an action on a match that is covered or out of view is refused at once with `element_covered` or `element_offscreen`, as on its ref.

**Clicks and their timing.** `click` (alias `tap`) replies once the tap's first frame change and first tree delta have arrived, or after 200 ms without a change (400 ms on a Simulator), at most 1 s; a tap that changed nothing in that first window is watched 700 ms more before the line says `no change in N ms`, so an inert click costs that much more, and a change that comes then is a `late change after N ms` (`late: true` in `data`; real React Native navigations and UIKit pushes arrived 0.4 to 1.1 s after the tap; a click that changes the screen in the first window is not slower); after the first tap of a new input session it waits up to 1.5 s for the first change and 2.5 s in all. The reply's spans are milliseconds on the daemon's clock, from the dispatch: `dispatchMs` until the target accepted the input, `frameChangeMs` until the first frame whose hash differs, `treeDeltaMs` until the first tree delta, and `watchedMs` for how long the watch lasted. `--wait-response [MS]` (`waitResponse` over MCP and the wire; default 5000, at most 30000, counted from the tap) is for a tap that sends a request, as a login or an add to cart: after the usual watch it keeps waiting until the screen has changed and then rested, in tree and frames, for 500 ms with no progress indicator, `busy` control or loading text showing, and then `responseMs` gives the time of the last change and the delta that follows carries the `new text` of an error or toast; if that does not happen in MS the reply carries the warning `no response within MS ms` (saying whether the screen did not change at all, still showed it was working or was still changing), never a success. A tap that changed nothing is waited on for the whole MS; one whose first change rested with no busy sign (a button that only gets disabled shows none) ends after the 500 ms of quiet, before a later response, so pair it with `--expect TEXT`, which is checked right after the wait and costs no more when the text is already shown. In a `batch` the step waits as it does alone. `frameChangeMs` and `treeDeltaMs` are absent, never 0 or null, when the signal did not come: the tap changed nothing that way, or the target has no frame source (Android devices, and emulators without the controller or with `--emulator-controller off`). The reply's `hit` names the element the tap landed on as the replica held it at dispatch, by its role, its name and the session's ref, and the line names it before the spans, `✓ Done (hit button "General", dispatch 0.1 ms, ...)`, with `(no ref)` after an element the session holds no ref for, as a plain text, `hit text "Address" (no ref)` on Safari's address field (`android-pass-fixes`), or none where no element a listing lists lies under the point; when the element hit is neither the one the click named, nor part of it, nor what holds it, as when a view of system UI comes down over it between the snapshot and the tap, a warning names both and the tap has gone in: `the tap at (201.14, 164.19) landed on button "placeholder-button-5", not on @e14 (button "placeholder-button-1"): the layout moved under the point or a view lies over it; take a snapshot to see what the tap did` (`action-verdicts`). `hit` is the replica's view, not what the app did with the tap: a list still gliding takes a tap as a stop while the reply names the row under the point (`reports/12.3-action-verdicts.md`, finding 1), which is why `scroll` answers once the content has come to rest. `click` makes no stroke: it taps the centre of the largest part of the element that shows from under what covers it, at least 8 points on each side, with a warning when that part is not most of the element, as `scroll --until` judges it; one with nothing a tap reaches in view gets its window read again once, then is tapped where it is or refused with `element_offscreen` (close the keyboard, or `scroll --until` it); a covered element is refused with `element_covered` before any read, so a tap never lands on the view over it (`rn-app-fixes`).

```json
{"success":true,"data":{"accepted":true,"clicked":"@e2","dispatchMs":0.054,"frameChangeMs":0.003,"hit":{"name":"Fixture","ref":"@e2","role":"button"},"ref":"@e2","treeDeltaMs":0.064,"watchedMs":6.068,"x":204.0,"y":120.0},"error":null}
```

**Settle and waits.** `wait --settle` resolves once neither the tree nor the frames have changed for the quiet window (`--quiet`, default 200 ms), at most `--timeout` (default 3000 ms). Within a second of the session's last click, fill, type, press, swipe or scroll it first waits for that action's first effect, a change of the tree or the frames, until a second after the action, then for the quiet window, and the reply's `input` names the action (`action-verdicts`). On a Simulator, whose windows send no change events, the settle once quiet reads the tree the frames changed and settles again from a change that read finds, so an animation that pauses longer than the quiet window before its last step, as Safari's More menu did before its items, does not end it with the tree unread (task 3.5 of `action-verdicts`). `endedBy` names the signal that changed last: `tree`, `frame`, `both` (within 20 ms of each other), `none` (nothing changed since the last action, or the screen was already quiet; after an action less than a second before, nothing changed within a second of it, which the line says as `nothing changed within 1 s of the click`), or `timeout`. A timeout is still a success: `settled` is false, `stillChanging` names what kept changing, `stoppedAfterMs` how long the settle waited and `reason` why, as `frames_kept_changing`, and `warning` says so; `--strict` makes it fail with `settle_timeout` instead (`pass-4-fixes`). `--tree-only` ignores frames, for video. On an Android target without frames, the settle also reads a few elements' bounds again every 50 ms and does not end while the platform still slides or scales a window in, and after a stroke that leaves a list at its end it holds for 500 ms while the list springs back. `wait <ref or selector>` waits for an element (`--state visible|hidden|enabled` on screen, `attached|detached` in the tree, in view or not) and `wait --text <text>` for text; both name what they found as the listing names it, `✓ Found button "Sign in" @e4`, with the ref the full listing gives an element that bears one, and `✓ Found text "Welcome, agent"` for a plain text, which bears none; both fail with `wait_timeout` and a summary of the screen, which, as an `element_not_found`'s, becomes the session's last snapshot, so its refs can be acted on. `open` waits for the app's first tree, past any launch splash, and for its screen to settle after the launch's first effect, then checks that the app is in front: when another holds the front once the app's screen showed and settled, as the home screen takes it back from a running app launched while it goes home, it launches the app again, and fails with `not_in_front` naming what is in front when the app still is not (`action-verdicts`); it replies `settled`, `elapsedMs` and `firstTreeMs`; when a dialog of system UI stands in front of the app, as a permission alert, it returns at once, unsettled, naming the dialog in `alert` and in a warning, `alert "Allow “Maps” to use your location?" stands in front of com.apple.Maps; answer it before you act on the app: a snapshot lists its buttons`, as it does for one that came in front while the screen settled. On the fixture's endless animation: `wait --change` waits for the effect of an action that may still be arriving: it returns once the listing in the options of the session's last snapshot has changed from what that snapshot showed, at once when it changed before the call, with `endedBy` naming what moved (`tree` for the listing, `frame` or `both`) and the delta `snapshot --delta` gives, which becomes the session's last snapshot; a change the listing does not show, or frames that move alone, as an animation's, leave it waiting, `--frames` ending it at a frame change too, for a canvas or a map, with the delta `unchanged`, and a listing that holds still fails with `wait_timeout` at the wait's timeout.

```json
{"success":true,"data":{"elapsedMs":3000.329,"endedBy":"timeout","frameChanges":175,"settled":false,"stillChanging":["frame"],"treeChanges":0,"waited":"settle"},"error":null,"warning":"the screen did not settle within 3000 ms: frame changes kept arriving"}
```

**Scrolling.** `scroll down 600` moves the content 600 points with the finger, and the platform's fling carries it on: each stroke lifts moving, as a swipe's does, and the reply comes once the screen has come to rest after the last, at most 3 s after it, `movedOnMs` saying how long the content moved on, `✓ Done (2 strokes, at rest 2341.3 ms after the last)`, since a list still gliding takes a tap as a stop; on the Simulator a list moved on for 0.7 to 1.0 s where the glide met its end and for 2.3 to 2.5 s on a list of 85 rows (`action-verdicts`, design D6). A stroke must be longer than a tap, more than 8 points on Android and 10 on iOS, or the command fails with `stroke_too_short`. Strokes keep off the keyboard and the system bars: each goes through what they leave of the screen, or of the element `-s` names, since a keyboard takes a stroke that comes down on its keys for typing (task 10.32: Gboard glide-typed "by" into the focused field at every stroke). When the keyboard leaves too little for a stroke, the scroll fails with `covered_by_keyboard` before it touches the screen. `scroll down 600 --until '#row-150'` scrolls until the element is mostly in view: its centre and at least half of it inside what its list shows, less the bars over it. Each stroke comes to rest before the finger lifts, so the list moves only as far as the finger, and is at most three quarters of what the list shows, so the element cannot pass through the list between two looks; where the content goes farther than the finger on iOS, as iOS 27.0's lists went 2 to 3.2 times as far, the strokes are shortened by what two looks measured, and after a stroke that carried the list past everything it showed the scroll strokes back until it finds what it last saw (`pass-4-fixes`, design D10); the screen settles after each stroke. The reply's `visible` is the share of the element's bounds in view, from 0 to 1. The scroll fails with `element_not_found` once the content stops moving or no stroke along its axis brings more of the element in, and waits at most `--timeout`.

**Timeouts.** Waiting commands take `--timeout <ms>`; otherwise the session's default applies (`set timeout <ms>`), else `--default-timeout` or `MOBIPILOT_DEFAULT_TIMEOUT`, else 10000 ms. The maximum is 600000 ms. `open`'s timeout bounds its launch, the app's first tree and the settle after it together, so an Android launch still running at it fails with `deadline_exceeded`, `am start -W had not finished launching com.android.chrome by open's deadline, 9999 ms after the launch began; the app may still be starting: open it again with a longer timeout, or take a snapshot to see what is in front`, and a longer `--timeout` gives it more (`android-pass-fixes`).

**Batch.** `batch` runs commands in order, given as quoted strings or as a JSON array of argv arrays on stdin, and `--bail` stops at the first failure. With `--json` it prints one array of `{command, success, result, error}` entries, with `code` on failures, and exits 1 when any entry failed. Here the third command never ran:

```
$ mobipilot --json batch --bail 'get text #settings-wifi' 'click @e99' 'snapshot -i'
[{"command":["get","text","#settings-wifi"],"error":null,"result":{"text":"Wi-Fi"},"success":true},{"code":"unknown_ref","command":["click","@e99"],"error":"@e99 is not a ref from session \"default\"'s snapshots of emulator-5554; take a snapshot and use the refs it prints","result":null,"success":false}]
```

**Sessions and targets.** One daemon serves every session. `--session <name>` keeps target claims, refs, diff baselines and default timeouts apart. By default the CLI uses `worktree:<absolute-git-root>:device:<ID>` with `--device`, or `worktree:<absolute-git-root>:default` without it, shared by subdirectories of the same worktree. Outside git it uses `device:<ID>` or `default`. Explicit sessions, including `default`, override this, also inside batches. MCP keeps its per-process session with the worktree prefix, so separate servers stay isolated even inside one worktree. Raw daemon requests still default to `default` because the daemon does not know the client working directory. A command claims its target for its session, and another session is refused with `target_claimed`, naming the holder in `data.holder`, unless it passes `--force`; `close` releases the claim and stops the app the session opened, and `close --keep` releases it and leaves the app running, so the next session finds it as this one left it. `cancel` ends the session's command in flight, such as a wait another shell or client left running, which then fails with `cancelled`: a tap or tree read already under way finishes first, and `cancel` replies once the command has ended. With several targets and no `--device` or `--platform`, a command fails with `ambiguous_target` and lists them in `data.candidates`. Android allows one UI automation owner per device, so while the daemon holds one, Maestro, Appium and `uiautomator dump` cannot run against it; attaching while another tool holds the role fails with `automation_conflict` naming the likely holder, and `--force` takes it over.

**Simulator preferences.** On attach the daemon sets `com.apple.Accessibility.ReduceMotionEnabled` to true and `com.apple.WebUI.AutoFillPasswords` to false through the target's `defaults`, reading each back and writing only values that differ. A failed write/read-back fails the attach. `MOBIPILOT_SIMULATOR_PREFS=0` on the daemon skips this; `doctor` lists each attempted target under `simulatorPreferences`, and `status` names the attached target's applied or skipped result. The values persist after detach. This verifies stored preferences, not every app's animation behavior or a running app's cached AutoFill setting; reopen the app if needed. Preference keys follow [Appium's Simulator settings](https://github.com/appium/appium-ios-simulator/blob/master/lib/extensions/settings.ts).

**iPhones.** A phone on USB is a target once `MOBIPILOT_DRIVERS` names `ios` (Quick start); one reachable over Wi-Fi only is listed with `transport` `wifi`; its tunnel works (measured), and its runner is started with the tunnel's address and reached through the tunnel (built against fakes, not yet run on a phone: `docs/ios-wifi-device-test.md`). A command on a phone that is not ready fails with its readiness state as the code, and `devices` and `doctor` name the step. The tier is slower: a tree read of a 500-cell screen takes about 0.5 s and frames come 14 to 19 a second, so settle and waits take longer. Text goes in through the phone's runner, typed (`keys`) or set (`direct`), so the pasteboard is left alone; text whose method is left to the daemon is typed into an empty field and set into one that holds text. A runner that stops answering is started again: the call it failed fails with `runner_stalled`, which can be repeated, and a second stall in the session, or a runner that cannot start again, is `disconnected`, after which the next command attaches again (`crates/daemon/README.md`, The physical iPhone driver).

**Error codes.**

| Code | Meaning |
|---|---|
| `stale_ref` | the ref's element is gone, or the mirror was rebuilt since the ref was issued, and the replica holds no twin of it; snapshot again, after dismissing the dialog of system UI the message names when one stands in front |
| `unknown_ref` | the ref is not from this session's snapshots of the target |
| `ambiguous_match` | a `text=...` or `#id` selector matches several elements on screen equally (no whole-text match separates them; nested elements of one control count once); `data.candidates` lists up to 5 as ref, role, label, and `data.count` how many; name one by its ref, `#id` or `text==...`; nothing was tapped |
| `element_changed` | a click or fill on a ref found, in a new node, an element that no longer matches what the session's snapshot listed for the ref (identifier, text, bounds, weighed; nothing was tapped); `data.kind` is `shifted` (found elsewhere: its `ref`, `x`, `y`), `occupied` (another element lies where it was: `by`) or `disappeared`; take a new snapshot |
| `element_covered`, `element_offscreen` | a dialog covers the element, or a view drawn over it on iOS, a bar or the keyboard leaves less than 8 points a side of it (act on the dialog, or scroll the element out from under the view); nothing of the element a tap reaches is in view after a fresh read |
| `target_still_moving` | the tree changed just before a click and the element's bounds kept changing for 1 s (an animation, a gliding list); nothing was tapped; `wait --stable`, then click again |
| `element_not_found`, `wait_timeout`, `settle_timeout` | no element matched within the timeout; the waited-for condition did not hold, or the listing did not change for `wait --change`; `wait --settle --strict` stopped at its timeout, the screen still changing, where a settle without `--strict` succeeds with `settled: false` and a warning |
| `cancelled` | the session's `cancel` ended the command; take a snapshot to see the screen it left |
| `stroke_too_short` | a scroll stroke no longer than the platform's tap threshold |
| `covered_by_keyboard` | the keyboard covers what a scroll strokes, or leaves less than 120 points of it; close it (`press Back` on Android), then scroll again |
| `text_mismatch` | `fill` left other text in the field after typing the text and entering it again in one piece; the message and `data.value` name what the field holds |
| `no_target`, `ambiguous_target`, `target_not_found`, `target_claimed` | target selection and session claims |
| `app_not_found`, `input_rejected`, `no_frame`, `disconnected` | no such app; the target refused the input; no frame source or no frame yet; the target is gone |
| `no_handler` | `link`: nothing handles the URL: Android's `unable to resolve Intent`, or CoreSimulator's explicit refusal (`LSApplicationWorkspaceErrorDomain` 115); a string that is no URL is `invalid_argument` |
| `link_unconfirmed` | The OS accepted the URL, but the destination was not established. `data.delivery: accepted`; `data.observation` is `unchanged`, `target_not_observed`, or `wrong_foreground`. Inspect or wait for a route-specific marker; do not resend. `--expect-noop` is for explicitly expecting no change, not for overriding a real `no_handler`. |
| `simulator_preferences` | Simulator attach could not set/read back Reduce Motion or password AutoFill; fix the target/defaults failure, or explicitly skip with `MOBIPILOT_SIMULATOR_PREFS=0` on the daemon |
| `not_in_front` | `open` showed the app's screen, but another app or system UI holds the front after a second launch of it; the message names what is in front |
| `automation_conflict`, `target_not_ready`, `agent_failed`, `adb_failed`, `deadline_exceeded` | Android: another holder of UI automation; the device is not in the `device` state; the agent did not start; adb failed; `open`'s launch had not finished by its deadline, which `open --timeout` extends |
| `unsupported_xcode`, `target_unavailable`, `no_input_transport` | Simulator: Xcode outside the range; a private framework call failed; no input transport works |
| `device_locked`, `developer_mode_off`, `not_trusted`, `disk_image_unmounted`, `no_signing_identity`, `automation_not_enabled`, `unsupported_ios`, `runner_stalled` | iPhone: the phone is not ready, the message naming the step (unlock it, approve Enable UI Automation on it); the runner stalled and is starting again, so repeat the command |
| `daemon_unavailable`, `daemon_timeout`, `invalid_argument` | the CLI could not reach the daemon or had no reply in time; bad usage, as a point off the screen, whose message names the screen's size in points |

The full lists are in `crates/daemon/README.md` (Errors) and `crates/cli/README.md` (Output).

### Fewer turns: batch and expect

An agent's time goes to its own turns, not to the daemon's few hundred milliseconds. Steps that can be planned without reading the screen go in one call: the MCP tool `batch` (`steps: [{tool, ...arguments}]`, `bail`, `snapshot`) or `mobipilot batch`. Each step may carry `expect TEXT` or `expectGone TEXT`: it waits up to 3 s after the action, and a miss fails the step with `expectation_failed` and the screen as it is, which stops the batch. Over MCP, `click`, `fill`, `type`, `press`, `swipe`, `scroll`, `open` and `link` also take `expect`, `expectGone` and `snapshot: true` (the answer ends with the screen's delta) on their own. A batch ends with the screen's delta after its last step, read right after the action's first effect without a settle, which a screen that never rests would stretch by up to 3 s, and starts no step within 10 s of the server's bound. Read the screen between steps only where the next step depends on what it shows.

### Batch checkpoints (MCP)

A checkpoint is an opt-in, final step in an MCP `batch`, on one explicit device. Use it when a planned action has a few known outcomes and an agent would otherwise have to read the screen and decide what to do next. Use the full MCP tool profile; the read-only profile does not serve checkpoints. A checkpoint is not a standalone tool or a CLI batch step.

```json
{
  "device": "<device returned by devices>",
  "steps": [
    {
      "tool": "checkpoint",
      "app": "dev.mobipilot.fixture",
      "trigger": "#search-submit",
      "cases": [
        {"name": "results", "selector": "#search-results", "verdict": "pass"},
        {"name": "empty", "selector": "#search-empty", "verdict": "pass"},
        {"name": "retryable", "selector": "#search-error", "verdict": "needs_agent"}
      ],
      "recovery": {"on": "retryable", "selector": "#search-retry"},
      "timeout": 5000
    }
  ]
}
```

Use exact accessibility IDs with `#`; the trigger and recovery must be visible, enabled, actionable buttons in the named foreground app. Names label outcomes; each verdict is `pass`, `fail`, or `needs_agent`. Omit `trigger` and `recovery` to only observe the current app. A checkpoint can run at most one declared recovery tap and never replays input after an unknown dispatch. A preexisting outcome on a triggered checkpoint, ambiguous or stale evidence, an unexpected foreground/modal, or an expired budget stops the step instead of guessing. Read the case marker, verdict, revision, and delivery receipt from the checkpoint entry in the batch metadata; the checkpoint does not take a second snapshot to manufacture a screen delta. Only `pass` counts as successful, even if a different outcome was confirmed. Attach or UI state can still change outside the daemon; this is not an atomic lock on iOS or Android.

### Local batch failure evidence

```sh
mobipilot --device <id> batch --file flow.json --evidence-dir ./qa-evidence
```

Evidence is opt-in and local. The bundle records metadata for the first failure and keeps the original exit result. By default it does not save raw commands, UI text, screenshots, or logs. Add `--evidence-screenshot` and/or `--evidence-logs` only when the target and its contents are safe to capture. These opt-in artifacts are best-effort samples taken after the failure, not proof of what was visible when it failed. They can contain private UI or log content and are not uploaded. Capture can be unavailable; it does not retry the failed input.

### Selector repair

For an unresolved click, fill, or type target, inspect the proposed repair against the current app before using it. CLI `--json` can include `data.selectorRepair`; MCP describes the hint in the error text. A suggestion is based on an earlier observation in the same app and window and the available candidate's identity and role. An ambiguous result is a set of choices to inspect, not a replacement. No suggestion sends input on its own.

### Record a session and replay it

`mobipilot --record login.json ACTION ...` appends each `click`, `fill`, `type`, `press`, `swipe`, `scroll`, `open`, `link` and `close` that succeeded, and met its `--expect`, to a recording, and `mobipilot batch --file login.json` replays it; there is no separate replay engine. Reads (`snapshot`, `get`, `screenshot`, `wait`) are not recorded, and neither are `--device` and `--session` as steps: a replay runs on the target of its own command line, and the file's header notes the `device` and `session` the recording ran with, when they were given. The file is `{"mobipilot_recording": 1, "secrets": [...], "steps": [[argv], ...], "warnings": [{"step", "message"}]}`, rewritten whole by a rename at each step; a file that is no recording is left alone, and a second session recorded into the same file continues it.

- **Stable selectors.** A ref does not survive a session, so a step that gave a ref (`click @e3`) is written with what the screen showed for it just before the action: `#id` when it has one, else `role=ROLE text==NAME`. A name that another element of the screen shares gets `nth=N` in front (`nth=2 role=button text==Delete`); an id with a comma or a bracket is read whole. A ref that has neither a stable id nor a unique name is recorded as given, with a warning on the reply and in `warnings`; so is a click by coordinates. A selector the command gave is kept as it is.
- **Guards.** A step keeps the `--expect` or `--expect-gone` the command had. A click, press, swipe or scroll without one gets `--expect=TEXT` from the screen's delta after it (the first added heading, else the first added name) when the reply carries a delta, that is without `--no-delta` and in a single command; none otherwise. A fill or type gets none.
- **Secrets.** Typed text is written as text only when all of these hold: the field was identified (a ref, or the selector, read from the screen before the action), its id and name do not contain `pass`, `pin`, `otp`, `secret`, `token`, `cvv` or `code`, and the daemon's own read-back of the reply says the field showed the text unmasked (`verified: "text"`). Otherwise, a masked field, a focused field typed into with no target, a field that could not be identified or read back, the text is recorded as `${SECRET_N}` (N the step's number) with a warning, and `secrets` lists it. `fill` and `type` take `--record-as VAR` to name the placeholder yourself. A `fill` or `type` whose read-back differed (`verified=false`) is not recorded. `open --env` and a `link` URL with a query, fragment or credentials are not recorded either, since their values may be tokens: the reply's warning says so, and the step is added to the file by hand. A text that starts with `-` is written behind `--`. A click's `--expect` is the first stable text its delta added, skipping toasts, status lines, clocks and counts; `press`, `swipe` and `scroll` record none.
- **Replay.** `batch --file` reads each name `secrets` lists from the environment, and substitutes `${NAME}` once, only in the text a `fill` or `type` enters: not in a selector, a link, an `--env` or a flag, and an undeclared `${X}` stays as written. A value that holds `${B}` is not expanded again. The output shows each value as its placeholder, in the text or JSON-escaped; a value shorter than 4 characters is hidden only where it is a whole text or stands quoted, so that the output is not corrupted. A file you did not write can still name any variable as a secret and type it into a field, so read a recording before you replay it. The recording's file is written through a new temporary file made exclusively (mode 600), then renamed.
- **Replay.** `batch --file` reads each name in `secrets` from the environment before running anything and fails with `invalid_argument`, nothing run, if one is unset. It replaces `${NAME}` only for the names the file declares, and shows the placeholder, not the value, in its output, including the daemon's read-back of a fill. Batch parsing evaluates nothing else.

Not done: export to Maestro YAML, and recording `wait` steps.

### Capabilities

`mobipilot --json capabilities` (the MCP tool `capabilities`, read-only) asks the daemon what each connected target supports; `--device` or `--platform` narrows it. It probes nothing and attaches nothing: a value comes from what the code does for the target's class, and, once the target is attached, from what its driver reports. What neither settles is `unknown`. The reply is `{targets: [...], host: {...}}`; each target has `id`, `platform`, `class` (`simulator`, `android-emulator`, `android-device` or `ios-device`), `name`, `attached` and `capabilities`, whose entries are all `{supported: "yes"|"no"|"unknown", via, note}`:

| Capability | Derived from |
|---|---|
| `frames` | `unknown` until the target is attached; then `yes` with `via` the driver's frame source (`scrcpy video stream`, `emulator controller`, `agent`, `camera`, `screenshots`; `display` on a Simulator), or `no` with the driver's `frameError` as the note |
| `permission` | `yes` on a Simulator (`xcrun simctl privacy`, macOS host, exact UDID; the note says which services depend on the host's simctl, camera and notifications may be refused), `no` elsewhere (`crates/cli/src/privacy.rs`) |
| `alert` | `unknown` on every class: the command is the same code everywhere and is not verified per target; it needs a system dialog in the tree |
| `keyboardHide` | `yes` with `via` `Back` on an Android emulator and `Escape` on a Simulator; `unknown` on an Android device and an iPhone; never sends Return |
| `textEntry` | `via` `paste` on a Simulator (pasteboard, paste banner) and `set` on Android; `unknown` on an iPhone, which may paste long or non-ASCII text, as a reply's `method` says |
| `verifyEach` | `yes` on a Simulator, `unknown` elsewhere; the note states its constraint, a readable unmasked field value |

`host` carries what the drivers add about the machine, as `doctor` does: `androidScrcpy` is `{setting: "auto"|"off"|"jar", jar}`, the jar that gives Android devices frames, null when none is found. `doctor` has a `scrcpy` check on the same data (warn without a jar, skip when `MOBIPILOT_ANDROID_FRAMES=off`).

### Frames: on or off

Frames are a second signal that the screen changed, read from pixels where the tree has none. `status` says which source a target has (`frames: scrcpy video stream`, `the phone as a camera`, `screenshots polled`, or `none`), and a click's reply carries `first frame change` only while there are frames. The sources, their switches and limits are in Quick start.

| | Android, scrcpy | iPhone, camera | iPhone, polled screenshots |
|---|---|---|---|
| Switch | jar installed; `MOBIPILOT_ANDROID_FRAMES=off` | Camera permission; `MOBIPILOT_IOS_FRAMES=camera` | `MOBIPILOT_IOS_FRAMES=screenshots` |
| First change after a click, against the tree's | 159 against 784 ms (Micelle, 16 clicks), 72 against 97 ms (launcher, 60 clicks) | 48 to 210 against 480 to 570 ms, 4 clicks per case | 113 to 231 against 460 to 590 ms, 4 clicks per case |
| Moves the settle's quiet window | no: the tree alone does | yes | yes |
| Cost measured | none: no case ran longer than with frames off (96 steps) | the Camera permission; no gain over polled screenshots shown | 29 pictures a second, against 54 for the camera |
| Not measured | screens without a tree; CPU and battery of the stream | the same; the phone's USB link dropped from usbmuxd several times, cause not found | the same |

The Simulator and the emulator's controller have streams of their own, which do move the quiet window.

What an agent should take from it: frames are for noticing a change sooner, never for proving a result. Leave them on when the source is there, turn them off to rule the stream out when a screen reads oddly, and check a state with `snapshot`, `get` or `wait --text`. The history of the Android numbers: with the frames also moving the quiet window, link, scroll and click ran 0.9 to 1.9 s longer than with frames off, because scrcpy's packets outlast the content's movement; and with the screen's size read from scrcpy's own 324 by 720 capture display, a scroll of 600 points took 4 strokes instead of 1. Both are fixed; the runs are in the CHANGELOG.

## Agent surfaces

Two surfaces drive the same daemon, and a session one of them leaves is where the other finds it.

- **The CLI**, `mobipilot`, for a shell, a script, a harness and the skills written for agent-browser: it follows that tool's grammar, `@eN` refs and JSON envelope, one process per command at about 5 ms (Agent guide; `crates/cli/README.md`).
- **The MCP server**, `mobipilot-mcp`, for a client that calls tools over the Model Context Protocol, Claude Code, Claude Desktop, Codex or Cursor: a stdio server the client starts, with one tool per action an agent drives, 20 with `help` and `batch`, under agent-browser's names where the concepts match (`snapshot`, `click`, `fill`, `type`, `press`, `swipe`, `scroll`, `screenshot`, `wait`, `get`, `open`, `link`, `close`) and the daemon's elsewhere (`devices`, `status`, `capabilities`, `doctor`, `diff_snapshot`), input schemas from the request types, results as the CLI prints them, the same refs, codes and sessions, and the agent guide behind its `help` tool. It starts the daemon beside itself on the first call, as the CLI does, acts in a session of its own and releases its target with the app running when it exits (`crates/mcp/README.md`).

Take the CLI where the agent runs commands, the server where the client speaks MCP and would otherwise wrap the CLI in a shell tool. Both come out of `cargo build --release`, the release's tarballs and Homebrew (Install), and the server takes the CLI's environment (`MOBIPILOT_SOCKET_DIR`, `MOBIPILOT_DRIVERS` for a phone, the settings file) from the entry that starts it.

`mobipilot setup` registers the server with Claude Code, Codex, Cursor and Claude Desktop in one command (`--agent`, `--scope user|project`, `--dry-run`, `--remove`, `--read-only`); by hand, per client:

**Claude Code.** `claude mcp add --transport stdio mobipilot -- /path/to/target/release/mobipilot-mcp`, with `--scope project` for a `.mcp.json` the repository shares, or the entry in a JSON file passed as `--mcp-config`, the form the acceptance used:

```json
{"mcpServers": {"mobipilot": {"command": "/path/to/target/release/mobipilot-mcp", "env": {"MOBIPILOT_DRIVERS": "simulator"}}}}
```

The permission rule for every tool of the server is `mcp__mobipilot__*`, which print mode (`claude -p --allowedTools`) needs, since it cannot ask.

**Claude Desktop.** The same entry under `mcpServers` in `claude_desktop_config.json` (Settings, Developer, Edit Config), with the binary's full path, since the app does not read a shell's `PATH`, or the entry with the full path (`command -v npx`):

```json
{"mcpServers": {"mobipilot": {"command": "/path/to/target/release/mobipilot-mcp", "args": [], "env": {}}}}
```

**Codex.** In `~/.codex/config.toml`; the approval mode is what the acceptance found `codex exec` needs, since it runs with approvals off and otherwise fails every call to a tool not annotated read-only with "MCP tool call requires approval, but approval policy is never", while `snapshot`, `get`, `wait` and the other read-only tools run:

```toml
[mcp_servers.mobipilot]
command = "/path/to/target/release/mobipilot-mcp"
default_tools_approval_mode = "approve"   # "writes" asks before each acting tool in the interactive client
```

Codex gives a call 60 s, which the server's bound of 55 s stays under, and shows the model a result's `structuredContent` alone when there is one, so leave `--structured` off there (`docs/research/agent-surfaces.md`, How the clients consume servers).

**Cursor.** The same JSON as Claude Code's, either form, in the project's `.cursor/mcp.json` or in `~/.cursor/mcp.json`.

The server's flags, each in `crates/mcp/README.md`:

- `--tools read-only` serves `devices`, `status`, `capabilities`, `doctor`, `snapshot`, `diff_snapshot`, `get`, `wait`, `screenshot` and `help` alone, for a client that may only look; it also passes Codex's `writes` approval mode without a prompt.
- `--call-timeout <seconds>` bounds every call, 55 by default: a waiting tool's `timeout` is capped at it less 2 s, a call that names none keeps the daemon's default of 10 s, progress goes to the client every 5 s, and a call past the bound is cancelled in the daemon.
- `--structured` adds an `outputSchema` to each tool and a `structuredContent` to each result, for a client that reads JSON rather than the text.

**Acceptance.** A fresh Claude Code session given only the server's card and `help` opened the SwiftUI fixture on the Simulator, signed in, waited for the change, scrolled to a row, opened its detail and took a screenshot in 21 turns and 19 tool calls with none failed, $1.03 and 89 s; Codex did the same in 1 turn and 16 calls in 37 s (`reports/12.1-mcp-acceptance.md`).

**Real apps.** Five passes of nine tasks each on the Simulator's and the emulator's own apps (2026-10-20 to 2026-11-05, Claude Code, one run per task) went from 9 failed calls of 104 to 1 on iOS; the last pass had 7 on Android. [The full account](https://github.com/BuiHung1612/mobipilot/blob/6e4e790/docs/reference.md#agent-surfaces).

### Terminal action trace

Set `MOBIPILOT_TERMINAL_TRACE` on the CLI process or MCP server to append opt-in, versioned JSONL. Use a distinct file from the CLI's unchanged `--trace`. Pick a fresh path per QA run and give both clients the same absolute path to collect their records together. A process gets an opaque `run_id` with local `ordinal` values: read the pair, not the ordinal alone, as a record key. In a batch, each attempted step gets a row; the envelope and steps skipped by bail do not add action rows.

Each row has schema version 1 and gives the source, canonical action, outcome, known error code (unlisted codes become `other`), dispatch, verification, observation and elapsed wall time for the logical action. A successful request is not proof that a case passed. If the client dies or cancels before the step's final response, a missing row does not say whether the input went in. No inputs, URLs, UI or device identifiers go into these rows. If the trace cannot be written, the action's result does not change; do not retry an action merely to recover its trace.

## Measured

Measured in October 2026 on an Apple M1 Max, on the original project's builds, with a harness since removed. They are not measurements of the current version. [The full tables, method and caveats](https://github.com/BuiHung1612/mobipilot/blob/6e4e790/docs/reference.md#measured) are in the history. Each value is the p95 of 50 iterations (20 on the Nexus 5X); a pair is the two fixtures of the platform.

| | Simulator, iOS 26.5 (SwiftUI, Expo) | Emulator, API 36, controller on (Expo, Compose) | Nexus 5X, Android 8.1 (Expo, Compose) | iPhone SE, iOS 26.6.2 (SwiftUI, Expo) |
|---|---|---|---|---|
| CLI process start | 5.9 ms | 11.6 ms | 6.3 ms | 7.0, 7.6 ms |
| Cold attach | 947, 838 ms | 894, 1,208 ms | 13.9, 3.1 s (over its 1.5 s gate) | 4.1, 2.3 s |
| Warm snapshot, 500-cell screen | 7.9, 7.7 ms | 12.8, 19.4 ms | 7.0, 8.7 ms | 8.6, 9.4 ms |
| Tap dispatch | 1.6, 0.2 ms | 2.8, 3.3 ms | 16.4, 11.4 ms | 55.1, 54.6 ms |
| Tap to frame change | 73, 48 ms (median) | 52.5, 55.1 ms | no frame stream | 364, 180 ms |

How many times faster mobipilot's median was on whole flows; under 1, the other tool was faster. "Not timed" means the other tool failed the flow's final check.

| Flow | Simulator, Maestro 2.10.0 | Simulator, agent-device 0.21.14 | Emulator, Maestro | Emulator, agent-device | iPhone SE, WebDriverAgent 16.14.1 | iPhone SE, agent-device |
|---|---|---|---|---|---|---|
| login | 6.10x, 6.45x | 2.11x, 2.14x (90 % failed) | 14.76x, 6.75x | 2.89x (24 % failed), 1.70x | 0.94x, 0.97x | 1.80x, 1.85x |
| list-scroll | 6.06x, 6.05x (26 % failed) | not timed | not timed | not timed | 0.36x, 0.37x (6 % failed) | not timed |
| big-screen | 8.51x, 7.13x | 1.24x, not timed | 8.39x, 4.32x | 1.19x (76 % failed), 1.06x | 0.76x, 1.12x | 0.79x, 1.14x |

The host-side paths have Criterion benches: `cargo bench -p mobipilot-mirror --features benchmarks -- --noplot`, and the same for `protocol`, `daemon`, `mcp`, `android` and `simulator`. Compare two runs only on a quiet host.

## Status and limitations

[The longer list, with each finding's evidence](https://github.com/BuiHung1612/mobipilot/blob/6e4e790/docs/reference.md#status-and-limitations), is in the history.

- **Private interfaces.** The drivers use private Apple frameworks, private XCTest calls and hidden Android APIs. This is development tooling; nothing of it ships inside an app.
- **Few devices have run.** OEM Android builds, most Android levels between 8.1 and 16, and most iPhones and iOS versions are unverified.
- **One automation owner per device.** While the daemon holds a device, Maestro, Appium and `uiautomator dump` cannot run against it; on an iPhone, two tools' runners take turns.
- **An iPhone needs a person at times**: the passcode for "Enable UI Automation" when a runner starts, and an unlock, since a locked phone fails with `device_locked`. If DVT refuses its process-control channel, the phone cannot be driven until it answers again or is rebooted.
- **iPhone reads are slow.** A read of a 500-cell screen takes 450 to 650 ms. A view the app marks modal, other than an alert, is not marked, and a row a floating tab bar covers is left out.
- **What covers a view is inferred.** Neither platform reports it inside a window, so a transparent view over others hides what it spans as if it showed. A control under the status bar strip reads as in view, and its tap has no effect.
- **Jetpack Compose** sends no accessibility events, so its windows are re-read after each action and every second.
- **React Native text entry** drops keys at times under host load. `fill` reads the field back and repairs it with a paste; a lost paste fails with `text_mismatch`.
- **iOS 27.0 Simulator.** `scroll --until` can carry a React Native list past the row it looks for (found in 1 run of 4).
- **First boot.** On a Simulator whose first boot did not come from the driver, the first tree reads can fail for several seconds; retry.
- **Late effects.** A click whose effect comes after the window it watches answers `no change`; `wait` with `change` collects it. An animation that pauses longer than about 430 ms can end a settle early.
- **Emulators under load.** A cold `open` can take longer than the default 10 s and fail with `deadline_exceeded`; pass a `timeout`. Chrome may show "isn't responding" soon after a boot.
- **Safari.** A page's content is not in the iOS tree: use `get page` on a Simulator, or a screenshot. Its address bar is a plain text without a ref, which the full listing names `TabBarItemTitle`.
- **Not built:** a CDP endpoint, and decoded Android video.
