//! `ptest run` の実行: 対象のテストをワーカーで実行し、テストごとの結果と集計を出力の形にする。
//!
//! ワーカーから届いたバイト列(メッセージ、標準出力、パス)は、ここで出力に使う文字列にする。
//! UTF-8 として正しくないバイトは `\xHH` で表し、パスはプロジェクトのルートからの相対パスにする。

use std::collections::HashMap;
use std::ffi::OsStr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ptest_core::affected::version::Version;
use ptest_core::check::{RunCases, RunFile, RunTest};
use ptest_core::config::Config;
use ptest_core::coverage::CoveragePlan;
use ptest_core::php_version::{PhpFacts, worker_xdebug_mode};
use ptest_core::problem::{
    Location, Problem, ProblemKind, RESOURCE_LIMIT_HINT, bytes_text, is_resource_limit, path_text,
};

use crate::coverage::{self, Reports, Setup, THREAD_LINE};
use crate::library::{self, PTEST_DIR};
use crate::paths::Paths;
use crate::pool::{self, Event, FileJob, Flow, JobTest, PoolConfig, Running, StopReason, Stopped};
use crate::protocol::{CaseResult, Differences, Failure, NoticeKind};
use crate::request::{Mode, Requests};
use crate::saving::Saving;
use crate::seeds::Seeds;
use crate::share::{ProcessSettings, Share};
use crate::watching::Watching;
use crate::worker::{OutputSink, Ticker, WorkerConfig, WorkerError};

/// テスト1件の結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Passed,
    Failed,
    Skipped,
    NotRun,
    /// `ptest mutate` の2回目に失敗するテスト(mutant が無くても、子の中で失敗した)。
    FailsWhenRepeated,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Passed => "passed",
            Status::Failed => "failed",
            Status::Skipped => "skipped",
            Status::NotRun => "not_run",
            Status::FailsWhenRepeated => "fails_when_repeated",
        }
    }
}

/// テスト1件の結果を、出力に使う形にしたもの。
#[derive(Debug, Clone, PartialEq)]
pub struct TestOutcome {
    /// テストの ID(組ごとのテストは `[キー]` 付き)。
    pub id: String,
    pub name: String,
    /// テスト関数のあるファイル(出力に使う形)。
    pub file: PathBuf,
    pub line: u32,
    pub status: Status,
    pub duration_ms: f64,
    /// 実行したワーカーの `PTEST_WORKER` の値。スキップでは `None`。
    pub worker: Option<usize>,
    /// 失敗の内容。起きた順。
    pub failures: Vec<FailureOutcome>,
    /// 失敗したテストが標準出力に書いた内容。
    pub output: Option<String>,
    pub skip_reason: Option<String>,
    /// PBT のテストが使った seed。PBT のテストを実行したときだけ。
    pub seed: Option<u64>,
    /// PBT のテストが試行の失敗で失敗したときの、失敗した試行と最小反例。
    pub property: Option<PropertyOutcome>,
}

/// PBT のテストの、失敗した試行と最小反例。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyOutcome {
    pub seed: u64,
    /// 失敗した試行が何件目か(1 から)。
    pub runs: u64,
    pub shrinks: u64,
    /// 最小反例で取った値。取った順。
    pub counterexample: Vec<DrawnOutcome>,
}

/// 最小反例で取った値1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawnOutcome {
    pub label: Option<String>,
    pub location: Option<Location>,
    pub value: String,
}

/// 失敗の内容1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureOutcome {
    pub kind: &'static str,
    pub message: String,
    pub location: Option<Location>,
    pub expected: Option<String>,
    pub actual: Option<String>,
    /// `assert_eq` の失敗の、値の違い。あるときは `expected` と `actual` が無い。
    pub differences: Option<Differences<String>>,
    pub trace: Option<Vec<TraceFrame>>,
    /// 例外の原因(`getPrevious()`)。近い順。
    pub previous: Vec<PreviousOutcome>,
    /// 原因が `previous` の後ろにもあるか。
    pub previous_stopped: bool,
}

/// 失敗にした例外の原因1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousOutcome {
    pub message: String,
    pub location: Option<Location>,
}

/// 呼び出しの履歴の要素1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceFrame {
    pub location: Location,
    pub function: String,
}

/// deprecation 1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deprecation {
    pub message: String,
    pub location: Option<Location>,
    /// 出たテストの ID。テストの外で出たものでは `None`。
    pub id: Option<String>,
}

/// 実行の最後の集計。
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub not_run: usize,
    pub deprecations: usize,
    pub warnings: usize,
    pub duration_ms: f64,
    pub workers: usize,
    /// テストの境界の循環参照の回収を、一度でも省いたか。
    pub collections_skipped: bool,
    /// `--coverage` の実行の行カバレッジ。`--coverage` でなければ `None`。
    pub coverage: Option<CoverageSummary>,
}

/// 行と分岐のカバレッジ。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CoverageSummary {
    /// `sources` の計装の対象のファイルの、通過記録を置いた行の数。
    pub lines_total: u64,
    /// そのうち、テストの実行中に通った行の数。
    pub lines_covered: u64,
    /// 同じファイルの、分岐の側の数。
    pub branches_total: u64,
    /// そのうち、テストの実行中に進んだ側の数。
    pub branches_covered: u64,
    /// 行か分岐の側に、通っていない所が残るファイル。パスのバイト列の昇順。
    pub files: Vec<FileCoverage>,
    /// 計装の対象のファイルのうち、通っていない所が1つも無いファイルの数(`files` に入らないファイル)。
    pub complete_files: u64,
}

/// ファイル1つの、行と分岐のカバレッジ。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileCoverage {
    /// 出力に使う形のパス(プロジェクトの中はルートからの相対パス、外は絶対パス)。
    pub path: PathBuf,
    pub lines_total: u64,
    pub lines_covered: u64,
    pub branches_total: u64,
    pub branches_covered: u64,
}

