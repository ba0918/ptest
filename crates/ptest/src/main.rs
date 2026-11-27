mod args;
mod output;

use std::io::Write;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use args::{Command, Format, ListArgs, RunArgs};
use ptest_core::problem::{Problem, ProblemKind};
use ptest_runner::run::{self, Deprecation, Reporter, RunOptions, Status, TestOutcome};
use ptest_runner::worker::OutputSink;

/// 失敗したテストがあったときの終了コード。
const EXIT_TEST_FAILED: u8 = 1;

/// 実行前のエラーで終わるとき、または実行を中止したときの終了コード。
const EXIT_PRE_RUN_ERROR: u8 = 2;

fn main() -> ExitCode {
    let raw: Vec<_> = std::env::args_os().skip(1).collect();
    match args::parse(&raw) {
        Ok(Command::List(list)) => run_list(&list),
        Ok(Command::Run(run)) => run_run(&run),
        Err(error) => {
            let problem = Problem::new(ProblemKind::Usage, error.message, Vec::new());
            report_problems(&[problem], error.format);
            ExitCode::from(EXIT_PRE_RUN_ERROR)
        }
    }
}

/// プロジェクトのルート(カレントディレクトリ)。取得できなければ設定の誤り。
fn project_root() -> Result<PathBuf, Problem> {
    std::env::current_dir().map_err(|error| {
        let message = format!(
            "カレントディレクトリを取得できません({error})。プロジェクトのルートで実行してください。"
        );
        Problem::new(ProblemKind::Config, message, Vec::new())
    })
}

fn cpu_count() -> NonZeroUsize {
    std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN)
}

fn run_list(args: &ListArgs) -> ExitCode {
    let root = match project_root() {
        Ok(root) => root,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    match ptest_core::list_tests(&root, cpu_count(), &args.paths, args.filter.as_deref()) {
        Ok(tests) => {
            let text: String = match args.format {
                Format::Jsonl => tests.iter().map(|t| output::test_line(t) + "\n").collect(),
                Format::Text => tests.iter().map(output::test_text).collect(),
            };
            write_all(&mut std::io::stdout().lock(), &text);
            ExitCode::SUCCESS
        }
        Err(problems) => {
            report_problems(&problems, args.format);
            ExitCode::from(EXIT_PRE_RUN_ERROR)
        }
    }
}

fn run_run(args: &RunArgs) -> ExitCode {
    let root = match project_root() {
        Ok(root) => root,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let (config, files) =
        match ptest_core::plan_run(&root, cpu_count(), &args.paths, args.filter.as_deref()) {
            Ok(plan) => plan,
            Err(problems) => {
                report_problems(&problems, args.format);
                return ExitCode::from(EXIT_PRE_RUN_ERROR);
            }
        };
    let options = RunOptions {
        root: &root,
        config: &config,
        workers: args.workers.unwrap_or(config.workers),
        output: Arc::new(StderrSink),
    };
    let mut reporter = JsonlReporter {
        verbose: args.verbose,
    };
    match run::run(&options, &files, &mut reporter) {
        Ok(summary) => {
            let line = match args.format {
                Format::Jsonl => output::summary_line(&summary) + "\n",
                Format::Text => output::summary_line(&summary) + "\n",
            };
            write_all(&mut std::io::stdout().lock(), &line);
            if summary.failed > 0 {
                ExitCode::from(EXIT_TEST_FAILED)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(problem) => {
            report_problems(&[problem], args.format);
            ExitCode::from(EXIT_PRE_RUN_ERROR)
        }
    }
}

/// ワーカーの標準出力と標準エラー出力を、出た時点で ptest の標準エラー出力に流す。
struct StderrSink;

impl OutputSink for StderrSink {
    fn write(&self, _worker: usize, bytes: &[u8]) {
        let mut stderr = std::io::stderr().lock();
        let _ignored = stderr.write_all(bytes).and_then(|()| stderr.flush());
    }
}

/// JSONL の行を、届いた時点で標準出力に出す。
struct JsonlReporter {
    verbose: bool,
}

impl Reporter for JsonlReporter {
    fn total(&mut self, _total: usize) {}

    fn test(&mut self, outcome: &TestOutcome) {
        if outcome.status == Status::Failed || self.verbose {
            write_all(
                &mut std::io::stdout().lock(),
                &(output::run_test_line(outcome) + "\n"),
            );
        }
    }

    fn deprecation(&mut self, deprecation: &Deprecation) {
        if self.verbose {
            write_all(
                &mut std::io::stdout().lock(),
                &(output::deprecation_line(deprecation) + "\n"),
            );
        }
    }
}

/// 実行前のエラーを出す。JSONL は標準出力に、text は標準エラー出力に出す。
fn report_problems(problems: &[Problem], format: Format) {
    match format {
        Format::Jsonl => {
            let text: String = problems
                .iter()
                .map(|p| output::error_line(p) + "\n")
                .collect();
            write_all(&mut std::io::stdout().lock(), &text);
        }
        Format::Text => {
            let text: String = problems.iter().map(output::error_text).collect();
            write_all(&mut std::io::stderr().lock(), &text);
        }
    }
}

/// 書き込みに失敗しても(パイプが閉じられたなど)、出力先が無いので何もしない。
fn write_all(out: &mut impl Write, text: &str) {
    let _ignored = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}
