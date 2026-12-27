//! 集めた情報から実行前のエラーを判定し、対象のテストを選ぶ。

mod attributes;
mod lookalikes;
mod select;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::discovery::collect::{Facts, Placement, TestInfo};
use crate::discovery::files::WalkError;
use crate::discovery::{DiscoveredFile, Discovery, FileContent};
use crate::problem::{Location, Notice, Problem, ProblemKind, path_text};

/// 引数で指定した絞り込み。
#[derive(Debug, Clone, Copy)]
pub struct Selection<'a> {
    /// 引数に指定したパス(プロジェクトのルートからの相対パスか絶対パス)。
    pub paths: &'a [PathBuf],
    /// `--filter` の文字列。
    pub filter: Option<&'a str>,
}

/// 対象のテスト1件。`#[Cases]` のテストは組ごとに1件、`#[CasesFrom]` のテストは1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedTest {
    /// テストの ID(組ごとのテストは `[キー]` 付き)。
    pub id: String,
    /// 表示名。
    pub name: String,
    /// テスト関数のあるファイル(出力に使う形)。
    pub file: PathBuf,
    /// `function` キーワードのある行。
    pub line: u32,
    /// 掛かる `#[BeforeEach]` の関数(名前空間込み)。実行される順。
    pub before_each: Vec<String>,
    pub isolated: bool,
    pub skip_reason: Option<String>,
    /// `#[CasesFrom]` の関数名。
    pub cases_from: Option<String>,
}

/// 実行前のエラーを全て判定する。エラーが無ければ、対象のテストをファイルの順、書いた順に返す。
pub fn check(
    root: &Path,
    test_dirs: &[PathBuf],
    discovery: &Discovery,
    selection: &Selection<'_>,
) -> Result<Vec<SelectedTest>, Vec<Problem>> {
    check_and_select(root, test_dirs, discovery, selection, |file| {
        selected_tests(file)
            .into_iter()
            .filter(|test| selection.filter.is_none_or(|f| test.id.contains(f)))
    })
}

fn check_and_select<T, I: IntoIterator<Item = T>>(
    root: &Path,
    test_dirs: &[PathBuf],
    discovery: &Discovery,
    selection: &Selection<'_>,
    select_file: impl Fn(&DiscoveredFile) -> I,
) -> Result<Vec<T>, Vec<Problem>> {
    let mut problems = syntax_problems(discovery);
    let has_syntax_errors = !problems.is_empty();
    problems.extend(duplicate_problems(discovery));
    for (file, facts) in parsed(discovery) {
        problems.extend(attributes::attribute_problems(file, facts));
    }
    problems.extend(lookalikes::unknown_ptest_problems(discovery));
    // 読めないファイルがあると宣言されたクラスが分からないので、誤りと決められない
    if !has_syntax_errors {
        problems.extend(lookalikes::lookalike_problems(discovery));
    }
    let (scopes, path_problems) = select::scopes(root, test_dirs, selection.paths);
    let has_path_problems = !path_problems.is_empty();
    problems.extend(path_problems);
    let selected: Vec<T> = discovery
        .files
        .iter()
        .filter(|file| scopes.is_empty() || scopes.iter().any(|s| s.contains(&file.file)))
        .flat_map(select_file)
        .collect();
    let narrowed = !selection.paths.is_empty() || selection.filter.is_some();
    if narrowed && selected.is_empty() && !has_syntax_errors && !has_path_problems {
        problems.push(nothing_selected(selection));
    }
    if problems.is_empty() {
        Ok(selected)
    } else {
        sort_problems(&mut problems);
        Err(problems)
    }
}

/// `ptest run` で実行するファイル1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFile {
    /// 出力に使う形のパス。
    pub path: PathBuf,
    /// ワーカーが読み込む絶対パス。
    pub absolute: PathBuf,
    /// 対象のテスト関数。書いた順。
    pub tests: Vec<RunTest>,
}

