//! `ptest mutate` の実行: 単独での実行、mutant の実行、タイムアウトになった mutant の実行し直し。
//!
//! テストは全て、テストファイル1つを読み込んだ php ワーカー(親)から fork した子で実行する
//! ([`Worker::fork_run`])。単独での実行と実行し直しはテスト1件の子で、mutant の実行は、mutant と
//! テストファイルの組ごとのファイル単位の子で行う。親は、テストファイルごとに起動し、そのファイルの
//! テストを実行し終えたら終わらせる。

use std::collections::{BTreeSet, HashSet};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ptest_core::check::{RunCases, RunFile, RunTest};
use ptest_core::config::Config;
use ptest_core::coverage::CoveragePlan;
use ptest_core::mutation::Chosen;
use ptest_core::php_version::{PhpFacts, worker_xdebug_mode};
use ptest_core::problem::{
    Location, Problem, ProblemKind, RESOURCE_LIMIT_HINT, bytes_text, is_resource_limit, path_text,
};

use crate::coverage::unavailable_in_fatal;
use crate::library;
use crate::paths::Paths;
use crate::protocol::{
    CaseResult, CasesRequest, ChildRequest, Command, Failure, FailureKind, PreloadFile, Reply,
    TestRequest,
};
use crate::run::{TestOutcome, outcome_of};
use crate::worker::{
    ChildEnd, CoverageProcess, ForkError, ForkRun, Listener, OutputSink, Ticker, Worker,
    WorkerConfig, WorkerError,
};

/// mutant を有効にしたテスト1件の上限の、単独での実行の時間に掛ける倍率。
pub const TIMEOUT_FACTOR: u32 = 10;

/// mutant を有効にしたテスト1件の上限の、倍率を掛けた後に足す時間。
pub const TIMEOUT_EXTRA: Duration = Duration::from_millis(100);

/// 実行の設定。
pub struct MutateOptions<'a> {
    pub root: &'a Path,
    pub config: &'a Config,
    pub php: &'a PhpFacts,
    /// 同時に動かす親の数の上限。
    pub workers: NonZeroUsize,
    pub output: Arc<dyn OutputSink>,
    pub plan: &'a CoveragePlan,
    /// ワーカーを起動するときに足すもの(計装済みコードと mutant の切り替え)。
    pub process: CoverageProcess,
    /// 対象の mutant。
    pub chosen: &'a [Chosen],
}

/// mutant の状態(確認済みは、呼び出し側が survived から決める)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutantStatus {
    Killed,
    Survived,
    ExcludedTests,
    LoadOnly,
    NoTests,
}

/// mutant 1件の判定。
#[derive(Debug, Clone, PartialEq)]
pub struct MutantOutcome {
    /// [`MutateOptions::chosen`] の位置。
    pub chosen: usize,
    pub status: MutantStatus,
    /// その行を通るテストの ID(単独で失敗するテストを含む)。ID のバイトの昇順。
    pub tests: Vec<String>,
    /// 読み込みの間にも実行された行か。
    pub also_in_load: bool,
    /// killed のとき、失敗したテストの ID と失敗の種別。
    pub killed_by: Option<(String, &'static str)>,
    /// mutant のテストが1件も無いので、実行せずに survived にしたか。
    pub unexecuted: bool,
}

/// 結果の受け取り手。分かった順に呼ばれる。
pub trait MutateReporter {
    /// 単独で失敗するテスト1件。
    fn failed_alone(&mut self, outcome: &TestOutcome);
    /// 状態が決まった mutant 1件。
    fn mutant(&mut self, outcome: &MutantOutcome);
    /// 実行の通知1件。
    fn notice(&mut self, notice: &Notice);
    /// 結果が変わったテスト1件(同じテストの同じ変わり方は1回だけ)。
    fn changed(&mut self, changed: &Changed);
}

/// 結果が変わったテストの変わり方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// ファイル単位の子の中で失敗し、テスト1件の子で実行し直すと成功した。
    FailedAfterOthers,
    /// ファイル単位の子の中で、mutant の演算子を実行せずに成功し、テスト1件の子で実行し直すと失敗した。
    PassedAfterOthers,
    /// 先読みを使わないテスト(先読みした親での事前の実行で、成功か失敗かが単独での実行と違った)。
    DiffersWithPreload,
}

impl Change {
    /// JSONL の `change` の値。
    pub fn as_str(self) -> &'static str {
        match self {
            Change::FailedAfterOthers => "failed_after_others",
            Change::PassedAfterOthers => "passed_after_others",
            Change::DiffersWithPreload => "differs_with_preload",
        }
    }
}

/// 結果が変わったテスト1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    /// テストの ID。
    pub test: String,
    pub change: Change,
    /// 起きた mutant のうち1件の、[`MutateOptions::chosen`] の位置。
    pub mutant: Option<usize>,
}

/// 実行の集計(状態ごとの件数は、受け取り手が数える)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MutateSummary {
    pub tests_failed_alone: usize,
    /// 同時に動かした親の数の最大。
    pub workers: usize,
}

/// テスト1件(組のあるテストでは組1つ)。
#[derive(Debug, Clone)]
struct Unit {
    file: usize,
    test: usize,
    id: String,
    cases: CasesRequest,
}

/// 単独での実行の、テスト1件の結果。
#[derive(Debug, Clone)]
struct Alone {
    unit: Unit,
    passed: bool,
    /// 通った行の通過記録のキー(昇順)。タイムアウトか異常終了なら `None`。
    hits: Option<Vec<u32>>,
    /// fork を指示してから結果を受け取るまでの時間。
    elapsed: Duration,
    /// 実行した mutant の演算子の番号(昇順)。結果が届かなかったか、記録が無ければ `None`。
    operators: Option<Vec<u64>>,
    /// 先読みを使わないテストか(先読みを有効にした実行の、事前の実行で決まる)。
    without_preload: bool,
}

/// 作業のスレッドから、本体のスレッドへ届けるもの。
enum Event {
    FailedAlone(Box<TestOutcome>),
    Mutant(MutantOutcome),
    Notice(Notice),
    Changed(Changed),
}

/// スレッドの間で共有する、実行の状態。
struct Shared<'a> {
    options: &'a MutateOptions<'a>,
    files: &'a [RunFile],
    paths: Paths,
    listener: Listener,
    worker: WorkerConfig,
    bootstrap: Option<PathBuf>,
    /// 実行を中止する問題。最初のものだけを持つ。
    problem: Mutex<Option<Problem>>,
    stop: AtomicBool,
    /// 開いた接続を持つ親のテストファイル。
    connected: Mutex<HashSet<usize>>,
    /// 開いた接続を知らせた読み込みか先読み(知らせの文の主語)。
    told: Mutex<HashSet<String>>,
    /// 開いた接続を調べられないことを知らせたか。
    unchecked: AtomicBool,
    /// 通知を、本体のスレッドに届ける。
    notices: Mutex<Vec<Notice>>,
    /// 結果が変わったテスト(同じテストの同じ変わり方は1つだけ)。
    changes: Mutex<Vec<Changed>>,
    /// 先読みを有効にした実行で、単独での実行の子が読み込んだファイル。
    included: Mutex<BTreeSet<Vec<u8>>>,
    /// 先読みするファイル(単独での実行の後に決まる)。
    preload: OnceLock<Vec<PreloadFile>>,
    /// 起動し直した親か、mutant の実行の親が先読みできなかったテストファイル。
    unpreloadable: Mutex<HashSet<usize>>,
}

/// 実行の通知1件(開いた接続について)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// JSONL の `kind` の値。
    pub kind: &'static str,
    pub message: String,
    pub locations: Vec<Location>,
}

