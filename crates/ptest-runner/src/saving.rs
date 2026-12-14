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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ptest_core::check::{RunCases, RunTest};
use ptest_core::coverage::{KnownCases, KnownTest};

use crate::coverage::KeyMap;
use crate::protocol::{CaseResult, FailureKind};
use crate::run::CoverageSummary;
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
    /// 準備ファイルの読み込み中に通った行(ファイルの位置と行)。全てのプロセスを合わせたもの。ワーカーを
    /// 1つも起動しなければ `None`。
    bootstrap: Option<std::collections::BTreeSet<(usize, u32)>>,
}

/// テストファイル1つの、今回の分。
struct Changes {
    test_file: PathBuf,
    /// テストの ID ごとの、置き換える内容(ファイルの位置と行)。`None` は消す。
    results: BTreeMap<String, Option<Vec<(usize, u32)>>>,
    /// 組に分かれない結果になった `#[CasesFrom]` のテスト関数の ID。
    wiped: HashSet<String>,
    /// 組が分かった `#[CasesFrom]` のテスト関数の ID と、組の `[キー]` の中身。
    labels: HashMap<String, Vec<String>>,
    /// テストファイルの読み込み中に通った行。読み込めたときだけ `Some`(全てのプロセスを合わせたもの)。
    /// この実行の版の記録として保存する。
    load: Option<std::collections::BTreeSet<(usize, u32)>>,
    /// `#[CasesFrom]` のテスト関数の ID ごとの、関数を呼ぶ間に通った行。
    provided: HashMap<String, std::collections::BTreeSet<(usize, u32)>>,
    /// テストファイルの読み込みに失敗した結果があったか(読み込みの記録を消す)。
    load_failed: bool,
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
            bootstrap: None,
        })
    }

    fn changes(&mut self, file: usize, test_file: &Path) -> &mut Changes {
        self.pending.entry(file).or_insert_with(|| Changes {
            test_file: test_file.to_path_buf(),
            results: BTreeMap::new(),
            wiped: HashSet::new(),
            labels: HashMap::new(),
            load: None,
            provided: HashMap::new(),
            load_failed: false,
        })
    }

    /// 表の位置 `index` のファイルの、保存する形のパス。
    fn stored(&self, index: usize) -> PathBuf {
        stored_path(&self.root, self.keys.path(index))
    }

    /// 通過記録のキーを、(ファイルの位置, 行) にする。通過記録を置いた行のキーでないものは除く。
    fn positions(&self, hits: &[u32]) -> impl Iterator<Item = (usize, u32)> + '_ {
        let mut places = self.keys.places();
        let mut sorted = hits.to_vec();
        sorted.sort_unstable();
        sorted.into_iter().filter_map(move |key| places.place(key))
    }

    /// 準備ファイルの読み込み中に通った行が届いた(ワーカーを起動するたび)。
    pub fn bootstrap_hits(&mut self, hits: &[u32]) {
        let found: Vec<(usize, u32)> = self.positions(hits).collect();
        self.bootstrap.get_or_insert_default().extend(found);
    }

    /// ワーカーに渡したファイルの位置 `file` の、テストファイル `test_file` の読み込み中に通った行が届いた。
    pub fn load_hits(&mut self, file: usize, test_file: &Path, hits: &[u32]) {
        let found: Vec<(usize, u32)> = self.positions(hits).collect();
        self.changes(file, test_file)
            .load
            .get_or_insert_default()
            .extend(found);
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
    /// `result` が届いた。`id` は、組を含むテストの ID。
    pub fn result(
        &mut self,
        file: usize,
        test_file: &Path,
        test: &RunTest,
        id: String,
        result: &CaseResult,
    ) {
        let load_failed = result
            .failures
            .iter()
            .any(|failure| failure.kind == FailureKind::Load);
        if matches!(test.cases, RunCases::From(_)) && result.case.is_none() {
            // 組を作れなかった: 関数が失敗を返したなら、呼ぶ間に通った行は、組を作れたときと同じく関数の記録に
            // する(割合には含めない)。止まったか読み込めなかったなら、通過記録は届いていない
            let stopped = result.unrecorded
                || result.failures.iter().any(|failure| {
                    matches!(
                        failure.kind,
                        FailureKind::Timeout | FailureKind::Crash | FailureKind::Load
                    )
                });
            let found: Vec<(usize, u32)> = self.positions(&result.hits).collect();
            let changes = self.changes(file, test_file);
            changes.load_failed |= load_failed;
            changes.wiped.insert(test.id.clone());
            if !stopped {
                changes
                    .provided
                    .entry(test.id.clone())
                    .or_default()
                    .extend(found);
            }
            return;
        }
        let mut positions = Vec::with_capacity(result.hits.len());
        let mut places = self.keys.places();
        for &key in &result.hits {
            if let Some(position) = places.place(key) {
                positions.push(position);
                let word = (key / 64) as usize;
                if self.covered.len() <= word {
                    self.covered.resize(word + 1, 0);
                }
                self.covered[word] |= 1 << (key % 64);
            }
        }
        positions.sort_unstable();
        positions.dedup();
        // データの準備の失敗では、テストは実行されていない(空のカバレッジは「どの行も通らない」と区別できない)。
        // PBT のテストの種別 data の失敗(assume で捨てた試行が多すぎる)は、試行を実行している
        let lost = result.unrecorded
            || result.failures.iter().any(|failure| match failure.kind {
                FailureKind::Timeout | FailureKind::Crash | FailureKind::Load => true,
                FailureKind::Data => result.seed.is_none(),
                _ => false,
            });
        let changes = self.changes(file, test_file);
        changes.load_failed |= load_failed;
        if lost {
            changes.results.insert(id, None);
        } else {
            changes.results.insert(id, Some(positions));
        }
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

    /// 集計に出す行カバレッジ。
    pub fn summary(&self) -> CoverageSummary {
        CoverageSummary {
            lines_total: self.keys.lines_total(),
            lines_covered: self.covered.iter().map(|w| u64::from(w.count_ones())).sum(),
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

    fn write(&mut self, changes: &Changes) -> Result<(), (PathBuf, io::Error)> {
        let test_file = stored_path(&self.root, &changes.test_file);
        let mut saved = store::load(&self.dir, &test_file);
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
                .retain(|id, _| self.known_function(&changes.test_file, id));
            saved
                .labels
                .retain(|id, _| self.known_function(&changes.test_file, id));
        }
        for (function, labels) in &changes.labels {
            saved.labels.insert(function.clone(), labels.clone());
        }
        for function in &changes.wiped {
            saved.labels.remove(function);
        }
        // 表の位置を、保存してあった表の位置に付け替える(無いファイルは表に足す)
        let mut table: HashMap<PathBuf, u32> = saved
            .paths
            .iter()
            .enumerate()
            .map(|(index, path)| (path.clone(), index as u32))
            .collect();
        let mut mapped: HashMap<usize, u32> = HashMap::new();
        let mut map = |positions: &mut dyn Iterator<Item = (usize, u32)>,
                       saved: &mut store::Compact| {
            let mut entries: Vec<(u32, u32)> = positions
                .map(|(index, line)| {
                    let at = *mapped.entry(index).or_insert_with(|| {
                        let path = self.stored(index);
                        *table.entry(path.clone()).or_insert_with(|| {
                            saved.paths.push(path);
                            (saved.paths.len() - 1) as u32
                        })
                    });
                    (at, line)
                })
                .collect();
            entries.sort_unstable();
            entries
        };
        for (id, result) in &changes.results {
            match result {
                Some(positions) => {
                    let lines = map(&mut positions.iter().copied(), &mut saved);
                    saved.tests.insert(
                        id.clone(),
                        store::Entry {
                            version: self.version.clone(),
                            marked: false,
                            lines,
                        },
                    );
                }
                None => {
                    saved.tests.remove(id);
                }
            }
        }
        if changes.load_failed {
            saved.loads.remove(&self.version);
        } else if let Some(load) = &changes.load {
            let mut lines = map(&mut load.iter().copied(), &mut saved);
            // 同じ版の前の記録とは合わせる(同じ内容を読み込んだもの)
            if let Some(before) = saved.loads.remove(&self.version) {
                lines.extend(before);
                lines.sort_unstable();
                lines.dedup();
            }
            saved.loads.insert(self.version.clone(), lines);
        }
        // 読み込みの記録は、それを取った版のテストが残っている間だけ持つ
        let used: HashSet<&str> = saved.tests.values().map(|e| e.version.as_str()).collect();
        saved
            .loads
            .retain(|version, _| used.contains(version.as_str()));
        for (function, provided) in &changes.provided {
            let lines = map(&mut provided.iter().copied(), &mut saved);
            saved.provided.insert(
                function.clone(),
                store::Outside {
                    version: self.version.clone(),
                    lines,
                },
            );
        }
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

    /// テストファイル `test_file` に、テスト関数 `function` が今もあるか。
    fn known_function(&self, test_file: &Path, function: &str) -> bool {
        self.known
            .get(test_file)
            .is_some_and(|tests| tests.iter().any(|t| t.id == function))
    }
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
