//! `isolate_files` の実行: テストファイルごとに、通過記録を取る実行、そのファイルの mutant の実行、親の終了を続けて
//! 行う。
//!
//! スレッド1つが `PTEST_WORKER` の番号1つを持ち、テストファイルをパスの順に1つずつ受け取る。前の親のプロセスが
//! 終わってから次の親を起動するので、同じ番号の親が同時に2つ存在することは無い。`#[Isolated]` のテストは、他の
//! テストの親を終わらせた後で、別の親から実行する(ファイルの2つ目の部分として、別のテストファイルと同じに扱う)。

use super::baseline::{IsolatedTests, positions, record_isolated_tests, record_parent, sort_by_id};
use super::{
    Event, Judged, Judgments, Kept, MutateOptions, Recorded, Restart, Shared, finish_phase,
    in_parents, restart_warm, retry_timeouts, run_assigned, single_servers, started_or_abort,
    uninstrumented,
};
use crate::protocol::ServerKind;
use ptest_core::problem::Problem;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, PoisonError};

/// 終えたテストファイル1つの記録。
struct Ended {
    tests: Vec<Recorded>,
    load_hits: Vec<u32>,
    /// `#[Isolated]` でないテストを実行した親を起動し直すときに、読み込むものと実行しないもの。
    restart: Restart,
}

/// 対象の mutant と、番号からの引き方。テストが決まるのは、全てのテストファイルを終えた後である。
struct Targets {
    judged: Vec<Judged>,
    /// mutant の番号から、`judged` の位置。
    positions: HashMap<u64, usize>,
    /// `judged` の位置ごとの、これまでの通過記録で、テストで判定することと、演算子を実行したプロセス1つのサーバー。
    /// 判定するテストとサーバーに届くテストは、別のテストファイルにあることがある。
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    /// 成功したテストが演算子を実行した mutant。
    judging: HashSet<usize>,
    /// プロセス1つのサーバーが演算子を実行した mutant と、そのサーバー。
    servers: HashMap<usize, BTreeSet<(ServerKind, String)>>,
}

impl Targets {
    fn new(options: &MutateOptions<'_>) -> Self {
        let mut judged = Vec::new();
        let mut positions = HashMap::new();
        for (index, chosen) in options.chosen.iter().enumerate() {
            let target = &options.plan.targets[chosen.target];
            if let Some((mutations, _)) = &target.mutations {
                let key = target.keys.base() + mutations.mutants[chosen.mutant].line;
                positions.entry(chosen.number).or_insert(judged.len());
                judged.push(Judged::new(index, chosen.number, key, 1));
            }
        }
        Self {
            judged,
            positions,
            seen: Mutex::default(),
        }
    }

    /// テストファイル1つの記録 `tests` と、その [`Targets::reached_by`] を足して、テストで判定する mutant の演算子を
    /// 実行したプロセス1つのサーバーを返す。どちらか一方でもこの記録で分かったものだけを調べるので、かかる時間は、
    /// 前のテストファイルの数では増えない。
    fn single_servers(
        &self,
        tests: &[Recorded],
        reached: &[(usize, usize)],
    ) -> Vec<(ServerKind, String)> {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let mut touched: Vec<usize> = reached.iter().map(|&(at, _)| at).collect();
        // `reached` は mutant の順に並んでいる
        touched.dedup();
        seen.judging.extend(&touched);
        for server in tests.iter().flat_map(|test| &test.single) {
            for at in server
                .operators
                .iter()
                .filter_map(|n| self.positions.get(n))
            {
                let servers = seen.servers.entry(*at).or_default();
                servers.insert((server.kind, server.name.clone()));
                touched.push(*at);
            }
        }
        touched
            .iter()
            .filter(|at| seen.judging.contains(at))
            .filter_map(|at| seen.servers.get(at))
            .flatten()
            .cloned()
            .collect()
    }

    /// `tests` を mutant のテストに持つ mutant と、そのテストの組: (`judged` の位置, `tests` の位置)。mutant の順、
    /// テストの順に並べる。かかる時間は、`tests` の記録の長さで決まり、対象の mutant の数では増えない。
    fn reached_by(&self, tests: &[Recorded]) -> Vec<(usize, usize)> {
        let mut reached = Vec::new();
        for (unit, test) in tests.iter().enumerate().filter(|(_, test)| test.passed) {
            let (Some(hits), Some(operators)) = (&test.hits, &test.operators) else {
                continue;
            };
            reached.extend(
                operators
                    .iter()
                    .filter_map(|number| self.positions.get(number))
                    .filter(|&&at| hits.binary_search(&self.judged[at].key).is_ok())
                    .map(|&at| (at, unit)),
            );
        }
        reached.sort_unstable();
        reached
    }
}

