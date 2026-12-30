# ptest

English | [日本語](README.ja.md)

ptest is a test runner for PHP. A test is a plain PHP function marked with `#[Test]`; ptest discovers tests, runs
them in parallel PHP workers, and prints results in English as human-readable text or as JSONL (`--format jsonl`) for
machines.

- Structured failure diffs for arrays, objects, and multi-line strings, with surrounding source lines
- Per-test line and branch coverage (`ptest run --coverage`) and file-level uncovered locations (`ptest coverage`)
- Running only the tests that a change can affect (`ptest run --affected`)
- Mutation testing (`ptest mutate`), coverage-guided fuzzing (`ptest fuzz`), and property-based tests (`Ptest\Draw`)
- A local dashboard that shows coverage and mutation results on the source code (`ptest dashboard`)
- Coverage and mutation testing across child PHP processes, PHP inside containers, and long-running `php -S` and php-fpm servers
- Built-in assertion functions and attributes bundled in the binary; nothing is added to your Composer dependencies

## Requirements

- Linux on x86_64 or aarch64
- PHP 8.5 or later (CLI; supports both NTS and ZTS)
- For coverage, `--affected`, `ptest mutate`, and `ptest fuzz`: a C compiler (`cc`) and `php-config` for that PHP,
  which `ptest setup` uses to build the ptest extension

When a test starts PHP threads (with the `parallel` extension, for example), only the thread that PHP started in is
recorded: code that runs in other threads is excluded from coverage, and a mutant in code that runs only there is
reported as having no tests. When a test starts a thread in a run with coverage, `--affected`, `ptest mutate`, or
`ptest fuzz`, ptest prints a notice once per run.

## Install

### The binary

ptest is a statically linked binary that runs on any Linux and inside any Linux container image.

