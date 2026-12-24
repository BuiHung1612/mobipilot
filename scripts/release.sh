#!/usr/bin/env bash
# LOCAL FALLBACK. The primary release path is CI: `gh workflow run release.yml
# -f tag=TAG -f dry_run=false`, which builds on GitHub's runners, attests the
# tarball and the binaries and verifies them before publishing. A release made
# by this script is built on a maintainer's machine and carries NO attestation:
# `gh attestation verify` fails on it, and nothing but its sha256 vouches for it.
#
# Releases TAG from this machine, by what the machine can build:
#   macOS arm64     builds the three binaries and publishes the release
#                   (the jar comes from a local build, else the release);
#   anything else   builds the Android agent jar and attaches it to the
#                   release (a draft, until the Mac publishes it).
# Same gates as release.yml: a clean tree, a pushed commit, CI passed.
#   scripts/release.sh TAG [--dry-run]      # TAG such as v1.2.3 or v1.2.3-alpha.1
set -euo pipefail

tag=${1:?usage: scripts/release.sh TAG [--dry-run]}
dry=${2:-}
[ -z "$dry" ] || [ "$dry" = --dry-run ] || { echo "usage: scripts/release.sh TAG [--dry-run]" >&2; exit 1; }
# The tag reaches sed and gh: a plain version, with an optional prerelease part.
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || { echo "$tag is not a version tag such as v1.2.3 or v1.2.3-alpha.1" >&2; exit 1; }
cd "$(dirname "$0")/.."
target=aarch64-apple-darwin
jar=agent-android/dist/mobipilot-android.jar
sha=$(git rev-parse HEAD)
repo=$(gh repo view --json nameWithOwner -q .nameWithOwner)

run() { echo "+ $*"; [ -n "$dry" ] || "$@"; }

echo "note: CI (gh workflow run release.yml -f tag=$tag -f dry_run=false) is the primary release path;" >&2
echo "      a release made here carries no build attestation." >&2

[ -z "$(git status --porcelain)" ] || { echo "the working tree has uncommitted changes" >&2; exit 1; }
git fetch -q origin main
git merge-base --is-ancestor "$sha" origin/main || { echo "$sha is not pushed to origin/main" >&2; exit 1; }
GH_REPO="$repo" scripts/require-release-ci.sh "$sha"

have_release() { gh release view "$tag" >/dev/null 2>&1; }
sum_of() { { sha256sum "$1" 2>/dev/null || shasum -a 256 "$1"; } | cut -d' ' -f1; }
# An existing release must be this commit's own draft: nothing is built,
# uploaded or published onto a published release or another commit's draft.
if have_release; then
  state=$(gh release view "$tag" --json isDraft,targetCommitish --jq '"\(.isDraft) \(.targetCommitish)"')
  [ "${state% *}" = true ] || { echo "$tag is already published; it is not uploaded onto" >&2; exit 1; }
  [ "${state#* }" = "$sha" ] || { echo "the draft $tag targets ${state#* }, not HEAD $sha" >&2; exit 1; }
fi
flags=(--target "$sha" --generate-notes)
case "$tag" in *-*) flags+=(--prerelease) ;; esac

if [ "$(uname -s)" != Darwin ] || [ "$(uname -m)" != arm64 ]; then
  run agent-android/build.sh
  if ! have_release; then run gh release create "$tag" --draft "${flags[@]}"; fi
  run gh release upload "$tag" "$jar" --clobber
  if [ -z "$dry" ]; then
    printf 'commit %s\nsha256 %s\n' "$sha" "$(sum_of "$jar")" > "$jar.provenance"
    gh release upload "$tag" "$jar.provenance" --clobber
  fi
  echo "jar attached to $tag; run this on the Mac to build and publish it"
  exit 0
fi

# ponytail: no Kotlin here means the jar of the release, which another machine must have attached first
if ! { command -v kotlinc >/dev/null && [ -n "${ANDROID_HOME:-}" ]; } || [ -n "${USE_RELEASE_JAR:-}" ]; then
  mkdir -p "$(dirname "$jar")"
  run gh release download "$tag" -p mobipilot-android.jar -p mobipilot-android.jar.provenance -D "$(dirname "$jar")" --clobber
  # ponytail: the sidecar is written by whoever uploaded the jar, so this ties
  # the jar to the commit by that uploader's word and catches a stale or
  # corrupt asset, not a malicious one; reproducible jar builds would close it.
  if [ -z "$dry" ]; then
    [ "$(cat "$jar.provenance" 2>/dev/null)" = "$(printf 'commit %s\nsha256 %s' "$sha" "$(sum_of "$jar")")" ] ||
      { echo "the release's jar has no provenance for $sha, or does not match it" >&2; exit 1; }
  fi
else
  run agent-android/build.sh
fi

export MOBIPILOT_RELEASE=$tag MOBIPILOT_JAR=$PWD/$jar
export MOBIPILOT_EMULATOR_PROTO=$PWD/crates/android/proto/emulator_controller.proto
run cargo build --release --locked -j2 --target "$target" -p mobipilot -p mobipilot-daemon -p mobipilot-mcp

dir=target/$target/release
name=mobipilot-$target
if [ -z "$dry" ]; then
  "$dir/mobipilot" --version
  for bin in mobipilot mobipilot-daemon mobipilot-mcp; do
    libs=$(otool -L "$dir/$bin") || { echo "otool failed on $bin" >&2; exit 1; }
    if grep -q /opt/homebrew <<< "$libs"; then
      echo "$bin links a library from Homebrew" >&2; exit 1
    fi
  done
  rm -rf dist && mkdir -p "dist/$name"
  cp "$dir"/{mobipilot,mobipilot-daemon,mobipilot-mcp} THIRD-PARTY-NOTICES.md "dist/$name/"
  tar -C dist -czf "dist/$name.tar.gz" "$name"
  (cd dist && shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256")
fi

if have_release; then
  run gh release upload "$tag" dist/*.tar.gz dist/*.sha256 --clobber
  run gh release edit "$tag" --draft=false
else
  run gh release create "$tag" dist/*.tar.gz dist/*.sha256 "${flags[@]}"
fi

# The tap, best effort with this machine's git credentials: CI does it with a deploy key.
case "$tag" in *-*) echo "$tag is a prerelease; the tap's main is not updated" >&2; exit 0 ;; esac
if [ -z "$dry" ]; then
  sum=$(cut -d' ' -f1 "dist/$name.tar.gz.sha256")
  tap=$(mktemp -d)
  if gh repo clone BuiHung1612/homebrew-tap "$tap" -- -q --depth 1; then
    sed -i '' \
      -e "s#^  url .*#  url \"https://github.com/$repo/releases/download/$tag/$name.tar.gz\"#" \
      -e "s#^  version .*#  version \"${tag#v}\"#" \
      -e "s#^  sha256 .*#  sha256 \"$sum\"#" "$tap/Formula/mobipilot.rb"
    git -C "$tap" diff --quiet || {
      git -C "$tap" commit -qam "mobipilot ${tag#v}" && git -C "$tap" push -q origin HEAD:main
    }
  else
    echo "the tap was not updated (no access); sha256 is $sum" >&2
  fi
fi
