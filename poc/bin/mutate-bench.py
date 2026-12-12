"""python3 poc/bin/mutate-bench.py path/to/ptest.so old/ptest new/ptest [--workers 4]"""

import argparse
import json
import os
from pathlib import Path
from resource import RUSAGE_CHILDREN, getrusage
from statistics import median
import subprocess
import tempfile
from time import perf_counter


def measure(root, binary, count, workers):
    before = getrusage(RUSAGE_CHILDREN)
    start = perf_counter()
    run = subprocess.run(
        [binary, "mutate", "--format", "jsonl", "--workers", str(workers)],
        cwd=root, capture_output=True, timeout=60, check=True,
    )
    elapsed = (perf_counter() - start) * 1000
    after = getrusage(RUSAGE_CHILDREN)
    cpu = (after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime) * 1000
    *records, last = run.stdout.splitlines()
    summary = json.loads(last)
    if summary["mutants"] != count or summary["killed"] != count or summary["tests_failed"] != 0:
        raise ValueError(summary)
    return (elapsed, cpu), records


def compare(root, binaries, count, rounds, workers):
    (root / "src/math.php").write_text("<?php\n" + "".join(
        f"function add{i}($x) {{ return $x + 1; }}\n" for i in range(count)
    ))
    for index in range(min(workers, count)):
        (root / f"tests/Math{index}.php").write_text(
            "<?php\nrequire_once __DIR__.'/../src/math.php';\n" + "".join(
                f"#[Ptest\\Test] function test{i}() {{ Ptest\\assert_eq(2, add{i}(1)); }}\n"
                for i in range(index, count, workers)
            )
        )
    samples = {binary: [] for binary in binaries}
    expected = None
    for r in range(rounds + 1):
        offset = r % len(binaries)
        for binary in binaries[offset:] + binaries[:offset]:
            sample, records = measure(root, binary, count, workers)
            if expected is None:
                expected = records
            elif expected != records:
                raise ValueError(f"{binary}: mutant output differs")
            if r:
                samples[binary].append(sample)
    for binary, times in samples.items():
        wall, cpu = zip(*times)
        print(f"{count} mutants, {rounds} runs, {binary}: "
              f"{median(wall):.2f} ms wall, {median(cpu):.2f} ms CPU", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("extension", type=Path)
    parser.add_argument("binaries", type=Path, nargs="+")
    parser.add_argument("--workers", type=int, default=1)
    args = parser.parse_args()
    if args.workers < 1:
        parser.error("workers must be positive")
    extension = args.extension.resolve(strict=True)
    binaries = [path.resolve(strict=True) for path in args.binaries]
    os.environ["XDEBUG_MODE"] = "off"
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "src").mkdir()
        (root / "tests").mkdir()
        (root / "ptest.toml").write_text(f'extension = {json.dumps(str(extension))}\n')
        for count, rounds in [(1, 15), (20, 9), (200, 3)]:
            compare(root, binaries, count, rounds, args.workers)