/// `ptest run` の対象のテスト関数1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunTest {
    /// テストの ID(`[キー]` なし)。名前空間込みの関数名でもある。
    pub id: String,
    pub name: String,
    /// `function` キーワードのある行。
    pub line: u32,
    /// 掛かる `#[BeforeEach]` の関数(名前空間込み)。実行される順。
    pub before_each: Vec<String>,
    /// `#[Throws]` の、解決したクラス名。
    pub throws: Option<String>,
    pub skip_reason: Option<String>,
    /// `#[Isolated]` の属性の行。
    pub isolated: Option<u32>,
    pub cases: RunCases,
    /// PBT のテストなら、その試行の数の指定。
    pub property: Option<Property>,
}

impl RunTest {
    /// テストの件数の初めの値。`#[CasesFrom]` のテストは、組が分かるまで1件と数える。
    pub fn initial_count(&self) -> usize {
        match &self.cases {
            RunCases::Listed { selected, .. } => selected.len(),
            RunCases::None | RunCases::From(_) => 1,
        }
    }
}

/// PBT のテストの、試行の数の指定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Property {
    /// `#[Runs]` の数。無ければ `None`(設定の `pbt_runs` を使う)。
    pub runs: Option<u64>,
}

/// テスト関数の組。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunCases {
    None,
    /// `#[Cases]`。`labels` は全ての組の `[キー]` の中身、`selected` は対象の組の位置。
    Listed {
        labels: std::sync::Arc<[String]>,
        selected: Vec<usize>,
    },
    /// `#[CasesFrom]` の関数名(書かれたまま)。
    From(String),
}

/// `ptest list` と同じ検査を行い、対象の組をテスト関数ごとにまとめて返す。
pub fn check_for_run(
    root: &Path,
    test_dirs: &[PathBuf],
    discovery: &Discovery,
    selection: &Selection<'_>,
) -> Result<Vec<RunFile>, Vec<Problem>> {
    check_and_select(root, test_dirs, discovery, selection, |file| {
        run_file(file, selection.filter)
    })
}

pub(crate) fn run_file(file: &DiscoveredFile, filter: Option<&str>) -> Option<RunFile> {
    let tests: Vec<RunTest> = file
        .tests()
        .into_iter()
        .filter_map(|test| run_test(test, filter))
        .collect();
    (!tests.is_empty()).then(|| RunFile {
        path: file.file.path.clone(),
        absolute: file.file.absolute.clone(),
        tests,
    })
}

/// テスト関数を、`--filter` で絞り込んで実行の形にする。対象の組が無ければ `None`。
fn run_test(test: TestInfo, filter: Option<&str>) -> Option<RunTest> {
    let cases = match (test.cases, test.cases_from) {
        (Some(labels), _) => {
            let selected: Vec<usize> = labels
                .iter()
                .enumerate()
                .filter(|(_, label)| {
                    filter.is_none_or(|f| format!("{}[{label}]", test.id).contains(f))
                })
                .map(|(index, _)| index)
                .collect();
            if selected.is_empty() {
                return None;
            }
            RunCases::Listed {
                labels: labels.into(),
                selected,
            }
        }
        (None, _) if filter.is_some_and(|f| !test.id.contains(f)) => return None,
        (None, Some(function)) => RunCases::From(function),
        (None, None) => RunCases::None,
    };
    Some(RunTest {
        id: test.id,
        name: test.name,
        line: test.line,
        before_each: test.before_each,
        throws: test.throws,
        skip_reason: test.skip_reason,
        isolated: test.isolated,
        cases,
        property: test.pbt.then(|| Property {
            runs: test.runs.and_then(|n| u64::try_from(n).ok()),
        }),
    })
}

fn nothing_selected(selection: &Selection<'_>) -> Problem {
    let mut given = Vec::new();
    if !selection.paths.is_empty() {
        let paths: Vec<String> = selection.paths.iter().map(|p| path_text(p)).collect();
        given.push(format!("path {}", paths.join(", ")));
    }
    if let Some(filter) = selection.filter {
        given.push(format!("--filter {filter}"));
    }
    let message = format!(
        "No tests match {}. Check the path or --filter (--filter matches a case-sensitive substring of the test ID).",
        given.join(" and ")
    );
    Problem::new(ProblemKind::Filter, message, Vec::new())
}

