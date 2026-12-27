//! mutant を有効にする前の実行で、テスト別と読み込み時の通過記録を取る。
use super::child_result::{exit_text, first_result};
use super::fork::{Child, fork_requests};
use super::{
    Baseline, CasesLabels, Event, Kept, Loaded, Recorded, Restart, Shared, Unit, Unloadable,
    connected_now, count_before, exchange, file_job, finish_phase, in_parents, internal,
    recorded_unit, restart_cold, restart_warm, start_loaded, stopped_problem, unavailable_problem,
    worker_problem,
};
use crate::failure::{failed_result, simple_failure};
use crate::pool::{self, JobTest, ParentHooks, Replacement, StopReason, Stopped};
use crate::protocol::{
    CaseResult, CasesRequest, Command, Failure, FailureKind, Reply, TestRequest,
};
use crate::run::outcome_of;
use crate::watching::Doing;
use crate::worker::{ChildEnd, ForkRun, Listener, Worker};
use ptest_core::problem::Problem;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

pub(super) fn record_baseline(
    shared: &Shared<'_>,
    dealt: &[Vec<usize>],
    report: &mut dyn FnMut(Event),
) -> Result<Baseline, Problem> {
    let finished = in_parents(shared, dealt, report, |number, files, events| {
        record_parent(
            shared,
            number,
            number - 1,
            files,
            IsolatedTests::Between,
            events,
        )
    });
    finish_phase(shared, report)?;
    let mut recorded = Vec::new();
    let mut load_hits = HashSet::new();
    let mut parents = Vec::with_capacity(finished.len());
    for result in finished {
        let Some(mut parent) = result else {
            return Err(internal(
                "Cannot retrieve coverage from the PHP worker.".to_owned(),
            ));
        };
        recorded.append(&mut parent.tests);
        load_hits.extend(std::mem::take(&mut parent.load_hits));
        let Some(kept) = parent.keep(shared) else {
            finish_phase(shared, report)?;
            return Err(internal(
                "Lost communication with the PHP worker.".to_owned(),
            ));
        };
        parents.push(kept);
    }
    let ids = sort_by_id(&mut recorded);
    // 途中でワーカーを取り替えた親だけ、テストを実行し終えた状態に戻す。
    if parents.iter().any(|kept| kept.worker.is_none()) {
        in_parents(shared, &mut parents, report, |number, kept, events| {
            if kept.worker.is_none() {
                kept.worker =
                    restart_warm(shared, number, &mut kept.restart, (&recorded, &ids), events);
            }
        });
    }
    finish_phase(shared, report)?;
    Ok(Baseline {
        recorded,
        load_hits,
        parents,
        ids,
    })
}

/// `recorded` をテストの ID の順に並べて、ID から位置を引く表を返す。
pub(super) fn sort_by_id(recorded: &mut [Recorded]) -> HashMap<String, usize> {
    recorded.sort_by(|a, b| a.unit.id.cmp(&b.unit.id));
    positions(recorded)
}

/// テストの ID から、`recorded` の位置を引く表。
pub(super) fn positions(recorded: &[Recorded]) -> HashMap<String, usize> {
    recorded
        .iter()
        .enumerate()
        .map(|(index, r)| (r.unit.id.clone(), index))
        .collect()
}

/// 親1つの、通過記録を取る実行の結果。
pub(super) struct RecordedParent {
    pub(super) tests: Vec<Recorded>,
    /// 親が、準備ファイルとテストファイルの読み込みの間に通った行。
    pub(super) load_hits: Vec<u32>,
    /// 配られた全てのテストを実行し終えた親。途中でワーカーを取り替えたなら `None`(起動し直す)。
    worker: Option<Worker>,
    /// 親を起動し直すときに、読み込むものと実行しないもの。
    restart: Restart,
    /// `#[Isolated]` のテストのあるテストファイルごとの、テストを実行していない親。
    cold: HashMap<usize, Loaded>,
    /// `worker` が準備ファイルを読み込む前に開いていたソケットの数(調べられなければ `None`)。
    before: Option<i64>,
}

impl RecordedParent {
    /// mutant の実行に使う親にする。最初の子を fork する前に、準備ファイルの読み込み前と接続数を比べる。
    /// 続けられなければ、実行を中止して `None`。
    pub(super) fn keep(self, shared: &Shared<'_>) -> Option<Kept> {
        let worker = match self.worker {
            Some(mut worker) => {
                let connected = connected_now(shared, self.before, &mut worker)?;
                Some(Loaded { worker, connected })
            }
            None => None,
        };
        Some(Kept {
            worker,
            cold: self.cold,
            restart: self.restart,
        })
    }
}