impl Shared<'_> {
    fn abort(&self, problem: Problem) {
        let mut slot = self.problem.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(problem);
        }
        self.stop.store(true, Ordering::Relaxed);
    }

    fn notify(&self, kind: &'static str, message: String, locations: Vec<Location>) {
        self.notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Notice {
                kind,
                message,
                locations,
            });
    }

    /// テスト `test` の結果が、mutant `chosen`([`MutateOptions::chosen`] の位置。先読みを使わないテストでは
    /// `None`)で `change` のとおりに変わった。同じテストの同じ変わり方が既にあれば、何もしない。
    fn changed(&self, test: &str, change: Change, chosen: Option<usize>) {
        let mut changes = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
        if changes.iter().any(|c| c.test == test && c.change == change) {
            return;
        }
        changes.push(Changed {
            test: test.to_owned(),
            change,
            mutant: chosen,
        });
    }

    /// テストファイル `file` の親が先読みできなかったことを覚える。
    fn mark_unpreloadable(&self, file: usize) {
        self.unpreloadable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(file);
    }

    /// テストファイル `file` の、起動し直した親か mutant の実行の親が先読みできなかったか。
    fn unpreloadable(&self, file: usize) -> bool {
        self.unpreloadable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&file)
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn take_problem(&self) -> Option<Problem> {
        self.problem
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// 対象の mutant を判定する。続けられなくなったら、実行を中止する問題を返す。
pub fn run(
    options: &MutateOptions<'_>,
    files: &[RunFile],
    reporter: &mut dyn MutateReporter,
) -> Result<MutateSummary, Problem> {
    let library = library::export(options.root).map_err(|e| e.problem())?;
    let ticker = Ticker::start().map_err(|error| thread_problem(&error))?;
    let listener = Listener::new().map_err(|error| {
        Problem::new(
            ProblemKind::Internal,
            format!("php ワーカーとの接続を待つソケットを作れません({error})。"),
            Vec::new(),
        )
    })?;
    let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let threads = options.workers.get().min(files.len()).max(1);
    let shared = Shared {
        options,
        files,
        paths: Paths::new(options.root),
        listener,
        worker: WorkerConfig {
            php: options.config.php.clone(),
            root: options.root.to_path_buf(),
            library,
            output: Arc::clone(&options.output),
            xdebug_mode: worker_xdebug_mode(&options.php.xdebug_modes),
            ticker: Arc::new(ticker),
            spin: options.config.spin.enabled(threads, cores),
            coverage: Some(options.process.clone()),
        },
        bootstrap: options.config.bootstrap.as_ref().map(|b| {
            if b.is_absolute() {
                b.clone()
            } else {
                options.root.join(b)
            }
        }),
        problem: Mutex::new(None),
        stop: AtomicBool::new(false),
        connected: Mutex::new(HashSet::new()),
        told: Mutex::new(HashSet::new()),
        unchecked: AtomicBool::new(false),
        notices: Mutex::new(Vec::new()),
        changes: Mutex::new(Vec::new()),
        included: Mutex::new(BTreeSet::new()),
        preload: OnceLock::new(),
        unpreloadable: Mutex::new(HashSet::new()),
    };
    let mut failed_alone = 0;
    let mut report = |event: Event| match event {
        Event::FailedAlone(outcome) => {
            failed_alone += 1;
            reporter.failed_alone(&outcome);
        }
        Event::Mutant(outcome) => reporter.mutant(&outcome),
        Event::Notice(notice) => reporter.notice(&notice),
        Event::Changed(changed) => reporter.changed(&changed),
    };

    // 単独での実行: 全てのテストファイルについて終えてから、mutant を実行する
    let alone_jobs: Vec<usize> = (0..files.len())
        .filter(|&f| files[f].tests.iter().any(|t| t.skip_reason.is_none()))
        .collect();
    let mut alone: Vec<Alone> = Vec::new();
    let mut load_hits: HashSet<u32> = HashSet::new();
    let results = Mutex::new((Vec::new(), HashSet::new()));
    let used = in_threads(
        &shared,
        alone_jobs.len(),
        &mut report,
        |number, job, events| {
            if let Some((units, hits)) = alone_file(&shared, number, alone_jobs[job], events) {
                let mut results = results.lock().unwrap_or_else(PoisonError::into_inner);
                results.0.extend(units);
                results.1.extend(hits);
            }
        },
    )?;
    let mut workers = used;
    {
        let (units, hits) = results.into_inner().unwrap_or_else(PoisonError::into_inner);
        alone.extend(units);
        load_hits.extend(hits);
    }
    finish_phase(&shared, &mut report)?;
    // 結果の順を、並列の数と順番によらないものにする
    alone.sort_by(|a, b| a.unit.id.as_bytes().cmp(b.unit.id.as_bytes()));
    if options.config.preload {
        let included = std::mem::take(
            &mut *shared
                .included
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let _ignored = shared
            .preload
            .set(declaration_files(&included, options.php.syntax));
    }

    // テストで判定しない mutant の状態を決め、判定が要るものを集める
    let mut judged: Vec<Judged> = Vec::new();
    for (index, chosen) in options.chosen.iter().enumerate() {
        let target = &options.plan.targets[chosen.target];
        let Some((mutations, _)) = &target.mutations else {
            continue;
        };
        let key = target.keys.base() + mutations.mutants[chosen.mutant].line;
        let covering: Vec<usize> = alone
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                a.hits
                    .as_ref()
                    .is_some_and(|hits| hits.binary_search(&key).is_ok())
            })
            .map(|(i, _)| i)
            .collect();
        let tests = covering.iter().map(|&i| alone[i].unit.id.clone()).collect();
        let passing: Vec<usize> = covering
            .iter()
            .copied()
            .filter(|&i| alone[i].passed)
            .collect();
        // mutant のテスト: 単独での実行で、その mutant の演算子を実行したもの
        let mut units = Vec::new();
        for &i in &passing {
            let Some(operators) = &alone[i].operators else {
                return Err(internal(format!(
                    "単独で成功したテスト {} の結果に、実行した mutant の演算子の記録がありません(ptest の不具合です)。",
                    alone[i].unit.id
                )));
            };
            if operators.binary_search(&chosen.number).is_ok() {
                units.push(i);
            }
        }
        let also_in_load = load_hits.contains(&key);
        let status = if !passing.is_empty() {
            units.is_empty().then_some(MutantStatus::Survived)
        } else if !covering.is_empty() {
            Some(MutantStatus::ExcludedTests)
        } else if also_in_load {
            Some(MutantStatus::LoadOnly)
        } else {
            Some(MutantStatus::NoTests)
        };
        match status {
            Some(status) => report(Event::Mutant(MutantOutcome {
                chosen: index,
                status,
                tests,
                also_in_load: status != MutantStatus::NoTests && also_in_load,
                killed_by: None,
                unexecuted: status == MutantStatus::Survived,
            })),
            None => judged.push(Judged {
                chosen: index,
                number: chosen.number,
                tests,
                also_in_load,
                units,
                verdict: Mutex::new(Verdict::Pending),
            }),
        }
    }

    // mutant の実行: テストファイルごとに親を起動し、そのファイルのテストで mutant を順に実行する
    let mut by_file: Vec<Vec<(usize, Vec<usize>)>> = vec![Vec::new(); files.len()];
    for (j, mutant) in judged.iter().enumerate() {
        for (file, list) in by_file.iter_mut().enumerate() {
            let units = units_in(mutant, &alone, file);
            if !units.is_empty() {
                list.push((j, units));
            }
        }
    }
    let mutant_jobs: Vec<usize> = (0..files.len())
        .filter(|&f| !by_file[f].is_empty())
        .collect();
    if options.config.preload {
        // 先読みの事前の実行: 全てのテストファイルについて終えてから、mutant を実行する
        let without = Mutex::new(Vec::new());
        let used = in_threads(&shared, mutant_jobs.len(), &mut report, |number, job, _| {
            let file = mutant_jobs[job];
            let mut units: Vec<usize> = by_file[file]
                .iter()
                .flat_map(|(_, units)| units.iter().copied())
                .collect();
            units.sort_by_key(|&u| run_order(&alone[u].unit));
            units.dedup();
            if let Some(found) = pre_run_file(&shared, number, file, &units, &alone) {
                without
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend(found);
            }
        })?;
        workers = workers.max(used);
        finish_phase(&shared, &mut report)?;
        for u in without.into_inner().unwrap_or_else(PoisonError::into_inner) {
            alone[u].without_preload = true;
        }
    }
    let used = in_threads(&shared, mutant_jobs.len(), &mut report, |number, job, _| {
        let file = mutant_jobs[job];
        run_mutants(
            &shared,
            number,
            file,
            &by_file[file],
            &judged,
            &alone,
            false,
        );
    })?;
    workers = workers.max(used);
    finish_phase(&shared, &mut report)?;

    // タイムアウトになった mutant を、1件ずつ順に、最初から実行し直す
    for (j, mutant) in judged.iter().enumerate() {
        let timed_out = matches!(
            *mutant
                .verdict
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            Verdict::TimedOut
        );
        if !timed_out {
            continue;
        }
        *mutant
            .verdict
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Verdict::Pending;
        for file in 0..files.len() {
            let units = units_in(mutant, &alone, file);
            if units.is_empty() {
                continue;
            }
            run_mutants(&shared, 1, file, &[(j, units)], &judged, &alone, true);
            if shared.stopping() || mutant.decided() {
                break;
            }
        }
        finish_phase(&shared, &mut report)?;
    }

    let changes = std::mem::take(
        &mut *shared
            .changes
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
    );
    for changed in changes {
        report(Event::Changed(changed));
    }
    for mutant in judged {
        let verdict = mutant
            .verdict
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        let (status, killed_by) = match verdict {
            Verdict::Killed(id, kind) => (MutantStatus::Killed, Some((id, kind))),
            Verdict::Pending | Verdict::TimedOut => (MutantStatus::Survived, None),
        };
        report(Event::Mutant(MutantOutcome {
            chosen: mutant.chosen,
            status,
            tests: mutant.tests,
            also_in_load: mutant.also_in_load,
            killed_by,
            unexecuted: false,
        }));
    }
    Ok(MutateSummary {
        tests_failed_alone: failed_alone,
        workers,
    })
}

/// `mutant` の mutant のテストのうち、テストファイル `file` のもの。
fn units_in(mutant: &Judged, alone: &[Alone], file: usize) -> Vec<usize> {
    mutant
        .units
        .iter()
        .copied()
        .filter(|&u| alone[u].unit.file == file)
        .collect()
}

/// 判定が要る mutant 1件。
struct Judged {
    chosen: usize,
    number: u64,
    tests: Vec<String>,
    also_in_load: bool,
    /// mutant のテスト: その行を通り、単独で成功し、その mutant の演算子を実行したテスト([`Alone`] の位置)。
    units: Vec<usize>,
    verdict: Mutex<Verdict>,
}

