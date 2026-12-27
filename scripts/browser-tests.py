"""After cargo build: set PTEST_SO, NODE_PATH and (for playwright-core) CHROME.

Set PTEST_IDLE=1 to include the five-minute idle shutdown test.
"""
import concurrent.futures
import base64
import hashlib
import http.server
import itertools
import json
import os
from pathlib import Path
import select
import shlex
import shutil
import socket
import socketserver
import ssl
import subprocess
import tempfile
import threading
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

    def test_missing_browser_dependencies(self):
        self.browser()
        for missing in ("playwright","chromium"):
            env=os.environ.copy()
            if missing=="playwright":
                env.pop("CHROME",None)
                env.pop("NODE_PATH",None)
            elif env.get("CHROME"):
                env["CHROME"]=str(self.root/"absent-chromium")
            else:
                env["PLAYWRIGHT_BROWSERS_PATH"]=str(self.root/"empty")
            with self.subTest(missing=missing):
                p=subprocess.run([BIN,"run","tests/Browser"],cwd=self.root,env=env,
                                 capture_output=True,text=True,timeout=40)
                self.assertEqual(p.returncode,2,p.stdout+p.stderr)
                if env.get("CHROME"):
                    self.assertIn("CHROME",p.stderr)
                else:
                    self.assertIn("npx playwright install chromium",p.stderr)
                self.assertEqual("npm install -D playwright" in p.stderr,missing=="playwright")

    def test_socket_timeout(self):
        self.browser()
        self.write("tests/Browser/socket.php",r"""<?php
#[Ptest\Test] function socket_timeout() {
    ini_set('default_socket_timeout','0');
    $p=\Ptest\browser();
    $p->visit('/');
    $p->expectPath('/');
}
""")
        self.cli("--filter","socket_timeout",code=0)

    def test_linked_tests(self):
        self.browser()
        (self.root/"tests").rename(self.root/"real")
        (self.root/"tests").symlink_to("real")
        self.cli("--filter","fresh",code=0)

    def test_file_link_phase(self):
        self.browser()
        self.write("tests/z.php",r"""<?php
#[Ptest\Test] function linked_browser() {
    $p=\Ptest\browser(); $p->visit('/'); $p->expectPath('/');
}
""")
        self.write("tests/Browser/plain.php",r"""<?php
#[Ptest\Test] function linked_plain() {
    \Ptest\assert_false(getenv('PTEST_BROWSER_ID'));
}
""")
        (self.root/"tests/Browser/a.php").symlink_to("../z.php")
        (self.root/"tests/A.php").symlink_to("Browser/plain.php")
        rows=self.cli("--filter","linked_",code=0)
        self.assertEqual([r["id"] for r in rows[:-1]],["linked_plain","linked_browser"])

    def test_invalid_site_before_plain(self):
        self.browser()
        for setting in ['public="absent"', 'router="absent.php"',
                        'allow_origins=["http://999.999.999.999"]']:
            self.write("ptest.toml", self.config+"[browser]\n"+setting)
            errors=self.cli(code=2)
            self.assertFalse((self.root/"count").exists())
            listing=subprocess.run([BIN,"list","--format","jsonl"],cwd=self.root,capture_output=True,text=True)
            with self.subTest(setting=setting,command="run"):
                self.assertEqual(errors[0]["locations"],[{"file":"ptest.toml","line":3}])
            with self.subTest(setting=setting,command="list"):
                self.assertEqual(listing.returncode,2)
                self.assertEqual(json.loads(listing.stdout)["locations"],errors[0]["locations"])

    def test_compare_errors(self):
        rows=self.cli("--coverage","--diagnostics","source","--filter","absent",
                      "--compare","missing",code=2)
        self.assertEqual([row["kind"] for row in rows],["filter","filter"])

    def test_shared_discovery_errors(self):
        self.write("tests/duplicate.php",r"<?php #[Ptest\Test] function bad() {}")
        args=["tests/a.php","tests/b.php","--coverage","--diagnostics","source","--compare"]
        rows=self.cli(*args,"absent",code=2)
        self.assertCountEqual([r["kind"] for r in rows],["duplicate_name","filter","filter","filter"])
        self.write("tests/broken.php","<?php function invalid( {")
        rows=self.cli(*args,"good",code=2)
        self.assertCountEqual([r["kind"] for r in rows],["duplicate_name","syntax","filter","filter"])

    def test_outside_versions(self):
        project=self.root/"project"
        project.mkdir()
        self.root=project
        self.write("ptest.toml", self.config+'tests=["../tests"]\nsources=["../src"]\n')
        self.write("src/lib.php","<?php require_once '../src/lib.php';")
        args=["--coverage","--diagnostics","source","--filter","bad"]
        self.cli(*args)
        lib=project.parent/"src/lib.php"
        lib.write_text(lib.read_text().replace("return middle","return 1+middle"))
        d=self.cli(*args)[0]["diagnostics"]
        self.assertEqual(d["functions"][0]["name"],"top")

    def test_shutdown_abort(self):
        self.write("src/late.php","<?php function late() {}")
        self.write("tests/late.php",r"""<?php
#[Ptest\Test] function at_shutdown() {
    register_shutdown_function(function () {
        rename('.ptest','removed');
        require 'src/late.php';
    });
    \Ptest\assert_true(true);
}
""")
        rows=self.cli("--coverage","--diagnostics","source","--filter","bad","--compare","at_shutdown",code=2)
        self.assertEqual(rows[-1]["type"],"error")
        self.assertNotIn("compare",rows[0]["diagnostics"])

    def test_cleanup_snapshot(self):
        self.browser()
        self.write("tests/Browser/fail.php",r"""<?php
#[Ptest\Test] function before_cleanup() {
    $p=\Ptest\browser();
    $p->visit('/');
    \Ptest\cleanup(fn()=>$p->visit('/frame.php'));
    $p->fill('Quantity','2');
    \Ptest\assert_true(false);
}
""")
        d=self.cli("--coverage","--diagnostics","source","--filter","before_cleanup")[0]["diagnostics"]["browser"]
        self.assertEqual((d["step"],d["path"]),("fill","/"))
        self.assertIn("Quantity",d["snapshot"])
        self.assertIn(["GET","/frame.php",200],d["network"])

    def test_blank_path(self):
        self.browser()
        self.write("tests/Browser/blank.php",r"""<?php
#[Ptest\Test] function blank_page() {
    \Ptest\browser()->visit('invalid');
}
""")
        d=self.cli("--coverage","--diagnostics","source","--filter","blank_page")[0]["diagnostics"]["browser"]
        self.assertIsNone(d["path"])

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
        rows = self.cli("--coverage", "--diagnostics", "source", "--compare", "good",
                        "--fail-fast", "--workers", "1")
        self.assertEqual(rows[0]["diagnostics"]["compare"]["reason"], "fail_fast")
        self.assertEqual(rows[-1]["not_run"], 3)
        self.assertFalse((self.root / "count").exists())

    def test_no_comparison_after_success(self):
        self.write("tests/ok.php", r"""<?php
#[Ptest\Test] function ok() { \Ptest\assert_true(true); }
""")
        rows = self.cli("--coverage", "--diagnostics", "source", "--compare", "good",
                        "--filter", "ok", code=0)
        self.assertEqual(rows[-1]["passed"], 1)
        self.assertFalse((self.root / "count").exists())

    def test_comparison_does_not_update_affected(self):
        args = ["--coverage", "--diagnostics", "source"]
        self.cli(*args, "--filter", "bad", "--compare", "good")
        rows = self.cli("--affected", "--filter", "good", code=0)
        self.assertEqual(rows[-1]["passed"], 1)
        self.assertEqual((self.root / "count").read_text(), "++")
        self.cli(*args, "--filter", "good", "--compare", "worse", code=0)
        self.assertEqual(self.cli("--affected", "--filter", "worse")[-1]["failed"], 1)
        lib = self.root / "src/lib.php"
        lib.write_text(lib.read_text().replace("return middle", "return 1+middle"))
        rows = self.cli(*args, "--filter", "bad")
        self.assertEqual(rows[0]["diagnostics"]["functions"][0]["name"], "top")

    def test_phase_abort_discards_provisional_comparison(self):
        self.write("tests/phase.php",r"""<?php
#[Ptest\Test] function failing() { \Ptest\assert_true(false); }
#[Ptest\Test] function compared() { \Ptest\assert_true(true); }
#[Ptest\Test] function aborted() { \Ptest\process_headers(); \Ptest\assert_true(true); }
""")
        rows=self.cli("tests/phase.php","--coverage","--diagnostics","source","--compare","compared",code=2)
        self.assertEqual(rows[-1]["kind"],"process")
        self.assertEqual(rows[-2]["id"],"failing")
        self.assertNotIn("compare",rows[-2]["diagnostics"])

    def test_abort_preserves_pending_failure(self):
        self.write("tests/lost.php", r"""<?php
#[Ptest\Test] function lost() { \Ptest\process_headers(); \Ptest\assert_true(true); }
""")
        rows = self.cli("--coverage", "--diagnostics", "source", "--filter", "bad",
                        "--compare", "lost", code=2)
        self.assertEqual(rows[0]["id"], "bad")
        self.assertNotIn("compare", rows[0]["diagnostics"])
        self.assertEqual(rows[-1]["type"], "error")

    def test_long_source(self):
        lib = self.root / "src/lib.php"
        lib.write_text(lib.read_text().replace("日本語","日本語"*1000))
        rows = self.cli("--coverage","--diagnostics","source","--filter","bad")
        d = rows[0]["diagnostics"]
        self.assertEqual(d["omitted"],1)
        self.assertEqual([f["name"] for f in d["functions"]],["Price::calc","middle","top"])

    def test_no_node(self):
        self.browser()
        (self.root/"bin").mkdir()
        (self.root/"bin/php").symlink_to(shutil.which("php"))
        old = os.environ["PATH"]
        os.environ["PATH"]=str(self.root/"bin")
        try:
            self.cli("--filter","good",code=0)
            self.cli("--filter","fresh",code=2)
            subprocess.run([BIN,"list"],cwd=self.root,capture_output=True,check=True)
        finally:
            os.environ["PATH"]=old

    def test_invalid_diagnostics(self):
        for args in [["--source-bytes","20"],["--compare","good"],["--diagnostics","source"],
                     ["--diagnostics","source","--coverage","--source-bytes","1"]]:
            self.cli(*args,code=2)
        self.assertFalse((self.root/"count").exists())

    def test_static_case_only(self):
        self.write("tests/cases.php",r"""<?php
function rows(): array { return [[1]]; }
#[Ptest\Test, Ptest\CasesFrom('rows')] function dynamic_case(int $v) { \Ptest\assert_eq(1,$v); }
#[Ptest\Test, Ptest\Cases([[1],[2]])] function fixed_case(int $v) { \Ptest\assert_eq(2,$v); }
""")
        args=["--coverage","--diagnostics","source","--filter","bad","--compare"]
        for invalid in ["fixed_case", "dynamic_case", "dynamic_case[0]"]:
            self.cli(*args,invalid,code=2)
        rows=self.cli(*args,"fixed_case[1]")
        self.assertEqual(rows[0]["diagnostics"]["compare"]["status"],"passed")

    def test_comparison_while_running(self):
        self.write("tests/slow.php",r"""<?php
#[Ptest\Test] function slow() {
    file_put_contents("count","+",FILE_APPEND);
    $pipe=fopen("gate","r");fgets($pipe);
    \Ptest\assert_true(true);
}
""")
        self.write("tests/trigger.php",r"""<?php
#[Ptest\Test] function trigger() {
    \Ptest\cleanup(function(){file_put_contents("gate","go\n");});
    \Ptest\assert_true(false);
}
""")
        os.mkfifo(self.root/"gate")
        rows=self.cli("tests/slow.php","tests/trigger.php","--workers","2","--coverage",
                      "--diagnostics","source","--compare","slow")
        self.assertEqual((self.root/"count").read_text(),"+")
        self.assertEqual(rows[0]["id"],"slow")
        self.assertEqual(rows[1]["diagnostics"]["compare"]["status"],"passed")

    def test_unselected_browser_comparison(self):
        self.browser()
        args = ["--coverage", "--diagnostics", "source", "--compare", "fresh"]
        rows = self.cli("tests/main.php", *args)
        self.assertEqual(rows[-1]["total"], 4)
        failures = [row for row in rows if row.get("status") == "failed"]
        self.assertEqual(len(failures), 2)
        for row in failures:
            self.assertEqual(row["diagnostics"]["compare"], {"id":"fresh","status":"passed"})
        self.assertEqual(len((self.root / "pids").read_text().splitlines()), 1)
        self.assertEqual(self.cli("--affected", "--filter", "fresh", code=0)[-1]["passed"], 1)

    def test_imported_callers(self):
        self.write("src/imports.php",r"""<?php
namespace Billing;
function unrelated() { return [total(...), Price::calc(...)]; }
class Price {
    static function calc($x) {
        if ($x) {
            return 1;
        }
        return 0;
    }
}
function total($x) {
    if ($x) {
        return 2;
    }
    return 0;
}
namespace Shop;
use Billing as B;
use Billing\Price as P;
use function Billing\total as sum;
function named($x) { return P::calc($x); }
function imported($x) { return sum($x); }
function method($x) { return B\Price::calc($x); }
function amount($x) { return B\total($x); }
""")
        self.write("tests/imports.php",r"""<?php
require_once 'src/imports.php';
function invoice($x) {
    Billing\unrelated();
    return Shop\named($x)+Shop\imported($x)+Shop\method($x)+Shop\amount($x);
}
#[Ptest\Test] function unpaid() { \Ptest\assert_eq(0,invoice(true)); }
#[Ptest\Test] function paid() { \Ptest\assert_eq(0,invoice(false)); }
""")
        rows=self.cli("--coverage","--diagnostics","source","--filter","unpaid","--compare","paid")
        names=[f["name"] for f in rows[0]["diagnostics"]["functions"]]
        self.assertEqual(names,[r"Billing\Price::calc",r"Billing\total",r"Shop\named",
                                r"Shop\imported",r"Shop\method",r"Shop\amount",r"Billing\unrelated"])

    def test_class_constant_expression(self):
        self.write("src/a.php",r"""<?php
class B { const BASE=10; }
class A {
    const BASE=3;
    const TAX=A::BASE << 2;
    const OTHER=B::BASE;
    static function cost() { return self::TAX; }
    static function other() { return self::OTHER; }
}
""")
        self.write("tests/a.php",r"""<?php
#[Ptest\Test] function costs() {
    require 'src/a.php';
    \Ptest\assert_eq(0,A::cost()+A::other());
}
""")
        d=self.cli("--coverage","--diagnostics","source","--filter","costs")[0]["diagnostics"]
        self.assertEqual({f["name"]:f.get("constants",[]) for f in d["functions"]},
                         {"A::cost":["const TAX=A::BASE << 2;"],"A::other":[]})

    def test_namespaced_constants(self):
        self.write("src/price.php", r"""<?php
namespace Shop\Shop;
class Price { public const OTHER = 7; }
namespace Shop;
use Shop\Price as LocalPrice;
use Shop\Shop\Price as OtherPrice;
class Price {
    private const TAX = 5, TEXT = 'synthetic', FEE = 2, EXTRA = 10;
    PRIVATE CONST MASK = self::BASE << 4;
    private const BASE = 1;
    private const BOTH = self::MASK | SELF::BASE;
    private const A = self::B;
    private const B = self::A;
    private const OTHER = 9;
    private const FLOAT_VALUE = 1e3;
    public static function cost() {
        return namespace\Price::TAX + LocalPrice::FEE + self::FLOAT_VALUE
            + Shop\Price::OTHER + OtherPrice::OTHER + SELF::MASK + self::BOTH;
    }
}
""")
        self.write("tests/cost.php", r"""<?php
#[Ptest\Test] function cost() {
    require_once 'src/price.php';
    \Ptest\assert_eq(0,Shop\Price::cost());
}
""")
        d=self.cli("--coverage","--diagnostics","source","--filter","cost")[0]["diagnostics"]
        self.assertCountEqual(d["functions"][0]["constants"],["private const TAX = 5;","private const FEE = 2;",
                                                              "PRIVATE CONST MASK = self::BASE << 4;",
                                                              "private const BOTH = self::MASK | SELF::BASE;"])

    def browser(self):
        self.write("ptest.toml", self.config + "[browser]\n")
        self.write("public/index.php", """<?php
require_once dirname(__DIR__).'/src/lib.php';
file_put_contents(dirname(__DIR__).'/pids',getmypid()."\\n",FILE_APPEND);
echo '<b id="id">'.getenv("PTEST_BROWSER_ID").'</b>';
echo '<i id="pid">'.getmypid().'</i>';
echo '<div id="price">'.top(false).'</div>';
?>
<label>Product<select><option value="bag">Bag</option></select></label>
<label>Quantity<input></label>
<button onclick="fetch('/total.php?q=hidden').then(r=>r.text()).then(s=>price.innerText=s)">Estimate</button>
<span id="old"></span><script>
old.innerText = document.cookie || localStorage.old || 'empty';
document.cookie='old=1'; localStorage.old='yes';
</script>
<iframe src="/frame.php"></iframe><img src="/a.svg">
""")
        self.write("public/a.svg", "<svg/>")
        self.write("public/frame.php", "<?php require_once dirname(__DIR__).'/src/lib.php'; echo extra();")
        self.write("public/total.php", "<?php require_once dirname(__DIR__).'/src/lib.php'; echo top(true);")
        self.write("tests/Browser/page.php", r"""<?php
use Ptest\Test;
#[Test] function checkout() {
    $p=\Ptest\browser();
    \Ptest\assert_same($p,\Ptest\browser());
    $p->visit('/');
    $p->expectText('#id',getenv('PTEST_BROWSER_ID'));
    $p->select('Product','bag');
    $p->fill('Quantity','2');
    $p->click('Estimate');
    $p->expectPath('/');
    $p->expectText('#price',getenv('PRICE') ?: '25');
}
#[Test] function fresh() {
    $p=\Ptest\browser();
    $p->visit('/');
    $p->expectText('#old','empty');
}
""")

    def test_scoped_actions(self):
        self.browser()
        self.write("public/orders.html", """<div><a href="/wrong?synthetic-query">Edit</a></div>
<div data-testid="order-42"><a href="/edit.html">Edit</a></div>""")
        self.write("public/edit.html", """<label>Memo<input onblur="result.textContent=this.value"></label>
<select aria-label="Size" onchange="result.textContent=this.value"><option>S<option>L</select>
<input aria-label="Notify" type="checkbox" onchange="result.textContent=this.checked">
<input aria-label="Radio" type="radio" onchange="result.textContent='radio'">
<button onclick="document.querySelector('input').outerHTML='<input oninput=result.textContent=this.value>'">Replace</button>
<output id="result">fresh</output>""")
        self.write("tests/Browser/orders.php", r"""<?php
#[Ptest\Test] function orders() {
    $p=\Ptest\browser();
    $p->visit('/orders.html', timeoutMs: 3000);
    try {
        $p->getByRole('link','Edit')->click();
        throw new LogicException('ambiguous click succeeded');
    } catch (RuntimeException $e) {
        \Ptest\assert_true(str_contains($e->getMessage(),'Edit'));
        \Ptest\assert_true(str_contains($e->getMessage(),'2'));
        \Ptest\assert_true(!str_contains($e->getMessage(),'synthetic-query'));
    }
    $p->expectPath('/orders.html');
    $p->getByTestId('order-42')->getByRole('link','Edit')->click();
    $p->expectPath('/edit.html');
    $p->back();
    $p->expectPath('/orders.html');
    $p->forward();
    $memo=$p->getByLabel('Memo');
    $memo->fill('first');
    $memo->press('Tab');
    $p->expectText('#result','first');
    $p->locator('select')->select('L');
    $p->expectText('#result','L');
    $notify=$p->getByLabel('Notify');
    $notify->check();
    $p->expectText('#result','true');
    $notify->uncheck();
    $p->expectText('#result','false');
    $p->getByLabel('Radio')->check();
    $p->expectText('#result','radio');
    $p->getByText('Replace')->click();
    $memo->fill('second');
    $p->expectText('#result','second');
    $p->reload();
    $p->expectText('#result','fresh');
    $GLOBALS['previous']=$memo;
}
#[Ptest\Test] function stale() {
    \Ptest\browser()->visit('/edit.html');
    $memo=$GLOBALS['previous'];
    try { $memo->fill('late'); }
    catch (LogicException) { \Ptest\assert_true(true); }
}
""")
        self.cli("tests/Browser/orders.php", code=0)

    def test_browser_conditions(self):
        self.browser()
        self.write("public/state.html", """<input type=checkbox checked><input type=checkbox disabled>
<div hidden></div><select><option value="bag">Bag</option></select>
<button onclick="setTimeout(()=>this.insertAdjacentHTML('afterend','<output data-rev=1>4886</output>'),150)">Start</button>
<button onclick="let el=document.querySelector('output'); el.remove(); setTimeout(()=>this.insertAdjacentHTML('afterend','<output data-rev=2>4886</output>'),150)">Again</button>
<button onclick="setTimeout(()=>document.querySelector('output').dataset.rev=3,150)">Recalculate</button>
<button onclick="document.querySelector('output').dataset.rev=4">Fast</button>""")
        self.write("tests/Browser/state.php", r"""<?php
#[Ptest\Test] function changes() {
    $p=\Ptest\browser(); $p->visit('/state.html');
    $r=$p->getByRole('status');
    $r->assertHidden();
    $r->assertCount(0);
    $p->click('Start');
    $r->expectVisible();
    $r->waitForText('4886');
    $before=$r->attribute('data-rev');
    \Ptest\assert_same('1',$before);
    $p->click('Again');
    $r->waitForAttributeChange('data-rev',$before);
    $r->assertAttribute('data-rev','2');
    $before=$r->attribute('data-rev');
    $p->click('Recalculate');
    $r->waitForAttributeChange('data-rev',$before);
    $r->assertAttribute('data-rev','3');
    $r->assertText('4886');
    $p->click('Fast');
    $r->waitForAttributeChange('data-rev','3');
    $r->assertText('4886');
    $r->waitForTextChange('old');
    \Ptest\assert_same('4886',$r->text());
    \Ptest\assert_same(null,$r->attribute('unknown'));
}
#[Ptest\Test] function conditions() {
    $p=\Ptest\browser(); $p->visit('/state.html');
    $p->locator('select')->waitForValueChange('old');
    \Ptest\assert_same('bag',$p->locator('select')->value());
    \Ptest\assert_same(2,$p->locator('input')->count());
    foreach (['expect','assert','waitFor'] as $mode) {
        $p->{$mode.'Path'}('/state.html');
        $p->locator('input')->{$mode.'Count'}(2);
        $p->locator('div')->{$mode.'Hidden'}();
        $p->locator('input:checked')->{$mode.'Visible'}();
        $p->locator('input:checked')->{$mode.'Checked'}();
        $p->locator('input:checked')->{$mode.'Enabled'}();
        $p->locator('input:disabled')->{$mode.'Disabled'}();
        $p->locator('input:disabled')->{$mode.'Unchecked'}();
        $p->locator('select')->{$mode.'Value'}('bag');
        $p->locator('input:checked')->{$mode.'Attribute'}('type','checkbox');
        $p->getByText('Again')->{$mode.'Text'}('Again');
        $p->getByText('Again')->{$mode.'TextContains'}('gai');
    }
}
#[Ptest\Test] function only_wait() {
    $p=\Ptest\browser(); $p->visit('/state.html');
    $p->click('Start');
    $p->locator('output')->text(timeoutMs:2000);
    $p->locator('output')->waitForVisible();
}
#[Ptest\Test] function wrong_total() {
    $p=\Ptest\browser(); $p->visit('/state.html'); $p->click('Start');
    $r=$p->locator('output'); $r->waitForVisible();
    $start=hrtime(true);
    try { $r->assertText('wrong'); }
    finally { file_put_contents('elapsed',(hrtime(true)-$start)/1e6); }
}
""")
        rows = self.cli("tests/Browser/state.php")
        self.assertEqual(rows[-1]["passed"], 2, rows)
        self.assertEqual(rows[2]["failures"][0]["kind"], "no_assertion")
        failure = rows[3]["failures"][0]
        self.assertEqual((failure["kind"],failure["actual"]), ("assertion",'"4886"'))
        elapsed=float((self.root/"elapsed").read_text())
        print("assertText ms:",elapsed)
        self.assertLess(elapsed,5000)

    def test_empty_text(self):
        self.browser()
        self.write("public/empty.html","<p></p>")
        self.write("tests/Browser/empty.php",r"""<?php
#[Ptest\Test] function empty_text() {
    $p=\Ptest\browser(); $p->visit('/empty.html');
    $e=$p->locator('p');
    $e->assertHidden();
    $e->assertText('');
    \Ptest\assert_same('',$e->text());
    $e->expectText('');
}
""")
        self.cli("tests/Browser/empty.php",code=0)

    def test_visible_overflow_text(self):
        self.browser()
        self.write("public/overflow.html", """<div style="height:0;overflow:visible">new</div>
<div style="width:0;overflow:visible;margin-top:40px"><span>next</span></div>""")
        self.write("tests/Browser/overflow.php",r"""<?php
#[Ptest\Test] function visible_overflow() {
    $p=\Ptest\browser(); $p->visit('/overflow.html');
    $e=$p->locator('div:first-child');
    $e->assertText('new');
    $e->waitForTextChange('old',timeoutMs:500);
    \Ptest\assert_same('new',$e->text());
    $p->locator('div:last-child')->expectTextContains('next',timeoutMs:500);
}
""")
        self.cli("tests/Browser/overflow.php",code=0)

    def test_overflow_text_without_a_child_box(self):
        self.browser()
        self.write("public/contents.html", """<div style="height:0;overflow:visible"><span style="display:contents">new</span></div>
<p style="height:0;overflow:visible;white-space:pre">   </p>""")
        self.write("tests/Browser/contents.php",r"""<?php
#[Ptest\Test] function contents_text() {
    $p=\Ptest\browser(); $p->visit('/contents.html');
    $e=$p->locator('div');
    $e->assertText('new');
    $e->waitForTextChange('old',timeoutMs:500);
    \Ptest\assert_same('new',$e->text(timeoutMs:500));
}
#[Ptest\Test] function preserved_spaces() {
    $p=\Ptest\browser(); $p->visit('/contents.html');
    $e=$p->locator('p');
    $e->assertText('   ');
    \Ptest\assert_same('   ',$e->text(timeoutMs:500));
}
""")
        self.cli("tests/Browser/contents.php",code=0)

    def test_text_uses_the_selected_elements_inner_text(self):
        self.browser()
        self.write("public/status.html", """<div>old<span style="opacity:0">new</span></div>
<p style="height:0;overflow:visible">old<span style="opacity:0">new</span></p>
<button onclick="document.querySelector('div span').style.opacity=1">Show</button>""")
        self.write("tests/Browser/status.php",r"""<?php
#[Ptest\Test] function status_text() {
    $p=\Ptest\browser(); $p->visit('/status.html');
    foreach (['div','p'] as $selector) {
        $parent=$p->locator($selector);
        $parent->assertText('oldnew');
        $parent->assertTextContains('new');
        $child=$parent->locator('span');
        \Ptest\assert_throws(RuntimeException::class,fn()=>$child->text(timeoutMs:100));
    }
    $p->click('Show');
    $p->locator('div span')->expectText('new',timeoutMs:500);
}
""")
        self.cli("tests/Browser/status.php",code=0)

    def test_transparent_overflow_text(self):
        self.browser()
        self.write("public/transparent-overflow.html", """<p style="height:0;overflow:visible"><span style="opacity:0">new</span></p>
<div style="height:0;overflow:visible;white-space:pre">   <span style="opacity:0"><b>new</b></span></div>""")
        self.write("tests/Browser/transparent-overflow.php",r"""<?php
#[Ptest\Test] function transparent_child() {
    $p=\Ptest\browser(); $p->visit('/transparent-overflow.html');
    $p->locator('p')->assertText('new');
}
#[Ptest\Test] function transparent_descendant_with_spaces() {
    $p=\Ptest\browser(); $p->visit('/transparent-overflow.html');
    $p->locator('div')->expectTextContains('new',timeoutMs:100);
}
""")
        rows=self.cli("tests/Browser/transparent-overflow.php")
        self.assertEqual(rows[-1]["failed"],2)
        for row in rows[:2]:
            failure=row["failures"][0]
            self.assertEqual((failure["kind"],failure["actual"]),("assertion","null"))

    def test_zero_area_text(self):
        self.browser()
        self.write("public/zero.html", """<p style="transform:scale(0)">new</p>
<div style="height:0;overflow:hidden">new</div>""")
        self.write("tests/Browser/zero.php",r"""<?php
#[Ptest\Test] function scaled_text() {
    $p=\Ptest\browser(); $p->visit('/zero.html');
    $p->locator('p')->assertText('new');
}
#[Ptest\Test] function clipped_text() {
    $p=\Ptest\browser(); $p->visit('/zero.html');
    $p->locator('div')->expectTextContains('new',timeoutMs:100);
}
""")
        rows=self.cli("tests/Browser/zero.php")
        self.assertEqual(rows[-1]["failed"],2)
        for row in rows[:2]:
            failure=row["failures"][0]
            self.assertEqual((failure["kind"],failure["actual"]),("assertion","null"))

    def test_transparent_parent(self):
        self.browser()
        self.write("public/transparent.html","""<div style="opacity:0"><p>new</p></div>
<button onclick="document.querySelector('div').style.opacity=1">Show</button>""")
        self.write("tests/Browser/transparent.php",r"""<?php
#[Ptest\Test] function transparent_parent() {
    $p=\Ptest\browser(); $p->visit('/transparent.html');
    $e=$p->locator('p');
    $e->assertVisible();
    \Ptest\assert_throws(RuntimeException::class,fn()=>$e->text(timeoutMs:100));
    \Ptest\assert_throws(RuntimeException::class,fn()=>$e->waitForTextChange('old',timeoutMs:100));
    $p->click('Show');
    $e->waitForTextChange('old');
    $e->assertText('new');
}
""")
        self.cli("tests/Browser/transparent.php",code=0)

    def test_hidden_text(self):
        self.browser()
        self.write("public/hidden.html","""<output id="x">old</output>
<button onclick="x.hidden=true;x.textContent='new'">Hide</button>
<button onclick="x.hidden=false">Show</button>""")
        self.write("tests/Browser/hidden.php",r"""<?php
function hidden_result() {
    $p=\Ptest\browser(); $p->visit('/hidden.html'); $p->click('Hide');
    return $p->locator('output');
}
#[Ptest\Test] function read_hidden() {
    $e=hidden_result();
    \Ptest\assert_throws(RuntimeException::class,fn()=>$e->text(timeoutMs:100));
    \Ptest\assert_throws(RuntimeException::class,fn()=>$e->waitForTextChange('old',timeoutMs:100));
    \Ptest\browser()->click('Show');
    $e->waitForTextChange('old');
    \Ptest\assert_same('new',$e->text());
    $e->assertText('new');
}
#[Ptest\Test] function assert_hidden() { hidden_result()->assertText('new'); }
#[Ptest\Test] function expect_hidden() { hidden_result()->expectTextContains('new',timeoutMs:100); }
#[Ptest\Test] function assert_missing() {
    \Ptest\browser()->locator('output')->assertText('new');
}
""")
        rows=self.cli("tests/Browser/hidden.php")
        self.assertEqual(rows[0]["status"],"passed",rows[0])
        for row in rows[1:4]:
            failure=row["failures"][0]
            self.assertEqual(failure["kind"],"assertion")
            self.assertEqual(failure["actual"],"null")
        self.assertNotEqual(rows[1]["failures"][0]["message"],rows[3]["failures"][0]["message"])

    def test_text_during_transition(self):
        self.browser()
        self.write("public/transition.html", """<output>old</output>
<button onclick="const old=document.querySelector('output');
    old.insertAdjacentHTML('afterend','<output>new</output>');
    setTimeout(()=>old.remove(),300)">Update</button>""")
        self.write("tests/Browser/transition.php",r"""<?php
#[Ptest\Test] function transition() {
    $p=\Ptest\browser(); $p->visit('/transition.html');
    $p->click('Update');
    $p->expectText('output','new');
    $p->locator('output')->assertCount(1);
    $p->click('Update');
    $p->locator('output')->waitForText('new');
    $p->locator('output')->assertCount(1);
    $p->click('Update');
    $p->locator('output')->waitForTextChange('old');
    $p->locator('output')->assertCount(1);
    \Ptest\assert_throws(RuntimeException::class,
        fn()=>$p->locator('button,output')->waitForVisible(timeoutMs:100));
}
""")
        self.cli("tests/Browser/transition.php",code=0)

    def test_browser_mismatches(self):
        self.browser()
        self.write("public/state.html", """<input value="" data-key="null" type="checkbox"><b></b><b></b>
<button onclick="document.querySelector('input').remove()">Remove</button>""")
        cases = [
            ("$e->assertAttribute('missing','x')", "null", "missing"),
            ("$p->click('Remove'); $e->assertAttribute('missing','x')", "null", "missing"),
            ("$e->assertAttribute('data-key','x')", '"null"', "data-key"),
            ("$e->assertValue('x')", '""', "input"),
            ("$e->assertChecked()", "false", "input"),
            ("$e->assertDisabled()", "false", "input"),
            ("$e->assertHidden()", '"visible"', "input"),
            ("$none->assertUnchecked()", "null", "absent"),
            ("$none->assertEnabled()", "null", "absent"),
            ("$none->assertDisabled()", "null", "absent"),
            ("$none->assertVisible()", "null", "absent"),
            ("$none->assertAttribute('k','')", "null", "absent"),
            ("$none->expectTextContains('x',timeoutMs:50)", "null", "absent"),
            ("$p->locator('b')->assertCount(3)", "2", "assertCount"),
            ("$p->locator('b')->assertText('')", "2", "assertText"),
            ("$p->expectText('b','',timeoutMs:100)", "2", "expectText"),
            ("$p->assertPath('/other')", '"/state.html"', "assertPath"),
        ]
        tests = """<?php
#[Ptest\\Test] function mismatch_N() {
    $p=\\Ptest\\browser(); $p->visit('/state.html');
    $e=$p->locator('input'); $none=$p->locator('absent');
    ACTION;
}
"""
        self.write("tests/Browser/errors.php", "<?php\n" + "".join(
            tests[5:].replace("_N",f"_{i}").replace("ACTION",action)
            for i,(action,_,_) in enumerate(cases)))
        rows = self.cli("tests/Browser/errors.php")
        for i, (action,actual,target) in enumerate(cases):
            with self.subTest(action=action):
                failure = rows[i]["failures"][0]
                self.assertEqual(failure["kind"], "assertion", failure)
                self.assertIn("expected", failure)
                self.assertEqual(failure["actual"], actual)
                self.assertIn(target, failure["message"])
        self.assertNotEqual(rows[0]["failures"][0]["message"],rows[1]["failures"][0]["message"])

    def test_browser_deadlines(self):
        self.browser()
        self.write("ptest.toml", self.config+"timeout=2\n[browser]\n")
        self.write("tests/Browser/limits.php",r"""<?php
#[Ptest\Test] function limits() {
    $p=\Ptest\browser(); $p->visit('/');
    $e=$p->locator('#absent');
    foreach (['text','click','waitForVisible'] as $op) {
        try { $e->$op(timeoutMs:40); throw new LogicException('succeeded'); }
        catch (RuntimeException $error) {
            \Ptest\assert_true(str_contains($error->getMessage(),$op));
            \Ptest\assert_true(str_contains($error->getMessage(),'#absent'));
        }
    }
    try { $e->text(timeoutMs:0); throw new LogicException('zero accepted'); }
    catch (InvalidArgumentException) { \Ptest\assert_true(true); }
}
#[Ptest\Test] function overall() {
    \Ptest\browser()->locator('#absent')->waitForVisible(timeoutMs:10000);
}
""")
        rows = self.cli("tests/Browser/limits.php")
        self.assertEqual(rows[0]["status"], "passed", rows)
        self.assertEqual(rows[1]["failures"][0]["kind"], "timeout")

    def status_site(self):
        self.browser()
        self.write("src/orders.php", "<?php function saveOrder() { return 422; }")
        self.write("public/orders.php", r"""<?php
require dirname(__DIR__).'/src/orders.php';
if (isset($_GET['gate'])) {
    $f=fopen(dirname(__DIR__).'/gate','r'); fgets($f); fclose($f);
}
if (($_SERVER['HTTP_X_ACTION'] ?? '') === 'synthetic-save') {
    file_put_contents(dirname(__DIR__).'/saves','+',FILE_APPEND);
    http_response_code(saveOrder());
} else {
    http_response_code(201);
}
echo 'synthetic-response';
""")
        self.write("public/status.html", """<script>
function send(action, query='', signal) {
    return fetch('/orders.php?synthetic-query'+query,{method:'POST',signal,
        headers:{'X-Action':action,'X-Mode':'exact'},body:'synthetic-body'});
}
let controller=new AbortController();
</script>
<button onclick="send('synthetic-save').then(()=>setTimeout(()=>msg.textContent='done',150))">Save</button>
<button onclick="send('poll').then(()=>msg.textContent='polled')">Poll</button>
<button onclick="fetch('/orders.php')">Refresh</button>
<button onclick="send('poll','&gate',controller.signal).catch(()=>msg.textContent='cancelled')">Pending</button>
<button onclick="controller.abort()">Abort</button>
<button onclick="Promise.all([send('poll'),send('synthetic-save')]).then(()=>{
    msg.dataset.received='both'; setTimeout(()=>msg.textContent='settled',700);
})">Both</button>
<output id="msg"></output>""")
        os.mkfifo(self.root/"gate")

    def test_http_status(self):
        self.status_site()
        self.write("tests/Browser/status.php", r"""<?php
#[Ptest\Test] function status() {
    $p=\Ptest\browser(); $p->visit('/status.html');
    $p->expectHttpStatus('POST','/orders.php',201,fn()=>$p->click('Save'),
        headers:['x-ACTION'=>'synthetic-save','x-mode'=>'exact']);
}
""")
        row=self.cli("tests/Browser/status.php","--coverage","--diagnostics","source")[0]
        self.assertEqual((self.root/"saves").read_text(),"+")
        failure=row["failures"][0]
        self.assertEqual((failure["kind"],failure["expected"],failure["actual"]),("assertion","201","422"))
        self.assertIn("/orders.php",failure["message"])
        d=row["diagnostics"]
        self.assertEqual(d["browser"]["step"],"expectHttpStatus")
        self.assertIn(["POST","/orders.php",422],d["browser"]["network"])
        self.assertIn("saveOrder",[f["name"] for f in d["functions"]])
        for secret in ["synthetic-", "x-action", "x-mode"]:
            self.assertNotIn(secret,str(row).lower())

    def test_failure_network(self):
        self.browser()
        class External(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path == "/offline":
                    self.close_connection=True
                    return
                self.send_response(500)
                self.send_header("Access-Control-Allow-Origin","*")
                self.end_headers()
            def log_message(self,*args):
                pass
        server=http.server.HTTPServer(("127.0.0.1",0),External)
        self.addCleanup(server.server_close)
        threading.Thread(target=server.serve_forever,daemon=True).start()
        self.addCleanup(server.shutdown)
        origin=f"http://127.0.0.1:{server.server_port}"
        self.write("ptest.toml",self.config+f'[browser]\nallow_origins=["{origin}"]')
        self.write("public/reject.php","<?php http_response_code(422); echo 'synthetic-body';")
        self.write("public/errors.html","""<output id="result">pending</output><script>
(async()=>{
  for(let i=0;i<2;i++) await fetch('/reject.php?synthetic-query='+i,{method:'POST'});
  if(location.search){
    await fetch('ORIGIN/server?synthetic-query');
    await fetch('ORIGIN/offline').catch(()=>{});
  }
  result.textContent='done';
})();
</script>""".replace("ORIGIN",origin))
        self.write("tests/Browser/network.php",r"""<?php
function load_errors($query) {
    $p=\Ptest\browser(); $p->visit('/errors.html'.$query);
    $p->expectText('output','done');
}
#[Ptest\Test] function mixed_errors() { load_errors('?all'); \Ptest\fail('mixed'.' failure'); }
#[Ptest\Test] function client_errors() { load_errors(''); \Ptest\fail('client'.' failure'); }
#[Ptest\Test] function allowed_errors() { load_errors('?all'); }
""")
        path="tests/Browser/network.php"
        p=subprocess.run([BIN,"run",path],cwd=self.root,capture_output=True,text=True,timeout=40)
        self.assertEqual(p.returncode,1,p.stdout+p.stderr)
        # Split on the test's own messages, which aren't contiguous in the source excerpt.
        before,client=p.stdout.split("client failure")
        prefix,mixed=before.split("mixed failure")
        self.assertNotIn("/reject.php",prefix)
        self.assertNotIn("/server",prefix)
        for part in (mixed,client):
            self.assertEqual(part.count("/reject.php"),1,part)
            reject=next(line for line in part.splitlines() if "/reject.php" in line)
            self.assertIn("POST",reject)
            self.assertRegex(reject,r"\b422\b")
            self.assertRegex(reject,r"(?<!\d)2(?!\d)")
        self.assertEqual(mixed.count("/server"),1,mixed)
        server_line=next(line for line in mixed.splitlines() if "/server" in line)
        self.assertIn("GET",server_line)
        self.assertRegex(server_line,r"\b500\b")
        self.assertLess(mixed.index("/reject.php"),mixed.index("/server"))
        self.assertNotIn("/server",client)
        self.assertNotIn("synthetic-",p.stdout)
        for flags in ([],["--coverage"]):
            rows=self.cli(path,*flags)
            self.assertEqual(rows[-1]["passed"],1)
            for row in rows:
                self.assertFalse({"diagnostics","snapshot","network"} & row.keys())
            self.assertNotIn("/reject.php",json.dumps(rows))
        rows=self.cli(path,"--coverage","--diagnostics","source")
        network=rows[0]["diagnostics"]["browser"]["network"]
        self.assertEqual(network[1:4],[["POST","/reject.php",422]]*2+[["GET","/server",500]])
        self.assertIn(["GET","/offline",None],network)

    def test_http_selection(self):
        self.status_site()
        class External(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                self.send_response(409)
                self.send_header("Access-Control-Allow-Origin","*")
                self.end_headers()
            def log_message(self,*args):
                pass
        server=http.server.HTTPServer(("127.0.0.1",0),External)
        self.addCleanup(server.server_close)
        threading.Thread(target=server.serve_forever,daemon=True).start()
        self.addCleanup(server.shutdown)
        origin=f"http://127.0.0.1:{server.server_port}"
        self.write("ptest.toml", self.config+f'[browser]\nallow_origins=["{origin}"]\n')
        with (self.root/"public/status.html").open("a") as f:
            f.write("""<button onclick="fetch('ORIGIN/orders.php',{method:'POST'}).then(r=>msg.textContent=r.status)">External</button>
<button onclick="let interval=setInterval(()=>send('poll').then(()=>msg.textContent='tick'),80);
    window.stopPoll=()=>clearInterval(interval)">Start</button>
<button onclick="stopPoll()">Stop</button>""".replace("ORIGIN",origin))
        self.write("tests/Browser/selection.php",r"""<?php
#[Ptest\Test] function selection() {
    $p=\Ptest\browser(); $p->visit('/status.html');
    $r=$p->getByRole('status');
    $p->click('Pending');
    $gate=fopen('gate','w');
    $p->expectHttpStatus('POST','/orders.php',422,function() use($p,$gate,$r) {
        fwrite($gate,"go\n"); fclose($gate);
        $p->click('External'); $r->waitForText('409');
        $p->click('Save');
    });
    $r->expectText('done');
    $p->expectHttpStatus('POST','/orders.php',422,function() use($p,$r) {
        $p->click('Start'); $r->waitForText('tick');
        $p->click('Save'); $p->click('Stop');
    },headers:['X-Action'=>'synthetic-save']);
    $p->expectHttpStatus('POST','/orders.php',201,fn()=>$p->click('Poll'));
}
""")
        self.cli("tests/Browser/selection.php","--coverage",code=0)
        self.assertEqual((self.root/"saves").read_text(),"++")

    def test_http_cookie_condition(self):
        self.status_site()
        self.write("tests/Browser/cookie.php",r"""<?php
#[Ptest\Test] function cookie_condition() {
    $p=\Ptest\browser(); $p->visit('/'); $p->visit('/status.html');
    $p->expectHttpStatus('POST','/orders.php',201,fn()=>$p->click('Poll'),
        headers:['Cookie'=>'old=1'],timeoutMs:1000);
}
""")
        self.cli("tests/Browser/cookie.php",code=0)

    def test_http_failures(self):
        self.status_site()
        self.write("tests/Browser/monitor.php",r"""<?php
function site() {
    $p=\Ptest\browser(); $p->visit('/status.html'); return $p;
}
#[Ptest\Test] function absent() {
    $p=site();
    $p->expectHttpStatus('POST','/orders.php',201,fn()=>$p->click('Refresh'),timeoutMs:300);
}
#[Ptest\Test] function excluded() {
    $p=site();
    $p->expectHttpStatus('POST','/orders.php',201,fn()=>$p->click('Both'),
        headers:['X-Action'=>'synthetic-save','X-Mode'=>'EXACT'],timeoutMs:500);
}
#[Ptest\Test] function ambiguous() {
    $p=site();
    try {
        $p->expectHttpStatus('POST','/orders.php',201,function() use($p) {
            $p->click('Both'); $p->locator('output')->waitForAttribute('data-received','both');
        });
    } finally {
        $p->expectHttpStatus('POST','/orders.php',201,fn()=>$p->click('Poll'));
        file_put_contents('reused','yes');
    }
}
#[Ptest\Test] function aborted() {
    $p=site();
    $p->expectHttpStatus('POST','/orders.php',201,function() use($p) {
        $p->click('Pending'); $gate=fopen('gate','w');
        $p->click('Abort'); $p->locator('output')->waitForText('cancelled');
        fwrite($gate,"go\n"); fclose($gate);
    });
}
#[Ptest\Test] function pending() {
    $p=site();
    try {
        $p->expectHttpStatus('POST','/orders.php',201,function() use($p,&$gate) {
            $p->click('Pending'); $gate=fopen('gate','w');
        },timeoutMs:500);
    } finally { fwrite($gate,"go\n"); fclose($gate); }
}
#[Ptest\Test] function late_trigger() {
    $p=site();
    $p->expectHttpStatus('POST','/orders.php',422,function() use($p) {
        $p->click('Save'); $p->locator('output')->waitForText('done');
        file_put_contents('finished','yes');
    },timeoutMs:100);
}
#[Ptest\Test] function late_multiple() {
    $p=site();
    $p->expectHttpStatus('POST','/orders.php',422,function() use($p) {
        $p->click('Both'); $p->locator('output')->waitForText('settled');
    },timeoutMs:500);
}
#[Ptest\Test] function failing_trigger() {
    $p=site();
    $p->expectHttpStatus('POST','/orders.php',201,fn()=>$p->click('Missing',timeoutMs:100),timeoutMs:5);
}
#[Ptest\Test] function invalid_order() {
    $p=site();
    $p->expectHttpStatus('POST','/orders.php',201,fn()=>throw new RuntimeException('invalid order'));
}
""")
        rows=self.cli("tests/Browser/monitor.php","--coverage","--diagnostics","source")
        messages={}
        for row in (r for r in rows if r["type"]=="test"):
            with self.subTest(test=row["id"]):
                failure=row["failures"][0]
                trigger_error=row["id"] in ("failing_trigger","invalid_order")
                self.assertEqual(failure["kind"],"exception" if trigger_error else "assertion",failure)
                if not trigger_error:
                    messages[row["id"]]=failure["message"]
                    self.assertIn("/orders.php",failure["message"])
                self.assertNotIn("expected",failure)
                self.assertNotIn("actual",failure)
                self.assertNotIn("synthetic-",str(row))
                self.assertNotIn("x-action",str(row).lower())
                if row["id"]=="invalid_order":
                    self.assertIn("invalid order",failure["message"])
                step="click" if row["id"]=="failing_trigger" else "expectHttpStatus"
                self.assertEqual(row["diagnostics"]["browser"]["step"],step)
        distinct=("absent","excluded","ambiguous","aborted","pending")
        for first,second in itertools.combinations(distinct,2):
            self.assertNotEqual(messages[first],messages[second],(first,second))
        for late in ("late_trigger","late_multiple"):
            for other in distinct:
                self.assertNotEqual(messages[late],messages[other],(late,other))
        self.assertRegex(messages["excluded"],r"\b2\b")
        for marker in ["reused","finished"]:
            self.assertEqual((self.root/marker).read_text(),"yes")

    def test_snapshot_rendered_text(self):
        self.browser()
        self.write("public/render.php", """<body><span style="-webkit-text-security:disc">sample</span><div style="display:contents">合計100円</div>
<div style="-webkit-text-security:disc"><span>synthetic-inherited</span>
<textarea style="-webkit-text-security:inherit">synthetic-area</textarea></div>
<input aria-label="Masked" style="-webkit-text-security:disc" value="synthetic-field">
<div style="opacity:0"><span>synthetic-transparent</span></div>
<div hidden>synthetic-hidden</div><a href="/cart?q=synthetic-query">Cart</a>
<label>Passphrase<input type="password" value="synthetic-password"></label>
<input aria-label="Account" value="displayed-account"></body>""")
        self.write("tests/Browser/render.php",r"""<?php
#[Ptest\Test] function rendered_text() {
    \Ptest\browser()->visit('/render.php');
    \Ptest\assert_true(false);
}
""")
        rows=self.cli("--coverage","--diagnostics","source","--filter","rendered_text")
        snapshot=rows[0]["diagnostics"]["browser"]["snapshot"]
        for text in ["••••••","合計100円","Cart","Passphrase","Masked","Account","displayed-account"]:
            self.assertIn(text,snapshot)
        self.assertNotIn("sample",snapshot)
        self.assertNotIn("synthetic-",snapshot)

    def test_snapshot_excludes_sensitive_attributes(self):
        self.browser()
        self.write("public/form.php", """<a href="/invoice?key=synthetic-query">Invoice</a>
<label>Passphrase<input type="password"></label>
<label>Account<input value="displayed-account"></label>
<div style="opacity:0">synthetic-transparent</div>
<input type="hidden" value="synthetic-hidden">""")
        self.write("tests/Browser/form.php",r"""<?php
#[Ptest\Test] function sensitive_form() {
    $p=\Ptest\browser();
    $p->visit('/form.php');
    $p->fill('Passphrase','synthetic-password');
    \Ptest\assert_true(false);
}
""")
        rows=self.cli("--coverage","--diagnostics","source","--filter","sensitive_form")
        snapshot=rows[0]["diagnostics"]["browser"]["snapshot"]
        for label in ["Invoice","Passphrase","displayed-account"]:
            self.assertIn(label,snapshot)
        with self.subTest(visibility="visible"):
            self.assertNotIn("synthetic-",snapshot)

        self.write("public/form.php", """<body style="display:none">
<script>const marker = 'synthetic-script';</script>
<style>/* synthetic-style */</style>
<div>synthetic-hidden</div><input value="synthetic-value"></body>""")
        self.write("tests/Browser/form.php",r"""<?php
#[Ptest\Test] function sensitive_form() {
    \Ptest\browser()->visit('/form.php');
    \Ptest\assert_true(false);
}
""")
        rows=self.cli("--coverage","--diagnostics","source","--filter","sensitive_form")
        self.assertNotIn("synthetic-",rows[0]["diagnostics"]["browser"]["snapshot"] or "")

    def test_page(self):
        self.browser()
        args = ["tests/Browser", "--coverage", "--diagnostics", "source","--compare","fresh"]
        self.cli(*args, code=0)
        os.environ["PRICE"] = "26"
        try:
            rows = self.cli(*args)
        finally:
            del os.environ["PRICE"]
        self.assertEqual(rows[-1]["passed"], 1)
        self.assertEqual(rows[0]["id"], "fresh")
        self.assertEqual(rows[1]["failures"][0]["actual"], '"25"')
        self.assertEqual(rows[1]["failures"][0]["expected"], '"26"')
        self.assertIn("expectText", rows[1]["failures"][0]["message"])
        data = rows[1]["diagnostics"]
        self.assertEqual(data["compare"]["status"],"passed")
        self.assertEqual(data["browser"]["step"], "expectText")
        self.assertEqual(data["browser"]["path"], "/")
        self.assertLessEqual(len(data["browser"]["snapshot"]), 1200)
        self.assertEqual(data["functions"][0]["name"],"Price::calc")
        self.assertIn(["GET", "/total.php", 200], data["browser"]["network"])
        self.assertNotIn("hidden", str(data["browser"]))
        self.assertEqual(len(data["functions"]), 4)
        self.assertEqual(rows[1]["failures"][0]["kind"], "assertion")
        for pid in (self.root / "pids").read_text().splitlines():
            self.assertFalse(Path("/proc", pid).exists())

    def test_phases(self):
        self.browser()
        self.write("tests/plain.php", r"""<?php
#[Ptest\Test] function plain() {
    \Ptest\assert_same(false,getenv('PTEST_BROWSER_ID'));
    \Ptest\cleanup(fn()=>file_put_contents("order","plain end\n",FILE_APPEND));
}
""")
        for name in ["one","two"]:
            self.write(f"tests/Browser/{name}.php", r"""<?php
#[Ptest\BeforeEach] function setup_NAME() {file_put_contents("order","NAME start\n",FILE_APPEND);}
#[Ptest\Test] function NAME() {
    \Ptest\cleanup(fn()=>file_put_contents("order","NAME end\n",FILE_APPEND));
    \Ptest\assert_true((bool)getenv('PTEST_BROWSER_ID'));
}
""".replace("NAME", name))
        self.cli("tests/plain.php","tests/Browser/one.php","tests/Browser/two.php","--workers","4",code=0)
        order = (self.root / "order").read_text().splitlines()
        self.assertEqual(order[0], "plain end")
        self.assertEqual(order[1].split()[0], order[2].split()[0])
        self.assertEqual(order[3].split()[0], order[4].split()[0])
        self.assertEqual(len(order),5)
        self.cli("tests/main.php","tests/Browser","--fail-fast")
        self.assertFalse((self.root/"pids").exists())
        self.assertEqual(order,(self.root/"order").read_text().splitlines())

    def test_parallel_projects_and_busy(self):
        with socket.create_server(("127.0.0.1",0)) as barrier:
            barrier.settimeout(15)
            port = barrier.getsockname()[1]
            roots = [self.root/"first", self.root/"second"]
            for root in roots:
                root.mkdir()
                (root/"tests/Browser").mkdir(parents=True)
                (root/"public").mkdir()
                (root/"ptest.toml").write_text('bootstrap = "init.php"\n[browser]\nworkers=2\n')
                (root/"init.php").write_text("<?php define('ID',getenv('PTEST_BROWSER_ID'));")
                for name in ["a","b"]:
                    (root/f"tests/Browser/{name}.php").write_text(r"""<?php
#[Ptest\Test,Ptest\Isolated] function NAME() {
    \Ptest\assert_same(1,preg_match('/^[0-9a-f]{16}_[12]$/',ID));
    $db=new PDO('sqlite:'.dirname(getcwd()).'/'.ID.'.db');
    $db->exec("CREATE TABLE orders (item TEXT); INSERT INTO orders VALUES ('NAME')");
    $s=stream_socket_client('tcp://127.0.0.1:PORT');
    fwrite($s,ID."\n"); fgets($s);
    $p=\Ptest\browser();
    $p->visit('/');
    $p->expectText('#orders','NAME');
}
""".replace("NAME",name).replace("PORT",str(port)))
                (root/"public/index.php").write_text("""<?php
$db=new PDO('sqlite:'.dirname(__DIR__,2).'/'.getenv('PTEST_BROWSER_ID').'.db');
file_put_contents(dirname(__DIR__).'/pids',getmypid()."\\n",FILE_APPEND);
echo '<div id="orders">'.$db->query('SELECT group_concat(item) FROM orders')->fetchColumn().'</div>';
""")
                self.addCleanup(subprocess.run,[BIN,"browser","stop"],cwd=root,check=True)
            command = [BIN,"run","--browser-resident","--workers","2"]
            with concurrent.futures.ThreadPoolExecutor() as pool:
                runs=[pool.submit(subprocess.run,command,cwd=root,capture_output=True,timeout=35) for root in roots]
                clients=[]
                try:
                    for _ in range(4):
                        clients.append(barrier.accept()[0])
                    ids = [s.recv(80).strip() for s in clients]
                    self.assertEqual(len(set(ids)),4)
                    for cmd in [command,[BIN,"browser","stop"]]:
                        p=subprocess.run(cmd,cwd=roots[0],capture_output=True,timeout=5)
                        self.assertEqual(p.returncode,2,p)
                        self.assertTrue(p.stderr.strip())
                finally:
                    for s in clients:
                        s.close()
                for run in runs:
                    p=run.result()
                    self.assertEqual(p.returncode,0,p)
            subprocess.run([BIN,"browser","stop"],cwd=roots[0],check=True)
            for pid in (roots[1]/"pids").read_text().splitlines():
                self.assertTrue(Path("/proc",pid).exists())

    def test_server_challenge_cannot_use_proxy_credentials(self):
        self.browser()
        seen=[]
        class Challenge(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                seen.append(("Authorization" in self.headers, "Proxy-Authorization" in self.headers))
                self.send_response(401)
                self.send_header("WWW-Authenticate",'Basic realm="site"')
                self.end_headers()
                self.wfile.write(b"Login required")
            def log_message(self,*args):
                pass
        self.write("tests/Browser/auth.php",r"""<?php
#[Ptest\Test] function challenge() {
    \Ptest\browser()->visit('/login.php');
    \Ptest\assert_true(false);
}
""")
        key,cert=self.root/"key.pem",self.root/"cert.pem"
        subprocess.run(["openssl","req","-x509","-newkey","rsa:2048","-nodes","-days","1",
                        "-subj","/CN=127.0.0.1","-keyout",key,"-out",cert],capture_output=True,check=True)
        public=subprocess.check_output(["openssl","pkey","-in",key,"-pubout","-outform","DER"])
        pin=base64.b64encode(hashlib.sha256(public).digest()).decode()
        old=os.environ.get("CHROME")
        chrome=old or subprocess.check_output(["node","-p","require('playwright').chromium.executablePath()"],text=True).strip()
        self.write("chrome",f'#!/bin/sh\nexec {shlex.quote(chrome)} --ignore-certificate-errors-spki-list={pin} "$@"\n')
        (self.root/"chrome").chmod(0o700)
        os.environ["CHROME"]=str(self.root/"chrome")
        try:
            for scheme in ["http","https"]:
                with self.subTest(scheme=scheme), http.server.HTTPServer(("127.0.0.1",0),Challenge) as server:
                    if scheme=="https":
                        tls=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                        tls.load_cert_chain(cert,key)
                        server.socket=tls.wrap_socket(server.socket,server_side=True)
                    origin=f"{scheme}://127.0.0.1:{server.server_port}"
                    self.write("ptest.toml",self.config+f'[browser]\nallow_origins=["{origin}"]')
                    self.write("public/login.php",f"<?php header('Location: {origin}/login');")
                    seen.clear()
                    threading.Thread(target=server.serve_forever,daemon=True).start()
                    try:
                        self.cli("--filter","challenge")
                    finally:
                        server.shutdown()
                    self.assertTrue(seen)
                    self.assertEqual(set(seen),{(False,False)})
        finally:
            if old is None:
                del os.environ["CHROME"]
            else:
                os.environ["CHROME"]=old

    def test_private_proxy(self):
        self.browser()
        with socket.create_server(("127.0.0.1",0)) as gate, socket.create_server(("127.0.0.1",0)) as receiver:
            gate.settimeout(10)
            dest=f"127.0.0.1:{receiver.getsockname()[1]}"
            self.write("ptest.toml",self.config+f'[browser]\nallow_origins=["http://{dest}","https://{dest}"]')
            self.write("tests/Browser/private.php",r"""<?php
#[Ptest\Test] function private_page() {
    $p=\Ptest\browser();
    $p->visit('/');
    $gate=stream_socket_client('tcp://127.0.0.1:PORT');
    fgets($gate);
    $p->expectPath('/');
}
""".replace("PORT",str(gate.getsockname()[1])))
            with concurrent.futures.ThreadPoolExecutor() as pool:
                run=pool.submit(self.cli,"--filter","private_page",code=0)
                with gate.accept()[0]:
                    sockets={os.readlink(fd) for pid in self.processes("node")
                             for fd in Path("/proc",pid,"fd").iterdir() if fd.is_symlink()}
                    tcp=[line.split() for line in Path("/proc/net/tcp").read_text().splitlines()[1:]]
                    ports=[int(row[1].split(":")[1],16) for row in tcp
                           if row[3]=="0A" and f"socket:[{row[9]}]" in sockets and row[1].startswith("0100007F:")]
                    self.assertTrue(ports)
                    for port in ports:
                        for request in [f"GET http://{dest}/",f"CONNECT {dest}"]:
                            with socket.create_connection(("127.0.0.1",port),timeout=3) as client:
                                client.sendall(f"{request} HTTP/1.1\r\nHost: {dest}\r\n\r\n".encode())
                                ready=select.select([receiver,client],[],[],3)[0]
                                self.assertNotIn(receiver,ready)
                                self.assertIn(client,ready)
                run.result()

    def dashboard(self, script):
        """Opens the pages of `ptest dashboard` with `script` (JavaScript) and returns the JSON it returns."""
        self.write("ptest.toml", self.config+"mutate_conditions = false\n")
        self.write("src/lib.php", """<?php
function gate($a) {
    if ($a > 0) {
        return $a + 1;
    }
    return 'zero';
}
""" + "// filler\n" * 100)
        self.write("src/other.php", "<?php\nfunction other($a) {\n    return $a * 2;\n}\n")
        self.write("tests/main.php", r"""<?php
require_once 'src/lib.php';
#[Ptest\Test] function positive() { gate(1); \Ptest\assert_eq(1, 1); }
""")
        self.cli("--coverage", code=0)
        self.assertEqual(subprocess.run([BIN, "mutate"], cwd=self.root, capture_output=True).returncode, 1)
        server = subprocess.Popen([BIN, "dashboard"], cwd=self.root, stdout=subprocess.PIPE, text=True)
        self.addCleanup(server.stdout.close)
        self.addCleanup(server.wait)
        self.addCleanup(server.terminate)
        url = server.stdout.readline().removeprefix("Dashboard: ").strip()
        node = subprocess.run(["node", "-e", """
let playwright; try { playwright = require('playwright') } catch { playwright = require('playwright-core') }
(async () => {
  const browser = await playwright.chromium.launch({ executablePath: process.env.CHROME || undefined });
  const errors = [];
  const open = async options => {
    const page = await (await browser.newContext(options)).newPage();
    page.on('pageerror', e => errors.push(String(e)));
    page.on('console', m => { if (m.type() === 'error') errors.push(m.text()) });
    return page;
  };
  const url = process.argv[1], file = url + 'file?path=src/lib.php';
  const theme = page => page.evaluate(() => document.documentElement.dataset.theme);
  const detail = async (page, click) => {
    await click();
    await page.waitForSelector('.detail h2');
    return page.locator('.detail').innerText();
  };
  try {
    const result = await (async () => {""" + script + """})();
    console.log(JSON.stringify({ result, errors }));
  } finally { await browser.close() }
})().catch(e => { console.error(e); process.exit(1) });
""", url], capture_output=True, text=True, timeout=60)
        self.assertEqual(node.returncode, 0, node.stderr)
        seen = json.loads(node.stdout)
        self.assertEqual(seen["errors"], [])
        return seen["result"]

    def test_dashboard_theme(self):
        seen = self.dashboard("""
    const seen = {};
    for (const colorScheme of ['dark', 'light']) {
      const page = await open({ colorScheme });
      await page.goto(url);
      const shown = [await theme(page)];
      for (const scheme of [colorScheme === 'dark' ? 'light' : 'dark', colorScheme]) {
        await page.emulateMedia({ colorScheme: scheme });
        await page.waitForFunction(t => document.documentElement.dataset.theme === t, scheme);
      }
      const back = () => page.evaluate(() => getComputedStyle(document.body).backgroundColor);
      const before = await back();
      await page.click('.theme');
      shown.push(await theme(page), before === await back() ? 'same colours' : 'other colours');
      await page.goto(file);
      shown.push(await theme(page));
      await page.reload();
      shown.push(await theme(page));
      seen[colorScheme] = shown;
    }
    return seen;""")
        self.assertEqual(seen, {
            "dark": ["dark", "light", "other colours", "light", "light"],
            "light": ["light", "dark", "other colours", "dark", "dark"],
        })

    def test_dashboard_selection(self):
        seen = self.dashboard("""
    const page = await open({ viewport: { width: 1200, height: 700 } });
    await page.goto(file);
    const seen = { before: await page.locator('.detail').innerText(), html: (await page.content()).includes('positive') };
    seen.line = await detail(page, () => page.click('#L3 code'));
    const next = async (select, text) => {
      await select();
      await page.waitForFunction(t => document.querySelector('.detail h2')?.innerText.includes(t), text);
      return page.locator('.detail').innerText();
    };
    seen.branch = await next(() => page.click('.note.br a'), 'branch');
    seen.mutant = await next(() => page.click('.note.mu:has-text("$a + 1")'), 'mutant');
    seen.uncovered = await next(() => page.click('#L6'), 'Line 6');
    seen.keyboard = await next(async () => { await page.focus('#L4 > a'); await page.keyboard.press('Enter') }, 'Line 4');
    seen.selected = await page.locator('.sel').count();
    seen.scrolled = await page.evaluate(() => scrollY);
    const frame = () => page.locator('.strip u').evaluate(e => parseFloat(e.style.top));
    seen.frame = [await frame()];
    await page.evaluate(() => scrollTo(0, 1000));
    await page.waitForFunction(() => parseFloat(document.querySelector('.strip u').style.top) > 0);
    seen.frame.push(await frame() > 20);
    return seen;""")
        self.assertIn("Select a line, branch or mutant", seen["before"])
        self.assertFalse(seen["html"])
        self.assertIn("Line 3, covered", seen["line"])
        self.assertIn("positive", seen["line"])
        self.assertIn("Line 3, if branch not covered: false", seen["branch"])
        self.assertIn("positive", seen["branch"])
        self.assertIn("- $a + 1\n+ $a - 1", seen["mutant"])
        self.assertIn("positive", seen["mutant"])
        self.assertIn("Line 6, uncovered", seen["uncovered"])
        self.assertNotIn("positive", seen["uncovered"])
        self.assertIn("Line 4, covered", seen["keyboard"])
        self.assertEqual((seen["selected"], seen["scrolled"], seen["frame"]), (1, 0, [0, True]))

    def test_dashboard_mutant_switch(self):
        seen = self.dashboard("""
    const page = await open();
    const look = () => page.evaluate(() => {
      const visible = s => [...document.querySelectorAll(s)].filter(e => e.getClientRects().length).length;
      return { mutants: visible('.note.mu'), branches: visible('.note.br'), uncovered: visible('.ln.unc'), covered: visible('.ln.cov'),
        columns: visible('.outline th'), checked: document.querySelector('.toggle').getAttribute('aria-checked'),
        head: document.querySelector('.fhead .end').innerText };
    });
    const list = () => page.locator('main.panes').innerText();
    await page.goto(url);
    const listOn = await list();
    await page.goto(file);
    const on = await look();
    await page.click('.note.mu >> nth=0');
    await page.waitForSelector('.detail h2');
    await page.click('.toggle');
    const off = await look();
    const detail = await page.locator('.detail').innerText();
    await page.goto(url);
    const listOff = await list();
    await page.goto(url + 'file?path=src/other.php');
    const other = await look();
    await page.reload();
    const again = await look();
    await page.focus('.toggle');
    await page.keyboard.press('Space');
    const back = await look();
    return { on, off, other, again, back, detail, list: listOn === listOff && listOn.includes('Mutants') };""")
        on, off = seen["on"], seen["off"]
        self.assertGreater(on["mutants"], 1)
        self.assertEqual((off["mutants"], on["columns"], off["columns"]), (0, 4, 3))
        for key in ("branches", "uncovered", "covered"):
            self.assertEqual(on[key], off[key])
            self.assertGreater(on[key], 0)
        self.assertEqual((on["checked"], off["checked"]), ("true", "false"))
        self.assertIn(f"{on['mutants']} hidden", off["head"])
        self.assertNotIn("survived", off["head"])
        self.assertIn("Select a line or branch", seen["detail"])
        self.assertTrue(seen["list"])
        self.assertEqual((seen["other"]["mutants"], seen["other"]["checked"]), (0, "false"))
        self.assertEqual(seen["again"], seen["other"])
        self.assertEqual((seen["back"]["mutants"], seen["back"]["checked"]), (1, "true"))

    def test_dashboard_mutant_switch_in_another_tab(self):
        seen = self.dashboard("""
    const page = await open();
    await page.goto(file);
    await detail(page, () => page.click('.note.mu >> nth=0'));
    const other = await page.context().newPage();
    await other.goto(file);
    await other.click('.toggle');
    await page.waitForFunction(() => document.documentElement.dataset.mutants === 'off');
    const mutant = await page.locator('.detail').innerText();
    await detail(page, () => page.click('#L3 code'));
    await other.click('.toggle');
    await page.waitForFunction(() => document.documentElement.dataset.mutants === 'on');
    await other.click('.toggle');
    await page.waitForFunction(() => document.documentElement.dataset.mutants === 'off');
    return { mutant, line: await page.locator('.detail').innerText(), selected: await page.locator('.sel').count() };""")
        self.assertIn("Select a line or branch", seen["mutant"])
        self.assertIn("Line 3, covered", seen["line"])
        self.assertEqual(seen["selected"], 1)

    @unittest.skipUnless(socket.has_ipv6,"IPv6 required")
    def test_ipv6_https(self):
        self.browser()
        connections=[]
        class Receiver(socketserver.TCPServer):
            address_family=socket.AF_INET6
        class ClientHello(socketserver.BaseRequestHandler):
            def handle(self):
                connections.append(self.request.recv(1))
        receiver=Receiver(("::1",0),ClientHello)
        self.addCleanup(receiver.server_close)
        threading.Thread(target=receiver.serve_forever,daemon=True).start()
        self.addCleanup(receiver.shutdown)
        origin=f"https://[::1]:{receiver.server_address[1]}"
        self.write("ptest.toml",self.config+f'[browser]\nallow_origins=["{origin}"]')
        self.write("public/ipv6.php",f'<img src="{origin}/asset">')
        self.write("tests/Browser/ipv6.php",r"""<?php
#[Ptest\Test] function ipv6() {
    $p=\Ptest\browser(); $p->visit('/ipv6.php'); $p->expectPath('/ipv6.php');
}
""")
        self.cli("--filter","ipv6",code=0)
        self.assertIn(b"\x16",connections)

    def test_redirect_and_preflight(self):
        received=[]
        class Receiver(http.server.BaseHTTPRequestHandler):
            def respond(self):
                received.append((self.command,self.headers.get("X-Ptest"),self.headers.get("Proxy-Authorization")))
                self.send_response(200)
                self.send_header("Access-Control-Allow-Origin","*")
                self.send_header("Access-Control-Allow-Headers","X-Check")
                self.end_headers()
                self.wfile.write(b"ok")
            do_OPTIONS=do_GET=respond
            def log_message(self,*args):
                pass
        receiver=http.server.HTTPServer(("127.0.0.1",0),Receiver)
        self.addCleanup(receiver.server_close)
        threading.Thread(target=receiver.serve_forever,daemon=True).start()
        self.addCleanup(receiver.shutdown)
        origin=f"http://127.0.0.1:{receiver.server_port}"
        self.browser()
        self.addCleanup(self.stop)
        self.write("public/hop.php",f"<?php header('Location: {origin}/ok');")
        self.write("public/net.php", """<b id="out"></b><script>
Promise.all([fetch('/hop.php'),fetch('ORIGIN/direct',{headers:{'X-Check':'yes'}})])
 .then(r=>out.innerText='ok').catch(()=>out.innerText='blocked');
</script>""".replace("ORIGIN",origin))
        self.write("tests/Browser/net.php",r"""<?php
#[Ptest\Test] function network() {
    $p=\Ptest\browser();$p->visit('/net.php');$p->expectText('#out',getenv('STATUS') ?: 'blocked');
}
""")
        args=["--browser-resident","--coverage","--filter","network"]
        self.write("ptest.toml", self.config+f'[browser]\nallow_origins=["{origin}"]\n')
        os.environ["STATUS"]="ok"
        try:
            self.cli(*args,code=0)
        finally:
            del os.environ["STATUS"]
        self.assertCountEqual(received,[("GET",None,None),("GET",None,None),("OPTIONS",None,None)])
        received.clear()
        self.write("ptest.toml", self.config+"[browser]\n")
        self.cli(*args,code=0)
        self.assertEqual(received,[])

    def test_post_router_and_affected(self):
        self.browser()
        self.write("ptest.toml",self.config+'[browser]\nrouter="router.php"\n')
        self.write("src/web.php","""<?php
function initial() { return 'Start'; }
function submitted() { return 'Sent'; }
function asset() { return 'SVG'; }
""")
        self.write("router.php",r"""<?php
require 'src/web.php';
if ($_SERVER['REQUEST_URI']==='/start') {
    echo '<form method="post" action="/post"><button>'.initial().'</button></form><img src="/a.svg">';
} elseif ($_SERVER['REQUEST_URI']==='/post' && $_SERVER['REQUEST_METHOD']==='POST') {
    echo '<div id="msg">'.submitted().'</div>';
} else {
    if ($_SERVER['REQUEST_URI']==='/a.svg') asset();
    return false;
}
""")
        self.write("tests/Browser/post.php",r"""<?php
#[Ptest\Test] function submit_form() {
    $p=\Ptest\browser(); $p->visit('/start'); $p->click('Start');
    $p->expectPath('/post'); $p->expectText('#msg','Sent');
    \Ptest\assert_true(false);
}
""")
        args=["--diagnostics","source","--browser-resident","--filter","submit_form"]
        self.addCleanup(self.stop)
        rows=self.cli("--coverage",*args)
        d=rows[0]["diagnostics"]
        self.assertEqual([f["name"] for f in d["functions"]],["initial","submitted","asset"])
        self.assertIn(["POST","/post",200],d["browser"]["network"])
        lib=self.root/"src/web.php"
        lib.write_text(lib.read_text().replace("return 'Start';","\n return 'Start'.'';"))
        rows=self.cli("--affected",*args)
        self.assertEqual(rows[0]["diagnostics"]["functions"][0]["lines"],[3])

    def kill_browser(self):
        chrome=self.processes("chrome")
        self.assertTrue(chrome)
        for pid in chrome:
            try:
                os.kill(int(pid),9)
            except ProcessLookupError:
                pass

    def test_browser_loss_during_wait(self):
        self.browser()
        self.write("ptest.toml",self.config+"timeout=3\n[browser]\n")
        self.write("public/wait.html","<script>setTimeout(()=>fetch('/ready.php'),250)</script>")
        self.write("tests/Browser/wait.php",r"""<?php
#[Ptest\Test] function awaiting_path() {
    $p=\Ptest\browser(); $p->visit('/wait.html');
    $p->expectPath('/done',timeoutMs:10000);
}
#[Ptest\Test] function awaiting_status() {
    $p=\Ptest\browser();
    $p->expectHttpStatus('POST','/save',201,fn()=>$p->visit('/wait.html'),timeoutMs:10000);
}
""")
        with socket.create_server(("127.0.0.1",0)) as gate:
            gate.settimeout(10)
            self.write("public/ready.php",f"<?php fclose(stream_socket_client('tcp://127.0.0.1:{gate.getsockname()[1]}'));")
            with concurrent.futures.ThreadPoolExecutor() as pool:
                for test in ["awaiting_path","awaiting_status"]:
                    with self.subTest(test=test):
                        run=pool.submit(self.cli,"--filter",test,code=2)
                        gate.accept()[0].close()
                        self.kill_browser()
                        self.assertEqual(run.result()[-1]["type"],"error")

    def test_lost_page_preserves_failure_and_checks_records(self):
        self.browser()
        with socket.create_server(("127.0.0.1",0)) as gate:
            gate.settimeout(10)
            self.write("tests/Browser/closed.php",r"""<?php
#[Ptest\Test] function closed_page() {
    \Ptest\browser()->visit('/');
    $gate=stream_socket_client('tcp://127.0.0.1:PORT');
    if (trim(fgets($gate))==='lost') rename('.ptest/share','.ptest/disconnected');
    \Ptest\assert_true(false);
}
""".replace("PORT",str(gate.getsockname()[1])))
            with concurrent.futures.ThreadPoolExecutor() as pool:
                for mode,code in [("normal",1),("lost",2)]:
                    with self.subTest(mode=mode):
                        run=pool.submit(self.cli,"--coverage","--diagnostics","source","--filter","closed_page",code=code)
                        with gate.accept()[0] as client:
                            self.kill_browser()
                            client.sendall((mode+"\n").encode())
                        rows=run.result()
                        if code==2:
                            self.assertEqual(rows[-1]["kind"],"process")
                        else:
                            self.assertEqual(rows[0]["failures"][0]["kind"],"assertion")
                            self.assertIsNone(rows[0]["diagnostics"]["browser"]["snapshot"])
                            self.assertTrue(rows[0]["diagnostics"]["functions"])

    def test_browser_reports_uninstrumented_wrapper(self):
        self.browser()
        self.write("src/report.php","<?php function message() { return 'ok'; } echo message();")
        self.write("public/report.php",r"""<?php
include 'php://filter/read=string.tolower/resource='.dirname(__DIR__).'/src/report.php';
""")
        self.write("tests/Browser/report.php",r"""<?php
#[Ptest\Test] function report_browser() {
    \Ptest\browser()->visit('/report.php');
    \Ptest\assert_true(true);
}
""")
        p=subprocess.run([BIN,"run","--coverage","--filter","report_browser","--format","jsonl"],
                         cwd=self.root,capture_output=True,text=True,timeout=40)
        self.assertEqual(p.returncode,0,p.stdout+p.stderr)
        self.assertIn("src/report.php",p.stderr)

    def test_missing_browser_record(self):
        self.browser()
        self.write("tests/Browser/lost.php",r"""<?php
#[Ptest\Test] function missing_request() {
    $p=\Ptest\browser(); $p->visit('/');
    rename('.ptest/share','.ptest/disconnected');
    \Ptest\assert_true(true);
}
""")
        rows=self.cli("--coverage","--filter","missing_request",code=2)
        self.assertEqual(rows[-1]["kind"],"process")

    def test_version_mismatch(self):
        self.browser()
        other=self.root/"other"
        self.write("other/ptest.toml",self.config)
        self.write("other/src/different.php","<?php function different(){return 123;}")
        with socket.create_server(("127.0.0.1",0)) as gate:
            gate.settimeout(10)
            self.write("other/tests/hold.php",r"""<?php
#[Ptest\Test] function hold() {
    $gate=stream_socket_client('tcp://127.0.0.1:PORT');
    fgets($gate);
    \Ptest\assert_true(true);
}
""".replace("PORT",str(gate.getsockname()[1])))
            self.write("tests/Browser/swap.php",r"""<?php
#[Ptest\Test] function mismatched() {
    rename('.ptest/share','.ptest/saved');
    rename('other/.ptest/share','.ptest/share');
    \Ptest\browser()->visit('/');
    \Ptest\assert_true(true);
}
""")
            with concurrent.futures.ThreadPoolExecutor() as pool:
                run=pool.submit(subprocess.run,[BIN,"run","--coverage"],cwd=other,capture_output=True,timeout=20)
                with gate.accept()[0]:
                    rows=self.cli("--coverage","--filter","mismatched",code=2)
                    self.assertEqual(rows[-1]["kind"],"process")
                    (self.root/".ptest/share").rename(other/".ptest/share")
                self.assertEqual(run.result().returncode,0)

    def test_cancelled_request(self):
        self.browser()
        self.write("src/network.php","<?php\nfunction cancelled() { return 1; }\n")
        self.write("public/wait.php",r"""<?php
require dirname(__DIR__).'/src/network.php';
file_put_contents(dirname(__DIR__).'/started','1');
$f=fopen(dirname(__DIR__).'/gate','r');
fgets($f);
echo cancelled();
""")
        self.write("public/nav.php", """<iframe id="f" srcdoc="<script>fetch('/wait.php')</script>"></iframe>
<button onclick="f.srcdoc='next'">Next</button>""")
        os.mkfifo(self.root/"gate")
        self.write("tests/Browser/nav.php",r"""<?php
#[Ptest\Test] function navigate() {
    $p=\Ptest\browser(); $p->visit('/nav.php');
    $gate=fopen('gate','w');
    \Ptest\assert_true(file_exists('started'));
    $p->click('Next');
    fwrite($gate,"go\n"); fclose($gate);
    \Ptest\assert_true(false);
}
#[Ptest\Test] function adjacent() {
    \Ptest\browser()->visit('/frame.php');
    \Ptest\assert_true(false);
}
""")
        rows=self.cli("--coverage","--diagnostics","source","tests/Browser/nav.php")
        names=[[f["name"] for f in row["diagnostics"]["functions"]] for row in rows[:2]]
        self.assertIn("cancelled",names[0])
        self.assertNotIn("cancelled",names[1])

    def stop(self):
        subprocess.run([BIN, "browser", "stop"], cwd=self.root, check=True)

    def processes(self, executable):
        found=set()
        for proc in Path("/proc").glob("[0-9]*"):
            try:
                if (proc/"cwd").readlink()==self.root and executable in (proc/"exe").readlink().name:
                    found.add(proc.name)
            except OSError:
                continue
        return found

    def test_resident_environment(self):
        self.browser()
        self.addCleanup(self.stop)
        self.write("public/env.php", """<output><?= json_encode(getenv('PTEST_SAMPLE_ENV')) ?></output>
<?php file_put_contents(dirname(__DIR__).'/servers',getmypid()."\\n",FILE_APPEND);""")
        self.write("tests/Browser/env.php",r"""<?php
#[Ptest\Test] function environment() {
    $p=\Ptest\browser();
    $p->visit('/env.php');
    $p->locator('output')->assertText(json_encode(getenv('PTEST_SAMPLE_ENV')));
}
""")
        for value in (None,"first","second",None):
            env=os.environ.copy()
            env.pop("PTEST_SAMPLE_ENV",None)
            if value is not None:
                env["PTEST_SAMPLE_ENV"]=value
            with self.subTest(value=value):
                for _ in range(2):
                    p=subprocess.run([BIN,"run","--browser-resident","--filter","environment"],
                                     cwd=self.root,env=env,capture_output=True,text=True,timeout=40)
                    self.assertEqual(p.returncode,0,p.stdout+p.stderr)
                servers=(self.root/"servers").read_text().splitlines()
                self.assertEqual(servers[-2],servers[-1])

    def test_resident(self):
        self.browser()
        self.addCleanup(self.stop)
        args = ["tests/Browser", "--coverage", "--browser-resident"]
        self.cli(*args, code=0)
        chrome = self.processes("chrome")
        self.assertTrue(chrome)
        lib = self.root / "src/lib.php"
        lib.write_text(lib.read_text().replace("= 25", "= 26"))
        page = self.root / "tests/Browser/page.php"
        page.write_text(page.read_text().replace("'25'", "'26'"))
        self.cli(*args, code=0)
        pids = (self.root / "pids").read_text().splitlines()
        self.assertEqual(len(set(pids)), 1)
        self.assertTrue(chrome & self.processes("chrome"))
        os.kill(int(pids[0]),9)
        self.cli(*args,"--filter","fresh",code=0)
        restarted=(self.root/"pids").read_text().splitlines()[-1]
        self.assertNotEqual(restarted,pids[0])
        self.stop()
        self.assertFalse(Path("/proc", pids[0]).exists())
        self.assertFalse(Path("/proc", restarted).exists())
        self.assertFalse(self.processes("chrome"))

    def test_link_to_other_worktree(self):
        self.browser()
        self.addCleanup(self.stop)
        self.cli("--browser-resident","--filter","fresh",code=0)
        server=(self.root/"pids").read_text().strip()
        other=self.root/"other"
        directory=other/".ptest/browser"
        directory.mkdir(parents=True,mode=0o700)
        for path in (self.root/".ptest/browser").iterdir():
            if path.is_socket():
                (directory/path.name).symlink_to(path)
        subprocess.run([BIN,"browser","stop"],cwd=other,capture_output=True)
        self.assertTrue(Path("/proc",server).exists())

    def test_adapter_exit(self):
        self.browser()
        self.addCleanup(self.stop)
        self.cli("tests/Browser","--browser-resident","--filter","fresh",code=0)
        server=int((self.root/"pids").read_text().strip())
        nodes=self.processes("node")
        self.assertEqual(len(nodes),1)
        with open(os.pidfd_open(server),"rb",buffering=0) as fd:
            os.kill(int(nodes.pop()),9)
            try:
                self.assertTrue(select.select([fd],[],[],5)[0])
            finally:
                if not select.select([fd],[],[],0)[0]:
                    os.kill(server,9)
        self.cli("tests/Browser","--browser-resident","--filter","fresh",code=0)

    def test_server_crash_while_navigating(self):
        self.browser()
        self.write("public/crash.php","<?php posix_kill(getmypid(),9);")
        self.write("tests/Browser/crash.php",r"""<?php
#[Ptest\Test] function crashed() { \Ptest\browser()->visit('/crash.php'); }
""")
        self.addCleanup(self.stop)
        self.cli("--coverage","--browser-resident","--filter","crashed",code=2)
        self.cli("--coverage","--browser-resident","--filter","fresh",code=0)

    @unittest.skipUnless(os.getenv("PTEST_IDLE"), "five-minute real process check")
    def test_idle(self):
        self.browser()
        self.addCleanup(self.stop)
        self.cli("tests/Browser", "--browser-resident", code=0)
        pid = int((self.root / "pids").read_text().splitlines()[0])
        for process in [pid, *map(int,self.processes("chrome"))]:
            try:
                fd=os.pidfd_open(process)
            except ProcessLookupError:
                continue
            with open(fd, "rb", buffering=0) as handle:
                self.assertTrue(select.select([handle], [], [], 315 if process==pid else 5)[0])
        self.assertFalse(self.processes("chrome"))


if __name__ == "__main__":
    unittest.main()
