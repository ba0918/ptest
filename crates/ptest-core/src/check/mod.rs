//! 集めた情報から実行前のエラーを判定し、対象のテストを選ぶ。

mod attributes;
mod lookalikes;
mod select;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::discovery::collect::{Facts, Placement, TestInfo};
use crate::discovery::files::WalkError;
use crate::discovery::{DiscoveredFile, Discovery, FileContent};
use crate::problem::{Location, Problem, ProblemKind, path_text};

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
        let tests: Vec<RunTest> = file
            .tests()
            .into_iter()
            .filter_map(|test| run_test(test, selection.filter))
            .collect();
        (!tests.is_empty()).then(|| RunFile {
            path: file.file.path.clone(),
            absolute: file.file.absolute.clone(),
            tests,
        })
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
    })
}

fn nothing_selected(selection: &Selection<'_>) -> Problem {
    let mut given = Vec::new();
    if !selection.paths.is_empty() {
        let paths: Vec<String> = selection.paths.iter().map(|p| path_text(p)).collect();
        given.push(format!("パス {}", paths.join("、")));
    }
    if let Some(filter) = selection.filter {
        given.push(format!("--filter {filter}"));
    }
    let message = format!(
        "{} に当たるテストがありません。パスか --filter を直してください(--filter は ID の一部を、大文字と小文字を区別して照合します)。",
        given.join(" と ")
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
        "ディレクトリ {} を読めません({})。読み取りの権限を確認してください。",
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
                "{path} を解析できません({})。PHP の構文を直してください。",
                error.message
            ),
            vec![location(file, error.line)],
        ),
        FileContent::NotUtf8 { line } => Problem::new(
            ProblemKind::Syntax,
            format!(
                "{path} は UTF-8 として正しくないバイトを含んでいます。ファイルを UTF-8 で保存してください。UTF-8 でないバイトが必要な文字列は、\\xE9 のようなエスケープで書いてください。"
            ),
            vec![location(file, *line)],
        ),
        FileContent::PathNotUtf8 => Problem::new(
            ProblemKind::Syntax,
            format!(
                "{path} のパスは UTF-8 として正しくありません。ファイル名とディレクトリ名を UTF-8 にしてください。"
            ),
            vec![location(file, 1)],
        ),
        FileContent::Unreadable(error) => Problem::new(
            ProblemKind::Syntax,
            format!(
                "{path} を読めません({error})。読み取りの権限と、リンクならその先を確認してください。"
            ),
            vec![location(file, 1)],
        ),
    };
    Some(problem)
}