/// テストファイル `files`(進める順)を、`parents` 個のスレッドで1つずつ進めて、対象の mutant を判定する。
pub(super) fn judge(
    shared: &Shared<'_>,
    files: &[usize],
    parents: usize,
    report: &mut dyn FnMut(Event),
) -> Result<(Vec<Recorded>, Judgments), Problem> {
    report(Event::Files(files.len()));
    let targets = Targets::new(shared.options);
    let next = AtomicUsize::new(0);
    let finished = in_parents(shared, 0..parents, report, |number, _, events| {
        let mut ended = Vec::new();
        while !shared.stopping() {
            let parent = next.fetch_add(1, Ordering::Relaxed);
            let Some(&file) = files.get(parent) else {
                break;
            };
            let Some(one) = judge_file(shared, number, parent, file, &targets, events) else {
                break;
            };
            ended.push((parent, one));
            let _ignored = events.send(Event::FileDone);
        }
        ended
    });
    finish_phase(shared, report)?;

    let mut ended: Vec<(usize, Ended)> = finished.into_iter().flatten().collect();
    ended.sort_unstable_by_key(|(parent, _)| *parent);
    let mut recorded = Vec::new();
    let mut load_hits = HashSet::new();
    let mut restarts = Vec::with_capacity(ended.len());
    for (_, one) in ended {
        recorded.extend(one.tests);
        load_hits.extend(one.load_hits);
        restarts.push(one.restart);
    }
    let ids = sort_by_id(&mut recorded);
    // 判定の途中の状態を引き継ぐ
    let mut begun = targets.judged.into_iter();
    let judgments = Judgments::prepare(
        shared.options,
        &mut recorded,
        &load_hits,
        |chosen, _, _| {
            begun.find(|judged| judged.chosen == chosen).expect(
                "`Targets::new` と `Judgments::prepare` は、同じ mutant を `chosen` の順に進む",
            )
        },
        report,
    )?;
    if shared.options.watch.is_some() {
        for mutant in &judgments.pending {
            if !mutant.decided() {
                report(Event::Decided(mutant.chosen, mutant.status()));
            }
        }
    }
    let mut again = Again {
        shared,
        recorded: &recorded,
        ids: &ids,
        restarts,
        slots: (0..parents).map(|_| None).collect(),
    };
    retry_timeouts(
        shared,
        &judgments,
        report,
        |mutant| {
            let same = |&a: &usize, &b: &usize| part_of(&recorded[a]) == part_of(&recorded[b]);
            let parts: Vec<Vec<usize>> = mutant.units.chunk_by(same).map(<[_]>::to_vec).collect();
            parts
        },
        |mutant, units, events| again.run(mutant, &units, events),
    )?;
    for slot in 0..parents {
        again.end(slot);
    }
    Ok((recorded, judgments))
}

/// テストファイル `file`(進める順の位置は `parent`)を、番号 `number` の親で、通過記録を取る実行から親の終了まで
/// 進める。続けられなければ、実行を中止して `None`。
fn judge_file(
    shared: &Shared<'_>,
    number: usize,
    parent: usize,
    file: usize,
    targets: &Targets,
    events: &Sender<Event>,
) -> Option<Ended> {
    let has = |isolated: bool| {
        let mut tests = shared.files[file].tests.iter();
        tests.any(|t| t.skip_reason.is_none() && t.isolated.is_some() == isolated)
    };
    let mut ended = Ended {
        tests: Vec::new(),
        load_hits: Vec::new(),
        restart: Restart::new(&[file]),
    };
    if has(false) {
        let later = IsolatedTests::Later;
        let mut part = record_parent(shared, number, parent, &[file], later, events)?;
        let tests = std::mem::take(&mut part.tests);
        ended.load_hits.append(&mut part.load_hits);
        let mut kept = part.keep(shared)?;
        let ids = positions(&tests);
        // 途中でワーカーを取り替えた親を、テストを実行し終えた状態に戻す。使う mutant が無くても、起動し直しの中で
        // 親を止めるテストを出力するために行う
        if kept.worker.is_none() && !kept.restart.is_empty() {
            let restarted = restart_warm(shared, number, &mut kept.restart, (&tests, &ids), events);
            kept.worker = Some(restarted?);
        }
        judge_part(shared, number, &mut kept, (&tests, &ids), targets, events)?;
        ended.tests.extend(tests);
        ended.restart = end(shared, kept);
    }
    if has(true) {
        let from = (parent, ended.tests.len());
        let mut part = record_isolated_tests(shared, number, from, file, events)?;
        let tests = std::mem::take(&mut part.tests);
        ended.load_hits.append(&mut part.load_hits);
        let mut kept = part.keep(shared)?;
        let ids = positions(&tests);
        judge_part(shared, number, &mut kept, (&tests, &ids), targets, events)?;
        ended.tests.extend(tests);
        end(shared, kept);
    }
    Some(ended)
}

