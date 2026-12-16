//! `ptest mutate` の実行: 通過記録を取る実行、mutant の実行、タイムアウトになった mutant の実行し直し。
//!
//! 親(php ワーカー)は、`ptest run` と同じ数だけ起動し、テストファイルをパスの順に1つずつ順番に配る。親は、
//! 配られたテストを自分で1回実行して、テストごとの通過記録、実行した mutant の演算子、時間を取る(通過記録を
//! 取る実行)。途中で作り直した親は、全ての親がこれを終えた後に起動し直して、配られたテストを実行し終えた状態に
//! する。mutant を有効にしたテストは、全て、その親から fork した子で実行する([`Worker::fork_run`])。
//! `#[Isolated]` のテストだけは、テストを実行していない親(テストファイルごと)から fork した子で実行する。
//! 親1つを(そのファイルのテストを実行していない親と一緒に)、作業のスレッド1つが持つ。

mod baseline;
mod child_result;
mod judgment;
mod restart;
use baseline::record_baseline;
use child_result::{UnitEnd, duration_text, failure_kind, first_result, read_batch};
use judgment::{Judged, Judgments};
use restart::{Restart, restart_warm};
use std::cell::Cell;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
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
use crate::failure::{failed_result, load_failure, simple_failure};
use crate::library;
use crate::paths::Paths;
use crate::pool::{FileJob, PoolConfig, StopReason, Stopped};
use crate::protocol::{
    CaseResult, CasesRequest, ChildRequest, Command, Failure, FailureKind, ProcessProblem, Reply,
    TestRequest,
};
use crate::request::{Mode, Requests};
use crate::run::{Status, TestOutcome, outcome_of};
use crate::seeds::Seeds;
use crate::watching::{Doing, Watching};

use crate::worker::{
    ChildEnd, CoverageProcess, ForkError, ForkRun, Listener, OutputSink, Ticker, Worker,
    WorkerConfig, WorkerError,
};

/// mutant を有効にしたテスト1件の上限の、通過記録を取る実行の時間に掛ける倍率。
pub const TIMEOUT_FACTOR: u32 = 10;

/// mutant を有効にしたテスト1件の上限の、倍率を掛けた後に足す時間。
pub const TIMEOUT_EXTRA: Duration = Duration::from_millis(100);

/// タイムアウトになった mutant の最後の実行し直しでの、テスト1件の上限の下限(設定の `timeout` は超えない)。
pub const AGAIN_FLOOR: Duration = Duration::from_secs(3);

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
    /// 別のプロセスのための設定。
    pub processes: Arc<crate::share::ProcessSettings>,
    /// 対象の mutant。
    pub chosen: &'a [Chosen],
    /// 親ごとに、実行しているテストか mutant を書く場所(実行中の表示のため)。`Some` なら、状態が決まった
    /// mutant を [`MutateReporter::decided`] でも知らせる。
    pub watch: Option<Arc<Watching>>,
    /// PBT のテストの試行の入力を決める、実行の seed。
    pub seed: u64,
    /// `--seed` で seed を指定した実行か(保存した seed を使わない)。
    pub seed_fixed: bool,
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
    /// その行を通るテストの ID(失敗したテストを含む)。ID のバイトの昇順で先頭から最大 `TESTS_SHOWN` 件。
    pub tests: Vec<String>,
    pub tests_total: usize,
    /// 読み込みの間にも実行された行か。
    pub also_in_load: bool,
    /// killed のとき、失敗したテストの ID と失敗の種別。
    pub killed_by: Option<(String, &'static str)>,
    /// survived で、判定に使えるテストの結果が1件も無いか。
    pub unexecuted: bool,
    /// survived のとき、子の中で成功し、その mutant の演算子を1回も実行しなかったテストの ID。ID のバイトの
    /// 昇順。
    pub not_reaching: Vec<String>,
}

/// 結果の受け取り手。分かった順に呼ばれる。
pub trait MutateReporter {
    /// 通過記録を取る実行で失敗したテスト1件。
    fn failed(&mut self, outcome: &TestOutcome);
    /// 2回目に失敗するテスト1件(同じテストは1回だけ)。`failures` は mutant なしでの実行のもの。
    /// `isolated` なら `#[Isolated]` のテスト(子の中での実行は2回目ではない)。
    fn repeated(&mut self, outcome: &TestOutcome, isolated: bool);
    /// 状態が決まった mutant 1件。
    fn mutant(&mut self, outcome: &MutantOutcome);
    /// 実行の通知1件。
    fn notice(&mut self, notice: &Notice);
    /// 親の数が決まった(実行の初めに1回)。
    fn workers(&mut self, _count: usize) {}
    /// mutant([`MutateOptions::chosen`] の位置)の状態が決まった。1件につき1回、[`MutateReporter::mutant`]
    /// より前に呼ぶ([`MutateOptions::watch`] のときだけ)。
    fn decided(&mut self, _chosen: usize, _status: MutantStatus) {}
}

/// 実行の集計(状態ごとの件数と、2回目に失敗するテストの件数は、受け取り手が数える)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MutateSummary {
    /// 通過記録を取る実行で失敗したテストの件数。
    pub tests_failed: usize,
    /// 同時に子を持っていた親の数の最大。
    pub workers: usize,
}

/// テスト1件(組のあるテストでは組1つ)。
#[derive(Debug, Clone)]
struct Unit {
    file: usize,
    test: usize,
    id: String,
    cases: CasesRequest,
    /// PBT のテストで、通過記録を取る実行が行った試行の並びの長さ(`assume` で捨てた試行を含む実行の数)。
    /// 子でもその数だけ実行する。
    executions: Option<u64>,
}