fn location(file: &DiscoveredFile, line: u32) -> Location {
    Location {
        file: file.file.path.clone(),
        line,
    }
}

fn parsed(discovery: &Discovery) -> impl Iterator<Item = (&DiscoveredFile, &Facts)> {
    parsed_files(&discovery.files)
}

fn parsed_files(files: &[DiscoveredFile]) -> impl Iterator<Item = (&DiscoveredFile, &Facts)> {
    files.iter().filter_map(|file| match &file.content {
        FileContent::Parsed(facts) => Some((file, facts)),
        FileContent::Syntax(_)
        | FileContent::NotUtf8 { .. }
        | FileContent::PathNotUtf8
        | FileContent::Unreadable(_) => None,
    })
}

fn syntax_problems(discovery: &Discovery) -> Vec<Problem> {
    let mut problems: Vec<Problem> = discovery.walk_errors.iter().map(walk_problem).collect();
    problems.extend(discovery.files.iter().filter_map(content_problem));
    problems
}

/// 読めなかったディレクトリの構文エラー。
pub(crate) fn walk_problem(error: &WalkError) -> Problem {
    let message = format!(
        "Cannot read directory {} ({}). Check read permissions.",
        path_text(&error.path),
        error.message
    );
    Problem::new(ProblemKind::Syntax, message, Vec::new())
}

/// 解析できなかったファイルの構文エラー。解析できたファイルでは `None`。
pub(crate) fn content_problem(file: &DiscoveredFile) -> Option<Problem> {
    let path = path_text(&file.file.path);
    let problem = match &file.content {
        FileContent::Parsed(_) => return None,
        FileContent::Syntax(error) => Problem::new(
            ProblemKind::Syntax,
            format!(
                "Cannot parse {path} ({}). Fix the PHP syntax.",
                error.message
            ),
            vec![location(file, error.line)],
        ),
        FileContent::NotUtf8 { line } => Problem::new(
            ProblemKind::Syntax,
            format!(
                "{path} contains invalid UTF-8. Save the file as UTF-8. Use escapes such as \\xE9 for non-UTF-8 bytes in strings."
            ),
            vec![location(file, *line)],
        ),
        FileContent::PathNotUtf8 => Problem::new(
            ProblemKind::Syntax,
            format!("Path {path} is not valid UTF-8. Use UTF-8 file and directory names."),
            vec![location(file, 1)],
        ),
        FileContent::Unreadable(error) => Problem::new(
            ProblemKind::Syntax,
            format!("Cannot read {path} ({error}). Check read permissions and any symlink target."),
            vec![location(file, 1)],
        ),
    };
    Some(problem)
}

/// 2か所以上で、読み込み時に宣言されうる名前1つ(関数どうし、クラスなどどうし)。
struct Duplicate {
    /// 名前の種類(出力に使う)。
    what: &'static str,
    /// 最初に書かれた形の名前。
    name: String,
    /// 全ての場所。テストのディレクトリの中、`sources` の中の順。
    locations: Vec<Location>,
    /// テストのディレクトリの中の場所の数。
    in_tests: usize,
}

