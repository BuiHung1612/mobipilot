#!/usr/bin/env bash
# Read job/step metadata only. A docs-only green check is not a tested release.
set -euo pipefail
sha=${1:?usage: scripts/require-release-ci.sh <commit>}
runs=$(gh run list --workflow ci.yml --commit "$sha" --status success --limit 50 \
  --json databaseId,event,headSha | jq -r --arg sha "$sha" \
  '.[] | select(.headSha == $sha and (.event == "push" or .event == "workflow_dispatch")) | .databaseId')
while IFS= read -r run; do
  [[ $run =~ ^[0-9]+$ ]] || continue
  # A retry can rerun macOS alone. Keep the latest attempt of EACH job in
  # this run; never combine two runs, or promote a step skipped on Xcode.
  jobs=$(gh api --paginate "repos/{owner}/{repo}/actions/runs/$run/jobs?filter=all&per_page=100" --jq '.jobs[]')
  if jq -se '
    [group_by(.name)[] | max_by([(.run_attempt // 0), .id])] as $jobs |
    def tested($platform):
      any($jobs[]; .name == $platform and .conclusion == "success" and
        any(.steps[]?; .name == "Test all product crates, drivers and repo contracts" and .conclusion == "success"));
    any($jobs[]; .name == "Audit" and .conclusion == "success") and
    tested("Linux") and tested("macOS (Xcode 26)")
  ' <<< "$jobs" >/dev/null; then
    echo "CI run $run passed Audit and both product test steps on $sha."
    exit 0
  fi
done <<< "$runs"
echo "No verified Linux/macOS product tests on $sha; run full CI on that commit before releasing: gh workflow run ci.yml --ref main" >&2
exit 1