/// 通過記録を取る実行の、テスト1件の結果。
#[derive(Debug, Clone)]
struct Recorded {
    unit: Unit,
    /// 実行した親の位置(0 から)。
    parent: usize,
    /// その親が実行した順。
    order: usize,
    /// `#[Isolated]` のテストか。
    isolated: bool,
    passed: bool,
    /// 通った行の通過記録のキー(昇順)。タイムアウトか異常終了なら `None`。
    hits: Option<Vec<u32>>,
    /// 本体が測ったテストの時間([`crate::pool::Event::Result`] の `elapsed`)。
    elapsed: Duration,
    /// 実行した mutant の演算子の番号(昇順)。結果が届かなかったか、記録が無ければ `None`。
    operators: Option<Vec<u64>>,
    /// テストの間に記録が返った、プロセス1つの `php -S` の名前と、そこで実行した mutant の演算子の番号。
    single: Vec<(String, Vec<u64>)>,
    /// テストが、別のプロセスに渡す値を作ったか(子の上限時間に、記録を待つ時間を足す)。
    issued: bool,
}

/// 出力の `tests` に入れるテストの ID の数の上限。
pub const TESTS_SHOWN: usize = 10;

/// 作業のスレッドから、本体のスレッドへ届けるもの。
enum Event {
    Failed(Box<TestOutcome>),
    /// 2回目に失敗するテストと、それが `#[Isolated]` のテストか。
    Repeated(Box<TestOutcome>, bool),
    Mutant(MutantOutcome),
    Notice(Notice),
    Decided(usize, MutantStatus),
}

/// スレッドの間で共有する、実行の状態。
struct Shared<'a> {
    options: &'a MutateOptions<'a>,
    /// 保存した seed(読むだけで、保存も削除もしない)。
    seeds: Seeds,
    files: &'a [RunFile],
    paths: Paths,
    listener: Listener,
    worker: WorkerConfig,
    bootstrap: Option<PathBuf>,
    /// 実行を中止する問題。最初のものだけを持つ。
    problem: Mutex<Option<Problem>>,
    stop: AtomicBool,
    /// 開いた接続を調べられないことを知らせたか。
    unchecked: AtomicBool,
    /// 通知を、本体のスレッドに届ける。
    notices: Mutex<Vec<Notice>>,
    /// 2回目に失敗するテスト([`Recorded`] の位置)。
    repeated: Mutex<HashSet<usize>>,
    /// 今、子を持っている親の数。
    busy: AtomicUsize,
    /// 同時に子を持っていた親の数の最大。
    peak: AtomicUsize,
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
    fn recover_hits(&self, worker: &mut Worker) -> Option<Vec<u32>> {
        worker
            .left_hits(self.options.process.records)
            .map_err(|error| {
                self.abort(internal(format!(
                    "Cannot restore load-time coverage for PHP worker {} ({error}).",
                    worker.number()
                )));
            })
            .ok()
    }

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

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn take_problem(&self) -> Option<Problem> {
        self.problem
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(self.options.config.timeout_secs.get())
    }

    fn parent_config(&self, watch: Option<Arc<Watching>>) -> PoolConfig {
        let config = self.options.config;
        PoolConfig {
            worker: self.worker.clone(),
            bootstrap: self.bootstrap.clone(),
            fail_on_warning: config.fail_on_warning,
            workers: self.options.workers,
            spin: config.spin,
            timeout: self.timeout(),
            fail_fast: false,
            files_done: false,
            outside_hits: false,
            watch,
        }
    }

    fn requests(&self) -> Requests<'_> {
        Requests {
            config: self.options.config,
            seed: self.options.seed,
            saved: (!self.options.seed_fixed).then_some(&self.seeds),
        }
    }

    /// テスト `unit`([`Recorded`] の位置)が2回目に失敗するテストか。
    fn is_repeated(&self, unit: usize) -> bool {
        self.repeated
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&unit)
    }

    /// テスト `unit` を2回目に失敗するテストとして覚える。初めてなら true。
    fn mark_repeated(&self, unit: usize) -> bool {
        self.repeated
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(unit)
    }
}

/// 対象の mutant を判定する。続けられなくなったら、実行を中止する問題を返す。
pub fn run(
    options: &MutateOptions<'_>,
    files: &[RunFile],
    reporter: &mut dyn MutateReporter,
) -> Result<MutateSummary, Problem> {
    let shared = start_session(options, files)?;
    let dealt = deal(files, options.workers);
    reporter.workers(dealt.len());
    let mut tests_failed = 0;
    let mut report = |event: Event| match event {
        Event::Failed(outcome) => {
            tests_failed += 1;
            reporter.failed(&outcome);
        }
        Event::Repeated(outcome, isolated) => reporter.repeated(&outcome, isolated),
        Event::Mutant(outcome) => reporter.mutant(&outcome),
        Event::Notice(notice) => reporter.notice(&notice),
        Event::Decided(chosen, status) => reporter.decided(chosen, status),
    };

    let mut baseline = record_baseline(&shared, &dealt, &mut report)?;
    let judgments = Judgments::prepare(
        options,
        &mut baseline.recorded,
        &baseline.load_hits,
        baseline.parents.len(),
        &mut report,
    )?;
    single_servers(&baseline.recorded, &judgments)?;
    run_parallel(&shared, &mut baseline, &judgments, &mut report)?;
    retry_timeouts(&shared, &mut baseline, &judgments, &mut report)?;
    for kept in baseline.parents {
        for loaded in kept.worker.into_iter().chain(kept.cold.into_values()) {
            let _ignored = loaded.worker.quit_unless(&|| shared.stopping());
        }
    }

    judgments.report(&baseline.recorded, &mut report);
    Ok(MutateSummary {
        tests_failed,
        workers: shared.peak.load(Ordering::Relaxed),
    })
}

