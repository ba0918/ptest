#!/usr/bin/env bash
# Render each screen of the agreement from its sample and from the built ptest at the same size,
# and write the images, the screens as text with colour and emphasis, and the cell differences
# to evidence/.
#
# usage: check/run.sh [screen...]   (screens: run-few-end run-mid run-many-end mutate-mid mutate-end)
# env:   PTEST_BIN          ptest to run (default: target/release/ptest of this repository)
#        PTEST_CHECK_FONT   TTF font for the PNG images (the samples used UDEV Gothic NF Regular;
#                           without it, tu's bundled font is used)
#        PTEST_PHP_CONFIG   php-config used to build the ptest extension for the mutate screens
#                           (default: php-config on PATH)
#
# The images are for the person comparing them; the .txt files are made by replaying the raw
# output in vt.py, because tu's text screenshot has no colours. Counts and times change every
# run, so the differences are reported, not judged.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
agreement=$(dirname "$here")
repo=$(cd "$agreement/../.." && pwd)
sample=$agreement/sample
evidence=$agreement/evidence
ptest=${PTEST_BIN:-$repo/target/release/ptest}
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$evidence"

font=()
if [ -n "${PTEST_CHECK_FONT:-}" ]; then
  font=(--font "$PTEST_CHECK_FONT")
fi

# png <out> <cols>x<rows> <font-size> <cwd> <wait: end|seconds> <command...>
png() {
  local out=$1 size=$2 px=$3 cwd=$4 wait=$5
  shift 5
  tu run --name ptest-check --size "$size" --cwd "$cwd" -- "$@" > /dev/null
  if [ "$wait" = end ]; then
    tu wait --name ptest-check --stable 2000 --timeout 600000 > /dev/null || true
  else
    sleep "$wait"
  fi
  tu screenshot --name ptest-check --png --no-cursor "${font[@]}" --font-size "$px" --output "$out" > /dev/null
  tu kill --name ptest-check > /dev/null
}

# raw <out> <cols> <rows> <cwd> <wait: end|seconds> <command...>: the bytes written to a pseudo-terminal
raw() {
  local out=$1 cols=$2 rows=$3 cwd=$4 wait=$5
  shift 5
  local command
  command="stty rows $rows cols $cols; exec $(printf '%q ' "$@")"
  if [ "$wait" = end ]; then
    (cd "$cwd" && script -q -f -O "$out" -c "$command" < /dev/null > /dev/null) || true
  else
    (cd "$cwd" && timeout "$wait" script -q -f -O "$out" -c "$command" < /dev/null > /dev/null) || true
  fi
}

# screen <name> <baseline png> <cols> <rows> <font-size> <sample-wait> <product-cwd> <product-wait> <sample-args> -- <product-args>
screen() {
  local name=$1 baseline=$2 cols=$3 rows=$4 px=$5 swait=$6 cwd=$7 pwait=$8
  shift 8
  local sargs=()
  while [ "$1" != -- ]; do sargs+=("$1"); shift; done
  shift
  echo "== $name"
  png "$evidence/$name-sample.png" "${cols}x$rows" "$px" "$sample" "$swait" python3 "${sargs[@]}"
  if cmp -s "$evidence/$name-sample.png" "$sample/$baseline"; then
    echo "描き直した見本は sample/$baseline とバイト単位で同じ" > "$evidence/$name-baseline.txt"
  else
    echo "描き直した見本は sample/$baseline と違う(この環境の基準は $name-sample.png)" > "$evidence/$name-baseline.txt"
  fi
  cat "$evidence/$name-baseline.txt"
  raw "$work/$name-sample.raw" "$cols" "$rows" "$sample" "$swait" python3 "${sargs[@]}"
  png "$evidence/$name-product.png" "${cols}x$rows" "$px" "$cwd" "$pwait" "$ptest" "$@"
  raw "$work/$name-product.raw" "$cols" "$rows" "$cwd" "$pwait" "$ptest" "$@"
  python3 "$here/vt.py" dump "$work/$name-sample.raw" "$cols" "$rows" "$evidence/$name-sample.txt"
  python3 "$here/vt.py" dump "$work/$name-product.raw" "$cols" "$rows" "$evidence/$name-product.txt"
  python3 "$here/vt.py" diff "$work/$name-sample.raw" "$work/$name-product.raw" "$cols" "$rows" "$evidence/$name-diff.txt"
  head -1 "$evidence/$name-diff.txt"
}

# whole <name> <cols> <rows> <font-size> <product-cwd> <product-args...>: the product's end on a terminal tall
# enough for the whole output, for screens whose output scrolls past the sample's height
whole() {
  local name=$1 cols=$2 rows=$3 px=$4 cwd=$5
  shift 5
  png "$evidence/$name-product-whole.png" "${cols}x$rows" "$px" "$cwd" end "$ptest" "$@"
  raw "$work/$name-whole.raw" "$cols" "$rows" "$cwd" end "$ptest" "$@"
  python3 "$here/vt.py" dump "$work/$name-whole.raw" "$cols" "$rows" "$evidence/$name-product-whole.txt"
}

extension() {
  local config=${PTEST_PHP_CONFIG:-php-config}
  # shellcheck disable=SC2046
  cc -shared -fPIC -O2 -DCOMPILE_DL_PTEST=1 -DZEND_COMPILE_DL_EXT=1 $("$config" --includes) \
    -o "$work/ptest.so" "$repo/ext/ptest.c"
  echo "$work/ptest.so"
}

screens=("$@")
if [ ${#screens[@]} -eq 0 ]; then
  screens=(run-few-end run-mid run-many-end mutate-mid mutate-end)
fi
for name in "${screens[@]}"; do
  case $name in
    run-few-end)
      python3 "$here/fixtures.py" few "$work/few"
      screen "$name" mock-D.png 96 30 16 end "$work/few" end mock.py D -- run ;;
    run-mid)
      python3 "$here/fixtures.py" many "$work/many"
      screen "$name" scale-run-mid.png 110 40 15 3 "$work/many" 2.4 anim2.py run-problems 2.4 -- run ;;
    run-many-end)
      python3 "$here/fixtures.py" many "$work/many"
      screen "$name" scale-run-problems-end.png 110 40 15 end "$work/many" end anim2.py run-problems -- run
      whole "$name" 110 70 15 "$work/many" run ;;
    mutate-mid)
      python3 "$here/fixtures.py" mutate "$work/mutate" "$(extension)"
      screen "$name" scale-mutate-mid.png 110 40 15 5 "$work/mutate" 6 anim2.py mutate-code 4.5 -- mutate ;;
    mutate-end)
      python3 "$here/fixtures.py" mutate "$work/mutate" "$(extension)"
      screen "$name" scale-mutate-code-end.png 110 40 15 end "$work/mutate" end anim2.py mutate-code -- mutate
      whole "$name" 110 80 15 "$work/mutate" mutate ;;
    *)
      echo "unknown screen: $name" >&2
      exit 2 ;;
  esac
done
