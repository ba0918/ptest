"""Makes PHP projects whose `ptest dashboard` pages hold the same content as the screen samples.

Coverage comes from a real `ptest run --coverage`. The mutation results are written by the small Rust
program in mutants/, because judging every mutant of 60,000 files would take hours.
"""
import html
import json
import os
from pathlib import Path
import random
import re
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
SAMPLE = HERE.parent / "sample"
SHOWN = "app/Services/Service002.php"
COVERED_AT, JUDGED_AT = "2026-12-28 03:31", "2026-12-28 03:43"


def synthetic():
    """The 60,000 files of the list-huge samples: the same generator and seed as the samples."""
    R = random.Random(7)
    dirs = '''Accounting Admin Analytics Api Audit Auth Billing Cache Catalog Checkout Console Contracts Crm Customers Documents
Entities Events Exports Http Identity Imports Integrations Inventory Jobs Legacy Listeners Logistics Mail Notifications Orders Payments
Permissions Pricing Queries Reporting Returns Search Shipping Support Workflows'''.split()
    adj = '''Active Archived Bulk Cached Daily Default Delayed Draft External Failed Grouped Hourly Internal Legacy Linked Manual Merged
Monthly Nested Open Partial Pending Primary Public Queued Remote Scheduled Shared Signed Split Stored Tagged Verified Weekly'''.split()
    noun = '''Account Address Batch Carrier Category Channel Contract Coupon Currency Customer Delivery Discount Document Invoice Item Ledger
Location Member Message Order Package Payment Payout Plan Product Quote Rate Receipt Refund Region Report Return Session Shipment Stock
Store Supplier Tariff Tax Ticket Transfer User Vendor Voucher Warehouse'''.split()
    subs = 'Actions Commands Data Exceptions Handlers Http Policies Queries Repositories Rules Services Support'.split()
    kinds = 'Action Builder Factory Handler Mapper Policy Query Repository Resolver Service Validator'.split()
    ent = ['', 'Line', 'Log', 'Note', 'Option', 'Snapshot', 'Status', 'Tag']
    weight = [R.choice([.4, .7, 1, 1.5, 2.5]) * (3 if d in ('Http', 'Legacy', 'Orders') else 1) for d in dirs]
    weight[dirs.index('Entities')] = 0
    out, quality = {}, {d: min(.97, max(.05, R.gauss(.72, .17))) for d in dirs}
    quality['Legacy'] = .11

    def add(path, d):
        t = max(2, int(R.lognormvariate(3.1, .8)))
        q = min(1, max(0, R.gauss(quality[d], .28))) if R.random() > .12 else 0
        c, bt = round(t * q), int(t * R.uniform(.2, 1.1)) // 2 * 2
        s = sum(R.random() < .06 for _ in range(c))
        out[path] = (c, t, round(bt * q * R.uniform(.7, 1)), bt, s, int(R.random() < .3 and c < t) * R.randint(1, 3))
    names = [a + n + x for a in adj for n in noun for x in ent]
    for n in sorted(R.sample(names, 3000)):
        add(f'app/Entities/{n}.php', 'Entities')
    while len(out) < 60000:
        d = R.choices(dirs, weight)[0]
        k = R.choice(kinds)
        p = f'app/{d}/{R.choice(subs)}/{R.choice(adj)}{R.choice(noun)}{k}.php'
        if p not in out:
            add(p, d)
    return out


def class_name(path):
    return "\\".join(["App", *Path(path).with_suffix("").parts[1:]])


def source(path, numbers):
    """A class with `lines` statements, of which hit(1) and hit(0) cover `covered`, and so on for sides."""
    covered, lines, sides_covered, sides, _, _ = numbers
    space, _, name = class_name(path).rpartition("\\")
    branches = sides // 2
    half = sides - sides_covered if covered == lines else sides_covered % 2
    both = (sides_covered - half) // 2
    hit = ["$v > 0 ? 1 : 2"] * both + ["$v > -1 ? 1 : 2"] * half
    missed = ["$v > 0 ? 1 : 2"] * (branches - both - half)
    assert both >= 0 and (covered or not hit) and (lines > covered or not missed), (path, numbers)

    def method(name, count, terms):
        if not count:
            return []
        rows = [["$v + 3 * $v - 7"] for _ in range(count)]
        for at, term in enumerate(terms):
            rows[at % count].append(f"({term})")
        body = [f"        $this->total = {' + '.join(row)};" for row in rows]
        return [f"    public function {name}(int $v): void", "    {", *body, "    }"]
    return "\n".join(["<?php", "", f"namespace {space};", "", f"final class {name}", "{", "    private int $total = 0;",
                      *method("hit", covered, hit), *method("miss", lines - covered, missed), "}", ""])


