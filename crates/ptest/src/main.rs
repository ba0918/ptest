#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod arena;
mod args;
mod code;
mod line_diff;
mod live;
mod mutation;
mod output;
mod style;

use std::io::{IsTerminal, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use args::{Command, Format, ListArgs, RunArgs};
use ptest_core::problem::{Problem, ProblemKind};
use ptest_runner::run::{self, Deprecation, Reporter, RunOptions, Status, TestOutcome};
use ptest_runner::watching::Watching;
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
        Ok(Command::Run(run)) => run_tests(&run),
        Ok(Command::Mutate(mutate)) => mutation::mutate(&mutate),
        Ok(Command::Accept(accept)) => mutation::accept(&accept),
        Ok(Command::Help) => {
            write_all(&mut std::io::stdout().lock(), &format!("{}\n", args::USAGE));
            ExitCode::SUCCESS
        }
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

/// 短い開始タグ `<?` があるので計装しなかったファイルがあれば、件数と最初のファイルを標準エラー出力に1行出す。
fn tell_short_tag_files(plan: &ptest_core::coverage::CoveragePlan) {
    if let Some(first) = plan.short_tag_files.first() {
        let line = format!(
            "ptest: PHP のコードの外に短い開始タグ <? があるファイル {} 件を計装しませんでした(最初のファイル: {})。\
             そのファイルの行は、カバレッジと mutant の対象になりません\n",
            plan.short_tag_files.len(),
            ptest_core::problem::path_text(first)
        );
        write_all(&mut std::io::stderr().lock(), &line);
    }
}

fn run_tests(args: &RunArgs) -> ExitCode {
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
    if let Some(coverage) = &plan.coverage {
        tell_short_tag_files(coverage);
    }
    // 実行中の表示は、text 形式で標準出力が端末のときだけ出す
    let terminal = args.format == Format::Text && std::io::stdout().is_terminal();
    let paint = style::Paint { color: terminal };
    let watching = terminal.then(|| Arc::new(Watching::default()));
    let live = watching
        .clone()
        .map(|w| Arc::new(live::Live::start(paint, ("成功", "失敗"), w, Vec::new())));
    let options = RunOptions {
        root: &root,
        config: &plan.config,
        php: &plan.php,
        workers: args.workers.unwrap_or(plan.config.workers),
        preparation: cpu_count(),
        fail_fast: args.fail_fast,
        output: Arc::new(StderrSink { live: live.clone() }),
        coverage: plan.coverage.as_ref(),
        load_extension: plan.extension.as_ref().and_then(|e| e.load.as_deref()),
        watch: watching,
    };
    let mut jsonl = JsonlReporter {
        verbose: args.verbose,
    };
    let mut text = TextReporter {
        verbose: args.verbose,
        paint,
        live: live.clone(),
        files: Vec::new(),
        file_index: std::collections::HashMap::new(),
        failed: Vec::new(),
        deprecations: Vec::new(),
    };
    let reporter: &mut dyn Reporter = match args.format {
        Format::Jsonl => &mut jsonl,
        Format::Text => &mut text,
    };
    let result = run::run(&options, &plan.files, reporter);
    if let Some(live) = &live {
        live.finish();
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

/// ワーカーの標準出力と標準エラー出力を、出た時点で ptest の標準エラー出力に流す。実行中の表示があり、標準
/// エラー出力も端末なら、表示の上に出す。
struct StderrSink {
    live: Option<Arc<live::Live>>,
}

impl OutputSink for StderrSink {
    fn write(&self, worker: usize, bytes: &[u8]) {
        match &self.live {
            Some(live) if std::io::stderr().is_terminal() => live.print_stderr(worker, bytes),
            _ => {
                let mut stderr = std::io::stderr().lock();
                let _ignored = stderr.write_all(bytes).and_then(|()| stderr.flush());
            }
        }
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

/// text 形式で出す。失敗したテストは最後にまとめて出し、標準出力が端末なら実行中の表示を出す。
struct TextReporter {
    verbose: bool,
    paint: style::Paint,
    /// 実行中の表示(標準出力が端末のときだけ)。
    live: Option<Arc<live::Live>>,
    /// 結果が届いたテストファイルごとの件数。届いた順。
    files: Vec<output::FileCount>,
    /// テストファイル(出力に使う形)から `files` の位置。
    file_index: std::collections::HashMap<PathBuf, usize>,
    failed: Vec<TestOutcome>,
    deprecations: Vec<Deprecation>,
}

impl TextReporter {
    /// それまでに出た deprecation(`--verbose` のとき)と、失敗したテスト。実行を中止したときも出す。
    fn failures(&self) -> String {
        let mut text = String::new();
        if self.verbose && !self.deprecations.is_empty() {
            text.push('\n');
            for deprecation in &self.deprecations {
                text.push_str(&output::deprecation_text(self.paint, deprecation));
            }
        }
        if !self.failed.is_empty() {
            text.push_str(&output::failures_rule(self.paint));
            let mut sources = code::Sources::default();
            for outcome in &self.failed {
                text.push_str(&output::failed_test_text(self.paint, &mut sources, outcome));
            }
        }
        text
    }

    /// 実行が終わった後に出す内容: ファイルの行、失敗の詳細、集計。
    fn finish(&self, summary: &run::Summary) -> String {
        let mut text = String::from("\n");
        text.push_str(&output::files_text(self.paint, &self.files));
        text.push_str(&self.failures());
        text.push_str(&output::summary_text(self.paint, summary));
        text
    }

    /// テスト1件の結果を、そのファイルの件数に足す。
    fn count(&mut self, outcome: &TestOutcome) {
        let index = *self
            .file_index
            .entry(outcome.file.clone())
            .or_insert_with(|| {
                self.files.push(output::FileCount {
                    path: ptest_core::problem::path_text(&outcome.file),
                    tests: 0,
                    failed: 0,
                    skipped: 0,
                });
                self.files.len() - 1
            });
        let file = &mut self.files[index];
        file.tests += 1;
        match outcome.status {
            Status::Failed | Status::FailsWhenRepeated => file.failed += 1,
            Status::Skipped => file.skipped += 1,
            Status::Passed => {}
        }
    }
}

impl Reporter for TextReporter {
    fn total(&mut self, total: usize) {
        if let Some(live) = &self.live {
            live.set_total(total);
        }
    }

    fn workers(&mut self, count: usize) {
        if let Some(live) = &self.live {
            live.set_workers(count);
        }
    }

    fn test(&mut self, outcome: &TestOutcome) {
        if let Some(live) = &self.live {
            live.finished(
                outcome.status == Status::Passed,
                outcome.status == Status::Failed,
            );
        }
        if self.verbose {
            let line = output::test_status_text(self.paint, outcome);
            match &self.live {
                Some(live) => live.print(&line),
                None => write_all(&mut std::io::stdout().lock(), &line),
            }
        }
        self.count(outcome);
        if outcome.status == Status::Failed {
            self.failed.push(outcome.clone());
        }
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