impl CoverageSummary {
    /// 行の割合([`percent_tenths`])。
    pub fn percent_tenths(&self) -> Option<u64> {
        percent_tenths(self.lines_covered, self.lines_total)
    }

    /// 分岐の割合([`percent_tenths`])。
    pub fn branches_percent_tenths(&self) -> Option<u64> {
        percent_tenths(self.branches_covered, self.branches_total)
    }
}

/// `covered / total` の割合(百分率)を 10 倍して、小数点以下を四捨五入したもの(小数第2位を四捨五入した割合の、
/// 小数第1位までを整数で表したもの)。全てか、1つも通っていないときだけ 100.0 と 0.0 にし、そうでなければ
/// 99.9 と 0.1 に留める。分母が 0 なら `None`。
pub fn percent_tenths(covered: u64, total: u64) -> Option<u64> {
    let total = u128::from(total);
    if total == 0 {
        return None;
    }
    let covered = u128::from(covered);
    let tenths = ((covered * 2000 + total) / (2 * total)).clamp(
        u128::from(covered > 0),
        if covered < total { 999 } else { 1000 },
    );
    u64::try_from(tenths).ok()
}

/// 結果の受け取り手。起きた順に呼ばれる。
pub trait Reporter {
    fn browser_failure(&mut self, outcome: &TestOutcome, _network: &[serde_json::Value]) {
        self.test(outcome);
    }
    fn diagnosed(&mut self, outcome: &TestOutcome, _data: serde_json::Value) {
        self.test(outcome);
    }
    /// 対象のテストの件数が分かった、または変わった(`#[CasesFrom]` の組が分かった)。
    fn total(&mut self, total: usize);
    fn test(&mut self, outcome: &TestOutcome);
    fn deprecation(&mut self, deprecation: &Deprecation);
    /// テストを実行するワーカーの数が決まった(実行するテストがあるときだけ、テストより前に1回)。
    fn workers(&mut self, _count: usize) {}
    fn stop_reason(&mut self) -> Option<Problem> {
        None
    }
}

/// 実行の設定。
pub struct RunOptions<'a> {
    pub root: &'a Path,
    pub config: &'a Config,
    /// 設定の `php` に問い合わせて分かったこと。
    pub php: &'a PhpFacts,
    pub workers: NonZeroUsize,
    /// `--coverage` の実行で、テストの前の準備(計装済みコードの片付けと構文の確認)に同時に使うスレッドと
    /// php の数。ワーカーの数ではなく、CPU のコアの数にする。
    pub preparation: NonZeroUsize,
    /// 失敗の結果を1件受け取ったら、新しいテストを始めないか(`--fail-fast`)。
    pub fail_fast: bool,
    /// ワーカーの標準出力と標準エラー出力の渡し先。
    pub output: Arc<dyn OutputSink>,
    /// `--coverage` の実行で計装するもの。`--coverage` でなければ `None`。
    pub coverage: Option<&'a CoveragePlan>,
    /// `--coverage` の実行で、ワーカーに足す ptest の拡張の読み込みの指定(`-d extension=` の値)。
    pub load_extension: Option<&'a OsStr>,
    /// ワーカーごとに、実行しているテストを書く場所(実行中の表示のため)。`None` なら書かない。
    pub watch: Option<Arc<Watching>>,
    /// PBT のテストの試行の入力を決める、実行の seed。
    pub seed: u64,
    /// `--seed` で seed を指定した実行か。保存した seed を使わず、成功したテストの保存した seed を消さない。
    pub seed_fixed: bool,
    /// テストのディレクトリの全ての PBT のテストの ID。これに無いテストの保存した seed を捨てる。
    pub pbt_tests: &'a [String],
    /// テストのディレクトリの全てのテスト関数の ID(パスと `--filter` で絞る前)。前回失敗したテストの記録の
    /// うち、捨てるものを決めるのに使う。
    pub known_tests: &'a [String],
    /// 計装した実行で、集計に行カバレッジを出すか(`--affected` では出さない)。
    pub coverage_summary: bool,
    /// 計装した実行で、保存するカバレッジに持たせる版。
    pub version: Option<&'a Version>,
    /// 計装する実行の間持つ `.ptest/share/` のロック。計装した後、別のプロセス用の対応表をそこに置く。
    pub share: Option<&'a Share>,
}

/// `files` のテストを実行する。続けられなくなったら、本体が続けられなくなった問題を返す。
pub fn run(
    options: &RunOptions<'_>,
    files: &[RunFile],
    reporter: &mut dyn Reporter,
) -> Result<Summary, Problem> {
    execute(
        options,
        files,
        reporter,
        None,
        None,
        &mut crate::browser::Session::default(),
    )
}

pub fn run_with_session(
    options: &RunOptions<'_>,
    files: &[RunFile],
    reporter: &mut dyn Reporter,
    session: &mut crate::browser::Session,
    source: Option<crate::diagnostics::Source<'_>>,
) -> Result<Summary, Problem> {
    execute(options, files, reporter, None, source, session)
}

