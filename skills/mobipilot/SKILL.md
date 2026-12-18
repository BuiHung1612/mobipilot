---
name: mobipilot
description: Drive Android devices and emulators, iOS Simulators and iPhones with the mobipilot CLI or MCP server. Use for tapping, typing, scrolling, reading a screen, screenshots, logs, or checking that an action took effect in a mobile app.
---

# mobipilot

Read the screen, act, verify. The tool replies are data: believe a warning over a bare success.

## Core loop

1. `mobipilot devices`, then pass the exact `--device ID` on every call.
2. `snapshot -i` lists actionable elements, each with a ref (`@e4`). Act on refs from the newest listing; `stale_ref` means snapshot again.
3. Prefer a ref or `role=… text==…` over coordinates. Use `tap --points X,Y` only when the tree has nothing to name (canvas, game, WebView), after a fresh `screenshot`.
4. An action answers with the screen's delta; add `--expect TEXT` (or `expectGone`) when the next step depends on it. Do not call `snapshot` just to look.
5. Wait for state, not time: `wait --text`, `wait --settle`, `wait --change`.
6. Send steps that need no reading between them as one `batch`, each guarded by `expect`.

Deeper guidance: `mobipilot help agent <topic>` (acting, snapshots, refs, selectors, waiting, reading, errors, targets, iphones).

## Safety

- Ask the user before paying, deleting, sending, or changing settings or accounts. A tool cannot tell you the action is safe.
- Never repeat an action blindly. A failure that says `delivery unknown` may already have reached the device: read the screen first.
- A warning such as `degraded snapshot (truncated)` means absence is not proven: scroll or narrow with `--scope` before concluding an element is missing.
- `no progress: click … twice with the screen unchanged` means change the approach, do not click a third time.
- Pass secrets with `--secret` (`fill`/`type`); the reply and log then show `••••••`.
- A tool argument that is misspelled is an error, not ignored: fix the name.
- Never run two agents against the same device. A device claimed by another session stays theirs until `device release`.

## Verify, do not assume

`accepted` is not `done`. Check the data, focus or destination the action was meant to change (`get`, `wait --text`, `screenshot`). Unit tests with fake drivers do not prove behavior on a running app.