def shown_file():
    """Source and problem mutants of the file in the file-screen samples, read from the sample's HTML."""
    page = (SAMPLE / "file-mutants-on.html").read_text()
    text = lambda s: html.unescape(re.sub(r"<[^>]+>", "", s))
    lines = [text(m) for m in re.findall(r'<div class="ln [^>]*>.*?<code>(.*?)</code>', page)]
    mutants = []
    for status, original, replacement, rest in re.findall(
            r'<div class="note mu[^>]*>.*?<b>(\w+)</b></p><code>(.*?)<s>→</s>(.*?)</code>(.*?)</div>', page):
        mutants.append({"original": text(original), "replacement": text(replacement), "status": status,
                        "unexecuted": "no usable" in rest, "tests": 0 if status == "no_tests" else int(re.search(r"(\d+) tests", rest)[1])})
    assert len(lines) == 56 and len(mutants) == 12
    return "\n".join(lines) + "\n", mutants


def make(root, files, extension, ptest, mutants_tool, stale=False):
    """Writes the project, records its coverage, and stores its mutation results."""
    if root.exists():
        shutil.rmtree(root)
    shown, shown_mutants = shown_file()
    (root / "tests").mkdir(parents=True)
    (root / "ptest.toml").write_text(f'sources = ["app"]\nextension = "{extension}"\ntimeout = 3600\n')
    wanted, hits = [], []
    for path, numbers in files.items():
        file = root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        if path == SHOWN:
            # the same lines with another number inside apply(): the function changes after it was recorded
            file.write_text(shown.replace("= 59;", "= 58;") if stale else shown)
            wanted.append({"file": path, "mutants": shown_mutants})
            continue
        file.write_text(source(path, numbers))
        if numbers[0]:
            hits.append([path, class_name(path)])
        wanted.append({"file": path, "survived": numbers[4], "no_tests": numbers[5]})
    (root / "hits.json").write_text(json.dumps(hits))
    (root / "tests/all.php").write_text('''<?php
namespace Tests;
#[\\Ptest\\Test]
function every_file(): void
{
    ini_set('memory_limit', '-1');
    foreach (json_decode(file_get_contents('hits.json')) as [$path, $class]) {
        require_once $path;
        (new $class)->hit(1);
        (new $class)->hit(0);
    }
    \\Ptest\\assert_eq(1, 1);
}
''')
    if SHOWN in files:
        (root / "tests/area0.php").write_text("<?php\nnamespace Tests\\Http\\Area0;\n" + "".join(f'''
#[\\Ptest\\Test]
function area0_with_{n}(): void
{{
    require_once '{SHOWN}';
    $service = new \\App\\Services\\Service002;
    $service->apply({max(n, 1)});
    \\Ptest\\assert_eq('none', $service->notes());
}}
''' for n in (0, 1, 4, 9, 23, 41, 60)))
    env = dict(os.environ, XDEBUG_MODE="off")
    subprocess.run([ptest, "run", "--coverage"], cwd=root, env=env, check=True, stdout=subprocess.DEVNULL)
    (root / "wanted.json").write_text(json.dumps(wanted))
    stamp = lambda text: subprocess.check_output(["date", "-d", text, "+%s"], text=True).strip()
    subprocess.run([mutants_tool, root, root / "wanted.json", stamp(JUDGED_AT)], check=True)
    for file in (root / ".ptest/coverage").iterdir():
        os.utime(file, (int(stamp(COVERED_AT)),) * 2)
    if stale:
        (root / SHOWN).write_text(shown)