impl Judged {
    /// 残りのテストを実行しなくてよいか(killed か、実行し直すことが決まった)。
    fn decided(&self) -> bool {
        !matches!(
            *self.verdict.lock().unwrap_or_else(PoisonError::into_inner),
            Verdict::Pending
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    /// まだ失敗したテストが無い。
    Pending,
    /// 失敗したテストの ID と、失敗の種別。
    Killed(String, &'static str),
    /// タイムアウトになったので、最後に実行し直す。
    TimedOut,
}

/// 段階の終わりに、その段階で起動した親が積んだ通知を `report` に渡し、中止する問題か、計装済みコードを
/// 読めなかった子があれば、その問題を返す。
fn finish_phase(shared: &Shared<'_>, report: &mut dyn FnMut(Event)) -> Result<(), Problem> {
    let notices = std::mem::take(
        &mut *shared
            .notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
    );
    for notice in notices {
        report(Event::Notice(notice));
    }
    if let Some(problem) = shared.take_problem() {
        return Err(problem);
    }
    if let Some(message) = shared
        .worker
        .coverage
        .as_ref()
        .and_then(|c| c.reports.unavailable())
    {
        return Err(unavailable_problem(&shared.paths, &message));
    }
    Ok(())
}

fn unavailable_problem(paths: &Paths, message: &[u8]) -> Problem {
    Problem::new(
        ProblemKind::Internal,
        format!(
            "{}。計装されないままのコードでは mutant を判定できないので、実行を中止しました。",
            bytes_text(&paths.relative_in(message))
        ),
        Vec::new(),
    )
}

/// `jobs` 件の作業を、`--workers` までのスレッドで分けて行う。届いたものは、このスレッドで `report` に渡す。
/// 使ったスレッドの数を返す。
fn in_threads(
    shared: &Shared<'_>,
    jobs: usize,
    report: &mut dyn FnMut(Event),
    work: impl Fn(usize, usize, &Sender<Event>) + Sync,
) -> Result<usize, Problem> {
    if jobs == 0 {
        return Ok(0);
    }
    let threads = shared.options.workers.get().min(jobs);
    let next = AtomicUsize::new(0);
    let (sender, receiver) = mpsc::channel();
    let spawned = std::thread::scope(|scope| {
        let mut spawned = 0;
        for number in 1..=threads {
            let sender = sender.clone();
            let next = &next;
            let work = &work;
            let started = std::thread::Builder::new().spawn_scoped(scope, move || {
                loop {
                    if shared.stopping() {
                        break;
                    }
                    let job = next.fetch_add(1, Ordering::Relaxed);
                    if job >= jobs {
                        break;
                    }
                    work(number, job, &sender);
                }
            });
            match started {
                Ok(_) => spawned += 1,
                Err(error) => {
                    if spawned == 0 {
                        shared.abort(thread_problem(&error));
                    }
                    break;
                }
            }
        }
        drop(sender);
        for event in receiver {
            report(event);
        }
        spawned
    });
    Ok(spawned)
}

/// 親を起動し、準備ファイルとテストファイル `file` を読み込ませ(`preloaded` なら、その後に先読みさせ)、
/// 最初の fork の前に、読み込みが開いたまま残した接続を調べる([`check_connections`])。読み込みか先読みに
/// 失敗したら、その失敗を返す。続けられなければ実行を中止して `None`。
fn start_parent(
    shared: &Shared<'_>,
    number: usize,
    file: usize,
    preloaded: bool,
) -> Option<Result<Worker, Failure>> {
    let (mut worker, counts) = match start_counting(shared, number, file)? {
        Ok(started) => started,
        Err(failure) => return Some(Err(failure)),
    };
    let timeout = Duration::from_secs(shared.options.config.timeout_secs.get());
    let loaded = sockets_now(shared, &mut worker, number, timeout)?;
    // 先読みで開いたまま残った接続は、テストファイルの読み込みのものと分けて知らせる
    let mut after_preload = None;
    if preloaded {
        if let Err(detail) = preload(shared, &mut worker, number, timeout)? {
            worker.kill();
            return Some(Err(simple_failure(
                FailureKind::Load,
                format!("宣言だけのファイルの先読みに失敗しました: {detail}"),
            )));
        }
        after_preload = sockets_now(shared, &mut worker, number, timeout)?;
    }
    let sockets = counts
        .zip(loaded)
        .map(|([before, booted], loaded)| [before, booted, loaded]);
    if !check_connections(shared, file, sockets, after_preload) {
        worker.kill();
        return None;
    }
    Some(Ok(worker))
}

/// 親 `number` が今開いているソケットの数(調べられなければ `Some(None)`)。返事を上限時間 `timeout` まで
/// 待つ。続けられなければ、実行を中止して `None`。
fn sockets_now(
    shared: &Shared<'_>,
    worker: &mut Worker,
    number: usize,
    timeout: Duration,
) -> Option<Option<i64>> {
    worker.set_deadline(Instant::now().checked_add(timeout));
    let answer = exchange(worker, &Command::Sockets);
    worker.set_deadline(None);
    match answer {
        Ok(Reply::Sockets { count }) => Some(count),
        Ok(reply) => {
            shared.abort(internal(format!(
                "php ワーカー {number} が予期しない返事をしました({reply:?})。"
            )));
            worker.kill();
            None
        }
        Err(error) => {
            shared.abort(worker_problem(number, &error));
            None
        }
    }
}

/// テストファイルを読み込んだ親 `number` に、先読みさせる。例外、php の終了(同じ名前の宣言の fatal error
/// など)、上限時間 `timeout` の超過のどれかで失敗したら、その説明を返す(その親は使わない)。予期しない
/// 返事か、親とのやり取りを続けられないなら、実行を中止して `None`。
fn preload(
    shared: &Shared<'_>,
    worker: &mut Worker,
    number: usize,
    timeout: Duration,
) -> Option<Result<(), String>> {
    let files = shared.preload.get().cloned().unwrap_or_default();
    worker.set_deadline(Instant::now().checked_add(timeout));
    let answer = exchange(worker, &Command::Preload(files));
    worker.set_deadline(None);
    let detail = match answer {
        Ok(Reply::Preloaded) => return Some(Ok(())),
        Ok(Reply::PreloadFailed { message }) => bytes_text(&shared.paths.relative_in(&message)),
        Ok(Reply::CoverageUnavailable { message }) => {
            shared.abort(unavailable_problem(&shared.paths, &message));
            worker.kill();
            return None;
        }
        Ok(reply) => {
            shared.abort(internal(format!(
                "php ワーカー {number} が予期しない返事をしました({reply:?})。"
            )));
            worker.kill();
            return None;
        }
        Err(WorkerError::Exited { status, .. }) => format!(
            "php ワーカーが終わりました({})",
            status.map_or_else(|| "不明".to_owned(), |s| s.to_string())
        ),
        Err(WorkerError::TimedOut) => format!(
            "上限時間({})を超えたので、php ワーカーを止めました",
            duration_text(timeout)
        ),
        Err(error) => {
            shared.abort(worker_problem(number, &error));
            return None;
        }
    };
    Some(Err(detail))
}

/// 起動した親と、準備ファイルの読み込みの前と後に開いていたソケットの数(調べられなければ `None`)。
type Started = (Worker, Option<[i64; 2]>);

/// [`start_parent`]。準備ファイルの読み込みの前と後に親が開いていたソケットの数も返す(調べられなければ
/// `None`)。
fn start_counting(
    shared: &Shared<'_>,
    number: usize,
    file: usize,
) -> Option<Result<Started, Failure>> {
    let config = shared.options.config;
    let abandon = || shared.stopping();
    let mut worker = match Worker::start_on(&shared.listener, &shared.worker, number, &abandon) {
        Ok(worker) => worker,
        Err(error) => {
            if !shared.stopping() {
                shared.abort(worker_problem(number, &error));
            }
            return None;
        }
    };
    let sockets = |worker: &mut Worker| match exchange(worker, &Command::Sockets) {
        Ok(Reply::Sockets { count }) => Ok(count),
        Ok(reply) => Err(internal(format!(
            "php ワーカー {number} が予期しない返事をしました({reply:?})。"
        ))),
        Err(error) => Err(worker_problem(number, &error)),
    };
    let before = match sockets(&mut worker) {
        Ok(count) => count,
        Err(problem) => {
            shared.abort(problem);
            worker.kill();
            return None;
        }
    };
    let init = Command::Init {
        bootstrap: shared.bootstrap.clone(),
        fail_on_warning: config.fail_on_warning,
        fail_fast: false,
        isolated: false,
        coverage: Some(shared.options.process.records),
    };
    // 準備ファイルとテストファイルの読み込みにも、それぞれ設定の上限時間を使う(`ptest run` と同じ)
    let timeout = Duration::from_secs(config.timeout_secs.get());
    worker.set_deadline(Instant::now().checked_add(timeout));
    match exchange(&mut worker, &init) {
        Ok(Reply::Ready) => {}
        Ok(Reply::CoverageUnavailable { message }) => {
            shared.abort(unavailable_problem(&shared.paths, &message));
            worker.kill();
            return None;
        }
        Ok(Reply::LoadFailed { failure, .. }) => {
            shared.abort(bootstrap_problem(
                shared,
                &failure.message,
                failure.place.as_ref(),
            ));
            worker.kill();
            return None;
        }
        Err(WorkerError::Exited { status, output }) => {
            let detail = format!(
                "php ワーカーが終わりました({})",
                status.map_or_else(|| "不明".to_owned(), |s| s.to_string())
            );
            let mut problem = bootstrap_problem(shared, detail.as_bytes(), None);
            problem.output = bytes_text(&output);
            shared.abort(problem);
            return None;
        }
        Err(WorkerError::TimedOut) => {
            let detail = format!(
                "上限時間({})を超えたので、php ワーカーを止めました",
                duration_text(timeout)
            );
            shared.abort(bootstrap_problem(shared, detail.as_bytes(), None));
            return None;
        }
        Ok(reply) => {
            shared.abort(internal(format!(
                "php ワーカー {number} が予期しない返事をしました({reply:?})。"
            )));
            worker.kill();
            return None;
        }
        Err(error) => {
            shared.abort(worker_problem(number, &error));
            return None;
        }
    }
    // 準備ファイルの後の親とのやり取りにも、上限を置く(準備ファイルが登録したシグナルハンドラの中で動き続ける
    // 親がある)
    worker.set_deadline(Instant::now().checked_add(timeout));
    let booted = match sockets(&mut worker) {
        Ok(count) => count,
        Err(problem) => {
            shared.abort(problem);
            worker.kill();
            return None;
        }
    };
    let counts = before.zip(booted).map(|(b, a)| [b, a]);
    let path = &shared.files[file].absolute;
    worker.set_deadline(Instant::now().checked_add(timeout));
    let loaded = exchange(&mut worker, &Command::Load(path.clone()));
    // 子の上限時間は fork_run が持つ。親への後の指示には上限を残さない
    worker.set_deadline(None);
    match loaded {
        Ok(Reply::Loaded) => Some(Ok((worker, counts))),
        Ok(Reply::CoverageUnavailable { message }) => {
            shared.abort(unavailable_problem(&shared.paths, &message));
            worker.kill();
            None
        }
        Ok(Reply::LoadFailed { failure, fatal, .. }) => {
            worker.kill();
            Some(Err(load_failure(&shared.paths, failure, fatal)))
        }
        Err(WorkerError::Exited { status, .. }) => Some(Err(simple_failure(
            FailureKind::Load,
            format!(
                "テストファイルの読み込み中に、php ワーカーが終わりました({})",
                status.map_or_else(|| "不明".to_owned(), |s| s.to_string())
            ),
        ))),
        Err(WorkerError::TimedOut) => Some(Err(simple_failure(
            FailureKind::Load,
            format!(
                "テストファイルの読み込みが、上限時間({})を超えたので、php ワーカーを止めました",
                duration_text(timeout)
            ),
        ))),
        Ok(reply) => {
            shared.abort(internal(format!(
                "php ワーカー {number} が予期しない返事をしました({reply:?})。"
            )));
            worker.kill();
            None
        }
        Err(error) => {
            shared.abort(worker_problem(number, &error));
            None
        }
    }
}

/// 指示を送り、返事を1つ受け取る。通知は読み飛ばす。
fn exchange(worker: &mut Worker, command: &Command) -> Result<Reply, WorkerError> {
    worker.send(command)?;
    loop {
        match worker.receive()? {
            Reply::Notice(_) => {}
            reply => return Ok(reply),
        }
    }
}

/// テストファイル `file` のテストを、1件ずつ単独で実行する。単独で失敗したテストは `events` に送る。
/// 実行したテストと、親が読み込みの間に通った行を返す。中止したら `None`。
fn alone_file(
    shared: &Shared<'_>,
    number: usize,
    file: usize,
    events: &Sender<Event>,
) -> Option<(Vec<Alone>, Vec<u32>)> {
    let run_file = &shared.files[file];
    let timeout = Duration::from_secs(shared.options.config.timeout_secs.get());
    let (mut parent, counts) = match start_counting(shared, number, file)? {
        Ok(started) => started,
        Err(failure) => {
            // 読み込みに失敗したファイルのテストは、全て単独で失敗する
            for (index, test) in run_file.tests.iter().enumerate() {
                if test.skip_reason.is_some() {
                    continue;
                }
                for unit in listed_units(file, index, test) {
                    let result = failed_result(failure.clone(), Vec::new());
                    send_failed(shared, events, &unit, number, &result);
                }
            }
            return Some((Vec::new(), Vec::new()));
        }
    };
    parent.set_deadline(Instant::now().checked_add(timeout));
    let load_hits = exchange(&mut parent, &Command::LoadHits);
    parent.set_deadline(None);
    let load_hits = match load_hits {
        Ok(Reply::LoadHits { hits, sockets }) => {
            let sockets = counts
                .zip(sockets)
                .map(|([before, booted], loaded)| [before, booted, loaded]);
            if !check_connections(shared, file, sockets, None) {
                parent.kill();
                return None;
            }
            hits
        }
        Ok(reply) => {
            shared.abort(internal(format!(
                "php ワーカー {number} が予期しない返事をしました({reply:?})。"
            )));
            parent.kill();
            return None;
        }
        Err(error) => {
            shared.abort(worker_problem(number, &error));
            return None;
        }
    };
    let mut done = Vec::new();
    for (index, test) in run_file.tests.iter().enumerate() {
        if test.skip_reason.is_some() {
            continue;
        }
        let units = match &test.cases {
            RunCases::From(function) => {
                let unit = Unit {
                    file,
                    test: index,
                    id: test.id.clone(),
                    cases: CasesRequest::Provide(function.clone()),
                };
                let ran = fork(
                    shared,
                    &mut parent,
                    number,
                    &unit,
                    0,
                    Single::Alone,
                    timeout,
                )?;
                restart_if_connected(shared, &mut parent, number, file, false, &ran)?;
                note_included(shared, &ran);
                let labels = ran.replies.iter().find_map(|reply| match reply {
                    Reply::Cases { labels } => Some(labels.clone()),
                    _ => None,
                });
                match (labels, verdict_of(&ran, timeout)) {
                    (Some(labels), _) => labels
                        .iter()
                        .enumerate()
                        .map(|(case, label)| Unit {
                            file,
                            test: index,
                            id: format!("{}[{}]", test.id, bytes_text(label)),
                            cases: CasesRequest::Pick {
                                function: function.clone(),
                                labels: labels.clone(),
                                case,
                            },
                        })
                        .collect(),
                    (None, result) => {
                        // 組の一覧を得られなかった。テスト関数1件の失敗にする
                        let result = if result.failures.is_empty() {
                            failed_result(
                                simple_failure(
                                    FailureKind::Data,
                                    "#[CasesFrom] の関数を呼んだ子が、組の一覧を返しませんでした"
                                        .to_owned(),
                                ),
                                Vec::new(),
                            )
                        } else {
                            result
                        };
                        send_failed(shared, events, &unit, number, &result);
                        continue;
                    }
                }
            }
            _ => listed_units(file, index, test),
        };
        for unit in units {
            if shared.stopping() {
                parent.kill();
                return None;
            }
            let ran = fork(
                shared,
                &mut parent,
                number,
                &unit,
                0,
                Single::Alone,
                timeout,
            )?;
            restart_if_connected(shared, &mut parent, number, file, false, &ran)?;
            note_included(shared, &ran);
            let result = verdict_of(&ran, timeout);
            let passed = result.failures.is_empty();
            let hits = matches!(ran.end, ChildEnd::Done).then(|| {
                let mut hits = result.hits.clone();
                hits.sort_unstable();
                hits
            });
            let operators = result.operators.clone().map(|mut operators| {
                operators.sort_unstable();
                operators
            });
            if !passed {
                send_failed(shared, events, &unit, number, &result);
            }
            done.push(Alone {
                unit,
                passed,
                hits,
                elapsed: ran.elapsed,
                operators,
                without_preload: false,
            });
        }
    }
    let _ignored = parent.quit_unless(&|| shared.stopping());
    Some((done, load_hits))
}

/// 単独での実行の子が読み込んだファイル `included` のうち、宣言だけのファイル(パスの順)。読めなくなった
/// ファイルは除く。
fn declaration_files(
    included: &BTreeSet<Vec<u8>>,
    syntax: ptest_core::php_version::SyntaxVersion,
) -> Vec<PreloadFile> {
    use std::os::unix::ffi::OsStrExt;
    included
        .iter()
        .filter_map(|path| {
            let path = PathBuf::from(std::ffi::OsStr::from_bytes(path));
            let source = std::fs::read(&path).ok()?;
            let needs = ptest_core::preload::requirements(&source, syntax)?;
            Some(PreloadFile { path, needs })
        })
        .collect()
}

/// 先読みの事前の実行: テストファイル `file` の `units`([`Alone`] の位置。ファイルに書いた順)を、先読みした
/// 親から fork したテスト1件の子で、mutant を無効にして実行し、成功か失敗かが単独での実行と違ったものを返す
/// (`differs_with_preload` として記録する)。先読みした親を使えなければ、そのファイルの全てのテスト
/// (`#[Skip]` のものを除く)を返す。中止したら `None`。
fn pre_run_file(
    shared: &Shared<'_>,
    number: usize,
    file: usize,
    units: &[usize],
    alone: &[Alone],
) -> Option<Vec<usize>> {
    let timeout = Duration::from_secs(shared.options.config.timeout_secs.get());
    let mut parent = match start_parent(shared, number, file, true)? {
        Ok(worker) => worker,
        Err(_) => return Some(all_without_preload(shared, file, alone)),
    };
    let mut found = Vec::new();
    for &u in units {
        if shared.stopping() {
            parent.kill();
            return None;
        }
        let test = &alone[u];
        let ran = fork(
            shared,
            &mut parent,
            number,
            &test.unit,
            0,
            Single::Preloaded,
            timeout,
        )?;
        restart_if_connected(shared, &mut parent, number, file, true, &ran)?;
        if verdict_of(&ran, timeout).failures.is_empty() != test.passed {
            shared.changed(&test.unit.id, Change::DiffersWithPreload, None);
            found.push(u);
        }
    }
    let _ignored = parent.quit_unless(&|| shared.stopping());
    // 起動し直した親が先読みできなかった(後のテストは、先読みせずに比べた)
    if shared.unpreloadable(file) {
        return Some(all_without_preload(shared, file, alone));
    }
    Some(found)
}

/// 先読みした親を使えなかったテストファイル `file` の、全てのテスト(`#[Skip]` のものを除く)を、先読みを
/// 使わないテストとして記録し、その [`Alone`] の位置を返す。
fn all_without_preload(shared: &Shared<'_>, file: usize, alone: &[Alone]) -> Vec<usize> {
    let mut found = Vec::new();
    for (index, test) in shared.files[file].tests.iter().enumerate() {
        if test.skip_reason.is_some() {
            continue;
        }
        let of_test: Vec<usize> = (0..alone.len())
            .filter(|&i| alone[i].unit.file == file && alone[i].unit.test == index)
            .collect();
        // 組の一覧を得られなかったテストは、テスト関数1件として出す
        if of_test.is_empty() {
            shared.changed(&test.id, Change::DiffersWithPreload, None);
        }
        for &i in &of_test {
            shared.changed(&alone[i].unit.id, Change::DiffersWithPreload, None);
        }
        found.extend(of_test);
    }
    found
}

/// 止まった親の代わりに、同じ種類(`preloaded` なら先読みする親)の親を起動する。先読みする親を起動できな
/// ければ、そのテストファイルを先読みできないものとして覚えて、先読みしない親を起動する。続けられなければ
/// 実行を中止して `None`。先読みできないと分かったテストファイルでは、`preloaded` でも先読みしない親を
/// 起動する(一度失敗した先読みが次に成功すると、先読みした親が、先読みしない親として使われるため)。
fn restart_parent(
    shared: &Shared<'_>,
    number: usize,
    file: usize,
    preloaded: bool,
) -> Option<Result<Worker, Failure>> {
    let preloaded = preloaded && !shared.unpreloadable(file);
    match start_parent(shared, number, file, preloaded)? {
        Err(_) if preloaded => {
            shared.mark_unpreloadable(file);
            start_parent(shared, number, file, false)
        }
        started => Some(started),
    }
}

/// 単独での実行の子が読み込んだファイルを、先読みするファイルの候補に足す。
fn note_included(shared: &Shared<'_>, ran: &ForkRun) {
    let mut included = shared
        .included
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for reply in &ran.replies {
        if let Reply::Included { files } = reply {
            included.extend(files.iter().cloned());
        }
    }
}

/// 親が準備ファイルとテストファイル `file` の読み込みの間と、先読みの間(`after_preload` は、先読みした親の
/// 先読みの後の数)に開いたまま残したソケットを調べる。残していて、設定で許可していなければ、実行を中止して
/// false を返す。許可していれば、そのことを知らせて、その親を覚える。調べられなければ、そのことを1回だけ
/// 知らせる。
fn check_connections(
    shared: &Shared<'_>,
    file: usize,
    sockets: Option<[i64; 3]>,
    after_preload: Option<i64>,
) -> bool {
    let Some([before, booted, loaded]) = sockets else {
        if !shared.unchecked.swap(true, Ordering::Relaxed) {
            shared.notify(
                "connection_check_unavailable",
                "開いた接続を調べられない環境なので(/proc/self/fd を読めない)、fork の前に開いたままの接続を調べずに実行しました。"
                    .to_owned(),
                Vec::new(),
            );
        }
        return true;
    };
    let bootstrap = shared
        .bootstrap
        .as_ref()
        .map(|b| shared.paths.display(b.as_os_str().as_encoded_bytes()))
        .unwrap_or_default();
    let test_file = shared.files[file].path.clone();
    let mut found = Vec::new();
    if booted > before {
        found.push((
            format!("準備ファイル {} の読み込み", path_text(&bootstrap)),
            bootstrap,
            booted - before,
        ));
    }
    if loaded > booted {
        found.push((
            format!("テストファイル {} の読み込み", path_text(&test_file)),
            test_file.clone(),
            loaded - booted,
        ));
    }
    if let Some(preloaded) = after_preload
        && preloaded > loaded
    {
        found.push((
            format!(
                "テストファイル {} を読み込んだ親での、宣言だけのファイルの先読み",
                path_text(&test_file)
            ),
            test_file,
            preloaded - loaded,
        ));
    }
    if found.is_empty() {
        return true;
    }
    let allow = shared.options.config.allow_inherited_connections;
    let mut connected = shared
        .connected
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    connected.insert(file);
    for (what, path, count) in found {
        let location = Location {
            file: path.clone(),
            line: 1,
        };
        if !allow {
            shared.abort(Problem::new(
                ProblemKind::Connection,
                format!(
                    "{what}が、ネットワークの接続を {count} 個開いたまま残しました。fork した子が接続を共有して mutant の判定を誤らせるので、実行を中止しました。接続は、テストか前準備の中で開き、片付けで閉じてください(止めずに実行するには、ptest.toml で allow_inherited_connections = true にします)。"
                ),
                vec![location],
            ));
            return false;
        }
        // 準備ファイルは全ての親が読み込むので、知らせるのは1回にする
        let first = shared
            .told
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(what.clone());
        if first {
            shared.notify(
                "inherited_connections",
                format!(
                    "{what}が、ネットワークの接続を {count} 個開いたまま残しました。全ての子がこの接続を共有するので、子が接続に残した状態が、後の判定に影響することがあります。"
                ),
                vec![location],
            );
        }
    }
    true
}

/// 開いた接続を持つ親で、子がタイムアウトか異常終了で止まったら、親を止めて、同じ種類(`preloaded` なら
/// 先読みする親)で起動し直す(子が接続に残した状態を、後の子に持ち越さないため)。続けられなければ `None`。
fn restart_if_connected(
    shared: &Shared<'_>,
    parent: &mut Worker,
    number: usize,
    file: usize,
    preloaded: bool,
    ran: &ForkRun,
) -> Option<()> {
    let connected = shared
        .connected
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&file);
    if !connected || matches!(ran.end, ChildEnd::Done) {
        return Some(());
    }
    parent.kill();
    match restart_parent(shared, number, file, preloaded)? {
        Ok(worker) => {
            *parent = worker;
            Some(())
        }
        Err(_) => {
            shared.abort(internal(format!(
                "php ワーカー {number} を起動し直した後に、テストファイル {} を読み込めませんでした。",
                path_text(&shared.files[file].path)
            )));
            None
        }
    }
}

/// 組の一覧がソースで分かっているテストの、組ごとのテスト(組の無いテストは1件)。
fn listed_units(file: usize, index: usize, test: &RunTest) -> Vec<Unit> {
    match &test.cases {
        RunCases::None => vec![Unit {
            file,
            test: index,
            id: test.id.clone(),
            cases: CasesRequest::None,
        }],
        RunCases::Listed { labels, selected } => selected
            .iter()
            .map(|&case| Unit {
                file,
                test: index,
                id: format!("{}[{}]", test.id, labels[case]),
                cases: CasesRequest::Listed {
                    labels: labels.clone(),
                    selected: vec![case],
                },
            })
            .collect(),
        // 組の一覧を得る前に読み込みに失敗したテストは、テスト関数1件として扱う
        RunCases::From(_) => vec![Unit {
            file,
            test: index,
            id: test.id.clone(),
            cases: CasesRequest::None,
        }],
    }
}

fn send_failed(
    shared: &Shared<'_>,
    events: &Sender<Event>,
    unit: &Unit,
    number: usize,
    result: &CaseResult,
) {
    let run_file = &shared.files[unit.file];
    let test = &run_file.tests[unit.test];
    let outcome = outcome_of(
        &shared.paths,
        unit.id.clone(),
        (run_file, test),
        number,
        result,
    );
    let _ignored = events.send(Event::FailedAlone(Box::new(outcome)));
}

fn failed_result(failure: Failure, output: Vec<u8>) -> CaseResult {
    CaseResult {
        case: None,
        failures: vec![failure],
        duration_ns: 0,
        output,
        restart: false,
        handler: None,
        deferred: false,
        hits: Vec::new(),
        operators: None,
        executed: None,
    }
}

/// 子1つの実行から、テスト1件の結果を作る。タイムアウトと異常終了は、その失敗にする。
fn verdict_of(ran: &ForkRun, limit: Duration) -> CaseResult {
    let result = ran.replies.iter().find_map(|reply| match reply {
        Reply::Result(result) => Some(result.clone()),
        _ => None,
    });
    // `#[CasesFrom]` の関数が、ptest の仕組みを元どおりにできない状態を残した。子はこの後使わないので、
    // 実行を中止せずに、データの準備の失敗にする
    let unrecoverable = ran.replies.iter().find_map(|reply| match reply {
        Reply::Unrecoverable { message } => Some(message),
        _ => None,
    });
    match (&ran.end, result) {
        (ChildEnd::Done, Some(result)) => result,
        (ChildEnd::Done, None) => match unrecoverable {
            Some(message) => failed_result(
                Failure {
                    kind: FailureKind::Data,
                    message: message.clone(),
                    place: None,
                    expected: None,
                    actual: None,
                    trace: None,
                },
                Vec::new(),
            ),
            // 組の一覧だけを返す子(結果を返さない子が他に無いことは、`fork` が確かめる)
            None => CaseResult {
                failures: Vec::new(),
                ..failed_result(simple_failure(FailureKind::Data, String::new()), Vec::new())
            },
        },
        (ChildEnd::TimedOut { output }, _) => failed_result(
            simple_failure(
                FailureKind::Timeout,
                format!(
                    "テストの実行時間が、上限時間({})を超えたので、テストを実行した子のプロセスを止めました",
                    duration_text(limit)
                ),
            ),
            output.clone(),
        ),
        (
            ChildEnd::Crashed {
                exited,
                signal,
                output,
            },
            _,
        ) => {
            let status = match (exited, signal) {
                (Some(code), _) => format!("終了コード {code}"),
                (None, Some(signal)) => format!("シグナル {signal} で終了"),
                (None, None) => "終了の状態は不明".to_owned(),
            };
            failed_result(
                simple_failure(
                    FailureKind::Crash,
                    format!("テストを実行した子のプロセスが、結果を返さずに終わりました({status})"),
                ),
                output.clone(),
            )
        }
    }
}

fn duration_text(limit: Duration) -> String {
    if limit.subsec_millis() == 0 {
        format!("{} 秒", limit.as_secs())
    } else {
        format!("{:.3} 秒", limit.as_secs_f64())
    }
}

/// `unit` を実行する、テスト1件の子への指示。
fn request_of(shared: &Shared<'_>, unit: &Unit) -> TestRequest {
    let test = &shared.files[unit.file].tests[unit.test];
    TestRequest {
        function: test.id.clone(),
        before_each: test.before_each.clone(),
        throws: test.throws.clone(),
        cases: unit.cases.clone(),
    }
}

/// テスト1件の子の使い道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Single {
    /// 単独での実行。実行した mutant の演算子も返させ、先読みを有効にした実行では、読み込んだファイルも
    /// 返させる。
    Alone,
    /// mutant の実行の実行し直し(先読みしない親)。
    Again,
    /// 先読みの事前の実行(先読みした親)。
    Preloaded,
}

/// 親にテスト1件の子を fork させて `unit` を実行させる。親が止まったら、新しい親で1回だけやり直す。続け
/// られなければ、実行を中止して `None`。
fn fork(
    shared: &Shared<'_>,
    parent: &mut Worker,
    number: usize,
    unit: &Unit,
    mutant: u64,
    single: Single,
    limit: Duration,
) -> Option<ForkRun> {
    let alone = single == Single::Alone;
    let child = ChildRequest::Single {
        request: request_of(shared, unit),
        record: alone,
        included: alone && shared.options.config.preload,
    };
    let preloaded = single == Single::Preloaded;
    let ran = fork_child(shared, parent, preloaded, &child, mutant, &[unit], &[limit])?;
    if let Some(problem) = unanswered_problem(number, unit, &ran) {
        shared.abort(problem);
        parent.kill();
        return None;
    }
    Some(ran)
}

/// 親(`preloaded` なら先読みした親)にファイル単位の子を fork させて、`units` を順に実行させる。`limits` は
/// テストごとの上限時間。続けられなければ、実行を中止して `None`。
fn fork_unit(
    shared: &Shared<'_>,
    parent: &mut Worker,
    preloaded: bool,
    units: &[&Unit],
    mutant: u64,
    limits: &[Duration],
) -> Option<ForkRun> {
    let child = ChildRequest::FileUnit {
        requests: units.iter().map(|unit| request_of(shared, unit)).collect(),
        isolated: units.first().is_some_and(|unit| isolated(shared, unit)),
    };
    fork_child(shared, parent, preloaded, &child, mutant, units, limits)
}

/// 親(`preloaded` なら先読みした親)に、`units`(テストファイル1つのもの)を実行する `child` の子を fork
/// させる。親が止まったら、同じ種類の新しい親で1回だけやり直す。子の返事が、テストの結果として扱えないもの
/// なら、実行を中止する。続けられなければ `None`。
fn fork_child(
    shared: &Shared<'_>,
    parent: &mut Worker,
    preloaded: bool,
    child: &ChildRequest,
    mutant: u64,
    units: &[&Unit],
    limits: &[Duration],
) -> Option<ForkRun> {
    let file = units.first().map_or(0, |unit| unit.file);
    let run_file = &shared.files[file];
    let number = parent.number();
    // 問題の説明に書く、実行中だったテスト: 結果を返していない最初のテスト
    let running = |ran: &ForkRun| {
        let returned = ran
            .replies
            .iter()
            .filter(|reply| matches!(reply, Reply::Result(_)))
            .count();
        units
            .get(returned.min(units.len().saturating_sub(1)))
            .map(|unit| unit.id.clone())
            .unwrap_or_default()
    };
    // 親が返事をしないまま動き続ける(準備ファイルが登録したシグナルハンドラの中など)なら、設定の上限時間で
    // 止まったものとする
    let answer = Duration::from_secs(shared.options.config.timeout_secs.get());
    let mut retried = false;
    loop {
        match parent.fork_run(&shared.listener, mutant, child, limits, answer) {
            Ok(ran) => {
                if let Some(message) = unavailable_in_child(shared, &ran) {
                    shared.abort(unavailable_problem(&shared.paths, &message));
                    parent.kill();
                    return None;
                }
                let during = running(&ran);
                if let Some(problem) = mismatch_problem(&during, &ran)
                    .or_else(|| switching_problem(shared, &during, mutant, &ran))
                {
                    shared.abort(problem);
                    parent.kill();
                    return None;
                }
                return Some(ran);
            }
            Err(ForkError::Worker(_)) if !retried && !shared.stopping() => {
                // 親そのものが止まった。mutant が効くのは子の中だけなので、判定には数えずにやり直す
                retried = true;
                match restart_parent(shared, number, file, preloaded)? {
                    Ok(worker) => *parent = worker,
                    Err(_) => {
                        shared.abort(internal(format!(
                            "php ワーカー {number} を起動し直した後に、テストファイル {} を読み込めませんでした。",
                            path_text(&run_file.path)
                        )));
                        return None;
                    }
                }
            }
            Err(error) => {
                if !shared.stopping() {
                    shared.abort(fork_problem(number, &error));
                }
                parent.kill();
                return None;
            }
        }
    }
}

/// 結果を返さずに終わった子が、計装済みコードを読めずに止まっていたら、その説明。拡張が標準エラー出力に
/// 書いた行は別のスレッドが読むので、まだ届いていないことがある。そのときは、子の出力の fatal error で
/// 見分ける(どちらでも分からなければ、段階の終わりの確認で見つける)。
fn unavailable_in_child(shared: &Shared<'_>, ran: &ForkRun) -> Option<Vec<u8>> {
    let output = match &ran.end {
        ChildEnd::Done => return None,
        ChildEnd::TimedOut { output } | ChildEnd::Crashed { output, .. } => output,
    };
    let reports = &shared.worker.coverage.as_ref()?.reports;
    reports
        .unavailable()
        .or_else(|| unavailable_in_fatal(output))
}

/// 本体と php ワーカーとで、ソースから読んだテストが食い違ったなら、その問題(`ptest run` なら実行を中止
/// するもの)。
fn mismatch_problem(during: &str, ran: &ForkRun) -> Option<Problem> {
    let message = ran.replies.iter().find_map(|reply| match reply {
        Reply::Mismatch { message } => Some(message),
        _ => None,
    })?;
    Some(internal(format!(
        "{}。実行中のテスト: {during}。",
        bytes_text(message)
    )))
}

/// テスト1件の子が、テストの結果を返さずに終わりを返したなら、その問題。
fn unanswered_problem(number: usize, unit: &Unit, ran: &ForkRun) -> Option<Problem> {
    // 組の一覧を得るための子が何も返さなかったことは、`alone_file` がデータの準備の失敗にする
    let answered = matches!(unit.cases, CasesRequest::Provide(_))
        || ran
            .replies
            .iter()
            .any(|reply| matches!(reply, Reply::Result(_) | Reply::Unrecoverable { .. }));
    (ran.end == ChildEnd::Done && !answered).then(|| {
        internal(format!(
            "php ワーカー {number} の子が、テストの結果を返さずに終わりを返しました。実行中のテスト: {}。",
            unit.id
        ))
    })
}

/// 子が、mutant `mutant` を有効にできずに止まった(拡張がその演算子を見つけられなかった)なら、その問題。ptest の
/// 計装か拡張の不具合なので、mutant の判定に数えずに実行を中止する。
fn switching_problem(
    shared: &Shared<'_>,
    during: &str,
    mutant: u64,
    ran: &ForkRun,
) -> Option<Problem> {
    let message = ran.replies.iter().find_map(|reply| match reply {
        Reply::SwitchFailed { message } => Some(message),
        _ => None,
    })?;
    let id = shared
        .options
        .chosen
        .iter()
        .find(|chosen| chosen.number == mutant)
        .and_then(|chosen| {
            let (mutations, _) = shared.options.plan.targets[chosen.target]
                .mutations
                .as_ref()?;
            Some(mutations.mutants[chosen.mutant].id.clone())
        })
        .unwrap_or_else(|| mutant.to_string());
    Some(internal(format!(
        "mutant {id} を有効にした子で、拡張がその演算子を見つけられず、php を止めました(ptest の不具合です): {}。実行中のテスト: {during}。",
        bytes_text(message)
    )))
}

/// テストファイル `file` の親で、`mutants`(判定する mutant と、そのファイルの中の mutant のテスト)を実行する。
/// mutant ごとに、mutant のテストをファイルに書いた順に並べて、ファイル単位の子で続けて実行する。子の中で
/// 失敗したテストは、テスト1件の子で実行し直して判定に使い、そこで成功したら、残りのテストを新しい
/// ファイル単位の子で続ける。`again` なら、タイムアウトになった mutant の実行し直しで、タイムアウトを killed
/// にする。
fn run_mutants(
    shared: &Shared<'_>,
    number: usize,
    file: usize,
    mutants: &[(usize, Vec<usize>)],
    judged: &[Judged],
    alone: &[Alone],
    again: bool,
) {
    let timeout = Duration::from_secs(shared.options.config.timeout_secs.get());
    let mut parents = Parents::default();
    for (j, units) in mutants {
        let mutant = &judged[*j];
        let mut remaining = units.clone();
        remaining.sort_by_key(|&u| run_order(&alone[u].unit));
        while !remaining.is_empty() {
            if shared.stopping() || mutant.decided() {
                break;
            }
            // `#[Isolated]` のテスト関数の前後で、子を分ける
            let units: Vec<&Unit> = remaining.iter().map(|&u| &alone[u].unit).collect();
            let count = first_part(shared, &units);
            let units = &units[..count];
            let limits: Vec<Duration> = remaining[..count]
                .iter()
                .map(|&u| limit_of(timeout, &alone[u]))
                .collect();
            // 先読みを使わないテストを含む子と、最後の実行し直しは、先読みしない親から fork する
            let preload = shared.options.config.preload
                && !again
                && remaining[..count]
                    .iter()
                    .all(|&u| !alone[u].without_preload);
            let Some((worker, preloaded)) = parents.get(shared, number, file, preload) else {
                return;
            };
            let Some(ran) = fork_unit(shared, worker, preloaded, units, mutant.number, &limits)
            else {
                return;
            };
            if restart_if_connected(shared, worker, number, file, preloaded, &ran).is_none() {
                return;
            }
            let (end, executed) = match read_unit(&ran, count) {
                Ok(read) => read,
                Err(problem) => {
                    shared.abort(internal(format!(
                        "php ワーカー {number} の子が、{problem}。実行中のテスト: {}。",
                        units[0].id
                    )));
                    worker.kill();
                    return;
                }
            };
            // 子の中で、mutant の演算子を1回も実行せずに成功したテストを、実行し直す
            let mut decided = false;
            for (i, count) in executed.iter().enumerate() {
                if *count != Some(0) {
                    continue;
                }
                let test = &alone[remaining[i]];
                match run_again(shared, &mut parents, number, file, test, mutant, again) {
                    None => return,
                    Some(Settled::Passed) => {}
                    Some(Settled::Killed) => {
                        shared.changed(
                            &test.unit.id,
                            Change::PassedAfterOthers,
                            Some(mutant.chosen),
                        );
                        decided = true;
                        break;
                    }
                    Some(Settled::TimedOut | Settled::Taken) => {
                        decided = true;
                        break;
                    }
                }
            }
            if decided {
                break;
            }
            match end {
                UnitEnd::Passed => {
                    remaining.drain(..count);
                }
                UnitEnd::Restart { next } => {
                    remaining.drain(..next);
                }
                UnitEnd::Failed { at } => {
                    let test = &alone[remaining[at]];
                    match run_again(shared, &mut parents, number, file, test, mutant, again) {
                        None => return,
                        Some(Settled::Passed) => {
                            shared.changed(
                                &test.unit.id,
                                Change::FailedAfterOthers,
                                Some(mutant.chosen),
                            );
                            remaining.drain(..=at);
                        }
                        Some(Settled::Killed | Settled::TimedOut | Settled::Taken) => break,
                    }
                }
            }
        }
    }
    parents.quit(shared);
    // 先読みする親を使えなかったファイルのテストは、事前の実行と同じく、先読みを使わないテストとして出す
    if shared.unpreloadable(file) {
        all_without_preload(shared, file, alone);
    }
}

/// mutant の実行で、テストファイル1つについて持つ親: 先読みしない親と、先読みする親。同じ作業のスレッドが
/// 持つので、同じ `PTEST_WORKER` を持ち、同時には子を持たない。
#[derive(Default)]
struct Parents {
    plain: Option<Worker>,
    preloaded: Option<Worker>,
}

impl Parents {
    /// テストファイル `file` の親(`preload` なら先読みする親。起動できなければ、そのファイルを先読みできない
    /// ものとして覚えて、先読みしない親)と、それが先読みした親か。まだなければ起動する。続けられなければ、
    /// 実行を中止して `None`。
    fn get(
        &mut self,
        shared: &Shared<'_>,
        number: usize,
        file: usize,
        preload: bool,
    ) -> Option<(&mut Worker, bool)> {
        if preload && !shared.unpreloadable(file) && self.preloaded.is_none() {
            match start_parent(shared, number, file, true)? {
                Ok(worker) => self.preloaded = Some(worker),
                Err(_) => shared.mark_unpreloadable(file),
            }
        }
        // 先読みする親の代わりに起動した、先読みしない親([`restart_parent`])は、先読みしない親として使う
        // (先読みしない親が既にあれば、止める)。そのままでは、使われない php が残る
        if shared.unpreloadable(file)
            && let Some(fallback) = self.preloaded.take()
        {
            if self.plain.is_none() {
                self.plain = Some(fallback);
            } else {
                let _ignored = fallback.quit_unless(&|| shared.stopping());
            }
        }
        let preload = preload && !shared.unpreloadable(file);
        if preload && let Some(worker) = self.preloaded.as_mut() {
            return Some((worker, true));
        }
        if self.plain.is_none() {
            match start_parent(shared, number, file, false)? {
                Ok(worker) => self.plain = Some(worker),
                Err(_) => {
                    shared.abort(internal(format!(
                        "単独での実行で読み込めたテストファイル {} を、mutant の実行で読み込めませんでした。",
                        path_text(&shared.files[file].path)
                    )));
                    return None;
                }
            }
        }
        self.plain.as_mut().map(|worker| (worker, false))
    }

