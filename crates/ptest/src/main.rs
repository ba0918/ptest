mod affected;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod arena;
mod args;
mod code;
mod dashboard;
mod fuzz;
mod line_diff;
mod live;
mod mutation;
mod output;
mod report;
mod setup;
mod style;

use std::io::{IsTerminal, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use args::{Command, Format, ListArgs, RunArgs, SeedOption};
use ptest_core::problem::{Notice, Problem, ProblemKind};
use ptest_runner::run::{self, Deprecation, Reporter, RunOptions, Status, TestOutcome};
use ptest_runner::share::Share;
use ptest_runner::watching::Watching;
use ptest_runner::worker::OutputSink;

/// プロセス全体のアロケーター。musl のアロケーターは、プロセス全体で1つのロックを使うので、ソースを複数の
/// スレッドで解析すると遅い。musl だけで替えると、配布するものと、開発とテストで動かすものが別になるので、
/// どのビルドでも使う。
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// 失敗したテストがあったときの終了コード。
const EXIT_TEST_FAILED: u8 = 1;

/// 実行前のエラーで終わるとき、または実行を中止したときの終了コード。
const EXIT_PRE_RUN_ERROR: u8 = 2;

fn main() -> ExitCode {
    let started = std::time::Instant::now();
    // スレッドを1つも作らないうちに行う(起動し直すと、このプロセスで行ったことは消える)
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    arena::use_one_arena_under_address_space_limit();
    let raw: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(target_os = "linux")]
    if raw
        .first()
        .is_some_and(|arg| arg == "--internal-browser-server")
    {
        return ptest_runner::browser::exec_server(&raw[1..]);
    }
    match args::parse(&raw) {
        Ok(Command::List(list)) => finish(run_list(&list), list.format),
        Ok(Command::Run(run)) => finish(run_tests(&run), run.format),
        Ok(Command::BrowserStop) => finish(
            project_root()
                .and_then(|root| ptest_runner::browser::stop(&root))
                .map(|()| ExitCode::SUCCESS)
                .map_err(|p| vec![p]),
            Format::Text,
        ),
        Ok(Command::Fuzz(args)) => finish(fuzz::run(&args, started), args.format),
        Ok(Command::Mutate(mutate)) => {
            let (result, threads) = mutation::mutate(&mutate);
            let code = finish(result, mutate.format);
            if threads {
                write_all(
                    &mut std::io::stderr().lock(),
                    ptest_runner::coverage::THREAD_LINE,
                );
            }
            code
        }
        Ok(Command::Accept(accept)) => finish(mutation::accept(&accept), accept.format),
        Ok(Command::Coverage(coverage)) => finish(report::run(&coverage), coverage.format),
        Ok(Command::Dashboard(args)) => finish(dashboard::run(&args), Format::Text),
        Ok(Command::Setup(args)) => finish(setup::run(&args), args.format),
        Ok(Command::Version) => {
            write_all(
                &mut std::io::stdout().lock(),
                concat!("ptest ", env!("CARGO_PKG_VERSION"), "\n"),
            );
            ExitCode::SUCCESS
        }
        Ok(Command::Help) => {
            write_all(
                &mut std::io::stdout().lock(),
                &format!(
                    "{}\n\n{}\n\n{}\n",
                    args::USAGE,
                    args::WRITING,
                    args::AFFECTED
                ),
            );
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
        let message =
            format!("Cannot get the current directory ({error}). Run ptest from the project root.");
        Problem::new(ProblemKind::Config, message, Vec::new())
    })
}

fn cpu_count() -> NonZeroUsize {
    std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN)
}

type CommandResult = Result<ExitCode, Vec<Problem>>;

fn finish(result: CommandResult, format: Format) -> ExitCode {
    result.unwrap_or_else(|problems| {
        report_problems(&problems, format);
        ExitCode::from(EXIT_PRE_RUN_ERROR)
    })
}

