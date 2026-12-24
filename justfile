# Workspace tasks. `just --list` describes each recipe; `just validate` runs the
# checklist that must pass before the next task starts.
#
# On Linux, build, lint and test cover the Simulator and iPhone drivers only as
# stubs that cannot open, without the Simulator's reader or either driver's
# integration tests (see crates/simulator/README.md and crates/ios/README.md).
# On macOS the iPhone driver's tests run on its fake device, and its device
# tests skip unless MOBIPILOT_IOS_UDID names a phone, so nothing here runs
# against one. agent-android's scripts and the Compose fixture default
# ANDROID_HOME to $HOME/Library/Android/sdk, the macOS location, so set it
# there. Only the Compose fixture builds on Linux: the SwiftUI fixture and the
# Expo fixture's default iOS build need Xcode, and the iOS runner and the
# fixtures' device builds Xcode and MOBIPILOT_IOS_TEAM, without which they
# are skipped. CI's Linux job builds the Compose fixture, while its macOS job
# uses FIXTURES=expo,swiftui and SKIP_AGENT_BUILD=1. Both run the core tests.
# Harness correctness is a separate, change-selected lane; timing is not a CI gate.

[private]
default:
    @just --list

# Build the three shipped programs with their normal features; never a fixture daemon
build:
    cargo build --locked -p mobipilot -p mobipilot-daemon -p mobipilot-mcp

# A feature-enabled test cannot verify a shipped daemon refuses synthetic targets.
[private]
test-default-daemon:
    cargo test --locked -p mobipilot-daemon --test fake_feature

# Run the no-fake cases first, then build the fixture-enabled daemon for integration tests.
[private]
test-binaries: test-default-daemon
    cargo build --locked -p mobipilot -p mobipilot-daemon -p mobipilot-mcp --features mobipilot-daemon/fake-driver

# Run every product/driver test, including doctests. Harness-only tests live in devtools-check.
test: test-binaries
    MOBIPILOT_TESTS_PREBUILT=1 cargo test --locked --workspace --exclude mobipilot-bench --features mobipilot-daemon/fake-driver

# Same product tests under nextest; nextest has no doctests, so Cargo runs those
test-fast: test-binaries
    MOBIPILOT_TESTS_PREBUILT=1 cargo nextest run --locked --workspace --exclude mobipilot-bench --features mobipilot-daemon/fake-driver --no-fail-fast
    cargo test --locked --workspace --exclude mobipilot-bench --features mobipilot-daemon/fake-driver --doc

# Lint production targets with normal features, and their test targets with the fake driver
lint:
    cargo clippy --locked --workspace --exclude mobipilot-bench --lib --bins -- -D warnings
    cargo clippy --locked --workspace --exclude mobipilot-bench --tests --examples --features mobipilot-daemon/fake-driver -- -D warnings

# Validate the developer harness and Criterion targets without running any timed benchmarks
devtools-check:
    scripts/check-devtools.sh

# Format all Rust sources in place
fmt:
    cargo fmt --all

# Check Rust formatting without changing files
fmt-check:
    cargo fmt --all -- --check

# Check that no tracked file holds a machine path, a device identifier, a team id, an email, a host model, a private term or a credential gitleaks knows
check-public:
    scripts/check-public.sh

alias check-paths := check-public

# Check the dependencies' advisories, licenses, bans and sources with cargo-deny (deny.toml), for the workspace and the Android agent's host tests, skipped when cargo-deny is not installed
deny:
    if cargo deny --version >/dev/null 2>&1; then cargo deny check advisories licenses bans sources && cargo deny --manifest-path agent-android/host-tests/Cargo.toml check -A license-not-encountered -A advisory-not-detected advisories licenses bans sources; else echo "cargo-deny not present, skipping"; fi

# Write THIRD-PARTY-NOTICES.md again with cargo-about (about.toml, about.hbs), as after a change of the dependencies
notices:
    cargo about generate --fail about.hbs -o THIRD-PARTY-NOTICES.md

# Lint the workflows with actionlint and audit them and Dependabot's configuration with zizmor, each skipped when it is not installed
lint-workflows:
    if command -v actionlint >/dev/null 2>&1; then actionlint; else echo "actionlint not present, skipping"; fi
    if command -v zizmor >/dev/null 2>&1; then zizmor --no-progress .github; else echo "zizmor not present, skipping"; fi

