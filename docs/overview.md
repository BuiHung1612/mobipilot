# mobipilot overview

How mobipilot works, and why it is built this way. Usage is in the [README](../README.md) and [reference.md](reference.md). The original document, with a sourced comparison against Maestro, agent-device and Appium, spike results and links to every design record, is [in the history](https://github.com/BuiHung1612/mobipilot/blob/6e4e790/docs/overview.md).

## The idea

Most tools read the screen from the device each time they are asked, and wait for the app to go idle first. mobipilot keeps a daemon on the host that holds a **replica** of every attached screen: its windows, accessibility tree and latest frame. Change events, frame hashes and re-reads keep it current, and snapshots, waits and settle checks are answered from it.

One daemon owns every target, since Android permits one UI automation owner per device. Sessions are claims inside it, with refs, diffs and timeouts of their own.

## How each platform is reached

| | Runs on the device | Tree | Input | Change signal |
|---|---|---|---|---|
| Android | one dex, started with `app_process` as the shell user; no APK | the agent's own UI automation connection | the agent, or the emulator's gRPC controller | accessibility events; Compose re-read after each action and every second; frames from the emulator's controller or scrcpy |
| iOS Simulator | nothing installed; a Rust reader spawned into the Simulator | one XCTest snapshot call per read | `dtuhidd`, from the host | display frames, and re-reads |
| Physical iPhone | a signed XCTest runner in Rust, kept for the session | XCTest's snapshot, through the runner | `dtuhidd` from the host from iOS 18; the runner for text, for Home and below iOS 18 | screenshots polled from the host, or the camera path |

- Android is reached through the daemon's own client of the adb server, with no `adb` process per command.
- The iPhone is reached through the `idevice` crate in the daemon's process: a CoreDevice tunnel without root, and the runner's socket through usbmuxd.
- An iPhone's tree lives in the test automation session, which only an XCTest runner holds; that is why the phone alone needs a signed app.

## Protocols

- **Daemon to device: CBOR.** Length-prefixed frames, one protocol for the Android agent, the Simulator's reader and the iPhone's runner (`crates/protocol/README.md`). It was chosen over JSON, MessagePack and protobuf for its size, decoding time, small dex and self-describing format. Golden samples hold the Rust and Kotlin codecs to the same bytes.
- **Client to daemon: JSON lines** over a Unix socket, one reply per request (`crates/daemon/README.md`). The request and reply types are in `crates/wire`, which the CLI, the daemon and the MCP server share.

## Two surfaces, one daemon

The CLI follows agent-browser's grammar, refs and JSON envelope. The MCP server serves the same actions as tools and prints its results with the CLI's own formatter, so a new action is a type in `crates/wire`, a handler in the daemon, and an entry in each surface.

## Where to read more

Limits and measurements: [reference.md](reference.md#status-and-limitations). Components: [protocol](../crates/protocol/README.md), [mirror](../crates/mirror/README.md), [Android driver](../crates/android/README.md), [Simulator driver](../crates/simulator/README.md), [iPhone driver](../crates/ios/README.md), [daemon](../crates/daemon/README.md), [wire types](../crates/wire/README.md), [CLI](../crates/cli/README.md), [MCP server](../crates/mcp/README.md), [Android agent](../agent-android/README.md), [iPhone runner](../agent-ios/README.md), and the [fixture contract](../fixtures/CONTRACT.md).