/// 通過記録を取った親 `kept` で、そのテスト `tests` を持つ mutant のうち、まだ killed でも、実行し直すことにもなって
/// いないものを実行する。`ids` は、テストの ID から `tests` の位置。続けられなければ、実行を中止して `None`。
fn judge_part(
    shared: &Shared<'_>,
    number: usize,
    kept: &mut Kept,
    (tests, ids): (&[Recorded], &HashMap<String, usize>),
    targets: &Targets,
    events: &Sender<Event>,
) -> Option<()> {
    let reached = targets.reached_by(tests);
    let file = tests
        .first()
        .map(|t| shared.files[t.unit.file].path.as_path());
    let servers = targets.single_servers(tests, &reached);
    if let Err(problem) = single_servers(servers, file).and_then(|()| uninstrumented(shared)) {
        shared.abort(problem);
        return None;
    }
    let mut parent = kept.parent(number, ids);
    for pairs in reached.chunk_by(|a, b| a.0 == b.0) {
        let mutant = &targets.judged[pairs[0].0];
        if shared.stopping() {
            return None;
        }
        if mutant.decided() {
            continue;
        }
        let units: Vec<usize> = pairs.iter().map(|&(_, unit)| unit).collect();
        run_assigned(shared, &mut parent, mutant, tests, &units, false, events)?;
        if shared.options.watch.is_some() && mutant.newly_killed() {
            let _ignored = events.send(Event::Decided(mutant.chosen, mutant.status()));
        }
    }
    Some(())
}

/// 親を終わらせ、起動し直すときに要るものを返す。
fn end(shared: &Shared<'_>, kept: Kept) -> Restart {
    for loaded in kept.worker.into_iter().chain(kept.cold.into_values()) {
        shared.end(loaded.worker);
    }
    kept.restart
}

/// テストを実行する親: (テストファイルを進めた順の位置, `#[Isolated]` のテストのための親か)。
type Part = (usize, bool);

fn part_of(test: &Recorded) -> Part {
    (test.parent, test.isolated)
}

/// 上限時間を超えた mutant の、最後の実行し直しに使う親。番号1つにつき1つまでを、次の mutant でも使えるように残す。
struct Again<'r, 'a> {
    shared: &'r Shared<'a>,
    recorded: &'r [Recorded],
    ids: &'r HashMap<String, usize>,
    /// 進めた順の、テストファイルごとの [`Ended::restart`]。
    restarts: Vec<Restart>,
    /// 番号(位置に 1 を足したもの)ごとの、今ある親。
    slots: Vec<Option<(Part, Kept)>>,
}

impl Again<'_, '_> {
    /// `mutant` を、同じ親で実行するテスト `units`(1件以上)について実行し直す。親が無ければ、同じ番号の親を
    /// 終わらせてから起動する。続けられなければ、実行を中止して `None`。
    fn run(&mut self, mutant: &Judged, units: &[usize], events: &Sender<Event>) -> Option<()> {
        let test = &self.recorded[units[0]];
        let part = part_of(test);
        let slot = part.0 % self.slots.len();
        let number = slot + 1;
        if self.slots[slot].as_ref().is_none_or(|(of, _)| *of != part) {
            self.end(slot);
            let kept = self.start(number, part, test.unit.file, events)?;
            self.slots[slot] = Some((part, kept));
        }
        let (_, kept) = self.slots[slot].as_mut()?;
        let mut parent = kept.parent(number, self.ids);
        run_assigned(
            self.shared,
            &mut parent,
            mutant,
            self.recorded,
            units,
            true,
            events,
        )
    }

    fn start(
        &mut self,
        number: usize,
        (parent, isolated): Part,
        file: usize,
        events: &Sender<Event>,
    ) -> Option<Kept> {
        let mut kept = Kept {
            worker: None,
            cold: HashMap::new(),
            restart: Restart::new(&[file]),
        };
        if isolated {
            let loaded = started_or_abort(self.shared, number, &[file])?;
            kept.cold.insert(file, loaded);
        } else {
            std::mem::swap(&mut kept.restart, &mut self.restarts[parent]);
            let known = (self.recorded, self.ids);
            let restarted = restart_warm(self.shared, number, &mut kept.restart, known, events);
            kept.worker = Some(restarted?);
        }
        Some(kept)
    }

    /// 番号の位置 `slot` に親があれば、終わらせる。
    fn end(&mut self, slot: usize) {
        if let Some(((parent, isolated), kept)) = self.slots[slot].take() {
            let restart = end(self.shared, kept);
            if !isolated {
                self.restarts[parent] = restart;
            }
        }
    }
}
