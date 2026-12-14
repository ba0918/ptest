//! テストの選び方: 保存したカバレッジと版、今の内容から、影響を受けうるテストを選ぶ。ファイルは読まない。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::version::{Current, Version};
use crate::problem::path_text;

/// 通ったファイル(保存する形のパス)ごとの、そのファイルで通った行。パスは、同じファイルのもので共有する。
/// 同じファイルが2回以上現れてもよい。
pub type Hits = Vec<(Arc<Path>, Box<[u32]>)>;

/// 保存したテスト1件(組ごとのテストは組ごと)のカバレッジ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTest {
    /// テストファイル(保存する形のパス)。
    pub test_file: PathBuf,
    /// テストの ID(組ごとのテストは `[キー]` 付き)。
    pub id: String,
    /// 版の名前。
    pub version: String,
    /// 計装されないまま実行されたファイルがあった実行で取ったか。
    pub marked: bool,
    /// 通ったファイル(保存する形のパス)と行。
    pub hits: Hits,
}

/// テストの外で通った行の記録。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// 記録を取ったときの版の名前(通った行を関数とファイルに当てるのに使う)。
    pub version: String,
    pub hits: Hits,
}

/// 保存してあるもの。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Saved {
    pub tests: Vec<SavedTest>,
    /// 版の名前ごとの版。読めた版だけ。
    pub versions: HashMap<String, Version>,
    /// 準備ファイルの読み込み中に通った行。それを取った実行の版の名前ごと。
    pub bootstrap: HashMap<String, Hits>,
    /// (テストファイル, それを取った実行の版の名前) ごとの、読み込み中に通った行。
    pub loads: HashMap<(PathBuf, String), Hits>,
    /// (テストファイル, `#[CasesFrom]` のテスト関数の ID) ごとの、関数を呼ぶ間に通った行。
    pub provided: HashMap<(PathBuf, String), Record>,
    /// (テストファイル, `#[CasesFrom]` のテスト関数の ID) ごとの、最後に実行したときの組の `[キー]` の中身。
    pub labels: HashMap<(PathBuf, String), Vec<String>>,
}

/// 選ぶ単位: テスト関数1つ(`#[Cases]` のテストは組1つ)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// テストファイル(保存する形のパス)。
    pub test_file: PathBuf,
    /// テスト関数の ID(`[キー]` なし)。
    pub function: String,
    /// `#[Cases]` の組なら、その `[キー]` 付きの ID。`#[CasesFrom]` のテストなら `None`(全ての組を1つとして選ぶ)。
    pub case: Option<String>,
    /// `#[CasesFrom]` のテストか。
    pub cases_from: bool,
}

/// `#[CasesFrom]` だけは組をまとめて選ぶ。以前の組なしの記録とは区別する。
#[derive(PartialEq, Eq, Hash)]
enum Unit<'a> {
    Exact(&'a str),
    From(&'a str),
}

fn coverage_index(saved: &Saved) -> HashMap<(&Path, Unit<'_>), Vec<&SavedTest>> {
    let mut index: HashMap<(&Path, Unit<'_>), Vec<&SavedTest>> = HashMap::new();
    for test in &saved.tests {
        if !saved.versions.contains_key(&test.version) {
            continue;
        }
        let file = test.test_file.as_path();
        index
            .entry((file, Unit::Exact(&test.id)))
            .or_default()
            .push(test);
        if let Some((function, _)) = test.id.split_once('[') {
            index
                .entry((file, Unit::From(function)))
                .or_default()
                .push(test);
        }
    }
    index
}

impl Candidate {
    fn unit(&self) -> Unit<'_> {
        match &self.case {
            Some(id) => Unit::Exact(id),
            None if self.cases_from => Unit::From(&self.function),
            None => Unit::Exact(&self.function),
        }
    }
}

/// 影響が無くても選ぶテスト。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Always {
    /// 前回の `ptest run` で失敗したテストの ID(組ごとのテストは `[キー]` 付き)。
    pub failed: HashSet<String>,
    /// 保存した seed のある PBT のテストの ID。
    pub seeded: HashSet<String>,
}