pub(crate) fn execute(
    options: &RunOptions<'_>,
    files: &[RunFile],
    reporter: &mut dyn Reporter,
    fuzz: Option<&crate::fuzz::Campaign<'_>>,
    source: Option<crate::diagnostics::Source<'_>>,
    session: &mut crate::browser::Session,
) -> Result<Summary, Problem> {
    let started = Instant::now();
    let paths = Paths::new(options.root);
    let mut state = State {
        diagnostics: source
            .zip(options.coverage)
            .map(|(s, p)| crate::diagnostics::Diagnostics::new(s, options.root, p)),
        paths: &paths,
        reporter,
        total: files
            .iter()
            .flat_map(|f| &f.tests)
            .map(RunTest::initial_count)
            .sum(),
        passed: 0,
        failed: 0,
        skipped: 0,
        deprecations: 0,
        warnings: 0,
        cases_from: HashMap::new(),
        skipping_told: false,
        output: Arc::clone(&options.output),
        saving: None,
        save_failed: None,
        pbt_results: Vec::new(),
        results: Vec::new(),
        case_labels: Vec::new(),
        bootstrap: options
            .config
            .bootstrap
            .as_ref()
            .map(|b| paths.display(absolute(options.root, b).as_os_str().as_encoded_bytes())),
    };
    state.reporter.total(state.total);
    let saved_seeds = (fuzz.is_none() && !options.seed_fixed).then(|| Seeds::load(options.root));
    let requests = Requests {
        config: options.config,
        seed: options.seed,
        saved: saved_seeds.as_ref(),
    };
    // スキップのテストはワーカーに送らず、ここで数える。対象のテストが無いファイルは配らない。
    // `--fail-fast` では、止まった後に位置に来なかったスキップのテストを未実行に数えるので、ワーカーが
    // その位置に来たときに数える。スキップのテストしか無いファイルは配らず、止まらずに終わったときだけ
    // スキップに数える(どのワーカーも、止まった後にはファイルに進まないため)
    let mut jobs = Vec::new();
    let mut job_files = Vec::new();
    let mut skip_only = Vec::new();
    for file in files {
        let runs = file.tests.iter().any(|t| t.skip_reason.is_none());
        if !runs && options.fail_fast {
            skip_only.push(file);
            continue;
        }
        if !options.fail_fast {
            for test in file.tests.iter().filter(|t| t.skip_reason.is_some()) {
                state.report_skipped(file, test);
            }
        }
        if !runs {
            continue;
        }
        let tests: Vec<(usize, JobTest)> = file
            .tests
            .iter()
            .enumerate()
            .filter(|(_, test)| options.fail_fast || test.skip_reason.is_none())
            .map(|(index, test)| (index, requests.job(test, Mode::Run)))
            .collect();
        if fuzz.is_some() {
            for (index, job) in tests {
                job_files.push((file, vec![index]));
                jobs.push(FileJob {
                    file: file.absolute.clone(),
                    tests: vec![job],
                });
            }
            continue;
        }
        job_files.push((file, tests.iter().map(|(i, _)| *i).collect::<Vec<_>>()));
        jobs.push(FileJob {
            file: file.absolute.clone(),
            tests: tests.into_iter().map(|(_, t)| t).collect(),
        });
    }
    let mut processes = ProcessSettings::plain(&options.config.containers);
    // 実行するテストが無くても、集計に出す分母のために準備する
    let coverage = match options.coverage {
        Some(plan) => {
            let prepared = coverage::prepare(&Setup {
                root: options.root,
                plan,
                php: &options.config.php,
                load_extension: options.load_extension,
                processes: options.preparation.get(),
                mutate: false,
            })?;
            if let Some(share) = options.share {
                let placed = share.place(&prepared)?;
                processes = share.settings(
                    &placed,
                    options.load_extension,
                    options.config.record_wait_secs,
                );
            }
            if fuzz.is_none() {
                let empty = Version::default();
                let version = options.version.unwrap_or(&empty);
                let saving = Saving::new(options.root, prepared.keys, &plan.tests, version).map_err(|error| {
                    Problem::new(
                        ProblemKind::Internal,
                        format!(
                            "Cannot create coverage storage ({error}). Check write permissions on {PTEST_DIR}/."
                        ),
                        Vec::new(),
                    )
                })?;
                state.saving = Some(saving);
            }
            Some(prepared.process)
        }
        None => None,
    };
    let workers = if jobs.is_empty() {
        // 実行したテストが無くても、テストのディレクトリから無くなったテストの seed は捨てる
        if fuzz.is_none() {
            save_seeds(options, &[])?;
            save_failed(options, &[], &[])?;
        }
        0
    } else {
        let library = library::export(options.root).map_err(|e| e.problem())?;
        let ticker = Ticker::start().map_err(|error| thread_problem(&error))?;
        // develop モードは、投げられた例外に関わるオブジェクトを解放しないので外す
        let xdebug_mode = worker_xdebug_mode(&options.php.xdebug_modes);
        let reports = coverage.as_ref().map(|c| c.reports.clone());
        let config = PoolConfig {
            worker: WorkerConfig {
                php: options.config.php.clone(),
                root: options.root.to_path_buf(),
                library,
                output: Arc::clone(&options.output),
                xdebug_mode,
                ticker: Arc::new(ticker),
                // 起動するワーカーの数が分かってから、`pool::run` が下の `spin` で決める
                spin: false,
                coverage,
                processes: Arc::new(processes),
                refuse_after_abort: false,
            },
            bootstrap: options
                .config
                .bootstrap
                .as_ref()
                .map(|b| absolute(options.root, b)),
            fail_on_warning: options.config.fail_on_warning,
            workers: options.workers,
            isolate_files: options.config.isolate_files,
            spin: options.config.spin,
            timeout: Duration::from_secs(options.config.timeout_secs.get()),
            fail_fast: options.fail_fast,
            files_done: options.coverage.is_some(),
            outside_hits: options.coverage.is_some() && fuzz.is_none(),
            watch: options.watch.clone(),
        };
        let browser = options.config.browser.as_ref();
        let is_browser = |file: &RunFile| browser.is_some_and(|b| b.owns(&file.absolute));
        let mut phases = [(vec![], vec![]), (vec![], vec![])];
        for (job, info) in jobs.into_iter().zip(job_files) {
            let phase = &mut phases[usize::from(is_browser(info.0))];
            phase.0.push(job);
            phase.1.push(info);
        }
        let browser_workers = browser.map_or(options.workers, |b| b.workers.min(options.workers));
        let count = options
            .workers
            .get()
            .min(phases[0].0.len())
            .max(browser_workers.get().min(phases[1].0.len()));
        state.reporter.workers(count);
        let mut ran = Ok(0);
        for (phase, (jobs, job_files)) in phases.into_iter().enumerate() {
            if jobs.is_empty() || ran.is_err() || (options.fail_fast && state.failed > 0) {
                continue;
            }
            let mut pool_config = config.clone();
            if phase == 1 {
                state.cases_from.clear();
                pool_config.workers = browser_workers;
                // ブラウザテストのサーバーとブラウザは、ワーカーに結び付いている
                pool_config.isolate_files = false;
                if let Err(error) = session.configure(
                    &mut pool_config,
                    options,
                    jobs.len().min(browser_workers.get()),
                    state.diagnostics.is_some(),
                ) {
                    ran = Err(error);
                    break;
                }
            }
            let previous = ran.unwrap_or_default();
            ran = pool::run_with_campaign(
                &pool_config,
                jobs,
                &mut |event| {
                    let flow = state.on_event(&job_files, event);
                    if let Some(error) = state.reporter.stop_reason() {
                        state.save_failed = Some(error);
                        return Flow::Stop;
                    }
                    flow
                },
                fuzz,
            )
            .map(|workers| workers.max(previous))
            .map_err(|stopped| match stopped.reason {
                StopReason::Requested => state
                    .save_failed
                    .take()
                    .unwrap_or_else(|| state.stopped_problem(&job_files, &stopped)),
                _ => state.stopped_problem(&job_files, &stopped),
            });
            if let Some(reports) = &reports {
                reports.settle();
                if let Some(message) = reports.unavailable() {
                    if ran.is_ok() {
                        ran = Err(Problem::new(
                            ProblemKind::Internal,
                            format!(
                                "{}. Aborted because uninstrumented code would underreport coverage.",
                                bytes_text(&paths.relative_in(&message))
                            ),
                            vec![],
                        ));
                    }
                    break;
                }
            }
            if ran.is_ok()
                && let Some(d) = &mut state.diagnostics
            {
                d.confirm(state.reporter);
            }
        }
        if let Some(diagnostics) = &mut state.diagnostics {
            if ran.is_ok()
                && let Some(file) = diagnostics.missing()
            {
                let test = &file.tests[0];
                if options.fail_fast {
                    diagnostics.resolve(Status::NotRun, &[]);
                } else if test.skip_reason.is_some() {
                    diagnostics.resolve(Status::Skipped, &[]);
                } else {
                    let job = FileJob {
                        file: file.absolute.clone(),
                        tests: vec![requests.job(test, Mode::Run)],
                    };
                    let mut extra = config.clone();
                    // A wrapper used only by the comparison must not invalidate the
                    // normal tests' saved coverage for the next --affected run.
                    let extra_reports = Reports::default();
                    if let Some(process) = &mut extra.worker.coverage {
                        process.reports = extra_reports.clone();
                    }
                    if is_browser(file)
                        && let Err(error) = session.configure(&mut extra, options, 1, false)
                    {
                        ran = Err(error);
                    } else if let Err(stopped) = pool::run_with_campaign(
                        &extra,
                        vec![job],
                        &mut |event| {
                            if let Event::Result { result, .. } = event {
                                diagnostics.stage(
                                    if result.failures.is_empty() {
                                        Status::Passed
                                    } else {
                                        Status::Failed
                                    },
                                    &result.hits,
                                );
                            }
                            Flow::Continue
                        },
                        None,
                    ) {
                        ran = Err(state.stopped_problem(&[(file, vec![0])], &stopped));
                    }
                    extra_reports.settle();
                    if ran.is_ok()
                        && let Some(message) = extra_reports.unavailable()
                    {
                        ran = Err(Problem::new(
                            ProblemKind::Internal,
                            bytes_text(&paths.relative_in(&message)),
                            vec![],
                        ));
                    }
                }
            }
            if let Some(d) = &mut state.diagnostics {
                if ran.is_ok() {
                    d.confirm(state.reporter);
                }
                d.flush(state.reporter);
            }
        }
        // 実行を中止するときも、それまでに結果が出たテストの分は保存する
        let saved = match state.saving.as_mut() {
            Some(saving) => match saving.finish() {
                Err((test_file, error)) => Err(save_problem(&test_file, &error)),
                Ok(()) => saving
                    .forget_removed()
                    .and_then(|()| {
                        // 計装されないまま実行されたファイルがあれば、この実行で保存したテストに印を付ける
                        match reports.as_ref().and_then(Reports::wrapper) {
                            Some(_) => saving.mark_written(),
                            None => Ok(()),
                        }
                    })
                    .map_err(|error| {
                    Problem::new(
                        ProblemKind::Internal,
                        format!(
                            "Cannot remove coverage for deleted test files ({error}). Check write permissions on {PTEST_DIR}/."
                        ),
                        Vec::new(),
                    )
                }),
            },
            None => Ok(()),
        };
        let seeds = if fuzz.is_none() {
            save_seeds(options, &state.pbt_results).and(save_failed(
                options,
                &state.results,
                &state.case_labels,
            ))
        } else {
            Ok(())
        };
        if let Some(reports) = &reports {
            tell_skipped(reports, &paths, options.output.as_ref());
            // テストが fork した子や、結果を返した後のワーカーの php を、拡張が止めていた
            if ran.is_ok()
                && let Some(message) = reports.unavailable()
            {
                return Err(Problem::new(
                    ProblemKind::Internal,
                    format!(
                        "{}. Aborted because uninstrumented code would underreport coverage.",
                        bytes_text(&paths.relative_in(&message))
                    ),
                    Vec::new(),
                ));
            }
        }
        let workers = ran?;
        saved?;
        seeds?;
        workers
    };
    // `--fail-fast` では、失敗を受け取ったら止まる
    if state.failed == 0 {
        for file in skip_only {
            for test in &file.tests {
                state.report_skipped(file, test);
            }
        }
    }
    Ok(Summary {
        total: state.total,
        passed: state.passed,
        failed: state.failed,
        skipped: state.skipped,
        // `--fail-fast` で始めなかったテスト。組が分かる前の `#[CasesFrom]` のテストは1件と数える
        not_run: if options.fail_fast {
            state
                .total
                .saturating_sub(state.passed + state.failed + state.skipped)
        } else {
            0
        },
        deprecations: state.deprecations,
        warnings: state.warnings,
        // `--coverage` では、テストの前に行った計装の時間も含める(計装済みコードの確認は、この中で行う)
        duration_ms: match options.coverage {
            Some(plan) => (started.elapsed() + plan.took).as_secs_f64() * 1000.0,
            None => started.elapsed().as_secs_f64() * 1000.0,
        },
        workers,
        collections_skipped: state.skipping_told,
        coverage: state
            .saving
            .as_ref()
            .filter(|_| options.coverage_summary)
            .map(Saving::summary),
    })
}

