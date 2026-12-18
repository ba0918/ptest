"""Deterministic inputs shared by both builds."""

import json

MICRO = (
    "rust-parse",
    "rust-instrument",
    "rust-wire",
    "php-assert",
    "php-diff",
    "php-pbt",
    "php-cases",
)
E2E = ("run", "record", "coverage", "affected", "mutate", "fuzz")


def fixture(size):
    files = {}
    for i in range(size):
        files[f"src/f{i}.php"] = (
            f"<?php\nfunction f{i}(int $v): int {{\n    return $v + 1;\n}}\n"
        )
    files["tests/cases.php"] = r"""<?php
namespace Bench;
use Ptest\{Test, CasesFrom};
use function Ptest\assert_eq;
foreach (glob(__DIR__ . '/../src/*.php') as $path) {
    require_once $path;
}
function rows(): iterable {
    for ($i = 0; $i < SIZE; $i++) {
        yield "row$i" => [$i];
    }
}
#[Test, CasesFrom('rows')]
function increments(int $i): void {
    $call = "f$i";
    assert_eq($i + 1, $call($i));
}
""".replace("SIZE", str(size))
    return files


def prepare(project, case, size):
    files = fixture(size)
    if case == "fuzz":
        files["tests/cases.php"] = r"""<?php
namespace Bench;
use Ptest\{Test, Draw};
use function Ptest\assert_eq;
foreach (glob(__DIR__ . '/../src/*.php') as $path) {
    require_once $path;
}
#[Test]
function increments(Draw $draw): void {
    $i = $draw->int(0, LAST);
    $call = "f$i";
    assert_eq($i + 1, $call($i));
}
""".replace("LAST", str(size - 1))
    for name, text in files.items():
        path = project / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


def command(case, size):
    if case == "coverage":
        return [
            "coverage",
            "--format",
            "jsonl",
            *(f"src/f{i}.php" for i in range(size)),
        ]
    common = ["--workers", "1", "--format", "jsonl"]
    if case == "fuzz":
        return ["fuzz", "--duration", "1s", *common]
    flags = {
        "record": ["--coverage"],
        "affected": ["--affected"],
        "run": [],
        "mutate": [],
    }
    return [
        "mutate" if case == "mutate" else "run",
        *flags[case],
        *common,
        "--seed",
        "0000000000000001",
    ]


def validate(case, size, text):
    lines = [json.loads(line) for line in text.splitlines()]
    last = lines[-1] if lines else {}
    if case == "coverage":
        valid = len(lines) == size and all(
            line.get("type") == "file" and line.get("lines_covered", 0) > 0
            for line in lines
        )
    elif last.get("type") != "summary":
        valid = False
    elif case == "mutate":
        valid = last.get("killed", 0) >= size and last["killed"] == last["mutants"]
    elif case == "fuzz":
        valid = last.get("trials", 0) > 0 and last.get("passed") == 1
    elif case == "affected":
        selection = last.get("affected", {})
        valid = selection.get("candidates", 0) > 0 and selection.get("selected") == 0
    else:
        valid = last.get("passed") == size and last.get("total") == size
        if case == "record":
            valid &= last.get("coverage", {}).get("lines_covered", 0) >= size
    if not valid:
        raise ValueError(f"{case}: unexpected work for size {size}: {text[-600:]}")
    return last
