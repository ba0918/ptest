//! 一時的なプロジェクトで `ptest run` を実行して、出力と終了コードを確かめる。

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Isolated, Skip, Test};\nuse function Ptest\\{assert_eq, assert_false, assert_true, fail};\n";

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

    /// `ptest run` を実行する。終わるのを `RUN_LIMIT` まで待つ。
    fn run(&self, args: &[&str]) -> Output {
        bounded(
            Command::new(env!("CARGO_BIN_EXE_ptest"))
                .arg("run")
                .args(args)
                .current_dir(self.dir.path()),
        )
    }

    /// `--format jsonl` で実行し、標準出力の各行と終了コードを返す。
    fn jsonl(&self, args: &[&str]) -> (Vec<Value>, Option<i32>) {
        let (lines, code, _) = self.jsonl_with_stderr(args);
        (lines, code)
    }

    fn jsonl_with_stderr(&self, args: &[&str]) -> (Vec<Value>, Option<i32>, String) {
        self.jsonl_with_env(args, &[])
    }

    /// `jsonl_with_stderr` と同じく実行する。ptest の環境に `env` を足す。
    fn jsonl_with_env(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> (Vec<Value>, Option<i32>, String) {
        let mut all = vec!["--format", "jsonl"];
        all.extend_from_slice(args);
        let output = bounded(
            Command::new(env!("CARGO_BIN_EXE_ptest"))
                .arg("run")
                .args(&all)
                .envs(env.iter().copied())
                .current_dir(self.dir.path()),
        );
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
    for expected in ["from bootstrap", "at load"] {
        assert!(stderr.contains(expected), "{expected}: {stderr}");
    }
    for unexpected in ["in test", "direct", "passing"] {
        assert!(!stderr.contains(unexpected), "{unexpected}: {stderr}");
    }
    let failed = of_type(&lines, "test")
        .into_iter()
        .find(|t| t["status"] == "failed")
        .unwrap();
    assert_eq!(failed["output"], "in test\ndirect\n");
    assert_eq!(code, Some(1));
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

/// `id` のテストの行。ちょうど1つあること。
fn test_line<'a>(lines: &'a [Value], id: &str) -> &'a Value {
    let found: Vec<&Value> = of_type(lines, "test")
        .into_iter()
        .filter(|l| l["id"] == id)
        .collect();
    assert_eq!(found.len(), 1, "{id}: {lines:?}");
    found[0]
}

/// テストの行の失敗の種別。起きた順。
fn kinds(line: &Value) -> Vec<String> {
    line["failures"]
        .as_array()
        .map(|failures| {
            failures
                .iter()
                .map(|f| f["kind"].as_str().expect("kind は文字列").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// 集計の成功、失敗、スキップ、未実行の合計が `total` に等しいことを確かめて、集計を返す。
fn consistent_summary(lines: &[Value]) -> &Value {
    let summary = summary(lines);
    let sum: u64 = ["passed", "failed", "skipped", "not_run"]
        .iter()
        .map(|k| summary[k].as_u64().expect("件数は整数"))
        .sum();
    assert_eq!(Some(sum), summary["total"].as_u64(), "{summary}");
    summary
}

#[test]
fn second_of_three_tests_that_calls_exit_is_a_crash_and_the_third_still_runs() {
    let project = Project::new().tests(
        "A",
        "#[Test] function first(): void { assert_true(true); }\n\
         #[Test] function exits(): void { exit(4); }\n\
         #[Test] function third(): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    assert_eq!(test_line(&lines, "T\\A\\first")["status"], "passed");
    let crashed = test_line(&lines, "T\\A\\exits");
    assert_eq!(crashed["status"], "failed");
    assert_eq!(kinds(crashed), vec!["crash"]);
    assert_eq!(crashed["worker"], 1);
    assert_eq!(test_line(&lines, "T\\A\\third")["status"], "passed");
    assert!(of_type(&lines, "error").is_empty(), "{lines:?}");
    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 3);
    assert_eq!(summary["failed"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_echoes_and_exits_is_a_crash_with_its_output_and_the_next_test_has_only_its_own() {
    let project = Project::new().tests(
        "A",
        "#[Test] function exits(): void { echo \"before exit\\n\"; fwrite(STDOUT, 'direct'); exit(1); }\n\
         #[Test] function next(): void { echo 'next'; fail('x'); }\n",
    );

    let (lines, code, stderr) = project.jsonl_with_stderr(&["--workers", "1"]);

    let crashed = test_line(&lines, "T\\A\\exits");
    assert_eq!(kinds(crashed), vec!["crash"]);
    assert_eq!(crashed["output"], "before exit\ndirect");
    assert_eq!(test_line(&lines, "T\\A\\next")["output"], "next");
    assert!(!stderr.contains("before exit"), "{stderr}");
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_runs_out_of_memory_is_a_crash_with_what_it_wrote_and_the_next_test_has_only_its_own() {
    let project = Project::new().tests(
        "A",
        "#[Test] function hungry(): void { echo 'hungry'; ini_set('memory_limit', '32M'); $a = []; while (true) { $a[] = str_repeat('x', 100000); } }\n\
         #[Test] function next(): void { echo 'next'; fail('x'); }\n",
    );

    let (lines, code) = project.jsonl(&["--workers", "1"]);

    let crashed = test_line(&lines, "T\\A\\hungry");
    assert_eq!(kinds(crashed), vec!["crash"]);
    let output = crashed["output"].as_str().expect("output がある");
    assert!(output.starts_with("hungry"), "{output}");
    assert_eq!(test_line(&lines, "T\\A\\next")["output"], "next");
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_writes_tens_of_mib_has_its_output_cut_down_and_the_run_goes_on() {
    // 1回 1 MiB を 30 回。3バイトの文字なので、切れ目は文字の途中に来うる
    let project = Project::new().tests(
        "A",
        "#[Test] function floods(): void { $chunk = str_repeat('あ', 349525) . 'a'; for ($i = 0; $i < 30; $i++) { echo $chunk; } fail('x'); }\n\
         #[Test] function next(): void { echo 'next'; fail('x'); }\n",
    );

    let started = Instant::now();
    let (lines, code) = project.jsonl(&["--workers", "1"]);
    let elapsed = started.elapsed();

    let output = test_line(&lines, "T\\A\\floods")["output"]
        .as_str()
        .expect("output がある");
    assert!(output.len() <= 1024 * 1024 + 200, "{}", output.len());
    assert!(
        output.contains("バイトを省きました"),
        "省いたことが書かれていない"
    );
    // UTF-8 として正しくないバイトは \xHH で表されるので、文字の途中で切っていれば現れる
    assert!(!output.contains("\\x"), "文字の途中で切れている");
    assert!(output.starts_with('あ') && output.ends_with('a'));
    assert_eq!(test_line(&lines, "T\\A\\next")["output"], "next");
    assert_eq!(code, Some(1));
    assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
}

#[test]
fn crash_line_has_a_duration_and_the_exit_status_but_no_place() {
    let project = Project::new().tests(
        "A",
        "#[Test] function exits(): void { usleep(50000); exit(4); }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    let crashed = test_line(&lines, "T\\A\\exits");
    let duration = crashed["duration_ms"].as_f64().expect("duration_ms は数値");
    assert!(duration >= 50.0, "{crashed}");
    let failure = &crashed["failures"][0];
    assert!(
        failure.get("file").is_none() && failure.get("line").is_none(),
        "{failure}"
    );
    let message = failure["message"].as_str().expect("message は文字列");
    assert!(message.contains("終了コード 4"), "{message}");
}

#[test]
fn test_killed_by_a_signal_is_a_crash_whose_message_names_the_signal() {
    let project = Project::new().tests(
        "A",
        "#[Test] function killed(): void { posix_kill(getmypid(), 9); sleep(5); }\n\
         #[Test] function after(): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    let crashed = test_line(&lines, "T\\A\\killed");
    assert_eq!(kinds(crashed), vec!["crash"]);
    let message = crashed["failures"][0]["message"].as_str().expect("文字列");
    assert!(message.contains("シグナル 9"), "{message}");
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_runs_out_of_memory_is_a_crash_and_the_next_test_runs() {
    let project = Project::new().tests(
        "A",
        "#[Test] function hungry(): void { ini_set('memory_limit', '32M'); $a = []; while (true) { $a[] = str_repeat('x', 100000); } }\n\
         #[Test] function after(): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\hungry")), vec!["crash"]);
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    consistent_summary(&lines);
    assert_eq!(code, Some(1));
}

#[test]
fn case_of_cases_that_calls_exit_is_a_crash_and_the_other_cases_run() {
    let project = Project::new().tests(
        "A",
        "#[Test, Cases(['a' => [1], 'b' => [2], 'c' => [3]])] function each(int $v): void { if ($v === 2) { exit(1); } assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(test_line(&lines, "T\\A\\each[a]")["status"], "passed");
    assert_eq!(kinds(test_line(&lines, "T\\A\\each[b]")), vec!["crash"]);
    assert_eq!(test_line(&lines, "T\\A\\each[c]")["status"], "passed");
    assert_eq!(consistent_summary(&lines)["total"], 3);
    assert_eq!(code, Some(1));
}

#[test]
fn cases_whose_values_end_the_worker_while_being_made_are_each_a_crash_and_the_next_test_runs() {
    let project = Project::new().tests(
        "A",
        "final class Ends { public function __construct() { exit(1); } }\n\
         #[Test, Cases([[new Ends()], [new Ends()]])] function each(Ends $v): void { assert_true(true); }\n\
         #[Test] function after(): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\each[0]")), vec!["crash"]);
    assert_eq!(kinds(test_line(&lines, "T\\A\\each[1]")), vec!["crash"]);
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    assert_eq!(consistent_summary(&lines)["total"], 3);
    assert_eq!(code, Some(1));
}

#[test]
fn worker_that_ends_while_discarding_unused_case_values_fails_no_test_and_the_run_goes_on() {
    // --filter で x の組だけを選ぶ。選ばれなかった組の値を捨てるときに、デストラクタが終わらせる
    let project = Project::new().tests(
        "A",
        "final class Ends { public function __destruct() { exit(1); } }\n\
         #[Test, Cases(['x' => [1], 'y' => [new Ends()]])] function each(mixed $v): void { assert_true(true); }\n\
         #[Test, Cases(['x' => [1]])] function later(int $v): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose", "--filter", "[x]"]);

    assert_eq!(test_line(&lines, "T\\A\\each[x]")["status"], "passed");
    assert_eq!(test_line(&lines, "T\\A\\later[x]")["status"], "passed");
    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 2);
    assert_eq!(code, Some(0));
}

/// 呼ばれた回数を `calls` に書き足してから組を返す `#[CasesFrom]` の関数。
const COUNTING_PROVIDER: &str = "function provider(): array { file_put_contents('calls', 'x', FILE_APPEND); return ['a' => [1], 'b' => [2], 'c' => [3]]; }\n";

#[test]
fn case_of_cases_from_that_calls_exit_is_a_crash_and_the_remaining_cases_run_after_calling_the_function_again()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{COUNTING_PROVIDER}#[Test, CasesFrom('provider')] function each(int $v): void {{ if ($v === 2) {{ exit(1); }} assert_true(true); }}\n"
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(test_line(&lines, "T\\A\\each[a]")["status"], "passed");
    assert_eq!(kinds(test_line(&lines, "T\\A\\each[b]")), vec!["crash"]);
    assert_eq!(test_line(&lines, "T\\A\\each[c]")["status"], "passed");
    assert_eq!(consistent_summary(&lines)["total"], 3);
    let calls = fs::read_to_string(project.dir.path().join("calls")).expect("呼ばれた");
    assert_eq!(calls.len(), 2);
    assert_eq!(code, Some(1));
}

#[test]
fn remaining_cases_are_data_failures_when_the_function_called_again_returns_other_keys() {
    let project = Project::new().tests(
        "A",
        "function provider(): array { $again = file_exists('called'); touch('called'); return $again ? ['x' => [1], 'y' => [2], 'z' => [3]] : ['a' => [1], 'b' => [2], 'c' => [3]]; }\n\
         #[Test, CasesFrom('provider')] function each(int $v): void { if ($v === 1) { exit(1); } assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\each[a]")), vec!["crash"]);
    assert_eq!(kinds(test_line(&lines, "T\\A\\each[b]")), vec!["data"]);
    assert_eq!(kinds(test_line(&lines, "T\\A\\each[c]")), vec!["data"]);
    assert_eq!(consistent_summary(&lines)["total"], 3);
    assert_eq!(code, Some(1));
}

#[test]
fn remaining_cases_are_data_failures_when_the_function_called_again_throws() {
    let project = Project::new().tests(
        "A",
        "function provider(): array { if (file_exists('called')) { throw new \\RuntimeException('二度目'); } touch('called'); return ['a' => [1], 'b' => [2]]; }\n\
         #[Test, CasesFrom('provider')] function each(int $v): void { if ($v === 1) { exit(1); } assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\each[a]")), vec!["crash"]);
    let rest = test_line(&lines, "T\\A\\each[b]");
    assert_eq!(kinds(rest), vec!["data"]);
    let message = rest["failures"][0]["message"].as_str().expect("文字列");
    assert!(message.contains("二度目"), "{message}");
    assert_eq!(consistent_summary(&lines)["total"], 2);
    assert_eq!(code, Some(1));
}

#[test]
fn remaining_cases_are_data_failures_without_another_call_when_the_function_called_again_ends_the_worker()
 {
    let project = Project::new().tests(
        "A",
        "function provider(): array { $again = file_exists('called'); file_put_contents('called', 'x', FILE_APPEND); if ($again) { exit(1); } return ['a' => [1], 'b' => [2], 'c' => [3]]; }\n\
         #[Test, CasesFrom('provider')] function each(int $v): void { if ($v === 1) { exit(1); } assert_true(true); }\n\
         #[Test] function after(): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\each[a]")), vec!["crash"]);
    assert_eq!(kinds(test_line(&lines, "T\\A\\each[b]")), vec!["data"]);
    assert_eq!(kinds(test_line(&lines, "T\\A\\each[c]")), vec!["data"]);
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    let calls = fs::read_to_string(project.dir.path().join("called")).expect("呼ばれた");
    assert_eq!(calls.len(), 2);
    assert_eq!(consistent_summary(&lines)["total"], 4);
    assert_eq!(code, Some(1));
}

#[test]
fn cases_from_function_that_calls_exit_is_a_crash_of_the_test_without_a_key_and_is_not_called_again()
 {
    let project = Project::new().tests(
        "A",
        "function provider(): array { file_put_contents('calls', 'x', FILE_APPEND); exit(1); }\n\
         #[Test, CasesFrom('provider')] function each(int $v): void { assert_true(true); }\n\
         #[Test] function after(): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\each")), vec!["crash"]);
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    let calls = fs::read_to_string(project.dir.path().join("calls")).expect("呼ばれた");
    assert_eq!(calls.len(), 1);
    assert_eq!(consistent_summary(&lines)["total"], 2);
    assert_eq!(code, Some(1));
}

#[test]
fn worker_started_again_after_a_crash_loads_the_bootstrap_again_with_the_same_ptest_worker() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nfile_put_contents('bootstraps', getenv('PTEST_WORKER') . \"\\n\", FILE_APPEND);\n",
        )
        .tests(
            "A",
            "#[Test] function first(): void { file_put_contents('worker', getenv('PTEST_WORKER')); exit(1); }\n\
             #[Test] function second(): void { assert_eq(file_get_contents('worker'), getenv('PTEST_WORKER')); }\n",
        );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\first")), vec!["crash"]);
    let second = test_line(&lines, "T\\A\\second");
    assert_eq!(second["status"], "passed", "{second}");
    assert_eq!(second["worker"], test_line(&lines, "T\\A\\first")["worker"]);
    let bootstraps =
        fs::read_to_string(project.dir.path().join("bootstraps")).expect("読み込まれた");
    let numbers: Vec<&str> = bootstraps.lines().collect();
    assert_eq!(numbers.len(), 2, "{bootstraps}");
    assert_eq!(numbers[0], numbers[1]);
    assert_eq!(code, Some(1));
}