/// テストファイルを配られた親が、`#[Isolated]` のテストをどうするか。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IsolatedTests {
    /// ファイルに書いた順の所で、テストを実行していない親を(まだ無ければ)起動して、その子で実行する。
    Between,
    /// 実行しない(呼び出し側が、この親を終わらせた後で [`record_isolated_tests`] を呼ぶ)。
    Later,
}

/// 親1つの通過記録を取る実行の結果を、起きた順に受け取って集める。
struct Recording<'s, 'a> {
    shared: &'s Shared<'a>,
    events: &'s Sender<Event>,
    /// [`Recorded::parent`]。
    parent: usize,
    /// 最初のテストの [`Recorded::order`]。
    first: usize,
    tests: RefCell<Vec<Recorded>>,
    labels: RefCell<CasesLabels>,
}

impl<'s, 'a> Recording<'s, 'a> {
    fn new(shared: &'s Shared<'a>, events: &'s Sender<Event>, parent: usize, first: usize) -> Self {
        Self {
            shared,
            events,
            parent,
            first,
            tests: RefCell::new(Vec::new()),
            labels: RefCell::new(HashMap::new()),
        }
    }

    /// 失敗したテストは、`events` に送る。
    fn on_event(&self, event: pool::Event) {
        match event {
            pool::Event::Cases {
                file,
                test,
                labels: found,
            } => {
                self.labels.borrow_mut().insert((file, test), found.into());
            }
            pool::Event::Result {
                worker,
                file,
                test,
                mut result,
                elapsed,
            } => {
                let shared = self.shared;
                let mut unit =
                    recorded_unit(shared, file, test, result.case, &self.labels.borrow());
                unit.executions = result.executions;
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
                    send_failed(shared, self.events, &unit, worker, &result);
                }
                let mut tests = self.tests.borrow_mut();
                let order = self.first + tests.len();
                tests.push(Recorded {
                    isolated: shared.files[file].tests[test].isolated.is_some(),
                    unit,
                    parent: self.parent,
                    order,
                    passed,
                    hits,
                    elapsed,
                    operators,
                    single: result
                        .processes
                        .take()
                        .map(|sent| sent.single)
                        .unwrap_or_default(),
                });
            }
            pool::Event::Skipped { .. }
            | pool::Event::Notice { .. }
            | pool::Event::FileDone { .. }
            | pool::Event::BootstrapHits { .. }
            | pool::Event::LoadHits { .. }
            | pool::Event::CasesHits { .. } => {}
        }
    }
}

/// 番号 `number`([`Recorded::parent`] は `parent`)の親に、テストファイル `files` を配った順に読み込ませ、その
/// テストを `ptest run` のワーカーと同じく自分で実行させて、テストごとの通過記録、実行した mutant の演算子、時間を
/// 取る。失敗したテストは `events` に送る。続けられなければ、実行を中止して `None`。
pub(super) fn record_parent(
    shared: &Shared<'_>,
    number: usize,
    parent: usize,
    files: &[usize],
    isolated: IsolatedTests,
    events: &Sender<Event>,
) -> Option<RecordedParent> {
    let pool_config = shared.parent_config(shared.options.watch.clone());
    let jobs = files
        .iter()
        .map(|&file| {
            let mut job = file_job(shared, &shared.files[file], &|_| None);
            if isolated == IsolatedTests::Later {
                for test in &mut job.tests {
                    if matches!(test, JobTest::Isolated(_)) {
                        *test = JobTest::Skip;
                    }
                }
            }
            (file, job)
        })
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
    let recording = Recording::new(shared, events, parent, 0);
    let served = pool::serve_parent(
        &pool_config,
        number,
        jobs,
        &recorder,
        &shared.stop,
        &|event| recording.on_event(event),
    );
    let mut worker = match served {
        Ok(worker) => worker,
        Err(stopped) => {
            shared.abort(stopped_problem(shared, &stopped));
            return None;
        }
    };
    let mut restart = Restart::new(files);
    // 途中でワーカーを取り替えた親は、原因を問わず、前のテストを実行していないので起動し直す。原因のテストは
    // 実行しない。読み込みの失敗が原因のファイルは、1回も読み込めなかったものだけを読み込まない(読み込めて
    // テストを実行したファイルは、そのテストの状態を残すために読み込む)
    let causes = recorder.causes.into_inner();
    if !causes.is_empty() {
        let loaded = recorder.loaded.borrow();
        restart.exclude(shared, &causes, |file| !loaded.contains(&file));
        if let Some(worker) = worker.take() {
            shared.replace(worker);
        }
    }
    Some(RecordedParent {
        tests: recording.tests.into_inner(),
        load_hits: recorder.load_hits.into_inner(),
        worker,
        restart,
        cold: recorder.cold.into_inner(),
        before: recorder.before.get(),
    })
}

