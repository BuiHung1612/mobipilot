# Physical iPhones over Wi-Fi: the one device session

The checklist for the session that runs stage 2's design A on a phone (`ios-wifi.md`, "Stage 2"). Stage 2 is built and tested against fakes; every step below settles something that was not run. Do the steps in order, in one sitting, with one phone. Nothing here names a device: `<udid>`, `<team>` and `<socket dir>` are yours.

**Before you start**

- The phone is unlocked, on the same Wi-Fi as the Mac, with Developer Mode on, the Mac trusted, and Finder's "Show this iPhone when on Wi-Fi" on (set it once over the cable).
- `MOBIPILOT_IOS_TEAM` is exported (the paid team's identifier) and a valid Apple Development signing identity and the provisioning profile `agent-ios/README.md` names are in the keychain. Without them the runner cannot be built or installed and every step below stops at `no_signing_identity`.
- **Installing the runner writes to the phone**: it replaces the app `dev.mobipilot.runner` (0.2.2 on a phone that had the old one), through the installation proxy. Nothing else on the phone is touched; remove the app by hand to undo.
- Build the runner once with the new VERSION (0.3.0): `cd <repo> && export MOBIPILOT_IOS_TEAM=<team> && just agent-ios-build`. Expected: `agent-ios/dist/MobipilotRunner-Runner.app` exists. Then, in the shell used for every step: `export MOBIPILOT_DRIVERS=simulator,ios MOBIPILOT_IOS_RUNNER_APP=$PWD/agent-ios/dist/MobipilotRunner-Runner.app MOBIPILOT_SOCKET_DIR=/tmp/mp-wifi-test`, `cargo build --release -p mobipilot -p mobipilot-daemon -j2` (add `SKIP_AGENT_BUILD=1 MOBIPILOT_EMULATOR_PROTO=$PWD/crates/android/proto/emulator_controller.proto` on a host without Kotlin) and put `target/release` on `PATH`.
- Keep a private notes file; each step says what to write down.

## 1. Cable attach regression (the USB path must be what it was)

Cable in, Wi-Fi sync on, phone unlocked.

```sh
mobipilot devices --platform ios                         # expect transport usb
mobipilot --device <udid> snapshot -i                     # first attach: installs 0.3.0 over the old runner
mobipilot --device <udid> status                          # expect runner Ready, agent "mobipilot-ios-runner 0.3.0"
mobipilot --device <udid> screenshot /tmp/mp-wifi-test/usb.jpg
mobipilot --device <udid> close
```

Expected: `transport usb`; the attach succeeds in a few seconds (cold attach was 2.1 s at p50 before; the first one here also installs); the runner reports 0.3.0. **Decision it feeds:** if this fails, stage 2 broke the USB path (a new hello version, the new `agent_ios_start` ABI, the env handling): stop and bring back the failing output; nothing else below matters until it passes. Write down the attach time and the snapshot time (step 3 compares with them).

## 2. Wi-Fi attach

Unplug the cable. Wait until `mobipilot devices --platform ios` shows the phone with `transport wifi` (it can take up to about a minute; the phone must be awake).

```sh
mobipilot --device <udid> snapshot -i
mobipilot --device <udid> status
```

Expected: an attach succeeds, `status` shows the target's tunnel open, the runner `Ready` with agent `mobipilot-ios-runner 0.3.0`, and the screen's elements. Then check the safety property: the runner listens on the tunnel only. With the phone's Wi-Fi address from Settings > Wi-Fi (the phone's own LAN address, `<phone ip>`), `nc -z -w 3 <phone ip> 27183; echo $?` must print `1` (refused or filtered), and the same on the phone's link-local address. **Decision it feeds:** a pass means design A works end to end and the stage is done. If it fails, the message says which link broke:

| Failure | Meaning | Next |
|---|---|---|
| `runner_start_failed` naming `MOBIPILOT_RUNNER_BIND ... cannot start the agent ... Can't assign requested address` | the runner process cannot bind the tunnel's device end (unknown 2 in `ios-wifi.md`) | the address does not exist for that process: try the address the test manager's own tunnel assigns; if none, design A is dead, fall back to B or to the cable |
| `runner_start_failed` naming `is not a loopback, private, unique-local or link-local address` | the tunnel's address is not in the ranges the runner accepts | read the address in `status`'s tunnel, widen `listen_plan` if it is a legitimate tunnel range |
| a timeout at "the runner's hello", the runner started (`status` shows `waiting for the runner's hello`) | the environment did not reach the process (unknown 1: it listens on the loopback), or the connection through the software tunnel is refused or the peer check closes it (unknown 3) | rerun with `MOBIPILOT_RUNNER_PEER_CHECK=off` in the daemon's environment (`mobipilot shutdown`, export, retry): if it then works, the peer's source address is not the tunnel's host end; if it still times out, the variable did not arrive, or the route does not reach the listener |
| `runner_version_mismatch` naming 0.2.2 | the bundle was not found or not installed | check `MOBIPILOT_IOS_RUNNER_APP` |
| `install_failed` or a hang in "installing the runner's bundle" | the installation proxy or AFC over the Network provider (unknown 4) | install once over the cable (step 1 did), and retry: the runner is then not reinstalled |