/// 読み込み時に宣言されうる関数どうし、クラスなどどうしの名前の重複。テストのディレクトリの中どうしと、
/// テストのディレクトリと `sources` の間を調べる。`sources` の中どうしは調べない。
fn duplicate_problems(discovery: &Discovery) -> Vec<Problem> {
    /// 名前ごとの、最初に書かれた形の名前と、全ての場所と、そのうちテストのディレクトリの中の場所の数。
    #[derive(Default)]
    struct Declared {
        name: String,
        locations: Vec<Location>,
        in_tests: usize,
    }
    let mut functions: HashMap<String, Declared> = HashMap::new();
    let mut class_likes: HashMap<String, Declared> = HashMap::new();
    let declared = |placement: Placement| placement != Placement::InFunctionBody;
    let in_tests = parsed(discovery).map(|pair| (pair, true));
    let in_sources = parsed_files(&discovery.source_files).map(|pair| (pair, false));
    for ((file, facts), is_test_dir) in in_tests.chain(in_sources) {
        let add = |names: &mut HashMap<String, Declared>, name: &str, line: u32| {
            let entry = names.entry(name.to_ascii_lowercase()).or_default();
            if entry.name.is_empty() {
                entry.name = name.to_owned();
            }
            entry.locations.push(location(file, line));
            entry.in_tests += usize::from(is_test_dir);
        };
        for function in facts.functions.iter().filter(|f| declared(f.placement)) {
            add(&mut functions, &function.qualified_name, function.line);
        }
        for class in facts.class_likes.iter().filter(|c| declared(c.placement)) {
            add(&mut class_likes, &class.qualified_name, class.line);
        }
    }
    let duplicates = |what: &str, names: HashMap<String, Declared>| {
        names
            .into_values()
            .filter(|d| d.locations.len() > 1 && d.in_tests > 0)
            .map(|d| {
                let count = d.locations.len();
                let name = d.name;
                let message = if d.in_tests == count {
                    format!(
                        "{what} {name} が {count} か所で宣言されています。ファイルごとに名前空間を分けるか、名前を変えてください。"
                    )
                } else {
                    format!(
                        "{what} {name} が、テストのディレクトリと sources の {count} か所で宣言されています。どちらが先に読み込まれるかで、テストの結果が変わります。テストのディレクトリの側の名前空間を分けるか、名前を変えてください。"
                    )
                };
                Problem::new(ProblemKind::DuplicateName, message, d.locations)
            })
            .collect::<Vec<_>>()
    };
    let mut problems = duplicates("関数", functions);
    problems.extend(duplicates(
        "クラス、インターフェース、トレイト、enum の名前",
        class_likes,
    ));
    problems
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
mod tests {
    use super::*;
    use crate::discovery::{discover, discover_with_sources};
    use crate::php_version::SyntaxVersion;
    use crate::problem::{Location, ProblemKind};
    use std::fs;
    use std::path::Path;

    struct Project {
        dir: tempfile::TempDir,
    }

    impl Project {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir(dir.path().join("tests")).unwrap();
            Project { dir }
        }

        fn root(&self) -> &Path {
            self.dir.path()
        }

        fn file(self, relative: &str, text: &str) -> Self {
            let path = self.root().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
            self
        }

        /// `relative` は、UTF-8 として正しくないバイトも書けるようにバイト列で受け取る。
        fn file_bytes(self, relative: &[u8], bytes: &[u8]) -> Self {
            use std::os::unix::ffi::OsStrExt;
            let relative = std::ffi::OsStr::from_bytes(relative);
            fs::write(self.root().join(relative), bytes).unwrap();
            self
        }

        fn check(&self, paths: &[&str], filter: Option<&str>) -> Result<Vec<String>, Vec<Problem>> {
            let dirs = [PathBuf::from("tests")];
            let discovery = discover(self.root(), &dirs, SyntaxVersion::Php85).unwrap();
            let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
            let selection = Selection {
                paths: &paths,
                filter,
            };
            check(self.root(), &dirs, &discovery, &selection)
                .map(|tests| tests.into_iter().map(|t| t.id).collect())
        }

        fn problems(&self) -> Vec<Problem> {
            self.check(&[], None).unwrap_err()
        }

        /// `sources` を `source_dirs` にして、全てのテストを対象に判定する。
        fn check_with_sources(&self, source_dirs: &[&str]) -> Result<Vec<String>, Vec<Problem>> {
            let dirs = [PathBuf::from("tests")];
            let sources: Vec<PathBuf> = source_dirs.iter().map(PathBuf::from).collect();
            let discovery = discover_with_sources(
                self.root(),
                &dirs,
                &sources,
                SyntaxVersion::Php85,
                std::num::NonZeroUsize::MIN,
            )
            .unwrap();
            let selection = Selection {
                paths: &[],
                filter: None,
            };
            check(self.root(), &dirs, &discovery, &selection)
                .map(|tests| tests.into_iter().map(|t| t.id).collect())
        }
    }

    fn at(file: &str, line: u32) -> Location {
        Location {
            file: PathBuf::from(file),
            line,
        }
    }

    fn kinds(problems: &[Problem]) -> Vec<ProblemKind> {
        problems.iter().map(|p| p.kind).collect()
    }

    const TEST_USE: &str =
        "<?php\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Isolated, Skip, Test, Throws};\n";

    #[test]
    fn file_that_cannot_be_parsed_is_a_syntax_error_with_file_and_line() {
        let project = Project::new().file("tests/broken.php", "<?php\n\n$a = ;\n");

        let problems = project.problems();

        assert_eq!(kinds(&problems), vec![ProblemKind::Syntax]);
        assert_eq!(problems[0].locations, vec![at("tests/broken.php", 3)]);
    }

    #[test]
    fn functions_with_the_same_name_are_a_duplicate_with_both_locations() {
        let project = Project::new()
            .file(
                "tests/a.php",
                "<?php\nnamespace Tests;\nfunction setup(): void {}\n",
            )
            .file(
                "tests/b.php",
                "<?php\nnamespace Tests;\n\nfunction setup(): void {}\n",
            );

        let problems = project.problems();

        assert_eq!(kinds(&problems), vec![ProblemKind::DuplicateName]);
        assert_eq!(
            problems[0].locations,
            vec![at("tests/a.php", 3), at("tests/b.php", 4)]
        );
        assert!(problems[0].message.contains("名前空間"), "{problems:?}");
    }

    #[test]
    fn same_function_name_in_different_namespaces_is_not_a_duplicate() {
        let project = Project::new()
            .file(
                "tests/a.php",
                "<?php\nnamespace A;\nfunction setup(): void {}\n",
            )
            .file(
                "tests/b.php",
                "<?php\nnamespace B;\nfunction setup(): void {}\n",
            );

        assert!(project.check(&[], None).is_ok());
    }

    #[test]
    fn function_and_class_with_the_same_name_are_not_a_duplicate() {
        let project = Project::new()
            .file("tests/a.php", "<?php\nfunction money(): void {}\n")
            .file("tests/b.php", "<?php\nclass Money {}\n");

        assert!(project.check(&[], None).is_ok());
    }

    #[test]
    fn class_and_enum_with_the_same_name_are_a_duplicate() {
        let project = Project::new()
            .file("tests/a.php", "<?php\nnamespace T;\nclass Status {}\n")
            .file("tests/b.php", "<?php\nnamespace T;\nenum Status {}\n");

        assert_eq!(kinds(&project.problems()), vec![ProblemKind::DuplicateName]);
    }

    #[test]
    fn names_differing_only_in_case_are_a_duplicate() {
        let project = Project::new()
            .file("tests/a.php", "<?php\nfunction foo(): void {}\n")
            .file("tests/b.php", "<?php\nfunction Foo(): void {}\n");

        assert_eq!(kinds(&project.problems()), vec![ProblemKind::DuplicateName]);
    }

    #[test]
    fn functions_in_top_level_if_blocks_are_checked_for_duplicates() {
        let project = Project::new()
            .file(
                "tests/a.php",
                "<?php\nif (!function_exists('h')) {\n    function h(): void {}\n}\n",
            )
            .file(
                "tests/b.php",
                "<?php\nif (!function_exists('h')) {\n    function h(): void {}\n}\n",
            );

        assert_eq!(kinds(&project.problems()), vec![ProblemKind::DuplicateName]);
    }

    #[test]
    fn functions_inside_function_bodies_are_not_checked_for_duplicates() {
        let project = Project::new()
            .file(
                "tests/a.php",
                "<?php\nfunction a(): void { function h(): void {} }\n",
            )
            .file(
                "tests/b.php",
                "<?php\nfunction b(): void { function h(): void {} }\n",
            );

        assert!(project.check(&[], None).is_ok());
    }

    const TEST: &str = "<?php\nuse Ptest\\Test;\n#[Test] function t(): void {}\n";

    #[test]
    fn function_in_tests_and_in_sources_is_a_duplicate_with_both_locations() {
        let project = Project::new()
            .file("tests/a.php", TEST)
            .file("tests/b.php", "<?php\nfunction helper(): void {}\n")
            .file("src/helpers.php", "<?php\n\nfunction HELPER(): void {}\n");

        let problems = project.check_with_sources(&["src"]).unwrap_err();

        assert_eq!(kinds(&problems), vec![ProblemKind::DuplicateName]);
        assert_eq!(
            problems[0].locations,
            vec![at("tests/b.php", 2), at("src/helpers.php", 3)]
        );
        assert!(problems[0].message.contains("sources"), "{problems:?}");
    }

    #[test]
    fn class_in_tests_and_in_sources_is_a_duplicate() {
        let project = Project::new()
            .file("tests/a.php", "<?php\nnamespace App;\nclass Clock {}\n")
            .file("src/Clock.php", "<?php\nnamespace App;\nenum Clock {}\n");

        let problems = project.check_with_sources(&["src"]).unwrap_err();

        assert_eq!(kinds(&problems), vec![ProblemKind::DuplicateName]);
    }

    #[test]
    fn function_in_a_source_file_that_is_not_utf8_is_checked_for_duplicates() {
        let project = Project::new().file("tests/a.php", "<?php\nfunction helper(): void {}\n");
        fs::create_dir_all(project.root().join("src")).unwrap();
        fs::write(
            project.root().join("src/latin1.php"),
            b"<?php\n// caf\xE9\nfunction helper(): void {}\n",
        )
        .unwrap();

        let problems = project.check_with_sources(&["src"]).unwrap_err();

        assert_eq!(kinds(&problems), vec![ProblemKind::DuplicateName]);
        assert_eq!(
            problems[0].locations,
            vec![at("tests/a.php", 2), at("src/latin1.php", 3)]
        );
    }

    #[test]
    fn duplicates_only_within_sources_are_not_checked() {
        let project = Project::new()
            .file("tests/a.php", TEST)
            .file(
                "src/a.php",
                "<?php\nif (true) { function polyfill(): void {} }\n",
            )
            .file("src/b.php", "<?php\nfunction polyfill(): void {}\n");

        assert_eq!(
            project.check_with_sources(&["src"]),
            Ok(vec!["t".to_owned()])
        );
    }

    #[test]
    fn source_files_that_cannot_be_parsed_and_missing_sources_are_not_errors() {
        let project = Project::new()
            .file("tests/a.php", TEST)
            .file("src/broken.php", "<?php\nfunction f( {\n")
            .file("src/short.php", "<? function t(): void {}\n");

        assert_eq!(
            project.check_with_sources(&["src", "missing"]),
            Ok(vec!["t".to_owned()])
        );
    }

    #[test]
    fn sources_containing_the_test_directory_do_not_duplicate_test_files() {
        let project = Project::new()
            .file("tests/a.php", TEST)
            .file("vendor/lib.php", "<?php\nfunction t(): void {}\n")
            .file(".ptest/copy.php", "<?php\nfunction t(): void {}\n");

        assert_eq!(project.check_with_sources(&["."]), Ok(vec!["t".to_owned()]));
    }

    #[test]
    fn duplicate_in_the_same_file_is_reported() {
        let project = Project::new().file(
            "tests/a.php",
            "<?php\nfunction twice(): void {}\nfunction twice(): void {}\n",
        );

        let problems = project.problems();

        assert_eq!(
            problems[0].locations,
            vec![at("tests/a.php", 2), at("tests/a.php", 3)]
        );
    }

    #[test]
    fn file_with_a_syntax_error_is_left_out_of_other_checks() {
        let project = Project::new()
            .file("tests/a.php", "<?php\nfunction same(): void {}\n$x = ;\n")
            .file("tests/b.php", "<?php\nfunction same(): void {}\n");

        assert_eq!(kinds(&project.problems()), vec![ProblemKind::Syntax]);
    }

    #[test]
    fn two_problems_are_both_reported() {
        let project = Project::new()
            .file("tests/a.php", "<?php\n$x = ;\n")
            .file("tests/b.php", "<?php\nfunction d(): void {}\n")
            .file("tests/c.php", "<?php\nfunction d(): void {}\n");

        assert_eq!(
            kinds(&project.problems()),
            vec![ProblemKind::Syntax, ProblemKind::DuplicateName]
        );
    }

    #[test]
    fn tests_of_a_valid_project_are_selected_in_order() {
        let project = Project::new()
            .file("tests/b.php", &format!("{TEST_USE}#[Test] function in_b(): void {{}}\n"))
            .file(
                "tests/a.php",
                &format!("{TEST_USE}#[Test] function first(): void {{}}\n#[Test] function second(): void {{}}\n"),
            );

        assert_eq!(
            project.check(&[], None),
            Ok(vec![
                "first".to_owned(),
                "second".to_owned(),
                "in_b".to_owned()
            ])
        );
    }

    fn attribute_problems(body: &str) -> Vec<Problem> {
        let project = Project::new().file("tests/t.php", &format!("{TEST_USE}{body}"));
        let problems = project.problems();
        assert!(
            problems.iter().all(|p| p.kind == ProblemKind::Attribute),
            "{problems:?}"
        );
        problems
    }

    fn assert_attribute_error(body: &str) {
        let problems = attribute_problems(body);
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn attribute_error_has_the_file_and_line_of_the_attribute() {
        let problems =
            attribute_problems("class C {\n    #[Test]\n    public function m(): void {}\n}\n");

        assert_eq!(problems[0].locations, vec![at("tests/t.php", 4)]);
    }

    #[test]
    fn test_on_a_method_is_an_attribute_error() {
        assert_attribute_error("class C { #[Test] public function m(): void {} }\n");
    }

    #[test]
    fn test_on_a_closure_is_an_attribute_error() {
        assert_attribute_error("$f = #[Test] function (): void {};\n");
    }

    #[test]
    fn before_each_on_a_method_is_an_attribute_error() {
        assert_attribute_error(
            "#[Test] function t(): void {}\nclass C { #[BeforeEach] public function m(): void {} }\n",
        );
    }

    #[test]
    fn test_on_a_function_inside_a_block_is_an_attribute_error() {
        assert_attribute_error("if (true) {\n    #[Test] function t(): void {}\n}\n");
    }

    #[test]
    fn test_and_before_each_on_one_function_is_an_attribute_error() {
        assert_attribute_error("#[Test, BeforeEach] function t(): void {}\n");
    }

    #[test]
    fn before_each_taking_arguments_is_an_attribute_error() {
        assert_attribute_error(
            "#[Test] function t(): void {}\n#[BeforeEach] function setup(int $a): void {}\n",
        );
    }

    #[test]
    fn before_each_in_a_file_without_tests_is_an_attribute_error() {
        assert_attribute_error("#[BeforeEach] function setup(): void {}\n");
    }

    #[test]
    fn cases_and_cases_from_on_one_test_is_an_attribute_error() {
        assert_attribute_error(
            "#[Test, Cases([[1]]), CasesFrom('data')] function t(int $a): void {}\n",
        );
    }

    #[test]
    fn the_same_attribute_twice_is_an_attribute_error() {
        assert_attribute_error("#[Test, Test] function t(): void {}\n");
        assert_attribute_error("#[Test, Skip('a'), Skip('b')] function t(): void {}\n");
    }

    #[test]
    fn skip_without_a_reason_is_an_attribute_error() {
        assert_attribute_error("#[Test, Skip] function t(): void {}\n");
        assert_attribute_error("#[Test, Skip('')] function t(): void {}\n");
        assert_attribute_error("#[Test, Skip('  ')] function t(): void {}\n");
    }

    #[test]
    fn modifier_attributes_on_a_function_without_test_are_attribute_errors() {
        for attribute in [
            "Cases([[1]])",
            "CasesFrom('data')",
            "Throws(\\RuntimeException::class)",
            "Skip('why')",
            "Isolated",
        ] {
            let problems = attribute_problems(&format!(
                "#[Test] function t(): void {{}}\n#[{attribute}] function not_a_test(int $a): void {{}}\n"
            ));
            assert_eq!(problems.len(), 1, "{attribute}: {problems:?}");
        }
    }

    #[test]
    fn arguments_that_are_not_writable_expressions_are_attribute_errors() {
        for attribute in [
            "Test(self::NAME)",
            "Test(NAME)",
            "Test('a' . 'b')",
            "Test(name: 'named')",
            "Test, Skip(REASON)",
            "Test, Throws('RuntimeException')",
            "Test, CasesFrom(DATA)",
            "Test, Cases(DATA)",
            "Test, Cases([DATA])",
            "Test, Cases([...DATA])",
            "Test, Cases([KEY => [1]])",
            "Test, Isolated(true)",
        ] {
            let params = if attribute.contains("Cases") {
                "int $a"
            } else {
                ""
            };
            let problems =
                attribute_problems(&format!("#[{attribute}] function t({params}): void {{}}\n"));
            assert_eq!(problems.len(), 1, "{attribute}: {problems:?}");
        }
    }

    #[test]
    fn writable_arguments_are_accepted() {
        let project = Project::new().file(
            "tests/t.php",
            &format!(
                "{TEST_USE}#[Test('表示名'), Skip(<<<'EOT'\n理由\nEOT), Throws(\\RuntimeException::class), Isolated]\nfunction t(): void {{}}\n#[Test, Cases([[new \\ArrayObject([]), 1 + 2], 'k' => [PHP_INT_MAX, [1, 2]]])]\nfunction c($a, $b): void {{}}\n"
            ),
        );

        assert!(
            project.check(&[], None).is_ok(),
            "{:?}",
            project.check(&[], None)
        );
    }

    #[test]
    fn cases_without_any_case_is_an_attribute_error() {
        assert_attribute_error("#[Test, Cases([])] function t(int $a): void {}\n");
    }

    #[test]
    fn repeated_string_key_in_cases_is_an_attribute_error() {
        assert_attribute_error(
            "#[Test, Cases(['a' => [1], 'a' => [2]])] function t(int $a): void {}\n",
        );
    }

    #[test]
    fn repeated_explicit_integer_key_in_cases_is_an_attribute_error() {
        assert_attribute_error(
            "#[Test, Cases([0 => [1], 0 => [2]])] function t(int $a): void {}\n",
        );
    }

    #[test]
    fn keys_php_treats_as_the_same_are_an_attribute_error() {
        assert_attribute_error("#[Test, Cases([[1], 0 => [2]])] function t(int $a): void {}\n");
        assert_attribute_error(
            "#[Test, Cases([1 => [1], '1' => [2]])] function t(int $a): void {}\n",
        );
        assert_attribute_error(
            "#[Test, Cases([5 => [1], [2], 6 => [3]])] function t(int $a): void {}\n",
        );
    }

    #[test]
    fn distinct_keys_in_cases_are_accepted() {
        let project = Project::new().file(
            "tests/t.php",
            &format!(
                "{TEST_USE}#[Test, Cases([[1], 5 => [2], [3], '01' => [4], 'a' => [5], -1 => [6], [7]])] function t(int $a): void {{}}\n"
            ),
        );

        assert_eq!(project.check(&[], None).map(|ids| ids.len()), Ok(7));
    }

    #[test]
    fn case_with_the_wrong_number_of_elements_is_an_attribute_error() {
        assert_attribute_error("#[Test, Cases([[1]])] function t(int $a, int $b): void {}\n");
        assert_attribute_error("#[Test, Cases([[1, 2, 3]])] function t(int $a, int $b): void {}\n");
    }

    #[test]
    fn keyed_element_in_a_case_is_an_attribute_error_at_the_cases_attribute() {
        for case in ["[0 => 1, 0 => 2]", "['a' => 1, 'b' => 2]", "[1, 'b' => 2]"] {
            let problems = attribute_problems(&format!(
                "#[Test]\n#[Cases([{case}])]\nfunction t($a, $b): void {{}}\n"
            ));

            assert_eq!(problems.len(), 1, "{case}: {problems:?}");
            assert_eq!(problems[0].locations, vec![at("tests/t.php", 4)], "{case}");
        }
    }

    #[test]
    fn attribute_value_that_is_not_utf8_is_an_attribute_error_at_the_attribute() {
        let header: &[u8] = b"<?php\nuse Ptest\\{Cases, CasesFrom, Skip, Test, Throws};\n";
        for body in [
            &b"#[Test(\"caf\\xE9\")]\nfunction t(): void {}\n"[..],
            b"#[Test, Skip(\"\\377\")]\nfunction t(): void {}\n",
            b"#[Test, CasesFrom(\"r\\xE9\")]\nfunction t(int $a): void {}\n",
            b"#[Test, Cases([\"k\\xE9\" => [1]])]\nfunction t(int $a): void {}\n",
            b"#[Test, Cases([\"k\\xE9\" => [1], \"k\\xE8\" => [2]])]\nfunction t(int $a): void {}\n",
        ] {
            let shown = String::from_utf8_lossy(body);
            let project = Project::new().file_bytes(b"tests/t.php", &[header, body].concat());

            let problems = project.problems();

            assert_eq!(kinds(&problems), vec![ProblemKind::Attribute], "{shown}: {problems:?}");
            assert_eq!(problems[0].locations, vec![at("tests/t.php", 3)], "{shown}");
            assert!(!problems[0].message.contains('\u{FFFD}'), "{shown}: {problems:?}");
        }
    }

    #[test]
    fn file_that_is_not_utf8_is_one_syntax_error_and_left_out_of_other_checks() {
        let project = Project::new()
            .file_bytes(
                b"tests/a.php",
                b"<?php\nfunction same(): void {}\n/* \xE9 */\n#[\\Ptest\\Skip] function s(): void {}\n",
            )
            .file("tests/b.php", "<?php\nfunction same(): void {}\n");

        let problems = project.problems();

        assert_eq!(kinds(&problems), vec![ProblemKind::Syntax], "{problems:?}");
        assert_eq!(problems[0].locations, vec![at("tests/a.php", 3)]);
    }

    #[test]
    fn php_file_whose_path_is_not_utf8_is_one_syntax_error_and_left_out_of_other_checks() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let project = Project::new()
            .file_bytes(b"tests/b.php", b"<?php\nfunction same(): void {}\n")
            .file_bytes(b"tests/caf\xE9.php", b"<?php\nfunction same(): void {}\n");

        let problems = project.problems();

        assert_eq!(kinds(&problems), vec![ProblemKind::Syntax], "{problems:?}");
        let path = PathBuf::from(OsStr::from_bytes(b"tests/caf\xE9.php"));
        assert_eq!(
            problems[0].locations,
            vec![Location {
                file: path,
                line: 1
            }]
        );
        assert!(!problems[0].message.contains('\u{FFFD}'), "{problems:?}");
    }

    #[test]
    fn replacement_character_written_in_valid_utf8_is_an_ordinary_character() {
        let project = Project::new().file(
            "tests/t.php",
            "<?php\nnamespace N;\nuse Ptest\\Test;\n// \u{FFFD}\n#[Test('\u{FFFD}')] function a\u{FFFD}(): void {}\n",
        );

        assert_eq!(
            project.check(&[], None),
            Ok(vec!["N\\a\u{FFFD}".to_owned()])
        );
    }

    #[test]
    fn case_matching_optional_and_variadic_arguments_is_accepted() {
        let project = Project::new().file(
            "tests/t.php",
            &format!(
                "{TEST_USE}#[Test, Cases([[1], [1, 2]])] function opt(int $a, int $b = 0): void {{}}\n#[Test, Cases([[1], [1, 2, 3, 4]])] function rest(int $a, int ...$r): void {{}}\n"
            ),
        );

        assert!(
            project.check(&[], None).is_ok(),
            "{:?}",
            project.check(&[], None)
        );
    }

    #[test]
    fn test_with_arguments_but_no_cases_is_an_attribute_error() {
        assert_attribute_error("#[Test] function t(int $a): void {}\n");
    }

    fn two_files() -> Project {
        Project::new()
            .file(
                "tests/unit/cart.php",
                &format!("<?php\nnamespace Unit;\n{}#[Test] function cart_total(): void {{}}\n#[Test, Cases(['bulk' => [1], [2]])] function price(int $a): void {{}}\n", &TEST_USE[6..]),
            )
            .file(
                "tests/db/repo.php",
                &format!("<?php\nnamespace Db;\n{}#[Test, CasesFrom('rows')] function saves(int $a): void {{}}\n#[Test] function Cart_loads(): void {{}}\n", &TEST_USE[6..]),
            )
    }

    fn filter_problem(result: Result<Vec<String>, Vec<Problem>>) -> Problem {
        let problems = result.unwrap_err();
        assert_eq!(kinds(&problems), vec![ProblemKind::Filter], "{problems:?}");
        problems.into_iter().next().unwrap()
    }

    #[test]
    fn path_that_does_not_exist_is_a_filter_error() {
        let project = two_files();

        filter_problem(project.check(&["tests/nope.php"], None));
    }

    #[test]
    fn path_outside_the_test_directories_is_a_filter_error() {
        let project = two_files().file("src/Cart.php", "<?php\n");

        filter_problem(project.check(&["src/Cart.php"], None));
    }

    #[test]
    fn path_selects_the_tests_under_it() {
        let project = two_files();

        assert_eq!(
            project.check(&["tests/unit"], None),
            Ok(vec![
                "Unit\\cart_total".to_owned(),
                "Unit\\price[bulk]".to_owned(),
                "Unit\\price[1]".to_owned(),
            ])
        );
        assert_eq!(
            project
                .check(&["tests/db/repo.php"], None)
                .map(|ids| ids.len()),
            Ok(2)
        );
    }

    #[test]
    fn filter_is_matched_case_sensitively_against_ids() {
        let project = two_files();

        assert_eq!(
            project.check(&[], Some("cart")),
            Ok(vec!["Unit\\cart_total".to_owned()])
        );
    }

    #[test]
    fn filter_matches_the_key_of_a_cases_test() {
        let project = two_files();

        assert_eq!(
            project.check(&[], Some("[bulk]")),
            Ok(vec!["Unit\\price[bulk]".to_owned()])
        );
    }

    #[test]
    fn filter_matches_a_cases_from_test_by_its_id_without_a_key() {
        let project = two_files();

        assert_eq!(
            project.check(&[], Some("saves")),
            Ok(vec!["Db\\saves".to_owned()])
        );
        filter_problem(project.check(&[], Some("saves[")));
    }

    #[test]
    fn only_tests_matching_both_path_and_filter_remain() {
        let project = two_files();

        assert_eq!(
            project.check(&["tests/db"], Some("Cart")),
            Ok(vec!["Db\\Cart_loads".to_owned()])
        );
        filter_problem(project.check(&["tests/unit"], Some("Cart")));
    }

    #[test]
    fn no_test_selected_by_a_filter_is_a_filter_error() {
        let project = two_files();

        let problem = filter_problem(project.check(&[], Some("nothing matches")));

        assert!(problem.message.contains("nothing matches"), "{problem:?}");
    }

    #[test]
    fn no_test_selected_is_not_reported_when_there_is_a_syntax_error() {
        let project = two_files().file("tests/broken.php", "<?php\n$a = ;\n");

        let problems = project.check(&[], Some("nothing matches")).unwrap_err();

        assert_eq!(kinds(&problems), vec![ProblemKind::Syntax]);
    }

    #[test]
    fn duplicates_outside_the_given_path_are_still_reported() {
        let project = two_files()
            .file("tests/other/a.php", "<?php\nfunction same(): void {}\n")
            .file("tests/other/b.php", "<?php\nfunction same(): void {}\n");

        let problems = project.check(&["tests/unit"], None).unwrap_err();

        assert_eq!(kinds(&problems), vec![ProblemKind::DuplicateName]);
    }

    #[test]
    fn no_tests_at_all_without_path_or_filter_is_not_an_error() {
        let project = Project::new();

        assert_eq!(project.check(&[], None), Ok(Vec::new()));
    }

    #[test]
    fn test_on_a_constant_is_an_attribute_error() {
        assert_attribute_error("#[Test]\nconst X = 1;\n");
    }

    /// `use` の無いファイル1つの実行前のエラー。
    fn unimported_problems(source: &str) -> Vec<Problem> {
        Project::new()
            .file("tests/t.php", &format!("<?php\n{source}"))
            .problems()
    }

    #[test]
    fn ptest_attribute_name_that_does_not_resolve_to_ptest_is_an_attribute_error_at_the_attribute()
    {
        for source in [
            "namespace Tests\\X;\n#[Test] function t(): void {}\n",
            "#[Test] function t(): void {}\n",
            "namespace N;\n#[test] function t(): void {}\n",
            "namespace N;\n#[Foo\\Test] function t(): void {}\n",
            "namespace N;\nuse Other\\Test;\nnamespace M;\n#[Test] function t(): void {}\n",
            "namespace N;\nclass C {\n#[Test] public function m(): void {}\n}\n",
        ] {
            let problems = unimported_problems(source);

            assert_eq!(
                kinds(&problems),
                vec![ProblemKind::Attribute],
                "{source}: {problems:?}"
            );
            let line = 2 + source.lines().position(|l| l.contains("#[")).unwrap() as u32;
            assert_eq!(
                problems[0].locations,
                vec![at("tests/t.php", line)],
                "{source}"
            );
        }
    }

    #[test]
    fn ptest_attribute_name_imported_with_use_or_written_in_full_is_not_an_error() {
        for source in [
            "namespace N;\nuse Other\\Lib\\Test;\n#[Test] function t(): void {}\n",
            "namespace N;\nuse Other\\Thing as Test;\n#[Test] function t(): void {}\n",
            "namespace N;\nuse Other\\Foo;\n#[Foo\\Test] function t(): void {}\n",
            "namespace N;\nuse Other\\FOO;\n#[foo\\test] function t(): void {}\n",
            "namespace N;\n#[\\Other\\Skip('x')] function t(): void {}\n",
            "namespace N;\n#[namespace\\Skip('x')] function t(): void {}\n",
            "namespace N;\n#[\\Ptest\\Test] function t(): void {}\n",
        ] {
            let project = Project::new().file("tests/t.php", &format!("<?php\n{source}"));

            assert!(
                project.check(&[], None).is_ok(),
                "{source}: {:?}",
                project.check(&[], None)
            );
        }
    }

    #[test]
    fn path_argument_with_a_parent_after_a_link_selects_what_the_os_reaches() {
        let project = Project::new()
            .file(
                "tests/t.php",
                &format!("{TEST_USE}#[Test] function in_t(): void {{}}\n"),
            )
            .file(
                "tests/deep/d.php",
                "<?php\nnamespace D;\nuse Ptest\\Test;\n#[Test] function in_d(): void {}\n",
            );
        std::os::unix::fs::symlink(
            project.root().join("tests/deep"),
            project.root().join("shortcut"),
        )
        .unwrap();

        assert_eq!(
            project.check(&["shortcut/../t.php"], None),
            Ok(vec!["in_t".to_owned()])
        );
    }

    #[test]
    fn path_argument_that_is_not_utf8_is_shown_with_its_invalid_bytes_escaped() {
        use std::os::unix::ffi::OsStrExt;
        let project = Project::new().file(
            "tests/t.php",
            &format!("{TEST_USE}#[Test] function t(): void {{}}\n"),
        );
        fs::create_dir(
            project
                .root()
                .join(std::ffi::OsStr::from_bytes(b"tests/d\xE9")),
        )
        .unwrap();
        let dirs = [PathBuf::from("tests")];
        let discovery = discover(project.root(), &dirs, SyntaxVersion::Php85).unwrap();
        for (path, shown) in [
            (&b"tests/caf\xE9.php"[..], "tests/caf\\xE9.php"),
            (&b"tests/d\xE9"[..], "tests/d\\xE9"),
        ] {
            let paths = [PathBuf::from(std::ffi::OsStr::from_bytes(path))];
            let selection = Selection {
                paths: &paths,
                filter: None,
            };

            let problems = check(project.root(), &dirs, &discovery, &selection).unwrap_err();

            assert_eq!(kinds(&problems), vec![ProblemKind::Filter], "{problems:?}");
            assert!(problems[0].message.contains(shown), "{problems:?}");
            assert!(!problems[0].message.contains('\u{FFFD}'), "{problems:?}");
        }
    }

    #[test]
    fn directory_argument_selects_a_file_reached_through_a_link_inside_it() {
        let project = Project::new().file(
            "tests/a/x.php",
            &format!("{TEST_USE}#[Test] function x(): void {{}}\n"),
        );
        fs::create_dir(project.root().join("tests/b")).unwrap();
        std::os::unix::fs::symlink("../a/x.php", project.root().join("tests/b/link.php")).unwrap();

        let through_link = Ok(vec!["x".to_owned()]);
        assert_eq!(project.check(&["tests/b/link.php"], None), through_link);
        assert_eq!(project.check(&["tests/b"], None), through_link);
    }

    #[test]
    fn attribute_in_the_ptest_namespace_that_is_not_a_ptest_attribute_is_an_attribute_error() {
        for source in [
            "use Ptest\\Tset;\n#[Tset] function t(): void {}\n",
            "#[\\Ptest\\AfterEach] function t(): void {}\n",
            "#[Ptest\\Skipp('x')] function t(): void {}\n",
            "use Ptest\\Attributes\\Test;\n#[Test] function t(): void {}\n",
            "namespace N;\nuse PTEST\\Deep\\Inner as I;\n#[I] function t(): void {}\n",
            // テストのディレクトリで宣言していても、ptest の名前空間には置けない
            "namespace Ptest;\nclass Mine {}\n#[Mine] function t(): void {}\n",
        ] {
            let problems = unimported_problems(source);

            assert_eq!(
                kinds(&problems),
                vec![ProblemKind::Attribute],
                "{source}: {problems:?}"
            );
            let line = 2 + source.lines().position(|l| l.contains("#[")).unwrap() as u32;
            assert_eq!(
                problems[0].locations,
                vec![at("tests/t.php", line)],
                "{source}"
            );
        }
    }

    #[test]
    fn attribute_in_the_ptest_namespace_is_an_error_even_while_a_file_cannot_be_parsed() {
        let project = Project::new()
            .file(
                "tests/a.php",
                "<?php\nuse Ptest\\Tset;\n#[Tset] function t(): void {}\n",
            )
            .file("tests/b.php", "<?php\n$x = ;\n");

        let mut found = kinds(&project.problems());
        found.sort();

        assert_eq!(found, vec![ProblemKind::Syntax, ProblemKind::Attribute]);
    }

    #[test]
    fn ptest_attribute_name_of_a_class_declared_in_the_test_directories_is_not_an_error() {
        let project = Project::new()
            .file("tests/global.php", "<?php\n#[Test] function g(): void {}\n")
            .file(
                "tests/n.php",
                "<?php\nnamespace N;\n#[Foo\\Skip] function n(): void {}\n",
            )
            .file(
                "tests/same.php",
                "<?php\nnamespace S;\nclass Test {}\n#[Test] function s(): void {}\n",
            )
            .file("tests/support/a.php", "<?php\nclass TEST {}\n")
            .file(
                "tests/support/b.php",
                "<?php\nnamespace n\\foo;\nclass skip {}\n",
            );

        assert_eq!(project.check(&[], None), Ok(Vec::new()));
    }

    #[test]
    fn ptest_attribute_name_is_not_judged_while_a_file_cannot_be_parsed() {
        let project = Project::new()
            .file(
                "tests/a.php",
                "<?php\nnamespace N;\n#[Test] function t(): void {}\n",
            )
            .file(
                "tests/b.php",
                "<?php\nnamespace N;\nclass Test {}\n$x = ;\n",
            );

        assert_eq!(kinds(&project.problems()), vec![ProblemKind::Syntax]);
    }

    /// 権限を無視できる利用者(root など)では読めない状況を作れないので、そのときは `false`。
    fn make_unreadable(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        fs::read_dir(path).is_err() && fs::read(path).is_err()
    }

    #[test]
    fn unreadable_php_file_is_reported_as_a_syntax_error() {
        let project = Project::new().file("tests/secret.php", "<?php\n");
        if !make_unreadable(&project.root().join("tests/secret.php")) {
            return;
        }

        let problems = project.problems();

        assert_eq!(kinds(&problems), vec![ProblemKind::Syntax]);
        assert_eq!(problems[0].locations, vec![at("tests/secret.php", 1)]);
    }

    #[test]
    fn php_link_that_does_not_lead_to_a_file_is_reported_as_a_syntax_error() {
        let project = Project::new().file("tests/ok.php", "<?php\n");
        let tests = project.root().join("tests");
        std::os::unix::fs::symlink(tests.join("missing.php"), tests.join("dangling.php")).unwrap();
        std::os::unix::fs::symlink(tests.join("loop_b.php"), tests.join("loop_a.php")).unwrap();
        std::os::unix::fs::symlink(tests.join("loop_a.php"), tests.join("loop_b.php")).unwrap();

        let problems = project.problems();

        assert_eq!(
            kinds(&problems),
            vec![ProblemKind::Syntax; 3],
            "{problems:?}"
        );
        let locations: Vec<_> = problems.iter().flat_map(|p| p.locations.clone()).collect();
        assert_eq!(
            locations,
            vec![
                at("tests/dangling.php", 1),
                at("tests/loop_a.php", 1),
                at("tests/loop_b.php", 1),
            ]
        );
    }

    #[test]
    fn php_entry_that_is_not_a_regular_file_is_reported_without_being_read() {
        let project = Project::new();
        let fifo = project.root().join("tests/pipe.php");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());

        let problems = project.problems();

        assert_eq!(kinds(&problems), vec![ProblemKind::Syntax], "{problems:?}");
        assert_eq!(problems[0].locations, vec![at("tests/pipe.php", 1)]);
    }

    #[test]
    fn directory_and_link_to_a_directory_named_php_are_not_reported() {
        let project = Project::new().file("tests/dir.php/a.txt", "");
        let tests = project.root().join("tests");
        std::os::unix::fs::symlink(tests.join("dir.php"), tests.join("link.php")).unwrap();

        assert_eq!(project.check(&[], None), Ok(Vec::new()));
    }

    #[test]
    fn unreadable_directory_is_reported_as_a_syntax_error() {
        let project = Project::new().file("tests/locked/a.php", "<?php\n");
        let locked = project.root().join("tests/locked");
        if !make_unreadable(&locked) {
            return;
        }

        let problems = project.problems();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(kinds(&problems), vec![ProblemKind::Syntax], "{problems:?}");
        assert!(problems[0].message.contains("tests/locked"), "{problems:?}");
    }

    fn run_files(
        project: &Project,
        paths: &[&str],
        filter: Option<&str>,
    ) -> Result<Vec<RunFile>, Vec<Problem>> {
        let dirs = [PathBuf::from("tests")];
        let discovery = discover(project.root(), &dirs, SyntaxVersion::Php85).unwrap();
        let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        let selection = Selection {
            paths: &paths,
            filter,
        };
        check_for_run(project.root(), &dirs, &discovery, &selection)
    }

    #[test]
    fn run_files_carry_what_the_worker_needs() {
        let project = Project::new().file(
            "tests/cart.php",
            "<?php\nnamespace Tests;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Skip, Test, Throws};\nuse Domain\\Invalid;\n\
             #[BeforeEach] function setup(): void {}\n\
             #[Test('表示名'), Throws(Invalid::class)] function throws(): void {}\n\
             #[Test, Cases([[1], 'b' => [2]])] function listed(int $v): void {}\n\
             #[Test, CasesFrom('provider')] function from(int $v): void {}\n\
             #[Test, Skip('理由')] function skipped(): void {}\n",
        );

        let files = run_files(&project, &[], None).unwrap();

        assert_eq!(files.len(), 1);
        let file = &files[0];
        assert_eq!(file.path, PathBuf::from("tests/cart.php"));
        assert_eq!(file.absolute, project.root().join("tests/cart.php"));
        let tests = &file.tests;
        assert_eq!(tests.len(), 4);
        assert_eq!(tests[0].id, "Tests\\throws");
        assert_eq!(tests[0].name, "表示名");
        assert_eq!(tests[0].line, 6);
        assert_eq!(tests[0].before_each, vec!["Tests\\setup".to_owned()]);
        assert_eq!(tests[0].throws, Some("Domain\\Invalid".to_owned()));
        assert_eq!(tests[0].cases, RunCases::None);
        assert_eq!(
            tests[1].cases,
            RunCases::Listed {
                labels: ["0".to_owned(), "b".to_owned()].into(),
                selected: vec![0, 1],
            }
        );
        assert_eq!(tests[2].cases, RunCases::From("provider".to_owned()));
        assert_eq!(tests[3].skip_reason, Some("理由".to_owned()));
    }

    #[test]
    fn filter_matching_some_cases_selects_only_those_and_cases_from_is_matched_without_its_key() {
        let project = Project::new().file(
            "tests/a.php",
            "<?php\nuse Ptest\\{Cases, CasesFrom, Test};\n\
             #[Test, Cases(['small' => [1], 'big' => [2], 'bigger' => [3]])] function size(int $v): void {}\n\
             #[Test, CasesFrom('p')] function big_from(int $v): void {}\n\
             #[Test] function other(): void {}\n",
        );

        let files = run_files(&project, &[], Some("big")).unwrap();

        let tests = &files[0].tests;
        assert_eq!(tests.len(), 2);
        assert_eq!(
            tests[0].cases,
            RunCases::Listed {
                labels: ["small".to_owned(), "big".to_owned(), "bigger".to_owned()].into(),
                selected: vec![1, 2],
            }
        );
        assert_eq!(tests[1].id, "big_from");
    }

    #[test]
    fn run_and_list_report_the_same_errors_when_no_case_matches() {
        let project = Project::new().file(
            "tests/a.php",
            "<?php use Ptest\\{Test, Cases}; #[Test, Cases([[1]])] function t($x) {}",
        );
        for paths in [&[][..], &["missing.php"][..]] {
            let filter = Some("t[1]");
            let errors = run_files(&project, paths, filter).unwrap_err();
            assert_eq!(errors, project.check(paths, filter).unwrap_err());
        }
    }

    #[test]
    fn file_whose_tests_are_all_left_out_is_not_run() {
        let project = Project::new()
            .file(
                "tests/a.php",
                &format!("{TEST_USE}#[Test] function in_a(): void {{}}\n"),
            )
            .file(
                "tests/b.php",
                &format!("{TEST_USE}#[Test] function in_b(): void {{}}\n"),
            );

        let files = run_files(&project, &["tests/b.php"], None).unwrap();

        let paths: Vec<&Path> = files.iter().map(|f| f.path.as_path()).collect();
        assert_eq!(paths, vec![Path::new("tests/b.php")]);
    }

    #[test]
    fn isolated_test_to_run_carries_the_line_of_its_attribute() {
        let project = Project::new().file(
            "tests/a.php",
            &format!("{TEST_USE}#[Test]\n#[Isolated]\nfunction alone(): void {{}}\n#[Test] function other(): void {{}}\n"),
        );

        let files = run_files(&project, &[], None).unwrap();

        let isolated: Vec<Option<u32>> = files[0].tests.iter().map(|t| t.isolated).collect();
        assert_eq!(isolated, vec![Some(4), None]);
    }
}