/// 通過記録を取る実行で、対象の mutant の演算子をプロセス1つの `php -S` が実行していたら、mutant を始めずに
/// 止める問題。止まらなくなった mutant 1件がそのプロセスを使い続け、以後の mutant が誤って survived になる。
fn single_servers(recorded: &[Recorded], judgments: &Judgments) -> Result<(), Problem> {
    let pending: HashSet<u64> = judgments.pending.iter().map(|m| m.number).collect();
    let mut names: Vec<String> = recorded
        .iter()
        .flat_map(|test| &test.single)
        .filter(|(_, operators)| operators.iter().any(|n| pending.contains(n)))
        .map(|(name, _)| name.clone())
        .collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        return Ok(());
    }
    Err(crate::share::process_problem(
        &ProcessProblem::Single(names),
        "",
    ))
}

fn start_session<'a>(
    options: &'a MutateOptions<'a>,
    files: &'a [RunFile],
) -> Result<Shared<'a>, Problem> {
    let library = library::export(options.root).map_err(|e| e.problem())?;
    let ticker = Ticker::start().map_err(|error| thread_problem(&error))?;
    let listener = Listener::new().map_err(|error| {
        Problem::new(
            ProblemKind::Internal,
            format!("Cannot create a listening socket for PHP workers ({error})."),
            Vec::new(),
        )
    })?;
    let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let threads = options.workers.get().min(files.len()).max(1);
    Ok(Shared {
        options,
        seeds: Seeds::load(options.root),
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
            processes: Arc::clone(&options.processes),
        },
        bootstrap: options
            .config
            .bootstrap
            .as_ref()
            .map(|b| options.root.join(b)),
        problem: Mutex::new(None),
        stop: AtomicBool::new(false),
        unchecked: AtomicBool::new(false),
        notices: Mutex::new(Vec::new()),
        repeated: Mutex::new(HashSet::new()),
        busy: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
    })
}

struct Baseline {
    recorded: Vec<Recorded>,
    load_hits: HashSet<u32>,
    parents: Vec<Kept>,
    ids: HashMap<String, usize>,
}

fn run_parallel(
    shared: &Shared<'_>,
    baseline: &mut Baseline,
    judgments: &Judgments,
    report: &mut dyn FnMut(Event),
) -> Result<(), Problem> {
    in_parents(
        shared,
        &mut baseline.parents,
        report,
        |number, kept, events| {
            let mut parent = kept.parent(number - 1, &baseline.ids);
            for mutant in &judgments.pending {
                if shared.stopping() {
                    break;
                }
                if watched_mutant(
                    shared,
                    &mut parent,
                    mutant,
                    &baseline.recorded,
                    false,
                    events,
                )
                .is_none()
                {
                    break;
                }
                // 全ての親が終えた mutant は、タイムアウトで実行し直すもの以外、状態が決まった
                if shared.options.watch.is_some()
                    && let Some(status) = mutant.parent_finished()
                {
                    let _ignored = events.send(Event::Decided(mutant.chosen, status));
                }
            }
        },
    );
    finish_phase(shared, report)
}

fn retry_timeouts(
    shared: &Shared<'_>,
    baseline: &mut Baseline,
    judgments: &Judgments,
    report: &mut dyn FnMut(Event),
) -> Result<(), Problem> {
    // タイムアウトになった mutant を、他の mutant が全て終わった後に1件ずつ順に、最初から実行し直す。
    // mutant 1件の中でも、親ごとに順に実行する
    for mutant in &judgments.pending {
        if !mutant.timed_out() {
            continue;
        }
        mutant.again();
        let (sender, receiver) = mpsc::channel();
        for (index, kept) in baseline.parents.iter_mut().enumerate() {
            let mut parent = kept.parent(index, &baseline.ids);
            let ran = watched_mutant(
                shared,
                &mut parent,
                mutant,
                &baseline.recorded,
                true,
                &sender,
            );
            for event in receiver.try_iter() {
                report(event);
            }
            if ran.is_none() || shared.stopping() || mutant.decided() {
                break;
            }
        }
        if shared.options.watch.is_some() && !shared.stopping() {
            report(Event::Decided(
                mutant.chosen,
                if mutant.killed() {
                    MutantStatus::Killed
                } else {
                    MutantStatus::Survived
                },
            ));
        }
        finish_phase(shared, report)?;
    }
    Ok(())
}

/// 通過記録を取る実行の後も持っておく、親1つ分の php ワーカー。
struct Kept {
    /// テストを実行した親。
    worker: Option<Loaded>,
    /// テストを実行していない親(テストファイルごと)。
    cold: HashMap<usize, Loaded>,
    /// テストを実行した親を起動し直すときに、読み込むものと実行しないもの。
    restart: Restart,
}

impl Kept {
    fn parent<'a>(&'a mut self, index: usize, ids: &'a HashMap<String, usize>) -> Parent<'a> {
        Parent {
            index,
            worker: &mut self.worker,
            cold: &mut self.cold,
            restart: &mut self.restart,
            ids,
        }
    }
}

