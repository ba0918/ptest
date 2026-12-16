#!/usr/bin/env bash
# Prints the version of ptest from its canonical location, the version of [workspace.package] in Cargo.toml.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
version="$(awk '
  /^\[/ { in_package = ($0 == "[workspace.package]") }
  in_package && /^version *= *"/ { sub(/^version *= *"/, ""); sub(/".*$/, ""); print; exit }
' "$root/Cargo.toml")"
if [ -z "$version" ]; then
  echo "cannot read the version of [workspace.package] in Cargo.toml" >&2
  exit 2
fi
echo "$version"