    fn quit(self, shared: &Shared<'_>) {
        for parent in [self.plain, self.preloaded].into_iter().flatten() {
            let _ignored = parent.quit_unless(&|| shared.stopping());
        }
    }
}

/// `#[Isolated]` のテスト関数のテストか。
fn isolated(shared: &Shared<'_>, unit: &Unit) -> bool {
    shared.files[unit.file].tests[unit.test].isolated.is_some()
}

/// 1つのファイル単位の子で続けて実行する、`units` の先頭からのテストの数。先頭が `#[Isolated]` のテスト関数
/// なら、そのテスト関数の組だけ。そうでなければ、次の `#[Isolated]` のテスト関数の前まで。
fn first_part(shared: &Shared<'_>, units: &[&Unit]) -> usize {
    let Some(first) = units.first() else {
        return 0;
    };
    if isolated(shared, first) {
        units
            .iter()
            .take_while(|unit| unit.test == first.test)
            .count()
    } else {
        units
            .iter()
            .take_while(|unit| !isolated(shared, unit))
            .count()
    }
}

/// mutant を有効にしたテスト1件の上限時間。
fn limit_of(timeout: Duration, test: &Alone) -> Duration {
    timeout.min(test.elapsed * TIMEOUT_FACTOR + TIMEOUT_EXTRA)
}

/// `ptest run` がテストを実行する順のキー: ファイルの中のテストの位置、組の位置。
fn run_order(unit: &Unit) -> (usize, usize) {
    let case = match &unit.cases {
        CasesRequest::Listed { selected, .. } => selected.first().copied().unwrap_or(0),
        CasesRequest::Pick { case, .. } => *case,
        CasesRequest::None
        | CasesRequest::From(_)
        | CasesRequest::Again { .. }
        | CasesRequest::Provide(_) => 0,
    };
    (unit.test, case)
}

/// テスト `test` を、mutant `mutant` を有効にしたテスト1件の子で実行し直して、その結果で判定を決める。
/// 子は、先読みしない親から fork する。続けられなければ、実行を中止して `None`。
fn run_again(
    shared: &Shared<'_>,
    parents: &mut Parents,
    number: usize,
    file: usize,
    test: &Alone,
    mutant: &Judged,
    again: bool,
) -> Option<Settled> {
    let (parent, _) = parents.get(shared, number, file, false)?;
    let timeout = Duration::from_secs(shared.options.config.timeout_secs.get());
    let limit = limit_of(timeout, test);
    let ran = fork(
        shared,
        parent,
        number,
        &test.unit,
        mutant.number,
        Single::Again,
        limit,
    )?;
    restart_if_connected(shared, parent, number, file, false, &ran)?;
    let result = verdict_of(&ran, limit);
    Some(settle(
        mutant,
        &test.unit.id,
        result.failures.first(),
        again,
    ))
}

/// 実行し直した結果で、判定がどうなったか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// テストが成功した。判定はまだ決まっていない。
    Passed,
    /// テストが失敗し、mutant が killed になった。
    Killed,
    /// テストがタイムアウトになったので、最後に実行し直すことにした。
    TimedOut,
    /// 他のテストファイルで判定が決まった後だったので、結果を使わなかった。
    Taken,
}

