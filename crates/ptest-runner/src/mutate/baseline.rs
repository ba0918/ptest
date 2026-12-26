//! mutant を有効にする前の実行で、テスト別と読み込み時の通過記録を取る。
use super::child_result::{exit_text, first_result};
use super::fork::{Child, fork_requests};
use super::{
    Baseline, CasesLabels, Dealt, Event, Kept, Lane, Loaded, Recorded, Restart, Shared, Unit,
    Unloadable, connected_now, count_before, exchange, file_job, finish_phase, in_lanes, internal,
    recorded_unit, restart_cold, restart_warm, start_loaded, stopped_problem, unavailable_problem,
    worker_problem,
};
use crate::failure::{failed_result, simple_failure};
use crate::pool::{self, ParentHooks, Replacement, StopReason};
use crate::protocol::{CaseResult, CasesRequest, Command, FailureKind, Reply, TestRequest};
use crate::run::outcome_of;
use crate::worker::{ChildEnd, ForkRun, Listener, Worker};
use ptest_core::problem::Problem;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

pub(super) fn record_baseline(
    shared: &Shared<'_>,
    dealt: &[Lane],
    report: &mut dyn FnMut(Event),
) -> Result<Baseline, Problem> {
    let finished = in_lanes(shared, dealt, report, |number, lane, events| {
        // 親は、次の親を起動した後も、mutant の実行のために残す
        lane.iter()
            .map(|dealt| record_parent(shared, number, dealt, events))
            .collect::<Option<Vec<_>>>()
    });
    finish_phase(shared, report)?;
    let mut recorded = Vec::new();
    let mut load_hits = HashSet::new();
    let mut lanes = Vec::with_capacity(finished.len());
    for result in finished {
        let Some(parents) = result else {
            return Err(internal(
                "Cannot retrieve coverage from the PHP worker.".to_owned(),
            ));
        };
        let mut lane = Vec::with_capacity(parents.len());
        for parent in parents {
            recorded.extend(parent.tests);
            load_hits.extend(parent.load_hits);
            // 最初の子を fork する前に、準備ファイルの読み込み前と接続数を比べる。
            let worker = if let Some(mut worker) = parent.worker {
                let Some(connected) = connected_now(shared, parent.before, &mut worker) else {
                    finish_phase(shared, report)?;
                    return Err(internal(
                        "Lost communication with the PHP worker.".to_owned(),
                    ));
                };
                Some(Loaded { worker, connected })
            } else {
                None
            };
            lane.push(Kept {
                index: parent.index,
                worker,
                cold: parent.cold,
                restart: parent.restart,
            });
        }
        lanes.push(lane);
    }
    recorded.sort_by(|a, b| a.unit.id.cmp(&b.unit.id));
    let ids = recorded
        .iter()
        .enumerate()
        .map(|(index, r)| (r.unit.id.clone(), index))
        .collect();
    // 途中でワーカーを取り替えた親だけ、テストを実行し終えた状態に戻す。
    if lanes.iter().flatten().any(|kept| kept.worker.is_none()) {
        in_lanes(shared, &mut lanes, report, |number, lane, events| {
            for kept in lane.iter_mut().filter(|kept| kept.worker.is_none()) {
                kept.worker =
                    restart_warm(shared, number, &mut kept.restart, (&recorded, &ids), events);
                // 起動し直せなければ、実行は中止になっている
                if kept.worker.is_none() {
                    break;
                }
            }
        });
    }
    finish_phase(shared, report)?;
    Ok(Baseline {
        recorded,
        load_hits,
        lanes,
        ids,
    })
}

/// 親1つの、通過記録を取る実行の結果。
struct RecordedParent {
    /// 全ての親の中での位置。
    index: usize,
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

/// 番号 `number` の親に、`dealt` のテストファイルを配った順に読み込ませ、そのテストを `ptest run` のワーカーと
/// 同じく自分で実行させて、テストごとの通過記録、実行した mutant の演算子、時間を取る。失敗したテストは
/// `events` に送る。続けられなければ、実行を中止して `None`。
fn record_parent(
    shared: &Shared<'_>,
    number: usize,
    dealt: &Dealt,
    events: &Sender<Event>,
) -> Option<RecordedParent> {
    let files = &dealt.files;
    let pool_config = shared.parent_config(shared.options.watch.clone());
    let jobs = files
        .iter()
        .map(|&file| (file, file_job(shared, &shared.files[file], &|_| None)))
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
            let mut unit = recorded_unit(shared, file, test, result.case, &labels.borrow());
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
                send_failed(shared, events, &unit, worker, &result);
            }
            let mut tests = tests.borrow_mut();
            let order = tests.len();
            tests.push(Recorded {
                isolated: shared.files[file].tests[test].isolated.is_some(),
                unit,
                parent: dealt.parent,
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
    let mut restart = Restart::new(files);
    // 途中でワーカーを取り替えた親は、原因を問わず、前のテストを実行していないので起動し直す。原因のテストは
    // 実行しない。読み込みの失敗が原因のファイルは、1回も読み込めなかったものだけを読み込まない(読み込めて
    // テストを実行したファイルは、そのテストの状態を残すために読み込む)
    let causes = recorder.causes.into_inner();
    if !causes.is_empty() {
        let loaded = recorder.loaded.borrow();
        restart.exclude(shared, &causes, |file| !loaded.contains(&file));
        if let Some(mut worker) = worker.take() {
            worker.kill();
        }
    }
    Some(RecordedParent {
        index: dealt.parent,
        tests: tests.into_inner(),
        load_hits: recorder.load_hits.into_inner(),
        worker,
        restart,
        cold: recorder.cold.into_inner(),
        before: recorder.before.get(),
    })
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
            Ok(Reply::Process(problem)) => Err(StopReason::Process(problem)),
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
            Ok(Reply::Process(problem)) => self
                .shared
                .abort(crate::share::process_problem(&problem, "")),
            Ok(reply) => self.shared.abort(internal(format!(
                "Unexpected reply for load-time coverage ({reply:?})."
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
