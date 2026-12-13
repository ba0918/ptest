//! `--coverage` の実行で届いたテストの通過記録を、テストファイルごとにまとめて保存する。
//!
//! テストファイルの結果が全て出たら([`Saving::file_done`])、前回の内容に今回の分を反映して書く。実行の
//! 終わりには([`Saving::finish`])、まだ書いていないテストファイルを、結果が出たテストの分だけ反映して書く。
//!
//! - 成功したテストと失敗したテストは、今回の分で置き換える。タイムアウト、異常終了、読み込みの失敗、
//!   データの準備の失敗になったテストは、前回の分を消す。結果の出なかったテストは、前回の分を残す。
//! - テストファイルに今は無いテストと組の、前回の分は消す。`#[CasesFrom]` のテストは、組が分かったら、今の
//!   組に無いキーの前回の分を消す。組に分かれない結果になったら、全ての組の前回の分を消す。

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

/// 保存するもの。
pub struct Saving<'a> {
    dir: PathBuf,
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
    load: Option<std::collections::BTreeSet<(usize, u32)>>,
    /// `#[CasesFrom]` のテスト関数の ID ごとの、関数を呼ぶ間に通った行。
    provided: HashMap<String, std::collections::BTreeSet<(usize, u32)>>,
}

impl<'a> Saving<'a> {
    /// プロジェクトのルート `root` の置き場所を作り、書き込めるかを確かめる。作れないか書き込めなければ
    /// エラー(テストを始める前に分かるようにする)。
    pub fn new(
        root: &Path,
        keys: KeyMap,
        known: &'a HashMap<PathBuf, Vec<KnownTest>>,
    ) -> io::Result<Saving<'a>> {
        let dir = store::dir(root);
        crate::library::reject_link(&dir)?;
        fs::create_dir_all(&dir)?;
        store::check_writable(&dir)?;
        Ok(Saving {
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
        })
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
        if matches!(test.cases, RunCases::From(_)) && result.case.is_none() {
            changes.wiped.insert(test.id.clone());
        } else if lost {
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

    /// まだ書いていない全てのテストファイルを書く。書けなかったものがあれば、最初のもの。
    pub fn finish(&mut self) -> Result<(), (PathBuf, io::Error)> {
        let mut first = Ok(());
        for changes in std::mem::take(&mut self.pending).into_values() {
            let written = self.write(&changes);
            if first.is_ok() {
                first = written;
            }
        }
        first
    }

    /// プロジェクトのテストファイル(絞り込みの前)に今は無いテストファイルの、保存したカバレッジを消す
    /// (名前を替えたか消したテストファイルの分が、残って読まれないようにする)。
    pub fn forget_removed(&self) -> io::Result<()> {
        store::keep_only(&self.dir, self.known.keys().map(PathBuf::as_path))
    }

    /// 集計に出す行カバレッジ。
    pub fn summary(&self) -> CoverageSummary {
        CoverageSummary {
            lines_total: self.keys.lines_total(),
            lines_covered: self.covered.iter().map(|w| u64::from(w.count_ones())).sum(),
        }
    }

    fn write(&self, changes: &Changes) -> Result<(), (PathBuf, io::Error)> {
        let mut saved = store::load(&self.dir, &changes.test_file);
        if !saved.tests.is_empty()
            && let Some(known) = self.known.get(&changes.test_file)
        {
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
        }
        // 表の位置を、保存してあった表の位置に付け替える(無いファイルは表に足す)
        let mut table: HashMap<PathBuf, u32> = saved
            .paths
            .iter()
            .enumerate()
            .map(|(index, path)| (path.clone(), index as u32))
            .collect();
        let mut mapped: HashMap<usize, u32> = HashMap::new();
        for (id, result) in &changes.results {
            match result {
                Some(positions) => {
                    let entries = positions
                        .iter()
                        .map(|&(index, line)| {
                            let at = *mapped.entry(index).or_insert_with(|| {
                                let path = self.keys.path(index);
                                *table.entry(path.to_path_buf()).or_insert_with(|| {
                                    saved.paths.push(path.to_path_buf());
                                    (saved.paths.len() - 1) as u32
                                })
                            });
                            (at, line)
                        })
                        .collect();
                    saved.tests.insert(id.clone(), entries);
                }
                None => {
                    saved.tests.remove(id);
                }
            }
        }
        store::save(&self.dir, &saved).map_err(|error| (changes.test_file.clone(), error))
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
