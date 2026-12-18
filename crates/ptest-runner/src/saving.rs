//! `--coverage` の実行で届いたテストの通過記録を、テストファイルごとにまとめて保存する。
//!
//! テストファイルの結果が全て出たら([`Saving::file_done`])、前回の内容に今回の分を反映して書く。実行の
//! 終わりには([`Saving::finish`])、まだ書いていないテストファイルを、結果が出たテストの分だけ反映して書く。
//!
//! - 成功したテストと失敗したテストは、今回の分で置き換える。タイムアウト、異常終了、読み込みの失敗、
//!   データの準備の失敗になったテストは、前回の分を消す。結果の出なかったテストは、前回の分を残す。
//! - テストファイルに今は無いテストと組の、前回の分は消す。`#[CasesFrom]` のテストは、組が分かったら、今の
//!   組に無いキーの前回の分を消す。組に分かれない結果になったら、全ての組の前回の分を消す。
//! - 準備ファイルとテストファイルの読み込み中に通った行は、この実行の版の記録として置き、前の実行の版の記録は、
//!   その版のテストが残っている間は残す。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ptest_core::check::{RunCases, RunTest};
use ptest_core::coverage::{KnownCases, KnownTest};

use crate::coverage::{KeyMap, Place};
use crate::protocol::{CaseResult, FailureKind};
use crate::run::{CoverageSummary, FileCoverage};
use crate::store;
use ptest_core::affected::version::{Version, stored_path};

/// 保存するもの。
pub struct Saving<'a> {
    /// プロジェクトのルート。保存するパスを、ここからの相対パスにする。
    root: PathBuf,
    dir: PathBuf,
    /// この実行の版の名前。
    version: String,
    /// この実行でカバレッジを書いたテスト: (テストファイル(保存する形), テストの ID)。
    written: Vec<(PathBuf, Vec<String>)>,
    keys: KeyMap,
    /// テストファイルごとの、ファイルにある全てのテスト関数。
    known: &'a HashMap<PathBuf, Vec<KnownTest>>,
    /// まだ書いていないテストファイルの、今回の分。ワーカーに渡したファイルの位置ごと。
    pending: BTreeMap<usize, Changes>,
    /// その実行で、テストの実行中に通った行(通過記録を置いた行のキーのビット)。全てのテストを合わせたもの。
    covered: Vec<u64>,
    /// その実行で、テストの実行中に進んだ分岐の側(表の全てのファイルを通した側の番号のビット)。全てのテストを
    /// 合わせたもの。
    sides: Vec<u64>,
    /// 準備ファイルの読み込み中に通った行(ファイルの位置と行)。全てのプロセスを合わせたもの。ワーカーを
    /// 1つも起動しなければ `None`。
    bootstrap: Option<BTreeSet<(usize, u32)>>,
    /// 結果が届いたテストの、ワーカーとテストの番号ごとの、そのテスト(後で決まった分岐の側を足す先)。
    epochs: HashMap<(usize, u64), Started>,
}

/// 分岐の判定を始めたテスト。
struct Started {
    /// ワーカーに渡したファイルの位置。
    file: usize,
    /// テストファイル。
    test_file: PathBuf,
    /// 組を含むテストの ID。
    id: String,
}

/// テスト1件の、置き換える内容。
#[derive(Default)]
struct Recorded {
    /// (ファイルの位置, 行)。
    lines: Vec<(usize, u32)>,
    /// 進んだ分岐の側: (ファイルの位置, ファイルの中の側の番号)。
    sides: Vec<(usize, u32)>,
}

/// 同じファイルを複数のワーカーが読んだ場合、1回でも失敗すれば記録を消す。
#[derive(Default)]
enum Load {
    #[default]
    Pending,
    Recorded(BTreeSet<(usize, u32)>),
    Failed,
}