#[test]
fn workers_in_the_summary_do_not_count_workers_started_again() {
    let body = "#[Test] function exits(): void { exit(1); }\n\
                #[Test] function exits_again(): void { exit(1); }\n\
                #[Test] function passes(): void { assert_true(true); }\n";
    let project = Project::new().tests("A", body).tests("B", body);

    let (lines, code) = project.jsonl(&["--workers", "2"]);

    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 6);
    assert_eq!(summary["failed"], 4);
    assert_eq!(summary["workers"], 2);
    assert_eq!(code, Some(1));
}

#[test]
fn bootstrap_that_fails_in_a_worker_started_again_stops_the_run_after_the_earlier_lines() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nif (file_exists('crashed')) { throw new \\RuntimeException('二度目の準備ファイル'); }\n",
        )
        .tests(
            "A",
            "#[Test] function first(): void { fail('先'); }\n\
             #[Test] function exits(): void { touch('crashed'); exit(1); }\n\
             #[Test] function after(): void { assert_true(true); }\n",
        );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines[0]["id"], "T\\A\\first");
    assert_eq!(kinds(test_line(&lines, "T\\A\\exits")), vec!["crash"]);
    let errors = of_type(&lines, "error");
    assert_eq!(errors.len(), 1, "{lines:?}");
    assert_eq!(lines.last(), Some(errors[0]));
    assert_eq!(errors[0]["kind"], "bootstrap");
    let message = errors[0]["message"].as_str().expect("文字列");
    assert!(message.contains("二度目の準備ファイル"), "{message}");
    assert!(of_type(&lines, "summary").is_empty());
    assert_eq!(code, Some(2));
}

/// `ptest` が終わるのを待つ上限。過ぎたら止めて、テストを失敗にする。
const RUN_LIMIT: Duration = Duration::from_secs(60);

/// `command` を、標準入力を空にして実行し、終わるのを `RUN_LIMIT` まで待つ。出力はファイルに受けるので、
/// テストが残したプロセスがパイプを持っていても待ち続けない。
fn bounded(command: &mut Command) -> Output {
    let logs = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let stdout = logs.path().join("stdout");
    let stderr = logs.path().join("stderr");
    let mut child = command
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).expect("ファイルを作れる"))
        .stderr(fs::File::create(&stderr).expect("ファイルを作れる"))
        .spawn()
        .expect("ptest のバイナリを起動できる");
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("終了の状態を読める") {
            break status;
        }
        if started.elapsed() > RUN_LIMIT {
            let _ignored = child.kill();
            let _ignored = child.wait();
            panic!(
                "ptest が {RUN_LIMIT:?} で終わらない: {}",
                String::from_utf8_lossy(&fs::read(&stderr).unwrap_or_default())
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Output {
        status,
        stdout: fs::read(&stdout).expect("出力を読める"),
        stderr: fs::read(&stderr).expect("出力を読める"),
    }
}

/// `ptest run` に渡す引数。
const RUN_ARGS: [&str; 4] = ["run", "--format", "jsonl", "--verbose"];

fn ptest_run(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command.args(RUN_ARGS).current_dir(root);
    command
}

/// 全てのテストが通り、終了コードが 0 であること。
fn assert_passed(output: &Output, passed: usize) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(&format!("\"passed\":{passed},")),
        "{stdout}"
    );
}

#[test]
fn environment_variables_whose_names_are_not_identifiers_and_pwd_reach_the_test_unchanged() {
    let project = Project::new().tests(
        "A",
        "#[Test] function sees(): void {\n\
         $seen = [getenv('A.B'), getenv('C-D'), getenv('E F'), getenv('PWD')];\n\
         assert_eq(['1', '2', '3', '/ptest/stale/pwd'], $seen);\n\
         }\n",
    );

    let output = bounded(
        ptest_run(project.dir.path())
            .env("A.B", "1")
            .env("C-D", "2")
            .env("E F", "3")
            .env("PWD", "/ptest/stale/pwd"),
    );

    assert_passed(&output, 1);
}

#[test]
fn project_whose_absolute_root_is_longer_than_150_bytes_runs() {
    let project = Project::new();
    let root = project
        .dir
        .path()
        .join("a".repeat(60))
        .join("b".repeat(60))
        .join("c".repeat(60));
    assert!(root.as_os_str().len() > 150, "{}", root.display());
    fs::create_dir_all(root.join("tests")).expect("ディレクトリを作れる");
    fs::write(
        root.join("tests/A.php"),
        format!("{HEADER}#[Test] function passes(): void {{ assert_true(true); }}\n"),
    )
    .expect("ファイルを書ける");

    let output = bounded(&mut ptest_run(&root));

    assert_passed(&output, 1);
}

/// `.ptest/` の下にあるもの: 直下の名前と、`.ptest/lib` の直下の数。書き出したライブラリだけなら
/// `(["lib"], 1)`。
fn ptest_dir_contents(root: &Path) -> (Vec<String>, usize) {
    let names = |dir: &Path| -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("ディレクトリを読める")
            .map(|e| {
                e.expect("ディレクトリを読める")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    };
    let ptest = root.join(".ptest");
    (names(&ptest), names(&ptest.join("lib")).len())
}

/// `root` の下に、設定の `php` にする実行できるスクリプトを書き、`ptest.toml` でそれを指定する。
fn use_php_wrapper(root: &Path, script: &str) {
    let wrapper = root.join("bin/php.sh");
    fs::create_dir_all(wrapper.parent().expect("親がある")).expect("ディレクトリを作れる");
    fs::write(&wrapper, script).expect("ファイルを書ける");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("権限を変えられる");
    fs::write(
        root.join("ptest.toml"),
        format!("php = \"{}\"\n", wrapper.display()),
    )
    .expect("ファイルを書ける");
}

const PASSES: &str = "#[Test] function passes(): void { assert_true(true); }\n";

#[test]
fn php_setting_that_changes_the_directory_before_starting_php_runs() {
    let project = Project::new().tests("A", PASSES);
    use_php_wrapper(project.dir.path(), "#!/bin/sh\ncd /tmp\nexec php \"$@\"\n");

    let output = bounded(&mut ptest_run(project.dir.path()));

    assert_passed(&output, 1);
}

#[test]
fn auto_prepend_file_that_changes_the_directory_runs() {
    let project = Project::new()
        .tests("A", PASSES)
        .file("prepend.php", "<?php\nchdir('/');\n");
    let prepend = project.dir.path().join("prepend.php");
    use_php_wrapper(
        project.dir.path(),
        &format!(
            "#!/bin/sh\nexec php -d auto_prepend_file='{}' \"$@\"\n",
            prepend.display()
        ),
    );

    let output = bounded(&mut ptest_run(project.dir.path()));

    assert_passed(&output, 1);
}

/// php の起動時に `hook` を読み込ませる。ワーカーの名前空間 `Ptest\Internal` に関数を定義すると、
/// ワーカーが名前空間を付けずに呼ぶ組み込み関数の代わりに呼ばれるので、ワーカーの特定の時点で
/// 起きることを作れる。
fn use_worker_hook(project: &Project, hook: &str) {
    let path = project.dir.path().join("hook.php");
    fs::write(&path, format!("<?php\nnamespace Ptest\\Internal;\n{hook}"))
        .expect("ファイルを書ける");
    use_php_wrapper(
        project.dir.path(),
        &format!(
            "#!/bin/sh\nexec php -d auto_prepend_file='{}' \"$@\"\n",
            path.display()
        ),
    );
}

/// テスト `$test` の実行の指示を受け取った直後(区切りを書く前)に、`$times` 回までワーカーを
/// 終わらせる。回数は、プロジェクトのルートの `deaths` に数える。
fn dies_on_receiving(test: &str, times: usize) -> String {
    format!(
        "function function_exists(string $name): bool {{\n\
           $deaths = (int) @file_get_contents(__DIR__ . '/deaths');\n\
           if (str_ends_with($name, '\\\\{test}') && $deaths < {times}) {{\n\
             file_put_contents(__DIR__ . '/deaths', (string) ($deaths + 1));\n\
             exit(7);\n\
           }}\n\
           return \\function_exists($name);\n\
         }}\n"
    )
}

#[test]
fn worker_that_ends_after_receiving_the_instruction_and_before_the_start_is_run_again_on_a_new_worker()
 {
    let project = Project::new().tests(
        "A",
        "#[Test] function first(): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); assert_true(true); }\n\
         #[Test] function target(): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); echo 'target'; fail('x'); }\n",
    );
    use_worker_hook(&project, &dies_on_receiving("target", 1));

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(test_line(&lines, "T\\A\\first")["status"], "passed");
    let target = test_line(&lines, "T\\A\\target");
    assert_eq!(kinds(target), vec!["assertion"]);
    assert_eq!(target["output"], "target");
    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 2);
    assert_eq!(summary["workers"], 1);
    let pids = fs::read_to_string(project.dir.path().join("pids")).expect("書かれている");
    let pids: Vec<&str> = pids.lines().collect();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1], "新しいワーカーで実行されていない");
    assert_eq!(code, Some(1));
}

#[test]
fn worker_that_ends_again_before_the_start_on_the_new_worker_stops_the_run() {
    let project = Project::new().tests(
        "A",
        "#[Test] function first(): void { fail('先'); }\n\
         #[Test] function target(): void { assert_true(true); }\n",
    );
    use_worker_hook(&project, &dies_on_receiving("target", 2));

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines[0]["id"], "T\\A\\first");
    let errors = of_type(&lines, "error");
    assert_eq!(errors.len(), 1, "{lines:?}");
    assert_eq!(errors[0]["kind"], "internal");
    let message = errors[0]["message"].as_str().expect("文字列");
    assert!(message.contains("T\\A\\target"), "{message}");
    assert!(of_type(&lines, "summary").is_empty());
    let deaths = fs::read_to_string(project.dir.path().join("deaths")).expect("書かれている");
    assert_eq!(deaths, "2");
    assert_eq!(code, Some(2));
}

#[test]
fn worker_whose_end_separator_does_not_arrive_is_started_again_and_the_next_test_has_its_own_output()
 {
    // テストが印を立てると、ワーカーは、そのテストの終わりの区切りを書かない
    let project = Project::new().tests(
        "A",
        "#[Test] function drops(): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); $GLOBALS['drop_end'] = true; echo 'dropped'; fail('x'); }\n\
         #[Test] function next(): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); echo 'next'; fail('x'); }\n",
    );
    use_worker_hook(
        &project,
        "function fwrite($stream, string $data, ?int $length = null): int|false {\n\
           if (!empty($GLOBALS['drop_end']) && preg_match('/^\\0ptest:[0-9a-f]+:end\\n$/', $data) === 1) {\n\
             $GLOBALS['drop_end'] = false;\n\
             return strlen($data);\n\
           }\n\
           return \\fwrite($stream, $data, $length);\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    let drops = test_line(&lines, "T\\A\\drops");
    assert_eq!(kinds(drops), vec!["assertion"]);
    assert_eq!(drops["output"], "dropped");
    assert_eq!(test_line(&lines, "T\\A\\next")["output"], "next");
    assert_eq!(consistent_summary(&lines)["workers"], 1);
    let pids = fs::read_to_string(project.dir.path().join("pids")).expect("書かれている");
    let pids: Vec<&str> = pids.lines().collect();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1], "同じワーカーで続けた");
    assert_eq!(code, Some(1));
}

#[test]
fn umask_without_the_owner_write_bit_runs_once_the_library_is_exported() {
    let project = Project::new().tests("A", PASSES);
    assert_passed(&bounded(&mut ptest_run(project.dir.path())), 1);

    for umask in ["0222", "0277"] {
        let mut command = Command::new("sh");
        command
            .args(["-c", "umask \"$0\" && exec \"$@\"", umask])
            .arg(env!("CARGO_BIN_EXE_ptest"))
            .args(RUN_ARGS)
            .current_dir(project.dir.path());

        let output = bounded(&mut command);

        assert_passed(&output, 1);
    }
}

/// `dir` とその下の全てのディレクトリの権限を `mode` にする。
fn set_directory_modes(dir: &Path, mode: u32) {
    fs::set_permissions(dir, fs::Permissions::from_mode(mode)).expect("権限を変えられる");
    for entry in fs::read_dir(dir).expect("ディレクトリを読める") {
        let entry = entry.expect("ディレクトリを読める");
        if entry.file_type().expect("種類が分かる").is_dir() {
            set_directory_modes(&entry.path(), mode);
        }
    }
}

/// 手放すときに、ディレクトリを書き込めるように戻す。戻さないと一時ディレクトリを消せない。
struct WritableAgain<'a>(&'a Path);

impl Drop for WritableAgain<'_> {
    fn drop(&mut self) {
        set_directory_modes(self.0, 0o755);
    }
}

#[test]
fn read_only_ptest_directory_runs_once_the_library_is_exported() {
    let project = Project::new().tests("A", PASSES);
    assert_passed(&bounded(&mut ptest_run(project.dir.path())), 1);
    let ptest = project.dir.path().join(".ptest");
    assert_eq!(
        ptest_dir_contents(project.dir.path()),
        (vec!["lib".to_owned()], 1)
    );
    set_directory_modes(&ptest, 0o555);
    let _restore = WritableAgain(&ptest);

    let output = bounded(&mut ptest_run(project.dir.path()));

    assert_passed(&output, 1);
}

#[test]
fn php_command_and_project_paths_with_spaces_start_the_worker() {
    let project = Project::new();
    let root = project.dir.path().join("my project");
    let wrapper = root.join("php bin/php wrapper.sh");
    fs::create_dir_all(wrapper.parent().expect("親がある")).expect("ディレクトリを作れる");
    fs::create_dir_all(root.join("tests")).expect("ディレクトリを作れる");
    fs::write(&wrapper, "#!/bin/sh\nexec php \"$@\"\n").expect("ファイルを書ける");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("権限を変えられる");
    fs::write(
        root.join("ptest.toml"),
        format!("php = \"{}\"\n", wrapper.display()),
    )
    .expect("ファイルを書ける");
    fs::write(
        root.join("tests/A.php"),
        format!("{HEADER}#[Test] function passes(): void {{ assert_true(true); }}\n"),
    )
    .expect("ファイルを書ける");

    let output = bounded(&mut ptest_run(&root));

    assert_passed(&output, 1);
}

/// php に Xdebug が入っているか。入っていなければ、検査を飛ばす理由を出す。
fn xdebug_is_loaded() -> bool {
    let loaded = Command::new("php")
        .env_remove("XDEBUG_MODE")
        .args(["-r", "echo extension_loaded('xdebug') ? 'yes' : 'no';"])
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|output| output.stdout == b"yes");
    if !loaded {
        eprintln!("php に Xdebug が入っていないので、この検査を飛ばした");
    }
    loaded
}

/// 環境変数 `XDEBUG_MODE` を `mode` にして(`None` なら消して)`root` で `ptest run` を実行する。
/// 検査を実行する環境の `XDEBUG_MODE` に左右されないようにする。
fn run_with_xdebug_mode(root: &Path, mode: Option<&str>) -> Output {
    let mut command = ptest_run(root);
    match mode {
        Some(mode) => command.env("XDEBUG_MODE", mode),
        None => command.env_remove("XDEBUG_MODE"),
    };
    bounded(&mut command)
}

/// テストの中から見た、Xdebug の有効なモードが `expected`(カンマ区切り)であることを確かめるテスト。
fn xdebug_modes_test(expected: &str) -> String {
    format!(
        "#[Test] function modes(): void {{ assert_eq('{expected}', implode(',', xdebug_info('mode'))); }}\n"
    )
}

#[test]
fn xdebug_develop_mode_from_the_environment_is_off_inside_the_tests() {
    if !xdebug_is_loaded() {
        return;
    }
    let project = Project::new().tests("A", &xdebug_modes_test(""));

    let output = run_with_xdebug_mode(project.dir.path(), Some("develop"));

    assert_passed(&output, 1);
}

