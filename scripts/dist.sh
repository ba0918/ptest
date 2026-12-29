#!/usr/bin/env bash
# Builds the release binary for one target and writes the two files a release distributes for it:
#
#   <output>/ptest-<version>-<target>.tar.gz          ptest, LICENSE-MIT, LICENSE-APACHE, README.md, at the top level
#   <output>/ptest-<version>-<target>.tar.gz.sha256   the output of sha256sum for the tar.gz, so sha256sum -c can check it
#
#   scripts/dist.sh x86_64-unknown-linux-musl dist
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: scripts/dist.sh <target> <output directory>" >&2
  exit 2
fi
target="$1"
output="$2"
case "$target" in
  x86_64-unknown-linux-musl | aarch64-unknown-linux-musl) ;;
  *)
    echo "unsupported target: $target" >&2
    exit 2
    ;;
esac

root="$(cd "$(dirname "$0")/.." && pwd)"
version="$("$root/scripts/version.sh")"
name="ptest-$version-$target.tar.gz"

# cargo finds .cargo/config.toml (the build settings of mimalloc) from the current directory, not from --manifest-path.
cargo build --release --locked --package ptest --target "$target" --manifest-path "$root/Cargo.toml" \
  --config "$root/.cargo/config.toml"
binary="${CARGO_TARGET_DIR:-$root/target}/$target/release/ptest"

staging="$(mktemp -d)"
trap 'rm -rf -- "$staging"' EXIT
install -m 0755 "$binary" "$staging/ptest"
install -m 0644 "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$root/README.md" "$staging/"

mkdir -p "$output"
tar --create --gzip --owner=0 --group=0 --numeric-owner \
  --file "$output/$name" --directory "$staging" \
  ptest LICENSE-MIT LICENSE-APACHE README.md
(cd "$output" && sha256sum "$name" > "$name.sha256")
echo "$output/$name"
echo "$output/$name.sha256"