/// 実行し直したテスト `id` の失敗(`failure`)で、mutant の判定を決める。タイムアウトは、`again` でなければ、
/// 最後に実行し直すことにする。
fn settle(mutant: &Judged, id: &str, failure: Option<&Failure>, again: bool) -> Settled {
    let mut verdict = mutant
        .verdict
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // 他のテストファイルで決まった後の結果は使わない
    if *verdict != Verdict::Pending {
        return Settled::Taken;
    }
    let Some(failure) = failure else {
        return Settled::Passed;
    };
    if failure.kind == FailureKind::Timeout && !again {
        *verdict = Verdict::TimedOut;
        return Settled::TimedOut;
    }
    *verdict = Verdict::Killed(id.to_owned(), failure.kind.as_str());
    Settled::Killed
}

/// ファイル単位の子の終わり方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitEnd {
    /// 指示した全てのテストが成功した。
    Passed,
    /// `at` 番目のテストが失敗した(子が異常終了かタイムアウトで止まったときは、結果を返していない最初の
    /// テスト。全ての結果を返した後に止まったときは、最後のテスト。作り直しを求める結果を返した後に止まった
    /// ときは、その結果を返したテスト)。
    Failed { at: usize },
    /// `next` 番目より前のテストが成功し、その最後のテストの境界が作り直しを求めた。
    Restart { next: usize },
}