#[test]
fn xdebug_develop_mode_from_the_ini_is_off_inside_the_tests() {
    if !xdebug_is_loaded() {
        return;
    }
    let project = Project::new().tests("A", &xdebug_modes_test(""));
    use_php_wrapper(
        project.dir.path(),
        "#!/bin/sh\nexec php -d xdebug.mode=develop \"$@\"\n",
    );

    let output = run_with_xdebug_mode(project.dir.path(), None);

    assert_passed(&output, 1);
}

#[test]
fn xdebug_modes_other_than_develop_stay_on_inside_the_tests() {
    if !xdebug_is_loaded() {
        return;
    }
    for (mode, expected) in [("debug,develop", "debug"), ("develop,coverage", "coverage")] {
        let project = Project::new().tests("A", &xdebug_modes_test(expected));

        let output = run_with_xdebug_mode(project.dir.path(), Some(mode));

        assert_passed(&output, 1);
    }
}

/// 例外を投げた関数に渡したオブジェクトを捨てたら、テストの中でデストラクタが動いたことを確かめる。
const FREED_AFTER_THROW: &str = "\
    final class Probe { public static bool $freed = false; public function __destruct() { self::$freed = true; } }\n\
    function throws(Probe $probe): void { throw new \\RuntimeException('投げる'); }\n\
    #[Test] function freed(): void {\n\
      $probe = new Probe();\n\
      try { throws($probe); } catch (\\RuntimeException $e) {}\n\
      unset($e, $probe);\n\
      assert_true(Probe::$freed, 'デストラクタが動いた');\n\
    }\n";

#[test]
fn object_passed_to_a_function_that_threw_is_freed_inside_the_test() {
    let project = Project::new().tests("A", FREED_AFTER_THROW);

    let output = run_with_xdebug_mode(project.dir.path(), None);

    assert_passed(&output, 1);
}

#[test]
fn object_passed_to_a_function_that_threw_is_freed_inside_the_test_in_xdebug_develop_mode() {
    if !xdebug_is_loaded() {
        return;
    }
    let project = Project::new().tests("A", FREED_AFTER_THROW);

    let output = run_with_xdebug_mode(project.dir.path(), Some("develop"));

    assert_passed(&output, 1);
}

#[test]
fn php_started_without_xdebug_runs_the_tests() {
    let project = Project::new().tests(
        "A",
        "#[Test] function no_xdebug(): void { assert_eq(false, extension_loaded('xdebug')); }\n",
    );
    // -n は php.ini を読まないので、php.ini で読み込む Xdebug も読み込まれない
    use_php_wrapper(project.dir.path(), "#!/bin/sh\nexec php -n \"$@\"\n");

    let output = run_with_xdebug_mode(project.dir.path(), None);

    assert_passed(&output, 1);
}

/// ループバックを有効にし、その IPv6 を止める。ネットワークの名前空間の中で実行する。
const WITHOUT_IPV6_LOOPBACK: &str =
    "ip link set lo up && sysctl -qw net.ipv6.conf.lo.disable_ipv6=1";

#[test]
fn run_where_the_loopback_has_no_ipv6_passes() {
    // ユーザとネットワークの名前空間を作れない環境(ip、sysctl が無い環境を含む)では確かめられない
    let prepared = Command::new("unshare")
        .args(["-rn", "sh", "-c", WITHOUT_IPV6_LOOPBACK])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !prepared {
        eprintln!("ネットワークの名前空間を用意できないので、この検査を飛ばした");
        return;
    }
    // 準備が効いていることを、テストの中で確かめる
    let project = Project::new().tests(
        "A",
        "#[Test] function has_no_ipv6_loopback(): void { assert_eq(false, @stream_socket_server('tcp://[::1]:0')); }\n",
    );
    let mut command = Command::new("unshare");
    command
        .args([
            "-rn",
            "sh",
            "-c",
            &format!("{WITHOUT_IPV6_LOOPBACK} && exec \"$@\""),
            "sh",
        ])
        .arg(env!("CARGO_BIN_EXE_ptest"))
        .args(RUN_ARGS)
        .current_dir(project.dir.path());

    let output = bounded(&mut command);

    assert_passed(&output, 1);
}

/// 本体(php の親プロセス)が持つソケットのうち、接続を待っているものの、ローカルのアドレスの一覧を
/// `$listening` に、持つソケットの数を `$sockets` に入れる PHP。接続先のアドレスに接続してみる
/// 確かめ方は、ほかの検査と同じプロセスで動かすと、閉じた後のアドレスへの接続がときどき成功した
/// (原因は特定していない)ので、本体のプロセス自身のソケットを見る。
const MAIN_LISTENING_PHP: &str = "\
    $stat = file_get_contents('/proc/self/stat');\n\
    $ppid = (int) explode(' ', substr($stat, strrpos($stat, ')') + 2))[1];\n\
    $inodes = [];\n\
    foreach (scandir(\"/proc/{$ppid}/fd\") as $fd) {\n\
      $link = @readlink(\"/proc/{$ppid}/fd/{$fd}\");\n\
      if ($link !== false && preg_match('/^socket:\\[(\\d+)\\]$/', $link, $m) === 1) { $inodes[$m[1]] = true; }\n\
    }\n\
    $sockets = count($inodes);\n\
    $listening = [];\n\
    foreach (['/proc/net/tcp', '/proc/net/tcp6'] as $table) {\n\
      foreach (array_slice(file($table), 1) as $row) {\n\
        $columns = preg_split('/\\s+/', trim($row));\n\
        if ($columns[3] === '0A' && isset($inodes[$columns[9]])) { $listening[] = $columns[1]; }\n\
      }\n\
    }\n";

#[test]
fn main_process_listens_no_more_once_every_worker_has_connected() {
    // どちらのテストも、両方のワーカーがテストを動かし始めてから(長くても 2 秒待って)確かめる
    let body = |name: &str| {
        format!(
            "#[Test] function t(): void {{\n\
               touch('running-{name}');\n\
               for ($n = 0; $n < 200 && !(file_exists('running-A') && file_exists('running-B')); $n++) {{ usleep(10000); }}\n\
               assert_true(file_exists('running-A') && file_exists('running-B'));\n\
               {MAIN_LISTENING_PHP}\
               assert_true($sockets > 0);\n\
               assert_eq([], $listening);\n\
             }}\n"
        )
    };
    let project = Project::new().tests("A", &body("A")).tests("B", &body("B"));

    let output = project.run(&["--format", "jsonl", "--verbose", "--workers", "2"]);

    assert_passed(&output, 2);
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
fn text_lists_only_the_files_with_a_failure_or_a_skip_and_counts_the_rest() {
    let project = Project::new()
        .tests(
            "A",
            "#[Test] function ok(): void { assert_true(true); }\n\
             #[Test] function ng(): void { fail('x'); }\n",
        )
        .tests(
            "B",
            "#[Test] function ok(): void { assert_true(true); }\n\
             #[Test, Skip('後で')] function later(): void {}\n",
        )
        .tests("C", "#[Test] function ok(): void { assert_true(true); }\n")
        .tests("D", "#[Test] function ok(): void { assert_true(true); }\n");

    let (stdout, _, code) = text(&project, &[]);

    let line_of = |path: &str| stdout.lines().find(|l| l.contains(path));
    let failed = line_of("tests/A.php").unwrap_or_else(|| panic!("{stdout}"));
    assert!(
        failed.contains("2 件") && failed.contains("✗ 1"),
        "{stdout}"
    );
    let skipped = line_of("tests/B.php").unwrap_or_else(|| panic!("{stdout}"));
    assert!(
        skipped.contains("2 件") && skipped.contains("○ 1"),
        "{stdout}"
    );
    assert!(line_of("tests/C.php").is_none(), "{stdout}");
    assert!(line_of("tests/D.php").is_none(), "{stdout}");
    assert!(stdout.contains("他の 2 ファイルは全て成功"), "{stdout}");
    assert_eq!(code, Some(1));
}

#[test]
fn text_shows_two_lines_of_code_around_the_place_of_a_failure() {
    let project = Project::new().tests(
        "A",
        "// 5\n// 6\n// 7\n#[Test] function ng(): void {\n    assert_eq(1, 2);\n}\n// 11\n// 12\n",
    );

    let (stdout, _, _) = text(&project, &[]);

    let lines: Vec<&str> = stdout.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.trim() == "at tests/A.php:9")
        .unwrap_or_else(|| panic!("{stdout}"));
    let code: Vec<String> = lines[at + 1..at + 6]
        .iter()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        code,
        [
            "7 │ // 7",
            "8 │ #[Test] function ng(): void {",
            "➜ 9 │ assert_eq(1, 2);",
            "10 │ }",
            "11 │ // 11",
        ],
        "{stdout}"
    );
}

#[test]
fn text_without_the_file_of_the_failure_place_shows_the_place_without_code() {
    let project = Project::new()
        .file(
            "tests/helper.inc",
            "<?php\nfunction helper_fails(): void { \\Ptest\\fail('helper'); }\n",
        )
        .tests(
            "A",
            "#[Test] function ng(): void {\n\
             require __DIR__ . '/helper.inc';\n\
             unlink(__DIR__ . '/helper.inc');\n\
             \\helper_fails();\n}\n",
        );

    let (stdout, _, code) = text(&project, &[]);

    assert!(stdout.contains("at tests/helper.inc:2"), "{stdout}");
    assert!(!stdout.contains("│ <?php"), "{stdout}");
    assert!(stdout.contains("失敗"), "{stdout}");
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
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nthrow new \\RuntimeException('準備ファイルの例外');\n",
        )
        .tests(
            "A",
            "#[Test] function exits(): void { assert_true(true); }\n",
        );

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
    // 作り直したワーカーで準備ファイルが失敗して、中止する
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nif (file_exists('crashed')) { throw new \\RuntimeException('二度目'); }\n",
        )
        .tests(
            "A",
            "#[Test] function fails_first(): void { fail('先'); }\n\
             #[Test] function exits(): void { touch('crashed'); exit(1); }\n\
             #[Test] function after(): void { assert_true(true); }\n",
        );

    let (stdout, stderr, code) = text(&project, &[]);

    assert!(stdout.contains("T\\A\\fails_first"), "{stdout}");
    assert!(!stderr.is_empty());
    assert_eq!(code, Some(2));
}

/// 準備ファイル `tests/bootstrap.php` の中身が `$bootstrap` のプロジェクト。テストは、実行されると
/// `ran` を作る。
fn project_with_bootstrap(bootstrap: &str) -> Project {
    Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file("tests/bootstrap.php", &format!("<?php\n{bootstrap}\n"))
        .tests(
            "A",
            "#[Test] function a(): void { touch('ran'); fail('実行されない'); }\n",
        )
}

#[test]
fn bootstrap_that_fails_stops_the_run_with_one_bootstrap_error_at_where_it_failed() {
    for (name, bootstrap, line, message) in [
        (
            "exception",
            "\nthrow new \\RuntimeException('準備ファイルの例外');",
            3,
            "準備ファイルの例外",
        ),
        (
            "fatal",
            "interface I { function m(); }\nclass C implements I {}",
            3,
            "abstract method",
        ),
        ("exit", "exit(3);", 1, "終了コード 3"),
    ] {
        let project = project_with_bootstrap(bootstrap);

        let (lines, code) = project.jsonl(&[]);

        assert_eq!(lines.len(), 1, "{name}: {lines:?}");
        assert_eq!(lines[0]["type"], "error", "{name}");
        assert_eq!(lines[0]["kind"], "bootstrap", "{name}: {}", lines[0]);
        assert_eq!(
            lines[0]["locations"],
            serde_json::json!([{"file": "tests/bootstrap.php", "line": line}]),
            "{name}"
        );
        let text = lines[0]["message"].as_str().expect("文字列");
        assert!(text.contains(message), "{name}: {text}");
        assert_no_absolute_root(&project, &lines);
        assert!(!project.dir.path().join("ran").exists(), "{name}");
        assert_eq!(code, Some(2), "{name}");
    }
}

#[test]
fn output_of_a_bootstrap_that_throws_reaches_stderr_and_the_error() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\necho \"bootstrap says\\n\";\nthrow new \\RuntimeException('準備ファイルの例外');\n",
        )
        .tests("A", "#[Test] function a(): void { fail('実行されない'); }\n");

    let (lines, code, stderr) = project.jsonl_with_stderr(&[]);

    assert_eq!(code, Some(2));
    assert!(stderr.contains("bootstrap says"), "{stderr}");
    let message = lines[0]["message"].as_str().expect("文字列");
    assert!(message.contains("bootstrap says"), "{message}");
}

#[test]
fn text_error_of_a_bootstrap_that_throws_does_not_repeat_the_output_already_on_stderr() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\necho \"bootstrap says\\n\";\nthrow new \\RuntimeException('準備ファイルの例外');\n",
        )
        .tests("A", "#[Test] function a(): void { fail('実行されない'); }\n");

    let output = project.run(&[]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr.matches("bootstrap says").count(), 1, "{stderr}");
    assert!(stderr.contains("エラー[bootstrap]"), "{stderr}");
    assert!(stderr.contains("準備ファイルの例外"), "{stderr}");
}

#[test]
fn output_of_a_test_file_that_fails_to_load_reaches_stderr_and_not_stdout() {
    for top in [
        "throw new \\RuntimeException('読み込みの例外');",
        "exit(3);",
    ] {
        let project = Project::new().tests(
            "A",
            &format!("echo \"test file says\\n\";\n{top}\n#[Test] function a(): void {{ fail('実行されない'); }}\n"),
        );

        let output = project.run(&["--format", "jsonl"]);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("test file says"), "{top}: {stderr}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains("test file says"), "{top}: {stdout}");
        assert_eq!(output.status.code(), Some(1), "{top}");
    }
}

/// 読み込みの最上位で `$top` を実行するファイル `A`(テスト2件)と、成功するテストのファイル `B`。
fn project_whose_file_fails_to_load(top: &str) -> Project {
    Project::new()
        .tests(
            "A",
            &format!(
                "{top}\n#[Test] function one(): void {{ fail('実行されない'); }}\n\
                 #[Test] function two(): void {{ fail('実行されない'); }}\n"
            ),
        )
        .tests(
            "B",
            "#[Test] function passes(): void { assert_true(true); }\n",
        )
}

#[test]
fn every_test_of_a_file_that_fails_to_load_is_a_load_failure_and_the_next_file_runs() {
    for (name, top, message) in [
        (
            "exception",
            "throw new \\RuntimeException('読み込みの例外');",
            "読み込みの例外",
        ),
        ("exit", "exit(3);", "終了コード 3"),
        (
            "fatal",
            "interface I { function m(); }\nclass C implements I {}",
            "abstract method",
        ),
    ] {
        let project = project_whose_file_fails_to_load(top);

        let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

        assert!(of_type(&lines, "error").is_empty(), "{name}: {lines:?}");
        for id in ["T\\A\\one", "T\\A\\two"] {
            let line = test_line(&lines, id);
            assert_eq!(line["status"], "failed", "{name}: {line}");
            assert_eq!(kinds(line), vec!["load"], "{name}: {line}");
            let text = line["failures"][0]["message"].as_str().expect("文字列");
            assert!(text.contains(message), "{name}: {text}");
        }
        assert_eq!(test_line(&lines, "T\\B\\passes")["status"], "passed");
        let summary = consistent_summary(&lines);
        assert_eq!(summary["total"], 3, "{name}");
        assert_eq!(summary["failed"], 2, "{name}");
        assert_eq!(summary["workers"], 1, "{name}");
        assert_no_absolute_root(&project, &lines);
        assert_eq!(code, Some(1), "{name}");
    }
}