/// 選んだ結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// 単位ごとに、選んだか。
    pub selected: Vec<bool>,
    /// 全件に戻ったときの理由。
    pub full_reason: Option<String>,
    /// 変わったと判定した関数の数(本体が変わった関数)。
    pub changed_functions: usize,
    /// 関数の本体の外が変わったと判定したファイルの数。
    pub changed_files: usize,
}

/// 版1つと今の内容の違い。
#[derive(Debug, Default)]
struct Diff {
    /// 本体が変わった関数(パス、名前)。版の中で通過記録を持つものだけ。
    bodies: HashMap<PathBuf, HashSet<String>>,
    /// 関数の本体の外が変わったファイル。
    outside: BTreeSet<PathBuf>,
    /// 名前でたどって、どこかを通ったテストを選ぶファイル(関数の本体の外が変わったファイルを含む)。
    reached: HashSet<PathBuf>,
    /// 名前でたどって、全てのテストを選ぶテストファイル。
    test_files: HashSet<PathBuf>,
    /// 変わったテストファイル。
    changed_tests: HashSet<PathBuf>,
    /// 名前を1つも宣言していない、関数の本体の外が変わったファイル(全件に戻る)。
    nameless: Option<PathBuf>,
}

impl Diff {
    /// 版 `version` で、`path` の `lines` の行のどれかを通ったことが、この違いに当たるか。
    fn hit(&self, version: &Version, path: &Path, lines: &[u32]) -> bool {
        if lines.is_empty() {
            return false;
        }
        if self.reached.contains(path) {
            return true;
        }
        // 本体が変わった関数の無いファイルは、行を見ない
        let Some(names) = self.bodies.get(path) else {
            return false;
        };
        version.sources.get(path).is_some_and(|entry| {
            entry
                .functions
                .iter()
                .filter(|f| names.contains(&f.name))
                .any(|f| lines.iter().any(|&line| f.first <= line && line <= f.last))
        })
    }
}

/// `version`(関数の範囲)で読んだ `hits` が、`diff`(`version` とは別の版と今の違いでもよい)に当たるか。
/// 関数は名前で対応させる。
fn record_hits(diff: &Diff, version: &Version, hits: &Hits) -> bool {
    if diff.reached.is_empty() && diff.bodies.is_empty() {
        return false;
    }
    hits.iter()
        .any(|(path, lines)| diff.hit(version, path, lines))
}

/// PHP の版の major と minor。読めなければ `None`。
fn minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor_text = parts.next()?;
    let digits = minor_text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(minor_text.len());
    Some((major, minor_text[..digits].parse().ok()?))
}

/// 版 `old` と今 `current` の違い。
fn diff(old: &Version, current: &Current) -> Diff {
    let now = &current.version;
    let mut found = Diff::default();
    let paths: BTreeSet<&PathBuf> = old.sources.keys().chain(now.sources.keys()).collect();
    for path in paths {
        match (old.sources.get(path), now.sources.get(path)) {
            (Some(before), Some(after)) => {
                let mut outside = before.outside != after.outside;
                for function in &before.functions {
                    let Some(now) = after.functions.iter().find(|f| f.name == function.name) else {
                        // 関数の削除は、関数の本体の外の変更
                        outside = true;
                        continue;
                    };
                    if now.body == function.body {
                        continue;
                    }
                    if function.recorded {
                        found
                            .bodies
                            .entry(path.clone())
                            .or_default()
                            .insert(function.name.clone());
                    } else {
                        // 通過記録の無い関数は、どのテストも通ったことにならない
                        outside = true;
                    }
                }
                if outside {
                    found.outside.insert(path.clone());
                }
            }
            // 足したファイルと消したファイル
            _ => {
                found.outside.insert(path.clone());
            }
        }
    }
    for (path, entry) in &now.tests {
        if entry.test_file
            && old
                .tests
                .get(path)
                .is_none_or(|before| before.hash != entry.hash || !before.test_file)
        {
            found.changed_tests.insert(path.clone());
        }
    }
    // 消したテストファイル(宣言していたクラスの名前は、版の中のものでたどる)
    for (path, entry) in &old.tests {
        if entry.test_file && !now.tests.contains_key(path) {
            found.changed_tests.insert(path.clone());
        }
    }
    follow_names(old, current, &mut found);
    found
}

