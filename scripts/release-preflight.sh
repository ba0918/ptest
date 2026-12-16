#!/usr/bin/env bash
# The first step of the release workflow. It fails, before anything is built, when the workflow was started on a ref
# other than main, or when the tag v<version> already exists on the remote.
#
#   scripts/release-preflight.sh <ref the workflow runs on, such as refs/heads/main>
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: scripts/release-preflight.sh <ref>" >&2
  exit 2
fi
ref="$1"

root="$(cd "$(dirname "$0")/.." && pwd)"
version="$("$root/scripts/version.sh")"
tag="v$version"

if [ "$ref" != "refs/heads/main" ]; then
  echo "A release is made only from main, but this run is on $ref. Start it with: gh workflow run release.yml --ref main" >&2
  exit 1
fi

existing="$(git -C "$root" ls-remote --tags origin "refs/tags/$tag")"
if [ -n "$existing" ]; then
  echo "The tag $tag already exists. A published tag is never moved; raise the version in Cargo.toml for a new release." >&2
  exit 1
fi

echo "Releasing $tag"
