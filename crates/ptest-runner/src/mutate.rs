//! `ptest mutate` の実行: 通過記録を取る実行、mutant の実行、タイムアウトになった mutant の実行し直し。
//!
//! 親(php ワーカー)は、`ptest run` と同じ数だけ起動し、テストファイルをパスの順に1つずつ順番に配る。親は、
//! 配られたテストを自分で1回実行して、テストごとの通過記録、実行した mutant の演算子、時間を取る(通過記録を
//! 取る実行)。途中で作り直した親は、全ての親がこれを終えた後に起動し直して、配られたテストを実行し終えた状態に
//! する。mutant を有効にしたテストは、全て、その親から fork した子で実行する([`Worker::fork_run`])。
//! `#[Isolated]` のテストだけは、テストを実行していない親(テストファイルごと)から fork した子で実行する。
//! 親1つを(そのファイルのテストを実行していない親と一緒に)、作業のスレッド1つが持つ。

use std::cell::{Cell, RefCell};
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap, HashSet};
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
use crate::pool::{
    self, FileJob, JobTest, ParentHooks, PoolConfig, Replacement, StopReason, Stopped,
};
use crate::protocol::{
    CaseResult, CasesRequest, ChildRequest, Command, Failure, FailureKind, Reply, TestRequest,
};
use crate::run::{Status, TestOutcome, outcome_of};
use crate::watching::{Doing, Watching};
use crate::wire::{Value, write_message};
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
    /// 対象の mutant。
    pub chosen: &'a [Chosen],
    /// 親ごとに、実行しているテストか mutant を書く場所(実行中の表示のため)。`Some` なら、状態が決まった
    /// mutant を [`MutateReporter::decided`] でも知らせる。
    pub watch: Option<Arc<Watching>>,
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
    /// 本体が測ったテストの時間([`pool::Event::Result`] の `elapsed`)。
    elapsed: Duration,
    /// 実行した mutant の演算子の番号(昇順)。結果が届かなかったか、記録が無ければ `None`。
    operators: Option<Vec<u64>>,
}

/// 出力の `tests` に入れるテストの ID の数の上限。
pub const TESTS_SHOWN: usize = 10;

#[derive(Default)]
struct LineTests {
    first: Vec<usize>,
    total: usize,
    passing: bool,
}

impl LineTests {
    fn add(&mut self, index: usize, passed: bool) {
        self.total += 1;
        self.passing |= passed;
        if self.first.len() < TESTS_SHOWN {
            self.first.push(index);
        }
    }

    fn names(&self, recorded: &[Recorded]) -> Vec<String> {
        self.first
            .iter()
            .map(|&i| recorded[i].unit.id.clone())
            .collect()
    }
}

struct Candidates {
    lines: HashMap<u32, LineTests>,
    operators: HashMap<u64, (u32, Vec<usize>)>,
}

// --id や --since で対象が少ないときは、長い通過記録を全て引くより、対象を二分探索する方が少ない。
fn for_selected<K: Ord + std::hash::Hash, V>(
    selected: &mut HashMap<K, V>,
    sorted: &[K],
    mut visit: impl FnMut(&mut V),
) {
    if selected.capacity() < sorted.len() / 4 {
        for (key, value) in selected {
            if sorted.binary_search(key).is_ok() {
                visit(value);
            }
        }
    } else {
        for key in sorted {
            if let Some(value) = selected.get_mut(key) {
                visit(value);
            }
        }
    }
}