With [mise](https://mise.jdx.dev/):

```sh
mise use -g github:ba0918/ptest
```

Or download it from GitHub Releases:

```sh
curl -fsSL https://github.com/ba0918/ptest/releases/download/v0.3.0/ptest-0.3.0-x86_64-unknown-linux-musl.tar.gz \
  | tar -xz -C /usr/local/bin ptest
```

For aarch64, replace `x86_64` with `aarch64`. Each archive has a `.sha256` file next to it. In a Docker image,
put the binary in the image the same way.

The ptest extension and coding-agent skills below are optional and not required for plain `ptest run`; you can jump straight to [Quick start](#quick-start).

### The ptest extension: `ptest setup`

Coverage, `--affected`, `ptest mutate`, and `ptest fuzz` need the ptest extension, a PHP extension written in C.
Run `ptest setup` in the project root. It builds the extension source embedded in ptest for the PHP that runs
your tests and places it under `.ptest/ext/`. It does not touch PHP settings or the PHP extension directory.
Like the other commands, it reads the configuration first, so the tests directory (`tests/` unless `ptest.toml`
says otherwise) must exist.

```sh
cd your-project
mkdir -p tests
ptest setup
```

`ptest setup` also creates a `ptest.toml` with every setting commented out, if there is none. After upgrading
ptest, run `ptest setup` again.

When the tests use PHP inside a container, run `ptest setup --output .ptest/share/ptest.so` inside that
container to place the extension for its PHP.

### Skills for coding agents

The skills `ptest` (how to write, run, and read tests) and `ptest-install` (how to install ptest into a
project, including Docker images and servers in containers) can be installed with
[APM](https://github.com/microsoft/apm):

```sh
cd your-project
apm install --target claude,opencode ba0918/ptest
```

## Quick start

Create a source file and a test file:

```php
<?php
// src/price.php

function invoice(int $subtotal): array
{
    $tax = intdiv($subtotal * 10, 100);
    return [
        'subtotal' => $subtotal,
        'tax' => $tax,
        'total' => $subtotal + $tax,
    ];
}
```

```php
<?php
// tests/PriceTest.php

namespace Tests;

use Ptest\Test;

use function Ptest\assert_eq;

require_once __DIR__ . '/../src/price.php';

#[Test]
function calculates_invoice_with_ten_percent_tax(): void
{
    assert_eq(['subtotal' => 100, 'tax' => 10, 'total' => 110], \invoice(100));
}
```

Run the test:

```sh
ptest run
```

```text
 All tests passed in 1 file

 1 test  1 passed  0 failed  0 skipped  0 not run   12.4 ms  workers 1
 deprecations: 0  non-fatal warnings and notices: 0
```

To collect coverage as well, build the extension once and run with `--coverage`:

```sh
ptest setup
ptest run --coverage
```

If `src/price.php` calculates 8% tax instead of 10%, `ptest run` prints a structured diff and the failing source
location:

```text
 ✗ tests/PriceTest.php                         1 test  ✗ 1

── Failure ──────────────────────────────────────────────

 ✗ Tests\calculates_invoice_with_ten_percent_tax  tests/PriceTest.php:13
   assert_eq: values are not equal
   - Expected
   + Actual
     [
       'subtotal' => 100,
   -   'tax' => 10,
   -   'total' => 110,
   +   'tax' => 8,
   +   'total' => 108,
     ]

   at tests/PriceTest.php:15
      13 │ function calculates_invoice_with_ten_percent_tax(): void
      14 │ {
   ➜  15 │     assert_eq(['subtotal' => 100, 'tax' => 10, 'total' => 110], \invoice(100));
      16 │ }

   Stack trace
   tests/PriceTest.php:15 Tests\calculates_invoice_with_ten_percent_tax

 1 test  0 passed  1 failed  0 skipped  0 not run   14.2 ms  workers 1
 deprecations: 0  non-fatal warnings and notices: 0
```

`ptest --help` lists the commands, attributes, and assertion functions.

### Viewing the results in a browser

Record the results, then start the dashboard:

```sh
ptest run --coverage
ptest mutate
ptest dashboard
```

`ptest dashboard` prints a `http://127.0.0.1:<port>/` URL. Open it to browse the directories and files, and to see
uncovered lines, uncovered sides of branches, and the mutants that no test detected on the source code. Select a line to
list the tests that ran it. Without `ptest mutate`, the dashboard shows coverage only.

The dashboard only shows saved results; it does not run tests. Rerun `ptest run --coverage` or `ptest mutate` and reload
the page to see new results. It accepts connections only from the same machine. Use `--port <number>` to choose the port,
and press Ctrl-C to stop it.

### PHPStan and IDEs

The `Ptest\` functions and attributes are not in `vendor/`. To expose them to static analysis and code completion,
add `.ptest/lib/current` to the tool's settings. For PHPStan:

```neon
parameters:
  scanDirectories:
    - .ptest/lib/current
```

## Browser tests

To drive Chromium from PHP, install Node.js and run these commands in the project root.
Plain PHP tests and `ptest list` do not need a browser.

```sh
npm install -D playwright
npx playwright install chromium
mkdir -p public tests/Browser src
```

Add `[browser]` on its own line at the end of `ptest.toml`. By default ptest serves
`public/` with `php -S` and runs `tests/Browser/` after the ordinary tests.
For a new project, create these two files:

```php
<?php
// public/index.php
echo '<h1>Welcome</h1>';
```

```php
<?php
// tests/Browser/Home.php
#[\Ptest\Test]
function home_page(): void
{
    $page = \Ptest\browser();
    $page->visit('/');
    $page->expectText('h1', 'Welcome');
}
```

Target the element whose text you want to see. Text checks use the selected HTML
element's `innerText`, which can include text from a child with `opacity: 0`.
If the heading fades in a status label, use `$page->locator('h1 .status')->expectText('Ready')`
to wait for the label itself.

Run `ptest run tests/Browser`. After it passes, change the expected text to `Hello`
and run again. The failure shows the actual text and summarizes any HTTP 4xx or 5xx
responses. To see the page excerpt, request history and executed PHP functions, run:

```sh
ptest setup
ptest run tests/Browser --coverage --format jsonl --diagnostics source
```

`--diagnostics source` requires `--format jsonl` and either `--coverage` or `--affected`.
Only diagnostics accept `--compare <ID>` and `--source-bytes <count>`.
Use `--browser-resident` to reuse Chromium and the PHP servers between runs;
`ptest browser stop` stops them. See [browser tests](docs/spec/browser.md) for
locators, waits, HTTP assertions and worker isolation.

## How ptest differs from PHPUnit

ptest does not aim for compatibility with existing PHPUnit test suites. The main differences in day-to-day usage are:

| Area | PHPUnit | ptest |
|---|---|---|
| Test structure | Methods on `TestCase` subclasses | Plain functions marked with `#[Ptest\Test]` |
| Discovery | Filename and method-name conventions, or `#[Test]` method attributes | Static scan of `.php` files under `tests/` for `#[Test]` functions |
| Dependencies & config | Composer package or PHAR; optional `phpunit.xml` | Standalone binary with built-in `Ptest\` library; optional `ptest.toml` and `bootstrap` (defaults to `vendor/autoload.php` if present) |
| Assertions | `$this->assert*()` methods | `Ptest\assert_*()` functions (`assert_eq`, `assert_same`, `assert_throws`, etc.) |
| Setup & teardown | `setUp()` / `tearDown()` and properties on `$this` | `#[BeforeEach]` functions (run before each test in the same file), `Ptest\cleanup()`, and typed per-test `Ptest\context(ClassName::class)` |
| Data & isolation | `#[DataProvider]` and process isolation attributes | `#[Cases]`, `#[CasesFrom]`, and `#[Isolated]` |
| Coverage & analysis | Xdebug or PCOV for coverage; separate tools for mutation/fuzzing | ptest's own C extension (`ptest setup`) powers `--coverage`, `--affected`, `ptest mutate`, and `ptest fuzz` |
| Output & execution | Single-process by default; text/JUnit/etc. | Parallel PHP workers built in; text and `--format jsonl` output |

A few behavioral defaults to know when coming from PHPUnit:

- `assert_eq` compares scalars strictly (`===`), ignores associative array key order, and compares objects by class
  and property values; use `assert_same` for `===` (same object instance).
- A test that runs no assertion (without `#[Throws]`) fails as `no_assertion`.
- PHP warnings and notices fail the test by default (`fail_on_warning = true` in `ptest.toml`).
- Prepare per-worker state such as a test database in the `bootstrap` file, not lazily in the first test that uses it.
  Coverage of code that runs once is recorded only for the test that ran it, so `--affected` can miss the other tests
  that depend on it. When code executed during `bootstrap` changes, `--affected` selects every test whose coverage was
  saved before the change.
- Property-based tests are regular `#[Test]` functions taking a `Ptest\Draw` parameter, and `ptest fuzz` reuses the
  same tests.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your
option.