/// 番号 `number`([`Recorded::parent`] は `parent`)の、テストを実行していない親を起動し、テストファイル `file` の
/// `#[Isolated]` のテストを、その子で実行して、[`record_parent`] と同じ記録を取る。`first` は、最初のテストの
/// [`Recorded::order`]。続けられなければ、実行を中止して `None`。
pub(super) fn record_isolated_tests(
    shared: &Shared<'_>,
    number: usize,
    (parent, first): (usize, usize),
    file: usize,
    events: &Sender<Event>,
) -> Option<RecordedParent> {
    let job = file_job(shared, &shared.files[file], &|_| None);
    let requests = job
        .tests
        .iter()
        .enumerate()
        .filter_map(|(test, entry)| match entry {
            JobTest::Isolated(request) => Some((test, request)),
            JobTest::Run(_) | JobTest::Skip => None,
        });
    let recording = Recording::new(shared, events, parent, first);
    let mut cold = HashMap::new();
    let load_hits = match start_loaded(shared, number, &[file])? {
        Ok(mut loaded) => {
            // `#[Isolated]` のテストしか無いファイルでは、読み込みの間に通った行は、この親でだけ分かる
            let hits = match take_load_hits(shared, &mut loaded.worker) {
                Ok(hits) => hits,
                Err(reason) => {
                    let stopped = Stopped {
                        worker: number,
                        running: None,
                        reason,
                        output: Some(loaded.worker.last_output()),
                    };
                    shared.abort(stopped_problem(shared, &stopped));
                    return None;
                }
            };
            for (test, request) in requests {
                if shared.stopping() {
                    return None;
                }
                if let Some(watch) = &shared.options.watch {
                    let id = shared.files[file].tests[test].id.clone();
                    watch.start(number, Doing::Test(id));
                }
                let ran = record_isolated(shared, &mut loaded, (file, test), request);
                if let Some(watch) = &shared.options.watch {
                    watch.stop(number);
                }
                for event in ran? {
                    recording.on_event(event);
                }
            }
            cold.insert(file, loaded);
            hits
        }
        Err(Unloadable { failure, hits }) => {
            for (test, request) in requests {
                for event in load_failures(number, (file, test), request, &failure) {
                    recording.on_event(event);
                }
            }
            hits
        }
    };
    Some(RecordedParent {
        tests: recording.tests.into_inner(),
        load_hits,
        worker: None,
        restart: Restart::new(&[file]),
        cold,
        before: None,
    })
}

/// `#[Isolated]` のテスト関数(ファイル `file` のテスト `test`。指示は `request`)の全ての組を、テストファイルの
/// 読み込みの失敗 `failure` にした結果。
fn load_failures(
    number: usize,
    (file, test): (usize, usize),
    request: &TestRequest,
    failure: &Failure,
) -> Vec<pool::Event> {
    let cases: Vec<Option<usize>> = match &request.cases {
        CasesRequest::Listed { selected, .. } => selected.iter().copied().map(Some).collect(),
        _ => vec![None],
    };
    cases
        .into_iter()
        .map(|case| {
            let mut result = failed_result(failure.clone(), Vec::new(), Duration::ZERO);
            result.case = case;
            pool::Event::Result {
                worker: number,
                file,
                test,
                result,
                elapsed: Duration::ZERO,
            }
        })
        .collect()
}

/// テストファイルを読み込んだ親が、準備ファイルか前のファイルの後から、その読み込みまでの間に通った行。
fn take_load_hits(shared: &Shared<'_>, worker: &mut Worker) -> Result<Vec<u32>, StopReason> {
    worker.set_deadline(Instant::now().checked_add(shared.timeout()));
    let answer = exchange(worker, &Command::LoadHits);
    worker.set_deadline(None);
    match answer {
        Ok(Reply::LoadHits { hits, .. }) => Ok(hits),
        Ok(Reply::CoverageUnavailable { message }) => Err(StopReason::Coverage(message)),
        Ok(Reply::Process(problem)) => Err(StopReason::Process(problem)),
        Ok(reply) => Err(StopReason::Unexpected(format!("{reply:?}"))),
        Err(error) => Err(StopReason::Worker(error)),
    }
}

