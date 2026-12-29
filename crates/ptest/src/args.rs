//! コマンドライン引数の読み取り。

use std::ffi::{OsStr, OsString};
use std::num::{NonZeroU16, NonZeroUsize};
use std::path::PathBuf;

use ptest_core::problem::bytes_text;
use ptest_runner::property::parse_seed;

pub const USAGE: &str = "Usage:
  ptest run [path...] [--filter <string>] [--workers <count>] [--fail-fast] [--coverage | --affected] [--seed <seed> | --random-seed] [--format <text|jsonl>] [--verbose] [--browser-resident] [--diagnostics source [--compare <ID>] [--source-bytes <count>]]
  ptest browser stop
  ptest list [path...] [--filter <string>] [--format <text|jsonl>]
  ptest fuzz [path...] [--filter <string>] [--duration <duration>] [--workers <count>] [--format <text|jsonl>]
  ptest mutate [path...] [--id <mutant-id>]... [--since <commit>] [--workers <count>] [--seed <seed> | --random-seed] [--format <text|jsonl>] [--verbose]
  ptest accept <mutant-id>... --reason <reason> [--format <text|jsonl>]
  ptest coverage <file-or-directory>... [--format <text|jsonl>]
  ptest dashboard [--port <number>]
  ptest setup [--output <file>] [--format <text|jsonl>]
  ptest --version
  ptest --help";

/// `ptest --help` で、書式に続けて出すテストの書き方の一覧(ptest のライブラリの属性と関数)。
pub const WRITING: &str = "Writing tests (Ptest namespace; see functions.php and attributes.php in .ptest/lib/<version>/src/ for full signatures):
  #[Test]                         Mark a test function, optionally with a display name
  #[BeforeEach]                   Run before each test in the same file
  #[Cases([[args...], ...])]      Run once per argument list, using its key as the case name
  #[CasesFrom('function')]        Get cases from a provider function
  #[Throws(Exception::class)]     Expect this exception or a subclass
  #[Skip('reason')]               Skip the test
  #[Isolated]                     Run in a new process
  #[Runs(count)]                  Set the trial count for a property test
  assert_eq(expected, actual)     Compare values ignoring array key order and object identity
  assert_ne(expected, actual)     Expect unequal values under assert_eq semantics
  assert_same(expected, actual)   Require === (same instance for objects)
  assert_true(value)              Require === true
  assert_false(value)             Require === false
  assert_null(value)              Require null
  assert_throws(Type::class, fn)  Expect fn to throw this exception and return the exception
  assert_no_exception()           Count an assertion when testing only for the absence of exceptions
  fail(message)                   Fail the test immediately
  cleanup(fn)                     Register a callback after the test (last registered runs first)
  context(Type::class)            Return an instance scoped to this test
  Assertions accept an optional final failure message, except assert_no_exception and fail

Browser tests (Node.js, in the project root):
  npm install -D playwright
  npx playwright install chromium
  Add [browser] to ptest.toml. Put the site in public/ and tests using
  \\Ptest\\browser() in tests/Browser/. ptest starts php -S automatically.
  ptest run tests/Browser [--browser-resident]   Reuse servers and Chromium with the flag
  ptest browser stop                             Stop resident processes

Failure diagnostics:
  ptest setup
  ptest run --format jsonl --coverage --diagnostics source
  --diagnostics source requires --format jsonl and either --coverage or --affected.
  --compare <ID> and --source-bytes <count> require --diagnostics source.";

/// `ptest --help` で、テストの書き方の後に出す `--affected` の限界。
pub const AFFECTED: &str = "--affected cannot track changes in other processes started without php_args() or process_headers(), or in long-running CLI workers. Tests that use this code may be omitted even without a warning.";

/// 出力の形式(`--format`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Text,
    Jsonl,
}

/// PBT のテストの seed の決め方(`--seed`、`--random-seed`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SeedOption {
    /// 何も付けない。決まった既定の seed を使う。
    #[default]
    Default,
    /// `--seed` の値。
    Fixed(u64),
    /// `--random-seed`。実行のたびに新しく選ぶ。
    Random,
}

