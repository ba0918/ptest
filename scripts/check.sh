#!/usr/bin/env bash
# The repository checks: format, lint, build, and every test (the version agreement test included).
# They run for the musl target of this machine's CPU, which is what the release distributes.
# CI runs this inside the CI image: scripts/in-image.sh scripts/check.sh
set -euo pipefail

target="$(uname -m)-unknown-linux-musl"

cargo fmt --all --check
cargo clippy --workspace --all-targets --locked --target "$target" -- -D warnings
cargo build --workspace --locked --target "$target"
cargo test --workspace --locked --target "$target"