/// テストが php のスレッドを作っていたら、そのことを標準エラー出力に1行出す。計装の対象のファイルが、利用者の
/// stream wrapper かフィルタを通して読まれて、計装されないまま実行されていたら、そのことも1行出す。どちらも実行
/// ごとに1回。
fn tell_skipped(reports: &Reports, paths: &Paths, output: &dyn OutputSink) {
    if reports.thread() {
        output.write(0, THREAD_LINE.as_bytes());
    }
    let Some(file) = reports.wrapper() else {
        return;
    };
    let line = format!(
        "ptest: source files loaded through a custom stream wrapper or filter ran without instrumentation (first file: {}). Their executed lines are excluded from coverage.\n",
        path_text(&paths.display(&file))
    );
    output.write(0, line.as_bytes());
}

fn absolute(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

/// 結果が出たテストの、前回失敗したテストの記録を更新する。実行を中止するときも、それまでに結果が出たテストの
/// 分を反映する。記録は読み直してから、この実行の分だけを変える。`case_labels` は、組が分かった
/// `#[CasesFrom]` のテストの (テスト関数の ID, 組のキー)。
fn save_failed(
    options: &RunOptions<'_>,
    results: &[(String, bool)],
    case_labels: &[(String, Vec<String>)],
) -> Result<(), Problem> {
    let mut failed = crate::failed::Failed::load(options.root);
    failed.update(
        results.iter().map(|(id, failed)| (id.as_str(), *failed)),
        case_labels,
        options.known_tests,
    );
    failed.save(options.root).map_err(|error| {
        Problem::new(
            ProblemKind::Internal,
            format!(
                "Cannot save failed test records ({error}). Check write permissions on {PTEST_DIR}/."
            ),
            Vec::new(),
        )
    })
}

/// 失敗した PBT のテストの seed を保存し、全ての試行が成功したテストと、テストのディレクトリから無くなった
/// テストの seed を消す。実行を中止するときも、それまでに結果が出たテストの分を反映する。保存した seed は
/// 読み直してから、この実行の分だけを変える(同じプロジェクトで同時に動いた実行が保存した seed を消さない)。
fn save_seeds(options: &RunOptions<'_>, results: &[(String, u64, bool)]) -> Result<(), Problem> {
    let mut seeds = Seeds::load(options.root);
    seeds.update(
        results
            .iter()
            .map(|(id, seed, failed)| (id.as_str(), *seed, *failed)),
        options.seed_fixed,
        options.pbt_tests,
    );
    seeds.save(options.root).map_err(|error| {
        Problem::new(
            ProblemKind::Internal,
            format!(
                "Cannot save seeds for failed property tests ({error}). Check write permissions on {PTEST_DIR}/."
            ),
            Vec::new(),
        )
    })
}

struct State<'a> {
    diagnostics: Option<crate::diagnostics::Diagnostics<'a>>,
    paths: &'a Paths,
    reporter: &'a mut dyn Reporter,
    total: usize,
    passed: usize,
    failed: usize,
    skipped: usize,
    deprecations: usize,
    warnings: usize,
    /// `#[CasesFrom]` の (ファイルの位置, テストの位置) ごとの組のキー。
    cases_from: HashMap<(usize, usize), Vec<String>>,
    /// テストの後の循環参照の回収を省いたことを、標準エラー出力に出したか。実行ごとに1回だけ出す。
    skipping_told: bool,
    /// ワーカーの標準出力と標準エラー出力の渡し先。ワーカーを作り直した理由もここに出す。
    output: Arc<dyn OutputSink>,
    /// 準備ファイル(出力に使う形)。
    bootstrap: Option<PathBuf>,
    /// `--coverage` の実行で、テスト単位のカバレッジを保存するもの。
    saving: Option<Saving<'a>>,
    /// カバレッジを保存できずに実行を中止するときの問題。
    save_failed: Option<Problem>,
    /// 結果が出た PBT のテスト: (テストの ID, 使った seed, 失敗したか)。
    pbt_results: Vec<(String, u64, bool)>,
    /// 結果が出たテスト: (組を含むテストの ID, 失敗したか)。
    results: Vec<(String, bool)>,
    /// 組が分かった `#[CasesFrom]` のテスト: (テスト関数の ID, 組のキー)。
    case_labels: Vec<(String, Vec<String>)>,
}

