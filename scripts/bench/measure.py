"""Run one process at a time. Fixture creation and output analysis are untimed."""

import json
import resource
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

import tiktoken
from workloads import E2E, command, prepare, validate


def execute(args, cwd):
    result = subprocess.run(
        args, cwd=cwd, capture_output=True, timeout=300, check=False
    )
    if result.returncode:
        raise RuntimeError(
            f"{args[:6]} exited {result.returncode}: "
            f"{result.stderr[-800:]!r} {result.stdout[-800:]!r}"
        )
    return result.stdout


def cpu():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def sample(args, cwd, case, size):
    rss = Path("/work/rss")
    start_cpu = cpu()
    start = time.perf_counter()
    data = execute(["/usr/bin/time", "-f", "%M", "-o", rss, *args], cwd)
    wall = (time.perf_counter() - start) * 1000
    metrics = {
        "wall_ms": wall,
        "cpu_ms": (cpu() - start_cpu) * 1000,
        "rss_kib": int(rss.read_text()),
    }
    if case.startswith("rust-"):
        metrics["task_ms"] = float(data)
    elif case.startswith("php-"):
        metrics.update(json.loads(data))
    else:
        text = data.decode()
        last = validate(case, size, text)
        metrics["stdout_bytes"] = len(data)
        metrics["tokens"] = len(
            tiktoken.get_encoding("o200k_base").encode_ordinary(text)
        )
        if case == "fuzz":
            metrics["trials_per_s"] = last["trials"] * 1000 / wall
    return metrics


def benchmark(sides, bins, case, size, pairs):
    samples = [[], []]
    with tempfile.TemporaryDirectory() as tmp:
        project = Path(tmp) / "project"
        if case in E2E:
            for i, binary in enumerate(bins):
                seed = Path(tmp) / str(i)
                prepare(project, case, size)
                if case != "run":
                    execute([binary / "ptest", "setup"], project)
                if case in ("coverage", "affected"):
                    record = execute(
                        [binary / "ptest", *command("record", size)], project
                    )
                    validate("record", size, record.decode())
                project.rename(seed)

        def run(i):
            if case in E2E:
                shutil.copytree(Path(tmp) / str(i), project, symlinks=True)
                result = sample(
                    [bins[i] / "ptest", *command(case, size)], project, case, size
                )
                shutil.rmtree(project)
                return result
            cmd = (
                ["php", "-n", "/bench/probe.php"]
                if case.startswith("php-")
                else [bins[i] / "examples/bench_probe"]
            )
            return sample([*cmd, case, str(size)], sides[i], case, size)

        for i in (0, 1):
            run(i)
        for pair in pairs:
            for i in pair:
                samples[i].append(run(i))
    return samples
