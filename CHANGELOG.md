# Changelog

User-visible changes to ptest are recorded here by release.

## [0.3.0]

If you use the PHP extension, run `ptest setup` after upgrading. The extension must match the ptest binary, including inside containers.

### Breaking changes

- `ptest mutate` now reports `no_record` when a test passed but another process returned no records with the mutant active, returned records on retry without the mutant, and no other test detected it. Previously this counted as `killed` (`crash`). Update JSONL consumers to handle the new status and include `summary.no_record` when totaling mutants. It does not change the exit code. Raising `record_wait` may let ptest judge these mutants.
- In `ptest mutate`, tests that start or call another process lose the extra second previously added to their time limit. They now get ten times their measured time plus 0.1 seconds, capped by `timeout`, like other tests.

### New features

- `ptest --version` prints the version of the running binary.
- The new command `ptest dashboard` starts a local web page that shows saved coverage and `ptest mutate` results on the source code: uncovered lines, uncovered sides of branches, and mutants that no test detected. Run it after `ptest run --coverage` and `ptest mutate`, open the printed URL, and press Ctrl-C to stop it. It only shows results and does not run tests; reload the page after recording new ones. It listens on `127.0.0.1` only, on a free port or the one given with `--port`, and does not need the PHP extension. In a terminal, it shows how many files it has processed until the URL appears.
- `ptest mutate` now saves its results under `.ptest/` for the dashboard. Its output, exit code and choice of mutants do not depend on the saved results. A run that stops with an error leaves them as they were.
- Coverage, `--affected`, `ptest mutate` and `ptest fuzz` now follow requests into php-fpm, as they already did for `php -S`. Start it with `php-fpm -d extension=... -d ptest.share=...`; the same settings in `php.ini` or `conf.d` also work, but `ptest.share` in the pool configuration does not. Every kind of pool and `pm.max_requests` are supported. The `ptest-install` skill has the steps.
- `ptest mutate` stops before running any mutant when a php-fpm pool had only one process running at a request that ran a target mutant, as a hanging mutant could then hide later results. With `isolate_files = true` the check is made for each test file, so mutants of earlier test files may already have run. Use `pm = static` with `pm.max_children` of at least 2, or `pm = dynamic` with `pm.start_servers` of at least 2. A `static` pool that has served two requests at once is not stopped, so that `pm.max_requests` can replace its processes.
- The new setting `record_wait` in `ptest.toml` (whole seconds, default 1) sets how long ptest waits at the end of a test for the records of other processes. Raise it when a server keeps working for more than a second after it has responded, for example after `fastcgi_finish_request()`; until now such tests stopped the run with `error[process]`. ptest goes on as soon as the records are there.
- php-fpm writes a line containing `ptest:` to the PHP log, once per process, when it cannot return records because `ptest.share` is set only in the pool configuration or because the pool user cannot write to the shared directory. The `error[process]` message names the same causes.
- During `ptest mutate`, a server (`php -S` or php-fpm) makes a mutant active, applies its time limit and writes a record only for requests that the current run issued. Before, any client that could reach the server could make it do so with an `X-Ptest` header.
- `php -S` now returns records when `variables_order` in the PHP settings leaves out `S` (for example `GPC`). Before, such a run stopped with `error[process]`.
- The time a property test spends waiting for the records of another process no longer counts against its time limit. Before, it did, but each wait also left the test at least 2 more seconds, so later trials and shrinking could run past the limit. They now have exactly the time that was left before the wait.
- The new setting `isolate_files = true` in `ptest.toml` runs each test file in a new PHP worker, in `ptest run` and `ptest mutate`. Use it when several files in `sources` declare a class of the same name and different test files need different ones. `workers` then limits how many test files run at once, and `PTEST_WORKER` stays between 1 and `workers`. It makes runs slower. `ptest mutate` then finishes one test file, including its mutants, before the same worker number starts the next, so a bootstrap file may recreate a database for each `PTEST_WORKER`. If a mutant leaves changed rows or files behind, tests in later files can fail in `ptest mutate` only; reset that data in the bootstrap file or in the tests. Browser tests and `ptest fuzz` are not affected.
- `ptest run` and `ptest mutate` warn with `warning[duplicate_source_name]` (a `notice` line in JSONL) when several files in `sources` declare a class, interface, trait, enum or function of the same name. Results and exit codes do not change.
- The new setting `sources_exclude` in `ptest.toml` leaves files and directories out of `sources`, written like `affected_watch`. They still run, but coverage, `ptest mutate` and `ptest fuzz` ignore them, and `--affected` does not select tests when they change.