#[test]
fn load_failure_by_an_exception_points_at_where_it_was_thrown() {
    let project =
        project_whose_file_fails_to_load("throw new \\RuntimeException('読み込みの例外');");

    let (lines, _) = project.jsonl(&["--workers", "1"]);

    let failure = &test_line(&lines, "T\\A\\one")["failures"][0];
    assert_eq!(failure["file"], "tests/A.php", "{failure}");
    assert_eq!(failure["line"], 5, "{failure}");
    assert!(failure["trace"].is_array(), "{failure}");
}

#[test]
fn load_failure_by_exit_or_a_fatal_error_has_no_place_and_a_fatal_error_names_it_in_the_message() {
    for (name, top) in [
        ("exit", "exit(3);"),
        (
            "fatal",
            "interface I { function m(); }\nclass C implements I {}",
        ),
    ] {
        let project = project_whose_file_fails_to_load(top);

        let (lines, _) = project.jsonl(&["--workers", "1"]);

        let failure = &test_line(&lines, "T\\A\\one")["failures"][0];
        assert!(failure.get("file").is_none(), "{name}: {failure}");
        if name == "fatal" {
            let message = failure["message"].as_str().expect("文字列");
            assert!(message.contains("tests/A.php:6"), "{message}");
        }
    }
}

#[test]
fn fatal_error_while_loading_does_not_reach_stdout_outside_the_failure() {
    let project =
        project_whose_file_fails_to_load("interface I { function m(); }\nclass C implements I {}");

    let output = project.run(&["--format", "jsonl", "--workers", "1"]);

    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        let value: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_ne!(value["type"], "error", "{line}");
    }
    assert!(!stdout.contains("Stack trace"), "{stdout}");
}

#[test]
fn cases_of_a_file_that_fails_to_load_are_one_failure_each_and_cases_from_is_one_without_a_key() {
    let project = Project::new().tests(
        "A",
        "function rows(): array { return [[1], [2]]; }\n\
         throw new \\RuntimeException('読み込みの例外');\n\
         #[Test, Cases(['a' => [1], 'b' => [2], 'c' => [3]])] function listed(int $x): void { assert_true(true); }\n\
         #[Test, CasesFrom('rows')] function from(int $x): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--workers", "1"]);

    for id in [
        "T\\A\\listed[a]",
        "T\\A\\listed[b]",
        "T\\A\\listed[c]",
        "T\\A\\from",
    ] {
        assert_eq!(kinds(test_line(&lines, id)), vec!["load"], "{id}");
    }
    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 4);
    assert_eq!(summary["failed"], 4);
    assert_eq!(code, Some(1));
}

#[test]
fn tests_after_a_crash_whose_file_fails_to_load_again_are_load_failures() {
    let project = Project::new()
        .tests(
            "A",
            "if (file_exists('crashed')) { throw new \\RuntimeException('二度目の読み込み'); }\n\
             #[Test] function first(): void { assert_true(true); }\n\
             #[Test, Cases(['a' => [1], 'b' => [2], 'c' => [3]])] function listed(int $x): void { if ($x === 1) { touch('crashed'); exit(1); } assert_true(true); }\n\
             #[Test] function last(): void { assert_true(true); }\n",
        )
        .tests("B", "#[Test] function passes(): void { assert_true(true); }\n");

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    assert_eq!(test_line(&lines, "T\\A\\first")["status"], "passed");
    assert_eq!(kinds(test_line(&lines, "T\\A\\listed[a]")), vec!["crash"]);
    for id in ["T\\A\\listed[b]", "T\\A\\listed[c]", "T\\A\\last"] {
        let line = test_line(&lines, id);
        assert_eq!(kinds(line), vec!["load"], "{line}");
    }
    assert_eq!(test_line(&lines, "T\\B\\passes")["status"], "passed");
    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 6);
    assert_eq!(summary["failed"], 4);
    assert_eq!(code, Some(1));
}

#[test]
fn file_that_fails_to_load_while_collections_are_skipped_explains_that_on_its_first_test() {
    let project = Project::new()
        .tests(
            "A",
            &format!(
                "{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
                leaves_loop("")
            ),
        )
        .tests(
            "B",
            "throw new \\RuntimeException('読み込みの例外');\n\
             #[Test] function one(): void { assert_true(true); }\n\
             #[Test] function two(): void { assert_true(true); }\n",
        );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(
        test_line(&lines, "T\\A\\last")["status"],
        "passed",
        "{lines:?}"
    );
    let one = test_line(&lines, "T\\B\\one");
    assert_eq!(kinds(one), vec!["load"]);
    let message = one["failures"][0]["message"].as_str().expect("文字列");
    assert!(message.contains("省いて"), "{message}");
    assert_eq!(kinds(test_line(&lines, "T\\B\\two")), vec!["load"]);
    assert_eq!(consistent_summary(&lines)["total"], 5);
    assert_eq!(code, Some(1));
}

#[test]
fn file_whose_load_fails_again_on_a_new_worker_after_a_destructor_ran_in_it_is_a_load_failure() {
    // 読み込みの中で自動の回収が動き、前のファイルのテストのデストラクタも動く。読み込みは、新しい
    // ワーカーでも例外で止まる
    let fill = "for ($i = 0; $i < 30000; $i++) { $o = new \\stdClass(); $o->self = $o; }";
    let project = Project::new()
        .tests(
            "A",
            &format!(
                "{WARM}{}#[Test] function after(): void {{ assert_true(true); }}\n",
                leaves_loop("fail('from destructor');")
            ),
        )
        .tests(
            "B",
            &format!(
                "{fill}\nthrow new \\RuntimeException('読み込みの例外');\n#[Test] function end(): void {{ assert_true(true); }}\n"
            ),
        );

    let (lines, code, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert!(of_type(&lines, "error").is_empty(), "{lines:?} {stderr}");
    let end = test_line(&lines, "T\\B\\end");
    assert_eq!(kinds(end), vec!["load"], "{end}");
    let message = end["failures"][0]["message"].as_str().expect("文字列");
    assert!(message.contains("読み込みの例外"), "{message}");
    assert_no_absolute_root(&project, &lines);
    assert_eq!(consistent_summary(&lines)["total"], 4);
    assert_eq!(code, Some(1));
}

fn php_has_pcntl() -> bool {
    Command::new("php")
        .args(["-r", "exit(function_exists('pcntl_fork') ? 0 : 1);"])
        .status()
        .is_ok_and(|status| status.success())
}

/// `spin` を `setting` にした実行で、スピン待ちの上限より長いテスト、出力して失敗するテスト、
/// fork するテスト、ワーカーを終わらせるテストが、それぞれ正しい結果になる。
fn tests_run_correctly_with_spin(setting: &str) {
    let fork = if php_has_pcntl() {
        "#[Test] function forks(): void { $pid = pcntl_fork(); if ($pid === 0) { return; } pcntl_waitpid($pid, $status); assert_true(true); }\n"
    } else {
        "#[Test] function forks(): void { assert_true(true); }\n"
    };
    let project = Project::new()
        .file("ptest.toml", &format!("spin = \"{setting}\"\n"))
        .tests(
            "A",
            &format!(
                "#[Test] function passes(): void {{ assert_true(true); }}\n\
                 #[Test] function sleeps(): void {{ usleep(20000); assert_true(true); }}\n\
                 #[Test] function echoes(): void {{ echo 'mine'; fail('x'); }}\n\
                 {fork}\
                 #[Test] function exits(): void {{ exit(4); }}\n\
                 #[Test] function after(): void {{ echo 'after'; fail('x'); }}\n"
            ),
        );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    for passed in ["passes", "sleeps", "forks"] {
        assert_eq!(
            test_line(&lines, &format!("T\\A\\{passed}"))["status"],
            "passed",
            "{lines:?}"
        );
    }
    assert_eq!(test_line(&lines, "T\\A\\echoes")["output"], "mine");
    assert_eq!(kinds(test_line(&lines, "T\\A\\exits")), vec!["crash"]);
    assert_eq!(test_line(&lines, "T\\A\\after")["output"], "after");
    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 6);
    assert_eq!(summary["failed"], 3);
    assert_eq!(code, Some(1));
}

#[test]
fn tests_run_correctly_with_spin_on() {
    tests_run_correctly_with_spin("on");
}

#[test]
fn tests_run_correctly_with_spin_off() {
    tests_run_correctly_with_spin("off");
}

/// 自分自身を指すオブジェクトを残すテストと、その次のテスト。デストラクタは `$action`(`fail`、`throw`、
/// `warn`、`echo`)をする。`echo` のテストは、出力を見るために本体で失敗させる。
fn leaves_a_loop(action: &str) -> String {
    let destructor = match action {
        "fail" => "fail('from destructor');",
        "throw" => "throw new \\RuntimeException('from destructor');",
        "warn" => "trigger_error('from destructor', E_USER_WARNING);",
        _ => "echo 'from destructor';",
    };
    let end = if action == "echo" {
        "fail('body');"
    } else {
        "assert_true(true);"
    };
    format!(
        "final class Loop {{ public ?Loop $self = null; public function __construct() {{ $this->self = $this; }} public function __destruct() {{ {destructor} }} }}\n\
         #[Test] function leaves(): void {{ new Loop(); {end} }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    )
}

/// デストラクタの動きごとに、`setup` で整えたプロジェクトで `leaves_a_loop` を実行し、デストラクタの
/// 失敗、warning、出力が残したテストの結果になり、次のテストが成功すること。
fn assert_loops_belong_to_the_test_that_left_them(setup: &dyn Fn(&Project)) {
    for action in ["fail", "throw", "warn", "echo"] {
        let project = Project::new().tests("A", &leaves_a_loop(action));
        setup(&project);

        let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

        let leaves = test_line(&lines, "T\\A\\leaves");
        let expected = match action {
            "fail" | "throw" => vec!["cleanup"],
            "warn" => vec!["warning"],
            _ => vec!["assertion"],
        };
        assert_eq!(kinds(leaves), expected, "{action}: {leaves}");
        if action == "echo" {
            assert_eq!(leaves["output"], "from destructor", "{action}: {leaves}");
        }
        assert_eq!(
            test_line(&lines, "T\\A\\next")["status"],
            "passed",
            "{action}: {lines:?}"
        );
        assert_eq!(code, Some(1));
    }
}

#[test]
fn destructor_of_an_object_pointing_to_itself_belongs_to_the_test_that_left_it() {
    assert_loops_belong_to_the_test_that_left_them(&|_| {});
}

#[test]
fn destructor_of_an_object_pointing_to_itself_belongs_to_the_test_that_left_it_when_php_disables_the_collector()
 {
    assert_loops_belong_to_the_test_that_left_them(&|project| {
        use_php_wrapper(
            project.dir.path(),
            "#!/bin/sh\nexec php -d zend.enable_gc=0 \"$@\"\n",
        );
    });
}

/// 捨てられるたびに、自分を指す新しいオブジェクトを作るクラス。循環参照の回収が終わらない。php が
/// 終わるときにも作り続け、メモリ不足の fatal error を標準出力に出す。
const BREEDER: &str = "final class Breeder { public ?Breeder $self = null; public function __construct() { $this->self = $this; } public function __destruct() { new Breeder(); } }\n";

#[test]
fn test_whose_destructors_keep_making_cycles_is_a_harness_failure_and_the_next_test_runs_on_a_new_worker()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{BREEDER}\
             #[Test] function breeds(): void {{ new Breeder(); assert_true(true); }}\n\
             #[Test] function next(): void {{ assert_true(true); }}\n"
        ),
    );

    let (lines, code, stderr) = project.jsonl_with_stderr(&["--verbose", "--workers", "1"]);

    let breeds = test_line(&lines, "T\\A\\breeds");
    assert_eq!(kinds(breeds), vec!["harness"], "{breeds}");
    let harness = &breeds["failures"][0];
    assert!(
        harness.get("file").is_none() && harness.get("line").is_none(),
        "{harness}"
    );
    assert_eq!(
        test_line(&lines, "T\\A\\next")["status"],
        "passed",
        "{lines:?}"
    );
    assert_eq!(consistent_summary(&lines)["workers"], 1);
    // 作り直すために終わらせたワーカーが、最後の区切りの後に書いたものは流さない
    assert!(!stderr.contains("Allowed memory size"), "{stderr}");
    assert_eq!(code, Some(1));
}

#[test]
fn cases_after_a_case_that_left_a_harness_failure_run_on_a_new_worker() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{BREEDER}\
             #[Test] #[Cases(['a' => [false], 'b' => [true], 'c' => [false]])] function each(bool $breed): void {{ if ($breed) {{ new Breeder(); }} assert_true(true); }}\n"
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    assert_eq!(
        test_line(&lines, "T\\A\\each[a]")["status"],
        "passed",
        "{lines:?}"
    );
    assert_eq!(kinds(test_line(&lines, "T\\A\\each[b]")), vec!["harness"]);
    assert_eq!(
        test_line(&lines, "T\\A\\each[c]")["status"],
        "passed",
        "{lines:?}"
    );
    assert_eq!(consistent_summary(&lines)["total"], 3);
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_leaves_a_buffer_that_cannot_be_closed_is_a_harness_failure_and_the_next_test_has_only_its_own_output()
 {
    // 閉じられないバッファと、flush はできるが閉じられないバッファ
    for flags in ["0", "PHP_OUTPUT_HANDLER_FLUSHABLE"] {
        let project = Project::new().tests(
            "A",
            &format!(
                "#[Test] function leaves(): void {{ ob_start(null, 0, {flags}); echo 'stuck'; assert_true(true); }}\n\
                 #[Test] function next(): void {{ echo 'next'; fail('x'); }}\n"
            ),
        );

        let (lines, code, stderr) = project.jsonl_with_stderr(&["--workers", "1"]);

        let leaves = test_line(&lines, "T\\A\\leaves");
        assert_eq!(kinds(leaves), vec!["harness"], "{flags}: {leaves}");
        assert_eq!(leaves["output"], "stuck", "{flags}");
        let next = test_line(&lines, "T\\A\\next");
        assert_eq!(kinds(next), vec!["assertion"], "{flags}: {next}");
        assert_eq!(next["output"], "next", "{flags}");
        // php が終わるときに流すバッファの中身は、どのテストのものでもないので捨てる
        assert!(!stderr.contains("stuck"), "{flags}: {stderr}");
        assert_eq!(code, Some(1));
    }
}

#[test]
fn test_that_closes_stdout_or_replaces_it_is_a_harness_failure_and_the_next_test_has_its_own_output()
 {
    for leave in [
        "fclose(STDOUT);",
        "fclose(STDOUT); $GLOBALS['f'] = fopen('replaced', 'w');",
    ] {
        let project = Project::new().tests(
            "A",
            &format!(
                "#[Test] function closes(): void {{ {leave} assert_true(true); }}\n\
                 #[Test] function next(): void {{ echo 'next'; fwrite(STDOUT, ' direct'); fail('x'); }}\n"
            ),
        );

        let (lines, code) = project.jsonl(&["--workers", "1"]);

        assert_eq!(
            kinds(test_line(&lines, "T\\A\\closes")),
            vec!["harness"],
            "{leave}"
        );
        assert_eq!(
            test_line(&lines, "T\\A\\next")["output"],
            "next direct",
            "{leave}"
        );
        assert_eq!(consistent_summary(&lines)["total"], 2);
        assert_eq!(code, Some(1));
    }
}

