#!/usr/bin/env bash
# CI's change classifier: code when the diff between two commits touches a
# file outside the documentation set, documentation alone otherwise. The
# changes job of .github/workflows/ci.yml runs it on a pull request's merge
# commit against its first parent, the base branch's tip, and the Linux and
# macOS jobs skip a change of documentation alone.
#
# The documentation set: Markdown files anywhere (*.md), docs/, openspec/,
# the root's LICENSE files, .github/ISSUE_TEMPLATE/, CODEOWNERS and
# dependabot.yml (the Audit job reads the last). No build, test or
# script reads them, which is what lets them skip the build and the tests; a
# Markdown file that a build or a test came to read would have to leave the
# set. Everything else is code: the workflows, the scripts, the crates, the
# fixtures, the agents, Cargo's and the tools' files, and the reports' data
# beside their Markdown. A rename counts as a deletion and an addition, so
# a file moved out of the code is code, and a diff that changes nothing is
# code, so that CI runs everything when there is nothing to classify.
#
# With a third argument, `artifacts`, it answers whether the apps and agents
# CI builds besides the Rust workspace need building: artifacts=true when the
# diff touches agent-android/, agent-ios/, fixtures/, the justfile, scripts/
# or the CI workflow itself, and artifacts=false otherwise, so that a change
# to the Rust code alone skips the fixtures' app builds. A diff that changes
# nothing counts as artifacts=true.
#
# With `linux` or `macos` instead, it answers whether that platform's CI job
# has anything to check: linux=false when every changed file that is not
# documentation belongs to macOS alone (agent-ios/, fixtures/swiftui/,
# fixtures/expo/, crates/ios/, crates/simulator/), and macos=false when it
# belongs to Linux alone (agent-android/, fixtures/compose/); anything else, the
# shared crates, Cargo's files, the scripts, the justfile and the workflows
# included, is checked on both. crates/ios and crates/simulator build as stubs
# on Linux, so a change there that breaks the stub is only found by a change
# that runs Linux, or by the push to main, which runs both. A diff that changes
# nothing counts as true for both.
#
# With `apple`, it answers whether the Apple-side fixtures (the Expo and SwiftUI
# apps, about six minutes on the macOS job) need building: apple=true when the
# diff touches fixtures/ or agent-ios/, and apple=false otherwise, scripts/, the
# justfile and the CI workflow included, since nothing there builds a fixture.
#
# With `devtools`, opt into validating the harness and Criterion sources when
# their inputs change. This is correctness testing, never benchmark measurement.
#
# Usage: scripts/ci-changes.sh <base> <head> [artifacts|apple|linux|macos|devtools]
#
# Prints code=true or code=false on stdout, the line a step appends to
# $GITHUB_OUTPUT, and on stderr each path that made the change code, as
# `code: <path>`, or the count of documentation files. Exits 2 without two
# arguments and with git's status when git fails, printing no answer.
set -euo pipefail

if [ $# -lt 2 ] || [ $# -gt 3 ] || { [ $# -eq 3 ] && [ "$3" != artifacts ] && [ "$3" != apple ] && [ "$3" != linux ] && [ "$3" != macos ] && [ "$3" != devtools ]; }; then
  echo "usage: scripts/ci-changes.sh <base> <head> [artifacts|apple|linux|macos|devtools]" >&2
  exit 2
fi

# documentation <path>: whether the path is in the documentation set.
documentation() {
  case $1 in
    fixtures/CONTRACT.md) return 1 ;; # input to the developer harness
    *.md | docs/* | openspec/* | .github/ISSUE_TEMPLATE/* | .github/CODEOWNERS | .github/dependabot.yml) return 0 ;;
    */*) return 1 ;;
    LICENSE*) return 0 ;;
  esac
  return 1
}

scratch="$(mktemp -d "${TMPDIR:-/tmp}/ci-changes.XXXXXX")"
trap 'rm -rf "${scratch:?}"' EXIT
# Into a file first, so that a failing git fails the script before any answer.
git diff --no-renames --name-only -z "$1" "$2" -- > "$scratch/paths"

if [ $# -eq 3 ] && { [ "$3" = linux ] || [ "$3" = macos ]; }; then
  # Whether a path outside the documentation set is shared, which both jobs check.
  shared=false
  count=0
  while IFS= read -r -d '' path; do
    count=$((count + 1))
    documentation "$path" && continue
    if [ "$3" = linux ]; then
      case $path in agent-ios/* | fixtures/swiftui/* | fixtures/expo/* | crates/ios/* | crates/simulator/*) ;; *) shared=true ;; esac
    else
      case $path in agent-android/* | fixtures/compose/*) ;; *) shared=true ;; esac
    fi
  done < "$scratch/paths"
  [ "$count" -eq 0 ] && shared=true
  echo "$3=$shared"
  exit 0
fi

if [ $# -eq 3 ]; then
  touched=false
  count=0
  while IFS= read -r -d '' path; do
    count=$((count + 1))
    if [ "$3" = devtools ]; then
      documentation "$path" && continue
      # Harness sources, direct Cargo dependency (wire), microbenchmark targets and
      # their build configuration, test fixtures, baselines, commands and CI plumbing.
      case $path in
        crates/bench/* | crates/*/benches/* | crates/wire/* | crates/*/Cargo.toml | \
        Cargo.toml | Cargo.lock | rust-toolchain.toml | .cargo/* | justfile | \
        scripts/bench-*.sh | scripts/check-devtools.sh | scripts/ci-changes.sh | \
        .github/workflows/* | reports/micro/* | fixtures/CONTRACT.md | agent-ios/VERSION) touched=true ;;
      esac
    elif [ "$3" = apple ]; then
      case $path in fixtures/* | agent-ios/*) touched=true ;; esac
    else
      case $path in
        agent-android/* | agent-ios/* | fixtures/* | scripts/* | justfile | .github/workflows/ci.yml) touched=true ;;
      esac
    fi
  done < "$scratch/paths"
  [ "$count" -eq 0 ] && touched=true
  echo "$3=$touched"
  exit 0
fi

documents=0
code=()
while IFS= read -r -d '' path; do
  if documentation "$path"; then
    documents=$((documents + 1))
  else
    code+=("$path")
  fi
done < "$scratch/paths"

if [ "${#code[@]}" -gt 0 ]; then
  printf 'code: %s\n' "${code[@]}" >&2
  echo "code=true"
elif [ "$documents" -eq 0 ]; then
  echo "ci-changes: the diff changes no file, which counts as code" >&2
  echo "code=true"
else
  echo "ci-changes: $documents documentation files and no code" >&2
  echo "code=false"
fi
