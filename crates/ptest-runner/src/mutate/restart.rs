//! テストを実行した親の再起動と、再起動を妨げるテストの除外。
use super::{
    CasesLabels, Event, Loaded, Recorded, Shared, connected_now, count_before, failed_result,
    file_job, internal, recorded_unit, report_repeated, stopped_problem,
};
use crate::pool::{self, FileJob, JobTest, ParentHooks, Replacement, StopReason};
use crate::protocol::{CaseResult, CasesRequest, TestRequest};
use crate::worker::{Listener, Worker};
use ptest_core::check::{RunCases, RunTest};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::time::Duration;

/// 再起動してもファイルとテストの位置は変わらない。CasesFrom は関数ごと、Cases は組ごとに除く。
#[derive(Debug)]
pub(super) struct Restart {
    files: Vec<usize>,
    unloaded: HashSet<usize>,
    excluded: HashSet<(usize, usize, Option<usize>)>,
}

impl Restart {
    pub(super) fn new(files: &[usize]) -> Self {
        Self {
            files: files.to_vec(),
            unloaded: HashSet::new(),
            excluded: HashSet::new(),
        }
    }

    /// 読み込むファイルが残っていないか。
    pub(super) fn is_empty(&self) -> bool {
        self.files.iter().all(|file| self.unloaded.contains(file))
    }

    /// 今回初めて除いたファイルかテストがあれば true。
    pub(super) fn exclude(
        &mut self,
        shared: &Shared<'_>,
        causes: &[Replacement],
        left_out: impl Fn(usize) -> bool,
    ) -> bool {
        let mut more = false;
        for cause in causes {
            match *cause {
                Replacement::Test {
                    file, test, case, ..
                } => {
                    let case = match shared.files[file].tests[test].cases {
                        RunCases::Listed { .. } => case,
                        RunCases::From(_) | RunCases::None => None,
                    };
                    more |= self.excluded.insert((file, test, case));
                }
                Replacement::Load { file, .. } if left_out(file) => {
                    more |= self.unloaded.insert(file)
                }
                Replacement::Load { .. } | Replacement::Unknown => {}
            }
        }
        more
    }
}

/// 番号 `number` の親を起動し直す: 配られたテストファイルを最初から順に読み込み、そのテストを、`restart` が
/// 除くもの以外、mutant を全て無効にして1回実行する(この実行の記録と結果は使わない)。途中でワーカーを取り替え
/// たら、その原因のテスト(読み込みの失敗では、そのファイルの全てのテスト。`isolate_files` のときは `#[Isolated]` のテストを除く)のうち、通過記録を取る実行で成功した
/// ものを、2回目に失敗するテストとして `events` に送り、除いて、もう一度起動し直す。原因のテストが無い取り替えでは、除かずにもう一度起動し直し、
/// 次の起動し直しでも起きたら、実行を中止する。`ids` は、テストの ID から [`Recorded`] の位置。続けられなければ、
/// 実行を中止して `None`。
pub(super) fn restart_warm(
    shared: &Shared<'_>,
    number: usize,
    restart: &mut Restart,
    (recorded, ids): (&[Recorded], &HashMap<String, usize>),
    events: &Sender<Event>,
) -> Option<Loaded> {
    let pool_config = shared.parent_config(None);
    // 前の起動し直しで、原因のテストが無い取り替えが起きたか
    let mut causeless = false;
    loop {
        let jobs = restart
            .files
            .iter()
            .filter(|file| !restart.unloaded.contains(file))
            .map(|&file| (file, restart_job(shared, file, restart, (recorded, ids))))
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
                    "Cannot restart PHP worker {number} (ptest bug)."
                )));
                return None;
            };
            // 起動し直した親は、その親自身の、準備ファイルの読み込みの前と最初の子を fork する直前とで比べる
            let connected = connected_now(shared, hooks.before.get(), &mut worker)?;
            return Some(Loaded { worker, connected });
        }
        if let Some(worker) = worker {
            shared.replace(worker);
        }
        // 起動し直しで読み込めなかったファイルは、そのテストを全て2回目に失敗するテストにするので、もう読み込まない
        let excluded_more = restart.exclude(shared, &causes, |_| true);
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
                        report_repeated(shared, &recorded[index], number, result, events);
                    } else {
                        // 組の一覧が届く前か、関数の呼び直しの途中で親を止めた `#[CasesFrom]` のテストは、通過
                        // 記録を取る実行で記録した、そのテスト関数の全ての組を、2回目に失敗するテストにする
                        report_each(shared, recorded, number, result, events, |recorded| {
                            recorded.unit.file == *file && recorded.unit.test == *test
                        });
                    }
                }
                // 読み込めなかったファイルの全てのテスト(`#[Isolated]` のテストを含む)。`isolate_files` のときは、
                // `#[Isolated]` のテストの親を別に起動して、そこで読み込めるかを見るので、含めない
                Replacement::Load { file, failure } => {
                    tested = true;
                    let result = failed_result(failure.clone(), Vec::new(), Duration::ZERO);
                    let separate = shared.options.config.isolate_files;
                    report_each(shared, recorded, number, &result, events, |test| {
                        test.unit.file == *file && !(separate && test.isolated)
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
                "PHP worker {number} stopped at the same point after each restart (ptest bug)."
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
    matches: impl Fn(&Recorded) -> bool,
) {
    for test in recorded {
        if matches(test) {
            report_repeated(shared, test, number, result, events);
        }
    }
}

/// 起動し直した親に実行させる、テストファイル `file` のテスト: `#[Skip]` と `#[Isolated]` のテストと、`restart` で
/// 除いたテスト(組のあるテストでは、その組。`#[CasesFrom]` のテストでは、どれかの組があれば
/// テスト関数ごと)は実行しない。
fn restart_job(
    shared: &Shared<'_>,
    file: usize,
    restart: &Restart,
    (recorded, ids): (&[Recorded], &HashMap<String, usize>),
) -> FileJob {
    // PBT のテストは、通過記録を取る実行と同じ数だけ実行する
    let executions = |test: &RunTest| {
        ids.get(&test.id)
            .and_then(|&index| recorded[index].unit.executions)
    };
    let mut job = file_job(shared, &shared.files[file], &executions);
    for (index, entry) in job.tests.iter_mut().enumerate() {
        let excluded = |case| restart.excluded.contains(&(file, index, case));
        let keep = match entry {
            JobTest::Skip | JobTest::Isolated(_) => false,
            JobTest::Run(request) => {
                if let CasesRequest::Listed { selected, .. } = &mut request.cases {
                    selected.retain(|&case| !excluded(Some(case)));
                    !selected.is_empty()
                } else {
                    !excluded(None)
                }
            }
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
