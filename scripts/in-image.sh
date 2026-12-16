#!/usr/bin/env bash
# Builds the CI image (ci/Dockerfile) and runs the given command inside it, at the repository root.
# The same script runs on a development machine and in CI.
#
#   scripts/in-image.sh scripts/check.sh
#
# The command runs as the calling user, not root: some tests make files unreadable, which root can still read.
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: scripts/in-image.sh <command> [<argument>...]" >&2
  exit 2
fi

root="$(cd "$(dirname "$0")/.." && pwd)"
toolchain="$(sed -n 's/^channel = "\(.*\)"$/\1/p' "$root/rust-toolchain.toml")"
if [ -z "$toolchain" ]; then
  echo "cannot read the toolchain channel from rust-toolchain.toml" >&2
  exit 2
fi

image="ptest-ci:$toolchain"
docker build --build-arg "RUST_TOOLCHAIN=$toolchain" --tag "$image" "$root/ci"

# The build output and the downloaded crates go under target/ci, apart from the host's own builds.
docker run --rm \
  --user "$(id -u):$(id -g)" \
  --volume "$root:/work" \
  --workdir /work \
  --env HOME=/tmp \
  --env CARGO_HOME=/work/target/ci/cargo-home \
  --env CARGO_TARGET_DIR=/work/target/ci \
  "$image" "$@"
