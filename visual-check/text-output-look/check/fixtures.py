"""Make the projects whose output is compared with the samples.

usage: fixtures.py few|many|mutate <dir> [extension.so]

few:    examples/basic with add_sums_the_amounts made to fail (mock-D).
many:   120 test files, 912 tests, 2 failures and 5 skips, workers 10, each test
        sleeping 50 ms so the run lasts a few seconds (scale-run-*).
mutate: sources with survived and no_tests mutants among about 1200 killed
        ones, workers 10 (scale-mutate-*). Needs the built ptest extension.
"""
import os
import shutil
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.normpath(os.path.join(HERE, "..", "..", ".."))

AREAS = ["Feature\\Auth", "Feature\\Billing", "Unit\\Domain\\Order", "Unit\\Domain\\Money", "Feature\\Api\\Users",
         "Unit\\Support", "Feature\\Admin", "Unit\\Domain\\Cart", "Feature\\Api\\Orders", "Unit\\Mail"]
NAMES = ["Login", "Register", "Invoice", "Refund", "Show", "Index", "Update", "Delete", "Policy", "Notify", "Export",
         "Import"]
TESTS = ["guest_is_redirected", "valid_input_is_saved", "total_includes_tax", "duplicate_email_is_rejected",
         "admin_can_see_the_list", "page_is_paginated", "missing_record_returns_404", "export_is_written"]

HEADER = """<?php

declare(strict_types=1);

namespace {ns};

use Ptest\\{{Skip, Test}};

use function Ptest\\assert_same;

"""


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def few(root):
    shutil.copytree(os.path.join(REPO, "examples", "basic"), root, ignore=shutil.ignore_patterns(".ptest"))
    path = os.path.join(root, "tests", "Unit", "MoneyTest.php")
    with open(path, encoding="utf-8") as f:
        text = f.read()
    write(path, text.replace("assert_same(300, (new Money(100))", "assert_same(301, (new Money(100))"))


def many(root):
    write(os.path.join(root, "ptest.toml"), 'tests = ["tests"]\nworkers = 10\n')
    index = 0
    for a, area in enumerate(AREAS):
        for n, name in enumerate(NAMES):
            ns = f"Tests\\{area}\\{name}"
            count = 8 if index < 72 else 7
            body = HEADER.format(ns=ns)
            for t in range(count):
                test = TESTS[t]
                fails = (index == 14 and test == "total_includes_tax") or (index == 40 and test == "valid_input_is_saved")
                skip = index in (3, 22, 51, 77, 90) and t == count - 1
                if skip:
                    body += "#[Skip('まだ作っていない')]\n"
                body += f"#[Test]\nfunction {test}(): void\n{{\n    usleep(50000);\n"
                if fails and index == 14:
                    body += "    $invoice = 1000;\n    assert_same(1100, $invoice);\n"
                elif fails:
                    body += "    $saved = 2;\n    assert_same(3, $saved);\n"
                else:
                    body += "    assert_same(1, 1);\n"
                body += "}\n\n"
            write(os.path.join(root, "tests", *area.split("\\"), f"{name}Test.php"), body)
            index += 1


MONEY = """<?php

declare(strict_types=1);

namespace App\\Domain;

final class Money
{
    public function __construct(public readonly int $amount)
    {
    }

    public function plus(Money $other): Money
    {
        return new Money($this->amount + $other->amount);
    }

    public function minus(Money $other): Money
    {
        return new Money($this->amount - $other->amount);
    }

    public function half(): int
    {
        return intdiv($this->amount, 2);
    }

    public function isLarge(): bool
    {
        return $this->amount > 1000;
    }
}
"""

INVOICE = """<?php

declare(strict_types=1);

namespace App\\Billing;

final class Invoice
{
    public static function roundDown(int $total): int
    {
        $fraction = $total % 100;

        return $total - $fraction;
    }
}
"""

CONTROLLER = """<?php

declare(strict_types=1);

namespace App\\Http\\Controllers;

final class OrderController
{
    public static function index(int $perPage): array
    {
        $pages = [];

        return ['per_page' => $perPage + 0, 'pages' => $pages];
    }
}
"""


def mutate(root, extension):
    write(os.path.join(root, "ptest.toml"),
          f'tests = ["tests"]\nsources = ["src"]\nbootstrap = "tests/bootstrap.php"\nworkers = 10\nextension = "{extension}"\n')
    write(os.path.join(root, "tests", "bootstrap.php"), """<?php

declare(strict_types=1);

spl_autoload_register(static function (string $class): void {
    if (str_starts_with($class, 'App\\\\')) {
        require __DIR__ . '/../src/' . str_replace('\\\\', '/', substr($class, 4)) . '.php';
    }
});
""")
    write(os.path.join(root, "src", "Domain", "Money.php"), MONEY)
    write(os.path.join(root, "src", "Billing", "Invoice.php"), INVOICE)
    write(os.path.join(root, "src", "Http", "Controllers", "OrderController.php"), CONTROLLER)
    write(os.path.join(root, "tests", "Unit", "Domain", "MoneyTest.php"), HEADER.format(ns="Tests\\Unit\\Domain\\Money") + """use App\\Domain\\Money;

#[Test]
function large_amount_is_large(): void
{
    assert_same(true, (new Money(2000))->isLarge());
}

#[Test]
function plus_and_minus(): void
{
    assert_same(300, (new Money(100))->plus(new Money(200))->amount);
    assert_same(100, (new Money(300))->minus(new Money(200))->amount);
    assert_same(50, (new Money(100))->half());
}
""")
    write(os.path.join(root, "tests", "Feature", "Api", "Orders", "OrderTest.php"),
          HEADER.format(ns="Tests\\Feature\\Api\\Orders") + "use App\\Http\\Controllers\\OrderController;\n\n" + "".join(
              f"#[Test]\nfunction {name}(): void\n{{\n    assert_same(20, OrderController::index(20)['per_page']);\n}}\n\n"
              for name in ["page_is_paginated", "first_page_is_shown", "per_page_is_kept", "empty_list_is_shown"]))
    # Many killed mutants: 40 files of 10 functions with 3 operators each, every test sleeping 20 ms
    for f in range(40):
        area = AREAS[f % len(AREAS)]
        ns = "App\\" + area.replace("Feature\\", "").replace("Unit\\", "")
        name = f"{NAMES[f % len(NAMES)]}{f}"
        src = f"<?php\n\ndeclare(strict_types=1);\n\nnamespace {ns};\n\nfinal class {name}\n{{\n"
        tests = HEADER.format(ns=f"Tests\\{area}\\{name}") + f"use {ns}\\{name};\n\n"
        for k in range(10):
            src += f"    public static function calc{k}(int $a, int $b): int\n    {{\n        return $a * 3 + $b - {k + 1};\n    }}\n\n"
            tests += (f"#[Test]\nfunction calc{k}_is_right(): void\n{{\n    usleep(20000);\n"
                      f"    assert_same({7 * 3 + 5 - k - 1}, {name}::calc{k}(7, 5));\n}}\n\n")
        src += "}\n"
        write(os.path.join(root, "src", *ns.split("\\")[1:], f"{name}.php"), src)
        write(os.path.join(root, "tests", *area.split("\\"), f"{name}Test.php"), tests)


def main():
    kind, root = sys.argv[1], sys.argv[2]
    if os.path.exists(root):
        shutil.rmtree(root)
    if kind == "few":
        few(root)
    elif kind == "many":
        many(root)
    else:
        mutate(root, sys.argv[3])


if __name__ == "__main__":
    main()
