# Maintaining the repository on GitHub

The settings the repository needs on GitHub, which no file in the tree can set: a checklist for the maintainer to apply by hand and tick, in this order, with GitHub's path to each setting as of 2026-10-15. The reasons are in `docs/research/open-sourcing.md`, which follows Astral's "Open source security at Astral"; the files the settings work with are `.github/workflows/`, `.github/dependabot.yml`, `SECURITY.md` and `.github/CODEOWNERS`. `<owner>` stands for the account that holds the repository.

Paths start from the repository's **Settings** tab; "Rules" and "Actions" sit under "Code, planning, and automation" in its sidebar, "Advanced Security" under "Security and quality". A `gh api` line checks the setting once it is applied.

## Before the repository is made public

- [x] The history rewritten, scanned and force-pushed, the old branches deleted or left unpushed (`openspec/changes/archive/2026-10-30-open-sourcing/tasks.md`, task 5.2). (done 2026-10-15; `scripts/check-history.sh --all` clean over 1,334 commits on 2026-10-30)
- [x] GitHub Support asked to remove the cached views and the unreachable objects of the old history, with the repository's name, the number of affected pull requests from `.git/filter-repo/changed-refs` and the "First Changed Commit(s)" that `git filter-repo` printed; or, instead, the rewritten history pushed into a new repository under the same name, which holds no old object (`docs/research/open-sourcing.md`, Removing data). Until one of the two is done, old commits stay reachable by their ids. (done: on 2026-10-30 the old history's head answered "No commit found" and the pull requests into it are gone)
- [x] Dependabot's open pull request into the old history closed; Dependabot opens it again on the new one.

## The maintainer's account

- [x] Two-factor authentication with a passkey or a security key, TOTP at the least, no SMS: your account's **Settings > Password and authentication > Two-factor authentication** and **Passkeys**. Astral's post requires nothing weaker than TOTP. (the maintainer's, read in the web form on 2026-10-30: enabled, a passkey the preferred method)
- [x] Push protection for yourself left on, as it is by default: your account's **Settings > Code security > Push protection for yourself**. (the maintainer's, read in the web form on 2026-10-30: on)

## General

- [x] A description and topics: the repository's front page, **About** (the gear beside it). The community standards count the description. (set 2026-10-30, ten topics)
- [x] **Settings > General > Features**: Issues on; Wikis and Projects off, since the documentation lives in the tree.
- [x] **Settings > General > Pull Requests**: "Automatically delete head branches" on; "Allow merge commits" off, squash and rebase merging on, so that a pull request lands without a merge commit: one of a single commit squashed, one of several atomic commits rebased (the `main` ruleset allows the same two methods).
- [x] The labels the issue templates set, `bug` and `device report`: the **Issues** tab, **Labels > New label**.

## Rules

- [x] A branch ruleset for `main`: **Settings > Rules > Rulesets > New ruleset > New branch ruleset**, named `main`, enforcement **Active**, an empty bypass list (no bypass, the administrator's included), target **Include default branch**, and the rules: (ruleset `main`, 2026-10-30; a first `POST` stored only the deletion and force-push rules and no condition, the `PUT` of the whole definition stored all four, so read the ruleset back after creating it)
  - [x] Restrict deletions.
  - [x] Require a pull request before merging, with 0 required approvals while there is one maintainer, and "Dismiss stale pull request approvals when new commits are pushed".
  - [x] Require status checks to pass: `Audit`, `Linux`, `macOS (Xcode 26)` and `macOS (Xcode 27)`, with "Require branches to be up to date before merging".
    The checks are the names of `ci.yml`'s jobs, so a renamed job needs the list changed with it. A pull request that changes documentation alone skips the Linux and macOS jobs by a job-level `if` (`scripts/ci-changes.sh` classifies it), and a skipped job's check passes; a workflow-level path filter would leave the four checks missing and the pull request blocked, and a matrix job skipped this way reports one check under its unexpanded name, which is why the two macOS jobs are two jobs rather than a matrix.
  - [x] Block force pushes.
- [x] A branch ruleset that keeps disclosure branches from being pushed early, as Astral's does: target `advisory-*` and `internal-*`, rule **Restrict creations**, no bypass. (ruleset `disclosure branches`)
- [x] A tag ruleset: **Settings > Rules > Rulesets > New ruleset > New tag ruleset**, target all tags (`**`), rules **Restrict updates**, **Restrict deletions** and **Block force pushes**, no bypass. (ruleset `tags`)
- [x] A tag ruleset for the releases' tags, Astral's: **Settings > Rules > Rulesets > New ruleset > New tag ruleset**, named `releases`, enforcement **Active**, an empty bypass list, target **Include by pattern** `v*`, rule **Require deployments to succeed** with the environment `release` (below, At the first release): a `v*` tag can then be created only on a commit whose deployment to `release` has succeeded, which the release workflow's gate job makes once the maintainer approves it. No ruleset can name a deployment as a bypass, so this rule stands in for a restricted creation. A tag created inside a deployment still in progress is refused, "Missing successful active release deployment", which is why the publish job runs after the gate and outside the environment. (ruleset `releases`, created through the API on 2026-11-05 and read back whole; tested on a throwaway release, design D2 of `openspec/changes/alpha-release`)
- `gh api repos/<owner>/mobipilot/rulesets` lists the four.

## Actions

- [x] **Settings > Actions > General > Actions permissions**: allow the actions the workflows use, and tick **Require actions to be pinned to a full-length commit SHA**, which fails a workflow that names an action by tag or branch, nested actions included. Every `uses:` is pinned already; zizmor's `unpinned-uses` and `impostor-commit` check them in CI. (allowed: GitHub's own and `jdx/mise-action@*`, `oven-sh/setup-bun@*`, `reactivecircus/android-emulator-runner@*`; `sha_pinning_required` true)
  - `gh api repos/<owner>/mobipilot/actions/permissions` answers `"sha_pinning_required": true`.
