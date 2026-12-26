#!/usr/bin/env bash
# Builds a CI image (ci/php<version>/Dockerfile) and runs the given command inside it, at the repository root.
# The same script runs on a development machine and in CI.
#
#   scripts/in-image.sh [--php 8.5|8.6] <command> [<argument>...]
#
# --php chooses the image: 8.5 (the default) is the lowest supported php, not thread-safe, and builds the release;
# 8.6 is the latest supported php, thread-safe, with the parallel extension.
# The command runs as the calling user, not root: some tests make files unreadable, which root can still read.
set -euo pipefail

usage() {
  echo "usage: scripts/in-image.sh [--php 8.5|8.6] <command> [<argument>...]" >&2
  exit 2
}

php=8.5
if [ "${1:-}" = --php ]; then
  [ "$#" -ge 2 ] || usage
  php="$2"
  shift 2
fi
case "$php" in
  8.5 | 8.6) ;;
  *) usage ;;
esac
if [ "$#" -eq 0 ]; then
  usage
fi

root="$(cd "$(dirname "$0")/.." && pwd)"
toolchain="$(sed -n 's/^channel = "\(.*\)"$/\1/p' "$root/rust-toolchain.toml")"
if [ -z "$toolchain" ]; then
  echo "cannot read the toolchain channel from rust-toolchain.toml" >&2
  exit 2
fi

image="ptest-ci:php$php-$toolchain"
docker build --build-arg "RUST_TOOLCHAIN=$toolchain" --file "$root/ci/php$php/Dockerfile" --tag "$image" "$root/ci"

# The build output and the downloaded crates go under target/ci/php<version>, apart from the host's own builds and
# from the other image (the extension and the binaries built for one php do not fit the other).
# /small-tmpfs is for the tests that fill a file system up.
docker run --rm \
  --user "$(id -u):$(id -g)" \
  --volume "$root:/work" \
  --workdir /work \
  --tmpfs /small-tmpfs:size=16m,mode=1777 \
  --env PTEST_TEST_SMALL_TMPFS=/small-tmpfs \
  --env HOME=/tmp \
  --env "CARGO_HOME=/work/target/ci/php$php/cargo-home" \
  --env "CARGO_TARGET_DIR=/work/target/ci/php$php" \
  "$image" "$@"