/// テストファイル1つの、今回の分。
#[derive(Default)]
struct Changes {
    test_file: PathBuf,
    /// テストの ID ごとの、置き換える内容。`None` は消す。
    results: BTreeMap<String, Option<Recorded>>,
    /// 組に分かれない結果になった `#[CasesFrom]` のテスト関数の ID。
    wiped: HashSet<String>,
    /// 組が分かった `#[CasesFrom]` のテスト関数の ID と、組の `[キー]` の中身。
    labels: HashMap<String, Vec<String>>,
    load: Load,
    /// `#[CasesFrom]` のテスト関数の ID ごとの、関数を呼ぶ間に通った行。
    provided: HashMap<String, BTreeSet<(usize, u32)>>,
}

impl<'a> Saving<'a> {
    /// プロジェクトのルート `root` の置き場所を作り、書き込めるかを確かめ、この実行の版 `version` を書く。
    /// 作れないか書き込めなければエラー(テストを始める前に分かるようにする)。
    pub fn new(
        root: &Path,
        keys: KeyMap,
        known: &'a HashMap<PathBuf, Vec<KnownTest>>,
        version: &Version,
    ) -> io::Result<Saving<'a>> {
        let dir = store::dir(root);
        crate::library::reject_link(&dir)?;
        fs::create_dir_all(&dir)?;
        crate::atomic_file::check_writable(&dir)?;
        let version = store::save_version(&dir, version)?;
        Ok(Saving {
            root: root.to_path_buf(),
            version,
            written: Vec::new(),
            dir,
            keys,
            known,
            pending: BTreeMap::new(),
            covered: Vec::new(),
            sides: Vec::new(),
            bootstrap: None,
            epochs: HashMap::new(),
        })
    }

    fn changes(&mut self, file: usize, test_file: &Path) -> &mut Changes {
        self.pending.entry(file).or_insert_with(|| Changes {
            test_file: test_file.to_path_buf(),
            ..Changes::default()
        })
    }

    /// 表の位置 `index` のファイルの、保存する形のパス。
    fn stored(&self, index: usize) -> PathBuf {
        stored_path(&self.root, self.keys.path(index))
    }

    /// 通過記録のキーを、(ファイルの位置, 行) にする。通過記録を置いた行のキーでないもの(分岐の記録を含む)は
    /// 除く。
    fn positions(&self, hits: &[u32]) -> impl Iterator<Item = (usize, u32)> + '_ {
        let mut places = self.keys.places();
        let mut sorted = hits.to_vec();
        sorted.sort_unstable();
        sorted
            .into_iter()
            .filter_map(move |key| match places.place(key)? {
                (index, Place::Line(line)) => Some((index, line)),
                (_, Place::Probe(_)) => None,
            })
    }

    /// 分岐の記録 `probe`(表の位置 `index` のファイル)で進んだと分かる側を、その実行で進んだ側に足し、
    /// `sides` にも (ファイルの位置, 側) で足す。
    fn take_sides(&mut self, index: usize, probe: u32, sides: &mut Vec<(usize, u32)>) {
        for &side in self.keys.sides(index, probe) {
            let number = self.keys.side_number(index, side);
            set_bit(&mut self.sides, number);
            sides.push((index, side));
        }
    }

    /// ワーカー `worker` の前のテストの実行中に始まり、後で決まった分岐の側 `late`(テストの番号と、分岐の
    /// 記録のキー)が届いた。番号の分からないもの(テストの外で始まったもの)は捨てる。判定を始めたテストの
    /// カバレッジに足す(そのテストファイルを書いた後なら書き直す)。カバレッジを保存しない結果だったテストには
    /// 足さない。
    fn late(&mut self, worker: usize, late: &[(u64, u32)]) -> Result<(), (PathBuf, io::Error)> {
        let mut found: BTreeMap<(usize, u64), Vec<(usize, u32)>> = BTreeMap::new();
        let mut places = self.keys.places();
        for &(epoch, key) in late {
            if !self.epochs.contains_key(&(worker, epoch)) {
                continue;
            }
            if let Some((index, Place::Probe(probe))) = places.place(key) {
                found
                    .entry((worker, epoch))
                    .or_default()
                    .push((index, probe));
            }
        }
        let mut first = Ok(());
        for (started, probes) in found {
            let mut sides = Vec::new();
            for (index, probe) in probes {
                self.take_sides(index, probe, &mut sides);
            }
            let started = &self.epochs[&started];
            if let Some(changes) = self.pending.get_mut(&started.file) {
                if let Some(Some(recorded)) = changes.results.get_mut(&started.id) {
                    recorded.sides.extend(sides);
                }
                continue;
            }
            let written = self.amend(&started.test_file, &started.id, &sides);
            if first.is_ok() {
                first = written;
            }
        }
        first
    }

    /// 書いたテストファイル `test_file` の、この実行で書いたテスト `id` のカバレッジに、進んだ側 `sides` を足して
    /// 書き直す。
    fn amend(
        &self,
        test_file: &Path,
        id: &str,
        sides: &[(usize, u32)],
    ) -> Result<(), (PathBuf, io::Error)> {
        let stored = stored_path(&self.root, test_file);
        let mut saved = store::load(&self.dir, &stored);
        let Some(entry) = saved
            .tests
            .get_mut(id)
            .filter(|e| e.version == self.version)
        else {
            return Ok(());
        };
        // 同じパスが複数あっても、追記では最初の位置を使う。
        let mut paths = PathTable::new(saved.paths.iter().enumerate().rev());
        entry.sides.extend(
            sides
                .iter()
                .map(|&(index, side)| (paths.resolve(self, index), side)),
        );
        saved.paths.extend(paths.added);
        entry.sides.sort_unstable();
        entry.sides.dedup();
        store::save(&self.dir, &saved).map_err(|error| (test_file.to_path_buf(), error))
    }

    /// 準備ファイルの読み込み中に通った行が届いた(ワーカーを起動するたび)。
    pub fn bootstrap_hits(&mut self, hits: &[u32]) {
        let found: Vec<(usize, u32)> = self.positions(hits).collect();
        self.bootstrap.get_or_insert_default().extend(found);
    }

    /// ワーカーに渡したファイルの位置 `file` の、テストファイル `test_file` の読み込み中に通った行が届いた。
    pub fn load_hits(&mut self, file: usize, test_file: &Path, hits: &[u32]) {
        let found: Vec<(usize, u32)> = self.positions(hits).collect();
        let load = &mut self.changes(file, test_file).load;
        match load {
            Load::Pending => *load = Load::Recorded(found.into_iter().collect()),
            Load::Recorded(lines) => lines.extend(found),
            Load::Failed => {}
        }
    }

    /// `#[CasesFrom]` のテスト関数 `function` の関数を呼ぶ間に通った行が届いた。
    pub fn cases_hits(&mut self, file: usize, test_file: &Path, function: &str, hits: &[u32]) {
        let found: Vec<(usize, u32)> = self.positions(hits).collect();
        self.changes(file, test_file)
            .provided
            .entry(function.to_owned())
            .or_default()
            .extend(found);
    }

    /// ワーカーに渡したファイルの位置 `file` の、テストファイル `test_file` のテスト関数 `test` の結果
    /// `result` が届いた。`id` は、組を含むテストの ID。結果に添えられた、後で決まった分岐の側は、この結果を
    /// 入れた後に足す(このテストが始めた判定の側が、このテストの後の回収で決まって添えられることがある)。
    pub fn result(
        &mut self,
        worker: usize,
        file: usize,
        test_file: &Path,
        test: &RunTest,
        id: String,
        result: &CaseResult,
    ) -> Result<(), (PathBuf, io::Error)> {
        self.record(worker, file, test_file, test, id, result);
        self.late(worker, &result.late)
    }

    /// [`Saving::result`] の、後で決まった分岐の側を除く部分。
    fn record(
        &mut self,
        worker: usize,
        file: usize,
        test_file: &Path,
        test: &RunTest,
        id: String,
        result: &CaseResult,
    ) {
        if result.epoch != 0 {
            let started = Started {
                file,
                test_file: test_file.to_path_buf(),
                id: id.clone(),
            };
            self.epochs.insert((worker, result.epoch), started);
        }
        if result
            .failures
            .iter()
            .any(|failure| failure.kind == FailureKind::Load)
        {
            self.changes(file, test_file).load = Load::Failed;
        }
        let stopped = result.unrecorded
            || result.failures.iter().any(|failure| {
                matches!(
                    failure.kind,
                    FailureKind::Timeout | FailureKind::Crash | FailureKind::Load
                )
            });
        if matches!(test.cases, RunCases::From(_)) && result.case.is_none() {
            // 組を作れなかった: 関数が失敗を返したなら、呼ぶ間に通った行は、組を作れたときと同じく関数の記録に
            // する(割合には含めない)。止まったか読み込めなかったなら、通過記録は届いていない
            self.changes(file, test_file).wiped.insert(test.id.clone());
            if !stopped {
                self.cases_hits(file, test_file, &test.id, &result.hits);
            }
            return;
        }
        let mut positions = Vec::with_capacity(result.hits.len());
        let mut probes = Vec::new();
        let mut places = self.keys.places();
        for &key in &result.hits {
            match places.place(key) {
                Some((index, Place::Line(line))) => {
                    positions.push((index, line));
                    set_bit(&mut self.covered, u64::from(key));
                }
                Some((index, Place::Probe(probe))) => probes.push((index, probe)),
                None => {}
            }
        }
        let mut sides = Vec::new();
        for (index, probe) in probes {
            self.take_sides(index, probe, &mut sides);
        }
        positions.sort_unstable();
        positions.dedup();
        // データの準備の失敗では、テストは実行されていない(空のカバレッジは「どの行も通らない」と区別できない)。
        // PBT のテストの種別 data の失敗(assume で捨てた試行が多すぎる)は、試行を実行している
        let lost = stopped
            || (result.seed.is_none()
                && result
                    .failures
                    .iter()
                    .any(|failure| failure.kind == FailureKind::Data));
        let recorded = Recorded {
            lines: positions,
            sides,
        };
        self.changes(file, test_file)
            .results
            .insert(id, (!lost).then_some(recorded));
    }

    /// `#[CasesFrom]` のテスト関数 `function` の組が分かった。
    pub fn cases(&mut self, file: usize, test_file: &Path, function: &str, labels: &[String]) {
        self.changes(file, test_file)
            .labels
            .insert(function.to_owned(), labels.to_vec());
    }

    /// ワーカーに渡したファイルの位置 `file` のテストファイルの、全ての結果が出た。そのファイルを書く。
    pub fn file_done(&mut self, file: usize) -> Result<(), (PathBuf, io::Error)> {
        match self.pending.remove(&file) {
            Some(changes) => self.write(&changes),
            None => Ok(()),
        }
    }

    /// まだ書いていない全てのテストファイルと、準備ファイルの読み込み中に通った行(ワーカーを起動したとき
    /// だけ)を書く。書けなかったものがあれば、最初のもの。
    pub fn finish(&mut self) -> Result<(), (PathBuf, io::Error)> {
        let mut first = Ok(());
        for changes in std::mem::take(&mut self.pending).into_values() {
            let written = self.write(&changes);
            if first.is_ok() {
                first = written;
            }
        }
        if let Some(bootstrap) = self.bootstrap.take() {
            let mut lines: Vec<(PathBuf, u32)> = bootstrap
                .into_iter()
                .map(|(index, line)| (self.stored(index), line))
                .collect();
            // 前の実行の記録は、それを取った版のテストが残っている間は残す(絞った実行で、実行しなかった
            // テストが依存していた関数を見失わない)。同じ版の記録とは合わせる
            let mut records = store::load_bootstrap(&self.dir);
            let used = store::test_versions(&self.dir);
            records.retain(|version, _| used.contains(version));
            if let Some(before) = records.remove(&self.version) {
                lines.extend(before);
                lines.sort();
                lines.dedup();
            }
            records.insert(self.version.clone(), lines);
            let written = store::save_bootstrap(&self.dir, &records)
                .map_err(|error| (PathBuf::from("bootstrap"), error));
            if first.is_ok() {
                first = written;
            }
        }
        first
    }

    /// プロジェクトのテストファイル(絞り込みの前)に今は無いテストファイルの、保存したカバレッジを消す
    /// (名前を替えたか消したテストファイルの分が、残って読まれないようにする)。どこからも指されなくなった
    /// 版も消す。
    pub fn forget_removed(&self) -> io::Result<()> {
        let stored: Vec<PathBuf> = self
            .known
            .keys()
            .map(|path| stored_path(&self.root, path))
            .collect();
        store::keep_only(&self.dir, stored.iter().map(PathBuf::as_path))?;
        store::forget_unused_versions(&self.dir)
    }

    /// 集計に出す行と分岐のカバレッジと、通っていない所が残るファイルの分。
    pub fn summary(&self) -> CoverageSummary {
        let per_file = self.keys.per_file(&self.covered, &self.sides);
        // 計装の対象から外したファイルは、穴の無いファイルに数えない
        let all_files = (0..per_file.len())
            .filter(|&index| !self.keys.excluded(index))
            .count();
        let mut files: Vec<FileCoverage> = per_file
            .into_iter()
            .enumerate()
            .filter(|(_, ((lines, lines_total), (sides, sides_total)))| {
                lines < lines_total || sides < sides_total
            })
            .map(
                |(index, ((lines, lines_total), (sides, sides_total)))| FileCoverage {
                    // 出力に使う形(プロジェクトの外は絶対パス)
                    path: self.keys.path(index).to_path_buf(),
                    lines_total,
                    lines_covered: lines,
                    branches_total: sides_total,
                    branches_covered: sides,
                },
            )
            .collect();
        files.sort_by(|a, b| {
            a.path
                .as_os_str()
                .as_encoded_bytes()
                .cmp(b.path.as_os_str().as_encoded_bytes())
        });
        CoverageSummary {
            lines_total: self.keys.lines_total(),
            lines_covered: self.covered.iter().map(|w| u64::from(w.count_ones())).sum(),
            branches_total: self.keys.branches_total(),
            branches_covered: self.sides.iter().map(|w| u64::from(w.count_ones())).sum(),
            complete_files: (all_files - files.len()) as u64,
            files,
        }
    }

    /// この実行でカバレッジを書いたテストに、計装されないまま実行されたファイルがあった実行で取ったという印を
    /// 付ける。
    pub fn mark_written(&self) -> io::Result<()> {
        for (test_file, ids) in &self.written {
            let mut saved = store::load(&self.dir, test_file);
            for id in ids {
                if let Some(entry) = saved.tests.get_mut(id) {
                    entry.marked = true;
                }
            }
            store::save(&self.dir, &saved)?;
        }
        Ok(())
    }

    fn reconcile_cases(&self, changes: &Changes, saved: &mut store::Compact) {
        if let Some(known) = self.known.get(&changes.test_file) {
            let known: HashMap<&str, CurrentCases<'_>> = known
                .iter()
                .map(|test| {
                    let id = test.id.as_str();
                    let cases = match &test.cases {
                        KnownCases::None => CurrentCases::Single,
                        KnownCases::Listed(labels) => CurrentCases::keys(labels),
                        KnownCases::From if changes.wiped.contains(id) => CurrentCases::Removed,
                        KnownCases::From => changes
                            .labels
                            .get(id)
                            .map_or(CurrentCases::Unknown, |labels| CurrentCases::keys(labels)),
                    };
                    (id, cases)
                })
                .collect();
            saved.tests.retain(|id, _| still_there(id, &known));
            saved
                .provided
                .retain(|id, _| known.contains_key(id.as_str()));
            saved.labels.retain(|id, _| known.contains_key(id.as_str()));
        }
        for (function, labels) in &changes.labels {
            saved.labels.insert(function.clone(), labels.clone());
        }
        for function in &changes.wiped {
            saved.labels.remove(function);
        }
    }

    fn write(&mut self, changes: &Changes) -> Result<(), (PathBuf, io::Error)> {
        let test_file = stored_path(&self.root, &changes.test_file);
        let mut saved = store::load(&self.dir, &test_file);
        self.reconcile_cases(changes, &mut saved);
        // 表の位置を、保存してあった表の位置に付け替える(無いファイルは表に足す)
        let mut paths = PathTable::new(saved.paths.iter().enumerate());
        let mut map = |positions: &mut dyn Iterator<Item = (usize, u32)>| {
            let mut entries: Vec<(u32, u32)> = positions
                .map(|(index, line)| (paths.resolve(self, index), line))
                .collect();
            entries.sort_unstable();
            entries
        };
        for (id, result) in &changes.results {
            match result {
                Some(recorded) => {
                    let lines = map(&mut recorded.lines.iter().copied());
                    let mut sides = map(&mut recorded.sides.iter().copied());
                    sides.dedup();
                    saved.tests.insert(
                        id.clone(),
                        store::Entry {
                            version: self.version.clone(),
                            marked: false,
                            lines,
                            sides,
                        },
                    );
                }
                None => {
                    saved.tests.remove(id);
                }
            }
        }
        match &changes.load {
            Load::Pending => {}
            Load::Failed => {
                saved.loads.remove(&self.version);
            }
            Load::Recorded(load) => {
                let mut lines = map(&mut load.iter().copied());
                // 同じ版の前の記録とは合わせる(同じ内容を読み込んだもの)
                if let Some(before) = saved.loads.remove(&self.version) {
                    lines.extend(before);
                    lines.sort_unstable();
                    lines.dedup();
                }
                saved.loads.insert(self.version.clone(), lines);
            }
        }
        // 読み込みの記録は、それを取った版のテストが残っている間だけ持つ
        let used: HashSet<&str> = saved.tests.values().map(|e| e.version.as_str()).collect();
        saved
            .loads
            .retain(|version, _| used.contains(version.as_str()));
        for (function, provided) in &changes.provided {
            let lines = map(&mut provided.iter().copied());
            saved.provided.insert(
                function.clone(),
                store::Outside {
                    version: self.version.clone(),
                    lines,
                },
            );
        }
        saved.paths.extend(paths.added);
        let ids: Vec<String> = changes
            .results
            .iter()
            .filter(|(_, result)| result.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        store::save(&self.dir, &saved).map_err(|error| (changes.test_file.clone(), error))?;
        if !ids.is_empty() {
            self.written.push((test_file, ids));
        }
        Ok(())
    }
}