/// `ptest list` の引数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListArgs {
    pub paths: Vec<PathBuf>,
    pub filter: Option<String>,
    pub format: Format,
}

/// `ptest run` の引数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunArgs {
    pub resident: bool,
    pub source_bytes: Option<usize>,
    pub compare: Option<String>,
    pub paths: Vec<PathBuf>,
    pub filter: Option<String>,
    /// `--workers` の値。指定が無ければ設定の値を使う。
    pub workers: Option<NonZeroUsize>,
    pub format: Format,
    pub verbose: bool,
    /// 最初の失敗の後に、新しいテストを始めないか。
    pub fail_fast: bool,
    /// テスト単位のカバレッジを取るか。
    pub coverage: bool,
    /// 影響のあるテストだけを実行するか(`--affected`)。
    pub affected: bool,
    pub seed: SeedOption,
}

/// `ptest coverage` の引数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageArgs {
    /// 1つ以上のファイルかディレクトリ。
    pub paths: Vec<PathBuf>,
    pub format: Format,
}

/// `ptest dashboard` の引数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardArgs {
    /// `--port` の値。指定が無ければ空いているものを使う。
    pub port: Option<u16>,
}

/// `ptest mutate` の引数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutateArgs {
    pub paths: Vec<PathBuf>,
    /// `--id` の値(書いた順)。
    pub ids: Vec<String>,
    /// `--since` の値。
    pub since: Option<String>,
    /// `--workers` の値。指定が無ければ設定の値を使う。
    pub workers: Option<NonZeroUsize>,
    pub format: Format,
    pub verbose: bool,
    pub seed: SeedOption,
}

/// 読み取ったサブコマンド。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    BrowserStop,
    Fuzz(FuzzArgs),
    List(ListArgs),
    Run(RunArgs),
    Mutate(MutateArgs),
    Accept(AcceptArgs),
    Coverage(CoverageArgs),
    Dashboard(DashboardArgs),
    Setup(SetupArgs),
    Version,
    /// `--help`、`-h`、`help`。使い方を表示する。
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzArgs {
    pub paths: Vec<PathBuf>,
    pub filter: Option<String>,
    pub workers: Option<NonZeroUsize>,
    pub duration: Option<u64>,
    pub format: Format,
}

fn seconds(value: &str) -> Option<u64> {
    let (number, unit) = value.split_at_checked(value.len().checked_sub(1)?)?;
    let factor = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return None,
    };
    if !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number
        .parse::<u64>()
        .ok()?
        .checked_mul(factor)
        .filter(|&n| n > 0)
}

/// `ptest setup` の引数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupArgs {
    /// `--output` の値。拡張を既定の置き場所でなく、このファイルに置く。
    pub output: Option<PathBuf>,
    pub format: Format,
}

/// `ptest accept` の引数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptArgs {
    /// 記録する mutant の ID(書いた順)。
    pub ids: Vec<String>,
    /// `--reason` の値。無ければ `None`。
    pub reason: Option<String>,
    pub format: Format,
}

/// 引数の誤り。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError {
    /// 問題の説明と直し方。
    pub message: String,
    /// 誤りを出す形式。引数から `--format jsonl` が読み取れたときだけ JSONL。
    pub format: Format,
}

/// プログラム名を除いた引数を読む。
pub fn parse(args: &[OsString]) -> Result<Command, UsageError> {
    parse_command(args).map_err(|message| UsageError {
        message: format!("{message}\n{USAGE}"),
        format: requested_format(args),
    })
}