/// テストの実行に使うスレッドを OS が作らせなかった(プロセスの数の制限など)ので、実行を中止する問題。
/// ワーカーの不具合ではないので、作れた分のスレッドで続けたり、ワーカーを作り直したりはしない。
fn thread_problem(error: &std::io::Error) -> Problem {
    Problem::new(
        ProblemKind::Internal,
        format!(
            "Cannot create a test thread ({error}). Check memory and process limits (e.g. ulimit)."
        ),
        Vec::new(),
    )
}

/// テストファイル `test_file` のカバレッジを保存できなかったので、実行を中止する問題。
fn save_problem(test_file: &Path, error: &std::io::Error) -> Problem {
    Problem::new(
        ProblemKind::Internal,
        format!(
            "Cannot save coverage for test file {} ({error}). Check write permissions on {PTEST_DIR}/.",
            path_text(test_file)
        ),
        Vec::new(),
    )
}

type JobFiles<'a> = [(&'a RunFile, Vec<usize>)];

/// ワーカーに渡したファイルとテストの位置から、元のファイルとテスト。
fn job_target<'b>(
    job_files: &'b JobFiles<'_>,
    file: usize,
    test: usize,
) -> (&'b RunFile, &'b RunTest) {
    let (run_file, indexes) = &job_files[file];
    (run_file, &run_file.tests[indexes[test]])
}

