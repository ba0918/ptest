"""Compare trusted revisions with scripts/bench.sh BEFORE AFTER [options].

Requires Linux, Docker, Git, Bash, flock and Python 3.11+. Uses the current
CI toolchain and PHP 8.5. Only compare trusted commits compatible with the
current probes. Builds and warmups are excluded. Use
scripts/bench.sh history CASE [METRIC] to read target/bench/results/*.json.

Examples:
  scripts/bench.sh main HEAD --cases run record coverage --sizes 10 100
  scripts/bench.sh main HEAD --cases php-cases --sizes 1000 100000 --runs 20
  scripts/bench.sh history coverage tokens

Size counts functions, wire entries, PHP items, or CLI source files (one
provider row per file except fuzz). record runs with coverage; coverage reads
saved data. affected checks an unchanged project. fuzz uses a one-second
budget and random draws; throughput includes startup. Other CLI tests use a
fixed seed. Each sample starts from a fresh copy and uses one worker.

task_ms averages 20 iterations. wall_ms and cpu_ms include process startup
and GNU time. rss_kib is the largest individual process RSS, not a sum.
extra_bytes measures PHP allocations above the baseline during the loop.
Tokens count raw JSONL stdout including timings using o200k_base.

Runs alternate AB/BA. Below five pairs the verdict is uncertain. A median
change below the threshold is stable; larger changes need 80% pair agreement.
This is a heuristic. For p95 use at least 20 pairs. Growth is the ratio of
the largest to smallest input's median within each build. Compare history
under similar load with the same harness hash and image (recorded in JSON).
"""

import argparse
import datetime
import hashlib
import json
import os
import platform
import subprocess
from pathlib import Path

from results import display, growth, history, order, primary, summarize
from workloads import E2E, MICRO

ROOT = Path(__file__).resolve().parent
RESULTS = Path("target/bench/results")


def build(side, commit):
    target = Path("/cache") / side.name
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    key = (
        commit
        + os.environ["BENCH_IMAGE"]
        + hashlib.sha256((ROOT / "probe.rs").read_bytes()).hexdigest()
    )
    stamp = target / "built"
    if (
        stamp.exists()
        and stamp.read_text() == key
        and all(
            (target / "release" / name).is_file()
            for name in ("ptest", "examples/bench_probe")
        )
    ):
        return target / "release"
    stamp.unlink(missing_ok=True)
    # Extracted archives may have older mtimes than a previous build.
    subprocess.run(
        [
            "cargo",
            "clean",
            "--locked",
            "--release",
            "-p",
            "ptest",
            "-p",
            "ptest-core",
            "-p",
            "ptest-runner",
        ],
        cwd=side,
        env=env,
        check=True,
    )
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "--release",
            "-p",
            "ptest",
            "--bin",
            "ptest",
            "--example",
            "bench_probe",
        ],
        cwd=side,
        env=env,
        check=True,
    )
    stamp.write_text(key)
    return target / "release"


def positive(text):
    value = int(text)
    if value < 1:
        raise argparse.ArgumentTypeError("must be positive")
    return value


def main():
    parser = argparse.ArgumentParser(
        prog="scripts/bench.sh",
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("before", help="base revision or history")
    parser.add_argument("after", help="candidate revision or case for history")
    parser.add_argument(
        "metric",
        nargs="?",
        help="history metric (task_ms, wall_ms, trials_per_s, cpu_ms, rss_kib, extra_bytes, stdout_bytes, tokens)",
    )
    parser.add_argument("--sizes", type=positive, nargs="+", default=[10, 100])
    parser.add_argument("--runs", type=positive, default=6)
    parser.add_argument(
        "--threshold", type=positive, default=5, help="minimum change in percent"
    )
    parser.add_argument("--cases", nargs="+", choices=MICRO + E2E, default=MICRO + E2E)
    args = parser.parse_args()
    if args.before == "history":
        return history(RESULTS, args.after, args.metric or primary(args.after))
    if args.metric:
        parser.error("metric applies only to history")
    sides = [Path("before").resolve(), Path("after").resolve()]
    bins = [
        build(side, commit) for side, commit in zip(sides, [args.before, args.after])
    ]
    from measure import benchmark

    now = datetime.datetime.now(datetime.UTC)
    harness = hashlib.sha256()
    for path in sorted(ROOT.iterdir()):
        if path.is_file():
            harness.update(path.read_bytes())
    report = {
        "date": now.isoformat(),
        "commits": [args.before, args.after],
        "image": os.environ["BENCH_IMAGE"],
        "harness": harness.hexdigest(),
        "arch": platform.machine(),
        "cpus": len(os.sched_getaffinity(0)),
        "php": subprocess.check_output(["php", "-r", "echo PHP_VERSION;"], text=True),
        "rust": subprocess.check_output(["rustc", "-V"], text=True).strip(),
        "tokenizer": "o200k_base",
        "runs": args.runs,
        "threshold": args.threshold,
        "results": [],
        "growth": [],
    }
    for case in args.cases:
        rows = []
        for size in sorted(set(args.sizes)):
            samples = benchmark(sides, bins, case, size, order(args.runs))
            row = summarize(case, size, samples, args.threshold)
            display(row)
            rows.append(row)
        report["results"].extend(rows)
        if len(rows) > 1 and (ratio := growth(rows[0], rows[-1])):
            report["growth"].append(ratio)
            print(
                f"  n={ratio['from']}..{ratio['to']}: before x{ratio['before']:.2f}, after x{ratio['after']:.2f}"
            )
    path = RESULTS / now.strftime("%Y%m%dT%H%M%S%fZ.json")
    path.write_text(json.dumps(report, indent=2) + "\n")
    print(path)


if __name__ == "__main__":
    main()