# Check the daemon builds with no platform, each one and each pair (its android, ios and simulator features), production/test targets; benchmarks are opt-in
platforms:
    for features in "" android ios simulator android,ios android,simulator ios,simulator; do echo "mobipilot-daemon --no-default-features --features [$features]"; cargo check -p mobipilot-daemon --all-targets --no-default-features --features "$features"; done

# Check the repository's own scripts, the reports' scrub and the publish scan, in a scratch directory without the network
scripts-test:
    scripts/test.sh

# Build the Android agent, skipping with SKIP_AGENT_BUILD=1 or when agent-android/build.sh is absent
agent-build:
    if [ "${SKIP_AGENT_BUILD:-}" = "1" ]; then echo "SKIP_AGENT_BUILD=1, skipping the Android agent build"; elif [ -f agent-android/build.sh ]; then agent-android/build.sh; else echo "agent-android/build.sh not present, skipping"; fi

# Build and sign the iOS runner into agent-ios/dist, skipping with SKIP_AGENT_BUILD=1, without the iPhoneOS SDK or without a viable signing profile (agent-ios/build.sh --list shows them); several viable teams make it fail and list them
agent-ios-build:
    if [ "${SKIP_AGENT_BUILD:-}" = "1" ]; then echo "SKIP_AGENT_BUILD=1, skipping the iOS runner build"; elif ! xcrun --sdk iphoneos --show-sdk-path >/dev/null 2>&1; then echo "the iPhoneOS SDK is not present, skipping the iOS runner build"; elif ! agent-ios/build.sh --list | grep -q '^team '; then echo "no viable iOS signing profile (see agent-ios/build.sh --list and docs/ios-setup.md), skipping the iOS runner build"; else agent-ios/build.sh; fi

# Cross-check the Kotlin codec against the Rust golden frames and run the agent's host-side unit tests on the host JVM, skipping without kotlinc
codec-test:
    if [ "${SKIP_AGENT_BUILD:-}" = "1" ]; then echo "SKIP_AGENT_BUILD=1, skipping the codec cross-check"; elif ! command -v kotlinc >/dev/null 2>&1; then echo "kotlinc not present, skipping the codec cross-check"; elif [ -f agent-android/codec-test.sh ]; then agent-android/codec-test.sh --host-only; else echo "agent-android/codec-test.sh not present, skipping"; fi

# Check the fixtures' build scripts with fake build tools, without Xcode, a device or the network
fixtures-test:
    fixtures/test.sh

# Build the reference fixture apps, or those FIXTURES names, and the iOS ones for a physical iPhone when MOBIPILOT_IOS_TEAM is set, skipping when fixtures/build.sh is absent
fixtures-build:
    if [ -f fixtures/build.sh ]; then fixtures/build.sh; else echo "fixtures/build.sh not present, skipping"; fi

# Run the benchmark harness in release mode, passing arguments through
[positional-arguments]
bench *args:
    cargo run -p mobipilot-bench --release -- "$@"

# Run the host microbenchmarks on a quiet host and compare them with reports/micro/baseline.json, passing arguments through
[positional-arguments]
micro *args:
    cargo run -p mobipilot-bench --release -- micro "$@"

# Compare the host microbenchmarks of the checkout with those of another ref, both built and run here in alternating rounds, passing further arguments through
[positional-arguments]
bench-ab base *args:
    cargo run -p mobipilot-bench --release -- micro --ab "$@"

# Validate every active OpenSpec change and the main specs in strict mode
openspec-validate:
    openspec validate --all --strict

# Run build, lint, fmt-check, check-public, lint-workflows, deny, test, scripts-test, agent-build, agent-ios-build, codec-test, fixtures-test, fixtures-build and openspec-validate, stopping at the first failure
validate: build lint fmt-check check-public lint-workflows deny test scripts-test agent-build agent-ios-build codec-test fixtures-test fixtures-build openspec-validate

# Device-free C2 tasks and microbenchmarks against the committed host baseline
bench-check:
    cargo build -p mobipilot -p mobipilot-daemon -p mobipilot-bench --features mobipilot-daemon/fake-driver -j2
    target/debug/mobipilot-bench --compare crates/bench/baseline.json