/// 作業のスレッドが持つ親。
struct Parent<'p> {
    /// 親の位置(0 から)。`PTEST_WORKER` は、これに 1 を足した値。
    index: usize,
    /// 通過記録を取る実行を終えた親(テストを実行した親)。
    worker: &'p mut Option<Loaded>,
    /// `#[Isolated]` のテストのあるテストファイルごとの、テストを実行していない親。
    cold: &'p mut HashMap<usize, Loaded>,
    /// テストを実行した親を起動し直すときに、読み込むものと実行しないもの。
    restart: &'p mut Restart,
    /// テストの ID から [`Recorded`] の位置。
    ids: &'p HashMap<String, usize>,
}

impl Parent<'_> {
    fn number(&self) -> usize {
        self.index + 1
    }

    /// 子を fork させる親: `cold` が `Some(ファイル)` なら、そのファイルのテストを実行していない親(まだ無ければ
    /// 起動する)、`None` ならテストを実行した親。続けられなければ、実行を中止して `None`。
    fn worker(&mut self, shared: &Shared<'_>, cold: Option<usize>) -> Option<&mut Worker> {
        let number = self.number();
        let loaded = match cold {
            Some(file) => match self.cold.entry(file) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(started_or_abort(shared, number, &[file])?),
            },
            None => match self.worker {
                Some(loaded) => loaded,
                None => {
                    shared.abort(internal(format!(
                        "Missing PHP worker {number} (ptest bug)."
                    )));
                    return None;
                }
            },
        };
        Some(&mut loaded.worker)
    }

    /// 子が止まった(タイムアウトか異常終了。`end`)親が開いた接続を持つなら、その親を止めて、起動し直す
    /// (テストを実行していない親は、読み込みだけを行う)。続けられなければ、実行を中止して `None`。
    fn after_child(
        &mut self,
        shared: &Shared<'_>,
        cold: Option<usize>,
        end: &ChildEnd,
        recorded: &[Recorded],
        events: &Sender<Event>,
    ) -> Option<()> {
        if *end == ChildEnd::Done {
            return Some(());
        }
        let number = self.number();
        let slot = match cold {
            Some(file) => self.cold.get_mut(&file),
            None => self.worker.as_mut(),
        };
        let Some(loaded) = slot.filter(|loaded| loaded.connected) else {
            return Some(());
        };
        match cold {
            Some(file) => restart_cold(shared, number, file, loaded),
            None => {
                loaded.worker.kill();
                *loaded = restart_warm(shared, number, self.restart, (recorded, self.ids), events)?;
                Some(())
            }
        }
    }
}

/// テストファイル `file` のテストを実行していない親 `loaded` を止めて、読み込みだけを行う新しい親に置き換える。
/// 続けられなければ、実行を中止して `None`。
fn restart_cold(
    shared: &Shared<'_>,
    number: usize,
    file: usize,
    loaded: &mut Loaded,
) -> Option<()> {
    loaded.worker.kill();
    *loaded = started_or_abort(shared, number, &[file])?;
    Some(())
}

/// [`start_loaded`]。通過記録を取る実行で読み込めたテストファイルを読み込めなければ、実行を中止する。
fn started_or_abort(shared: &Shared<'_>, number: usize, files: &[usize]) -> Option<Loaded> {
    match start_loaded(shared, number, files)? {
        Ok(loaded) => Some(loaded),
        Err(Unloadable { failure, .. }) => {
            shared.abort(internal(format!(
                "PHP worker {number} could not load a test file that loaded during the baseline run: {}",
                bytes_text(&failure.message)
            )));
            None
        }
    }
}

/// mutant `mutant` を、親 `parent` が持つ mutant のテストについて実行する。`again` なら、タイムアウトになった
/// mutant の最後の実行し直し。2回目に失敗するテストは `events` に送る。続けられなければ、実行を中止して
/// `None`。
/// [`run_mutant`]。その親が mutant のテストを持つなら、実行している間、親がその mutant を実行していることを
/// [`MutateOptions::watch`] に書く。
fn watched_mutant(
    shared: &Shared<'_>,
    parent: &mut Parent<'_>,
    mutant: &Judged,
    recorded: &[Recorded],
    again: bool,
    events: &Sender<Event>,
) -> Option<()> {
    let start = mutant
        .units
        .partition_point(|&u| recorded[u].parent < parent.index);
    let rest = &mutant.units[start..];
    let end = rest.partition_point(|&u| recorded[u].parent == parent.index);
    if end == 0 || mutant.decided() {
        return Some(());
    }
    let watch = shared.options.watch.as_ref();
    if let Some(watch) = watch {
        watch.start(parent.number(), Doing::Mutant(mutant.chosen));
    }
    let ran = run_mutant(
        shared,
        parent,
        mutant,
        recorded,
        &rest[..end],
        again,
        events,
    );
    if let Some(watch) = watch {
        watch.stop(parent.number());
    }
    ran
}

