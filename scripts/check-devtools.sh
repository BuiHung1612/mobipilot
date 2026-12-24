#!/usr/bin/env bash
# Harness correctness only; benchmarks.yml owns measurements. Can run without a device.
set -euo pipefail
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
cd "$(dirname "$0")/.."
# A benchmark-only dev-dependency would drag Criterion back into normal tests.
core=$(cargo tree --locked --workspace --exclude mobipilot-bench --features mobipilot-daemon/fake-driver \
  --edges normal,build,dev --prefix none --format '{p}')
if grep -Eq '^(criterion|mobipilot-bench) v' <<< "$core"; then
  echo "benchmark tooling leaked into the core test dependency graph" >&2
  exit 1
fi
cargo build --locked -p mobipilot -p mobipilot-daemon --features mobipilot-daemon/fake-driver
cargo clippy --locked -p mobipilot-bench --all-targets -- -D warnings
cargo clippy --locked --workspace --benches --features benchmarks -- -D warnings
MOBIPILOT_TESTS_PREBUILT=1 cargo test --locked -p mobipilot-bench --no-fail-fast
