# Setting up a physical iPhone

Driving an iPhone needs a small runner app signed with your Apple development certificate and installed on the phone. This page gets a new machine there. Everything below runs on macOS with Xcode; names in angle brackets are yours (`<udid>`, `<team>`).

## Prerequisites

On the Mac:

- Xcode (27.0 was the version tried) with the iPhoneOS SDK, selected with `xcode-select`.
- An Apple ID signed in at Xcode > Settings > Accounts, so that Xcode holds your team and its "Apple Development" certificate (Manage Certificates > +, if the list shows none).
- The Rust target for the runner: `rustup target add aarch64-apple-ios` (`rust-toolchain.toml` names it).

On the phone:

- Developer Mode on: Settings > Privacy & Security > Developer Mode, then the restart and the passcode.
- The Mac trusted: unlock the phone, connect the cable, tap Trust and enter the passcode.
- Unlocked, with Auto-Lock at Never for long runs.
- Optional, for Wi-Fi: in Finder select the phone and tick "Show this iPhone when on Wi-Fi" once over the cable. `docs/ios-wifi-device-test.md` is the checklist for the Wi-Fi session; Wi-Fi attach is built against fakes and not yet verified on a phone.

## One-time setup

1. Build and sign the runner. From a checkout:

   ```sh
   agent-ios/build.sh --list          # what it would use; builds nothing, changes nothing
   just agent-ios-build               # or: agent-ios/build.sh
   ```

   `build.sh` reads the provisioning profiles Xcode keeps (`~/Library/Developer/Xcode/UserData/Provisioning Profiles` and `~/Library/MobileDevice/Provisioning Profiles`) and the keychain's valid identities, both read-only, and signs with the one viable team. Nothing needs setting by hand. A viable candidate is an unexpired development profile whose App ID allows `dev.mobipilot.runner` (exactly, as `TEAM.*` or as `*`), that holds a certificate the keychain lists as valid, and that lists your phone when you name it: `agent-ios/build.sh --device <udid>` or `MOBIPILOT_IOS_DEVICE=<udid>`. The certificate is matched by SHA-1, so two certificates with one name do not collide. The result is `agent-ios/dist/MobipilotRunner-Runner.app`. The daemon finds it there, or where `MOBIPILOT_IOS_RUNNER_APP` points.

2. Check the host, read-only:

   ```sh
   mobipilot doctor      # ios-signing, ios-runner, ios-devices
   mobipilot devices     # the phone, its state, transport usb or wifi
   ```

   `ios-signing` says which team the build will use, or lists the teams to choose from. `devices` shows the phone's readiness state (`ready`, or an error code from the table below).

3. First attach. `mobipilot --device <udid> snapshot -i` installs the runner on the phone and starts it. **This writes to the phone**: it installs `dev.mobipilot.runner` (and, as an XCTest runner, may ask on the phone to "Enable UI Automation": approve it with Touch ID or the passcode; it is asked once after each restart). Later attaches reuse it and replace it only when the daemon expects another version.

## Several teams

A personal team and an organisation's team can both be in the keychain. `build.sh` and `mobipilot doctor` never guess between teams: with more than one viable team they list each (team id, certificate common name, profile, expiry, whether the device was checked) and stop. Choose by exporting one or more of:

```sh
export MOBIPILOT_IOS_TEAM=<team>          # the team identifier
export MOBIPILOT_IOS_PROFILE=<profile name>   # optional, when a team has several profiles
export MOBIPILOT_IOS_IDENTITY=<sha-1 or part of the certificate name>   # optional
```

Within one team an exact App ID profile beats a wildcard one, then the later expiry wins. Team identifiers are never written to a tracked file; the signed bundle embeds the profile and stays under `agent-ios/dist`, which git ignores.

## No viable profile

A paid team can create a wildcard profile for `dev.mobipilot.*` in the developer portal. A free or personal team has no profile for `dev.mobipilot.runner` until Xcode makes one, and no script can create it. One time:

1. In Xcode: File > New > Project > iOS App, team = your team, Bundle Identifier = `dev.mobipilot.runner`.
2. Pick the phone as the run destination and press Run once (unlocked, trusted, Developer Mode on).
3. Xcode creates "iOS Team Provisioning Profile: dev.mobipilot.runner". Run `agent-ios/build.sh --list` again. A wildcard profile ("iOS Team Provisioning Profile: \*") also works if you have one.

Free personal teams: Apple limits their profiles to 7 days, and the number of apps and devices. This is known Apple behaviour; it was not measured here. After the profile expires, `build.sh --list` skips it as `expired`: make a new one by running the empty app from Xcode again, then rebuild and attach (the runner on the phone stops launching once its profile expires).

## Errors and fixes

| Code | Meaning | Fix |
|---|---|---|
| `no_signing_identity` | This Mac has no valid Apple Development identity for the team, or `MOBIPILOT_IOS_TEAM` is unset with several teams in the keychain | Create the certificate in Xcode (Settings > Accounts > Manage Certificates); with several teams, export `MOBIPILOT_IOS_TEAM` as `mobipilot doctor` lists |
| `not_trusted` | No pairing record, or the phone refused this Mac's | Unlock the phone, connect the cable, tap Trust, enter the passcode; opening Finder with the phone connected starts pairing |
| `developer_mode_off` | Developer Mode is off | Settings > Privacy & Security > Developer Mode, on, restart, confirm |
| `device_locked` | The phone is locked | Unlock it; set Auto-Lock to Never for long runs |
| `disk_image_unmounted` | The developer disk image is not mounted, as after every restart | Connecting mounts Xcode's; the Mac needs to be online. `xcrun devicectl device info ddiServices --device <udid>` mounts it by hand |
| `automation_not_enabled` | XCTest waits for "Enable UI Automation" | Approve it on the phone (Touch ID or passcode) within 60 s |
| `runner_start_failed` | The runner did not start; the message gives the reason | Common causes: a profile that does not list the phone or has expired (`agent-ios/build.sh --list --device <udid>`), a certificate not trusted on the phone (Settings > General > VPN & Device Management > trust the developer), a locked phone. Rebuild with `just agent-ios-build` and attach again |
| `runner_version_mismatch` | The runner on the phone is another version than the daemon expects and no bundle was given to replace it | Build the runner (`just agent-ios-build`) so the daemon finds `agent-ios/dist/MobipilotRunner-Runner.app`, or point `MOBIPILOT_IOS_RUNNER_APP` at a bundle |

`agent-ios/build.sh` itself exits 2 when several teams are viable (the list is on stderr) and 3 when none is (the reasons and the one-time step above are on stderr).

## What was verified

The selection rules are tested on fixture profiles and keychain listings (`just scripts-test`, and the Rust unit tests behind `mobipilot doctor`). Not verified here: signing with a real keychain, real Xcode-made profiles, the first install on a phone, and the 7-day free-team expiry.