fn parse_command(args: &[OsString]) -> Result<Command, String> {
    let Some((subcommand, rest)) = args.split_first() else {
        return Err("Missing subcommand.".to_owned());
    };
    if subcommand == "help" || subcommand == "--help" || subcommand == "-h" {
        return Ok(Command::Help);
    }
    if subcommand == "--version" && rest.is_empty() {
        return Ok(Command::Version);
    }
    if subcommand == "browser" && rest.len() == 1 && rest[0] == "stop" {
        return Ok(Command::BrowserStop);
    }
    if subcommand == "list" {
        let options = parse_options(rest, Subcommand::List)?;
        if options.help {
            return Ok(Command::Help);
        }
        Ok(Command::List(ListArgs {
            paths: options.paths,
            filter: options.filter,
            format: options.format,
        }))
    } else if subcommand == "fuzz" {
        let options = parse_options(rest, Subcommand::Fuzz)?;
        if options.help {
            return Ok(Command::Help);
        }
        Ok(Command::Fuzz(FuzzArgs {
            paths: options.paths,
            filter: options.filter,
            workers: options.workers,
            duration: options.duration,
            format: options.format,
        }))
    } else if subcommand == "run" {
        let options = parse_options(rest, Subcommand::Run)?;
        if options.help {
            return Ok(Command::Help);
        }
        let seed = options.seed()?;
        if options.coverage && options.affected {
            return Err(
                "--coverage and --affected are mutually exclusive. Specify only one.".to_owned(),
            );
        }
        if options.diagnostics
            && (options.format != Format::Jsonl || !(options.coverage || options.affected))
        {
            return Err(
                "--diagnostics source requires --format jsonl and --coverage or --affected.".into(),
            );
        }
        if !options.diagnostics && (options.compare.is_some() || options.source_bytes.is_some()) {
            return Err("--compare and --source-bytes require --diagnostics source.".into());
        }
        Ok(Command::Run(RunArgs {
            resident: options.resident,
            source_bytes: options
                .diagnostics
                .then_some(options.source_bytes.unwrap_or(3200)),
            compare: options.compare,
            paths: options.paths,
            filter: options.filter,
            workers: options.workers,
            format: options.format,
            verbose: options.verbose,
            fail_fast: options.fail_fast,
            coverage: options.coverage,
            affected: options.affected,
            seed,
        }))
    } else if subcommand == "mutate" {
        let options = parse_options(rest, Subcommand::Mutate)?;
        if options.help {
            return Ok(Command::Help);
        }
        let seed = options.seed()?;
        Ok(Command::Mutate(MutateArgs {
            paths: options.paths,
            ids: options.ids,
            since: options.since,
            workers: options.workers,
            format: options.format,
            verbose: options.verbose,
            seed,
        }))
    } else if subcommand == "accept" {
        let options = parse_options(rest, Subcommand::Accept)?;
        if options.help {
            return Ok(Command::Help);
        }
        let ids = options
            .paths
            .iter()
            .map(|id| {
                id.to_str().map(str::to_owned).ok_or_else(|| {
                    format!(
                        "Mutant ID {} is not valid UTF-8. Use an ID from ptest mutate.",
                        text(id.as_os_str())
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if ids.is_empty() {
            return Err("Specify at least one mutant ID to accept.".to_owned());
        }
        Ok(Command::Accept(AcceptArgs {
            ids,
            reason: options.reason,
            format: options.format,
        }))
    } else if subcommand == "coverage" {
        let options = parse_options(rest, Subcommand::Coverage)?;
        if options.help {
            return Ok(Command::Help);
        }
        if options.paths.is_empty() {
            return Err("Specify a file or directory under sources to show coverage.".to_owned());
        }
        Ok(Command::Coverage(CoverageArgs {
            paths: options.paths,
            format: options.format,
        }))
    } else if subcommand == "dashboard" {
        let options = parse_options(rest, Subcommand::Dashboard)?;
        if options.help {
            return Ok(Command::Help);
        }
        if let Some(path) = options.paths.first() {
            return Err(format!(
                "ptest dashboard does not accept argument {}.",
                text(path.as_os_str())
            ));
        }
        Ok(Command::Dashboard(DashboardArgs { port: options.port }))
    } else if subcommand == "setup" {
        let options = parse_options(rest, Subcommand::Setup)?;
        if options.help {
            return Ok(Command::Help);
        }
        if let Some(path) = options.paths.first() {
            return Err(format!(
                "ptest setup does not accept argument {}.",
                text(path.as_os_str())
            ));
        }
        Ok(Command::Setup(SetupArgs {
            output: options.output,
            format: options.format,
        }))
    } else {
        Err(format!("Unknown subcommand: {}.", text(subcommand)))
    }
}

/// どのサブコマンドの引数を読むか。使えるオプションが違う。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subcommand {
    Fuzz,
    List,
    Run,
    Mutate,
    Accept,
    Coverage,
    Dashboard,
    Setup,
}

#[derive(Default)]
struct Options {
    resident: bool,
    diagnostics: bool,
    compare: Option<String>,
    source_bytes: Option<usize>,
    duration: Option<u64>,
    paths: Vec<PathBuf>,
    filter: Option<String>,
    workers: Option<NonZeroUsize>,
    format: Format,
    verbose: bool,
    fail_fast: bool,
    coverage: bool,
    affected: bool,
    ids: Vec<String>,
    reason: Option<String>,
    since: Option<String>,
    output: Option<PathBuf>,
    port: Option<u16>,
    seed: Option<u64>,
    random_seed: bool,
    help: bool,
}

impl Options {
    /// `--seed` と `--random-seed` から決めた seed の決め方。両方あれば誤り。
    fn seed(&self) -> Result<SeedOption, String> {
        match (self.seed, self.random_seed) {
            (Some(_), true) => {
                Err("--seed and --random-seed are mutually exclusive. Specify only one.".to_owned())
            }
            (Some(seed), false) => Ok(SeedOption::Fixed(seed)),
            (None, true) => Ok(SeedOption::Random),
            (None, false) => Ok(SeedOption::Default),
        }
    }
}

fn parse_options(args: &[OsString], subcommand: Subcommand) -> Result<Options, String> {
    let mut options = Options::default();
    let run = subcommand == Subcommand::Run;
    let mutate = subcommand == Subcommand::Mutate;
    let accept = subcommand == Subcommand::Accept;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        // パスは UTF-8 とは限らないので、そのまま使う
        if !arg.as_encoded_bytes().starts_with(b"-") {
            options.paths.push(PathBuf::from(arg));
            continue;
        }
        let option = text(arg);
        let mut value = || {
            iter.next()
                .ok_or_else(|| format!("Missing value for {option}."))
        };
        match option.as_str() {
            "--browser-resident" if run => options.resident = true,
            "--diagnostics" if run => {
                if value()? != "source" {
                    return Err("Expected --diagnostics source.".into());
                }
                options.diagnostics = true;
            }
            "--compare" if run => {
                if options.compare.is_some() {
                    return Err("Specify --compare only once.".into());
                }
                options.compare = Some(
                    value()?
                        .to_str()
                        .ok_or("Invalid UTF-8 in --compare.")?
                        .to_owned(),
                );
            }
            "--source-bytes" if run => {
                options.source_bytes = Some(
                    value()?
                        .to_str()
                        .and_then(|v| v.parse().ok())
                        .filter(|&n| n >= 2)
                        .ok_or("--source-bytes must be at least 2.")?,
                );
            }
            "--id" if mutate => {
                let value = value()?;
                let id = value.to_str().ok_or_else(|| {
                    format!(
                        "Invalid UTF-8 in --id value {}. Use a mutant ID from ptest mutate.",
                        text(value)
                    )
                })?;
                options.ids.push(id.to_owned());
            }
            "--since" if mutate => {
                let value = value()?;
                let since = value.to_str().ok_or_else(|| {
                    format!(
                        "Invalid UTF-8 in --since value {}. Specify a commit.",
                        text(value)
                    )
                })?;
                options.since = Some(since.to_owned());
            }
            "--reason" if accept => {
                let value = value()?;
                let reason = value.to_str().ok_or_else(|| {
                    format!(
                        "Invalid UTF-8 in --reason value {}. Provide a UTF-8 reason.",
                        text(value)
                    )
                })?;
                options.reason = Some(reason.to_owned());
            }
            "--filter"
                if !mutate
                    && !accept
                    && !matches!(
                        subcommand,
                        Subcommand::Coverage | Subcommand::Dashboard | Subcommand::Setup
                    ) =>
            {
                let value = value()?;
                let filter = value.to_str().ok_or_else(|| {
                    format!(
                        "Invalid UTF-8 in --filter value {}. Provide part of a test ID in UTF-8.",
                        text(value)
                    )
                })?;
                options.filter = Some(filter.to_owned());
            }
            // パスは UTF-8 とは限らないので、そのまま使う
            "--output" if subcommand == Subcommand::Setup => {
                options.output = Some(PathBuf::from(value()?));
            }
            "--port" if subcommand == Subcommand::Dashboard => {
                let value = value()?;
                let port = value
                    .to_str()
                    .and_then(|v| v.parse::<NonZeroU16>().ok())
                    .ok_or_else(|| {
                        format!(
                            "Invalid --port value {}. Use a number from 1 to 65535.",
                            text(value)
                        )
                    })?;
                options.port = Some(port.get());
            }
            "--format" if subcommand != Subcommand::Dashboard => {
                let value = value()?;
                options.format = format_value(value).ok_or_else(|| {
                    format!("Invalid --format value {}. Use text or jsonl.", text(value))
                })?;
            }
            "--duration" if subcommand == Subcommand::Fuzz => {
                options.duration = Some(value()?.to_str().and_then(seconds).ok_or_else(|| {
                    "--duration must be a positive integer followed by s, m, or h (e.g. 30s)."
                        .to_owned()
                })?);
            }
            "--workers" if run || mutate || subcommand == Subcommand::Fuzz => {
                let value = value()?;
                let workers = value
                    .to_str()
                    .and_then(|v| v.parse::<NonZeroUsize>().ok())
                    .ok_or_else(|| {
                        format!(
                            "Invalid --workers value {}. Use a positive integer.",
                            text(value)
                        )
                    })?;
                options.workers = Some(workers);
            }
            "--seed" if run || mutate => {
                let value = value()?;
                let seed = parse_seed(value.as_encoded_bytes()).ok_or_else(|| {
                    format!(
                        "Invalid --seed value {}. Use the 16-digit hexadecimal seed from the failure report.",
                        text(value)
                    )
                })?;
                options.seed = Some(seed);
            }
            "--random-seed" if run || mutate => options.random_seed = true,
            "--verbose" if run || mutate => options.verbose = true,
            "--fail-fast" if run => options.fail_fast = true,
            "--coverage" if run => options.coverage = true,
            "--affected" if run => options.affected = true,
            "--help" | "-h" => options.help = true,
            _ => return Err(format!("Unknown option: {option}.")),
        }
    }
    Ok(options)
}

/// メッセージに書く引数の文字列。UTF-8 として正しくないバイトは `\xHH` で表す。
fn text(arg: &OsStr) -> String {
    bytes_text(arg.as_encoded_bytes())
}

fn format_value(value: &OsStr) -> Option<Format> {
    match value.to_str()? {
        "text" => Some(Format::Text),
        "jsonl" => Some(Format::Jsonl),
        _ => None,
    }
}

/// 引数の読み取りに失敗したときに、`--format jsonl` が指定されていたかを探す。
/// 最後に指定された値を使う。値が読めなければ text とする。
fn requested_format(args: &[OsString]) -> Format {
    let mut format = Format::Text;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--format"
            && let Some(value) = iter.next()
        {
            format = format_value(value).unwrap_or(Format::Text);
        }
    }
    format
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn fuzz_duration_is_a_positive_integer_with_a_unit() {
        for (value, seconds) in [("2s", 2), ("2m", 120), ("1h", 3600)] {
            let Ok(Command::Fuzz(options)) = parse(&args(&["fuzz", "--duration", value])) else {
                panic!("{value}")
            };
            assert_eq!(options.duration, Some(seconds));
        }
        for value in ["", "0s", "3", "+4h", "1.5s", "1d", "18446744073709551615m"] {
            assert!(parse(&args(&["fuzz", "--duration", value])).is_err());
        }
        for option in ["--verbose", "--random-seed", "--coverage", "--fail-fast"] {
            assert!(parse(&args(&["fuzz", option])).is_err());
        }
    }

    #[test]
    fn reads_paths_filter_and_format_of_list() {
        let parsed = parse(&args(&[
            "list",
            "tests/a",
            "--filter",
            "cart",
            "tests/b.php",
            "--format",
            "jsonl",
        ]));

        assert_eq!(
            parsed,
            Ok(Command::List(ListArgs {
                paths: vec![PathBuf::from("tests/a"), PathBuf::from("tests/b.php")],
                filter: Some("cart".to_owned()),
                format: Format::Jsonl,
            }))
        );
    }

    #[test]
    fn help_without_a_subcommand_asks_for_the_usage() {
        for arg in ["--help", "-h", "help"] {
            assert_eq!(parse(&args(&[arg])), Ok(Command::Help), "{arg}");
        }
    }

    #[test]
    fn help_after_a_subcommand_asks_for_the_usage() {
        for subcommand in ["list", "run", "mutate", "accept", "dashboard"] {
            assert_eq!(
                parse(&args(&[subcommand, "--help"])),
                Ok(Command::Help),
                "{subcommand}"
            );
            assert_eq!(
                parse(&args(&[subcommand, "-h"])),
                Ok(Command::Help),
                "{subcommand}"
            );
        }
    }

    #[test]
    fn unknown_subcommand_is_a_usage_error() {
        let parsed = parse(&args(&["bogus"]));

        assert!(parsed.is_err());
    }

    #[test]
    fn reads_the_options_of_run() {
        let parsed = parse(&args(&[
            "run",
            "tests/a",
            "--filter",
            "cart",
            "--workers",
            "3",
            "--format",
            "jsonl",
            "--verbose",
        ]));

        assert_eq!(
            parsed,
            Ok(Command::Run(RunArgs {
                resident: false,
                source_bytes: None,
                compare: None,
                paths: vec![PathBuf::from("tests/a")],
                filter: Some("cart".to_owned()),
                workers: NonZeroUsize::new(3),
                format: Format::Jsonl,
                verbose: true,
                fail_fast: false,
                coverage: false,
                affected: false,
                seed: SeedOption::Default,
            }))
        );
    }

    #[test]
    fn run_without_options_uses_the_defaults() {
        let parsed = parse(&args(&["run"]));

        assert_eq!(
            parsed,
            Ok(Command::Run(RunArgs {
                resident: false,
                source_bytes: None,
                compare: None,
                paths: Vec::new(),
                filter: None,
                workers: None,
                format: Format::Text,
                verbose: false,
                fail_fast: false,
                coverage: false,
                affected: false,
                seed: SeedOption::Default,
            }))
        );
    }

    #[test]
    fn workers_below_one_or_not_a_number_is_a_usage_error() {
        for value in ["0", "-1", "two", ""] {
            assert!(
                parse(&args(&["run", "--workers", value])).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn coverage_is_read_for_run_only() {
        let Ok(Command::Run(run)) = parse(&args(&["run", "--coverage"])) else {
            panic!();
        };
        assert!(run.coverage);
        let Ok(Command::Run(run)) = parse(&args(&["run"])) else {
            panic!();
        };
        assert!(!run.coverage);
        assert!(parse(&args(&["list", "--coverage"])).is_err());
    }

    #[test]
    fn affected_is_read_for_run_only_and_not_together_with_coverage() {
        let Ok(Command::Run(run)) = parse(&args(&["run", "--affected"])) else {
            panic!();
        };
        assert!(run.affected);
        assert!(parse(&args(&["list", "--affected"])).is_err());
        assert!(parse(&args(&["run", "--affected", "--coverage"])).is_err());
    }

    #[test]
    fn fail_fast_is_read_for_run_only() {
        let Ok(Command::Run(run)) = parse(&args(&["run", "--fail-fast"])) else {
            panic!();
        };
        assert!(run.fail_fast);
        let Ok(Command::Run(run)) = parse(&args(&["run"])) else {
            panic!();
        };
        assert!(!run.fail_fast);
        assert!(parse(&args(&["list", "--fail-fast"])).is_err());
    }

    #[test]
    fn options_only_for_run_are_unknown_to_list() {
        assert!(parse(&args(&["list", "--verbose"])).is_err());
        assert!(parse(&args(&["list", "--workers", "2"])).is_err());
    }

    #[test]
    fn option_without_its_value_is_a_usage_error() {
        assert!(parse(&args(&["list", "--filter"])).is_err());
        assert!(parse(&args(&["list", "--format"])).is_err());
    }

    #[test]
    fn reads_the_options_of_mutate() {
        assert_eq!(
            parse(&args(&[
                "mutate",
                "src/a.php",
                "--id",
                "x",
                "--id",
                "y",
                "--workers",
                "2",
                "--format",
                "jsonl",
                "--verbose",
                "--since",
                "main"
            ])),
            Ok(Command::Mutate(MutateArgs {
                paths: vec![PathBuf::from("src/a.php")],
                ids: vec!["x".to_owned(), "y".to_owned()],
                since: Some("main".to_owned()),
                workers: NonZeroUsize::new(2),
                format: Format::Jsonl,
                verbose: true,
                seed: SeedOption::Default,
            }))
        );
        assert!(parse(&args(&["mutate", "--filter", "x"])).is_err());
        assert!(parse(&args(&["run", "--id", "x"])).is_err());
        assert!(parse(&args(&["run", "--since", "x"])).is_err());
    }

    #[test]
    fn reads_ids_and_the_reason_of_accept() {
        assert_eq!(
            parse(&args(&[
                "accept", "a", "b", "--reason", "r", "--format", "jsonl"
            ])),
            Ok(Command::Accept(AcceptArgs {
                ids: vec!["a".to_owned(), "b".to_owned()],
                reason: Some("r".to_owned()),
                format: Format::Jsonl,
            }))
        );
        assert!(parse(&args(&["accept", "--reason", "r"])).is_err());
        assert!(parse(&args(&["accept", "a", "--workers", "2"])).is_err());
    }

    #[test]
    fn missing_subcommand_is_a_usage_error() {
        assert!(parse(&args(&[])).is_err());
    }

    fn os(bytes: &[u8]) -> OsString {
        use std::os::unix::ffi::OsStrExt;
        OsStr::from_bytes(bytes).to_owned()
    }

    #[test]
    fn path_argument_that_is_not_utf8_keeps_its_bytes() {
        let parsed = parse(&[os(b"list"), os(b"tests/caf\xE9.php")]);

        let Ok(Command::List(list)) = parsed else {
            panic!("{parsed:?}");
        };
        assert_eq!(list.paths, vec![PathBuf::from(os(b"tests/caf\xE9.php"))]);
    }

    #[test]
    fn argument_that_is_not_utf8_where_text_is_expected_is_a_usage_error_showing_the_bytes() {
        for args in [
            vec![os(b"l\xE9st")],
            vec![os(b"list"), os(b"--bog\xE9")],
            vec![os(b"list"), os(b"-\xE9")],
            vec![os(b"list"), os(b"--filter"), os(b"a\xE9")],
            vec![os(b"list"), os(b"--format"), os(b"js\xE9")],
        ] {
            let error = parse(&args).unwrap_err();

            assert!(error.message.contains("\\xE9"), "{args:?}: {error:?}");
            assert!(!error.message.contains('\u{FFFD}'), "{args:?}: {error:?}");
        }
    }

    #[test]
    fn usage_error_is_jsonl_only_when_jsonl_format_was_given() {
        let error = |list: &[&str]| parse(&args(list)).unwrap_err().format;

        assert_eq!(
            error(&["list", "--format", "jsonl", "--bogus"]),
            Format::Jsonl
        );
        assert_eq!(error(&["list", "--bogus"]), Format::Text);
        assert_eq!(error(&["list", "--format", "xml"]), Format::Text);
        assert_eq!(error(&["bogus", "--format", "jsonl"]), Format::Jsonl);
        assert_eq!(
            error(&["run", "--format", "jsonl", "--bogus"]),
            Format::Jsonl
        );
    }
}