/// ファイル単位の子(`count` 件のテストを指示した)の返事を読む。終わり方と、成功したテストごとの、有効な
/// mutant の演算子が実行された回数(子の中で失敗にしたテストのものは含めない)を返す。テストの結果として
/// 扱えなければ、その説明。
fn read_unit(ran: &ForkRun, count: usize) -> Result<(UnitEnd, Vec<Option<u64>>), &'static str> {
    let mut executed = Vec::new();
    // 作り直しを求めた結果を返した(子は、次のテストを始めずに終わる)
    let mut restart = false;
    for reply in &ran.replies {
        match reply {
            Reply::Result(result) => {
                if executed.len() >= count {
                    return Err("指示したテストより多くの結果を返しました");
                }
                if !result.failures.is_empty() {
                    let at = executed.len();
                    return Ok((UnitEnd::Failed { at }, executed));
                }
                executed.push(result.executed);
                if result.restart {
                    restart = true;
                    break;
                }
            }
            // `#[CasesFrom]` の関数が、続けられない状態を残した(テスト1件の子では、データの準備の失敗)
            Reply::Unrecoverable { .. } => {
                let at = executed.len();
                return Ok((UnitEnd::Failed { at }, executed));
            }
            // 最後のテストの後の、省いた回収の失敗は、最後のテストの失敗にする
            Reply::Collected(result) if !result.failures.is_empty() => {
                let at = executed.len().saturating_sub(1);
                executed.truncate(at);
                return Ok((UnitEnd::Failed { at }, executed));
            }
            _ => {}
        }
    }
    match ran.end {
        ChildEnd::Done if executed.len() == count => Ok((UnitEnd::Passed, executed)),
        ChildEnd::Done if restart => Ok((
            UnitEnd::Restart {
                next: executed.len(),
            },
            executed,
        )),
        ChildEnd::Done => Err("テストの結果を返さずに終わりを返しました"),
        ChildEnd::TimedOut { .. } | ChildEnd::Crashed { .. } => {
            // 作り直しを求めた後に止まったなら、その結果を返したテスト(次のテストは始まっていない)
            let at = if restart {
                executed.len() - 1
            } else {
                executed.len().min(count.saturating_sub(1))
            };
            executed.truncate(at);
            Ok((UnitEnd::Failed { at }, executed))
        }
    }
}