impl State<'_> {
    fn report_skipped(&mut self, file: &RunFile, test: &RunTest) {
        let ids: Vec<String> = match &test.cases {
            RunCases::Listed { labels, selected } => selected
                .iter()
                .map(|&i| format!("{}[{}]", test.id, labels[i]))
                .collect(),
            RunCases::None | RunCases::From(_) => vec![test.id.clone()],
        };
        for id in ids {
            self.skipped += 1;
            let outcome = TestOutcome {
                id,
                name: test.name.clone(),
                file: file.path.clone(),
                line: test.line,
                status: Status::Skipped,
                duration_ms: 0.0,
                worker: None,
                failures: Vec::new(),
                output: None,
                skip_reason: test.skip_reason.clone(),
                seed: None,
                property: None,
            };
            self.results.push((outcome.id.clone(), false));
            if let Some(d) = &mut self.diagnostics {
                d.receive(self.reporter, outcome, &[], None);
            } else {
                self.reporter.test(&outcome);
            }
        }
    }

    /// 実行中のテストの、組を含む ID。
    fn id(&self, job_files: &JobFiles<'_>, running: Running) -> String {
        let (_, test) = job_target(job_files, running.file, running.test);
        match running.case {
            None => test.id.clone(),
            Some(case) => format!(
                "{}[{}]",
                test.id,
                self.label(test, running.file, running.test, case)
            ),
        }
    }

    fn label<'a>(&'a self, test: &'a RunTest, file: usize, index: usize, case: usize) -> &'a str {
        match &test.cases {
            RunCases::Listed { labels, .. } => labels.get(case),
            RunCases::From(_) => self
                .cases_from
                .get(&(file, index))
                .and_then(|labels| labels.get(case)),
            RunCases::None => None,
        }
        .map_or("", String::as_str)
    }

    fn on_event(&mut self, job_files: &JobFiles<'_>, event: Event) -> Flow {
        match event {
            Event::Skipped { file, test } => {
                let (run_file, run_test) = job_target(job_files, file, test);
                self.report_skipped(run_file, run_test);
            }
            Event::Cases { file, test, labels } => {
                let labels: Vec<String> = labels.iter().map(|l| bytes_text(l)).collect();
                let (run_file, run_test) = job_target(job_files, file, test);
                if let Some(saving) = self.saving.as_mut() {
                    saving.cases(file, &run_file.path, &run_test.id, &labels);
                }
                self.case_labels.push((run_test.id.clone(), labels.clone()));
                // 1件と数えていたテストを、組の数で数え直す
                self.total = self.total - 1 + labels.len();
                self.cases_from.entry((file, test)).or_insert(labels);
                self.reporter.total(self.total);
            }
            Event::Result {
                worker,
                file,
                test,
                result,
                ..
            } => {
                let running = Running {
                    file,
                    test,
                    case: result.case,
                };
                let id = self.id(job_files, running);
                if let Some(reason) = &result.handler {
                    // テストの失敗にはしないが、同じファイルの次のテストから static の状態が無くなるので、
                    // 利用者が原因を追えるように出す
                    let line = format!(
                        "ptest: restarted PHP worker {worker} after test {id}: {}\n",
                        bytes_text(reason)
                    );
                    self.output.write(worker, line.as_bytes());
                }
                if result.deferred && !self.skipping_told {
                    self.skipping_told = true;
                    let line = format!(
                        "ptest: deferred cycle collection after some tests because it was slow and collected nothing (first after test {id} in PHP worker {worker}). Destructors may run during a later test or its cleanup and affect its result. Failure messages will note the deferral.\n"
                    );
                    self.output.write(worker, line.as_bytes());
                }
                let (run_file, run_test) = job_target(job_files, file, test);
                if let Some(saving) = self.saving.as_mut()
                    && let Err((test_file, error)) =
                        saving.result(worker, file, &run_file.path, run_test, id.clone(), &result)
                {
                    self.save_failed = Some(save_problem(&test_file, &error));
                    return Flow::Stop;
                }
                let outcome = outcome_of(self.paths, id, (run_file, run_test), worker, &result);
                if let Some(seed) = outcome.seed {
                    self.pbt_results
                        .push((run_test.id.clone(), seed, !result.failures.is_empty()));
                }
                match outcome.status {
                    Status::Passed => self.passed += 1,
                    // `ptest run` は作らない
                    Status::Failed | Status::FailsWhenRepeated => self.failed += 1,
                    Status::Skipped => self.skipped += 1,
                    Status::NotRun => {}
                }
                self.results.push((
                    outcome.id.clone(),
                    matches!(outcome.status, Status::Failed | Status::FailsWhenRepeated),
                ));
                if let Some(d) = &mut self.diagnostics {
                    d.receive(
                        self.reporter,
                        outcome,
                        &result.hits,
                        result.browser.as_deref().cloned(),
                    );
                } else if let Some(browser) = result.browser.as_deref()
                    && let Some(network) = browser["network"].as_array()
                {
                    self.reporter.browser_failure(&outcome, network);
                } else {
                    self.reporter.test(&outcome);
                }
            }
            Event::Notice {
                running, notice, ..
            } => match notice.kind {
                NoticeKind::Warning => self.warnings += 1,
                NoticeKind::Deprecation => {
                    self.deprecations += 1;
                    let id = running
                        .filter(|_| notice.in_test)
                        .map(|r| self.id(job_files, r));
                    let deprecation = Deprecation {
                        message: bytes_text(&notice.message),
                        location: notice.place.as_ref().map(|p| self.paths.location(p)),
                        id,
                    };
                    self.reporter.deprecation(&deprecation);
                }
            },
            Event::BootstrapHits { hits } => {
                if let Some(saving) = self.saving.as_mut() {
                    saving.bootstrap_hits(&hits);
                }
            }
            Event::LoadHits { file, hits } => {
                if let Some(saving) = self.saving.as_mut() {
                    let (run_file, _) = &job_files[file];
                    saving.load_hits(file, &run_file.path, &hits);
                }
            }
            Event::CasesHits { file, test, hits } => {
                if let Some(saving) = self.saving.as_mut() {
                    let (run_file, run_test) = job_target(job_files, file, test);
                    saving.cases_hits(file, &run_file.path, &run_test.id, &hits);
                }
            }
            Event::FileDone { file } => {
                if let Some(saving) = self.saving.as_mut()
                    && let Err((test_file, error)) = saving.file_done(file)
                {
                    self.save_failed = Some(save_problem(&test_file, &error));
                    return Flow::Stop;
                }
            }
        }
        Flow::Continue
    }

    /// 実行を続けられなくなったときの問題。
    fn stopped_problem(&self, job_files: &JobFiles<'_>, stopped: &Stopped) -> Problem {
        let worker = stopped.worker;
        let during = stopped
            .running
            .map(|r| format!(" Running test: {}.", self.id(job_files, r)))
            .unwrap_or_default();
        let mut locations = Vec::new();
        let mut kind = ProblemKind::Internal;
        let (reason, output) = match &stopped.reason {
            StopReason::Worker(WorkerError::Exited { status, output }) => {
                let status = status.map_or_else(|| "unknown".to_owned(), |s| s.to_string());
                (
                    format!(
                        "PHP worker {worker} exited without a result (status: {status}).{during}"
                    ),
                    output.clone(),
                )
            }
            StopReason::Worker(WorkerError::Unreadable { output }) => (
                format!("Stopped PHP worker {worker} because its reply was unreadable.{during}"),
                output.clone(),
            ),
            StopReason::Worker(WorkerError::Spawn(error)) => {
                // 資源の制限で起動できなかったのなら、設定を直しても起動できない
                let hint = if is_resource_limit(error) {
                    RESOURCE_LIMIT_HINT
                } else {
                    "Check the php setting in ptest.toml."
                };
                (
                    format!("Cannot start PHP worker ({error}). {hint}"),
                    Vec::new(),
                )
            }
            StopReason::Worker(WorkerError::Thread(error)) => return thread_problem(error),
            StopReason::Worker(WorkerError::Io(error)) => (
                format!("Cannot communicate with PHP worker {worker} ({error}).{during}"),
                stopped.output.clone().unwrap_or_default(),
            ),
            StopReason::Worker(WorkerError::TimedOut) => (
                format!("PHP worker {worker} did not reply before the deadline.{during}"),
                stopped.output.clone().unwrap_or_default(),
            ),
            StopReason::Worker(WorkerError::Protocol(error)) => (
                format!(
                    "Cannot read reply from PHP worker {worker} ({}).{during}",
                    error.reason
                ),
                stopped.output.clone().unwrap_or_default(),
            ),
            StopReason::BootstrapFailed { detail, place } => {
                kind = ProblemKind::Bootstrap;
                let bootstrap = self.bootstrap.clone().unwrap_or_default();
                // 例外と fatal error の場所が分からなければ、準備ファイルを指す
                locations.push(place.as_ref().map_or_else(
                    || Location {
                        file: bootstrap.clone(),
                        line: 1,
                    },
                    |p| self.paths.location(p),
                ));
                (
                    format!(
                        "Failed to load bootstrap file {}: {}",
                        path_text(&bootstrap),
                        bytes_text(detail)
                    ),
                    stopped.output.clone().unwrap_or_default(),
                )
            }
            StopReason::Mismatch(message) | StopReason::Unrecoverable(message) => (
                format!("{}.{during}", bytes_text(message)),
                stopped.output.clone().unwrap_or_default(),
            ),
            // 中止を求めたときは、その理由を先に覚えているので、ここには来ない
            StopReason::Requested => ("Run aborted.".to_owned(), Vec::new()),
            StopReason::Unexpected(reply) => (
                format!("Unexpected reply from PHP worker {worker} ({reply}).{during}"),
                stopped.output.clone().unwrap_or_default(),
            ),
            StopReason::Process(problem) => {
                kind = ProblemKind::Process;
                (crate::share::process_reason(problem, &during), Vec::new())
            }
            StopReason::Coverage(message) => (
                format!(
                    "{}. Aborted because uninstrumented code would underreport coverage.{during}",
                    bytes_text(&self.paths.relative_in(message))
                ),
                // 拡張が php を止めたときの fatal error の内容は、説明に書いたこと(元のファイル)と同じで、出力に
                // 使う形にしていないパスを含むので添えない(標準エラー出力には出ている)
                Vec::new(),
            ),
        };
        let mut problem = Problem::new(kind, reason, locations);
        problem.output = bytes_text(&output);
        problem
    }
}