/// 関数の本体の外が変わったファイルと、変わったテストファイルから、名前でたどる。
fn follow_names(old: &Version, current: &Current, found: &mut Diff) {
    let now = &current.version;
    let names_of = |path: &Path| -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for version in [old, now] {
            if let Some(entry) = version.sources.get(path) {
                names.extend(entry.names.iter().cloned());
            }
            if let Some(entry) = version.tests.get(path) {
                names.extend(entry.names.iter().cloned());
            }
        }
        names
    };
    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut queued: HashSet<String> = HashSet::new();
    for path in &found.outside {
        found.reached.insert(path.clone());
        visited.insert(path.clone());
        let names = names_of(path);
        if names.is_empty() && found.nameless.is_none() {
            found.nameless = Some(path.clone());
        }
        for name in names {
            if queued.insert(name.clone()) {
                queue.push_back(name);
            }
        }
    }
    // 変わったテストファイルが宣言したクラスも、名前でたどる(テストファイルの多くは名前を宣言しないので、
    // 名前の無いファイルの規則は当てない)
    for path in &found.changed_tests {
        visited.insert(path.clone());
        for name in names_of(path) {
            if queued.insert(name.clone()) {
                queue.push_back(name);
            }
        }
    }
    while let Some(name) = queue.pop_front() {
        let word = name.as_bytes();
        for (path, words) in &current.words {
            if !words.all.contains(word) {
                continue;
            }
            let follow = if now.sources.contains_key(path) {
                found.reached.insert(path.clone());
                words.outside.contains(word)
            } else if let Some(entry) = now.tests.get(path) {
                if entry.test_file {
                    found.test_files.insert(path.clone());
                }
                true
            } else {
                false
            };
            if follow && visited.insert(path.clone()) {
                for next in names_of(path) {
                    if queued.insert(next.clone()) {
                        queue.push_back(next);
                    }
                }
            }
        }
    }
}

/// `#[CasesFrom]` のテスト `candidate` の、最後に実行したときの組のどれかにカバレッジが無いか(組の一覧が
/// 保存されていなければ、無いものとする)。`tests` は、そのテストの保存したカバレッジ。
fn lost_case(saved: &Saved, candidate: &Candidate, tests: &[&SavedTest]) -> bool {
    let key = (candidate.test_file.clone(), candidate.function.clone());
    saved.labels.get(&key).is_none_or(|labels| {
        let covered: HashSet<&str> = tests
            .iter()
            .filter_map(|test| test.id.split_once('[')?.1.strip_suffix(']'))
            .collect();
        labels.iter().any(|label| !covered.contains(label.as_str()))
    })
}