/// 読み込みの失敗を、テストの失敗の形にする(`ptest run` と同じ)。
fn load_failure(paths: &Paths, mut failure: Failure, fatal: bool) -> Failure {
    let mut message = "テストファイルの読み込みに失敗しました: "
        .as_bytes()
        .to_vec();
    message.append(&mut paths.relative_in(&failure.message));
    if fatal && let Some(place) = failure.place.take() {
        message.extend_from_slice(
            format!(
                " ({}:{})",
                path_text(&paths.display(&place.file)),
                place.line
            )
            .as_bytes(),
        );
    }
    failure.message = message;
    failure
}

fn simple_failure(kind: FailureKind, message: String) -> Failure {
    Failure {
        kind,
        message: message.into_bytes(),
        place: None,
        expected: None,
        actual: None,
        trace: None,
    }
}

fn internal(message: String) -> Problem {
    Problem::new(ProblemKind::Internal, message, Vec::new())
}

fn thread_problem(error: &std::io::Error) -> Problem {
    internal(format!(
        "テストの実行に使うスレッドを作れませんでした({error})。メモリやプロセスの資源の制限(ulimit など)を確認してください。"
    ))
}

fn bootstrap_problem(
    shared: &Shared<'_>,
    detail: &[u8],
    place: Option<&crate::protocol::Place>,
) -> Problem {
    let bootstrap = shared
        .bootstrap
        .as_ref()
        .map(|b| shared.paths.display(b.as_os_str().as_encoded_bytes()))
        .unwrap_or_default();
    let location = place.map_or_else(
        || Location {
            file: bootstrap.clone(),
            line: 1,
        },
        |p| shared.paths.location(p),
    );
    Problem::new(
        ProblemKind::Bootstrap,
        format!(
            "準備ファイル {} の読み込みに失敗しました: {}",
            path_text(&bootstrap),
            bytes_text(&shared.paths.relative_in(detail))
        ),
        vec![location],
    )
}

