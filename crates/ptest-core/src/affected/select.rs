//! テストの選び方: 保存したカバレッジと版、今の内容から、影響を受けうるテストを選ぶ。ファイルは読まない。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod diff;
use super::version::{Current, Version};
use crate::problem::path_text;
use diff::{Diff, diff, record_hits};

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
    /// 本体が変わった関数のうち、保存したどの記録も通っていない関数の名前。バイト列の昇順で重複なし。全件に
    /// 戻ったときは空。
    pub unreached: Vec<String>,
}

/// PHP の版 `a` と `b` が、minor 版まで同じか(どちらかが読めなければ違うものとする)。
pub fn same_minor(a: &str, b: &str) -> bool {
    minor(a).is_some() && minor(a) == minor(b)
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

/// 全件実行の理由は ptest、PHP、見張るファイルの順で優先する。
fn incompatible(now: &Version, saved: &Saved, used: &BTreeSet<&str>) -> Option<String> {
    for name in used {
        let version = &saved.versions[*name];
        if version.ptest != now.ptest {
            return Some(format!(
                "saved coverage uses ptest {}, but the current version is {}",
                version.ptest, now.ptest
            ));
        }
    }
    for name in used {
        let version = &saved.versions[*name];
        if minor(&version.php).is_none() || minor(&version.php) != minor(&now.php) {
            return Some(format!(
                "saved coverage uses PHP {}, which differs from {} in major or minor version",
                version.php, now.php
            ));
        }
    }
    let mut changed_watch: Option<&PathBuf> = None;
    for name in used {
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
        return Some(format!("watched file {} changed", path_text(path)));
    }
    None
}

/// `candidates` から、影響を受けうるものを選ぶ。`tests` は、今見つかる全てのテスト関数の ID(パスと
/// `--filter` で絞る前)。`bootstrap` は、設定に準備ファイルがあるか。
pub fn select(
    current: &Current,
    saved: &Saved,
    candidates: &[Candidate],
    tests: &[String],
    always: &Always,
    bootstrap: bool,
) -> Selection {
    let full = |reason: String| Selection {
        selected: vec![true; candidates.len()],
        full_reason: Some(reason),
        changed_functions: 0,
        changed_files: 0,
        unreached: Vec::new(),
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
    if let Some(reason) = incompatible(&current.version, saved, &used) {
        return full(reason);
    }
    if !candidates.is_empty() && used.is_empty() {
        return full("no saved coverage".to_owned());
    }
    // 準備ファイルの記録は、テストの版ごとに、その版を取った実行のものを使う
    if bootstrap
        && !candidates.is_empty()
        && used.iter().any(|name| !saved.bootstrap.contains_key(*name))
    {
        return full("no saved coverage for bootstrap loading".to_owned());
    }
    let diffs: BTreeMap<&str, Diff> = used
        .iter()
        .map(|name| (*name, diff(&saved.versions[*name], current)))
        .collect();
    if let Some(path) = diffs.values().filter_map(|d| d.nameless.as_ref()).min() {
        return full(format!(
            "code outside functions changed in {} without named declarations",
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
        return full("a function executed during bootstrap loading changed".to_owned());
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
        unreached: unreached(current, saved, tests, &functions),
    }
}

/// 本体が変わった関数 `functions`(パス、名前)のうち、保存したどの記録(テスト、テストファイルの読み込み、
/// `#[CasesFrom]` の関数、準備ファイルの読み込み)も通っていない関数の名前。記録の行は、その記録を取ったときの
/// 版の関数の範囲で関数に当てる。今見つかるテスト `tests`(テストファイルの読み込みは今あるテストファイル)の
/// 記録で、選び方と同じく今の ptest の版と PHP の minor 版まで同じ版で取ったものだけを数える。今の内容で計装する
/// 行が1行も無い関数は、どのテストも通らないので数えない。
fn unreached(
    current: &Current,
    saved: &Saved,
    tests: &[String],
    functions: &HashSet<(&PathBuf, &String)>,
) -> Vec<String> {
    if functions.is_empty() {
        return Vec::new();
    }
    let now = &current.version;
    let tests: HashSet<&str> = tests.iter().map(String::as_str).collect();
    let exists = |id: &str| tests.contains(id.split_once('[').map_or(id, |(function, _)| function));
    let test_file = |path: &Path| now.tests.get(path).is_some_and(|entry| entry.test_file);
    let changed_paths: HashSet<&Path> = functions.iter().map(|(path, _)| path.as_path()).collect();
    let records = saved
        .tests
        .iter()
        .filter(|test| exists(&test.id))
        .map(|test| (test.version.as_str(), &test.hits))
        .chain(
            saved
                .loads
                .iter()
                .filter(|((path, _), _)| test_file(path))
                .map(|((_, version), hits)| (version.as_str(), hits)),
        )
        .chain(
            saved
                .provided
                .iter()
                .filter(|((_, id), _)| exists(id))
                .map(|(_, record)| (record.version.as_str(), &record.hits)),
        )
        .chain(
            saved
                .bootstrap
                .iter()
                .map(|(version, hits)| (version.as_str(), hits)),
        );
    let mut reached: HashSet<(&Path, &str)> = HashSet::new();
    for (name, hits) in records {
        let Some(version) = saved
            .versions
            .get(name)
            .filter(|version| version.ptest == now.ptest && same_minor(&version.php, &now.php))
        else {
            continue;
        };
        for (path, lines) in hits {
            if !changed_paths.contains(path.as_ref()) {
                continue;
            }
            let Some(entry) = version.sources.get(path.as_ref()) else {
                continue;
            };
            for function in &entry.functions {
                if lines
                    .iter()
                    .any(|&line| function.first <= line && line <= function.last)
                {
                    reached.insert((path.as_ref(), function.name.as_str()));
                }
            }
        }
    }
    let recorded_now = |path: &PathBuf, name: &String| {
        now.sources.get(path).is_none_or(|entry| {
            entry
                .functions
                .iter()
                .find(|f| &f.name == name)
                .is_none_or(|f| f.recorded)
        })
    };
    let names: BTreeSet<&str> = functions
        .iter()
        .filter(|(path, name)| recorded_now(path, name))
        .filter(|(path, name)| !reached.contains(&(path.as_path(), name.as_str())))
        .map(|(_, name)| name.as_str())
        .collect();
    names.into_iter().map(str::to_owned).collect()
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

    fn candidates() -> [Candidate; 2] {
        ["T\\a", "T\\b"].map(|id| Candidate {
            test_file: PathBuf::from("tests/A.php"),
            function: id.to_owned(),
            case: None,
            cases_from: false,
        })
    }

    fn chosen(other: Version) -> Selection {
        let current = Current {
            version: version("0.1.0", "8.5.13"),
            ..Current::default()
        };
        select(
            &current,
            &saved(other),
            &candidates(),
            &[],
            &Always::default(),
            false,
        )
    }

    #[test]
    fn reordered_functions_use_the_saved_line_ranges_and_current_bodies_by_name() {
        use crate::affected::{shape::FunctionShape, version::SourceEntry};

        let function = |name: &str, line, body| FunctionShape {
            name: name.to_owned(),
            first: line,
            last: line,
            body,
            recorded: true,
            statements: Vec::new(),
            branches: Vec::new(),
        };
        let source = |functions| SourceEntry {
            functions,
            ..SourceEntry::default()
        };
        let mut old = version("0.1.0", "8.5");
        old.sources.insert(
            "src.php".into(),
            source(vec![function("a", 1, 10), function("b", 2, 20)]),
        );
        let mut current = Current {
            version: old.clone(),
            ..Current::default()
        };
        current.version.sources.insert(
            "src.php".into(),
            source(vec![function("b", 1, 21), function("a", 2, 10)]),
        );
        let mut saved = saved(old);
        for (line, test) in (1..).zip(&mut saved.tests) {
            test.version = "02".into();
            test.hits
                .push((Arc::from(Path::new("src.php")), Box::new([line])));
        }
        let selection = select(
            &current,
            &saved,
            &candidates(),
            &[],
            &Always::default(),
            false,
        );
        assert_eq!(selection.changed_functions, 1);
        assert_eq!(selection.selected, [false, true]);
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

    /// 版 `01` の `src.php` の関数 `f`(1 行目)の本体が今は変わっていて、絞った後の候補 `tests/A.php` の
    /// テストはどれも `f` を通らず、候補でない `tests/B.php` のテスト `T\c` だけが、版 `other` で `f` を
    /// 通った保存での選び方。
    fn reached_only_by_a_test_outside_the_candidates_on(other: Version) -> Selection {
        use crate::affected::{shape::FunctionShape, version::SourceEntry};

        let source = |body| SourceEntry {
            functions: vec![FunctionShape {
                name: "f".to_owned(),
                first: 1,
                last: 1,
                body,
                recorded: true,
                statements: Vec::new(),
                branches: Vec::new(),
            }],
            ..SourceEntry::default()
        };
        let mut saved = saved(version("0.1.0", "8.5.13"));
        let mut before = other;
        before.sources.insert("src.php".into(), source(1));
        saved.versions.insert("02".to_owned(), before);
        let mut first = version("0.1.0", "8.5.13");
        first.sources.insert("src.php".into(), source(1));
        saved.versions.insert("01".to_owned(), first);
        for test in &mut saved.tests {
            test.version = "01".into();
        }
        saved.tests.push(SavedTest {
            test_file: PathBuf::from("tests/B.php"),
            id: "T\\c".to_owned(),
            version: "02".to_owned(),
            marked: false,
            hits: vec![(Arc::from(Path::new("src.php")), Box::new([1]))],
        });
        let mut current = Current {
            version: version("0.1.0", "8.5.13"),
            ..Current::default()
        };
        current.version.sources.insert("src.php".into(), source(2));
        let tests = ["T\\a", "T\\b", "T\\c"].map(str::to_owned);
        select(
            &current,
            &saved,
            &candidates(),
            &tests,
            &Always::default(),
            false,
        )
    }

    #[test]
    fn a_test_outside_the_candidates_reaches_a_function_on_a_compatible_version() {
        let selection = reached_only_by_a_test_outside_the_candidates_on(version("0.1.0", "8.5.2"));

        assert_eq!(selection.full_reason, None);
        assert_eq!(selection.unreached, Vec::<String>::new());
    }

    #[test]
    fn a_record_of_another_ptest_or_php_minor_version_does_not_reach_a_function() {
        for other in [version("0.2.0", "8.5.13"), version("0.1.0", "8.4.13")] {
            let selection = reached_only_by_a_test_outside_the_candidates_on(other.clone());

            assert_eq!(selection.full_reason, None, "{other:?}");
            assert_eq!(selection.unreached, ["f"], "{other:?}");
        }
    }

    #[test]
    fn php_versions_are_compared_by_major_and_minor_only() {
        assert_eq!(minor("8.5.13-dev"), Some((8, 5)));
        assert_eq!(minor("8.10"), Some((8, 10)));
        assert_eq!(minor("eight"), None);
    }
}
