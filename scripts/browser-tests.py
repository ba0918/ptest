"""Local integration tests. Set PTEST_SO, NODE_PATH and (for playwright-core) CHROME."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/debug/ptest"


class Project(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir=ROOT / "target")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.config = f'extension = "{Path(os.environ["PTEST_SO"]).resolve()}"\n'
        self.write("ptest.toml", self.config)
        self.write("src/lib.php", """<?php
function extra() { return "日本語"; }
class Price {
    private const TAX = 25;
    public static function calc($special) {
        if ($special) {
            return self::TAX;
        }
        return 0;
    }
}
function middle($x) { return Price::calc($x); }
function top($x) { return middle($x); }
""")
        self.write("tests/main.php", r"""<?php
use Ptest\Test;
require_once 'src/lib.php';
#[Test] function bad() { extra(); \Ptest\assert_eq(0, top(true)); }
#[Test] function worse() { \Ptest\assert_eq(0, top(true)); }
#[Test] function good() { extra(); file_put_contents("count","+",FILE_APPEND); \Ptest\assert_eq(0,top(false)); }
#[Test, Ptest\Skip("later")] function later() {}
""")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def cli(self, *args, code=1):
        p = subprocess.run([BIN, "run", "--format", "jsonl", "--verbose", *args],
                           cwd=self.root, capture_output=True, text=True, timeout=40)
        self.assertEqual(p.returncode, code, p.stdout + p.stderr)
        return [json.loads(line) for line in p.stdout.splitlines()]

    def test_compare(self):
        args = ["--coverage", "--diagnostics", "source", "--compare", "good"]
        rows = self.cli(*args)
        self.assertEqual(rows[-1]["total"], 4)
        self.assertEqual((self.root / "count").read_text(), "+")
        d = next(r for r in rows if r.get("id") == "bad")["diagnostics"]
        self.assertEqual([f["name"] for f in d["functions"]],
                         ["Price::calc", "middle", "top", "extra"])
        self.assertIn("TAX", str(d["functions"][0]["constants"]))
        self.assertEqual(d["compare"]["status"], "passed")
        size = len(json.dumps(d["functions"], ensure_ascii=False, separators=(",", ":")).encode())
        for limit, omitted in [(size, 0), (size-1, 1), (2, 4)]:
            rows = self.cli(*args, "--filter", "bad", "--source-bytes", str(limit))
            self.assertEqual(rows[0]["diagnostics"]["omitted"], omitted)
            self.assertEqual(rows[-1]["total"], 1)
        self.assertEqual((self.root / "count").read_text(), "++++")
        self.assertNotIn("diagnostics", self.cli("--coverage", "--filter", "bad")[0])

    def test_unavailable(self):
        args = ["--coverage", "--diagnostics", "source", "--filter", "bad", "--compare"]
        for target, reason, flags in [("later", "skipped", []), ("worse", "test_failed", []),
                                      ("good", "fail_fast", ["--fail-fast"])]:
            rows = self.cli(*args, target, *flags)
            self.assertEqual(rows[0]["diagnostics"]["compare"]["reason"], reason)
        self.cli(*args, "missing", code=2)
        self.assertFalse((self.root / "count").exists())


if __name__ == "__main__":
    unittest.main()
