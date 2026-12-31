# Fake MCP search, Retry, and empty-result benchmark

From the repository root:

```sh
bash scripts/bench-search-flow.sh
# Optional: the default is 12 blocks. Each block runs every supported mode once.
MOBIPILOT_SEARCH_BENCH_PAIRS=6 bash scripts/bench-search-flow.sh
```

The script uses cached Cargo dependencies offline and a separate
`target/search-flow-bench` build directory. The daemon has no device
drivers compiled in, and the test starts it with one fake Android target,
its own socket, HOME and working directory. It does not use a phone,
simulator, signed-in app, account, or backend. The JSON report is on
stdout; redirect it if you need to keep the output.

## What is compared

The fake board starts at Browse. Open Search, run a predetermined search,
observe a retriable error, tap Retry, and observe a healthy empty result.
The fixture introduces the same configured 120 ms change delay in all modes.
It is not a reproduction of network response times from any app.

- **Batch (baseline)**: one existing MCP `batch` call, with the expected text
  guarding each click and the existing final delta.
- **Stepwise**: three individual clicks with the same guards; a separate
  snapshot after each click verifies the observation.
- **Response evidence**: three individual clicks with the same guards and
  `snapshot: true`, checking the actual inline snapshot. The script skips
  this variant if MCP does not advertise the option. If the option is
  advertised but the expected evidence is absent, the run fails, rather
  than making an extra snapshot call and counting it as one reply.

The harness first proves a bad expectation stops the batch before Retry.
Every measured run resets the board and ends with a separate, untimed full
snapshot checking the exact empty screen and exactly two logical fixture
search requests. Any guard or oracle mismatch fails the comparison; a
click's dispatch acknowledgement alone is not a verdict. Every variant gets
one warm-up. Run order rotates and reverses in blocks, and the report keeps
the block number and position for each trial.

## Reading the report

- `wall_ms` includes MCP calls and client-side result checking, not the
  build, app reset, warm-up or final verification probe. The summary reports
  median, nearest-rank p95, and the median of per-block differences from batch.
  With 12 samples, p95 is the maximum of those samples, not a stable tail estimate.
- `mcp_round_trip_ms` measures each tool call from the local stdio client;
  it includes server work, daemon calls, the fake delay and waiting. The
  daemon-reported click dispatch and first-tree-delta spans are listed
  separately; their durations overlap the tool call and must not be added
  to it. A missing first-tree-delta span is null, not zero.
- `tool_calls` counts outer MCP calls, not internal daemon requests or model
  turns. No model is called or timed. The report does not estimate
  MCP-to-daemon transport in isolation or any real app, simulator, phone,
  wireless link, or backend result.
