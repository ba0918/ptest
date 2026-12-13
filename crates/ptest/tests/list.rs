//! 一時的なプロジェクトで `ptest list` を実行して、出力と終了コードを確かめる。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

const HEADER: &str = "<?php\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Isolated, Skip, Test};\n";

/// 決まったバージョンを答えるだけのコマンド。テストが実際の php に頼らないようにする。
fn fake_php(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../ptest-core/tests/fixtures/php")
        .join(name)
}

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        fs::create_dir(dir.path().join("tests")).expect("tests を作れる");
        let project = Project { dir };
        project.config("")
    }

    fn config(self, extra: &str) -> Self {
        self.config_with_php("php85", extra)
    }

    fn config_with_php(self, php: &str, extra: &str) -> Self {
        let php = fake_php(php).to_string_lossy().replace('\\', "\\\\");
        self.file("ptest.toml", &format!("php = \"{php}\"\n{extra}"))
    }

    fn file(self, relative: &str, text: &str) -> Self {
        let path = self.dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("ファイルのパスには親がある"))
            .expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
        self
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ptest"))
            .arg("list")
            .args(args)
            .current_dir(self.dir.path())
            .output()
            .expect("ptest のバイナリを起動できる")
    }

    fn jsonl(&self, args: &[&str]) -> (Vec<Value>, Option<i32>) {
        let mut all = vec!["--format", "jsonl"];
        all.extend_from_slice(args);
        let output = self.run(&all);
        let stdout = String::from_utf8(output.stdout).expect("標準出力は UTF-8");
        let lines = stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect();
        (lines, output.status.code())
    }
}

fn ids(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|l| l["id"].as_str().expect("id は文字列"))
        .collect()
}