fn run_mutant(
    shared: &Shared<'_>,
    parent: &mut Parent<'_>,
    mutant: &Judged,
    recorded: &[Recorded],
    assigned: &[usize],
    again: bool,
    events: &Sender<Event>,
) -> Option<()> {
    let timeout = shared.timeout();
    let mut remaining = assigned.to_vec();
    while !remaining.is_empty() {
        if shared.stopping() {
            return None;
        }
        if mutant.decided() {
            break;
        }
        // 2回目に失敗すると分かったテストは、どの mutant でも実行しない
        {
            let repeated = shared
                .repeated
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !repeated.is_empty() {
                remaining.retain(|u| !repeated.contains(u));
            }
        }
        if remaining.is_empty() {
            break;
        }
        // 次の子で実行するテスト: 先頭が `#[Isolated]` のテストなら、そのテスト関数の組(テストを実行していない
        // 親の子で)。そうでなければ、`#[Isolated]` でない全てのテスト(テストを実行した親の子で)
        let first = &recorded[remaining[0]];
        let cold = first.isolated.then_some(first.unit.file);
        let batch: Vec<usize> = remaining
            .iter()
            .copied()
            .filter(|&u| match cold {
                Some(_) => {
                    recorded[u].isolated
                        && recorded[u].unit.file == first.unit.file
                        && recorded[u].unit.test == first.unit.test
                }
                None => !recorded[u].isolated,
            })
            .collect();
        let units: Vec<&Unit> = batch.iter().map(|&u| &recorded[u].unit).collect();
        let limits: Vec<Duration> = batch
            .iter()
            .map(|&u| {
                let limit = limit_of(timeout, &recorded[u]);
                // 最後の実行し直しでは、他の負荷で遅れただけのテストを killed にしないよう、下限を置く
                if again {
                    limit.max(AGAIN_FLOOR).min(timeout)
                } else {
                    limit
                }
            })
            .collect();
        let number = parent.number();
        let child = Child {
            isolated: cold.is_some(),
            record: false,
            watch: Some(mutant),
        };
        let worker = parent.worker(shared, cold)?;
        let ran = fork_tests(shared, worker, &units, mutant.number, &limits, child)?;
        // 他の親で判定が決まったら、子は、実行中のテストの後で終わる
        let (end, executed) = match read_batch(&ran, units.len(), mutant.decided()) {
            Ok(read) => read,
            Err(problem) => {
                shared.abort(internal(format!(
                    "PHP worker {number} child: {problem}. Running test: {}.",
                    units[0].id
                )));
                worker.kill();
                return None;
            }
        };
        // 開いた接続を持つ親は、子が止まったら起動し直す(mutant なしでの実行は、起動し直した親から fork する)
        parent.after_child(shared, cold, &ran.end, recorded, events)?;
        // 他の親で killed が決まった後の結果は使わない。タイムアウトになった後は、子が終わる前に返した失敗を、
        // mutant なしで確かめて killed にできる
        if mutant.killed() {
            break;
        }
        for (i, count) in executed.iter().enumerate() {
            mutant.passed(&recorded[batch[i]].unit.id, *count);
        }
        // `batch` の先頭から `count` 件を、残りから外す。`batch` は `remaining` から順を保って選んだものなので、
        // 先頭から1回なぞるだけで外せる
        let done = |remaining: &mut Vec<usize>, count: usize| {
            let mut finished = batch[..count].iter().peekable();
            remaining.retain(|u| {
                let hit = finished.peek() == Some(&u);
                if hit {
                    finished.next();
                }
                !hit
            });
        };
        match end {
            UnitEnd::Passed => done(&mut remaining, batch.len()),
            UnitEnd::Restart { next } | UnitEnd::Stopped { next } => done(&mut remaining, next),
            UnitEnd::Failed { at } => {
                let unit = batch[at];
                let id = &recorded[unit].unit.id;
                let kind = failure_kind(&ran);
                if kind == FailureKind::Timeout && !again {
                    mutant.time_out();
                    break;
                }
                // 既に2回目に失敗すると分かったテストの失敗は、判定に使わない。mutant なしでの実行の上限は、
                // 最後の実行し直しで上限を超えたテストでは同じ上限、それ以外は設定の上限
                if !shared.is_repeated(unit) {
                    let limit = if kind == FailureKind::Timeout {
                        limits[at]
                    } else {
                        timeout
                    };
                    let worker = parent.worker(shared, cold)?;
                    let plain = Child {
                        watch: None,
                        ..child
                    };
                    let ran =
                        fork_tests(shared, worker, &[&recorded[unit].unit], 0, &[limit], plain)?;
                    parent.after_child(shared, cold, &ran.end, recorded, events)?;
                    let result = first_result(&ran, limit);
                    let passed = result.failures.is_empty();
                    if passed {
                        mutant.kill(id, kind);
                        break;
                    }
                    report_repeated(shared, &recorded[unit], unit, number, &result, events);
                }
                done(&mut remaining, at + 1);
            }
        }
        // タイムアウトになった mutant の、この親の残りのテストは実行しない
        if mutant.decided() {
            break;
        }
    }
    Some(())
}

/// テスト `test`([`Recorded`] の位置は `unit`)を2回目に失敗するテストとして覚え、初めてなら、その出力
/// (mutant なしでの実行の結果 `result` を、親 `number` で実行したもの)を `events` に送る。通過記録を取る
/// 実行で失敗したテストは、何もしない。
fn report_repeated(
    shared: &Shared<'_>,
    test: &Recorded,
    unit: usize,
    number: usize,
    result: &CaseResult,
    events: &Sender<Event>,
) {
    // 通過記録を取る実行で失敗したテストは、その失敗として出力済みで、mutant の実行にも使わない
    if !test.passed || !shared.mark_repeated(unit) {
        return;
    }
    let run_file = &shared.files[test.unit.file];
    let run_test = &run_file.tests[test.unit.test];
    let mut outcome = outcome_of(
        &shared.paths,
        test.unit.id.clone(),
        (run_file, run_test),
        number,
        result,
    );
    outcome.status = Status::FailsWhenRepeated;
    let _ignored = events.send(Event::Repeated(Box::new(outcome), test.isolated));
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
            "{}. Aborted because mutants cannot be evaluated with uninstrumented code.",
            bytes_text(&paths.relative_in(message))
        ),
        Vec::new(),
    )
}

