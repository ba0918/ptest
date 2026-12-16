# ptest

English | [日本語](README.ja.md)

> **No release yet.** The install commands below work once the first release (v0.1.0) is published on
> GitHub Releases. Until then, build the binary from this repository with
> `cargo build --release --target x86_64-unknown-linux-musl`.

ptest is a test runner for PHP. A test is a PHP function marked with `#[Test]`; ptest finds the tests, runs
them in parallel php workers, and reports the results as text or as JSONL for machines.

- Per-test line and branch coverage (`ptest run --coverage`), and its breakdown by file (`ptest coverage`)
- Running only the tests that a change can affect (`ptest run --affected`)
- Mutation testing (`ptest mutate`), fuzzing (`ptest fuzz`), and property-based tests
- Coverage of other php processes that the tests start, php inside containers, and long-running `php -S`
  servers

The assertion functions and attributes are built into ptest; nothing is added to your composer dependencies.
Apart from `ptest setup`, the output of ptest is currently written in Japanese.

## Requirements

- Linux on x86_64 or aarch64
- PHP 8.5 or later (the CLI)
- For coverage, `--affected`, `ptest mutate`, and `ptest fuzz`: a C compiler (`cc`) and `php-config` of that
  php, which `ptest setup` uses to build the ptest extension

When a test starts php threads (with the parallel extension, for example), only the thread that php started in is
recorded: code that runs in the other threads is not in the coverage, and a mutant in code that runs only there is
reported as having no tests. When a test starts a thread in a run with coverage, `--affected`, `ptest mutate`, or
`ptest fuzz`, ptest says so once per run.

## Install

### The binary

ptest is a statically linked binary that runs on any Linux and inside any Linux container image.

With [mise](https://mise.jdx.dev/):

```sh
mise use -g github:ba0918/ptest
```

Or download it from GitHub Releases:

```sh
curl -fsSL https://github.com/ba0918/ptest/releases/download/v0.1.0/ptest-0.1.0-x86_64-unknown-linux-musl.tar.gz \
  | tar -xz -C /usr/local/bin ptest
```

For aarch64, replace `x86_64` with `aarch64`. Each archive has a `.sha256` file next to it. In a Docker image,
put the binary in the image the same way.

### The ptest extension: `ptest setup`

Coverage, `--affected`, `ptest mutate`, and `ptest fuzz` need the ptest extension, a PHP extension written in C.
Run `ptest setup` in the project root. It builds the extension source embedded in ptest for the php that runs
your tests and places it under `.ptest/ext/`. It does not touch the php settings or the php extension directory.
Like the other commands, it reads the configuration first, so the tests directory (`tests/` unless `ptest.toml`
says otherwise) must exist.

```sh
cd your-project
mkdir -p tests
ptest setup
```

`ptest setup` also creates a `ptest.toml` with every setting commented out, if there is none. After upgrading
ptest, run `ptest setup` again.

When the tests use php inside a container, run `ptest setup --output .ptest/share/ptest.so` inside that
container to place the extension for its php.

### Skills for coding agents

The skills `ptest` (how to write, run, and read tests) and `ptest-install` (how to install ptest into a
project, including Docker images and servers in containers) can be installed with
[APM](https://github.com/microsoft/apm):

```sh
cd your-project
apm install --target claude,opencode ba0918/ptest
```

## Quick start

Create a project with a source file and a test.

```php
<?php
// src/price.php

function with_tax(int $price): int
{
    return intdiv($price * 110, 100);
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
function adds_ten_percent_tax(): void
{
    assert_eq(110, \with_tax(100));
}
```

Then run the tests, and run them again with coverage.

```sh
ptest setup
ptest run
ptest run --coverage
```

`ptest --help` lists the commands, the attributes, and the assertion functions.

### PHPStan and IDEs

The `Ptest\` functions and attributes are not in `vendor/`. To show them to static analysis and code completion,
add `.ptest/lib/current` to the tool's settings. For PHPStan:

```neon
parameters:
  scanDirectories:
    - .ptest/lib/current
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your
option.