#[test]
fn jsonl_test_line_has_the_fields_of_the_specification() {
    let project = Project::new().file(
        "tests/cart.php",
        "<?php\nnamespace Tests\\Cart;\nuse Ptest\\Test;\n\n#[Test('空のカートは0円')]\nfunction empty_total(): void {}\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0));
    assert_eq!(
        lines,
        vec![serde_json::json!({
            "type": "test",
            "id": "Tests\\Cart\\empty_total",
            "name": "空のカートは0円",
            "file": "tests/cart.php",
            "line": 6,
            "before_each": [],
            "isolated": false,
            "skip_reason": null,
            "cases_from": null,
        })]
    );
}

#[test]
fn pbt_test_is_one_line_with_the_fields_of_an_ordinary_test() {
    let project = Project::new().file(
        "tests/p.php",
        "<?php\nnamespace P;\nuse Ptest\\{Draw, Runs, Test};\n#[Test, Runs(50)]\nfunction prop(Draw $d): void {}\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
    assert_eq!(
        lines,
        vec![serde_json::json!({
            "type": "test",
            "id": "P\\prop",
            "name": "prop",
            "file": "tests/p.php",
            "line": 5,
            "before_each": [],
            "isolated": false,
            "skip_reason": null,
            "cases_from": null,
        })]
    );
}

#[test]
fn cases_test_is_one_line_per_case() {
    let project = Project::new().file(
        "tests/t.php",
        &format!(
            "{HEADER}#[Test, Cases([[1], 'bulk' => [2]])] function price(int $a): void {{}}\n"
        ),
    );

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(ids(&lines), vec!["price[0]", "price[bulk]"]);
    assert!(lines.iter().all(|l| l["cases_from"].is_null()));
}

#[test]
fn cases_from_test_is_one_line_with_the_function_name() {
    let project = Project::new().file(
        "tests/t.php",
        &format!("{HEADER}#[Test, CasesFrom('rows')] function saves(int $a): void {{}}\n"),
    );

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(ids(&lines), vec!["saves"]);
    assert_eq!(lines[0]["cases_from"], "rows");
}

#[test]
fn before_each_is_an_array_in_execution_order() {
    let project = Project::new().file(
        "tests/t.php",
        "<?php\nnamespace T;\nuse Ptest\\{BeforeEach, Test};\n#[BeforeEach] function b(): void {}\n#[Test] function t(): void {}\n#[BeforeEach] function a(): void {}\n",
    );

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(lines[0]["before_each"], serde_json::json!(["T\\b", "T\\a"]));
}

#[test]
fn skip_reason_and_isolated_are_given() {
    let project = Project::new().file(
        "tests/t.php",
        &format!("{HEADER}#[Test, Skip('未実装'), Isolated] function t(): void {{}}\n"),
    );

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(lines[0]["skip_reason"], "未実装");
    assert_eq!(lines[0]["isolated"], true);
}

#[test]
fn error_gives_only_error_lines_and_exit_code_2() {
    let project = Project::new()
        .file(
            "tests/ok.php",
            &format!("{HEADER}#[Test] function fine(): void {{}}\n"),
        )
        .file(
            "tests/bad.php",
            &format!("{HEADER}#[Test, Skip] function t(): void {{}}\n"),
        );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(2));
    assert!(lines.iter().all(|l| l["type"] == "error"), "{lines:?}");
    assert_eq!(lines.len(), 1);
}

#[test]
fn error_kind_is_the_value_of_the_specification_for_each_kind() {
    let cases = [
        ("config", Project::new().config("bogus = 1\n"), vec![]),
        (
            "php",
            Project::new().file("ptest.toml", "php = \"ptest-no-such-php\"\n"),
            vec![],
        ),
        (
            "syntax",
            Project::new().file("tests/a.php", "<?php\n$a = ;\n"),
            vec![],
        ),
        (
            "duplicate_name",
            Project::new()
                .file("tests/a.php", "<?php\nfunction d(): void {}\n")
                .file("tests/b.php", "<?php\nfunction d(): void {}\n"),
            vec![],
        ),
        (
            "attribute",
            Project::new().file(
                "tests/a.php",
                &format!("{HEADER}#[Skip('x')] function d(): void {{}}\n"),
            ),
            vec![],
        ),
        ("filter", Project::new(), vec!["tests/missing.php"]),
    ];
    for (kind, project, args) in cases {
        let (lines, code) = project.jsonl(&args);

        assert_eq!(code, Some(2), "{kind}");
        assert_eq!(lines.len(), 1, "{kind}: {lines:?}");
        assert_eq!(lines[0]["kind"], kind, "{lines:?}");
        assert!(!lines[0]["message"].as_str().unwrap().is_empty());
    }
}

#[test]
fn duplicate_error_locations_have_both_places() {
    let project = Project::new()
        .file("tests/a.php", "<?php\nfunction d(): void {}\n")
        .file("tests/sub/b.php", "<?php\n\nfunction d(): void {}\n");

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(
        lines[0]["locations"],
        serde_json::json!([
            {"file": "tests/a.php", "line": 2},
            {"file": "tests/sub/b.php", "line": 3},
        ])
    );
}

#[test]
fn syntax_error_locations_have_file_and_line() {
    let project = Project::new().file("tests/a.php", "<?php\n\n\n$a = ;\n");

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(
        lines[0]["locations"],
        serde_json::json!([{"file": "tests/a.php", "line": 4}])
    );
}

#[test]
fn file_paths_are_relative_to_the_project_root() {
    let project = Project::new().file(
        "tests/deep/dir/t.php",
        &format!("{HEADER}#[Test] function t(): void {{}}\n"),
    );

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(lines[0]["file"], "tests/deep/dir/t.php");
}

#[test]
fn list_is_in_path_order_then_written_order() {
    let project = Project::new()
        .file("tests/b.php", &format!("{HEADER}#[Test] function in_b(): void {{}}\n"))
        .file("tests/a/z.php", &format!("{HEADER}#[Test] function in_a_z(): void {{}}\n"))
        .file(
            "tests/a.php",
            &format!("{HEADER}#[Test] function second(): void {{}}\n#[Test] function first_written(): void {{}}\n"),
        );

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(
        ids(&lines),
        vec!["second", "first_written", "in_a_z", "in_b"]
    );
}

#[test]
fn project_without_tests_prints_nothing_and_exits_with_0() {
    let project = Project::new().file("tests/helpers.php", "<?php\nfunction h(): void {}\n");

    for format in ["text", "jsonl"] {
        let output = project.run(&["--format", format]);

        assert_eq!(output.status.code(), Some(0), "{format}");
        assert!(output.stdout.is_empty(), "{format}");
        assert!(output.stderr.is_empty(), "{format}");
    }
}

#[test]
fn text_errors_go_to_standard_error() {
    let project = Project::new().file("tests/a.php", "<?php\n$a = ;\n");

    let output = project.run(&[]);

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("tests/a.php"), "{stderr}");
}