fn worker_problem(number: usize, error: &WorkerError) -> Problem {
    match error {
        WorkerError::Spawn(error) => {
            let hint = if is_resource_limit(error) {
                RESOURCE_LIMIT_HINT
            } else {
                "ptest.toml の php を確認してください。"
            };
            internal(format!("php ワーカーを起動できません({error})。{hint}"))
        }
        WorkerError::Thread(error) => thread_problem(error),
        other => internal(format!(
            "php ワーカー {number} とのやり取りを続けられませんでした({other:?})。"
        )),
    }
}

fn fork_problem(number: usize, error: &ForkError) -> Problem {
    match error {
        ForkError::ForkFailed(errno) => internal(format!(
            "php ワーカー {number} が、テストを実行する子を fork できませんでした({})。{RESOURCE_LIMIT_HINT}",
            std::io::Error::from_raw_os_error(i32::try_from(*errno).unwrap_or(0))
        )),
        ForkError::WaitFailed(errno) => internal(format!(
            "php ワーカー {number} が、テストを実行した子を回収できませんでした({})。{RESOURCE_LIMIT_HINT}",
            std::io::Error::from_raw_os_error(i32::try_from(*errno).unwrap_or(0))
        )),
        ForkError::Unexpected(reply) => internal(format!(
            "php ワーカー {number} が予期しない返事をしました({reply:?})。"
        )),
        ForkError::Listener(error) => internal(format!(
            "php ワーカー {number} がテストを実行する子の接続を、待ち受けられませんでした({error})。"
        )),
        ForkError::Worker(error) => internal(format!(
            "php ワーカー {number} が、起動し直した後も、テストを実行する子の fork の途中で止まりました({error:?})。"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passed() -> Reply {
        Reply::Result(CaseResult {
            failures: Vec::new(),
            ..failed_result(
                simple_failure(FailureKind::Assertion, String::new()),
                Vec::new(),
            )
        })
    }

    fn restarting() -> Reply {
        Reply::Result(CaseResult {
            failures: Vec::new(),
            restart: true,
            ..failed_result(
                simple_failure(FailureKind::Assertion, String::new()),
                Vec::new(),
            )
        })
    }

    fn ran(replies: Vec<Reply>, end: ChildEnd) -> ForkRun {
        ForkRun {
            replies,
            end,
            elapsed: Duration::ZERO,
        }
    }

    fn crashed() -> ChildEnd {
        ChildEnd::Crashed {
            exited: Some(255),
            signal: None,
            output: Vec::new(),
        }
    }

    #[test]
    fn a_child_that_stops_after_all_results_fails_its_last_test() {
        let run = ran(vec![passed(), passed()], crashed());

        assert_eq!(
            read_unit(&run, 2).map(|r| r.0),
            Ok(UnitEnd::Failed { at: 1 })
        );
    }

    #[test]
    fn a_child_that_stops_before_a_result_fails_the_first_test_without_one() {
        let run = ran(vec![passed()], ChildEnd::TimedOut { output: Vec::new() });

        assert_eq!(
            read_unit(&run, 3).map(|r| r.0),
            Ok(UnitEnd::Failed { at: 1 })
        );
    }

    #[test]
    fn a_passing_result_that_asks_for_a_new_worker_continues_after_it() {
        let middle = ran(vec![passed(), restarting()], ChildEnd::Done);
        let last = ran(vec![passed(), restarting()], ChildEnd::Done);

        assert_eq!(
            read_unit(&middle, 3).map(|r| r.0),
            Ok(UnitEnd::Restart { next: 2 })
        );
        assert_eq!(read_unit(&last, 2).map(|r| r.0), Ok(UnitEnd::Passed));
    }

    #[test]
    fn a_child_that_ends_without_all_results_and_without_asking_for_a_new_worker_is_a_problem() {
        let run = ran(vec![passed()], ChildEnd::Done);

        assert!(read_unit(&run, 2).is_err());
    }
}