/// ワーカーが返したテスト1件の結果を、出力に使う形にする。
pub(crate) fn outcome_of(
    paths: &Paths,
    id: String,
    (file, test): (&RunFile, &RunTest),
    worker: usize,
    result: &CaseResult,
) -> TestOutcome {
    let failed = !result.failures.is_empty();
    TestOutcome {
        id,
        name: test.name.clone(),
        file: file.path.clone(),
        line: test.line,
        status: if failed {
            Status::Failed
        } else {
            Status::Passed
        },
        duration_ms: nanos_to_ms(result.duration_ns),
        worker: Some(worker),
        failures: result
            .failures
            .iter()
            .map(|f| failure_outcome(paths, f))
            .collect(),
        output: (failed && !result.output.is_empty()).then(|| bytes_text(&result.output)),
        skip_reason: None,
        seed: result.seed,
        property: failed.then(|| property_outcome(paths, result)).flatten(),
    }
}

fn property_outcome(paths: &Paths, result: &CaseResult) -> Option<PropertyOutcome> {
    let counterexample = result.counterexample.as_deref()?;
    Some(PropertyOutcome {
        seed: result.seed?,
        runs: counterexample.runs,
        shrinks: counterexample.shrinks,
        counterexample: counterexample
            .values
            .iter()
            .map(|drawn| DrawnOutcome {
                label: drawn.label.as_deref().map(bytes_text),
                location: drawn.place.as_ref().map(|p| paths.location(p)),
                value: bytes_text(&drawn.value),
            })
            .collect(),
    })
}

