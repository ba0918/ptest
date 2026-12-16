# Changelog

User-visible changes to ptest are recorded here by release.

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

[0.1.0]: https://github.com/ba0918/ptest/releases/tag/v0.1.0
