//! `ptest mutate` の実行: 単独での実行、mutant の実行、タイムアウトになった mutant の実行し直し。
//!
//! テストは全て、テストファイル1つを読み込んだ php ワーカー(親)から fork した子で実行する
//! ([`Worker::fork_run`])。単独での実行と実行し直しはテスト1件の子で、mutant の実行は、mutant と
//! テストファイルの組ごとのファイル単位の子で行う。親は、テストファイルごとに起動し、そのファイルの
//! テストを実行し終えたら終わらせる。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ptest_core::check::{RunCases, RunFile};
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
use crate::pool::{self, FileJob, JobTest, ParentHooks, PoolConfig, StopReason, Stopped};
use crate::protocol::{
    CaseResult, CasesRequest, ChildRequest, Command, Failure, FailureKind, Reply, TestRequest,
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
    /// 通過記録を取る実行で失敗したテスト1件。
    fn failed(&mut self, outcome: &TestOutcome);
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
}

impl Change {
    /// JSONL の `change` の値。
    pub fn as_str(self) -> &'static str {
        match self {
            Change::FailedAfterOthers => "failed_after_others",
            Change::PassedAfterOthers => "passed_after_others",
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
    /// 通過記録を取る実行で失敗したテストの件数。
    pub tests_failed: usize,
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

/// 通過記録を取る実行の、テスト1件の結果。
#[derive(Debug, Clone)]
struct Alone {
    unit: Unit,
    passed: bool,
    /// 通った行の通過記録のキー(昇順)。タイムアウトか異常終了なら `None`。
    hits: Option<Vec<u32>>,
    /// 本体が測ったテストの時間([`pool::Event::Result`] の `elapsed`)。
    elapsed: Duration,
    /// 実行した mutant の演算子の番号(昇順)。結果が届かなかったか、記録が無ければ `None`。
    operators: Option<Vec<u64>>,
}

/// 作業のスレッドから、本体のスレッドへ届けるもの。
enum Event {
    Failed(Box<TestOutcome>),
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
    /// 開いた接続を調べられないことを知らせたか。
    unchecked: AtomicBool,
    /// 通知を、本体のスレッドに届ける。
    notices: Mutex<Vec<Notice>>,
    /// 結果が変わったテスト(同じテストの同じ変わり方は1つだけ)。
    changes: Mutex<Vec<Changed>>,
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

    /// テスト `test` の結果が、mutant `chosen`([`MutateOptions::chosen`] の位置)で `change` のとおりに
    /// 変わった。同じテストの同じ変わり方が既にあれば、何もしない。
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
        unchecked: AtomicBool::new(false),
        notices: Mutex::new(Vec::new()),
        changes: Mutex::new(Vec::new()),
    };
    let mut tests_failed = 0;
    let mut report = |event: Event| match event {
        Event::Failed(outcome) => {
            tests_failed += 1;
            reporter.failed(&outcome);
        }
        Event::Mutant(outcome) => reporter.mutant(&outcome),
        Event::Notice(notice) => reporter.notice(&notice),
        Event::Changed(changed) => reporter.changed(&changed),
    };

    // 通過記録を取る実行: 親が、配られたテストファイルのテストを自分で1回実行する。全ての親がこれを終えて
    // から、mutant を実行する
    let dealt = deal(files, options.workers);
    let recorded = in_parents(&shared, &dealt, &mut report, |number, files, events| {
        record_parent(&shared, number, files, events)
    });
    let mut workers = recorded.len();
    let mut alone: Vec<Alone> = Vec::new();
    let mut load_hits: HashSet<u32> = HashSet::new();
    let mut parents = Vec::new();
    for parent in recorded.into_iter().flatten() {
        alone.extend(parent.tests);
        load_hits.extend(parent.load_hits);
        parents.push(parent.worker);
    }
    finish_phase(&shared, &mut report)?;
    // mutant の実行は、まだテストファイルごとに起動した親で行うので、通過記録を取った親は使わない
    for parent in parents.into_iter().flatten() {
        let _ignored = parent.quit_unless(&|| shared.stopping());
    }
    // 結果の順を、並列の数と順番によらないものにする
    alone.sort_by(|a, b| a.unit.id.as_bytes().cmp(b.unit.id.as_bytes()));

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
                    "通過記録を取る実行で成功したテスト {} の結果に、実行した mutant の演算子の記録がありません(ptest の不具合です)。",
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
        tests_failed,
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

/// 親を起動し、準備ファイルとテストファイル `file` を読み込ませ、最初の fork の前に、読み込みが開いたまま
/// 残した接続を調べる([`check_connections`])。読み込みに失敗したら、その失敗を返す。続けられなければ実行を
/// 中止して `None`。
fn start_parent(
    shared: &Shared<'_>,
    number: usize,
    file: usize,
) -> Option<Result<Worker, Failure>> {
    let (mut worker, counts) = match start_counting(shared, number, file)? {
        Ok(started) => started,
        Err(failure) => return Some(Err(failure)),
    };
    let timeout = Duration::from_secs(shared.options.config.timeout_secs.get());
    let loaded = sockets_now(shared, &mut worker, number, timeout)?;
    let sockets = counts
        .zip(loaded)
        .map(|([before, _], loaded)| (before, loaded));
    check_connections(shared, file, sockets);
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
        operators: false,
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

/// 通過記録を取る実行で、親ごとに配るテストファイル(配る順)。`#[Skip]` でないテストを1件以上持つファイルを、
/// パスの順に並べて、先頭から1つずつ親に順番に配る。親の数は、`workers` と配るファイルの数の小さい方。
fn deal(files: &[RunFile], workers: NonZeroUsize) -> Vec<Vec<usize>> {
    let mut dealt: Vec<usize> = (0..files.len())
        .filter(|&f| files[f].tests.iter().any(|t| t.skip_reason.is_none()))
        .collect();
    dealt.sort_by(|&a, &b| files[a].path.cmp(&files[b].path));
    let parents = workers.get().min(dealt.len());
    (0..parents)
        .map(|parent| {
            dealt
                .iter()
                .copied()
                .skip(parent)
                .step_by(parents)
                .collect()
        })
        .collect()
}

/// 親1つにつき作業のスレッドを1つ作り、`work(親の番号, 配ったファイル, 送り先)` を行う(番号は 1 から)。
/// 届いたものは、このスレッドで `report` に渡す。親ごとの結果を返す。
fn in_parents<T: Send>(
    shared: &Shared<'_>,
    dealt: &[Vec<usize>],
    report: &mut dyn FnMut(Event),
    work: impl Fn(usize, &[usize], &Sender<Event>) -> Option<T> + Sync,
) -> Vec<Option<T>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for (index, files) in dealt.iter().enumerate() {
            let sender = sender.clone();
            let work = &work;
            let started = std::thread::Builder::new()
                .spawn_scoped(scope, move || work(index + 1, files, &sender));
            match started {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    shared.abort(thread_problem(&error));
                    break;
                }
            }
        }
        drop(sender);
        for event in receiver {
            report(event);
        }
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}

/// 分かった `#[CasesFrom]` のテストの、組の `[キー]` の中身: (ファイル, テスト) ごと。
type CasesLabels = HashMap<(usize, usize), Vec<Vec<u8>>>;

/// 親1つの、通過記録を取る実行の結果。
struct RecordedParent {
    tests: Vec<Alone>,
    /// 親が、準備ファイルとテストファイルの読み込みの間に通った行。
    load_hits: Vec<u32>,
    /// 配られた全てのテストを実行し終えた親。作り直した後に起動していなければ `None`。
    worker: Option<Worker>,
}

/// 番号 `number` の親に、テストファイル `files` を配った順に読み込ませ、そのテストを `ptest run` のワーカーと
/// 同じく自分で実行させて、テストごとの通過記録、実行した mutant の演算子、時間を取る。失敗したテストは
/// `events` に送る。続けられなければ、実行を中止して `None`。
fn record_parent(
    shared: &Shared<'_>,
    number: usize,
    files: &[usize],
    events: &Sender<Event>,
) -> Option<RecordedParent> {
    let config = shared.options.config;
    let pool_config = PoolConfig {
        worker: shared.worker.clone(),
        bootstrap: shared.bootstrap.clone(),
        fail_on_warning: config.fail_on_warning,
        workers: shared.options.workers,
        spin: config.spin,
        timeout: Duration::from_secs(config.timeout_secs.get()),
        fail_fast: false,
        files_done: false,
    };
    let jobs = files
        .iter()
        .map(|&file| (file, file_job(&shared.files[file])))
        .collect();
    let recorder = Recorder {
        shared,
        before: Cell::new(None),
        load_hits: RefCell::new(Vec::new()),
    };
    let tests = RefCell::new(Vec::new());
    let labels: RefCell<CasesLabels> = RefCell::new(HashMap::new());
    let on_event = |event: pool::Event| match event {
        pool::Event::Cases {
            file,
            test,
            labels: found,
        } => {
            labels.borrow_mut().insert((file, test), found);
        }
        pool::Event::Result {
            worker,
            file,
            test,
            result,
            elapsed,
        } => {
            let unit = recorded_unit(shared, file, test, result.case, &labels.borrow());
            let passed = result.failures.is_empty();
            // タイムアウトか異常終了になったテストの通過記録は使わない
            let stopped = result
                .failures
                .iter()
                .any(|f| matches!(f.kind, FailureKind::Timeout | FailureKind::Crash));
            let hits = (!stopped).then(|| {
                let mut hits = result.hits.clone();
                hits.sort_unstable();
                hits.dedup();
                hits
            });
            let operators = result.operators.clone().map(|mut operators| {
                operators.sort_unstable();
                operators.dedup();
                operators
            });
            if !passed {
                send_failed(shared, events, &unit, worker, &result);
            }
            tests.borrow_mut().push(Alone {
                unit,
                passed,
                hits,
                elapsed,
                operators,
            });
        }
        pool::Event::Skipped { .. } | pool::Event::Notice { .. } | pool::Event::FileDone { .. } => {
        }
    };
    let served = pool::serve_parent(
        &pool_config,
        number,
        &shared.listener,
        jobs,
        &recorder,
        &shared.stop,
        &on_event,
    );
    match served {
        Ok(worker) => Some(RecordedParent {
            tests: tests.into_inner(),
            load_hits: recorder.load_hits.into_inner(),
            worker,
        }),
        Err(stopped) => {
            shared.abort(stopped_problem(shared, &stopped));
            None
        }
    }
}

/// テストファイル `file` の、親に実行させるテスト(`#[Skip]` のテストは実行しない)。
fn file_job(file: &RunFile) -> FileJob {
    FileJob {
        file: file.absolute.clone(),
        tests: file
            .tests
            .iter()
            .map(|test| match test.skip_reason {
                Some(_) => JobTest::Skip,
                None => JobTest::Run(TestRequest {
                    function: test.id.clone(),
                    before_each: test.before_each.clone(),
                    throws: test.throws.clone(),
                    cases: match &test.cases {
                        RunCases::None => CasesRequest::None,
                        RunCases::Listed { labels, selected } => CasesRequest::Listed {
                            labels: labels.clone(),
                            selected: selected.clone(),
                        },
                        RunCases::From(function) => CasesRequest::From(function.clone()),
                    },
                }),
            })
            .collect(),
    }
}

/// 通過記録を取る実行の、テストファイル `file` のテスト `test` の組 `case` の結果のテスト。子でそのテストだけを
/// 実行する指示を持つ。`labels` は、分かった `#[CasesFrom]` の組の `[キー]` の中身。
fn recorded_unit(
    shared: &Shared<'_>,
    file: usize,
    test: usize,
    case: Option<usize>,
    labels: &CasesLabels,
) -> Unit {
    let run_test = &shared.files[file].tests[test];
    let (id, cases) = match (&run_test.cases, case) {
        (RunCases::Listed { labels, .. }, Some(case)) => (
            format!(
                "{}[{}]",
                run_test.id,
                labels.get(case).map_or("", String::as_str)
            ),
            CasesRequest::Listed {
                labels: labels.clone(),
                selected: vec![case],
            },
        ),
        (RunCases::From(function), Some(case)) => {
            let labels = labels.get(&(file, test)).cloned().unwrap_or_default();
            (
                format!(
                    "{}[{}]",
                    run_test.id,
                    labels.get(case).map(|l| bytes_text(l)).unwrap_or_default()
                ),
                CasesRequest::Pick {
                    function: function.clone(),
                    labels,
                    case,
                },
            )
        }
        // 組の無いテストと、組が分かる前に失敗した `#[CasesFrom]` のテスト
        _ => (run_test.id.clone(), CasesRequest::None),
    };
    Unit {
        file,
        test,
        id,
        cases,
    }
}

/// 通過記録を取る実行の親に、`ptest run` のワーカーに足して行うこと: 準備ファイルの前に開いているソケットを
/// 数え、テストファイルを読み込むたびに、読み込みの間に通った行を取り、開いたソケットが増えたかを調べる。
struct Recorder<'s, 'a> {
    shared: &'s Shared<'a>,
    /// 最後に起動した親が、準備ファイルを読み込む前に開いていたソケットの数(調べられなければ `None`)。
    before: Cell<Option<i64>>,
    load_hits: RefCell<Vec<u32>>,
}

impl ParentHooks for Recorder<'_, '_> {
    fn started(&self, worker: &mut Worker) -> Result<(), StopReason> {
        let timeout = Duration::from_secs(self.shared.options.config.timeout_secs.get());
        worker.set_deadline(Instant::now().checked_add(timeout));
        let answer = exchange(worker, &Command::Sockets);
        worker.set_deadline(None);
        match answer {
            Ok(Reply::Sockets { count }) => {
                self.before.set(count);
                Ok(())
            }
            Ok(reply) => Err(StopReason::Unexpected(format!("{reply:?}"))),
            Err(error) => Err(StopReason::Worker(error)),
        }
    }

