#!/usr/bin/env bash
# Checks scripts/dist.sh: it runs it for the musl target of this machine's CPU into a temporary directory, then
# checks the file names, that the tar.gz holds exactly ptest, LICENSE-MIT, LICENSE-APACHE and README.md at the top
# level, that the binary runs, and that the .sha256 file matches the tar.gz.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
version="$("$root/scripts/version.sh")"
target="$(uname -m)-unknown-linux-musl"
name="ptest-$version-$target.tar.gz"

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
"$root/scripts/dist.sh" "$target" "$work/out"

one_line() {
  tr '\n' ' ' <<< "$1"
}

fail() {
  echo "dist-check: $*" >&2
  exit 1
}

actual_files="$(find "$work/out" -mindepth 1 -printf '%f\n' | sort)"
expected_files="$(printf '%s\n' "$name" "$name.sha256" | sort)"
[ "$actual_files" = "$expected_files" ] || fail "expected the files $(one_line "$expected_files"), found $(one_line "$actual_files")"

actual_entries="$(tar --list --gzip --file "$work/out/$name" | sort)"
expected_entries="$(printf '%s\n' LICENSE-APACHE LICENSE-MIT README.md ptest | sort)"
[ "$actual_entries" = "$expected_entries" ] || fail "expected the entries $(one_line "$expected_entries"), found $(one_line "$actual_entries")"

(cd "$work/out" && sha256sum --check --strict "$name.sha256") || fail "the .sha256 file does not match the tar.gz"
expected_sum="$(sha256sum "$work/out/$name" | cut -d ' ' -f 1)"
[ "$(cat "$work/out/$name.sha256")" = "$expected_sum  $name" ] || fail "the .sha256 file is not in the form '<sum>  $name'"

mkdir "$work/unpacked"
tar --extract --gzip --file "$work/out/$name" --directory "$work/unpacked"
"$work/unpacked/ptest" --help > /dev/null || fail "the packed ptest does not run"

echo "dist-check: ok ($name)"
