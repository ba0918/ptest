"""Summaries of paired measurements. Keep raw samples for later analysis."""

import json
import math
import statistics


def order(count):
    for i in range(count):
        yield (0, 1) if i % 2 == 0 else (1, 0)


def summary(values):
    values = sorted(values)
    return {
        "median": statistics.median(values),
        "p95": values[math.ceil(0.95 * len(values)) - 1],
    }


def compare(before, after, higher=False, threshold=5):
    old, new = summary(before), summary(after)
    delta = new["median"] - old["median"]
    percent = 100 * delta / old["median"] if old["median"] else None
    agreement = sum((b - a) * delta > 0 for a, b in zip(before, after, strict=True))
    if len(before) < 5:
        verdict = "uncertain"
    elif delta == 0 or (percent is not None and abs(percent) < threshold):
        verdict = "stable"
    elif agreement < math.ceil(0.8 * len(before)):
        verdict = "uncertain"
    else:
        verdict = "improved" if (delta > 0) == higher else "regressed"
    return {
        "before": old,
        "after": new,
        "percent": percent,
        "verdict": verdict,
        "agreement": agreement,
    }


def summarize(case, size, samples, threshold):
    metrics = {}
    for key in samples[0][0]:
        values = [[sample[key] for sample in side] for side in samples]
        metrics[key] = compare(
            *values, higher=key == "trials_per_s", threshold=threshold
        )
    return {"case": case, "size": size, "samples": samples, "metrics": metrics}


def primary(case):
    if case.startswith(("php-", "rust-")):
        return "task_ms"
    return "trials_per_s" if case == "fuzz" else "wall_ms"


def growth(first, last):
    metric = primary(first["case"])
    factors = {}
    for side in ("before", "after"):
        base = first["metrics"][metric][side]["median"]
        if not base:
            return None
        factors[side] = last["metrics"][metric][side]["median"] / base
    return {
        "case": first["case"],
        "metric": metric,
        "from": first["size"],
        "to": last["size"],
        **factors,
    }


def display(row, metric=None):
    metric = metric or primary(row["case"])
    if metric not in row["metrics"]:
        return
    result = row["metrics"][metric]
    old, new = result["before"], result["after"]
    change = "n/a" if result["percent"] is None else f"{result['percent']:+.1f}%"
    print(
        f"{row['case']:16} n={row['size']:<6} {metric:14} "
        f"median {old['median']:.5g} -> {new['median']:.5g} "
        f"({change})  p95 {old['p95']:.5g} -> {new['p95']:.5g}  {result['verdict']}",
        flush=True,
    )


def history(folder, case, metric):
    found = False
    for path in sorted(folder.glob("*.json")):
        report = json.loads(path.read_text())
        for row in report["results"]:
            if row["case"] == case and metric in row["metrics"]:
                a, b = report["commits"]
                print(report["date"], a[:9], b[:9], report["harness"][:8], end="  ")
                display(row, metric)
                found = True
    if not found:
        raise SystemExit(f"No measurements for {case} / {metric} in {folder}")
