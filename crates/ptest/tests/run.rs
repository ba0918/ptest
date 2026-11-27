//! 一時的なプロジェクトで `ptest run` を実行して、出力と終了コードを確かめる。

use std::fs;
use std::process::{Command, Output};

use serde_json::Value;

const HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Isolated, Skip, Test};\nuse function Ptest\\{assert_eq, assert_true, fail};\n";

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        fs::create_dir(dir.path().join("tests")).expect("tests を作れる");
        Project { dir }
    }

    fn file(self, relative: &str, text: &str) -> Self {
        let path = self.dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("ファイルのパスには親がある"))
            .expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
        self
    }

    /// `tests/{name}.php` に、名前空間 `T\{name}` のテストを書く。
    fn tests(self, name: &str, body: &str) -> Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(&format!("tests/{name}.php"), &format!("{header}{body}"))
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ptest"))
            .arg("run")
            .args(args)
            .current_dir(self.dir.path())
            .output()
            .expect("ptest のバイナリを起動できる")
    }

    /// `--format jsonl` で実行し、標準出力の各行と終了コードを返す。
    fn jsonl(&self, args: &[&str]) -> (Vec<Value>, Option<i32>) {
        let (lines, code, _) = self.jsonl_with_stderr(args);
        (lines, code)
    }

    fn jsonl_with_stderr(&self, args: &[&str]) -> (Vec<Value>, Option<i32>, String) {
        let mut all = vec!["--format", "jsonl"];
        all.extend_from_slice(args);
        let output = self.run(&all);
        let stdout = String::from_utf8(output.stdout).expect("標準出力は UTF-8");
        let lines = stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (lines, output.status.code(), stderr)
    }
}

fn of_type<'a>(lines: &'a [Value], kind: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l["type"] == kind).collect()
}

fn summary(lines: &[Value]) -> &Value {
    let summaries = of_type(lines, "summary");
    assert_eq!(summaries.len(), 1, "{lines:?}");
    assert_eq!(lines.last(), Some(summaries[0]), "summary は最後の行");
    summaries[0]
}

fn ids(lines: &[&Value]) -> Vec<String> {
    let mut ids: Vec<String> = lines
        .iter()
        .map(|l| l["id"].as_str().expect("id は文字列").to_owned())
        .collect();
    ids.sort();
    ids
}