/// 親を起動し、準備ファイルと、テストファイル `files` を順に読み込ませる(テストは実行しない)。テストファイルの
/// 読み込みに失敗したら、その失敗(種別は読み込みの失敗)を返す。続けられなければ実行を中止して `None`。
fn start_loaded(
    shared: &Shared<'_>,
    number: usize,
    files: &[usize],
) -> Option<Result<Loaded, Unloadable>> {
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
    let before = sockets_of(shared, &mut worker)?;
    let init = Command::Init {
        bootstrap: shared.bootstrap.clone(),
        fail_on_warning: config.fail_on_warning,
        fail_fast: false,
        isolated: false,
        coverage: Some(shared.options.process.records),
        operators: false,
        processes: Arc::clone(&shared.worker.processes),
    };
    // 準備ファイルとテストファイルの読み込みにも、それぞれ設定の上限時間を使う(`ptest run` と同じ)
    let timeout = shared.timeout();
    worker.set_deadline(Instant::now().checked_add(timeout));
    match exchange(&mut worker, &init) {
        Ok(Reply::Ready) => {}
        Ok(Reply::CoverageUnavailable { message }) => {
            shared.abort(unavailable_problem(&shared.paths, &message));
            worker.kill();
            return None;
        }
        Ok(Reply::Process(problem)) => {
            shared.abort(crate::share::process_problem(&problem, ""));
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
                "PHP worker exited ({})",
                status.map_or_else(|| "unknown".to_owned(), |s| s.to_string())
            );
            let mut problem = bootstrap_problem(shared, detail.as_bytes(), None);
            problem.output = bytes_text(&output);
            shared.abort(problem);
            return None;
        }
        Err(WorkerError::TimedOut) => {
            let detail = format!(
                "Stopped the PHP worker after exceeding the time limit ({})",
                duration_text(timeout)
            );
            shared.abort(bootstrap_problem(shared, detail.as_bytes(), None));
            return None;
        }
        Ok(reply) => {
            shared.abort(internal(format!(
                "Unexpected reply from PHP worker {number} ({reply:?})."
            )));
            worker.kill();
            return None;
        }
        Err(error) => {
            shared.abort(worker_problem(number, &error));
            return None;
        }
    }
    for &file in files {
        worker.set_deadline(Instant::now().checked_add(timeout));
        let loaded = exchange(
            &mut worker,
            &Command::Load(shared.files[file].absolute.clone()),
        );
        match loaded {
            Ok(Reply::Loaded) => {}
            Ok(Reply::CoverageUnavailable { message }) => {
                shared.abort(unavailable_problem(&shared.paths, &message));
                worker.kill();
                return None;
            }
            Ok(Reply::Process(problem)) => {
                shared.abort(crate::share::process_problem(&problem, ""));
                worker.kill();
                return None;
            }
            Ok(Reply::LoadFailed { failure, fatal, .. }) => {
                // fatal error のワーカーは、終わるまで(shutdown 関数の間も)通過記録を書く
                if !fatal {
                    worker.kill();
                }
                return Some(Err(Unloadable {
                    failure: load_failure(&shared.paths, failure, fatal),
                    hits: shared.recover_hits(&mut worker)?,
                }));
            }
            Err(WorkerError::Exited { status, .. }) => {
                return Some(Err(Unloadable {
                    failure: simple_failure(
                        FailureKind::Load,
                        format!(
                            "PHP worker exited while loading a test file ({})",
                            status.map_or_else(|| "unknown".to_owned(), |s| s.to_string())
                        ),
                    ),
                    hits: shared.recover_hits(&mut worker)?,
                }));
            }
            Err(WorkerError::TimedOut) => {
                return Some(Err(Unloadable {
                    failure: simple_failure(
                        FailureKind::Load,
                        format!(
                            "Stopped the PHP worker because loading a test file exceeded the time limit ({})",
                            duration_text(timeout)
                        ),
                    ),
                    hits: shared.recover_hits(&mut worker)?,
                }));
            }
            Ok(reply) => {
                shared.abort(internal(format!(
                    "Unexpected reply from PHP worker {number} ({reply:?})."
                )));
                worker.kill();
                return None;
            }
            Err(error) => {
                shared.abort(worker_problem(number, &error));
                return None;
            }
        }
    }
    // 子の上限時間は fork_run が持つ。親への後の指示には上限を残さない
    worker.set_deadline(None);
    // テストを実行していない親は、読み込みの後が、最初の子を fork する直前である
    let connected = connected_now(shared, before, &mut worker)?;
    Some(Ok(Loaded { worker, connected }))
}

/// [`start_loaded`] の親が読み込めなかったテストファイルの、読み込みの失敗。
struct Unloadable {
    failure: Failure,
    /// その親で、準備ファイルとテストファイルの読み込みの間に通った行(拡張が置き場にしたファイルに残ったもの)。
    hits: Vec<u32>,
}

/// テストを実行せずに読み込んだ親。
struct Loaded {
    worker: Worker,
    /// 開いた接続を持つ親か。
    connected: bool,
}

