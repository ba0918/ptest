#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod arena;
mod args;
mod output;

use std::io::{IsTerminal, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use args::{Command, Format, ListArgs, MutateArgs, RunArgs};
use ptest_core::problem::{Problem, ProblemKind};
use ptest_runner::mutate::{self, MutantOutcome, MutantStatus, MutateOptions, MutateReporter};
use ptest_runner::run::{self, Deprecation, Reporter, RunOptions, Status, TestOutcome};
use ptest_runner::worker::OutputSink;

/// 失敗したテストがあったときの終了コード。
const EXIT_TEST_FAILED: u8 = 1;

/// 実行前のエラーで終わるとき、または実行を中止したときの終了コード。
const EXIT_PRE_RUN_ERROR: u8 = 2;

fn main() -> ExitCode {
    // スレッドを1つも作らないうちに行う(起動し直すと、このプロセスで行ったことは消える)
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    arena::use_one_arena_under_address_space_limit();
    let raw: Vec<_> = std::env::args_os().skip(1).collect();
    match args::parse(&raw) {
        Ok(Command::List(list)) => run_list(&list),
        Ok(Command::Run(run)) => run_run(&run),
        Ok(Command::Mutate(mutate)) => run_mutate(&mutate),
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

/// `ptest mutate`。
fn run_mutate(args: &MutateArgs) -> ExitCode {
    let started = std::time::Instant::now();
    if !cfg!(unix) {
        let problem = Problem::new(
            ProblemKind::Usage,
            "ptest mutate は fork ができる OS(Linux、macOS など)でだけ使えます。",
            Vec::new(),
        );
        report_problems(&[problem], args.format);
        return ExitCode::from(EXIT_PRE_RUN_ERROR);
    }
    let root = match project_root() {
        Ok(root) => root,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let plan = match ptest_core::plan_mutate(&root, cpu_count(), &args.paths) {
        Ok(plan) => plan,
        Err(problems) => {
            report_problems(&problems, args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let prepared = match ptest_runner::coverage::prepare(&ptest_runner::coverage::Setup {
        root: &root,
        plan: &plan.coverage,
        php: &plan.config.php,
        load_extension: plan.extension.load,
        processes: cpu_count().get(),
        mutate: true,
    }) {
        Ok(prepared) => prepared,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let left_out: Vec<usize> = plan
        .coverage
        .targets
        .iter()
        .enumerate()
        .filter(|(_, target)| prepared.left_out.contains(&target.path))
        .map(|(index, _)| index)
        .collect();
    let chosen = match ptest_core::mutation::select(
        &root,
        &plan.coverage.targets,
        &left_out,
        &args.paths,
        &args.ids,
    ) {
        Ok(chosen) => chosen,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let mut reporter = MutateOutput {
        format: args.format,
        verbose: args.verbose,
        plan: &plan.coverage,
        chosen: &chosen,
        summary: output::MutateSummary {
            mutants: chosen.len(),
            ..output::MutateSummary::default()
        },
    };
    // 対象の mutant が0件なら、単独での実行もしない
    if !chosen.is_empty() {
        let options = MutateOptions {
            root: &root,
            config: &plan.config,
            php: &plan.php,
            workers: args.workers.unwrap_or(plan.config.workers),
            output: Arc::new(StderrSink),
            plan: &plan.coverage,
            process: prepared.process,
            chosen: &chosen,
        };
        match mutate::run(&options, &plan.files, &mut reporter) {
            Ok(ran) => {
                reporter.summary.tests_failed_alone = ran.tests_failed_alone;
                reporter.summary.workers = ran.workers;
            }
            Err(problem) => {
                report_problems(&[problem], args.format);
                return ExitCode::from(EXIT_PRE_RUN_ERROR);
            }
        }
    }
    let mut summary = reporter.summary;
    summary.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let out = match args.format {
        Format::Jsonl => output::mutate_summary_line(&summary) + "\n",
        Format::Text => output::mutate_summary_text(&summary),
    };
    write_all(&mut std::io::stdout().lock(), &out);
    if summary.survived > 0 || summary.tests_failed_alone > 0 {
        ExitCode::from(EXIT_TEST_FAILED)
    } else {
        ExitCode::SUCCESS
    }
}

/// `ptest mutate` の結果を、分かった時点で出し、状態ごとに数える。
struct MutateOutput<'a> {
    format: Format,
    verbose: bool,
    plan: &'a ptest_core::coverage::CoveragePlan,
    chosen: &'a [ptest_core::mutation::Chosen],
    summary: output::MutateSummary,
}

/// 出力の `tests` に入れるテストの ID の数の上限。
const MUTANT_TESTS_SHOWN: usize = 10;

impl MutateReporter for MutateOutput<'_> {
    fn failed_alone(&mut self, outcome: &TestOutcome) {
        let text = match self.format {
            Format::Jsonl => output::run_test_line(outcome) + "\n",
            Format::Text => output::failed_test_text(outcome) + "\n",
        };
        write_all(&mut std::io::stdout().lock(), &text);
    }

    fn mutant(&mut self, outcome: &MutantOutcome) {
        let status = match outcome.status {
            MutantStatus::Killed => {
                self.summary.killed += 1;
                "killed"
            }
            MutantStatus::Survived => {
                self.summary.survived += 1;
                "survived"
            }
            MutantStatus::ExcludedTests => {
                self.summary.excluded_tests += 1;
                "excluded_tests"
            }
            MutantStatus::LoadOnly => {
                self.summary.load_only += 1;
                "load_only"
            }
            MutantStatus::NoTests => {
                self.summary.no_tests += 1;
                "no_tests"
            }
        };
        if outcome.status == MutantStatus::Killed && !self.verbose {
            return;
        }
        let chosen = self.chosen[outcome.chosen];
        let target = &self.plan.targets[chosen.target];
        let Some((mutations, _)) = &target.mutations else {
            return;
        };
        let mutant = &mutations.mutants[chosen.mutant];
        let line = output::MutantLine {
            id: mutant.id.clone(),
            status,
            file: ptest_core::problem::path_text(&target.path),
            line: mutant.line,
            function: mutant.function.clone(),
            original: mutant.original.clone(),
            replacement: mutant.replacement.clone(),
            tests: outcome
                .tests
                .iter()
                .take(MUTANT_TESTS_SHOWN)
                .cloned()
                .collect(),
            tests_total: outcome.tests.len(),
            also_in_load: outcome.also_in_load,
            killed_by: outcome.killed_by.as_ref().map(|(id, _)| id.clone()),
            killed_kind: outcome.killed_by.as_ref().map(|(_, kind)| *kind),
        };
        let text = match self.format {
            Format::Jsonl => output::mutant_line(&line) + "\n",
            Format::Text => output::mutant_text(&line),
        };
        write_all(&mut std::io::stdout().lock(), &text);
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
    let plan = match ptest_core::plan_run(
        &root,
        cpu_count(),
        &args.paths,
        args.filter.as_deref(),
        args.coverage,
    ) {
        Ok(plan) => plan,
        Err(problems) => {
            report_problems(&problems, args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let options = RunOptions {
        root: &root,
        config: &plan.config,
        php: &plan.php,
        workers: args.workers.unwrap_or(plan.config.workers),
        preparation: cpu_count(),
        fail_fast: args.fail_fast,
        output: Arc::new(StderrSink),
        coverage: plan.coverage.as_ref(),
        load_extension: plan.extension.is_some_and(|e| e.load),
    };
    let mut jsonl = JsonlReporter {
        verbose: args.verbose,
    };
    let mut text = TextReporter {
        verbose: args.verbose,
        progress: std::io::stdout().is_terminal(),
        total: 0,
        done: 0,
        failed: Vec::new(),
        deprecations: Vec::new(),
    };
    let reporter: &mut dyn Reporter = match args.format {
        Format::Jsonl => &mut jsonl,
        Format::Text => &mut text,
    };
    let result = run::run(&options, &plan.files, reporter);
    if args.format == Format::Text {
        text.clear_progress();
    }
    match result {
        Ok(summary) => {
            let out = match args.format {
                Format::Jsonl => output::summary_line(&summary) + "\n",
                Format::Text => text.finish(&summary),
            };
            write_all(&mut std::io::stdout().lock(), &out);
            if summary.failed > 0 {
                ExitCode::from(EXIT_TEST_FAILED)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(problem) => {
            if args.format == Format::Text {
                write_all(&mut std::io::stdout().lock(), &text.failures());
            }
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

/// text 形式で出す。失敗したテストは最後にまとめて出し、標準出力が端末なら途中経過を書き換えながら出す。
struct TextReporter {
    verbose: bool,
    /// 途中経過を出すか(標準出力が端末のときだけ)。
    progress: bool,
    total: usize,
    done: usize,
    failed: Vec<TestOutcome>,
    deprecations: Vec<Deprecation>,
}

impl TextReporter {
    fn show_progress(&self) {
        if self.progress {
            write_all(
                &mut std::io::stdout().lock(),
                &format!("\r\u{1b}[K{}/{} 件", self.done, self.total),
            );
        }
    }

    fn clear_progress(&self) {
        if self.progress {
            write_all(&mut std::io::stdout().lock(), "\r\u{1b}[K");
        }
    }

    /// それまでに出た deprecation(`--verbose` のとき)と、失敗したテスト。実行を中止したときも出す。
    fn failures(&self) -> String {
        let mut text = String::new();
        if self.verbose && !self.deprecations.is_empty() {
            text.push('\n');
            text.extend(self.deprecations.iter().map(output::deprecation_text));
        }
        for outcome in &self.failed {
            text.push('\n');
            text.push_str(&output::failed_test_text(outcome));
        }
        text
    }

    /// 実行が終わった後に出す内容。
    fn finish(&self, summary: &run::Summary) -> String {
        let mut text = self.failures();
        text.push('\n');
        text.push_str(&output::summary_text(summary));
        text
    }
}

impl Reporter for TextReporter {
    fn total(&mut self, total: usize) {
        self.total = total;
        self.show_progress();
    }

    fn test(&mut self, outcome: &TestOutcome) {
        self.done += 1;
        if self.verbose {
            self.clear_progress();
            write_all(
                &mut std::io::stdout().lock(),
                &output::test_status_text(outcome),
            );
        }
        if outcome.status == Status::Failed {
            self.failed.push(outcome.clone());
        }
        self.show_progress();
    }

    fn deprecation(&mut self, deprecation: &Deprecation) {
        self.deprecations.push(deprecation.clone());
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
