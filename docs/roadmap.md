# Roadmap

Ideas taken from a survey of similar projects (agent-device, mobile-mcp, Maestro, maestro-runner, appium-mcp, droidrun, mobile-use, Open-AutoGLM, AndroidWorld/MobileWorld/Android-Lab, Midscene). Source numbers are vendor-reported and unverified. Groups are worked in order; tick items off as they land.

## A. Reliability (first)

- [x] A1 `dispatched: no|unknown|yes` on every failed input command (`element_covered` already refused before a tap). Lets an agent retry safely. (agent-device)
- [x] A2 Failed `type`/`fill` read-back carries the actual field value. Already true for `fill` (`text_mismatch`) and `type` (`verified:false` plus a warning); `type --verify-each` now carries it too. Silent text-input failure was the largest execution failure in mobile-use's analysis. (mobile-use)
- [x] A3 Stabilize the target's bounds across consecutive polls before a tap, refusing with `target_still_moving` (nothing dispatched) if they keep changing. (maestro-runner, agent-device)
- [x] A4 No-progress warning, for a click repeated on the same target with no frame or tree change after it (the other input commands carry no screen-changed signal yet). (mobile-use)
- [x] A5 (partial: only a uniformly black emulator frame; `FLAG_SECURE` and iOS expose no signal) `secure_surface` / `needs_human` warning on `FLAG_SECURE` or a black frame, beside the modal and keyboard warnings. (Open-AutoGLM)

## B. Tokens and latency

- [x] B1 Tiered element lookup: evaluated, not built. A selector resolves on the in-memory replica (listing 0.73 ms p50 on the Simulator, 0.83 ms on the emulator, docs/spikes/s15-profiles.md); the click cost is the 200 ms quiet window and post-action tree reads, which a native query would not remove. iOS has no cheaper query. Open: whether Compose's full re-read after each action merits a narrower read. (maestro-runner)
- [x] B2 Tree normalization: off-screen nodes are already left out of `snapshot -i` and counted in a hint line (refs stay stable); a label folded into a control gets no ref. Not built: re-aiming a tap at the ancestor's centre, which would move the tap off the drawn text and could hit another control. (maestro-runner)
- [x] B3 (partial) Regex selector `text~=`, snapshot `--scope` and a note when `--depth` cuts a listing (`--depth` already existed). Not done: large dumps written to a file with only path and size returned. (agent-device, appium-mcp)
- [x] B4 Agent-death policy stated in AGENTS.md: one read retry after 150 ms, inputs never replayed, a lost runner detaches the target and the next command attaches again. (maestro-runner)

## C. Larger features (need a product decision)

- [x] C1 (partial) `--record FILE` writes succeeded actions as a replayable `batch --file` script with stable selectors and `${VAR}` secret placeholders (`--record-as`). Not done: Maestro YAML export, `wait` steps. Masked-field detection is by field name only; `open --env` and `link` URLs are recorded as given. (agent-device, Maestro, Mobilewright)
- [x] C2 (partial) Design in docs/research/eval-harness.md; `mobipilot-bench` runs the 3 fake-driver tasks and host microbenchmarks, writes JSON and compares crates/bench/baseline.json (25% default tolerance); `just bench-check` gates locally. Remaining, out of scope for this baseline: tasks against a real emulator and sqlite/adb checks (the fixture apps keep state in memory only). (AndroidWorld, Android-Lab)
- [x] C3 `capabilities` (CLI, MCP) with six capabilities per target, `unknown` where there is no evidence; `doctor` checks scrcpy. Not done: Camera permission in `doctor`. (agent-device)

## D. Many agents on one host

- [x] D1 Default session scoped to the git worktree and device (explicit sessions override it), `device release --stale` for missing session records or five minutes idle, and strict foreground `open --wait` bounded by `--timeout`. Dead clients are reclaimed by idle time, not process-exit detection: a CLI session survives its individual processes. CLI, MCP and fake-driver tests. (agent-device)
- [x] D2 (partial) `device acquire`: a claim of the first free booted device, a FIFO queue with `--wait`, holders named in `no_free_target`, and `--new-simulator`, a Simulator made for the session and deleted on release or daemon exit. Ports need nothing: adb forwards take `tcp:0`, and the iPhone runner's port is on the device. Not done: in-use detection across daemons (claims are per daemon), reclaiming leased Simulators a crashed daemon left. Verified on a real Simulator (booting took 6 minutes on a host at load 500). (maestro-runner)
- [x] D3 Simulator attach sets and reads back Reduce Motion on and password AutoFill off, writes only changed values, and reports applied/skipped/failed attempts in `doctor` and the attached result in `status`; `MOBIPILOT_SIMULATOR_PREFS=0` skips it. Fake defaults tests cover idempotence, skip and failure. Live Simulator behavior, including running apps' cached preferences, has not been verified. (maestro-runner)

## E. Later, low priority

- [ ] E1 Session `note` command; per-app guidance cards; HTML/JSON report from `--trace`; RRR/ROR step-efficiency metrics.
- [x] E2 (partial) `logs`, `clipboard`, `location`. Clipboard is iOS Simulator only; GPS on an Android emulator is untested; no physical iPhone support. (mobile-mcp)
- [ ] E3 `skills get` so an agent loads instructions matching the installed version.

## F. Open tasks of the former OpenSpec changes

- [ ] F1 The alpha: the maintainer's approval, the published pre-release, `gh release verify` and `gh attestation verify` from a download, the clean-account install and the fixture's login flow; record the result. (alpha-release 2.3)
- [ ] F2 The runners' noise: run the micro suite five times on an Ubuntu runner and five on a macOS runner, and an A/B of `main` against `main` in three rounds; record each benchmark's coefficient of variation and the false-regression rate at thresholds of 5, 10 and 15% per runner kind in `crates/bench/README.md`, and set the default threshold from it. Go: a threshold under 15% at which `main` against `main` shows no regression; otherwise the micro job reports without failing. (ci-benchmarks 2.1)
- [ ] F3 After F2, the first dispatched micro A/B on both runner kinds with the threshold set; record the table and the minutes used. (ci-benchmarks 4.1)
- [ ] F4 Compare the first scheduled run of both suites with the dispatched run's artifact; record the ratios and the minutes. (ci-benchmarks 4.2)
- [ ] F5 Run both frame streams on a physical Android phone and iPhone. (device-frame-streams 5)
- [ ] F6 A nicer error when Vision itself fails: today the user sees `ocr failed: ... CRImageReaderError error 1` or `e5rtError`, which `AGENTS.md` explains. (ocr-command 6)
- [ ] F7 A daemon-side cutoff, so a command is skipped when its client gave up during a slow first attach: needs new worker state; `MOBIPILOT_DEFAULT_TIMEOUT` covers it meanwhile. (ocr-command 7)
- [ ] F8 Verify `ocr` on Android and on a non-macOS host: no Android device was used, and `ocr_unavailable` is compiled only off macOS and never ran. (ocr-command 8)
- [ ] F9 A runtime fallback of `press home` to the runner when `dtuhidd`'s home has no effect: `MOBIPILOT_IOS_INPUT=runner` is the workaround. (ocr-command 9)

## Avoid

- Telemetry on by default.
- Depending on closed-source device agents.