#[test]
fn test_that_removes_the_ptest_handler_with_a_bootstrap_handler_passes_and_the_worker_is_started_again_with_one_line_on_stderr()
 {
    for (name, operation) in [
        ("once", "restore_error_handler();"),
        (
            "every",
            "while (get_error_handler() !== null) { restore_error_handler(); }",
        ),
    ] {
        let project = Project::new()
            .file("ptest.toml", "bootstrap = \"bootstrap.php\"\n")
            .file(
                "bootstrap.php",
                "<?php\nset_error_handler(static fn (): bool => true);\nfile_put_contents(__DIR__ . '/starts', 'x', FILE_APPEND);\n",
            )
            .tests(
                "A",
                &format!(
                    "#[Test] function removes(): void {{ {operation} assert_true(true); }}\n\
                     #[Test] function warns(): void {{ $a = []; $a['y']; assert_true(true); }}\n"
                ),
            );

        let (lines, code, stderr) = project.jsonl_with_stderr(&["--verbose", "--workers", "1"]);

        assert_eq!(
            test_line(&lines, "T\\A\\removes")["status"],
            "passed",
            "{name}: {lines:?}"
        );
        assert_eq!(
            kinds(test_line(&lines, "T\\A\\warns")),
            vec!["warning"],
            "{name}"
        );
        let reasons: Vec<&str> = stderr
            .lines()
            .filter(|l| l.contains("作り直しました"))
            .collect();
        assert_eq!(reasons.len(), 1, "{name}: {stderr}");
        assert!(reasons[0].contains("T\\A\\removes"), "{name}: {stderr}");
        assert!(reasons[0].contains("エラーハンドラ"), "{name}: {stderr}");
        // 作り直したワーカーは、準備ファイルを読み込み直す
        assert_eq!(
            fs::read_to_string(project.dir.path().join("starts")).expect("準備ファイルが書いた"),
            "xx",
            "{name}"
        );
        assert_eq!(consistent_summary(&lines)["workers"], 1);
        assert_eq!(code, Some(1));
    }
}

#[test]
fn text_shows_the_harness_failure_with_its_explanation() {
    let project = Project::new().tests(
        "A",
        "#[Test] function leaves(): void { ob_start(null, 0, 0); assert_true(true); }\n",
    );

    let (stdout, _, code) = text(&project, &[]);

    for expected in ["T\\A\\leaves", "harness", "出力バッファ", "作り直しました"] {
        assert!(stdout.contains(expected), "{expected}: {stdout}");
    }
    assert_eq!(code, Some(1));
}

#[test]
fn test_after_one_that_closed_the_ptest_buffer_and_wrote_runs_on_a_new_worker_with_only_its_own_output()
 {
    let project = Project::new().tests(
        "A",
        "#[Test] function closes(): void { echo 'before'; ob_end_flush(); echo 'after'; fail('x'); }\n\
         #[Test] function next(): void { echo 'next'; fail('x'); }\n",
    );

    let (lines, code, stderr) = project.jsonl_with_stderr(&["--workers", "1"]);

    let closes = test_line(&lines, "T\\A\\closes");
    assert_eq!(kinds(closes), vec!["assertion", "harness"], "{closes}");
    assert_eq!(closes["output"], "beforeafter");
    assert_eq!(test_line(&lines, "T\\A\\next")["output"], "next");
    assert!(!stderr.contains("after"), "{stderr}");
    assert_eq!(code, Some(1));
}

/// 何も回収しなかった回収は全て時間がかかったとみなし、1回でもあれば、それ以降の境界の回収を省く設定。
const SKIP_COLLECTIONS: [(&str, &str); 1] = [("PTEST_COLLECT_LIMITS", "0:0:1")];

/// 境界の回収を省き始めるための、何も残さないテスト。
const WARM: &str = "#[Test] function warm(): void { assert_true(true); }\n";

/// 自分自身を指すオブジェクトを残すテスト `leaves`。デストラクタは `$destructor` を実行する。
fn leaves_loop(destructor: &str) -> String {
    format!(
        "final class Loop {{ public ?Loop $self = null; public function __construct() {{ $this->self = $this; }} public function __destruct() {{ {destructor} }} }}\n\
         #[Test] function leaves(): void {{ new Loop(); assert_true(true); }}\n"
    )
}

/// 出力の行のどこにも、プロジェクトのルートの絶対パスが無いこと。
fn assert_no_absolute_root(project: &Project, lines: &[Value]) {
    let roots = [
        project.dir.path().to_path_buf(),
        fs::canonicalize(project.dir.path()).expect("ルートを解決できる"),
    ];
    for line in lines {
        let text = line.to_string();
        for root in &roots {
            let root = root.to_str().expect("UTF-8");
            assert!(!text.contains(root), "{text}");
        }
    }
}

/// 省いた回収の後に表に出た失敗の説明に、省いたことと、省いた範囲の最初のテストが書かれていること。
fn assert_names_skipped_range(message: &Value, first: &str) {
    let message = message.as_str().expect("message は文字列");
    assert!(message.contains("省いて"), "{message}");
    assert!(message.contains(first), "{message}");
}

#[test]
fn destructor_left_while_collections_are_skipped_surfaces_at_the_last_test_of_the_file_with_an_explanation()
 {
    for action in ["fail", "throw", "warn", "echo"] {
        let destructor = match action {
            "fail" => "fail('from destructor');",
            "throw" => "throw new \\RuntimeException('from destructor');",
            "warn" => "trigger_error('from destructor', E_USER_WARNING);",
            _ => "echo 'from destructor';",
        };
        let end = if action == "echo" {
            "fail('body');"
        } else {
            "assert_true(true);"
        };
        let project = Project::new().tests(
            "A",
            &format!(
                "{WARM}{}#[Test] function last(): void {{ {end} }}\n",
                leaves_loop(destructor)
            ),
        );

        let (lines, code, _) =
            project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

        assert_eq!(
            test_line(&lines, "T\\A\\leaves")["status"],
            "passed",
            "{action}: {lines:?}"
        );
        let last = test_line(&lines, "T\\A\\last");
        let failures = last["failures"].as_array().expect("失敗がある");
        match action {
            "fail" | "throw" => {
                assert_eq!(kinds(last), vec!["cleanup"], "{action}: {last}");
                assert_names_skipped_range(&failures[0]["message"], "T\\A\\leaves");
            }
            "warn" => {
                assert_eq!(kinds(last), vec!["warning"], "{action}: {last}");
                assert_names_skipped_range(&failures[0]["message"], "T\\A\\leaves");
            }
            _ => {
                assert_eq!(kinds(last), vec!["assertion"], "{action}: {last}");
                let output = last["output"].as_str().expect("出力がある");
                assert!(output.contains("from destructor"), "{output}");
                assert!(
                    output.contains("省いて") && output.contains("T\\A\\leaves"),
                    "{output}"
                );
            }
        }
        assert_eq!(code, Some(1));
    }
}