#[test]
fn path_that_is_not_utf8_is_shown_with_its_invalid_bytes_escaped() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let project = Project::new();
    fs::write(
        project
            .dir
            .path()
            .join(OsStr::from_bytes(b"tests/caf\xE9.php")),
        format!("{HEADER}#[Test] function t(): void {{}}\n"),
    )
    .expect("ファイルを書ける");

    let (lines, code) = project.jsonl(&[]);
    let text = project.run(&[]);

    assert_eq!(code, Some(2));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "syntax");
    assert_eq!(
        lines[0]["locations"],
        serde_json::json!([{"file": "tests/caf\\xE9.php", "line": 1}])
    );
    let stderr = String::from_utf8(text.stderr).expect("標準エラー出力は UTF-8");
    assert!(stderr.contains("tests/caf\\xE9.php"), "{stderr}");
    assert!(!stderr.contains('\u{FFFD}'), "{stderr}");
}

#[test]
fn text_list_shows_name_place_before_each_isolated_skip_and_cases_from() {
    let project = Project::new().file(
        "tests/t.php",
        "<?php
namespace T;
use Ptest\\{BeforeEach, CasesFrom, Isolated, Skip, Test};
#[BeforeEach] function setup(): void {}
#[Test('表示名つき'), Isolated, Skip('外部 API が未実装'), CasesFrom('rows')]
function t(int $a): void {}
",
    );

    let output = project.run(&[]);

    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    for expected in [
        "T\\t",
        "表示名つき",
        "tests/t.php",
        "T\\setup",
        "Isolated",
        "外部 API が未実装",
        "rows",
    ] {
        assert!(stdout.contains(expected), "{expected} が無い: {stdout}");
    }
}

#[test]
fn syntax_follows_the_version_of_the_configured_php() {
    let source = format!("{HEADER}#[Test] function t(): void {{ $f = strlen(?); }}\n");
    let on_85 = Project::new().file("tests/t.php", &source);
    let on_newer = Project::new()
        .config_with_php("php87", "")
        .file("tests/t.php", &source);

    let (lines_85, code_85) = on_85.jsonl(&[]);
    let (lines_newer, code_newer) = on_newer.jsonl(&[]);

    assert_eq!(code_85, Some(2));
    assert_eq!(lines_85[0]["kind"], "syntax");
    assert_eq!(code_newer, Some(0));
    assert_eq!(ids(&lines_newer), vec!["t"]);
}

#[test]
fn deeply_nested_file_does_not_stop_the_check_and_is_at_most_a_syntax_error_of_that_file() {
    let test = format!("{HEADER}#[Test] function t(): void {{}}\n");
    for body in [
        format!("$a = {}{};\n", "[".repeat(2000), "]".repeat(2000)),
        format!("$a = 1{};\n", "+1".repeat(20000)),
        format!("$a = $a{};\n", "->b".repeat(20000)),
    ] {
        let project = Project::new()
            .file("tests/deep.php", &format!("{test}{body}"))
            .file("tests/other.php", "<?php\n$x = ;\n");

        let (lines, code) = project.jsonl(&[]);

        assert_eq!(code, Some(2));
        let found: Vec<_> = lines
            .iter()
            .map(|l| (l["kind"].as_str(), l["locations"][0]["file"].as_str()))
            .collect();
        assert!(
            found.contains(&(Some("syntax"), Some("tests/other.php"))),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .all(|(kind, file)| *file != Some("tests/deep.php") || *kind == Some("syntax")),
            "{found:?}"
        );
    }
}
