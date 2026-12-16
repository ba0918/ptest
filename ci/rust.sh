#!/bin/sh
# Installs the Rust toolchain into a CI image (ci/php*/Dockerfile): rustfmt, clippy and the musl target of this CPU.
#
#   rust.sh <toolchain>
#
# The toolchain version comes from rust-toolchain.toml (scripts/in-image.sh passes it).
# rustup-init is pinned by version and SHA-256. The toolchain, its components and the musl target are pinned by the
# Rust release number only: a numbered release is never republished, and rustup checks every component against the
# SHA-256 sums in that release's manifest, so the number fixes what is installed.
set -eux

toolchain="$1"
test -n "$toolchain"
rustup_version=1.29.3
arch="$(uname -m)"
case "$arch" in
  x86_64) sum=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55 ;;
  aarch64) sum=9f608c142e0e38a78957d0661ba1dfaf0b6fb37184cfaa4b9a0aa57af6184282 ;;
  *) echo "unsupported CPU: $arch" >&2; exit 1 ;;
esac
curl -fsSLo /tmp/rustup-init "https://static.rust-lang.org/rustup/archive/${rustup_version}/${arch}-unknown-linux-gnu/rustup-init"
echo "$sum  /tmp/rustup-init" | sha256sum -c -
chmod +x /tmp/rustup-init
/tmp/rustup-init -y --no-modify-path --profile minimal \
  --default-toolchain "$toolchain" \
  --component rustfmt,clippy \
  --target "${arch}-unknown-linux-musl"
rm /tmp/rustup-init
chmod -R a+rX "$RUSTUP_HOME" "$CARGO_HOME"
cargo --version