### Fixes and performance

- A destructor that changes `error_reporting` during garbage collection can no longer suppress warnings in the next test.
- When a discarded property test trial releases an exception whose destructor throws, ptest runs the registered cleanup and reports a cleanup failure instead of losing the PHP worker.
- If a child exits without returning a result, ptest preserves trailing output bytes that resemble the start of an output separator.
- `ptest mutate --since` now finds changes in paths containing control characters or non-UTF-8 bytes.
- A mutation worker stops if its coverage file already exists, preserving the existing records.
- When showing a failure, ptest skips source excerpts from devices and named pipes so it can finish reporting without waiting for a writer.
- Updating saved failures is faster for suites with many `#[CasesFrom]` providers and previous failures.
- `ptest coverage` and `ptest mutate` given a directory now also select files that links under it point to. Before, a linked file outside the directory was left out.
- When the extension cannot write records, for example because no space is left, `error[process]` now names that as the cause.
- The released binaries parse PHP sources faster on machines with several CPU cores. In a project with about 1,900 source files, `ptest list`, `ptest coverage` and `ptest run --affected` with nothing changed took less than half as long, and `ptest run --coverage` and `ptest mutate` about a fifth less time. Output does not change, and you do not need to do or set anything. The ptest process itself uses more memory: up to about 25 MB more at its peak in that project.
- The coding-agent skills cover php-fpm, `record_wait` and the changes above. Reinstall them with APM to update.

## [0.2.1]

If you use the PHP extension, run `ptest setup` after upgrading. The extension must match the ptest binary, including inside containers.

- `ptest mutate` no longer fails in projects with browser tests. It does not run tests in `browser.directory` and reports how many were left out (`browser_tests_not_run` in the JSONL summary). Mutants reached only by browser tests are reported as `no_tests`.
- `ptest fuzz` no longer fails on property tests that use `\Ptest\browser()`. It leaves out tests in `browser.directory` and reports how many (`browser_tests_not_run` in the JSONL summary). `ptest run` still runs them.
- Failures caused by an exception now list its previous exceptions (`getPrevious()`): `caused by:` in text output and `previous` in JSONL. Up to 10 are listed, with long messages shortened; `previous_stopped` in JSONL tells when more were left out.
- An exception with a negative or oversized line number no longer aborts the run. It is reported as an ordinary failure without that location.
- ptest now works with a PHP that prints a startup warning, such as an extension in its settings that cannot be loaded. Before, every command stopped with `cannot parse version output`.
- `ptest setup --output` refuses a settings file that PHP reads even when PHP prints a startup warning. Before, with the `parallel` extension loaded, it could overwrite the first settings file with the built extension.
- `ptest setup` builds the extension when a PHP header path reported by `php-config` contains spaces.
- When PHP cannot load the extension that `ptest setup` built, the error shows the reason PHP gave, the PHP version and the `php-config` version.
- The coding-agent skills quote the English messages that ptest prints. Reinstall them with APM to update.

## [0.2.0]

If you use the PHP extension, run `ptest setup` after upgrading. The extension must match the ptest binary, including inside containers.

### Browser tests

