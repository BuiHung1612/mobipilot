#!/usr/bin/env bash
# Checks the Criterion benches (crates/*/benches) without timing anything.
set -euo pipefail
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
cd "$(dirname "$0")/.."
# A benchmark-only dev-dependency would drag Criterion back into normal tests.
core=$(cargo tree --locked --workspace --features mobipilot-daemon/fake-driver \
  --edges normal,build,dev --prefix none --format '{p}')
if grep -Eq '^criterion v' <<< "$core"; then
  echo "benchmark tooling leaked into the core test dependency graph" >&2
  exit 1
fi
cargo clippy --locked --workspace --benches --features benchmarks -- -D warnings
