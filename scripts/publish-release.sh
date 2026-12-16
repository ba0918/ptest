#!/usr/bin/env bash
# The last step of the release workflow. It checks that every distributed file is in the directory and that the tag
# does not exist yet, then creates a draft release with all the files, and publishes it only after every file is
# uploaded. The tag is created when the release is published, so a failure before that leaves no tag behind.
#
#   scripts/publish-release.sh <directory with the files> <commit to tag>
#
# Needs gh with GH_TOKEN, and GITHUB_SERVER_URL and GITHUB_REPOSITORY as GitHub Actions sets them.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: scripts/publish-release.sh <directory> <commit>" >&2
  exit 2
fi
directory="$1"
commit="$2"

root="$(cd "$(dirname "$0")/.." && pwd)"
version="$("$root/scripts/version.sh")"
tag="v$version"

files=()
for target in x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
  for suffix in tar.gz tar.gz.sha256; do
    file="$directory/ptest-$version-$target.$suffix"
    if [ ! -f "$file" ]; then
      echo "Missing $file; nothing is published." >&2
      exit 1
    fi
    files+=("$file")
  done
done
(cd "$directory" && sha256sum --check --strict ./*.sha256)

existing="$(git -C "$root" ls-remote --tags origin "refs/tags/$tag")"
if [ -n "$existing" ]; then
  echo "The tag $tag already exists; nothing is published." >&2
  exit 1
fi

notes="Changes: $GITHUB_SERVER_URL/$GITHUB_REPOSITORY/blob/$tag/CHANGELOG.md"
published=false
# A draft has no tag yet; remove it when publishing does not finish, so a later run starts clean.
trap '[ "$published" = true ] || gh release delete "$tag" --yes || true' EXIT
gh release create "$tag" --draft --target "$commit" --title "$tag" --notes "$notes" "${files[@]}"
gh release edit "$tag" --draft=false
published=true
echo "Published $tag"