- Write Chromium tests in PHP with `\Ptest\browser()`. Enable `[browser]` in `ptest.toml` and place tests in `tests/Browser/`. Only browser tests require Node.js, Playwright and Chromium. See the [setup example](README.md#browser-tests).
- Locate elements by role, label, text, test ID or CSS. Use `expect*` to retry a check, `assert*` to check immediately, and `waitFor*` to wait without recording an assertion. `expectHttpStatus` checks the response triggered by an action.
- ptest starts the PHP server and gives each test a fresh browser context. Browser tests run after ordinary PHP tests, with one worker by default. Use `PTEST_BROWSER_ID` to separate application data when running in parallel. Requests to other origins are blocked unless explicitly allowed.
- Use `--browser-resident` to reuse Chromium and the PHP servers between runs. Stop them with `ptest browser stop` or let them shut down after five idle minutes.
- `--coverage` and `--affected` include PHP requests handled by the managed server. Failed browser tests in text output also show HTTP 4xx and 5xx responses observed during the test.

### Failure diagnostics

- Add `--diagnostics source` to `ptest run --format jsonl` with `--coverage` or `--affected` to include excerpts of executed PHP functions in failed test records. Browser failures also include the current step, page path, request history and a page excerpt when available.
- Use `--compare <ID>` to prioritize code reached by the failing test but not by a passing example. `--source-bytes` controls the excerpt budget.

### Performance

- Reduced repeated work when planning test runs and collecting and saving coverage, especially for parameterized tests.

## [0.1.0]

Initial release of ptest, a PHP test runner distributed as a standalone binary.

### Test execution

- `ptest run` executes PHP functions marked with `#[Ptest\Test]` across parallel PHP workers, and `ptest list` discovers and lists tests without running PHP test code. Supports PHP 8.5 and later (including PHP 8.6 and ZTS builds) via the CLI.
- Supports parameterized tests (`#[Cases]`, `#[CasesFrom]`), separate-process tests (`#[Isolated]`), expected exceptions (`#[Throws]`), `#[BeforeEach]` functions running before each test in the same file, reverse-order teardown (`Ptest\cleanup()`), typed per-test context (`Ptest\context()`), and property-based tests accepting `Ptest\Draw`.
- Bundles the `Ptest\` assertion functions (`assert_eq`, `assert_ne`, `assert_same`, `assert_true`, `assert_false`, `assert_null`, `assert_throws`, `assert_no_exception`, `fail`) and attributes inside the binary, requiring no Composer dependencies.
- Outputs results in English as human-readable text (including structured diffs for arrays, objects, and multi-line strings with surrounding source lines) or machine-readable JSONL (`--format jsonl`), preserving user-supplied strings as written.

### Coverage, affected tests, mutation testing, and fuzzing

- `ptest run --coverage` collects per-test line and branch coverage, and `ptest coverage` reports file-level uncovered lines and branch sides from saved coverage.
- `ptest run --affected` runs only the tests that can be affected by current source changes.
- `ptest mutate` runs mutation testing (with `ptest accept` to record accepted mutants), and `ptest fuzz` runs coverage-guided fuzzing using property-based tests.
- Supports collecting coverage and running mutation testing across child PHP processes, PHP inside containers, and long-running `php -S` servers via `\Ptest\php_args()` and `\Ptest\process_headers()`.
- These features use the ptest C extension installed by `ptest setup`. When a test starts PHP threads, only the initial thread is recorded; ptest prints a notice once per run when additional threads are started during an instrumented run.

### Installation and tooling

- Distributed on GitHub Releases as statically linked Linux binaries for `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` (with `.sha256` checksums), and installable via mise (`github:ba0918/ptest`).
- `ptest setup` builds the embedded extension source for the project's PHP into `.ptest/ext/` and creates a commented-out `ptest.toml` template if none exists, without modifying PHP settings or the PHP extension directory. For PHP inside containers, `ptest setup --output .ptest/share/ptest.so` builds the extension for the container's PHP.
- Exports the bundled PHP library to `.ptest/lib/current` so PHPStan and IDEs can resolve `Ptest\` symbols.
- Provides coding-agent skills (`ptest` and `ptest-install`) installable with APM (`apm install --target claude,opencode ba0918/ptest`).

[0.3.0]: https://github.com/ba0918/ptest/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/ba0918/ptest/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/ba0918/ptest/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/ba0918/ptest/releases/tag/v0.1.0