- [x] **Settings > Actions > General > Workflow permissions**: "Read repository contents and packages permissions", and "Allow GitHub Actions to create and approve pull requests" off. Every workflow also starts with `permissions: {}`.
- [x] **Settings > Actions > General > Approval for running fork pull request workflows from contributors**: "Require approval for all external contributors", so that no outside pull request runs a workflow before the maintainer has read it. (`approval_policy` `all_external_contributors`, which the API accepts only once the repository is public)
- [x] **Settings > Actions > General > Artifact and log retention**: 90 days, which the benchmarks' trend relies on (`docs/research/ci-benchmarks.md`). (read in the web form on 2026-10-30: 90 days, the maximum)

## Advanced Security

- [x] **Settings > Advanced Security > Dependabot alerts**: Enable; and **Dependabot security updates**: Enable, which a public repository has on by default. Version updates come from `.github/dependabot.yml`, each after 7 days.
- [x] **Settings > Advanced Security > Secret Protection**: Enable, free for a public repository; then **Push protection**: Enable.
- [x] **Settings > Advanced Security > Private vulnerability reporting**: Enable, the channel `SECURITY.md` and `CODE_OF_CONDUCT.md` name.
  - `gh api repos/<owner>/mobipilot/private-vulnerability-reporting` answers `{"enabled": true}`.
- [x] Optional: **Settings > Advanced Security > Code scanning > CodeQL analysis > Set up > Default**, for Rust and GitHub Actions, free for a public repository; it is what OpenSSF Scorecard's SAST check counts. (configured for Rust and GitHub Actions: the API's `languages` has no `rust`, so Rust was ticked in the web form on 2026-10-30, which starts a full scan)

## Publication

- [x] **Settings > General > Danger Zone > Change repository visibility > Change to public**, once everything above is ticked. (public since 2026-10-30)
- [x] **Insights > Community Standards**: every item ticked but content reports, which only an organization's repositories have. (the API's community profile reads 100%)
- [x] The first runs of `ci.yml` green on `main`, and a scheduled or dispatched run of `benchmarks.yml` (its first run follows the visibility change, since Actions was blocked by the account's billing). (ci.yml green on main at b673ffe, run 41034872053, once pull request #15 had made two wall-clock tests assert what the fake guarantees, the first run having failed one per macOS job and its rerun the same two; benchmarks.yml dispatched with the micro suite, run 41034955381, Linux green and macOS failing its A/B of main against itself by the runner's noise, which ci-benchmarks task 2.1 measures)

## Releasing

A release is built by `.github/workflows/release.yml`, for macOS on Apple silicon only: dispatch it from `main` with the tag as input (`gh workflow run release.yml -f tag=v0.1.0-alpha.N -f dry_run=false`; `dry_run` defaults to true, which builds, attests and verifies and publishes nothing). It is not triggered by a tag push, so a commit is not built twice, and its first job fails unless `ci.yml` has passed on the commit. It creates the tag on that commit if it is missing, builds the tarball, attests it and its three binaries (build provenance, `id-token: write` and `attestations: write` on the build job alone), verifies them on another macOS runner (`scripts/verify-release.sh`: the sum, `gh attestation verify` with this workflow as signer and the dispatched commit as source, `--version` printing the tag and the commit), publishes a GitHub pre-release with the tarball and its checksum, verifies the published assets the same way, and only then updates the Homebrew tap's formula (the `TAP_DEPLOY_KEY` secret). A dry run stops after the first verification and leaves the tarball as a 90-day workflow artifact. The version the binaries report is the tag's; `Cargo.toml` keeps its own. Move `CHANGELOG.md`'s Unreleased entries under a heading for the version when you want the file to say so.