/// `candidates` から、影響を受けうるものを選ぶ。`bootstrap` は、設定に準備ファイルがあるか。
pub fn select(
    current: &Current,
    saved: &Saved,
    candidates: &[Candidate],
    always: &Always,
    bootstrap: bool,
) -> Selection {
    let full = |reason: String| Selection {
        selected: vec![true; candidates.len()],
        full_reason: Some(reason),
        changed_functions: 0,
        changed_files: 0,
    };
    let index = coverage_index(saved);
    let covered: Vec<&[&SavedTest]> = candidates
        .iter()
        .map(|candidate| {
            index
                .get(&(candidate.test_file.as_path(), candidate.unit()))
                .map_or(&[][..], Vec::as_slice)
        })
        .collect();
    let used: BTreeSet<&str> = covered
        .iter()
        .copied()
        .flatten()
        .map(|t| t.version.as_str())
        .collect();
    let now = &current.version;
    for name in &used {
        let version = &saved.versions[*name];
        if version.ptest != now.ptest {
            return full(format!(
                "保存したカバレッジを取った ptest の版 {} が、今の版 {} と違います",
                version.ptest, now.ptest
            ));
        }
    }
    for name in &used {
        let version = &saved.versions[*name];
        if minor(&version.php).is_none() || minor(&version.php) != minor(&now.php) {
            return full(format!(
                "保存したカバレッジを取った PHP の版 {} が、今の版 {} と minor 版まで同じではありません",
                version.php, now.php
            ));
        }
    }
    let mut changed_watch: Option<&PathBuf> = None;
    for name in &used {
        let version = &saved.versions[*name];
        let paths: BTreeSet<&PathBuf> = version.watched.keys().chain(now.watched.keys()).collect();
        if let Some(path) = paths
            .into_iter()
            .find(|p| version.watched.get(*p) != now.watched.get(*p))
            && changed_watch.is_none_or(|first| path < first)
        {
            changed_watch = Some(path);
        }
    }
    if let Some(path) = changed_watch {
        return full(format!("見張るファイル {} が変わりました", path_text(path)));
    }
    if !candidates.is_empty() && used.is_empty() {
        return full("保存したカバレッジがありません".to_owned());
    }
    // 準備ファイルの記録は、テストの版ごとに、その版を取った実行のものを使う
    if bootstrap
        && !candidates.is_empty()
        && used.iter().any(|name| !saved.bootstrap.contains_key(*name))
    {
        return full("準備ファイルの読み込みで通った行が保存されていません".to_owned());
    }
    let diffs: BTreeMap<&str, Diff> = used
        .iter()
        .map(|name| (*name, diff(&saved.versions[*name], current)))
        .collect();
    if let Some(path) = diffs.values().filter_map(|d| d.nameless.as_ref()).min() {
        return full(format!(
            "名前を宣言していないファイル {} の関数の外が変わりました",
            path_text(path)
        ));
    }
    // 準備ファイルの記録が当たるかは版ごとに、読み込みと `#[CasesFrom]` の記録は (テストファイル, 版) ごとに、
    // 1回だけ求める
    let booted: HashMap<&str, bool> = used
        .iter()
        .map(|name| {
            let hit = saved
                .bootstrap
                .get(*name)
                .is_some_and(|hits| record_hits(&diffs[name], &saved.versions[*name], hits));
            (*name, hit)
        })
        .collect();
    // テストファイルごとの `#[CasesFrom]` の記録(絞り込みで外したテスト関数のものを含む)
    let mut records_of: HashMap<&Path, Vec<&Record>> = HashMap::new();
    for ((test_file, _), record) in &saved.provided {
        records_of.entry(test_file).or_default().push(record);
    }
    let failed_cases: HashSet<&str> = always
        .failed
        .iter()
        .filter_map(|id| id.split_once('[').map(|(function, _)| function))
        .collect();
    let mut checked_files = HashSet::new();
    let mut selected = vec![false; candidates.len()];
    let mut by_bootstrap = false;
    // テストファイルの読み込みの分か `#[CasesFrom]` の分が当たった、テストファイル(そのテストを全て選ぶ)
    let mut outside_files: HashSet<&Path> = HashSet::new();
    for (index, candidate) in candidates.iter().enumerate() {
        let tests = covered[index];
        if tests.is_empty()
            || tests.iter().any(|t| t.marked)
            || always.seeded.contains(&candidate.function)
            || always.failed.contains(&candidate.function)
            || candidate
                .case
                .as_ref()
                .is_some_and(|id| always.failed.contains(id))
            || candidate.cases_from && failed_cases.contains(candidate.function.as_str())
            || candidate.cases_from && lost_case(saved, candidate, tests)
        {
            selected[index] = true;
        }
        let file = candidate.test_file.as_path();
        for test in tests {
            let name = test.version.as_str();
            let version = &saved.versions[name];
            let diff = &diffs[name];
            if checked_files.insert((file, name)) {
                let load = saved
                    .loads
                    .get(&(candidate.test_file.clone(), test.version.clone()))
                    .is_some_and(|hits| record_hits(diff, version, hits));
                if load
                    || records_of.get(file).into_iter().flatten().any(|record| {
                        saved
                            .versions
                            .get(&record.version)
                            .is_some_and(|at| record_hits(diff, at, &record.hits))
                    })
                {
                    outside_files.insert(file);
                }
            }
            by_bootstrap |= booted[name];
            if diff.changed_tests.contains(&candidate.test_file)
                || diff.test_files.contains(&candidate.test_file)
                || record_hits(diff, version, &test.hits)
                || booted[name]
            {
                selected[index] = true;
            }
        }
    }
    for (index, candidate) in candidates.iter().enumerate() {
        if outside_files.contains(candidate.test_file.as_path()) {
            selected[index] = true;
        }
    }
    if by_bootstrap && selected.iter().all(|s| *s) {
        return full("準備ファイルの読み込み中に通った関数が変わりました".to_owned());
    }
    let functions: HashSet<(&PathBuf, &String)> = diffs
        .values()
        .flat_map(|d| &d.bodies)
        .flat_map(|(path, names)| names.iter().map(move |name| (path, name)))
        .collect();
    let files: HashSet<&PathBuf> = diffs.values().flat_map(|d| &d.outside).collect();
    Selection {
        selected,
        full_reason: None,
        changed_functions: functions.len(),
        changed_files: files.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(ptest: &str, php: &str) -> Version {
        Version {
            ptest: ptest.to_owned(),
            php: php.to_owned(),
            ..Version::default()
        }
    }

    /// 2件のテストのうち、2件目だけを版 `other` で取った保存。
    fn saved(other: Version) -> Saved {
        let mut versions = HashMap::new();
        versions.insert("01".to_owned(), version("0.1.0", "8.5.13"));
        versions.insert("02".to_owned(), other);
        let test = |id: &str, version: &str| SavedTest {
            test_file: PathBuf::from("tests/A.php"),
            id: id.to_owned(),
            version: version.to_owned(),
            marked: false,
            hits: Vec::new(),
        };
        Saved {
            tests: vec![test("T\\a", "01"), test("T\\b", "02")],
            versions,
            ..Saved::default()
        }
    }

    fn chosen(other: Version) -> Selection {
        let current = Current {
            version: version("0.1.0", "8.5.13"),
            ..Current::default()
        };
        let candidate = |id: &str| Candidate {
            test_file: PathBuf::from("tests/A.php"),
            function: id.to_owned(),
            case: None,
            cases_from: false,
        };
        select(
            &current,
            &saved(other),
            &[candidate("T\\a"), candidate("T\\b")],
            &Always::default(),
            false,
        )
    }

    #[test]
    fn a_test_covered_on_another_php_patch_version_does_not_run_every_test() {
        let selection = chosen(version("0.1.0", "8.5.2-dev"));

        assert_eq!(selection.full_reason, None);
        assert_eq!(selection.selected, vec![false, false]);
    }

    #[test]
    fn a_test_covered_on_another_php_minor_version_runs_every_test() {
        let selection = chosen(version("0.1.0", "8.4.13"));

        assert!(selection.full_reason.is_some());
        assert_eq!(selection.selected, vec![true, true]);
    }

    #[test]
    fn a_test_covered_by_another_ptest_version_runs_every_test() {
        let selection = chosen(version("0.2.0", "8.5.13"));

        assert!(selection.full_reason.is_some());
        assert_eq!(selection.selected, vec![true, true]);
    }

    #[test]
    fn php_versions_are_compared_by_major_and_minor_only() {
        assert_eq!(minor("8.5.13-dev"), Some((8, 5)));
        assert_eq!(minor("8.10"), Some((8, 10)));
        assert_eq!(minor("eight"), None);
    }
}