fn run_list(args: &ListArgs) -> CommandResult {
    let root = project_root().map_err(|p| vec![p])?;
    let tests = ptest_core::list_tests(&root, cpu_count(), &args.paths, args.filter.as_deref())?;
    let text: String = match args.format {
        Format::Jsonl => tests.iter().map(|t| output::test_line(t) + "\n").collect(),
        Format::Text => tests.iter().map(output::test_text).collect(),
    };
    write_all(&mut std::io::stdout().lock(), &text);
    Ok(ExitCode::SUCCESS)
}

/// 短い開始タグ `<?` があるので計装しなかったファイルがあれば、件数と最初のファイルを標準エラー出力に1行出す。
fn tell_short_tag_files(files: &[PathBuf]) {
    if let Some(first) = files.first() {
        let line = format!(
            "ptest: skipped instrumentation for {} files with short opening tags <? outside PHP code (first file: {}). These files are excluded from coverage and mutation testing.\n",
            files.len(),
            ptest_core::problem::path_text(first)
        );
        write_all(&mut std::io::stderr().lock(), &line);
    }
}

/// `sources` の中どうしの名前の重複を、テストの実行の前に知らせる。text 形式では標準エラー出力に出す。
fn tell_duplicate_sources(format: Format, notices: &[Notice]) {
    let text: String = notices
        .iter()
        .map(|notice| match format {
            Format::Jsonl => output::notice_line(notice) + "\n",
            Format::Text => output::warning_text(notice),
        })
        .collect();
    match format {
        Format::Jsonl => write_all(&mut std::io::stdout().lock(), &text),
        Format::Text => write_all(&mut std::io::stderr().lock(), &text),
    }
}

/// `--seed` と `--random-seed` から決めた、実行の seed。
pub(crate) fn run_seed(seed: SeedOption) -> u64 {
    match seed {
        SeedOption::Default => ptest_runner::property::DEFAULT_SEED,
        SeedOption::Fixed(seed) => seed,
        SeedOption::Random => ptest_runner::property::random_seed(),
    }
}

