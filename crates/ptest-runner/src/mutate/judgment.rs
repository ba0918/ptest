//! 通過記録から判定対象を選び、各親から届く結果を mutant ごとにまとめる。
use super::{Event, MutantOutcome, MutantStatus, MutateOptions, Recorded, TESTS_SHOWN, internal};
use crate::protocol::FailureKind;
use crate::wire::{Value, write_message};
use ptest_core::problem::Problem;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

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
                "Test {} passed during the baseline run but has no record of executed mutant operators (ptest bug).",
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

pub(super) struct Judgments {
    pub(super) pending: Vec<Judged>,
    lines: HashMap<u32, LineTests>,
}
impl Judgments {
    /// 全てのテストの通過記録 `recorded` から、テストで判定しない mutant の状態を決めて出力し、判定が要る mutant を
    /// 集める。`begin` は、判定が要る mutant([`MutateOptions::chosen`] の位置、番号、行のキー)の、テストを決める前の
    /// ものを返す。
    pub(super) fn prepare(
        options: &MutateOptions<'_>,
        recorded: &mut [Recorded],
        load_hits: &HashSet<u32>,
        mut begin: impl FnMut(usize, u64, u32) -> Judged,
        report: &mut dyn FnMut(Event),
    ) -> Result<Self, Problem> {
        // テストで判定しない mutant の状態を決め、判定が要るものを集める
        let mut judged: Vec<Judged> = Vec::new();
        let mut candidates = Candidates::collect(options, recorded)?;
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
                        tests: line.names(recorded),
                        tests_total: line.total,
                        also_in_load,
                        killed_by: None,
                        unexecuted: status == MutantStatus::Survived,
                        not_reaching: Vec::new(),
                    }));
                }
                None => {
                    // 子の中での順番は、親がテストを実行した順
                    units.sort_unstable_by_key(|&u| (recorded[u].parent, recorded[u].order));
                    judged.push(Judged {
                        also_in_load,
                        units,
                        ..begin(index, chosen.number, key)
                    });
                }
            }
        }

        Ok(Self {
            pending: judged,
            lines: candidates.lines,
        })
    }

    pub(super) fn report(self, recorded: &[Recorded], report: &mut dyn FnMut(Event)) {
        for mutant in self.pending {
            let state = mutant
                .state
                .into_inner()
                .unwrap_or_else(PoisonError::into_inner);
            let status = state.status();
            let killed_by = match state.verdict {
                Verdict::Killed(id, kind) => Some((id, kind)),
                Verdict::Pending | Verdict::TimedOut => None,
            };
            let survived = status == MutantStatus::Survived;
            report(Event::Mutant(MutantOutcome {
                chosen: mutant.chosen,
                status,
                tests: self.lines[&mutant.key].names(recorded),
                tests_total: self.lines[&mutant.key].total,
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
    }
}

/// 判定が要る mutant 1件。
pub(super) struct Judged {
    pub(super) chosen: usize,
    pub(super) number: u64,
    pub(super) key: u32,
    also_in_load: bool,
    /// mutant のテスト([`Recorded`] の位置)。親ごとに、親が実行した順。
    pub(super) units: Vec<usize>,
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
    /// 子の中で成功したのに、別のプロセスの記録が返ってこなかったテストがあったか。
    record_missing: bool,
}

impl Judging {
    /// 全ての親が見終えて、実行し直しも済んだときの状態。
    fn status(&self) -> MutantStatus {
        match self.verdict {
            Verdict::Killed(..) => MutantStatus::Killed,
            Verdict::Pending | Verdict::TimedOut if self.record_missing => MutantStatus::NoRecord,
            Verdict::Pending | Verdict::TimedOut => MutantStatus::Survived,
        }
    }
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
    /// `parents` は、この mutant を見終えるのを待つ親の数([`Judged::parent_finished`])。
    pub(super) fn new(chosen: usize, number: u64, key: u32, parents: usize) -> Self {
        Self {
            chosen,
            number,
            key,
            also_in_load: false,
            units: Vec::new(),
            state: Mutex::default(),
            running: Mutex::default(),
            next: AtomicUsize::new(0),
            left: AtomicUsize::new(parents),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Judging> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 残りのテストを実行しなくてよいか(killed か、実行し直すことが決まった)。
    pub(super) fn decided(&self) -> bool {
        self.state().verdict != Verdict::Pending
    }

    pub(super) fn timed_out(&self) -> bool {
        self.state().verdict == Verdict::TimedOut
    }

    /// 実行し直す前に、並列の実行での結果を捨てる。
    pub(super) fn again(&self) {
        *self.state() = Judging::default();
    }

    /// テスト `id` が子の中で成功した。`executed` は、そのテストの間に mutant の演算子が実行された回数。
    pub(super) fn passed(&self, id: &str, executed: Option<u64>) {
        let mut state = self.state();
        state.usable = true;
        if executed == Some(0) {
            state.not_reaching.insert(id.to_owned());
        }
    }

    /// テスト `id` の、mutant を有効にした子の中での失敗(種別 `kind`)で killed にする。他の親で killed が
    /// 決まった後なら何もしない。タイムアウトになった後なら、killed にする(その時に実行中だった子で決まった)。
    /// 実行中の他の子には、終わりを指示する。
    pub(super) fn kill(&self, id: &str, kind: FailureKind) {
        {
            let mut state = self.state();
            if matches!(state.verdict, Verdict::Killed(..)) {
                return;
            }
            state.verdict = Verdict::Killed(id.to_owned(), kind.as_str());
        }
        self.tell_running();
    }

    /// 子の中で成功したテストの、別のプロセスの記録が返ってこなかった。killed にする理由にはせず、残りのテストを
    /// 続ける。応答の後の処理が上限時間で打ち切られて、記録が間に合わなかっただけのことがあり、mutant が
    /// プロセスを止めた場合と区別できない。
    pub(super) fn leave_undecided(&self) {
        self.state().record_missing = true;
    }

    /// タイムアウトになったので、最後に実行し直すことにする。他の親で決まった後なら何もしない。実行中の他の子
    /// には、終わりを指示する。
    pub(super) fn time_out(&self) {
        {
            let mut state = self.state();
            if state.verdict != Verdict::Pending {
                return;
            }
            state.verdict = Verdict::TimedOut;
        }
        self.tell_running();
    }

    pub(super) fn killed(&self) -> bool {
        matches!(self.state().verdict, Verdict::Killed(..))
    }

    /// 親の1つが見終えた。全ての親が見終えたら、その状態。タイムアウトで実行し直すなら `None`。
    pub(super) fn parent_finished(&self) -> Option<MutantStatus> {
        if self.left.fetch_sub(1, Ordering::Relaxed) != 1 {
            return None;
        }
        let state = self.state();
        (state.verdict != Verdict::TimedOut).then(|| state.status())
    }

    /// killed に決まっていて、それをまだ知らせていないか。知らせたものとして覚える(テストファイルごとに進める
    /// 実行の、実行中の表示のため。mutant の行は待たずに、決まった時に1回だけ知らせる)。
    pub(super) fn newly_killed(&self) -> bool {
        self.killed() && self.left.swap(0, Ordering::Relaxed) != 0
    }

    /// 全てのテストファイルを終えたか、実行し直した後の状態。
    pub(super) fn status(&self) -> MutantStatus {
        self.state().status()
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
    pub(super) fn register(&self, stream: &std::net::TcpStream) -> Option<usize> {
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
    pub(super) fn unregister(&self, id: usize) {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = running.iter().position(|child| child.id == id) {
            running.swap_remove(at);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_in_another_parent_overrides_a_timeout_before_the_retry() {
        let mutant = Judged::new(0, 1, 1, 2);
        mutant.time_out();
        assert_eq!(mutant.parent_finished(), None);
        mutant.kill("second", FailureKind::Assertion);
        assert_eq!(mutant.parent_finished(), Some(MutantStatus::Killed));
        assert!(!mutant.timed_out());
    }

    #[test]
    fn a_missing_record_decides_nothing_until_another_test_kills_or_the_mutant_is_run_again() {
        let mutant = Judged::new(0, 1, 1, 1);
        mutant.passed("other", Some(1));
        mutant.leave_undecided();
        assert!(!mutant.decided());
        assert_eq!(mutant.status(), MutantStatus::NoRecord);
        mutant.time_out();
        mutant.again();
        assert_eq!(mutant.status(), MutantStatus::Survived);
        mutant.leave_undecided();
        mutant.kill("later", FailureKind::Assertion);
        assert_eq!(mutant.parent_finished(), Some(MutantStatus::Killed));
    }

    #[test]
    fn a_retry_discards_passes_and_unreached_operators_from_the_first_attempt() {
        let mutant = Judged::new(0, 1, 1, 1);
        mutant.passed("first", Some(0));
        mutant.time_out();
        assert_eq!(mutant.parent_finished(), None);
        mutant.again();
        assert!(!mutant.decided());
        let judgments = Judgments {
            pending: vec![mutant],
            lines: HashMap::from([(1, LineTests::default())]),
        };
        let mut outcomes = Vec::new();
        judgments.report(&[], &mut |event| {
            if let Event::Mutant(outcome) = event {
                outcomes.push(outcome)
            }
        });
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].unexecuted);
        assert!(outcomes[0].not_reaching.is_empty());
    }
}
