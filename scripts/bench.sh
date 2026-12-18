#!/usr/bin/env bash
# scripts/bench.sh BEFORE AFTER [--sizes 10 100] [--runs 6] [--cases run coverage]
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ $# -lt 2 || $1 == -* || $1 == history ]]; then
    exec python3 -B scripts/bench/main.py "$@"
fi
before=$(git rev-parse --verify --end-of-options "$1^{commit}")
after=$(git rev-parse --verify --end-of-options "$2^{commit}")
shift 2
toolchain=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
image="ptest-bench:php8.5-$toolchain"
scripts/in-image.sh true >&2
docker build --build-arg "BASE=ptest-ci:php8.5-$toolchain" -t "$image" scripts/bench >&2
mkdir -p target/bench/{results,cache}
exec 9>target/bench/lock
flock -n 9 || { echo 'Another comparison is running' >&2; exit 1; }
tmp=$(mktemp -d "$PWD/target/bench/work.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp/target/bench/results"
cp -R scripts/bench "$tmp/harness"
cp scripts/bench.sh "$tmp/harness/"
for side in before after; do
    mkdir "$tmp/$side"
    git archive "${!side}" | tar -x -C "$tmp/$side"
    install -D "$tmp/harness/probe.rs" "$tmp/$side/crates/ptest/examples/bench_probe.rs"
done
docker run --rm --init --user "$(id -u):$(id -g)" -e HOME=/tmp \
    -e CARGO_HOME=/cache/cargo -e "BENCH_IMAGE=$(docker image inspect -f '{{.Id}}' "$image")" \
    -v "$tmp:/work" -v "$tmp/harness:/bench:ro" \
    -v "$PWD/target/bench/cache:/cache" -v "$PWD/target/bench/results:/work/target/bench/results" \
    -w /work "$image" python -B /bench/main.py "$before" "$after" "$@"