/// 保存済みのパスは借用し、新しいパスは初出順に末尾へ追加する。
struct PathTable<'a> {
    stored: HashMap<Cow<'a, Path>, u32>,
    mapped: HashMap<usize, u32>,
    base: usize,
    added: Vec<PathBuf>,
}

impl<'a> PathTable<'a> {
    fn new(paths: impl ExactSizeIterator<Item = (usize, &'a PathBuf)>) -> Self {
        Self {
            base: paths.len(),
            stored: paths
                .map(|(i, path)| (Cow::Borrowed(path.as_path()), i as u32))
                .collect(),
            mapped: HashMap::new(),
            added: Vec::new(),
        }
    }

    fn resolve(&mut self, saving: &Saving<'_>, index: usize) -> u32 {
        *self.mapped.entry(index).or_insert_with(|| {
            let path = saving.stored(index);
            *self
                .stored
                .entry(Cow::Owned(path))
                .or_insert_with_key(|path| {
                    let at = self.base + self.added.len();
                    self.added.push(path.to_path_buf());
                    at as u32
                })
        })
    }
}

/// ビット列 `bits` の `number` 番目のビットを立てる。
fn set_bit(bits: &mut Vec<u64>, number: u64) {
    let word = (number / 64) as usize;
    if bits.len() <= word {
        bits.resize(word + 1, 0);
    }
    bits[word] |= 1 << (number % 64);
}

enum CurrentCases<'a> {
    Single,
    Keys(HashSet<&'a str>),
    Unknown,
    Removed,
}

impl<'a> CurrentCases<'a> {
    fn keys(labels: &'a [String]) -> Self {
        Self::Keys(labels.iter().map(String::as_str).collect())
    }
}

fn still_there(id: &str, known: &HashMap<&str, CurrentCases<'_>>) -> bool {
    let (function, key) = match id.split_once('[') {
        Some((function, rest)) => match rest.strip_suffix(']') {
            Some(key) => (function, Some(key)),
            None => return false,
        },
        None => (id, None),
    };
    let Some(cases) = known.get(function) else {
        return false;
    };
    match cases {
        CurrentCases::Single => key.is_none(),
        CurrentCases::Keys(labels) => key.is_some_and(|k| labels.contains(k)),
        CurrentCases::Unknown => key.is_some(),
        CurrentCases::Removed => false,
    }
}