#[test]
fn run_with_one_failure_out_of_three_gives_one_test_line_and_the_summary() {
    let project = Project::new().tests(
        "A",
        "#[Test] function one(): void { assert_true(true); }\n\
         #[Test] function two(): void { assert_eq(1, 2); }\n\
         #[Test] function three(): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["type"], "test");
    assert_eq!(lines[0]["id"], "T\\A\\two");
    assert_eq!(lines[0]["status"], "failed");
    let summary = summary(&lines);
    assert_eq!(summary["total"], 3);
    assert_eq!(summary["passed"], 2);
    assert_eq!(summary["failed"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn run_where_everything_passes_prints_only_the_summary_and_exits_with_0() {
    let project =
        Project::new().tests("A", "#[Test] function one(): void { assert_true(true); }\n");

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["type"], "summary");
    assert_eq!(code, Some(0));
}

#[test]
fn test_line_has_the_fields_and_types_of_the_specification() {
    let project = Project::new().tests(
        "A",
        "\n#[Test('表示名')]\nfunction fails(): void { echo 'printed'; assert_eq(1, 2, 'メッセージ'); }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    let line = &lines[0];
    assert_eq!(line["id"], "T\\A\\fails");
    assert_eq!(line["name"], "表示名");
    assert_eq!(line["file"], "tests/A.php");
    assert_eq!(line["line"], 7);
    assert_eq!(line["status"], "failed");
    assert!(line["duration_ms"].is_number());
    assert_eq!(line["worker"], 1);
    assert_eq!(line["output"], "printed");
    assert!(line.get("skip_reason").is_none());
    let failure = &line["failures"][0];
    assert_eq!(failure["kind"], "assertion");
    assert!(failure["message"].as_str().unwrap().contains("メッセージ"));
    assert_eq!(failure["file"], "tests/A.php");
    assert_eq!(failure["line"], 7);
    assert!(failure["expected"].is_string() && failure["actual"].is_string());
    let trace = failure["trace"].as_array().unwrap();
    assert_eq!(trace[0]["file"], "tests/A.php");
    assert_eq!(trace[0]["line"], 7);
    assert_eq!(trace[0]["function"], "T\\A\\fails");
}

#[test]
fn failure_places_inside_the_project_are_relative_to_its_root() {
    let project = Project::new()
        .file(
            "src/Thrower.php",
            "<?php\nnamespace App;\nfunction thrower(): void\n{\n    throw new \\RuntimeException('x');\n}\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/Thrower.php';\n#[Test] function calls(): void { \\App\\thrower(); }\n",
        );

    let (lines, _) = project.jsonl(&[]);

    let failure = &lines[0]["failures"][0];
    assert_eq!(failure["kind"], "exception");
    assert_eq!(failure["file"], "src/Thrower.php");
    assert_eq!(failure["line"], 5);
    let files: Vec<&str> = failure["trace"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["file"].as_str().unwrap())
        .collect();
    assert_eq!(files, vec!["src/Thrower.php", "tests/A.php"]);
}

#[test]
fn verbose_prints_passed_and_skipped_tests_too() {
    let project = Project::new().tests(
        "A",
        "#[Test] function passes(): void { assert_true(true); }\n\
         #[Test, Skip('未実装')] function skipped(): void { fail('実行されない'); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    let tests = of_type(&lines, "test");
    assert_eq!(tests.len(), 2);
    let passed = tests.iter().find(|t| t["status"] == "passed").unwrap();
    assert_eq!(passed["worker"], 1);
    assert!(passed.get("failures").is_none() && passed.get("output").is_none());
    let skipped = tests.iter().find(|t| t["status"] == "skipped").unwrap();
    assert_eq!(skipped["skip_reason"], "未実装");
    assert_eq!(skipped["duration_ms"], 0.0);
    assert!(skipped.get("worker").is_none());
    let summary = summary(&lines);
    assert_eq!(summary["skipped"], 1);
    assert_eq!(code, Some(0));
}

#[test]
fn counts_of_the_summary_add_up_to_the_total_with_skips_and_cases() {
    let project = Project::new().tests(
        "A",
        "function provider(): iterable { yield 'a' => [1]; yield 'b' => [2]; yield 'c' => [3]; }\n\
         #[Test, Cases([[1], [2]])] function listed(int $v): void { assert_eq(1, $v); }\n\
         #[Test, CasesFrom('provider')] function from(int $v): void { assert_true(true); }\n\
         #[Test, CasesFrom('provider'), Skip('後で')] function skipped_from(int $v): void {}\n\
         #[Test, Cases([[1], [2]]), Skip('後で')] function skipped_listed(int $v): void {}\n\
         #[Test] function plain(): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    let summary = summary(&lines);
    // listed 2、from 3、skipped_from 1、skipped_listed 2、plain 1
    assert_eq!(summary["total"], 9);
    assert_eq!(summary["passed"], 5);
    assert_eq!(summary["failed"], 1);
    assert_eq!(summary["skipped"], 3);
    assert_eq!(summary["not_run"], 0);
    assert_eq!(of_type(&lines, "test").len(), 9);
    let skipped = of_type(&lines, "test")
        .into_iter()
        .filter(|t| t["status"] == "skipped")
        .collect::<Vec<_>>();
    assert_eq!(
        ids(&skipped),
        vec![
            "T\\A\\skipped_from",
            "T\\A\\skipped_listed[0]",
            "T\\A\\skipped_listed[1]"
        ]
    );
    assert_eq!(code, Some(1));
}

#[test]
fn cases_from_test_whose_cases_cannot_be_made_counts_as_one_failure_without_a_key() {
    let project = Project::new().tests(
        "A",
        "function provider(): iterable { throw new \\RuntimeException('データ'); }\n\
         #[Test, CasesFrom('provider')] function from(int $v): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    let tests = of_type(&lines, "test");
    assert_eq!(ids(&tests), vec!["T\\A\\from"]);
    assert_eq!(tests[0]["failures"][0]["kind"], "data");
    assert_eq!(summary(&lines)["total"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn project_without_tests_prints_an_empty_summary_and_exits_with_0() {
    let project = Project::new();

    let (lines, code) = project.jsonl(&[]);

    let summary = summary(&lines);
    assert_eq!(summary["total"], 0);
    assert_eq!(summary["workers"], 0);
    assert_eq!(code, Some(0));
}

#[test]
fn paths_and_filter_together_select_tests_that_meet_both() {
    let project = Project::new()
        .tests(
            "A",
            "#[Test] function cart_total(): void { fail('a'); }\n#[Test] function other(): void { fail('a'); }\n",
        )
        .tests("B", "#[Test] function cart_total(): void { fail('b'); }\n");

    let (lines, _) = project.jsonl(&["tests/A.php", "--filter", "cart"]);

    assert_eq!(ids(&of_type(&lines, "test")), vec!["T\\A\\cart_total"]);
    assert_eq!(summary(&lines)["total"], 1);
}

#[test]
fn filter_matching_some_cases_runs_only_those() {
    let project = Project::new().tests(
        "A",
        "#[Test, Cases(['small' => [1], 'big' => [2]])] function size(int $v): void { fail('x'); }\n",
    );

    let (lines, _) = project.jsonl(&["--filter", "big"]);

    assert_eq!(ids(&of_type(&lines, "test")), vec!["T\\A\\size[big]"]);
}

#[test]
fn workers_option_takes_priority_over_the_setting() {
    let project = Project::new()
        .file("ptest.toml", "workers = 1\n")
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n")
        .tests("B", "#[Test] function b(): void { assert_true(true); }\n");

    let (configured, _) = project.jsonl(&[]);
    let (overridden, _) = project.jsonl(&["--workers", "2"]);

    assert_eq!(summary(&configured)["workers"], 1);
    assert_eq!(summary(&overridden)["workers"], 2);
}

#[test]
fn nothing_but_json_lines_reach_stdout_when_tests_and_the_bootstrap_print() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file("tests/bootstrap.php", "<?php\necho \"from bootstrap\\n\";\n")
        .tests(
            "A",
            "echo \"at load\\n\";\n\
             #[Test] function prints(): void { echo \"in test\\n\"; fwrite(STDOUT, \"direct\\n\"); fail('x'); }\n\
             #[Test] function passes(): void { echo \"passing\\n\"; assert_true(true); }\n",
        );

    let (lines, code, stderr) = project.jsonl_with_stderr(&["--verbose"]);

    // 行が全て JSON として読めたことは jsonl_with_stderr が確かめている
    assert_eq!(of_type(&lines, "test").len(), 2);
    for expected in ["from bootstrap", "at load", "direct"] {
        assert!(stderr.contains(expected), "{expected}: {stderr}");
    }
    let failed = of_type(&lines, "test")
        .into_iter()
        .find(|t| t["status"] == "failed")
        .unwrap();
    assert_eq!(failed["output"], "in test\n");
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_and_coverage_are_usage_errors_for_now() {
    let project = Project::new().tests("A", "#[Test] function a(): void { assert_true(true); }\n");

    for option in ["--fail-fast", "--coverage"] {
        let (lines, code) = project.jsonl(&[option]);

        assert_eq!(lines.len(), 1, "{option}: {lines:?}");
        assert_eq!(lines[0]["type"], "error");
        assert_eq!(lines[0]["kind"], "usage");
        assert_eq!(code, Some(2));
    }
}

#[test]
fn isolated_test_to_run_is_an_attribute_error_and_nothing_runs() {
    let project = Project::new().tests(
        "A",
        "#[Test]\n#[Isolated]\nfunction alone(): void { assert_true(true); }\n\
         #[Test] function writes(): void { file_put_contents(__DIR__ . '/../ran', 'x'); assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["type"], "error");
    assert_eq!(lines[0]["kind"], "attribute");
    assert_eq!(
        lines[0]["locations"],
        serde_json::json!([{"file": "tests/A.php", "line": 6}])
    );
    assert_eq!(code, Some(2));
    assert!(!project.dir.path().join("ran").exists());
}

#[test]
fn isolated_test_that_is_filtered_out_or_skipped_does_not_stop_the_run() {
    let project = Project::new().tests(
        "A",
        "#[Test, Isolated] function alone(): void { assert_true(true); }\n\
         #[Test, Isolated, Skip('後で')] function skipped(): void { assert_true(true); }\n\
         #[Test] function other(): void { assert_true(true); }\n",
    );

    let (filtered, filtered_code) = project.jsonl(&["--filter", "other"]);
    let (skipped, skipped_code) = project.jsonl(&["--filter", "skipped"]);

    assert_eq!(summary(&filtered)["passed"], 1);
    assert_eq!(filtered_code, Some(0));
    assert_eq!(summary(&skipped)["skipped"], 1);
    assert_eq!(skipped_code, Some(0));
}

#[test]
fn worker_that_ends_without_a_result_gives_the_earlier_lines_then_one_internal_error() {
    let project = Project::new().tests(
        "A",
        "#[Test] function first(): void { fail('先'); }\n\
         #[Test] function exits(): void { fwrite(STDERR, 'last words'); exit(4); }\n\
         #[Test] function after(): void { fail('後'); }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["type"], "test");
    assert_eq!(lines[0]["id"], "T\\A\\first");
    assert_eq!(lines[1]["type"], "error");
    assert_eq!(lines[1]["kind"], "internal");
    let message = lines[1]["message"].as_str().unwrap();
    assert!(message.contains("last words"), "{message}");
    assert!(of_type(&lines, "summary").is_empty());
    assert_eq!(code, Some(2));
}

#[test]
fn worker_that_ends_with_a_nonzero_status_after_returning_every_result_does_not_stop_the_run() {
    let project = Project::new().tests(
        "A",
        "register_shutdown_function(static function (): void { exit(3); });\n\
         #[Test] function passes(): void { assert_true(true); }\n\
         #[Test] function fails(): void { fail('理由'); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(of_type(&lines, "test").len(), 2, "{lines:?}");
    assert!(of_type(&lines, "error").is_empty(), "{lines:?}");
    let summary = summary(&lines);
    assert_eq!(summary["passed"], 1);
    assert_eq!(summary["failed"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn assertion_on_a_large_nested_value_is_reported_within_a_small_memory_limit() {
    let project = Project::new().tests(
        "A",
        "ini_set('memory_limit', '32M');\n\
         #[Test] function nested(): void { $value = 1; for ($i = 0; $i < 6; $i++) { $value = array_fill(0, 50, $value); } assert_eq($value, null); }\n\
         #[Test] function after(): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    let tests = of_type(&lines, "test");
    assert_eq!(tests.len(), 1, "{lines:?}");
    assert_eq!(tests[0]["id"], "T\\A\\nested");
    assert_eq!(tests[0]["failures"][0]["kind"], "assertion", "{lines:?}");
    let summary = summary(&lines);
    assert_eq!(summary["passed"], 1);
    assert_eq!(summary["failed"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn warnings_not_made_failures_are_counted_in_the_summary() {
    let project = Project::new()
        .file("ptest.toml", "fail_on_warning = false\n")
        .tests(
            "A",
            "$a = [];\n$a['at load'];\n#[Test] function warns(): void { $b = []; $b['x']; assert_true(true); }\n",
        );

    let (lines, code) = project.jsonl(&[]);

    let summary = summary(&lines);
    assert_eq!(summary["warnings"], 2);
    assert_eq!(summary["failed"], 0);
    assert_eq!(code, Some(0));
}

#[test]
fn deprecations_are_counted_and_printed_with_verbose_with_the_test_id_when_inside_a_test() {
    let project = Project::new().tests(
        "A",
        "trigger_error('読み込み', E_USER_DEPRECATED);\n\
         #[Test, Cases(['k' => [1]])] function deprecated(int $v): void { trigger_error('テスト', E_USER_DEPRECATED); trigger_error('テスト', E_USER_DEPRECATED); assert_true(true); }\n",
    );

    let (quiet, _) = project.jsonl(&[]);
    let (verbose, _) = project.jsonl(&["--verbose"]);

    assert_eq!(quiet.len(), 1);
    assert_eq!(summary(&quiet)["deprecations"], 3);
    let deprecations = of_type(&verbose, "deprecation");
    assert_eq!(deprecations.len(), 3);
    let outside: Vec<_> = deprecations
        .iter()
        .filter(|d| d.get("id").is_none())
        .collect();
    assert_eq!(outside.len(), 1);
    assert_eq!(outside[0]["file"], "tests/A.php");
    assert_eq!(outside[0]["line"], 5);
    let inside: Vec<_> = deprecations
        .iter()
        .filter(|d| d.get("id").is_some())
        .collect();
    assert!(inside.iter().all(|d| d["id"] == "T\\A\\deprecated[k]"));
    assert!(inside[0]["message"].as_str().unwrap().contains("テスト"));
}

#[test]
fn invalid_utf8_in_test_output_is_written_as_escapes_on_a_valid_json_line() {
    let project = Project::new().tests(
        "A",
        "#[Test] function bytes(): void { echo \"caf\\xE9\"; fail(\"m\\xE9\"); }\n",
    );

    let output = project.run(&["--format", "jsonl"]);

    let stdout = String::from_utf8(output.stdout).expect("標準出力は UTF-8");
    assert!(!stdout.contains('\u{FFFD}'));
    let line: Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(line["output"], "caf\\xE9");
    assert_eq!(line["failures"][0]["message"], "m\\xE9");
}

#[test]
fn pre_run_errors_are_reported_as_by_list() {
    let project = Project::new()
        .tests(
            "A",
            "function setup(): void {}\n#[Test] function a(): void {}\n",
        )
        .file(
            "tests/B.php",
            "<?php\nnamespace T\\A;\nfunction setup(): void {}\n",
        );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "duplicate_name");
    assert_eq!(lines[0]["locations"].as_array().unwrap().len(), 2);
    assert_eq!(code, Some(2));
}

#[test]
fn tests_of_each_file_run_on_one_worker_and_ptest_worker_is_its_number() {
    let body: String = (0..3)
        .map(|i| {
            format!("#[Test] function t{i}(): void {{ fail((string) getenv('PTEST_WORKER')); }}\n")
        })
        .collect();
    let project = Project::new()
        .tests("A", &body)
        .tests("B", &body)
        .tests("C", &body);

    let (lines, _) = project.jsonl(&["--workers", "2"]);

    for file in ["tests/A.php", "tests/B.php", "tests/C.php"] {
        let tests: Vec<&Value> = of_type(&lines, "test")
            .into_iter()
            .filter(|t| t["file"] == file)
            .collect();
        assert_eq!(tests.len(), 3);
        for test in &tests {
            assert_eq!(test["worker"], tests[0]["worker"]);
            assert_eq!(
                test["failures"][0]["message"].as_str().unwrap(),
                tests[0]["worker"].to_string()
            );
        }
    }
    assert_eq!(summary(&lines)["workers"], 2);
}

/// text 形式(既定)で実行し、標準出力、標準エラー出力、終了コードを返す。
fn text(project: &Project, args: &[&str]) -> (String, String, Option<i32>) {
    let output = project.run(args);
    (
        String::from_utf8(output.stdout).expect("標準出力は UTF-8"),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code(),
    )
}

const TEXT_TESTS: &str = "#[Test] function passes(): void { assert_true(true); }\n\
     #[Test('合計が合う')] function fails(): void { echo 'printed by test'; assert_eq(100, 250); }\n\
     #[Test, Skip('後で')] function skipped(): void {}\n";

#[test]
fn text_shows_each_failed_test_with_its_place_values_and_output_and_the_summary() {
    let project = Project::new().tests("A", TEXT_TESTS);

    let (stdout, _, code) = text(&project, &[]);

    for expected in [
        "T\\A\\fails",
        "合計が合う",
        "tests/A.php:6",
        "100",
        "250",
        "printed by test",
    ] {
        assert!(stdout.contains(expected), "{expected}: {stdout}");
    }
    // 成功とスキップのテストは、--verbose が無ければ出さない
    assert!(!stdout.contains("T\\A\\passes"), "{stdout}");
    // 集計の件数: 対象 3、成功 1、失敗 1、スキップ 1
    let numbers: Vec<&str> = stdout
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .collect();
    for count in ["3", "1"] {
        assert!(numbers.contains(&count), "{count}: {stdout}");
    }
    assert_eq!(code, Some(1));
}

#[test]
fn text_with_verbose_lists_passed_and_skipped_tests() {
    let project = Project::new().tests("A", TEXT_TESTS);

    let (stdout, _, _) = text(&project, &["--verbose"]);

    assert!(stdout.contains("T\\A\\passes"), "{stdout}");
    assert!(stdout.contains("T\\A\\skipped"), "{stdout}");
}

#[test]
fn text_pre_run_error_goes_to_stderr_and_stdout_stays_empty() {
    let project = Project::new().file("tests/broken.php", "<?php\n$a = ;\n");

    let (stdout, stderr, code) = text(&project, &[]);

    assert_eq!(stdout, "");
    assert!(stderr.contains("tests/broken.php"), "{stderr}");
    assert_eq!(code, Some(2));
}

#[test]
fn text_abort_goes_to_stderr_without_the_summary() {
    let project = Project::new().tests("A", "#[Test] function exits(): void { exit(1); }\n");

    let (stdout, stderr, code) = text(&project, &[]);

    assert!(!stderr.is_empty());
    assert!(!stdout.contains("T\\A\\exits"), "{stdout}");
    assert_eq!(code, Some(2));
}

#[test]
fn text_without_a_terminal_has_no_line_rewriting_control_characters() {
    let project = Project::new().tests("A", TEXT_TESTS);

    let (stdout, _, _) = text(&project, &["--verbose"]);

    assert!(
        !stdout.contains('\r') && !stdout.contains('\u{1b}'),
        "{stdout:?}"
    );
}

#[test]
fn text_abort_still_shows_the_tests_that_failed_before_it() {
    let project = Project::new().tests(
        "A",
        "#[Test] function fails_first(): void { fail('先'); }\n#[Test] function exits(): void { exit(1); }\n",
    );

    let (stdout, stderr, code) = text(&project, &[]);

    assert!(stdout.contains("T\\A\\fails_first"), "{stdout}");
    assert!(!stderr.is_empty());
    assert_eq!(code, Some(2));
}

#[test]
fn bootstrap_that_throws_stops_the_run_with_one_internal_error() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nthrow new \\RuntimeException('準備ファイルの例外');\n",
        )
        .tests(
            "A",
            "#[Test] function a(): void { fail('実行されない'); }\n",
        );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["type"], "error");
    assert_eq!(lines[0]["kind"], "internal");
    assert!(
        lines[0]["message"]
            .as_str()
            .unwrap()
            .contains("準備ファイルの例外")
    );
    assert_eq!(code, Some(2));
}

#[test]
fn test_file_that_throws_while_loading_stops_the_run_with_one_internal_error() {
    let project = Project::new().tests(
        "A",
        "throw new \\RuntimeException('読み込みの例外');\n#[Test] function a(): void { fail('実行されない'); }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "internal");
    assert!(
        lines[0]["message"]
            .as_str()
            .unwrap()
            .contains("読み込みの例外")
    );
    assert!(of_type(&lines, "summary").is_empty());
    assert_eq!(code, Some(2));
}