fn failure_outcome(paths: &Paths, failure: &Failure) -> FailureOutcome {
    FailureOutcome {
        kind: failure.kind.as_str(),
        message: bytes_text(&failure.message),
        location: failure.place.as_ref().map(|p| paths.location(p)),
        expected: failure.expected.as_deref().map(bytes_text),
        actual: failure.actual.as_deref().map(bytes_text),
        differences: failure
            .differences
            .as_ref()
            .map(|d| d.map(|text| bytes_text(text))),
        trace: failure.trace.as_ref().map(|frames| {
            frames
                .iter()
                .map(|frame| TraceFrame {
                    location: paths.location(&frame.place),
                    function: bytes_text(&paths.relative_in(&frame.function)),
                })
                .collect()
        }),
        previous: failure
            .previous
            .iter()
            .map(|cause| PreviousOutcome {
                message: bytes_text(&cause.message),
                location: cause.place.as_ref().map(|p| paths.location(p)),
            })
            .collect(),
        previous_stopped: failure.previous_stopped,
    }
}

/// テストの ID の組の部分(`[キー]` の中身)を足した ID。
fn nanos_to_ms(nanos: u64) -> f64 {
    // f64 の仮数(53 ビット)を超えるのは約 104 日より長い実行時間だけで、表示の精度は足りる
    nanos as f64 / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tenths(lines_covered: u64, lines_total: u64) -> Option<u64> {
        percent_tenths(lines_covered, lines_total)
    }

    #[test]
    fn thread_the_system_refuses_is_an_internal_problem_that_points_at_resource_limits() {
        let problem = thread_problem(&std::io::Error::from_raw_os_error(11));

        assert_eq!(problem.kind, ProblemKind::Internal);
        assert_eq!(
            problem.message,
            format!(
                "Cannot create a test thread ({}). Check memory and process limits (e.g. ulimit).",
                std::io::Error::from_raw_os_error(11)
            )
        );
        assert!(problem.locations.is_empty());
    }

    struct Silent;

    impl Reporter for Silent {
        fn total(&mut self, _total: usize) {}
        fn test(&mut self, _outcome: &TestOutcome) {}
        fn deprecation(&mut self, _deprecation: &Deprecation) {}
    }

    /// ワーカー 2 が、テストを実行していないときに `reason` で止まったときの問題。
    fn stopped_problem(reason: StopReason) -> Problem {
        let paths = Paths::new(Path::new("/project"));
        let mut reporter = Silent;
        let state = State {
            diagnostics: None,
            paths: &paths,
            reporter: &mut reporter,
            total: 0,
            passed: 0,
            failed: 0,
            skipped: 0,
            deprecations: 0,
            warnings: 0,
            cases_from: HashMap::new(),
            skipping_told: false,
            output: Arc::new(crate::worker::CollectedOutput::default()),
            bootstrap: None,
            saving: None,
            save_failed: None,
            pbt_results: Vec::new(),
            results: Vec::new(),
            case_labels: Vec::new(),
        };
        let stopped = Stopped {
            worker: 2,
            running: None,
            reason,
            output: Some(Vec::new()),
        };
        state.stopped_problem(&[], &stopped)
    }

    #[test]
    fn run_stopped_because_a_thread_could_not_be_created_is_the_same_problem() {
        let problem = stopped_problem(StopReason::Worker(WorkerError::Thread(
            std::io::Error::from_raw_os_error(11),
        )));

        assert_eq!(
            problem,
            thread_problem(&std::io::Error::from_raw_os_error(11))
        );
    }

    #[test]
    fn worker_that_cannot_start_for_a_resource_limit_points_at_the_limit_not_the_setting() {
        // EAGAIN(プロセスの数の制限)、EMFILE(開けるファイルの数の制限)
        for errno in [11, 24] {
            let error = std::io::Error::from_raw_os_error(errno);
            let text = error.to_string();

            let problem = stopped_problem(StopReason::Worker(WorkerError::Spawn(error)));

            assert_eq!(problem.kind, ProblemKind::Internal);
            assert_eq!(
                problem.message,
                format!(
                    "Cannot start PHP worker ({text}). Check memory and process limits (e.g. ulimit)."
                )
            );
        }
    }

    #[test]
    fn worker_that_cannot_start_because_php_is_missing_points_at_the_setting() {
        let error = std::io::Error::from_raw_os_error(2);
        let text = error.to_string();

        let problem = stopped_problem(StopReason::Worker(WorkerError::Spawn(error)));

        assert_eq!(problem.kind, ProblemKind::Internal);
        assert_eq!(
            problem.message,
            format!("Cannot start PHP worker ({text}). Check the php setting in ptest.toml.")
        );
    }

    #[test]
    fn percent_shows_all_or_none_only_when_it_is_exactly_so() {
        assert_eq!(tenths(1999, 2000), Some(999));
        assert_eq!(tenths(1, 2001), Some(1));
        assert_eq!(tenths(2000, 2000), Some(1000));
        assert_eq!(tenths(0, 5), Some(0));
    }
}