/// テストのディレクトリと `sources` の中の、名前の重複の全て。
fn duplicates(discovery: &Discovery) -> Vec<Duplicate> {
    let mut functions: HashMap<String, Duplicate> = HashMap::new();
    let mut class_likes: HashMap<String, Duplicate> = HashMap::new();
    let declared = |placement: Placement| placement != Placement::InFunctionBody;
    let in_tests = parsed(discovery).map(|pair| (pair, true));
    let in_sources = parsed_files(&discovery.source_files).map(|pair| (pair, false));
    for ((file, facts), is_test_dir) in in_tests.chain(in_sources) {
        let add = |names: &mut HashMap<String, Duplicate>, what, name: &str, line: u32| {
            let entry = names
                .entry(name.to_ascii_lowercase())
                .or_insert_with(|| Duplicate {
                    what,
                    name: name.to_owned(),
                    locations: Vec::new(),
                    in_tests: 0,
                });
            entry.locations.push(location(file, line));
            entry.in_tests += usize::from(is_test_dir);
        };
        for function in facts.functions.iter().filter(|f| declared(f.placement)) {
            add(
                &mut functions,
                "function",
                &function.qualified_name,
                function.line,
            );
        }
        for class in facts.class_likes.iter().filter(|c| declared(c.placement)) {
            add(
                &mut class_likes,
                "class, interface, trait or enum name",
                &class.qualified_name,
                class.line,
            );
        }
    }
    functions
        .into_values()
        .chain(class_likes.into_values())
        .filter(|d| d.locations.len() > 1)
        .collect()
}

/// テストのディレクトリの中どうしと、テストのディレクトリと `sources` の間の、名前の重複。
fn duplicate_problems(discovery: &Discovery) -> Vec<Problem> {
    duplicates(discovery)
        .into_iter()
        .filter(|d| d.in_tests > 0)
        .map(|Duplicate { what, name, locations, in_tests }| {
            let count = locations.len();
            let message = if in_tests == count {
                format!(
                    "{what} {name} is declared in {count} places. Use separate namespaces or rename the declarations."
                )
            } else {
                format!(
                    "{what} {name} is declared in {count} places across test directories and sources. Load order can affect test results. Use a separate namespace or rename the test declaration."
                )
            };
            Problem::new(ProblemKind::DuplicateName, message, locations)
        })
        .collect()
}

/// `sources` の中どうしの、名前の重複の通知。最初の場所の順。全ての宣言が1つのファイルの中にある名前(`if` の両側
/// など)は、そのファイルだけを読み込んでもぶつからないので、除く。
pub fn duplicate_source_notices(discovery: &Discovery) -> Vec<Notice> {
    let mut found: Vec<Duplicate> = duplicates(discovery)
        .into_iter()
        .filter(|d| d.in_tests == 0)
        .filter(|d| d.locations.iter().any(|l| l.file != d.locations[0].file))
        .collect();
    found.sort_by(|a, b| (&a.locations, a.what).cmp(&(&b.locations, b.what)));
    found
        .into_iter()
        .map(|Duplicate { what, name, locations, .. }| Notice {
            kind: "duplicate_source_name",
            message: format!(
                "{what} {name} is declared in {} places in sources. Test files that run in the same php worker can load only one of them, so results can depend on the order of the test files. Set isolate_files = true to run each test file in its own worker, or leave out the unused declarations with sources_exclude.",
                locations.len()
            ),
            locations,
        })
        .collect()
}

/// 種類の順、最初の場所の順に並べる。
pub(crate) fn sort_problems(problems: &mut [Problem]) {
    problems.sort_by(|a, b| {
        let key = |p: &Problem| {
            (
                p.kind,
                p.locations
                    .first()
                    .map(|l| (l.file.as_os_str().as_encoded_bytes().to_vec(), l.line)),
                p.message.clone(),
            )
        };
        key(a).cmp(&key(b))
    });
}

/// ファイルのテストを、対象のテストの形にする。
fn selected_tests(file: &DiscoveredFile) -> Vec<SelectedTest> {
    file.tests()
        .into_iter()
        .flat_map(|test| {
            let row = |id: String| SelectedTest {
                id,
                name: test.name.clone(),
                file: file.file.path.clone(),
                line: test.line,
                before_each: test.before_each.clone(),
                isolated: test.isolated.is_some(),
                skip_reason: test.skip_reason.clone(),
                cases_from: test.cases_from.clone(),
            };
            match &test.cases {
                Some(labels) => labels
                    .iter()
                    .map(|label| row(format!("{}[{label}]", test.id)))
                    .collect(),
                None => vec![row(test.id.clone())],
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