fn run_tests(args: &RunArgs) -> CommandResult {
    let root = project_root().map_err(|p| vec![p])?;
    let operation = if args.affected {
        "ptest run --affected"
    } else {
        "ptest run --coverage"
    };
    let (plan, comparison) = ptest_core::plan_with_comparison(
        &root,
        cpu_count(),
        &args.paths,
        args.filter.as_deref(),
        (args.coverage || args.affected)
            .then_some((ptest_core::coverage::Instrumentation::Branches, operation)),
        args.compare.as_deref(),
    )?;
    if let Some(coverage) = &plan.coverage {
        tell_short_tag_files(&coverage.short_tag_files);
    }
    tell_duplicate_sources(args.format, &plan.duplicate_sources);
    let mut session = if args.resident && plan.config.browser.is_some() {
        ptest_runner::browser::Session::resident(&root).map_err(|e| vec![e])?
    } else {
        ptest_runner::browser::Session::default()
    };
    let share = plan
        .coverage
        .is_some()
        .then(|| Share::acquire(&root, &plan.config.containers))
        .transpose()
        .map_err(|p| vec![p])?;
    let chosen = args
        .affected
        .then(|| affected::choose(&root, &plan, &affected::always(&root)));
    let (files, affected) = match chosen {
        Some((files, affected)) => (files, Some(affected)),
        None => (plan.files.clone(), None),
    };
    if let (Some(affected), Format::Text) = (&affected, args.format) {
        write_all(
            &mut std::io::stdout().lock(),
            &affected::text_line(affected),
        );
    }
    // 実行中の表示は、text 形式で標準出力が端末のときだけ出す
    let terminal = args.format == Format::Text && std::io::stdout().is_terminal();
    let paint = style::Paint { color: terminal };
    let watching = terminal.then(|| Arc::new(Watching::default()));
    let live = watching.clone().map(|w| {
        Arc::new(live::Live::start(
            paint,
            ("passed", "failed"),
            w,
            Vec::new(),
        ))
    });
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
        seed: run_seed(args.seed),
        seed_fixed: matches!(args.seed, SeedOption::Fixed(_)),
        pbt_tests: &plan.pbt_tests,
        known_tests: &plan.test_ids,
        coverage_summary: !args.affected,
        version: plan.current.as_ref().map(|c| &c.version),
        share: share.as_ref(),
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
        sources: plan.coverage.as_ref().map_or_else(Vec::new, |coverage| {
            coverage.dirs_with_targets(&root, &plan.config.sources)
        }),
    };
    let reporter: &mut dyn Reporter = match args.format {
        Format::Jsonl => &mut jsonl,
        Format::Text => &mut text,
    };
    // 選んだテストが無ければ、ワーカーを起動しない(保存したカバレッジも変えない)
    let result = if affected.as_ref().is_some_and(|a| a.selected == 0) {
        Ok(run::Summary {
            total: 0,
            passed: 0,
            failed: 0,
            skipped: 0,
            not_run: 0,
            deprecations: 0,
            warnings: 0,
            duration_ms: 0.0,
            workers: 0,
            collections_skipped: false,
            coverage: None,
        })
    } else {
        run::run_with_session(
            &options,
            &files,
            reporter,
            &mut session,
            args.source_bytes
                .map(|bytes| ptest_runner::diagnostics::Source {
                    bytes,
                    compare: args.compare.as_deref().zip(comparison.as_ref()),
                }),
        )
    };
    if let Some(live) = &live {
        live.finish();
    }
    let summary = result.map_err(|problem| {
        if args.format == Format::Text {
            write_all(&mut std::io::stdout().lock(), &text.failures());
        }
        vec![problem]
    })?;
    let out = match args.format {
        Format::Jsonl => {
            output::file_lines(&summary) + &output::summary_line(&summary, affected.as_ref()) + "\n"
        }
        Format::Text => text.finish(&summary),
    };
    write_all(&mut std::io::stdout().lock(), &out);
    Ok(if summary.failed > 0 {
        ExitCode::from(EXIT_TEST_FAILED)
    } else {
        ExitCode::SUCCESS
    })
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
    fn diagnosed(&mut self, outcome: &TestOutcome, data: serde_json::Value) {
        write_all(
            &mut std::io::stdout().lock(),
            &output::diagnosed_line(outcome, data),
        );
    }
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
    failed: Vec<(TestOutcome, String)>,
    deprecations: Vec<Deprecation>,
    /// 設定の `sources` のうち、計装の対象のファイルがあるもの(集計で、通っていない位置を見るコマンドに並べる)。
    sources: Vec<PathBuf>,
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
            for (outcome, network) in &self.failed {
                text.push_str(&output::failed_test_text(self.paint, &mut sources, outcome));
                text.push_str(network);
            }
        }
        text
    }

    /// 実行が終わった後に出す内容: ファイルの行、失敗の詳細、集計。
    fn finish(&self, summary: &run::Summary) -> String {
        let mut text = String::from("\n");
        text.push_str(&output::files_text(self.paint, &self.files));
        text.push_str(&self.failures());
        text.push_str(&output::summary_text(self.paint, summary, &self.sources));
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
            Status::Passed | Status::NotRun => {}
        }
    }
}

impl Reporter for TextReporter {
    fn browser_failure(&mut self, outcome: &TestOutcome, network: &[serde_json::Value]) {
        self.record(outcome, output::network_text(network));
    }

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
        self.record(outcome, String::new());
    }

    fn deprecation(&mut self, deprecation: &Deprecation) {
        self.deprecations.push(deprecation.clone());
    }
}

impl TextReporter {
    fn record(&mut self, outcome: &TestOutcome, network: String) {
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
            self.failed.push((outcome.clone(), network));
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
