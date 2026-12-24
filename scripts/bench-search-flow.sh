#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Keep the fake-only daemon away from target/debug binaries used on devices.
export CARGO_TARGET_DIR="$PWD/target/search-flow-bench"
export CARGO_NET_OFFLINE=true MOBIPILOT_TESTS_PREBUILT=1
cargo build --offline -j2 -p mobipilot-daemon --no-default-features --features fake-driver
cargo test --offline -j2 -p mobipilot-mcp --test search_flow_bench a_mismatched_search_guard_stops_before_retry
cargo test --offline -j2 -p mobipilot-mcp --test search_flow_bench compare_search_flow -- --ignored --nocapture