/// 親が今開いているソケットの数(調べられなければ `Some(None)`)。続けられなければ、実行を中止して `None`。
fn sockets_of(shared: &Shared<'_>, worker: &mut Worker) -> Option<Option<i64>> {
    let number = worker.number();
    worker.set_deadline(Instant::now().checked_add(shared.timeout()));
    let answer = exchange(worker, &Command::Sockets);
    worker.set_deadline(None);
    match answer {
        Ok(Reply::Sockets { count }) => Some(count),
        Ok(reply) => {
            shared.abort(internal(format!(
                "Unexpected reply from PHP worker {number} ({reply:?})."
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

/// 最初の子を fork する直前の親が、準備ファイルの読み込みの前(`before`)より多くのソケットを開いているか
/// (開いた接続を持つ親か)。調べられなければ、そのことを1回だけ知らせて、持たない親として扱う。続けられなければ、
/// 実行を中止して `None`。
fn connected_now(shared: &Shared<'_>, before: Option<i64>, worker: &mut Worker) -> Option<bool> {
    let now = sockets_of(shared, worker)?;
    match before.zip(now) {
        Some((before, now)) => Some(now > before),
        None => {
            if !shared.unchecked.swap(true, Ordering::Relaxed) {
                shared.notify(
                    "connection_check_unavailable",
                    "Skipped the check for open connections before fork because /proc/self/fd is unreadable."
                        .to_owned(),
                    Vec::new(),
                );
            }
            Some(false)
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

/// 親1つにつき作業のスレッドを1つ作り、`work(親の番号, その親の作業, 送り先)` を行う(番号は 1 から)。
/// 届いたものは、このスレッドで `report` に渡す。親ごとの結果を返す。
fn in_parents<J: Send, T: Send>(
    shared: &Shared<'_>,
    jobs: impl IntoIterator<Item = J>,
    report: &mut dyn FnMut(Event),
    work: impl Fn(usize, J, &Sender<Event>) -> T + Sync,
) -> Vec<T> {
    let (sender, receiver) = mpsc::channel();
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for (index, job) in jobs.into_iter().enumerate() {
            let sender = sender.clone();
            let work = &work;
            let started = std::thread::Builder::new()
                .spawn_scoped(scope, move || work(index + 1, job, &sender));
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
type CasesLabels = HashMap<(usize, usize), Arc<[Vec<u8>]>>;

/// テストファイル `file` の、親に実行させるテスト(`#[Skip]` のテストは実行しない)。`executions` は、PBT の
/// テストに実行させる試行の並びの長さ(通過記録を取る実行では `None`)。
fn file_job(
    shared: &Shared<'_>,
    file: &RunFile,
    executions: &dyn Fn(&RunTest) -> Option<u64>,
) -> FileJob {
    let requests = shared.requests();
    FileJob {
        file: file.absolute.clone(),
        tests: file
            .tests
            .iter()
            .map(|test| {
                requests.job(
                    test,
                    Mode::Mutate {
                        executions: executions(test),
                    },
                )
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
        executions: None,
    }
}

/// 起動した親が準備ファイルを読み込む前に開いているソケットの数を `before` に入れる(調べられなければ `None`)。
fn count_before(
    worker: &mut Worker,
    timeout: Duration,
    before: &Cell<Option<i64>>,
) -> Result<(), StopReason> {
    worker.set_deadline(Instant::now().checked_add(timeout));
    let answer = exchange(worker, &Command::Sockets);
    worker.set_deadline(None);
    match answer {
        Ok(Reply::Sockets { count }) => {
            before.set(count);
            Ok(())
        }
        Ok(reply) => Err(StopReason::Unexpected(format!("{reply:?}"))),
        Err(error) => Err(StopReason::Worker(error)),
    }
}

/// 親とのやり取りを続けられなくなったときの、実行を中止する問題。
fn stopped_problem(shared: &Shared<'_>, stopped: &Stopped) -> Problem {
    let number = stopped.worker;
    let during = stopped
        .running
        .map(|running| {
            format!(
                " Running test: {}.",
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
        StopReason::Process(problem) => crate::share::process_problem(problem, &during),
        StopReason::Mismatch(message) | StopReason::Unrecoverable(message) => {
            internal(format!("{}.{during}", bytes_text(message)))
        }
        StopReason::Unexpected(reply) => internal(format!(
            "Unexpected reply from PHP worker {number} ({reply}).{during}"
        )),
        StopReason::Requested => internal("Run aborted.".to_owned()),
    };
    problem.output = stopped
        .output
        .as_deref()
        .map(bytes_text)
        .unwrap_or_default();
    problem
}

/// `unit` を実行する子への指示。
fn request_of(shared: &Shared<'_>, unit: &Unit) -> TestRequest {
    let test = &shared.files[unit.file].tests[unit.test];
    shared.requests().request(
        test,
        unit.cases.clone(),
        Mode::Mutate {
            executions: unit.executions,
        },
    )
}

/// 親 `worker` に子を fork させて、mutant `mutant`(0 なら無し)を有効にして `units` を順に実行させる。`limits`
/// はテストごとの上限時間。子の返事が、テストの結果として扱えないものなら、実行を中止する。親が止まったか、
/// fork できなかったら、実行を中止する。続けられなければ `None`。
fn fork_tests(
    shared: &Shared<'_>,
    worker: &mut Worker,
    units: &[&Unit],
    mutant: u64,
    limits: &[Duration],
    kind: Child,
) -> Option<ForkRun> {
    let requests = units.iter().map(|unit| request_of(shared, unit)).collect();
    fork_requests(shared, worker, requests, units, mutant, limits, kind)
}

/// 子の種類。
#[derive(Clone, Copy)]
struct Child<'j> {
    /// `#[Isolated]` のテスト関数の子(テストの境界の回収を省かない)。
    isolated: bool,
    /// 結果に、実行した mutant の演算子を入れる(通過記録を取る実行の `#[Isolated]` のテスト)。
    record: bool,
    /// mutant を有効にした子なら、その mutant。他の親で判定が決まったら、子に終わりを指示する。
    watch: Option<&'j Judged>,
}

/// [`fork_tests`]。子への指示を `requests` で渡す(`units` は、問題の説明に書くテスト)。
fn fork_requests(
    shared: &Shared<'_>,
    worker: &mut Worker,
    requests: Vec<TestRequest>,
    units: &[&Unit],
    mutant: u64,
    limits: &[Duration],
    kind: Child,
) -> Option<ForkRun> {
    let child = ChildRequest {
        requests,
        isolated: kind.isolated,
        record: kind.record,
        limits: limits.iter().map(|&limit| whole_seconds(limit)).collect(),
    };
    let number = worker.number();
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
    let answer = shared.timeout();
    let busy = shared.busy.fetch_add(1, Ordering::Relaxed) + 1;
    shared.peak.fetch_max(busy, Ordering::Relaxed);
    let registered = Cell::new(None);
    let connected = |stream: &std::net::TcpStream| {
        if let Some(judged) = kind.watch {
            registered.set(judged.register(stream));
        }
    };
    let forked = worker.fork_run(&shared.listener, mutant, &child, limits, answer, &connected);
    if let (Some(judged), Some(id)) = (kind.watch, registered.get()) {
        judged.unregister(id);
    }
    shared.busy.fetch_sub(1, Ordering::Relaxed);
    match forked {
        Ok(ran) => {
            if let Some(problem) = process_in_child(&ran, mutant) {
                shared.abort(crate::share::process_problem(
                    problem,
                    &format!(" Running test: {}.", running(&ran)),
                ));
                worker.kill();
                return None;
            }
            if let Some(message) = unavailable_in_child(shared, &ran) {
                shared.abort(unavailable_problem(&shared.paths, &message));
                worker.kill();
                return None;
            }
            let during = running(&ran);
            if let Some(problem) = mismatch_problem(&during, &ran)
                .or_else(|| switching_problem(shared, &during, mutant, &ran))
            {
                shared.abort(problem);
                worker.kill();
                return None;
            }
            Some(ran)
        }
        Err(error) => {
            if !shared.stopping() {
                shared.abort(fork_problem(number, &error));
            }
            worker.kill();
            None
        }
    }
}

/// 子が知らせた、別のプロセスの記録の問題のうち、`ptest mutate` を止めるもの。食い違いはいつも止める。記録が
/// 返ってこないことは、mutant が無効な子(通過記録を取る実行と、mutant なしでの実行)でだけ止める。mutant を
/// 有効にした子では、子がそのテストを異常終了の失敗にしているので、mutant なしで確かめる。
fn process_in_child(ran: &ForkRun, mutant: u64) -> Option<&ProcessProblem> {
    ran.replies.iter().find_map(|reply| match reply {
        Reply::Process(ProcessProblem::Missing { .. }) if mutant > 0 => None,
        Reply::Process(problem) => Some(problem),
        _ => None,
    })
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
        "{}. Running test: {during}.",
        bytes_text(message)
    )))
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
        "The extension stopped PHP because it could not find the operator in the child running mutant {id} (ptest bug): {}. Running test: {during}.",
        bytes_text(message)
    )))
}

/// mutant を有効にしたテスト1件の上限時間。
/// 別のプロセスに掛ける実行時間の上限(秒)。秒に切り上げ、1 秒より短くしない。
fn whole_seconds(limit: Duration) -> u64 {
    let seconds = limit.as_secs() + u64::from(limit.subsec_nanos() > 0);
    seconds.max(1)
}

fn limit_of(timeout: Duration, test: &Recorded) -> Duration {
    // 別のプロセスの記録が返ってこないとき、ワーカーは待ってから異常終了の失敗にする。待つ間にタイムアウトに
    // すると、mutant がそのプロセスを止めたことを、mutant なしで確かめられない
    let wait = if test.issued {
        crate::share::RECORD_WAIT
    } else {
        Duration::ZERO
    };
    timeout.min(test.elapsed * TIMEOUT_FACTOR + TIMEOUT_EXTRA + wait)
}

fn internal(message: String) -> Problem {
    Problem::new(ProblemKind::Internal, message, Vec::new())
}

fn thread_problem(error: &std::io::Error) -> Problem {
    internal(format!(
        "Cannot create a test thread ({error}). Check memory and process limits (e.g. ulimit)."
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
            "Failed to load bootstrap file {}: {}",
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
                "Check the php setting in ptest.toml."
            };
            internal(format!("Cannot start PHP worker ({error}). {hint}"))
        }
        WorkerError::Thread(error) => thread_problem(error),
        other => internal(format!(
            "Lost communication with PHP worker {number} ({other:?})."
        )),
    }
}

fn fork_problem(number: usize, error: &ForkError) -> Problem {
    match error {
        ForkError::ForkFailed(errno) => internal(format!(
            "PHP worker {number} could not fork a test child process ({}). {RESOURCE_LIMIT_HINT}",
            std::io::Error::from_raw_os_error(i32::try_from(*errno).unwrap_or(0))
        )),
        ForkError::WaitFailed(errno) => internal(format!(
            "PHP worker {number} could not reap the test child process ({}). {RESOURCE_LIMIT_HINT}",
            std::io::Error::from_raw_os_error(i32::try_from(*errno).unwrap_or(0))
        )),
        ForkError::Unexpected(reply) => internal(format!(
            "Unexpected reply from PHP worker {number} ({reply:?})."
        )),
        ForkError::Listener(error) => internal(format!(
            "PHP worker {number} could not listen for a test child connection ({error})."
        )),
        ForkError::Worker(error) => internal(format!(
            "PHP worker {number} exited during mutation testing ({error:?})."
        )),
    }
}