#[test]
fn destructor_left_while_collections_are_skipped_that_php_collects_inside_the_next_test_has_the_explanation()
 {
    // 次のテストは、PHP の自動の回収が動く数の循環参照を作る。前のテストのデストラクタは、その中で動く
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function next(): void {{ for ($i = 0; $i < 30000; $i++) {{ $o = new \\stdClass(); $o->self = $o; }} assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(test_line(&lines, "T\\A\\leaves")["status"], "passed");
    let next = test_line(&lines, "T\\A\\next");
    assert_eq!(kinds(next), vec!["assertion"], "{next}");
    assert_names_skipped_range(&next["failures"][0]["message"], "T\\A\\leaves");
    assert_eq!(test_line(&lines, "T\\A\\last")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_makes_many_cycles_while_collections_are_skipped_stays_within_the_memory_limit() {
    // 自動の回収が動かなければ、200 万個の循環参照は 64 MiB に収まらない
    let project = Project::new().tests(
        "A",
        &format!(
            "ini_set('memory_limit', '64M');\n{WARM}{}\
             #[Test] function many(): void {{ for ($i = 0; $i < 2000000; $i++) {{ $o = new \\stdClass(); $o->self = $o; }} assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, _) = project.jsonl_with_env(&["--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(consistent_summary(&lines)["passed"], 4, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn summary_says_collections_were_skipped_when_the_run_skipped_boundary_collections() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, stderr) = project.jsonl_with_env(&["--workers", "1"], &SKIP_COLLECTIONS);

    assert!(stderr.contains("省きました"), "{stderr}");
    assert_eq!(summary(&lines)["collections_skipped"], true, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn summary_says_collections_were_not_skipped_in_an_ordinary_run() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, stderr) = project.jsonl_with_stderr(&["--workers", "1"]);

    assert!(!stderr.contains("省きました"), "{stderr}");
    assert_eq!(summary(&lines)["collections_skipped"], false, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn one_slow_collection_that_collected_nothing_does_not_start_skipping() {
    // 何も回収しなかった回収を全て時間がかかったとみなしても、続かなければ省かない
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, stderr) = project.jsonl_with_env(
        &["--verbose", "--workers", "1"],
        &[("PTEST_COLLECT_LIMITS", "0:0")],
    );

    let leaves = test_line(&lines, "T\\A\\leaves");
    assert_eq!(kinds(leaves), vec!["cleanup"], "{leaves}");
    let message = leaves["failures"][0]["message"].as_str().expect("文字列");
    assert!(!message.contains("省いて"), "{message}");
    assert!(!stderr.contains("省き"), "{stderr}");
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_collects_cycles_itself_while_collections_are_skipped_has_the_explanation_on_its_failures()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function collects(): void {{ gc_collect_cycles(); assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let collects = test_line(&lines, "T\\A\\collects");
    assert_eq!(kinds(collects), vec!["assertion"], "{collects}");
    assert_names_skipped_range(&collects["failures"][0]["message"], "T\\A\\leaves");
    assert_eq!(test_line(&lines, "T\\A\\last")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn destructor_left_while_collections_are_skipped_surfaces_before_a_worker_is_started_again() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function closes(): void {{ fclose(STDOUT); assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let closes = test_line(&lines, "T\\A\\closes");
    assert_eq!(kinds(closes), vec!["cleanup", "harness"], "{closes}");
    assert_names_skipped_range(&closes["failures"][0]["message"], "T\\A\\leaves");
    assert_eq!(test_line(&lines, "T\\A\\last")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn destructor_left_while_collections_are_skipped_surfaces_on_a_last_test_whose_cases_cannot_be_made()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             function broken(): array {{ throw new \\RuntimeException('no cases'); }}\n\
             #[Test] #[CasesFrom('broken')] function last(int $x): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let last = test_line(&lines, "T\\A\\last");
    assert_eq!(kinds(last), vec!["data", "cleanup"], "{last}");
    assert_names_skipped_range(&last["failures"][1]["message"], "T\\A\\leaves");
    assert_eq!(code, Some(1));
}

#[test]
fn destructors_that_keep_making_cycles_while_collections_are_skipped_are_still_a_harness_failure() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{BREEDER}{WARM}\
             #[Test] function breeds(): void {{ new Breeder(); assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n"
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let last = test_line(&lines, "T\\A\\last");
    assert_eq!(kinds(last), vec!["harness"], "{last}");
    assert_names_skipped_range(&last["failures"][0]["message"], "T\\A\\breeds");
    assert_eq!(code, Some(1));
}

#[test]
fn crash_while_collections_are_skipped_says_that_destructors_left_earlier_did_not_run() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function crashes(): void {{ exit(1); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let crashes = test_line(&lines, "T\\A\\crashes");
    assert_eq!(kinds(crashes), vec!["crash"], "{crashes}");
    let message = crashes["failures"][0]["message"]
        .as_str()
        .expect("message は文字列");
    assert!(message.contains("省いて"), "{message}");
    assert_eq!(code, Some(1));
}

#[test]
fn run_where_collections_are_skipped_says_so_once_on_stderr() {
    let project = Project::new()
        .tests("A", &format!("{WARM}{}", leaves_loop("")))
        .tests(
            "B",
            "#[Test] function warm(): void { assert_true(true); }\n\
             #[Test] function second(): void { assert_true(true); }\n\
             #[Test] function third(): void { assert_true(true); }\n",
        );

    let (lines, code, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "2"], &SKIP_COLLECTIONS);

    let notices: Vec<&str> = stderr.lines().filter(|l| l.contains("省き")).collect();
    assert_eq!(notices.len(), 1, "{stderr}");
    assert_eq!(consistent_summary(&lines)["passed"], 5);
    assert_eq!(code, Some(0));
}

#[test]
fn run_where_collections_are_cheap_says_nothing_about_skipping() {
    let project = Project::new().tests("A", &format!("{WARM}{}", leaves_loop("")));

    let (_, code, stderr) = project.jsonl_with_stderr(&["--verbose", "--workers", "1"]);

    assert!(!stderr.contains("省き"), "{stderr}");
    assert_eq!(code, Some(0));
}

#[test]
fn destructors_left_while_collections_are_skipped_surface_at_the_last_test_the_worker_runs() {
    let file = format!(
        "{WARM}{}#[Test] function end(): void {{ assert_true(true); }}\n",
        leaves_loop("fail('from destructor');")
    );
    let project = Project::new().tests("A", &file).tests("B", &file);

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    // 回収はワーカーの最後のテストの後に1回だけ行い、2つのファイルのデストラクタがそこで動く
    let failed = of_type(&lines, "test")
        .into_iter()
        .filter(|l| l["status"] == "failed")
        .collect::<Vec<_>>();
    assert_eq!(failed.len(), 1, "{lines:?}");
    assert_eq!(
        kinds(failed[0]),
        vec!["cleanup", "cleanup"],
        "{}",
        failed[0]
    );
    for failure in failed[0]["failures"].as_array().expect("失敗がある") {
        assert_names_skipped_range(&failure["message"], "\\leaves");
    }
    assert!(
        failed[0]["id"]
            .as_str()
            .expect("id は文字列")
            .ends_with("\\end"),
        "{}",
        failed[0]
    );
    assert_eq!(consistent_summary(&lines)["failed"], 1);
    assert_eq!(code, Some(1));
}

/// 回収を省いている間に、次のファイルの読み込み(`load`)か `#[CasesFrom]` の関数(`provider`)が、
/// PHP の自動の回収が動く数の循環参照の候補を作る。前のファイルのテストが残したオブジェクトの
/// デストラクタは `$destructor` をする。そのデストラクタはテストの外で動くが、その失敗は、省いた範囲の
/// 説明付きでどれかのテストの結果に入り、`error` の行にも異常終了にもならない。
fn destructor_run_by_outside_code_that_fills_the_root_buffer(place: &str, destructor: &str) {
    let fill = "for ($i = 0; $i < 30000; $i++) { $o = new \\stdClass(); $o->self = $o; }";
    let second = match place {
        "load" => format!("{fill}\n#[Test] function end(): void {{ assert_true(true); }}\n"),
        _ => format!(
            "function rows(): array {{ {fill} return [[1]]; }}\n#[Test] #[CasesFrom('rows')] function end(int $x): void {{ assert_true(true); }}\n"
        ),
    };
    let project = Project::new()
        .tests(
            "A",
            &format!(
                "{WARM}{}#[Test] function after(): void {{ assert_true(true); }}\n",
                leaves_loop(destructor)
            ),
        )
        .tests("B", &second);

    let (lines, code, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let name = format!("{place} {destructor}");
    assert!(
        of_type(&lines, "error").is_empty(),
        "{name}: {lines:?} {stderr}"
    );
    let failures: Vec<&Value> = of_type(&lines, "test")
        .into_iter()
        .flat_map(|l| {
            l["failures"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(move |_| l)
        })
        .collect();
    assert_eq!(failures.len(), 1, "{name}: {lines:?}");
    let failure = &failures[0]["failures"][0];
    assert_ne!(failure["kind"], "crash", "{name}: {failure}");
    let message = failure["message"].as_str().expect("文字列");
    assert!(message.contains("from destructor"), "{name}: {message}");
    assert_names_skipped_range(&failure["message"], "T\\A\\leaves");
    assert_no_absolute_root(&project, &lines);
    assert_eq!(consistent_summary(&lines)["total"], 4, "{name}");
    assert_eq!(code, Some(1), "{name}");
}

#[test]
fn destructor_that_fails_while_the_next_file_is_loaded_is_reported_with_the_explanation() {
    destructor_run_by_outside_code_that_fills_the_root_buffer("load", "fail('from destructor');");
}

#[test]
fn destructor_that_throws_while_the_next_file_is_loaded_is_reported_with_the_explanation() {
    destructor_run_by_outside_code_that_fills_the_root_buffer(
        "load",
        "throw new \\RuntimeException('from destructor');",
    );
}

#[test]
fn destructor_that_fails_inside_a_cases_from_function_is_reported_with_the_explanation() {
    destructor_run_by_outside_code_that_fills_the_root_buffer(
        "provider",
        "fail('from destructor');",
    );
}

#[test]
fn destructor_that_throws_inside_a_cases_from_function_is_reported_with_the_explanation() {
    destructor_run_by_outside_code_that_fills_the_root_buffer(
        "provider",
        "throw new \\RuntimeException('from destructor');",
    );
}

#[test]
fn cases_from_function_that_makes_many_cycles_while_collections_are_skipped_stays_within_the_memory_limit()
 {
    // 自動の回収が動かなければ、200 万個の循環参照は 64 MiB に収まらない
    let project = Project::new().tests(
        "A",
        &format!(
            "ini_set('memory_limit', '64M');\n{WARM}{}\
             function rows(): array {{ for ($i = 0; $i < 2000000; $i++) {{ $o = new \\stdClass(); $o->self = $o; }} return [[1]]; }}\n\
             #[Test] #[CasesFrom('rows')] function many(int $x): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, _) = project.jsonl_with_env(&["--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(consistent_summary(&lines)["passed"], 3, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn worker_that_ends_in_the_collection_after_its_last_test_is_a_crash_of_that_test() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function end(): void {{ assert_true(true); }}\n",
            leaves_loop("exit(3);")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let end = test_line(&lines, "T\\A\\end");
    assert_eq!(kinds(end), vec!["crash"], "{end}");
    assert_eq!(consistent_summary(&lines)["failed"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn test_without_assertions_that_collects_cycles_while_collections_are_skipped_is_not_explained_by_destructors()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function collects(): void {{ gc_collect_cycles(); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let collects = test_line(&lines, "T\\A\\collects");
    assert_eq!(kinds(collects), vec!["no_assertion"], "{collects}");
    let message = collects["failures"][0]["message"]
        .as_str()
        .expect("message は文字列");
    assert!(!message.contains("省いて"), "{message}");
    assert_eq!(code, Some(1));
}

#[test]
fn garbage_left_while_collections_are_skipped_does_not_pile_up_past_the_memory_limit() {
    let mut tests = String::from(
        "ini_set('memory_limit', '64M');\n\
         final class Big { public ?Big $self = null; public string $pad; public function __construct() { $this->self = $this; $this->pad = str_repeat('x', 1048576); } }\n",
    );
    tests.push_str(WARM);
    for i in 0..150 {
        tests.push_str(&format!(
            "#[Test] function leaves{i}(): void {{ new Big(); assert_true(true); }}\n"
        ));
    }
    let project = Project::new().tests("A", &tests);

    let (lines, code, _) = project.jsonl_with_env(&["--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(consistent_summary(&lines)["passed"], 151, "{lines:?}");
    assert_eq!(code, Some(0));
}

/// 回収を省いたまま、異常終了の失敗にならずにワーカーが終わった(作り直した)ことを示す、標準エラー出力の行。
fn ended_while_skipping(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|l| l.contains("省いた") && l.contains("報告されません"))
        .collect()
}

#[test]
fn worker_started_again_for_a_missing_end_separator_while_collections_are_skipped_says_so_on_stderr()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function drops(): void {{ $GLOBALS['drop_end'] = true; assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );
    use_worker_hook(
        &project,
        "function fwrite($stream, string $data, ?int $length = null): int|false {\n\
           if (!empty($GLOBALS['drop_end']) && preg_match('/^\\0ptest:[0-9a-f]+:end\\n$/', $data) === 1) {\n\
             $GLOBALS['drop_end'] = false;\n\
             return strlen($data);\n\
           }\n\
           return \\fwrite($stream, $data, $length);\n\
         }\n",
    );

    let (_, _, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(ended_while_skipping(&stderr).len(), 1, "{stderr}");
}

#[test]
fn worker_that_ends_before_the_start_while_collections_are_skipped_says_so_on_stderr() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function target(): void {{ assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );
    use_worker_hook(&project, &dies_on_receiving("target", 1));

    let (lines, _, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(test_line(&lines, "T\\A\\target")["status"], "passed");
    assert_eq!(ended_while_skipping(&stderr).len(), 1, "{stderr}");
}

#[test]
fn run_stopped_while_collections_are_skipped_says_so_on_stderr() {
    // ワーカーが、最後のテスト関数が宣言されていないと答える(本体は実行を中止する)
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );
    use_worker_hook(
        &project,
        "function function_exists(string $name): bool { return str_ends_with($name, '\\\\last') ? false : \\function_exists($name); }\n",
    );

    let (lines, code, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(of_type(&lines, "error").len(), 1, "{lines:?}");
    assert_eq!(ended_while_skipping(&stderr).len(), 1, "{stderr}");
    assert_eq!(code, Some(2));
}

#[test]
fn destructor_left_while_collections_are_skipped_surfaces_on_a_last_test_with_no_cases_or_a_failed_set_up()
 {
    for (name, last, expected) in [
        (
            "no cases",
            "function none(): array { return []; }\n#[Test] #[CasesFrom('none')] function last(int $x): void { assert_true(true); }\n",
            vec!["data", "cleanup"],
        ),
        (
            "set-up",
            "#[BeforeEach] function setup(): void { static $calls = 0; if (++$calls === 3) { throw new \\RuntimeException('setup'); } }\n#[Test] function last(): void { assert_true(true); }\n",
            vec!["setup", "cleanup"],
        ),
    ] {
        let project = Project::new().tests(
            "A",
            &format!("{WARM}{}{last}", leaves_loop("fail('from destructor');")),
        );

        let (lines, code, _) =
            project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

        let line = test_line(&lines, "T\\A\\last");
        assert_eq!(kinds(line), expected, "{name}: {line}");
        assert_names_skipped_range(&line["failures"][1]["message"], "T\\A\\leaves");
        assert_eq!(code, Some(1));
    }
}

/// テスト本体が、フレームワークの後始末と同じく、積まれているエラーハンドラを全て外す。
const REMOVES_EVERY_HANDLER: &str =
    "while (get_error_handler() !== null) { restore_error_handler(); }";

/// 外されたら warning を出すオブジェクト。
const NOISY: &str =
    "final class Noisy { public function __destruct() { $a = []; $b = $a['in destructor']; } }\n";

#[test]
fn warnings_after_the_test_removed_every_handler_are_counted_in_clean_up_and_in_destructors_ptest_discards()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{NOISY}\
             #[Test] function in_cleanup(): void {{ \\Ptest\\cleanup(static function (): void {{ $a = []; $b = $a['in cleanup']; }}); {REMOVES_EVERY_HANDLER} assert_true(true); }}\n\
             #[Test] function in_destructor(): void {{ $o = new Noisy(); \\Ptest\\cleanup(static function () use ($o): void {{}}); unset($o); {REMOVES_EVERY_HANDLER} assert_true(true); }}\n\
             #[Test] function in_set_up(): void {{ assert_true(true); }}\n\
             #[Test] function after(): void {{ assert_true(true); }}\n"
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    for id in ["T\\A\\in_cleanup", "T\\A\\in_destructor"] {
        let line = test_line(&lines, id);
        assert_eq!(kinds(line), vec!["warning"], "{line}");
    }
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn warning_in_a_set_up_after_an_earlier_set_up_removed_every_handler_is_counted() {
    let project = Project::new().tests(
        "A",
        &format!(
            "#[BeforeEach] function removes(): void {{ {REMOVES_EVERY_HANDLER} }}\n\
             #[BeforeEach] function warns(): void {{ $a = []; $b = $a['in set-up']; }}\n\
             #[Test] function t(): void {{ assert_true(true); }}\n"
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\t")), vec!["warning"]);
    assert_eq!(code, Some(1));
}

#[test]
fn suppressed_excluded_and_deprecated_after_the_test_removed_every_handler_fail_nothing() {
    let project = Project::new().tests(
        "A",
        &format!(
            "#[Test] function suppressed(): void {{ \\Ptest\\cleanup(static function (): void {{ $a = []; $b = @$a['x']; }}); {REMOVES_EVERY_HANDLER} assert_true(true); }}\n\
             #[Test] function excluded(): void {{ \\Ptest\\cleanup(static function (): void {{ error_reporting(E_ALL & ~E_WARNING); $a = []; $b = $a['x']; }}); {REMOVES_EVERY_HANDLER} assert_true(true); }}\n\
             #[Test] function deprecated(): void {{ \\Ptest\\cleanup(static function (): void {{ trigger_error('old', E_USER_DEPRECATED); }}); {REMOVES_EVERY_HANDLER} assert_true(true); }}\n"
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    for id in ["T\\A\\suppressed", "T\\A\\excluded", "T\\A\\deprecated"] {
        assert_eq!(test_line(&lines, id)["status"], "passed", "{lines:?}");
    }
    assert_eq!(consistent_summary(&lines)["deprecations"], 1);
    assert_eq!(code, Some(0));
}

/// 上限時間を 1 秒にした設定。
const ONE_SECOND: &str = "timeout = 1\n";

#[test]
fn test_over_the_time_limit_is_a_timeout_and_the_next_test_runs_on_a_new_worker() {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        "#[Test] function first(): void { assert_true(true); }\n\
         #[Test] function loops(): void { file_put_contents('loops-pid', (string) getmypid()); echo 'before the loop'; while (true) {} }\n\
         #[Test] function third(): void { file_put_contents('third-pid', (string) getmypid()); assert_true(true); }\n",
    );

    let started = Instant::now();
    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(test_line(&lines, "T\\A\\first")["status"], "passed");
    let loops = test_line(&lines, "T\\A\\loops");
    assert_eq!(kinds(loops), vec!["timeout"], "{loops}");
    assert!(loops["failures"][0].get("file").is_none(), "{loops}");
    assert_eq!(loops["output"], "before the loop");
    assert_eq!(test_line(&lines, "T\\A\\third")["status"], "passed");
    let read =
        |name: &str| fs::read_to_string(project.dir.path().join(name)).expect("書かれている");
    let (loops_pid, third_pid) = (read("loops-pid"), read("third-pid"));
    assert_ne!(loops_pid, third_pid, "同じワーカーで続けた");
    assert!(
        !Path::new(&format!("/proc/{loops_pid}")).exists(),
        "止めたワーカー {loops_pid} が残っている"
    );
    let summary = consistent_summary(&lines);
    assert_eq!(summary["workers"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_ignores_sigterm_is_stopped_at_the_time_limit() {
    if !php_has_pcntl() {
        return;
    }
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        "#[Test] function ignores(): void { pcntl_signal(SIGTERM, SIG_IGN); while (true) { pcntl_signal_dispatch(); } }\n",
    );

    let (lines, code) = project.jsonl(&["--workers", "1"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\ignores")), vec!["timeout"]);
    assert_eq!(code, Some(1));
}

#[test]
fn test_over_the_time_limit_with_a_child_holding_its_stdout_does_not_keep_the_run_waiting() {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        "#[Test] function spawns(): void { $p = proc_open(['sleep', '30'], [1 => STDOUT], $pipes); file_put_contents('child-pid', (string) proc_get_status($p)['pid']); while (true) {} }\n\
         #[Test] function next(): void { assert_true(true); }\n",
    );

    let started = Instant::now();
    let (lines, code) = project.jsonl(&["--workers", "1"]);
    let elapsed = started.elapsed();

    if let Ok(pid) = fs::read_to_string(project.dir.path().join("child-pid")) {
        let _ignored = Command::new("kill").arg(pid.trim()).status();
    }
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert_eq!(kinds(test_line(&lines, "T\\A\\spawns")), vec!["timeout"]);
    assert_eq!(consistent_summary(&lines)["passed"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn destructor_that_does_not_end_after_the_test_is_a_timeout_of_that_test() {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        &format!(
            "{}#[Test] function next(): void {{ assert_true(true); }}\n",
            leaves_loop("while (true) {}")
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\leaves")), vec!["timeout"]);
    assert_eq!(test_line(&lines, "T\\A\\next")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn time_limit_is_counted_for_each_case() {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        "#[Test, Cases([[1], [2], [3]])] function half(int $x): void { usleep(500000); assert_true(true); }\n\
         function rows(): array { return [[1], [2], [3]]; }\n\
         #[Test, CasesFrom('rows')] function from(int $x): void { usleep(500000); assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--workers", "1"]);

    assert_eq!(consistent_summary(&lines)["passed"], 6, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn test_over_the_time_limit_while_collections_are_skipped_explains_that_in_its_timeout() {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function loops(): void {{ while (true) {{}} }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let loops = test_line(&lines, "T\\A\\loops");
    assert_eq!(kinds(loops), vec!["timeout"]);
    let message = loops["failures"][0]["message"].as_str().expect("文字列");
    assert!(message.contains("省いて"), "{message}");
    assert_eq!(code, Some(1));
}

#[test]
fn collection_carried_over_past_the_last_test_that_does_not_end_adds_a_timeout_to_that_test() {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("while (true) {}")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let last = test_line(&lines, "T\\A\\last");
    assert_eq!(kinds(last), vec!["timeout"], "{last}");
    let message = last["failures"][0]["message"].as_str().expect("文字列");
    assert!(message.contains("持ち越した"), "{message}");
    assert_eq!(consistent_summary(&lines)["failed"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn test_file_whose_load_does_not_end_is_a_load_failure_of_each_test_and_the_next_file_runs() {
    let project = Project::new()
        .file("ptest.toml", ONE_SECOND)
        .tests(
            "A",
            "while (true) {}\n#[Test] function one(): void { assert_true(true); }\n\
             #[Test] function two(): void { assert_true(true); }\n",
        )
        .tests(
            "B",
            "#[Test] function passes(): void { assert_true(true); }\n",
        );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    for id in ["T\\A\\one", "T\\A\\two"] {
        let line = test_line(&lines, id);
        assert_eq!(kinds(line), vec!["load"], "{line}");
        let message = line["failures"][0]["message"].as_str().expect("文字列");
        assert!(message.contains("上限時間"), "{message}");
    }
    assert_eq!(test_line(&lines, "T\\B\\passes")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn bootstrap_that_does_not_end_stops_the_run_with_a_bootstrap_error() {
    let project = project_with_bootstrap("while (true) {}");
    fs::write(
        project.dir.path().join("ptest.toml"),
        format!("bootstrap = \"tests/bootstrap.php\"\n{ONE_SECOND}"),
    )
    .expect("ファイルを書ける");

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "bootstrap");
    assert_eq!(
        lines[0]["locations"],
        serde_json::json!([{"file": "tests/bootstrap.php", "line": 1}])
    );
    let message = lines[0]["message"].as_str().expect("文字列");
    assert!(message.contains("上限時間"), "{message}");
    assert_eq!(code, Some(2));
}

#[test]
fn cases_from_function_that_does_not_end_is_a_data_failure_of_the_test_without_a_key() {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        "function rows(): array { while (true) {} }\n\
         #[Test, CasesFrom('rows')] function from(int $x): void { assert_true(true); }\n\
         #[Test] function next(): void { assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    let from = test_line(&lines, "T\\A\\from");
    assert_eq!(kinds(from), vec!["data"], "{from}");
    let message = from["failures"][0]["message"].as_str().expect("文字列");
    assert!(message.contains("上限時間"), "{message}");
    assert_eq!(test_line(&lines, "T\\A\\next")["status"], "passed");
    assert_eq!(consistent_summary(&lines)["total"], 2);
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_keeps_raising_deprecations_or_writing_is_still_stopped_at_the_time_limit() {
    for (name, body) in [
        (
            "deprecations",
            "while (true) { trigger_error('old', E_USER_DEPRECATED); }",
        ),
        ("output", "while (true) { echo str_repeat('x', 65536); }"),
    ] {
        let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
            "A",
            &format!("#[Test] function keeps(): void {{ {body} }}\n"),
        );

        let started = Instant::now();
        let (lines, _) = project.jsonl(&["--workers", "1"]);

        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{name}: {:?}",
            started.elapsed()
        );
        assert_eq!(
            kinds(test_line(&lines, "T\\A\\keeps")),
            vec!["timeout"],
            "{name}"
        );
    }
}

#[test]
fn remaining_cases_are_data_failures_when_calling_the_function_again_does_not_end() {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        "function rows(): array { if (file_exists('crashed')) { while (true) {} } return [[1], [2], [3]]; }\n\
         #[Test, CasesFrom('rows')] function from(int $x): void { if ($x === 1) { touch('crashed'); exit(1); } assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--workers", "1"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\from[0]")), vec!["crash"]);
    for id in ["T\\A\\from[1]", "T\\A\\from[2]"] {
        let line = test_line(&lines, id);
        assert_eq!(kinds(line), vec!["data"], "{line}");
        let message = line["failures"][0]["message"].as_str().expect("文字列");
        assert!(message.contains("上限時間"), "{message}");
    }
    assert_eq!(consistent_summary(&lines)["total"], 3);
    assert_eq!(code, Some(1));
}

/// 実行されると、プロジェクトのルートに `ran-{name}` を作って成功するテスト `name`。
fn marks(name: &str) -> String {
    format!("#[Test] function {name}(): void {{ touch('ran-{name}'); assert_true(true); }}\n")
}

fn ran(project: &Project, name: &str) -> bool {
    project.dir.path().join(format!("ran-{name}")).exists()
}

/// 未実行の件数を確かめる。
fn assert_counts(lines: &[Value], passed: u64, failed: u64, skipped: u64, not_run: u64) {
    let summary = consistent_summary(lines);
    assert_eq!(
        [
            &summary["passed"],
            &summary["failed"],
            &summary["skipped"],
            &summary["not_run"]
        ],
        [passed, failed, skipped, not_run],
        "{summary}"
    );
}

#[test]
fn fail_fast_starts_no_test_after_the_first_failure() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{}#[Test] function fails(): void {{ fail('x'); }}\n{}{}{}",
            marks("one"),
            marks("three"),
            marks("four"),
            marks("five")
        ),
    );

    let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "1"]);

    assert_counts(&lines, 1, 1, 0, 3);
    assert!(ran(&project, "one"));
    for name in ["three", "four", "five"] {
        assert!(!ran(&project, name), "{name} が実行された");
    }
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_with_several_workers_counts_every_test() {
    let mut project = Project::new();
    for file in ["A", "B", "C", "D"] {
        let mut body = String::new();
        for i in 0..5 {
            body.push_str(&marks(&format!("{}{i}", file.to_lowercase())));
        }
        if file == "A" {
            body.push_str("#[Test] function fails(): void { fail('x'); }\n");
        }
        project = project.tests(file, &body);
    }

    let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "3"]);

    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 21);
    assert!(summary["failed"].as_u64() >= Some(1), "{summary}");
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_stops_at_a_crash_a_timeout_and_a_load_failure() {
    for (name, body) in [
        ("crash", "#[Test] function stops(): void { exit(1); }\n"),
        (
            "timeout",
            "#[Test] function stops(): void { while (true) {} }\n",
        ),
        (
            "warning",
            "#[Test] function stops(): void { $a = []; $b = $a['x']; assert_true(true); }\n",
        ),
    ] {
        let project = Project::new()
            .file("ptest.toml", ONE_SECOND)
            .tests("A", &format!("{}{body}{}", marks("one"), marks("after")))
            .tests("B", &marks("other"));

        let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "1"]);

        assert_counts(&lines, 1, 1, 0, 2);
        assert!(!ran(&project, "after"), "{name}");
        assert!(!ran(&project, "other"), "{name}");
        assert_eq!(code, Some(1), "{name}");
    }
    let project = Project::new()
        .tests(
            "A",
            &format!(
                "throw new \\RuntimeException('x');\n{}{}",
                marks("one"),
                marks("two")
            ),
        )
        .tests("B", &marks("other"));

    let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "1"]);

    assert_counts(&lines, 0, 2, 0, 1);
    assert!(!ran(&project, "other"));
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_while_a_collection_is_carried_over_still_reports_its_destructor_failure() {
    let project = Project::new()
        .tests(
            "A",
            &format!(
                "{WARM}{}#[Test] function fails(): void {{ fail('本体'); }}\n",
                leaves_loop("fail('from destructor');")
            ),
        )
        .tests("B", &marks("other"));

    let (lines, code, _) = project.jsonl_with_env(
        &["--fail-fast", "--verbose", "--workers", "1"],
        &SKIP_COLLECTIONS,
    );

    let fails = test_line(&lines, "T\\A\\fails");
    assert_eq!(kinds(fails), vec!["assertion", "cleanup"], "{fails}");
    assert!(!ran(&project, "other"));
    assert_counts(&lines, 2, 1, 0, 1);
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_does_not_start_the_next_test_after_a_failure_held_while_collections_are_skipped() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function fails(): void {{ fail('本体'); }}\n{}",
            leaves_loop(""),
            marks("next")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--fail-fast", "--workers", "1"], &SKIP_COLLECTIONS);

    assert!(!ran(&project, "next"));
    assert_counts(&lines, 2, 1, 0, 1);
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_does_not_start_the_cases_after_a_failed_case() {
    let project = Project::new().tests(
        "A",
        "#[Test, Cases([[1], [2], [3], [4]])] function listed(int $x): void { touch(\"ran-listed-{$x}\"); assert_true($x !== 2); }\n\
         function rows(): array { return [[1], [2], [3], [4]]; }\n\
         #[Test, CasesFrom('rows')] function from(int $x): void { touch(\"ran-from-{$x}\"); assert_true($x !== 2); }\n",
    );

    for (filter, name) in [("listed", "listed"), ("from", "from")] {
        let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "1", "--filter", filter]);

        assert_counts(&lines, 1, 1, 0, 2);
        assert!(ran(&project, &format!("{name}-2")), "{name}");
        for x in [3, 4] {
            assert!(!ran(&project, &format!("{name}-{x}")), "{name}-{x}");
        }
        assert_eq!(code, Some(1));
    }
}

#[test]
fn fail_fast_counts_skipped_tests_before_the_failure_as_skipped_and_those_after_as_not_run() {
    let project = Project::new().tests(
        "A",
        &format!(
            "#[Test, Skip('先')] function before(): void {{}}\n{}\
             #[Test] function fails(): void {{ fail('x'); }}\n\
             #[Test, Skip('後')] function after(): void {{}}\n{}",
            marks("one"),
            marks("last")
        ),
    );

    let (lines, code) = project.jsonl(&["--fail-fast", "--verbose", "--workers", "1"]);

    assert_eq!(test_line(&lines, "T\\A\\before")["status"], "skipped");
    assert!(
        of_type(&lines, "test")
            .iter()
            .all(|l| l["id"] != "T\\A\\after"),
        "{lines:?}"
    );
    assert_counts(&lines, 1, 1, 1, 2);
    assert_eq!(code, Some(1));
}

#[test]
fn text_after_fail_fast_shows_the_tests_not_run() {
    let project = Project::new().tests(
        "A",
        &format!(
            "#[Test] function fails(): void {{ fail('x'); }}\n{}{}",
            marks("a"),
            marks("b")
        ),
    );

    let (stdout, _, code) = text(&project, &["--fail-fast", "--workers", "1"]);

    assert!(stdout.contains("2 未実行"), "{stdout}");
    assert_eq!(code, Some(1));
}

#[test]
fn isolated_test_does_not_see_the_state_left_by_earlier_tests_and_leaves_none_for_later_ones() {
    let project = Project::new().tests(
        "A",
        "final class Box { public static ?string $value = null; }\n\
         #[Test] function sets(): void { Box::$value = 'from sets'; assert_true(true); }\n\
         #[Test, Isolated] function alone(): void { assert_eq(null, Box::$value); Box::$value = 'from alone'; }\n\
         #[Test] function reads(): void { assert_eq('from sets', Box::$value); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    for id in ["T\\A\\sets", "T\\A\\alone", "T\\A\\reads"] {
        assert_eq!(test_line(&lines, id)["status"], "passed", "{id}: {lines:?}");
    }
    assert_eq!(code, Some(0));
}

#[test]
fn isolated_test_runs_in_another_process_with_the_ptest_worker_of_its_file() {
    let project = Project::new().tests(
        "A",
        "#[Test] function before(): void { file_put_contents('before', getmypid() . ' ' . getenv('PTEST_WORKER')); assert_true(true); }\n\
         #[Test, Isolated] function alone(): void { file_put_contents('alone', getmypid() . ' ' . getenv('PTEST_WORKER')); assert_true(true); }\n\
         #[Test, Isolated] function exits(): void { exit(1); }\n\
         #[Test] function after(): void { file_put_contents('after', getmypid() . ' ' . getenv('PTEST_WORKER')); assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "2"]);

    let read = |name: &str| -> Vec<String> {
        fs::read_to_string(project.dir.path().join(name))
            .expect("書かれている")
            .split(' ')
            .map(str::to_owned)
            .collect()
    };
    let (before, alone, after) = (read("before"), read("alone"), read("after"));
    assert_ne!(before[0], alone[0], "同じプロセスで実行した");
    assert_eq!(before[0], after[0], "ファイルのワーカーが作り直された");
    assert_eq!(before[1], alone[1]);
    assert_eq!(kinds(test_line(&lines, "T\\A\\exits")), vec!["crash"]);
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    let summary = consistent_summary(&lines);
    assert_eq!(summary["workers"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn cases_of_an_isolated_test_run_in_one_process_that_calls_the_cases_from_function_once() {
    let project = Project::new().tests(
        "A",
        "function rows(): array { file_put_contents('calls', getmypid() . \"\\n\", FILE_APPEND); return [[1], [2], [3]]; }\n\
         #[Test, Isolated, CasesFrom('rows')] function from(int $x): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); assert_true(true); }\n\
         #[Test, Isolated, Cases([[1], [2]])] function listed(int $x): void { file_put_contents('listed', getmypid() . \"\\n\", FILE_APPEND); assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--workers", "1"]);

    let read = |name: &str| -> Vec<String> {
        fs::read_to_string(project.dir.path().join(name))
            .expect("書かれている")
            .lines()
            .map(str::to_owned)
            .collect()
    };
    let (calls, pids, listed) = (read("calls"), read("pids"), read("listed"));
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(pids, vec![calls[0].clone(); 3]);
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0], listed[1]);
    assert_ne!(listed[0], calls[0]);
    assert_eq!(consistent_summary(&lines)["passed"], 5);
    assert_eq!(code, Some(0));
}

#[test]
fn isolated_case_that_exits_is_a_crash_and_the_remaining_cases_run_in_a_new_process() {
    let project = Project::new().tests(
        "A",
        "#[Test, Isolated, Cases([[1], [2], [3]])] function each(int $x): void { if ($x === 2) { exit(1); } assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    assert_eq!(test_line(&lines, "T\\A\\each[0]")["status"], "passed");
    assert_eq!(kinds(test_line(&lines, "T\\A\\each[1]")), vec!["crash"]);
    assert_eq!(test_line(&lines, "T\\A\\each[2]")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn isolated_test_over_the_time_limit_is_a_timeout() {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        &format!(
            "{}#[Test, Isolated] function loops(): void {{ while (true) {{}} }}\n{}",
            marks("before"),
            marks("after")
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\loops")), vec!["timeout"]);
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn output_and_warnings_of_an_isolated_test_are_in_its_result_and_those_outside_are_counted() {
    let project = Project::new().tests(
        "A",
        "trigger_error('読み込みの deprecation', E_USER_DEPRECATED);\n\
         #[Test, Isolated] function prints(): void { echo 'from isolated'; fail('x'); }\n\
         #[Test, Isolated] function warns(): void { $a = []; $b = $a['x']; assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--workers", "1"]);

    assert_eq!(test_line(&lines, "T\\A\\prints")["output"], "from isolated");
    assert_eq!(kinds(test_line(&lines, "T\\A\\warns")), vec!["warning"]);
    // ファイルのワーカーと、2つの #[Isolated] のプロセスが読み込む
    assert_eq!(consistent_summary(&lines)["deprecations"], 3);
    assert_eq!(code, Some(1));
}

#[test]
fn bootstrap_that_fails_in_an_isolated_process_stops_the_run() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nif (file_exists('isolating')) { throw new \\RuntimeException('別プロセスの準備ファイル'); }\n",
        )
        .tests(
            "A",
            &format!(
                "#[Test] function first(): void {{ touch('isolating'); fail('先'); }}\n\
                 #[Test, Isolated] function alone(): void {{ assert_true(true); }}\n{}",
                marks("after")
            ),
        );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines[0]["id"], "T\\A\\first");
    let errors = of_type(&lines, "error");
    assert_eq!(errors.len(), 1, "{lines:?}");
    assert_eq!(errors[0]["kind"], "bootstrap");
    assert!(of_type(&lines, "summary").is_empty());
    assert!(!ran(&project, "after"));
    assert_eq!(code, Some(2));
}

#[test]
fn file_that_fails_to_load_only_in_an_isolated_process_fails_only_that_test() {
    let project = Project::new().tests(
        "A",
        &format!(
            "if (file_exists('isolating')) {{ throw new \\RuntimeException('二度目の読み込み'); }}\n\
             #[Test] function first(): void {{ touch('isolating'); assert_true(true); }}\n\
             #[Test, Isolated, Cases([[1], [2]])] function alone(int $x): void {{ assert_true(true); }}\n{}",
            marks("after")
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    for id in ["T\\A\\alone[0]", "T\\A\\alone[1]"] {
        assert_eq!(kinds(test_line(&lines, id)), vec!["load"], "{id}");
    }
    assert_eq!(test_line(&lines, "T\\A\\first")["status"], "passed");
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    assert_eq!(consistent_summary(&lines)["total"], 4);
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_starts_no_isolated_process_after_the_first_failure() {
    let project = Project::new().tests(
        "A",
        "#[Test] function fails(): void { fail('x'); }\n\
         #[Test, Isolated] function alone(): void { touch('ran-alone'); assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "1"]);

    assert!(!ran(&project, "alone"));
    assert_counts(&lines, 0, 1, 0, 1);
    assert_eq!(code, Some(1));
}

#[test]
fn isolated_process_collects_cycles_at_every_boundary_even_where_a_worker_would_skip() {
    // ワーカーなら回収を省き始める設定でも、#[Isolated] のプロセスでは組ごとに回収する
    let project = Project::new().tests(
        "A",
        "final class Loop { public ?Loop $self = null; public function __construct() { $this->self = $this; } public function __destruct() { fail('from destructor'); } }\n\
         #[Test, Isolated, Cases([[1], [2], [3], [4]])] function each(int $x): void { if ($x === 3) { new Loop(); } assert_true(true); }\n",
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(kinds(test_line(&lines, "T\\A\\each[2]")), vec!["cleanup"]);
    for id in ["T\\A\\each[0]", "T\\A\\each[1]", "T\\A\\each[3]"] {
        assert_eq!(test_line(&lines, id)["status"], "passed", "{id}");
    }
    assert_eq!(consistent_summary(&lines)["collections_skipped"], false);
    assert_eq!(code, Some(1));
}

#[test]
fn next_test_starts_only_after_the_isolated_process_has_ended() {
    // #[Isolated] のテストは、プロセスが終わるときに(shutdown 関数で)後始末をする。次のテストは、それが
    // 終わってから始まる
    let project = Project::new().tests(
        "A",
        r#"#[Test, Isolated] function cleans_up_at_exit(): void {
            file_put_contents('shared', 'busy');
            register_shutdown_function(static function (): void {
                file_put_contents('shared', 'released');
            });
            assert_true(true);
        }
        #[Test] function uses_the_same_place(): void {
            assert_eq('released', file_get_contents('shared'));
            file_put_contents('shared', 'reused');
        }
        #[Test, Isolated] function isolated_too(): void {
            assert_eq('reused', file_get_contents('shared'));
        }"#,
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    for id in [
        "T\\A\\cleans_up_at_exit",
        "T\\A\\uses_the_same_place",
        "T\\A\\isolated_too",
    ] {
        assert_eq!(test_line(&lines, id)["status"], "passed", "{id}: {lines:?}");
    }
    assert_eq!(code, Some(0));
}

#[test]
fn isolated_process_whose_end_does_not_finish_within_the_time_limit_is_stopped_and_the_test_keeps_its_result()
 {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        &format!(
            "#[Test, Isolated] function never_ends(): void {{ file_put_contents('pid', (string) getmypid()); register_shutdown_function(static function (): void {{ while (true) {{}} }}); assert_true(true); }}\n{}",
            marks("after")
        ),
    );

    let started = Instant::now();
    let (lines, code, stderr) = project.jsonl_with_stderr(&["--verbose", "--workers", "1"]);

    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(test_line(&lines, "T\\A\\never_ends")["status"], "passed");
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    assert!(stderr.contains("T\\A\\never_ends"), "{stderr}");
    let pid = fs::read_to_string(project.dir.path().join("pid")).expect("書かれている");
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "{pid} が残っている"
    );
    assert_eq!(code, Some(0));
}

#[test]
fn time_limit_too_large_for_a_deadline_means_no_limit() {
    let project = Project::new()
        .file("ptest.toml", "timeout = 9223372036854775807\n")
        .tests(
            "A",
            &format!(
                "{}function rows(): array {{ return [[1]]; }}\n#[Test, CasesFrom('rows')] function from(int $x): void {{ assert_true(true); }}\n",
                marks("one")
            ),
        );

    let (lines, code) = project.jsonl(&["--workers", "1"]);

    assert_eq!(consistent_summary(&lines)["passed"], 2, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn destructor_left_while_collections_are_skipped_still_surfaces_after_an_isolated_test_fails_to_load()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "if (file_exists('loaded')) {{ throw new \\RuntimeException('二度目の読み込み'); }}\ntouch('loaded');\n\
             {WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n\
             #[Test, Isolated] function iso(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    for fail_fast in [false, true] {
        let _ignored = fs::remove_file(project.dir.path().join("loaded"));
        let mut args = vec!["--verbose", "--workers", "1"];
        if fail_fast {
            args.push("--fail-fast");
        }
        let (lines, code, stderr) = project.jsonl_with_env(&args, &SKIP_COLLECTIONS);

        assert_eq!(
            kinds(test_line(&lines, "T\\A\\iso")),
            vec!["load"],
            "{lines:?}"
        );
        let last = test_line(&lines, "T\\A\\last");
        assert_eq!(kinds(last), vec!["cleanup"], "{fail_fast}: {last} {stderr}");
        assert_names_skipped_range(&last["failures"][0]["message"], "T\\A\\leaves");
        assert_eq!(code, Some(1));
    }
}

#[test]
fn fail_fast_counts_files_of_only_skipped_tests_as_not_run_once_stopped() {
    let skip_only = "#[Test, Skip('後で')] function s1(): void {}\n\
                     #[Test, Skip('後で')] function s2(): void {}\n";
    let stopped = Project::new()
        .tests(
            "A",
            &format!(
                "#[Test] function boom(): void {{ fail('x'); }}\n{}#[Test, Skip('後で')] function skipped_after(): void {{}}\n",
                marks("after")
            ),
        )
        .tests("Z", skip_only);
    let passing = Project::new()
        .tests("A", &marks("one"))
        .tests("Z", skip_only);

    let (lines, code) = stopped.jsonl(&["--fail-fast", "--workers", "1"]);
    let (all, all_code) = passing.jsonl(&["--fail-fast", "--workers", "1"]);

    assert_counts(&lines, 0, 1, 0, 4);
    assert_eq!(consistent_summary(&lines)["workers"], 1);
    assert_eq!(code, Some(1));
    assert_counts(&all, 1, 0, 2, 0);
    assert_eq!(all_code, Some(0));
}

#[test]
fn paths_inside_the_project_in_a_fatal_error_message_are_relative() {
    let test_file = Project::new()
        .file("ptest.toml", "bootstrap = \"b.php\"\n")
        .file(
            "b.php",
            "<?php\nnamespace T\\A;\nfunction helper(): void {}\n",
        )
        .tests(
            "A",
            "function helper(): void {}\n#[Test] function t(): void { assert_true(true); }\n",
        );
    let bootstrap = Project::new()
        .file("ptest.toml", "bootstrap = \"b.php\"\n")
        .file("helpers.php", "<?php\nfunction helper(): void {}\n")
        .file(
            "b.php",
            "<?php\nrequire __DIR__ . '/helpers.php';\nfunction helper(): void {}\n",
        )
        .tests("A", "#[Test] function t(): void { assert_true(true); }\n");

    for (name, project, previous) in [
        ("test file", &test_file, "b.php:3"),
        ("bootstrap", &bootstrap, "previously declared in b.php:3"),
    ] {
        let (lines, _) = project.jsonl(&["--workers", "1"]);

        let text = serde_json::to_string(&lines).expect("JSON にできる");
        assert!(text.contains(previous), "{name}: {text}");
        assert_no_absolute_root(project, &lines);
    }
}

#[test]
fn bootstrap_that_fails_in_an_isolated_process_shows_the_output_of_that_process() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nif (file_exists('isolating')) { echo \"isolated says\\n\"; throw new \\RuntimeException('x'); }\necho \"worker says\\n\";\n",
        )
        .tests(
            "A",
            "#[Test] function first(): void { touch('isolating'); assert_true(true); }\n\
             #[Test, Isolated] function alone(): void { assert_true(true); }\n",
        );

    let (lines, code) = project.jsonl(&[]);

    let errors = of_type(&lines, "error");
    let message = errors[0]["message"].as_str().expect("文字列");
    assert!(message.contains("isolated says"), "{message}");
    assert!(!message.contains("worker says"), "{message}");
    assert_eq!(code, Some(2));
}

#[test]
fn fail_fast_stops_when_a_held_passing_result_fails_in_the_last_collection() {
    let project = Project::new()
        .tests(
            "A",
            &format!(
                "#[Test] function sync(): void {{ for ($i = 0; $i < 500 && !file_exists('b-running'); $i++) {{ usleep(10000); }} assert_true(true); }}\n{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
                leaves_loop("touch('collected'); fail('from destructor');")
            ),
        )
        .tests(
            "B",
            &format!(
                "#[Test] function waits(): void {{ touch('b-running'); for ($i = 0; $i < 500 && !file_exists('collected'); $i++) {{ usleep(10000); }} usleep(300000); assert_true(true); }}\n{}{}",
                marks("b1"),
                marks("b2")
            ),
        );

    let (lines, code, _) =
        project.jsonl_with_env(&["--fail-fast", "--workers", "2"], &SKIP_COLLECTIONS);

    assert_eq!(kinds(test_line(&lines, "T\\A\\last")), vec!["cleanup"]);
    assert!(!ran(&project, "b1") && !ran(&project, "b2"), "{lines:?}");
    assert_counts(&lines, 4, 1, 0, 2);
    assert_eq!(code, Some(1));
}

#[test]
fn cases_from_function_over_the_time_limit_while_collections_are_skipped_explains_that() {
    let project = Project::new().file("ptest.toml", ONE_SECOND).tests(
        "A",
        &format!(
            "{WARM}{}function rows(): array {{ while (true) {{}} }}\n\
             #[Test, CasesFrom('rows')] function from(int $x): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let from = test_line(&lines, "T\\A\\from");
    assert_eq!(kinds(from), vec!["data"], "{from}");
    let message = from["failures"][0]["message"].as_str().expect("文字列");
    assert!(
        message.contains("上限時間") && message.contains("省いて"),
        "{message}"
    );
    assert_eq!(code, Some(1));
}

/// テストの中から、本体がワーカーの接続を待つアドレスに接続を `count` 個開き、それぞれに `send` を書いて、
/// 開いたままにする(`$GLOBALS` に持つ)。
fn strangers_on_the_listener(count: usize, send: &str) -> String {
    format!(
        "#[Test] function connects(): void {{\n\
           preg_match('/PTEST_CONNECT=([^\\x00]+)/', file_get_contents('/proc/self/environ'), $m);\n\
           for ($i = 0; $i < {count}; $i++) {{ $s = stream_socket_client('tcp://' . $m[1]); fwrite($s, {send}); $GLOBALS['kept'][] = $s; }}\n\
           assert_true(true);\n\
         }}\n\
         #[Test, Isolated] function alone(): void {{ assert_true(true); }}\n\
         #[Test, Isolated] function again(): void {{ assert_true(true); }}\n"
    )
}

#[test]
fn connections_that_send_no_valid_greeting_do_not_delay_isolated_processes() {
    for (name, send) in [
        ("silent", "''"),
        ("garbage", "str_repeat('x', 100000)"),
        ("huge length", "\"\\xff\\xff\\xff\\xff\""),
    ] {
        let project = Project::new()
            .file("ptest.toml", ONE_SECOND)
            .tests("A", &strangers_on_the_listener(3, send));

        let started = Instant::now();
        let (lines, code) = project.jsonl(&["--workers", "1"]);

        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{name}: {:?}",
            started.elapsed()
        );
        assert_eq!(consistent_summary(&lines)["passed"], 3, "{name}: {lines:?}");
        assert_eq!(code, Some(0), "{name}");
    }
}

#[test]
fn run_stopped_by_an_isolated_process_does_not_wait_the_time_limit_for_it_to_end() {
    let project = Project::new().file("ptest.toml", "timeout = 4\n").tests(
        "A",
        "function rows(): array { register_shutdown_function(static function (): void { while (true) {} }); ob_start(null, 0, 0); return [[1]]; }\n\
         #[Test, Isolated, CasesFrom('rows')] function from(int $x): void { assert_true(true); }\n",
    );

    let started = Instant::now();
    let (lines, code, stderr) = project.jsonl_with_stderr(&["--workers", "1"]);

    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(of_type(&lines, "error").len(), 1, "{lines:?}");
    assert!(!stderr.contains("結果を返した後"), "{stderr}");
    assert_eq!(code, Some(2));
}

#[test]
fn fail_fast_does_not_wait_the_time_limit_for_an_isolated_process_to_end() {
    let project = Project::new()
        .tests(
            "A",
            "#[Test] function fails(): void { for ($i = 0; $i < 500 && !file_exists('isolated-ran'); $i++) { usleep(10000); } usleep(200000); fail('x'); }\n",
        )
        .tests(
            "B",
            &format!(
                "#[Test, Isolated] function slow_to_end(): void {{ register_shutdown_function(static function (): void {{ sleep(6); }}); touch('isolated-ran'); assert_true(true); }}\n{}",
                marks("after")
            ),
        );

    let started = Instant::now();
    let (lines, code, stderr) = project.jsonl_with_stderr(&["--fail-fast", "--workers", "2"]);

    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    assert!(!ran(&project, "after"));
    assert!(!stderr.contains("結果を返した後"), "{stderr}");
    assert_counts(&lines, 1, 1, 0, 1);
    assert_eq!(code, Some(1));
}

#[test]
fn many_silent_connections_do_not_crowd_out_isolated_processes() {
    // 待つソケットの受け付けの待ち行列に入りきらない接続は、後から何度かに分けて届く
    let mut body = String::from(
        "#[Test] function connects(): void {\n\
           preg_match('/PTEST_CONNECT=([^\\x00]+)/', file_get_contents('/proc/self/environ'), $m);\n\
           for ($i = 0; $i < 300; $i++) { $GLOBALS['kept'][] = stream_socket_client('tcp://' . $m[1], $code, $error, 5, STREAM_CLIENT_CONNECT | STREAM_CLIENT_ASYNC_CONNECT); }\n\
           assert_true(true);\n\
         }\n",
    );
    for i in 0..60 {
        body.push_str(&format!(
            "#[Test, Isolated] function alone{i}(): void {{ usleep(30000); assert_true(true); }}\n"
        ));
    }
    let project = Project::new().tests("A", &body);

    let (lines, code) = project.jsonl(&["--workers", "1"]);

    assert_eq!(consistent_summary(&lines)["passed"], 61, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn closure_name_in_a_load_failure_message_has_a_relative_path() {
    let project = Project::new().tests(
        "A",
        "$f = function (int $x): void {};\n$f();\n#[Test] function t(): void { assert_true(true); }\n",
    );

    let (lines, _) = project.jsonl(&["--workers", "1"]);

    let message = test_line(&lines, "T\\A\\t")["failures"][0]["message"]
        .as_str()
        .expect("文字列")
        .to_owned();
    assert!(message.contains("{closure:tests/A.php:5}"), "{message}");
}

#[test]
fn closure_names_in_a_trace_have_relative_paths() {
    let project = Project::new().tests(
        "A",
        "$f = function (): void { throw new \\RuntimeException('x'); };\n$f();\n#[Test] function t(): void { assert_true(true); }\n",
    );

    let (lines, _) = project.jsonl(&["--workers", "1"]);

    let trace = test_line(&lines, "T\\A\\t")["failures"][0]["trace"].to_string();
    assert!(trace.contains("{closure:tests/A.php:5}"), "{trace}");
    assert_no_absolute_root(&project, &lines);
}

#[test]
fn anonymous_class_names_in_a_trace_have_relative_paths_after_their_nul_byte() {
    let load = Project::new().tests(
        "A",
        "$o = new class { public function go(): void { throw new \\RuntimeException('x'); } };\n$o->go();\n#[Test] function t(): void { assert_true(true); }\n",
    );
    let inside = Project::new().tests(
        "A",
        "#[Test] function t(): void {\n(new class { public function go(): void { throw new \\RuntimeException('y'); } })->go();\n}\n",
    );

    for (name, project, line) in [("load", &load, 5), ("test", &inside, 6)] {
        let (lines, _) = project.jsonl(&["--workers", "1"]);

        let function = test_line(&lines, "T\\A\\t")["failures"][0]["trace"][0]["function"]
            .as_str()
            .expect("文字列")
            .to_owned();
        let prefix = format!("class@anonymous\0tests/A.php:{line}$");
        assert!(
            function.starts_with(&prefix) && function.ends_with("::go"),
            "{name}: {function:?}"
        );
        assert_no_absolute_root(project, &lines);
    }
}

#[test]
fn reply_of_a_worker_that_cannot_be_decoded_fails_the_running_test_at_once_and_the_run_goes_on() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    fs::create_dir(dir.path().join("tests")).expect("作れる");
    fs::write(dir.path().join("ptest.toml"), "timeout = 30\n").expect("書ける");
    fs::write(
        dir.path().join("tests/a.php"),
        "<?php\nnamespace T;\nuse Ptest\\Test;\nuse function Ptest\\assert_true;\n\
         #[Test] function a_garbles(): void {\n\
         $channel = (new \\ReflectionProperty(\\Ptest\\Internal\\Worker::class, 'channel'))->getValue();\n\
         $socket = (new \\ReflectionProperty($channel, 'socket'))->getValue($channel);\n\
         fwrite($socket, \"\\x00\\x00\\x00\\x05hello\");\n\
         assert_true(true);\n\
         }\n\
         #[Test] function b_after(): void { assert_true(true); }\n",
    )
    .expect("書ける");

    let started = std::time::Instant::now();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ptest"))
        .args(["run", "--format", "jsonl", "--verbose", "--workers", "1"])
        .current_dir(dir.path())
        .output()
        .expect("ptest を起動できる");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("JSON"))
        .collect();
    let garbles = lines
        .iter()
        .find(|l| l["id"] == "T\\a_garbles")
        .expect("a_garbles の結果がある");
    assert_eq!(garbles["status"], "failed", "{stdout}");
    assert_eq!(garbles["failures"][0]["kind"], "crash", "{stdout}");
    assert!(
        garbles["failures"][0]["message"]
            .as_str()
            .expect("文字列")
            .contains("返事を読めなかった"),
        "{stdout}"
    );
    let summary = lines.last().expect("行がある");
    assert_eq!(summary["passed"], 1, "{stdout}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}