    fn loaded(&self, file: usize, worker: &mut Worker) -> Result<(), StopReason> {
        let timeout = Duration::from_secs(self.shared.options.config.timeout_secs.get());
        worker.set_deadline(Instant::now().checked_add(timeout));
        let answer = exchange(worker, &Command::LoadHits);
        worker.set_deadline(None);
        match answer {
            Ok(Reply::LoadHits { hits, sockets }) => {
                self.load_hits.borrow_mut().extend(hits);
                check_connections(self.shared, file, self.before.get().zip(sockets));
                Ok(())
            }
            Ok(Reply::CoverageUnavailable { message }) => Err(StopReason::Coverage(message)),
            Ok(reply) => Err(StopReason::Unexpected(format!("{reply:?}"))),
            Err(error) => Err(StopReason::Worker(error)),
        }
    }
}

/// 親とのやり取りを続けられなくなったときの、実行を中止する問題。
fn stopped_problem(shared: &Shared<'_>, stopped: &Stopped) -> Problem {
    let number = stopped.worker;
    let during = stopped
        .running
        .map(|running| {
            format!(
                "実行中のテスト: {}。",
                shared.files[running.file].tests[running.test].id
            )
        })
        .unwrap_or_default();
    let mut problem = match &stopped.reason {
        StopReason::Worker(error) => {
            let mut problem = worker_problem(number, error);
            problem.message.push_str(&during);
            problem
        }
        StopReason::BootstrapFailed { detail, place } => {
            bootstrap_problem(shared, detail, place.as_ref())
        }
        StopReason::Coverage(message) => unavailable_problem(&shared.paths, message),
        StopReason::Mismatch(message) | StopReason::Unrecoverable(message) => {
            internal(format!("{}。{during}", bytes_text(message)))
        }
        StopReason::Unexpected(reply) => internal(format!(
            "php ワーカー {number} が予期しない返事をしました({reply})。{during}"
        )),
        StopReason::Requested => internal("実行を中止しました。".to_owned()),
    };
    problem.output = stopped
        .output
        .as_deref()
        .map(bytes_text)
        .unwrap_or_default();
    problem
}

/// 親が準備ファイルの読み込みの前と、テストファイル `file` の読み込みの後に開いていたソケットの数
/// (`sockets`)で、親が開いたまま残したソケットを調べる。残していたら、そのテストファイルを覚える(実行は
/// 止めず、出力もしない)。調べられなければ、そのことを1回だけ知らせる。
fn check_connections(shared: &Shared<'_>, file: usize, sockets: Option<(i64, i64)>) {
    let Some((before, loaded)) = sockets else {
        if !shared.unchecked.swap(true, Ordering::Relaxed) {
            shared.notify(
                "connection_check_unavailable",
                "開いた接続を調べられない環境なので(/proc/self/fd を読めない)、fork の前に開いたままの接続を調べずに実行しました。"
                    .to_owned(),
                Vec::new(),
            );
        }
        return;
    };
    if loaded > before {
        shared
            .connected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(file);
    }
}

/// 開いた接続を持つ親で、子がタイムアウトか異常終了で止まったら、親を止めて起動し直す(子が接続に残した
/// 状態を、後の子に持ち越さないため)。続けられなければ `None`。
fn restart_if_connected(
    shared: &Shared<'_>,
    parent: &mut Worker,
    number: usize,
    file: usize,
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
    match start_parent(shared, number, file)? {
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
    let _ignored = events.send(Event::Failed(Box::new(outcome)));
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
            // 結果を返さない子が無いことは、`fork` が確かめる
            None => failed_result(
                simple_failure(
                    FailureKind::Crash,
                    "テストを実行した子が、結果を返さずに終わりを返しました".to_owned(),
                ),
                Vec::new(),
            ),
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

/// 親にテスト1件の子を fork させて `unit` を実行させる。親が止まったら、新しい親で1回だけやり直す。続け
/// られなければ、実行を中止して `None`。
fn fork(
    shared: &Shared<'_>,
    parent: &mut Worker,
    number: usize,
    unit: &Unit,
    mutant: u64,
    limit: Duration,
) -> Option<ForkRun> {
    let child = ChildRequest::Single {
        request: request_of(shared, unit),
    };
    let ran = fork_child(shared, parent, &child, mutant, &[unit], &[limit])?;
    if let Some(problem) = unanswered_problem(number, unit, &ran) {
        shared.abort(problem);
        parent.kill();
        return None;
    }
    Some(ran)
}

/// 親にファイル単位の子を fork させて、`units` を順に実行させる。`limits` はテストごとの上限時間。続け
/// られなければ、実行を中止して `None`。
fn fork_unit(
    shared: &Shared<'_>,
    parent: &mut Worker,
    units: &[&Unit],
    mutant: u64,
    limits: &[Duration],
) -> Option<ForkRun> {
    let child = ChildRequest::FileUnit {
        requests: units.iter().map(|unit| request_of(shared, unit)).collect(),
        isolated: units.first().is_some_and(|unit| isolated(shared, unit)),
    };
    fork_child(shared, parent, &child, mutant, units, limits)
}

/// 親に、`units`(テストファイル1つのもの)を実行する `child` の子を fork させる。親が止まったら、新しい親で
/// 1回だけやり直す。子の返事が、テストの結果として扱えないものなら、実行を中止する。続けられなければ `None`。
fn fork_child(
    shared: &Shared<'_>,
    parent: &mut Worker,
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
                match start_parent(shared, number, file)? {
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
    let answered = ran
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
            let Some(worker) = parents.get(shared, number, file) else {
                return;
            };
            let Some(ran) = fork_unit(shared, worker, units, mutant.number, &limits) else {
                return;
            };
            if restart_if_connected(shared, worker, number, file, &ran).is_none() {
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
}

/// mutant の実行で、テストファイル1つについて持つ親。
#[derive(Default)]
struct Parents {
    plain: Option<Worker>,
}

impl Parents {
    /// テストファイル `file` の親。まだなければ起動する。続けられなければ、実行を中止して `None`。
    fn get(&mut self, shared: &Shared<'_>, number: usize, file: usize) -> Option<&mut Worker> {
        if self.plain.is_none() {
            match start_parent(shared, number, file)? {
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
        self.plain.as_mut()
    }

    fn quit(self, shared: &Shared<'_>) {
        if let Some(parent) = self.plain {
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
        CasesRequest::None | CasesRequest::From(_) | CasesRequest::Again { .. } => 0,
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
    let parent = parents.get(shared, number, file)?;
    let timeout = Duration::from_secs(shared.options.config.timeout_secs.get());
    let limit = limit_of(timeout, test);
    let ran = fork(shared, parent, number, &test.unit, mutant.number, limit)?;
    restart_if_connected(shared, parent, number, file, &ran)?;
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