/// テストファイルを例外で読み込めなかった親が、その読み込みまでの間に通った行(その間に起動した別のプロセスの分を
/// 含む)。取れなければ、実行を中止して `None`。
pub(super) fn failed_load_hits(shared: &Shared<'_>, worker: &mut Worker) -> Option<Vec<u32>> {
    // 送信中に消した行はファイルからも復元できないので、返事を失ったら判定を中止する。
    worker.set_deadline(Instant::now().checked_add(shared.timeout()));
    let answer = exchange(worker, &Command::LoadHits);
    worker.set_deadline(None);
    shared.abort(match answer {
        Ok(Reply::LoadHits { hits, .. }) => return Some(hits),
        Ok(Reply::CoverageUnavailable { message }) => unavailable_problem(&shared.paths, &message),
        Ok(Reply::Process(problem)) => crate::share::process_problem(&problem, ""),
        Ok(reply) => internal(format!(
            "Unexpected reply for load-time coverage ({reply:?})."
        )),
        Err(error) => worker_problem(worker.number(), &error),
    });
    None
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
        executions: None,
    };
    let mut events = Vec::new();
    let mut cases = request.cases.clone();
    // 分かった `#[CasesFrom]` の組の `[キー]` の中身
    let mut labels: Option<Vec<Vec<u8>>> = None;
    loop {
        let start = events.len();
        let current = TestRequest {
            cases: cases.clone(),
            ..request.clone()
        };
        let ran = fork_requests(
            shared,
            &mut loaded.worker,
            vec![current],
            &[&unit],
            &[timeout],
            Child::RecordIsolated,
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
        for (reply, at) in ran.replies.into_iter().zip(&ran.arrivals) {
            match reply {
                Reply::Cases { labels: found, .. } => {
                    listed = true;
                    provider = at.saturating_sub(previous);
                    previous = *at;
                    if labels.is_none() {
                        events.push(pool::Event::Cases {
                            file,
                            test,
                            labels: found.clone(),
                        });
                    }
                    labels = Some(found);
                }
                Reply::Result(result) => {
                    let elapsed = at.saturating_sub(previous) + provider;
                    previous = *at;
                    restart = result.restart;
                    events.push(pool::Event::Result {
                        worker: number,
                        file,
                        test,
                        result,
                        elapsed,
                    });
                }
                Reply::Collected(collected) => {
                    if let Some(pool::Event::Result { result, .. }) = events.last_mut() {
                        result.failures.extend(collected.failures);
                        result.output.extend_from_slice(&collected.output);
                    }
                }
                Reply::Unrecoverable { message } => {
                    let mut result = failed_result(
                        simple_failure(FailureKind::Data, String::new()),
                        Vec::new(),
                        Duration::ZERO,
                    );
                    result.failures[0].message = message;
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
        if ran.end == ChildEnd::Done && !restart {
            return Some(events);
        }
        let mut pending = pending_cases(&cases, &events[start..]);
        if pending.is_empty() {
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
                                    "Test child process exited while calling the #[CasesFrom] provider again after restart ({})",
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

/// 子を作り直すときだけ、今回の子が返した結果をまとめて引く。先頭が停止時に実行中だった組になる。
fn pending_cases(cases: &CasesRequest, events: &[pool::Event]) -> Vec<Option<usize>> {
    let mut completed = HashSet::new();
    let mut provided = None;
    for event in events {
        match event {
            pool::Event::Cases { labels, .. } => provided = Some(labels.len()),
            pool::Event::Result { result, .. } => {
                completed.insert(result.case);
            }
            _ => {}
        }
    }
    let missing = |case: &Option<usize>| !completed.contains(case);
    match (cases, provided) {
        (
            CasesRequest::Listed { selected, .. }
            | CasesRequest::Again {
                remaining: selected,
                ..
            },
            _,
        ) => selected.iter().copied().map(Some).filter(missing).collect(),
        (CasesRequest::From(_), Some(count)) => (0..count).map(Some).filter(missing).collect(),
        _ => std::iter::once(None).filter(missing).collect(),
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
                    return Ok(load_failures(self.number, (file, test), request, &failure));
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
        let hits = take_load_hits(self.shared, worker)?;
        self.load_hits.borrow_mut().extend(hits);
        self.loaded.borrow_mut().insert(file);
        Ok(())
    }

    fn load_failed(&self, _file: usize, worker: &mut Worker) {
        if let Some(hits) = failed_load_hits(self.shared, worker) {
            self.load_hits.borrow_mut().extend(hits);
        }
    }

    fn load_ended(&self, _file: usize, worker: &mut Worker) {
        // 返事をしないワーカーの通過記録は、拡張が置き場にしたファイルに残っている。準備ファイルとこの
        // ファイルの読み込みの間に通った行である(前に読み込んだファイルの分とテストの分は、送られて消えている)
        if let Some(hits) = self.shared.recover_hits(worker) {
            self.load_hits.borrow_mut().extend(hits);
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