impl Candidates {
    // 行を通ったテストは表示用、成功して演算子も実行したテストは判定用。
    // どちらも選択した mutant に限り、逆引きに移したテストから通過記録を解放する。
    fn collect(options: &MutateOptions<'_>, recorded: &mut [Recorded]) -> Result<Self, Problem> {
        let mut lines = HashMap::<u32, LineTests>::new();
        let mut operators = HashMap::new();
        for chosen in options.chosen {
            let target = &options.plan.targets[chosen.target];
            if let Some((mutations, _)) = &target.mutations {
                let key = target.keys.base() + mutations.mutants[chosen.mutant].line;
                lines.entry(key).or_default();
                operators.insert(chosen.number, (key, Vec::new()));
            }
        }
        for (index, test) in recorded.iter_mut().enumerate() {
            let ran = test.operators.take();
            let Some(hits) = test.hits.take() else {
                continue;
            };
            let mut covered = false;
            for_selected(&mut lines, &hits, |line| {
                line.add(index, test.passed);
                covered = true;
            });
            if !test.passed || !covered {
                continue;
            }
            let ran = ran.ok_or_else(|| internal(format!(
                "通過記録を取る実行で成功したテスト {} の結果に、実行した mutant の演算子の記録がありません(ptest の不具合です)。",
                test.unit.id
            )))?;
            for_selected(&mut operators, &ran, |(key, units)| {
                if hits.binary_search(key).is_ok() {
                    units.push(index);
                }
            });
        }
        Ok(Self { lines, operators })
    }
}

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
                    "php ワーカー {} の読み込み中の通過記録を復元できません({error})。",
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
        unchecked: AtomicBool::new(false),
        notices: Mutex::new(Vec::new()),
        repeated: Mutex::new(HashSet::new()),
        busy: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
    };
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

    // 通過記録を取る実行: 親が、配られたテストファイルのテストを自分で1回実行する。全ての親がこれを終えて
    // から、mutant を実行する
    let finished = in_parents(&shared, &dealt, &mut report, |number, files, events| {
        record_parent(&shared, number, files, events)
    });
    let mut recorded: Vec<Recorded> = Vec::new();
    let mut load_hits: HashSet<u32> = HashSet::new();
    let mut parents: Vec<Mutex<Kept>> = Vec::new();
    // 親ごとの、通過記録を取る実行を終えた親と、それが準備ファイルの前に開いていたソケットの数
    let mut finished_workers: Vec<(Option<Worker>, Option<i64>)> = Vec::new();
    for parent in finished {
        let (kept, worker) = match parent {
            Some(parent) => {
                recorded.extend(parent.tests);
                load_hits.extend(parent.load_hits);
                (
                    Kept {
                        worker: None,
                        cold: parent.cold,
                        restart: parent.restart,
                    },
                    (parent.worker, parent.before),
                )
            }
            None => (Kept::default(), (None, None)),
        };
        parents.push(Mutex::new(kept));
        finished_workers.push(worker);
    }
    finish_phase(&shared, &mut report)?;
    // 結果の順を、並列の数と順番によらないものにする
    recorded.sort_by(|a, b| a.unit.id.as_bytes().cmp(b.unit.id.as_bytes()));
    let ids: HashMap<String, usize> = recorded
        .iter()
        .enumerate()
        .map(|(index, r)| (r.unit.id.clone(), index))
        .collect();

    // 通過記録を取る実行の途中でワーカーを取り替えた親([`record_parent`] が親を返さない)は、配られた全ての
    // テストを実行し終えた状態にするため、起動し直す。全ての親がこれを終えてから、mutant を実行する
    let mut restarting = Vec::new();
    for (index, slot) in parents.iter_mut().enumerate() {
        let kept = slot.get_mut().unwrap_or_else(PoisonError::into_inner);
        let (worker, before) = &mut finished_workers[index];
        if worker.is_none() {
            restarting.push(index);
        } else if let Some(mut worker) = worker.take() {
            // 通過記録を取る実行を終えた親は、ここが最初の子を fork する直前である
            let Some(connected) = connected_now(&shared, *before, &mut worker) else {
                finish_phase(&shared, &mut report)?;
                return Err(internal(
                    "php ワーカーとのやり取りを続けられませんでした。".to_owned(),
                ));
            };
            kept.worker = Some(Loaded { worker, connected });
        }
    }
    if !restarting.is_empty() {
        in_parents(&shared, &dealt, &mut report, |number, _, events| {
            let index = number - 1;
            if !restarting.contains(&index) {
                return Some(());
            }
            let mut kept = parents[index]
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            kept.worker = restart_warm(
                &shared,
                number,
                &mut kept.restart,
                (&recorded, &ids),
                events,
            );
            Some(())
        });
    }
    finish_phase(&shared, &mut report)?;

    // テストで判定しない mutant の状態を決め、判定が要るものを集める
    let mut judged: Vec<Judged> = Vec::new();
    let mut candidates = Candidates::collect(options, &mut recorded)?;
    for (index, chosen) in options.chosen.iter().enumerate() {
        let Some((key, mut units)) = candidates.operators.remove(&chosen.number) else {
            continue;
        };
        let line = &candidates.lines[&key];
        let also_in_load = load_hits.contains(&key);
        let status = if line.passing {
            units.is_empty().then_some(MutantStatus::Survived)
        } else if line.total != 0 {
            Some(MutantStatus::ExcludedTests)
        } else if also_in_load {
            Some(MutantStatus::LoadOnly)
        } else {
            Some(MutantStatus::NoTests)
        };
        match status {
            Some(status) => {
                if options.watch.is_some() {
                    report(Event::Decided(index, status));
                }
                report(Event::Mutant(MutantOutcome {
                    chosen: index,
                    status,
                    tests: line.names(&recorded),
                    tests_total: line.total,
                    also_in_load: status != MutantStatus::NoTests && also_in_load,
                    killed_by: None,
                    unexecuted: status == MutantStatus::Survived,
                    not_reaching: Vec::new(),
                }));
            }
            None => {
                // 子の中での順番は、親がテストを実行した順
                units.sort_unstable_by_key(|&u| (recorded[u].parent, recorded[u].order));
                judged.push(Judged {
                    chosen: index,
                    number: chosen.number,
                    key,
                    also_in_load,
                    units,
                    state: Mutex::new(Judging::default()),
                    running: Mutex::new(Vec::new()),
                    next: AtomicUsize::new(0),
                    left: AtomicUsize::new(dealt.len()),
                });
            }
        }
    }

    drop(candidates.operators);
    // mutant の実行: 親ごとの作業のスレッドが、判定が要る mutant を順に見て、自分の親が mutant のテストを
    // 持つものについて、その親から子を fork する
    let finished = in_parents(&shared, &dealt, &mut report, |number, _, events| {
        let index = number - 1;
        let mut kept = std::mem::take(
            &mut *parents[index]
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let mut parent = Parent {
            index,
            worker: &mut kept.worker,
            cold: &mut kept.cold,
            restart: &mut kept.restart,
            ids: &ids,
        };
        for mutant in &judged {
            if shared.stopping() {
                break;
            }
            if watched_mutant(&shared, &mut parent, mutant, &recorded, false, events).is_none() {
                break;
            }
            // 全ての親が終えた mutant は、タイムアウトで実行し直すもの以外、状態が決まった
            if shared.options.watch.is_some()
                && mutant.left.fetch_sub(1, Ordering::Relaxed) == 1
                && let Some(status) = mutant.settled()
            {
                let _ignored = events.send(Event::Decided(mutant.chosen, status));
            }
        }
        *parents[index]
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = kept;
        Some(())
    });
    drop(finished);
    finish_phase(&shared, &mut report)?;

    // タイムアウトになった mutant を、他の mutant が全て終わった後に1件ずつ順に、最初から実行し直す。
    // mutant 1件の中でも、親ごとに順に実行する
    let mut parents: Vec<Kept> = parents
        .into_iter()
        .map(|slot| slot.into_inner().unwrap_or_else(PoisonError::into_inner))
        .collect();
    for mutant in &judged {
        if !mutant.timed_out() {
            continue;
        }
        mutant.again();
        let (sender, receiver) = mpsc::channel();
        for (index, kept) in parents.iter_mut().enumerate() {
            let mut parent = Parent {
                index,
                worker: &mut kept.worker,
                cold: &mut kept.cold,
                restart: &mut kept.restart,
                ids: &ids,
            };
            let ran = watched_mutant(&shared, &mut parent, mutant, &recorded, true, &sender);
            for event in receiver.try_iter() {
                report(event);
            }
            if ran.is_none() || shared.stopping() || mutant.decided() {
                break;
            }
        }
        if options.watch.is_some() && !shared.stopping() {
            report(Event::Decided(
                mutant.chosen,
                if mutant.killed() {
                    MutantStatus::Killed
                } else {
                    MutantStatus::Survived
                },
            ));
        }
        finish_phase(&shared, &mut report)?;
    }
    for kept in parents {
        for loaded in kept.worker.into_iter().chain(kept.cold.into_values()) {
            let _ignored = loaded.worker.quit_unless(&|| shared.stopping());
        }
    }

    for mutant in judged {
        let state = mutant
            .state
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        let (status, killed_by) = match state.verdict {
            Verdict::Killed(id, kind) => (MutantStatus::Killed, Some((id, kind))),
            Verdict::Pending | Verdict::TimedOut => (MutantStatus::Survived, None),
        };
        let survived = status == MutantStatus::Survived;
        report(Event::Mutant(MutantOutcome {
            chosen: mutant.chosen,
            status,
            tests: candidates.lines[&mutant.key].names(&recorded),
            tests_total: candidates.lines[&mutant.key].total,
            also_in_load: mutant.also_in_load,
            killed_by,
            unexecuted: survived && !state.usable,
            not_reaching: if survived {
                state.not_reaching.into_iter().collect()
            } else {
                Vec::new()
            },
        }));
    }
    Ok(MutateSummary {
        tests_failed,
        workers: shared.peak.load(Ordering::Relaxed),
    })
}