CI is the primary path. The same release can be built from a maintainer's machine as a fallback, without an attestation: `scripts/release.sh TAG [--dry-run]`. On a Mac with Apple silicon it builds the binaries and publishes the release (and tries the tap with the machine's git credentials); on any other OS it builds the Android jar and attaches it to a draft release, which the Mac then takes (the Mac uses a local Kotlin build when it has one, else the release's jar). It keeps the workflow's gates: a clean tree (untracked files count), a pushed commit, `ci.yml` passed, and a version tag such as `v1.2.3` or `v1.2.3-alpha.1`. An existing release must be a draft whose target is HEAD; the script refuses to upload onto a published release or another commit's draft. The jar carries a `mobipilot-android.jar.provenance` sidecar (commit and sha256) that the Mac checks before building; it is the uploader's word, so it catches a stale or corrupt jar, not a malicious one. A prerelease tag does not update the tap. It does not go through the `release` environment, so if the `releases` tag ruleset above is still active, creating the tag from the script can be refused; dispatch the workflow then.

Release builds, the workflow's and the script's, build `mobipilot-daemon` with its default features, which are `android`, `ios` and `simulator`, so every release has every platform. A build without them is for development only (`just platforms`, `crates/daemon/README.md`, Features), and neither the workflow nor the script passes `--no-default-features` or `--features`.

This fork publishes nothing to crates.io or npm (future work, with the upstream's trusted publishing if wanted). Releases made by the workflow carry an attestation; releases made by `scripts/release.sh` do not.


## Device-free C2 baseline

Build the CLI, daemon and harness together, then run from the checkout:

```sh
cargo build -p mobipilot -p mobipilot-daemon -p mobipilot-bench --features mobipilot-daemon/fake-driver -j2
target/debug/mobipilot-bench --output target/bench/c2.json
target/debug/mobipilot-bench --compare crates/bench/baseline.json
# Override the default 25 percent maximum increase:
target/debug/mobipilot-bench --compare crates/bench/baseline.json --tolerance 30
# Build and compare in one command:
just bench-check
```

No subcommand runs the three scripted tasks on a private fake daemon, then all
existing host Criterion suites. It prints JSON and writes
`target/bench/check/report.json` unless `--output FILE` overrides the file.
Each task includes pass/fail, steps run/failed and elapsed milliseconds; every
microbenchmark includes median nanoseconds and allocation/byte counts where
available. All compared numbers are lower-is-better. Missing baseline tasks or
metrics fail, as does any previously passing task that now fails, regardless of
tolerance. Task elapsed time is informational: process startup and settle waits
dominate it. Task step counts and all microbenchmark metrics use the tolerance;
zero has no allowance. Exit codes are 0 for pass, 1 for regression or task
failure, 2 for invalid input or infrastructure failure.

Criterion uses its existing defaults: 3 seconds warm-up, a 5-second measurement
target and 100 samples per benchmark; it extends collection when those samples
need longer. Run on a quiet host with the baseline OS and architecture; the command
refuses a mismatch. Hardware and toolchain changes still require review: timings
are host-dependent. To refresh the baseline, use `--output crates/bench/baseline.json`
on the intended host, inspect the values, and run the comparison twice before
committing it. Keep the CLI build profile the same (the recipe uses debug; the
microbenchmarks always use Cargo bench/release). The existing scheduled/manual
benchmark workflow is unchanged because it does not run on pull requests.

The committed macos/aarch64 baseline records 3 passing tasks and 199 metrics
(75 timing medians). Two consecutive comparisons passed at 25 percent; the
largest spread was 5.22 percent between them, or 9.30 percent including the
baseline (maximum divided by minimum, minus one, per metric).

Real-emulator tasks and sqlite/adb checks remain out of scope. These checks prove
the fake CLI/daemon/state path, not real app or device behavior. If the Android
agent cannot be built locally, set `SKIP_AGENT_BUILD=1`; this is not a full
Android build. An older SDK may need
`MOBIPILOT_EMULATOR_PROTO=$PWD/crates/android/proto/emulator_controller.proto`.