The attach error carries the runner's own `XCTFail` reason, so no device log is needed. Write down which row you met.

## 3. Latency against the cable

Over Wi-Fi first (phone still unplugged), then over the cable (plug in; wait for `transport usb`; `mobipilot --device <udid> close` before each switch so the next attach takes the other route). Use a screen with a real app open, for example Settings.

```sh
mobipilot --device <udid> open com.apple.Preferences --wait
for i in 1 2 3 4 5 6 7 8 9 10; do /usr/bin/time -p mobipilot --device <udid> snapshot -i >/dev/null; done 2>&1 | rg real
for i in 1 2 3 4 5 6 7 8 9 10; do /usr/bin/time -p mobipilot --device <udid> screenshot /tmp/mp-wifi-test/s.jpg >/dev/null; done 2>&1 | rg real
for i in 1 2 3 4 5 6 7 8 9 10; do /usr/bin/time -p mobipilot --device <udid> click 'text=General' >/dev/null; mobipilot --device <udid> click 'text=Settings' >/dev/null; done 2>&1 | rg real
```

The click loop is one click on General and one on the Back button's "Settings" label, so each iteration is two clicks. Each `real` includes the CLI process, which is the same on both routes. Expected, from the cable's earlier measurements: a warm snapshot in the tens of milliseconds of daemon time, a click about 55 ms to the HID dispatch. Write down the median and the worst of each, Wi-Fi against cable. **Decision it feeds:** Wi-Fi no worse than about three times the cable on snapshot and click is usable for an agent's loop; a screenshot over jktcp's one-segment-at-a-time stream may be several times slower (the screenshot is the bulk transfer, the runner's frames are small), in which case frames should stay on polled low-quality screenshots over Wi-Fi. Also note the first frame stream's start time over Wi-Fi: the camera path waits up to 4 s for a capture device that a Wi-Fi phone does not have before it falls back, and `MOBIPILOT_IOS_FRAMES=screenshots` skips the wait; if the 4 s shows, make that fallback immediate for network entries.

## 4. Tunnel stability: ten minutes, and the phone's sleep

Wi-Fi attach in place (`snapshot -i` once). Then:

```sh
for i in $(seq 1 120); do
  mobipilot --device <udid> snapshot -i >/dev/null && echo "$(date +%T) ok" || echo "$(date +%T) FAIL"
  sleep 5
done | tee /tmp/mp-wifi-test/stability.log
mobipilot --device <udid> status | rg -i "restarts|last_death|tunnel"
```

That is ten minutes of a command every 5 s. Expected: every line `ok`, `restarts 0`. Then let the phone sleep: press its side button, wait 2 minutes, and run `mobipilot --device <udid> snapshot -i` three times 10 s apart, then unlock the phone and run it again; then move the Mac to another Wi-Fi network or turn Wi-Fi off and on for 10 s and run it again. Expected: while the phone is asleep or locked the commands fail with `device_locked` or `disconnected` (the wording may say "unplugged", which is about the cable only); after the unlock the next attach succeeds without a restart of the daemon. Write down: the first failure's time and code, whether the runner restarted (`restarts 1` is the supervisor doing its job), whether a restart over the tunnel reopened the tunnel (the address the runner binds is the one the host's tunnel has: a restart that fails with the bind error here means the address changed between tunnels), and whether the phone dropped out of `devices`. **Decision it feeds:** zero failures in ten minutes and a clean recovery after sleep means Wi-Fi is a supported transport; a drop in the tunnel without recovery means a reconnect step is needed at the transport (reopen the tunnel, then restart the runner, which the supervisor already does once); a phone that never comes back after sleep means document Wi-Fi as foreground-use only.

## Afterwards

`mobipilot --device <udid> close`, then `mobipilot shutdown` (the daemon on `/tmp/mp-wifi-test` is yours), and `rm -rf /tmp/mp-wifi-test`. Bring back, for each step, the table row met or the numbers, and `status` output with the udid replaced by a placeholder; update `ios-wifi.md` from "implemented, not verified" to the measured result.