/// 判定が要る mutant 1件。
struct Judged {
    chosen: usize,
    number: u64,
    key: u32,
    also_in_load: bool,
    /// mutant のテスト([`Recorded`] の位置)。親ごとに、親が実行した順。
    units: Vec<usize>,
    state: Mutex<Judging>,
    /// この mutant を有効にして実行中の子への接続(子に終わりを指示するため)。
    running: Mutex<Vec<RunningChild>>,
    /// 次に登録する子の番号。
    next: AtomicUsize,
    /// この mutant をまだ見終えていない親の数(実行中の表示のため)。
    left: AtomicUsize,
}

/// mutant を有効にして実行中の子1つ。
struct RunningChild {
    id: usize,
    stream: std::net::TcpStream,
    /// 終わりを指示したか。
    told: bool,
}

/// mutant 1件の判定の途中の状態。
#[derive(Debug, Default)]
struct Judging {
    verdict: Verdict,
    /// 判定に使えるテストの結果(子の中で成功したテスト)があったか。
    usable: bool,
    /// 子の中で成功し、mutant の演算子を1回も実行しなかったテストの ID。
    not_reaching: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Verdict {
    /// まだ失敗したテストが無い。
    #[default]
    Pending,
    /// 失敗したテストの ID と、失敗の種別。
    Killed(String, &'static str),
    /// タイムアウトになったので、最後に実行し直す。
    TimedOut,
}

impl Judged {
    fn state(&self) -> std::sync::MutexGuard<'_, Judging> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 残りのテストを実行しなくてよいか(killed か、実行し直すことが決まった)。
    fn decided(&self) -> bool {
        self.state().verdict != Verdict::Pending
    }

    fn timed_out(&self) -> bool {
        self.state().verdict == Verdict::TimedOut
    }

    /// 実行し直す前に、並列の実行での結果を捨てる。
    fn again(&self) {
        *self.state() = Judging::default();
    }

    /// テスト `id` が子の中で成功した。`executed` は、そのテストの間に mutant の演算子が実行された回数。
    fn passed(&self, id: &str, executed: Option<u64>) {
        let mut state = self.state();
        state.usable = true;
        if executed == Some(0) {
            state.not_reaching.insert(id.to_owned());
        }
    }

    /// テスト `id` の、mutant を有効にした子の中での失敗(種別 `kind`)で killed にする。他の親で killed が
    /// 決まった後なら何もしない。タイムアウトになった後なら、killed にする(その時に実行中だった子で決まった)。
    /// 実行中の他の子には、終わりを指示する。
    fn kill(&self, id: &str, kind: FailureKind) {
        {
            let mut state = self.state();
            if matches!(state.verdict, Verdict::Killed(..)) {
                return;
            }
            state.verdict = Verdict::Killed(id.to_owned(), kind.as_str());
        }
        self.tell_running();
    }

    /// タイムアウトになったので、最後に実行し直すことにする。他の親で決まった後なら何もしない。実行中の他の子
    /// には、終わりを指示する。
    fn time_out(&self) {
        {
            let mut state = self.state();
            if state.verdict != Verdict::Pending {
                return;
            }
            state.verdict = Verdict::TimedOut;
        }
        self.tell_running();
    }

    fn killed(&self) -> bool {
        matches!(self.state().verdict, Verdict::Killed(..))
    }

    /// 全ての親が見終えた後の状態。タイムアウトで実行し直すなら `None`。
    fn settled(&self) -> Option<MutantStatus> {
        match self.state().verdict {
            Verdict::Killed(..) => Some(MutantStatus::Killed),
            Verdict::Pending => Some(MutantStatus::Survived),
            Verdict::TimedOut => None,
        }
    }

    /// 実行中の子に、実行中のテスト1件の後で終わるよう指示する(子は、結果を返すたびに確かめる)。
    fn tell_running(&self) {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        for child in running.iter_mut().filter(|child| !child.told) {
            child.told = true;
            let stop = Value::map(vec![("type", Value::str("stop"))]);
            // 書けないのは、子が終わって接続が閉じたとき
            let _ignored = write_message(&mut child.stream, &stop);
        }
    }

    /// 接続した子 `stream` を、実行中の子として覚え、その番号を返す。判定が既に決まっていれば、終わりを指示する。
    fn register(&self, stream: &std::net::TcpStream) -> Option<usize> {
        let stream = stream.try_clone().ok()?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(RunningChild {
                id,
                stream,
                told: false,
            });
        if self.decided() {
            self.tell_running();
        }
        Some(id)
    }

    /// 終わった子 `id` を外す。
    fn unregister(&self, id: usize) {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = running.iter().position(|child| child.id == id) {
            running.swap_remove(at);
        }
    }
}

/// 通過記録を取る実行の後も持っておく、親1つ分の php ワーカー。
#[derive(Default)]
struct Kept {
    /// テストを実行した親。
    worker: Option<Loaded>,
    /// テストを実行していない親(テストファイルごと)。
    cold: HashMap<usize, Loaded>,
    /// テストを実行した親を起動し直すときに、読み込むものと実行しないもの。
    restart: Restart,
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
                        "php ワーカー {number} がありません(ptest の不具合です)。"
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
                "通過記録を取る実行で読み込めたテストファイルを、起動した php ワーカー {number} が読み込めませんでした: {}",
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
        let (end, executed) = match read_unit(&ran, units.len(), mutant.decided()) {
            Ok(read) => read,
            Err(problem) => {
                shared.abort(internal(format!(
                    "php ワーカー {number} の子が、{problem}。実行中のテスト: {}。",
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
            "{}。計装されないままのコードでは mutant を判定できないので、実行を中止しました。",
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
                            "テストファイルの読み込み中に、php ワーカーが終わりました({})",
                            status.map_or_else(|| "不明".to_owned(), |s| s.to_string())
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
                            "テストファイルの読み込みが、上限時間({})を超えたので、php ワーカーを止めました",
                            duration_text(timeout)
                        ),
                    ),
                    hits: shared.recover_hits(&mut worker)?,
                }));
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
                    "開いた接続を調べられない環境なので(/proc/self/fd を読めない)、fork の前に開いたままの接続を調べずに実行しました。"
                        .to_owned(),
                    Vec::new(),
                );
            }
            Some(false)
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
type CasesLabels = HashMap<(usize, usize), Arc<[Vec<u8>]>>;

/// 親1つの、通過記録を取る実行の結果。
struct RecordedParent {
    tests: Vec<Recorded>,
    /// 親が、準備ファイルとテストファイルの読み込みの間に通った行。
    load_hits: Vec<u32>,
    /// 配られた全てのテストを実行し終えた親。途中でワーカーを取り替えたなら `None`(起動し直す)。
    worker: Option<Worker>,
    /// 親を起動し直すときに、読み込むものと実行しないもの。
    restart: Restart,
    /// `#[Isolated]` のテストのあるテストファイルごとの、テストを実行していない親。
    cold: HashMap<usize, Loaded>,
    /// `worker` が準備ファイルを読み込む前に開いていたソケットの数(調べられなければ `None`)。
    before: Option<i64>,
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
        timeout: shared.timeout(),
        fail_fast: false,
        files_done: false,
        watch: shared.options.watch.clone(),
    };
    let jobs = files
        .iter()
        .map(|&file| (file, file_job(&shared.files[file])))
        .collect();
    let recorder = Recorder {
        shared,
        number,
        before: Cell::new(None),
        causes: RefCell::new(Vec::new()),
        loaded: RefCell::new(HashSet::new()),
        load_hits: RefCell::new(Vec::new()),
        cold: RefCell::new(HashMap::new()),
    };
    let tests = RefCell::new(Vec::new());
    let labels: RefCell<CasesLabels> = RefCell::new(HashMap::new());
    let on_event = |event: pool::Event| match event {
        pool::Event::Cases {
            file,
            test,
            labels: found,
        } => {
            labels.borrow_mut().insert((file, test), found.into());
        }
        pool::Event::Result {
            worker,
            file,
            test,
            mut result,
            elapsed,
        } => {
            let unit = recorded_unit(shared, file, test, result.case, &labels.borrow());
            let passed = result.failures.is_empty();
            // タイムアウトか異常終了になったテストの通過記録は使わない
            let broken = result
                .failures
                .iter()
                .any(|f| matches!(f.kind, FailureKind::Timeout | FailureKind::Crash));
            let hits = (!broken).then(|| {
                let mut hits = std::mem::take(&mut result.hits);
                hits.sort_unstable();
                hits.dedup();
                hits
            });
            let operators = result.operators.take().map(|mut operators| {
                operators.sort_unstable();
                operators.dedup();
                operators
            });
            if !passed {
                send_failed(shared, events, &unit, worker, &result);
            }
            let mut tests = tests.borrow_mut();
            let order = tests.len();
            tests.push(Recorded {
                isolated: shared.files[file].tests[test].isolated.is_some(),
                unit,
                parent: number - 1,
                order,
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
        jobs,
        &recorder,
        &shared.stop,
        &on_event,
    );
    let mut worker = match served {
        Ok(worker) => worker,
        Err(stopped) => {
            shared.abort(stopped_problem(shared, &stopped));
            return None;
        }
    };
    let mut restart = Restart {
        files: files.to_vec(),
        ..Restart::default()
    };
    // 途中でワーカーを取り替えた親は、原因を問わず、前のテストを実行していないので起動し直す。原因のテストは
    // 実行しない。読み込みの失敗が原因のファイルは、1回も読み込めなかったものだけを読み込まない(読み込めて
    // テストを実行したファイルは、そのテストの状態を残すために読み込む)
    let causes = recorder.causes.into_inner();
    if !causes.is_empty() {
        let loaded = recorder.loaded.borrow();
        exclude_causes(
            shared,
            &causes,
            &labels.borrow(),
            |file| !loaded.contains(&file),
            &mut restart,
        );
        if let Some(mut worker) = worker.take() {
            worker.kill();
        }
    }
    Some(RecordedParent {
        tests: tests.into_inner(),
        load_hits: recorder.load_hits.into_inner(),
        worker,
        restart,
        cold: recorder.cold.into_inner(),
        before: recorder.before.get(),
    })
}

/// 親のワーカーを取り替えた原因 `causes` を、起動し直すときに除くものとして `restart` に足す: 原因のテストは
/// 実行せず、読み込めなかったファイルのうち `left_out` が true のものは読み込まない。`labels` は、その実行で
/// 分かった `#[CasesFrom]` の組。新しく除いたものがあれば true。
fn exclude_causes(
    shared: &Shared<'_>,
    causes: &[Replacement],
    labels: &CasesLabels,
    left_out: impl Fn(usize) -> bool,
    restart: &mut Restart,
) -> bool {
    let mut more = false;
    for cause in causes {
        match cause {
            Replacement::Test {
                file, test, case, ..
            } => {
                let unit = recorded_unit(shared, *file, *test, *case, labels);
                more |= restart.excluded.insert(unit.id);
            }
            Replacement::Load { file, .. } if left_out(*file) => {
                more |= restart.unloaded.insert(*file);
            }
            Replacement::Load { .. } => {}
            Replacement::Unknown => {}
        }
    }
    more
}

/// 親を起動し直すときに、読み込むものと実行しないもの。
#[derive(Debug, Default)]
struct Restart {
    /// 配られたテストファイル(配った順)。
    files: Vec<usize>,
    /// 読み込まないテストファイル(通過記録を取る実行で1回も読み込めなかったものと、起動し直しで読み込みに
    /// 失敗したもの)。
    unloaded: HashSet<usize>,
    /// 実行しないテストの ID(親を止めたテストと、起動し直しで2回目に失敗するテストになったもの)。
    excluded: HashSet<String>,
}

/// 番号 `number` の親を起動し直す: 配られたテストファイルを最初から順に読み込み、そのテストを、`restart` が
/// 除くもの以外、mutant を全て無効にして1回実行する(この実行の記録と結果は使わない)。途中でワーカーを取り替え
/// たら、その原因のテスト(読み込みの失敗では、そのファイルの全てのテスト)のうち、通過記録を取る実行で成功した
/// ものを、2回目に失敗するテストとして `events` に送り、除いて、もう一度起動し直す。原因のテストが無い取り替えでは、除かずにもう一度起動し直し、
/// 次の起動し直しでも起きたら、実行を中止する。`ids` は、テストの ID から [`Recorded`] の位置。続けられなければ、
/// 実行を中止して `None`。
fn restart_warm(
    shared: &Shared<'_>,
    number: usize,
    restart: &mut Restart,
    (recorded, ids): (&[Recorded], &HashMap<String, usize>),
    events: &Sender<Event>,
) -> Option<Loaded> {
    let config = shared.options.config;
    let pool_config = PoolConfig {
        worker: shared.worker.clone(),
        bootstrap: shared.bootstrap.clone(),
        fail_on_warning: config.fail_on_warning,
        workers: shared.options.workers,
        spin: config.spin,
        // 起動し直した親のテストの上限は、通過記録を取る実行と同じく、設定の上限
        timeout: shared.timeout(),
        fail_fast: false,
        files_done: false,
        watch: None,
    };
    // 前の起動し直しで、原因のテストが無い取り替えが起きたか
    let mut causeless = false;
    loop {
        let jobs = restart
            .files
            .iter()
            .filter(|file| !restart.unloaded.contains(file))
            .map(|&file| (file, restart_job(shared, file, &restart.excluded)))
            .collect();
        let labels: RefCell<CasesLabels> = RefCell::new(HashMap::new());
        let hooks = Restarter {
            shared,
            before: Cell::new(None),
            causes: RefCell::new(Vec::new()),
        };
        let on_event = |event: pool::Event| {
            if let pool::Event::Cases {
                file,
                test,
                labels: found,
            } = event
            {
                labels.borrow_mut().insert((file, test), found.into());
            }
        };
        let served =
            pool::serve_parent(&pool_config, number, jobs, &hooks, &shared.stop, &on_event);
        let worker = match served {
            Ok(worker) => worker,
            Err(stopped) => {
                shared.abort(stopped_problem(shared, &stopped));
                return None;
            }
        };
        if shared.stopping() {
            return None;
        }
        let causes = hooks.causes.into_inner();
        if causes.is_empty() {
            let Some(mut worker) = worker else {
                shared.abort(internal(format!(
                    "php ワーカー {number} を起動し直せませんでした(ptest の不具合です)。"
                )));
                return None;
            };
            // 起動し直した親は、その親自身の、準備ファイルの読み込みの前と最初の子を fork する直前とで比べる
            let connected = connected_now(shared, hooks.before.get(), &mut worker)?;
            return Some(Loaded { worker, connected });
        }
        if let Some(mut worker) = worker {
            worker.kill();
        }
        // 起動し直しで読み込めなかったファイルは、そのテストを全て2回目に失敗するテストにするので、もう読み込まない
        let excluded_more = exclude_causes(shared, &causes, &labels.borrow(), |_| true, restart);
        let mut tested = false;
        for cause in &causes {
            match cause {
                Replacement::Test {
                    file,
                    test,
                    case,
                    result,
                } => {
                    tested = true;
                    let unit = recorded_unit(shared, *file, *test, *case, &labels.borrow());
                    if let Some(&index) = ids.get(&unit.id) {
                        report_repeated(shared, &recorded[index], index, number, result, events);
                    } else {
                        // 組の一覧が届く前か、関数の呼び直しの途中で親を止めた `#[CasesFrom]` のテストは、通過
                        // 記録を取る実行で記録した、そのテスト関数の全ての組を、2回目に失敗するテストにする
                        report_each(shared, recorded, number, result, events, |unit| {
                            unit.file == *file && unit.test == *test
                        });
                    }
                }
                // 読み込めなかったファイルの全てのテスト(`#[Isolated]` のテストを含む)
                Replacement::Load { file, failure } => {
                    tested = true;
                    let result = failed_result(failure.clone(), Vec::new(), Duration::ZERO);
                    report_each(shared, recorded, number, &result, events, |unit| {
                        unit.file == *file
                    });
                }
                Replacement::Unknown => {}
            }
        }
        let unknown = causes
            .iter()
            .any(|cause| matches!(cause, Replacement::Unknown));
        if (tested && !excluded_more) || (unknown && causeless) {
            shared.abort(internal(format!(
                "php ワーカー {number} を起動し直すたびに、同じところで止まりました(ptest の不具合です)。"
            )));
            return None;
        }
        causeless = unknown;
    }
}

/// 通過記録を取る実行で記録したテストのうち、`matches` が true のものを全て、2回目に失敗するテストにする
/// (失敗の内容は `result`)。
fn report_each(
    shared: &Shared<'_>,
    recorded: &[Recorded],
    number: usize,
    result: &CaseResult,
    events: &Sender<Event>,
    matches: impl Fn(&Unit) -> bool,
) {
    for (index, test) in recorded.iter().enumerate() {
        if matches(&test.unit) {
            report_repeated(shared, test, index, number, result, events);
        }
    }
}

/// 起動し直した親に実行させる、テストファイル `file` のテスト: `#[Skip]` と `#[Isolated]` のテストと、ID が
/// `excluded` にあるテスト(組のあるテストでは、その組。`#[CasesFrom]` のテストでは、どれかの組があれば
/// テスト関数ごと)は実行しない。
fn restart_job(shared: &Shared<'_>, file: usize, excluded: &HashSet<String>) -> FileJob {
    let mut job = file_job(&shared.files[file]);
    for (index, entry) in job.tests.iter_mut().enumerate() {
        let test = &shared.files[file].tests[index];
        let keep = match entry {
            JobTest::Skip | JobTest::Isolated(_) => false,
            JobTest::Run(request) => match &mut request.cases {
                CasesRequest::Listed { labels, selected } => {
                    selected.retain(|&case| {
                        let id = format!(
                            "{}[{}]",
                            test.id,
                            labels.get(case).map_or("", String::as_str)
                        );
                        !excluded.contains(&id)
                    });
                    !selected.is_empty()
                }
                CasesRequest::From(_) => {
                    let prefix = format!("{}[", test.id);
                    !excluded
                        .iter()
                        .any(|id| *id == test.id || id.starts_with(&prefix))
                }
                _ => !excluded.contains(&test.id),
            },
        };
        if !keep {
            *entry = JobTest::Skip;
        }
    }
    job
}

/// 起動し直す親に、`ptest run` のワーカーに足して行うこと(子が接続するソケットで待ち、準備ファイルの前に
/// 開いているソケットを数える)。
struct Restarter<'s, 'a> {
    shared: &'s Shared<'a>,
    /// 最後に起動した親が、準備ファイルを読み込む前に開いていたソケットの数。
    before: Cell<Option<i64>>,
    /// 親のワーカーを取り替えた原因(取り替えた順)。
    causes: RefCell<Vec<Replacement>>,
}

impl ParentHooks for Restarter<'_, '_> {
    fn listener(&self) -> &Listener {
        &self.shared.listener
    }

    fn started(&self, worker: &mut Worker) -> Result<(), StopReason> {
        count_before(worker, self.shared.timeout(), &self.before)
    }

    fn replaced(&self, cause: Replacement) {
        self.causes.borrow_mut().push(cause);
    }

    fn collects_every_boundary(&self) -> bool {
        // 省いた回収で動いたデストラクタの失敗は、保留していた後のテストのものになり、それを親を止めたテストに
        // すると、ごみを残していないテストが除かれる。境界ごとに回収して、ごみを残したテスト自身の失敗にする
        true
    }

    fn loaded(&self, _file: usize, _worker: &mut Worker) -> Result<(), StopReason> {
        Ok(())
    }

    fn load_failed(&self, _file: usize, _worker: &mut Worker) {}

    fn load_ended(&self, _file: usize, _worker: &mut Worker) {}

    fn isolated(
        &self,
        _file: usize,
        _test: usize,
        _request: &TestRequest,
    ) -> Result<Vec<pool::Event>, StopReason> {
        // 起動し直した親は `#[Isolated]` のテストを実行しない([`restart_job`] が除く)
        Ok(Vec::new())
    }
}

/// 通過記録を取る実行で、`#[Isolated]` のテスト関数(ファイル `file` のテスト `test`。指示は `request`)を、
/// テストを実行していない親 `worker` から fork した子で実行する。結果には、実行した mutant の演算子を入れる。
/// 子が止まるか、テストの境界が作り直しを求めて終わったら、まだ結果の無い組を新しい子で続ける(`ptest run` の
/// `#[Isolated]` のプロセスと同じ)。
/// 返すのは、`ptest run` のワーカーと同じ組の一覧と結果。続けられなければ、実行を中止して `None`。
fn record_isolated(
    shared: &Shared<'_>,
    loaded: &mut Loaded,
    (file, test): (usize, usize),
    request: &TestRequest,
) -> Option<Vec<pool::Event>> {
    let number = loaded.worker.number();
    let timeout = shared.timeout();
    let id = &shared.files[file].tests[test].id;
    let unit = Unit {
        file,
        test,
        id: id.clone(),
        cases: request.cases.clone(),
    };
    let mut events = Vec::new();
    let mut cases = request.cases.clone();
    // 分かった `#[CasesFrom]` の組の `[キー]` の中身
    let mut labels: Option<Vec<Vec<u8>>> = None;
    loop {
        // 結果の無い組(組の無いテストと、組が分かる前の `#[CasesFrom]` のテストでは `None` 1つ)
        let mut pending: Vec<Option<usize>> = match &cases {
            CasesRequest::Listed { selected, .. } => selected.iter().copied().map(Some).collect(),
            CasesRequest::Again { remaining, .. } => remaining.iter().copied().map(Some).collect(),
            CasesRequest::None | CasesRequest::From(_) | CasesRequest::Pick { .. } => vec![None],
        };
        let current = TestRequest {
            cases: cases.clone(),
            ..request.clone()
        };
        let kind = Child {
            isolated: true,
            record: true,
            watch: None,
        };
        let ran = fork_requests(
            shared,
            &mut loaded.worker,
            vec![current],
            &[&unit],
            0,
            &[timeout],
            kind,
        )?;
        // 開いた接続を持つ親は、子が止まったら起動し直す
        if ran.end != ChildEnd::Done && loaded.connected {
            restart_cold(shared, number, file, loaded)?;
        }
        let mut previous = Duration::ZERO;
        let mut provider = Duration::ZERO;
        // 最後の結果のテストの境界が、ワーカーの作り直しを求めた(子は、残りの組を始めずに終わる)
        let mut restart = false;
        // この子が組の一覧を返したか
        let mut listed = false;
        for (reply, at) in ran.replies.iter().zip(&ran.arrivals) {
            match reply {
                Reply::Cases { labels: found } => {
                    listed = true;
                    provider = at.saturating_sub(previous);
                    previous = *at;
                    if labels.is_none() {
                        events.push(pool::Event::Cases {
                            file,
                            test,
                            labels: found.clone(),
                        });
                        pending = (0..found.len()).map(Some).collect();
                    }
                    labels = Some(found.clone());
                }
                Reply::Result(result) => {
                    let elapsed = at.saturating_sub(previous) + provider;
                    previous = *at;
                    restart = result.restart;
                    pending.retain(|&case| case != result.case);
                    events.push(pool::Event::Result {
                        worker: number,
                        file,
                        test,
                        result: result.clone(),
                        elapsed,
                    });
                }
                Reply::Collected(collected) => {
                    if let Some(pool::Event::Result { result, .. }) = events.last_mut() {
                        result.failures.extend(collected.failures.iter().cloned());
                        result.output.extend_from_slice(&collected.output);
                    }
                }
                Reply::Unrecoverable { message } => {
                    let mut result = failed_result(
                        simple_failure(FailureKind::Data, String::new()),
                        Vec::new(),
                        Duration::ZERO,
                    );
                    result.failures[0].message.clone_from(message);
                    events.push(pool::Event::Result {
                        worker: number,
                        file,
                        test,
                        result,
                        elapsed: Duration::ZERO,
                    });
                    return Some(events);
                }
                _ => {}
            }
        }
        if pending.is_empty() || (ran.end == ChildEnd::Done && !restart) {
            return Some(events);
        }
        // 止まった子が実行中だった組を、そのタイムアウトか異常終了の失敗にし、残りの組を新しい子で続ける。
        // 作り直しを求めて終わった子の残りの組は、そのまま新しい子で続ける
        if ran.end != ChildEnd::Done {
            let running = pending.remove(0);
            let mut result = first_result(
                &ForkRun {
                    replies: Vec::new(),
                    arrivals: Vec::new(),
                    end: ran.end.clone(),
                    elapsed: ran.elapsed.saturating_sub(previous),
                },
                timeout,
            );
            result.case = running;
            // `#[CasesFrom]` の関数の呼び出しか呼び直しの途中で止まったら、`ptest run` と同じく、データの準備の
            // 失敗にする(呼び直しでは、残りの全ての組)
            if !listed {
                match (&cases, &ran.end) {
                    (CasesRequest::From(_), ChildEnd::TimedOut { .. }) => {
                        result.failures = vec![pool::provider_timeout_failure(timeout)];
                    }
                    (CasesRequest::Again { .. }, end) => {
                        let failure = match end {
                            ChildEnd::Crashed { exited, signal, .. } => simple_failure(
                                FailureKind::Data,
                                format!(
                                    "作り直した後の #[CasesFrom] の関数を呼び直している間に、テストを実行した子のプロセスが終わりました({})",
                                    exit_text(*exited, *signal)
                                ),
                            ),
                            ChildEnd::TimedOut { .. } | ChildEnd::Done => {
                                pool::recall_timeout_failure(timeout)
                            }
                        };
                        for case in std::iter::once(running).chain(pending) {
                            events.push(pool::Event::Result {
                                worker: number,
                                file,
                                test,
                                result: CaseResult {
                                    case,
                                    ..failed_result(failure.clone(), Vec::new(), Duration::ZERO)
                                },
                                elapsed: Duration::ZERO,
                            });
                        }
                        return Some(events);
                    }
                    _ => {}
                }
            }
            events.push(pool::Event::Result {
                worker: number,
                file,
                test,
                elapsed: ran.elapsed.saturating_sub(previous),
                result,
            });
        }
        let remaining: Vec<usize> = pending.into_iter().flatten().collect();
        if remaining.is_empty() {
            return Some(events);
        }
        cases = match (&request.cases, &labels) {
            (CasesRequest::Listed { labels, .. }, _) => CasesRequest::Listed {
                labels: labels.clone(),
                selected: remaining,
            },
            (CasesRequest::From(function), Some(labels)) => CasesRequest::Again {
                function: function.clone(),
                labels: labels.clone(),
                remaining,
            },
            _ => return Some(events),
        };
    }
}

/// テストファイル `file` の、親に実行させるテスト(`#[Skip]` のテストは実行しない)。
fn file_job(file: &RunFile) -> FileJob {
    FileJob {
        file: file.absolute.clone(),
        tests: file
            .tests
            .iter()
            .map(|test| {
                let request = TestRequest {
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
                };
                match (&test.skip_reason, &test.isolated) {
                    (Some(_), _) => JobTest::Skip,
                    (None, Some(_)) => JobTest::Isolated(request),
                    (None, None) => JobTest::Run(request),
                }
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

/// 通過記録を取る実行の親に、`ptest run` のワーカーに足して行うこと: 準備ファイルの前に開いているソケットを
/// 数え、テストファイルを読み込むたびに、読み込みの間に通った行を取り、`#[Isolated]` のテストを、テストを
/// 実行していない親から fork した子で実行する。
struct Recorder<'s, 'a> {
    shared: &'s Shared<'a>,
    /// 親の番号(`PTEST_WORKER`)。
    number: usize,
    /// 最後に起動した親が、準備ファイルを読み込む前に開いていたソケットの数(調べられなければ `None`)。
    before: Cell<Option<i64>>,
    /// 親のワーカーを取り替えた原因(取り替えた順)。
    causes: RefCell<Vec<Replacement>>,
    /// 1回でも読み込めたテストファイル。
    loaded: RefCell<HashSet<usize>>,
    load_hits: RefCell<Vec<u32>>,
    /// `#[Isolated]` のテストのあるテストファイルごとの、テストを実行していない親。初めて要るときに起動し、
    /// 実行の終わりまで使う。
    cold: RefCell<HashMap<usize, Loaded>>,
}

impl ParentHooks for Recorder<'_, '_> {
    fn isolated(
        &self,
        file: usize,
        test: usize,
        request: &TestRequest,
    ) -> Result<Vec<pool::Event>, StopReason> {
        let mut cold = self.cold.borrow_mut();
        let worker = match cold.entry(file) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => match start_loaded(self.shared, self.number, &[file]) {
                None => return Err(StopReason::Requested),
                Some(Ok(worker)) => entry.insert(worker),
                // そのプロセスでだけ読み込めなかったら、その `#[Isolated]` のテスト(全ての組)だけを、
                // 読み込みの失敗にする。その読み込みの間に通った行も、読み込みの間に通った行である
                Some(Err(Unloadable { failure, hits })) => {
                    self.load_hits.borrow_mut().extend(hits);
                    let cases: Vec<Option<usize>> = match &request.cases {
                        CasesRequest::Listed { selected, .. } => {
                            selected.iter().copied().map(Some).collect()
                        }
                        _ => vec![None],
                    };
                    return Ok(cases
                        .into_iter()
                        .map(|case| {
                            let mut result =
                                failed_result(failure.clone(), Vec::new(), Duration::ZERO);
                            result.case = case;
                            pool::Event::Result {
                                worker: self.number,
                                file,
                                test,
                                result,
                                elapsed: Duration::ZERO,
                            }
                        })
                        .collect());
                }
            },
        };
        record_isolated(self.shared, worker, (file, test), request).ok_or(StopReason::Requested)
    }

    fn listener(&self) -> &Listener {
        &self.shared.listener
    }

    fn started(&self, worker: &mut Worker) -> Result<(), StopReason> {
        count_before(worker, self.shared.timeout(), &self.before)
    }

    fn replaced(&self, cause: Replacement) {
        self.causes.borrow_mut().push(cause);
    }

    fn collects_every_boundary(&self) -> bool {
        // 通過記録を取る実行は、`ptest run` のワーカーと同じく回収を省く
        false
    }

    fn loaded(&self, file: usize, worker: &mut Worker) -> Result<(), StopReason> {
        worker.set_deadline(Instant::now().checked_add(self.shared.timeout()));
        let answer = exchange(worker, &Command::LoadHits);
        worker.set_deadline(None);
        match answer {
            Ok(Reply::LoadHits { hits, .. }) => {
                self.load_hits.borrow_mut().extend(hits);
                self.loaded.borrow_mut().insert(file);
                Ok(())
            }
            Ok(Reply::CoverageUnavailable { message }) => Err(StopReason::Coverage(message)),
            Ok(reply) => Err(StopReason::Unexpected(format!("{reply:?}"))),
            Err(error) => Err(StopReason::Worker(error)),
        }
    }

    fn load_failed(&self, _file: usize, worker: &mut Worker) {
        // 送信中に消した行はファイルからも復元できないので、返事を失ったら判定を中止する。
        worker.set_deadline(Instant::now().checked_add(self.shared.timeout()));
        match exchange(worker, &Command::LoadHits) {
            Ok(Reply::LoadHits { hits, .. }) => self.load_hits.borrow_mut().extend(hits),
            Ok(Reply::CoverageUnavailable { message }) => self
                .shared
                .abort(unavailable_problem(&self.shared.paths, &message)),
            Ok(reply) => self.shared.abort(internal(format!(
                "読み込み中の通過記録に予期しない返事がありました({reply:?})。"
            ))),
            Err(error) => self.shared.abort(worker_problem(worker.number(), &error)),
        }
        worker.set_deadline(None);
    }

    fn load_ended(&self, _file: usize, worker: &mut Worker) {
        // 返事をしないワーカーの通過記録は、拡張が置き場にしたファイルに残っている。準備ファイルとこの
        // ファイルの読み込みの間に通った行である(前に読み込んだファイルの分とテストの分は、送られて消えている)
        if let Some(hits) = self.shared.recover_hits(worker) {
            self.load_hits.borrow_mut().extend(hits);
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

fn failed_result(failure: Failure, output: Vec<u8>, duration: Duration) -> CaseResult {
    CaseResult {
        case: None,
        failures: vec![failure],
        duration_ns: u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX),
        output,
        restart: false,
        handler: None,
        deferred: false,
        hits: Vec::new(),
        operators: None,
        executed: None,
    }
}

/// 子1つの実行から、最初のテストの結果を作る。最後のテストの後の、省いた回収の失敗と出力は足す。結果が
/// 届く前のタイムアウトと異常終了は、その失敗にする(時間は、fork を指示してから止めるまで)。
fn first_result(ran: &ForkRun, limit: Duration) -> CaseResult {
    let mut result = None;
    for reply in &ran.replies {
        match reply {
            Reply::Result(found) if result.is_none() => result = Some(found.clone()),
            Reply::Collected(collected) => {
                if let Some(result) = result.as_mut() {
                    result.failures.extend(collected.failures.iter().cloned());
                    result.output.extend_from_slice(&collected.output);
                }
            }
            // `#[CasesFrom]` の関数が、ptest の仕組みを元どおりにできない状態を残した。子はこの後使わないので、
            // 実行を中止せずに、データの準備の失敗にする
            Reply::Unrecoverable { message } if result.is_none() => {
                result = Some(failed_result(
                    Failure {
                        kind: FailureKind::Data,
                        message: message.clone(),
                        place: None,
                        expected: None,
                        actual: None,
                        differences: None,
                        trace: None,
                    },
                    Vec::new(),
                    ran.elapsed,
                ));
            }
            _ => {}
        }
    }
    match (&ran.end, result) {
        (ChildEnd::Done, Some(result)) => result,
        // 結果を返した後に止まった子(省いた回収の途中など)
        (ChildEnd::TimedOut { .. } | ChildEnd::Crashed { .. }, Some(result))
            if !result.failures.is_empty() =>
        {
            result
        }
        (ChildEnd::Done, None) => failed_result(
            simple_failure(
                FailureKind::Crash,
                "テストを実行した子が、結果を返さずに終わりを返しました".to_owned(),
            ),
            Vec::new(),
            ran.elapsed,
        ),
        (ChildEnd::TimedOut { output }, _) => failed_result(
            simple_failure(
                FailureKind::Timeout,
                format!(
                    "テストの実行時間が、上限時間({})を超えたので、テストを実行した子のプロセスを止めました",
                    duration_text(limit)
                ),
            ),
            output.clone(),
            ran.elapsed,
        ),
        (
            ChildEnd::Crashed {
                exited,
                signal,
                output,
            },
            _,
        ) => {
            let status = exit_text(*exited, *signal);
            failed_result(
                simple_failure(
                    FailureKind::Crash,
                    format!("テストを実行した子のプロセスが、結果を返さずに終わりました({status})"),
                ),
                output.clone(),
                ran.elapsed,
            )
        }
    }
}

/// 子の終了の状態の説明。
fn exit_text(exited: Option<i64>, signal: Option<i64>) -> String {
    match (exited, signal) {
        (Some(code), _) => format!("終了コード {code}"),
        (None, Some(signal)) => format!("シグナル {signal} で終了"),
        (None, None) => "終了の状態は不明".to_owned(),
    }
}

/// 失敗したテストで終わった子([`read_unit`] が `UnitEnd::Failed` を返したもの)の、その失敗の種別(複数あれば
/// 最初のもの)。
fn failure_kind(ran: &ForkRun) -> FailureKind {
    for reply in &ran.replies {
        match reply {
            Reply::Result(result) | Reply::Collected(result) => {
                if let Some(failure) = result.failures.first() {
                    return failure.kind;
                }
            }
            Reply::Unrecoverable { .. } => return FailureKind::Data,
            _ => {}
        }
    }
    match ran.end {
        ChildEnd::TimedOut { .. } => FailureKind::Timeout,
        ChildEnd::Done | ChildEnd::Crashed { .. } => FailureKind::Crash,
    }
}

fn duration_text(limit: Duration) -> String {
    if limit.subsec_millis() == 0 {
        format!("{} 秒", limit.as_secs())
    } else {
        format!("{:.3} 秒", limit.as_secs_f64())
    }
}

/// `unit` を実行する子への指示。
fn request_of(shared: &Shared<'_>, unit: &Unit) -> TestRequest {
    let test = &shared.files[unit.file].tests[unit.test];
    TestRequest {
        function: test.id.clone(),
        before_each: test.before_each.clone(),
        throws: test.throws.clone(),
        cases: unit.cases.clone(),
    }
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

/// mutant を有効にしたテスト1件の上限時間。
fn limit_of(timeout: Duration, test: &Recorded) -> Duration {
    timeout.min(test.elapsed * TIMEOUT_FACTOR + TIMEOUT_EXTRA)
}

/// 子の終わり方。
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
    /// `next` 番目より前のテストが成功し、本体の指示で、子が次のテストを始めずに終わった。
    Stopped { next: usize },
}

/// 子(`count` 件のテストを指示した)の返事を読む。終わり方と、成功したテストごとの、有効な mutant の演算子が
/// 実行された回数(子の中で失敗にしたテストのものは含めない)を返す。`told` は、子に終わりを指示したことが
/// あるか。テストの結果として扱えなければ、その説明。
fn read_unit(
    ran: &ForkRun,
    count: usize,
    told: bool,
) -> Result<(UnitEnd, Vec<Option<u64>>), &'static str> {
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
            // `#[CasesFrom]` の関数が、続けられない状態を残した(データの準備の失敗)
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
        ChildEnd::Done if told => Ok((
            UnitEnd::Stopped {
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

fn simple_failure(kind: FailureKind, message: String) -> Failure {
    Failure {
        kind,
        message: message.into_bytes(),
        place: None,
        expected: None,
        actual: None,
        differences: None,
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
            "php ワーカー {number} が、mutant の実行の間に終わりました({error:?})。"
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
                Duration::ZERO,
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
                Duration::ZERO,
            )
        })
    }

    fn ran(replies: Vec<Reply>, end: ChildEnd) -> ForkRun {
        ForkRun {
            arrivals: vec![Duration::ZERO; replies.len()],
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
            read_unit(&run, 2, false).map(|r| r.0),
            Ok(UnitEnd::Failed { at: 1 })
        );
    }

    #[test]
    fn a_child_that_stops_before_a_result_fails_the_first_test_without_one() {
        let run = ran(vec![passed()], ChildEnd::TimedOut { output: Vec::new() });

        assert_eq!(
            read_unit(&run, 3, false).map(|r| r.0),
            Ok(UnitEnd::Failed { at: 1 })
        );
    }

    #[test]
    fn a_passing_result_that_asks_for_a_new_worker_continues_after_it() {
        let middle = ran(vec![passed(), restarting()], ChildEnd::Done);
        let last = ran(vec![passed(), restarting()], ChildEnd::Done);

        assert_eq!(
            read_unit(&middle, 3, false).map(|r| r.0),
            Ok(UnitEnd::Restart { next: 2 })
        );
        assert_eq!(read_unit(&last, 2, false).map(|r| r.0), Ok(UnitEnd::Passed));
    }

    #[test]
    fn a_child_that_ends_without_all_results_and_without_asking_for_a_new_worker_is_a_problem() {
        let run = ran(vec![passed()], ChildEnd::Done);

        assert!(read_unit(&run, 2, false).is_err());
    }

    #[test]
    fn a_child_told_to_stop_that_ends_without_all_results_stops_after_its_last_result() {
        let run = ran(vec![passed()], ChildEnd::Done);

        assert_eq!(
            read_unit(&run, 2, true).map(|r| r.0),
            Ok(UnitEnd::Stopped { next: 1 })
        );
    }
}
