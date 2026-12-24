use super::*;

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
fn case_labels_belong_to_their_file_and_test_even_at_the_same_position() {
    let project = Project::new()
        .tests(
            "A",
            "function p() { yield 'one' => [1]; }
            function q() { yield 'two' => [2]; }
            #[Test, CasesFrom('p')] function first(int $n): void { assert_eq(1, $n); }
            #[Test, CasesFrom('q')] function second(int $n): void { assert_eq(2, $n); }",
        )
        .tests(
            "B",
            "function p() { yield 'three' => [3]; }
            #[Test, CasesFrom('p')] function first(int $n): void { assert_eq(3, $n); }",
        );
    let (lines, code) = project.jsonl(&["--verbose"]);
    assert_eq!(code, Some(0), "{lines:?}");
    assert_eq!(
        ids(&of_type(&lines, "test")),
        [
            "T\\A\\first[one]",
            "T\\A\\second[two]",
            "T\\B\\first[three]"
        ]
    );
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

const WRAPPED: &str = "#[Test] function wraps(): void {\n\
    try {\n\
        try { throw new \\DomainException('root cause'); }\n\
        catch (\\Throwable $e) { throw new \\LogicException('middle', 0, $e); }\n\
    } catch (\\Throwable $e) { throw new \\RuntimeException('outer', 0, $e); }\n\
}\n";

#[test]
fn an_exception_lists_its_previous_exceptions_from_the_nearest_with_their_places() {
    let project = Project::new().tests("A", WRAPPED);

    let (lines, _) = project.jsonl(&[]);

    let failure = &lines[0]["failures"][0];
    let line = failure["line"].as_u64().expect("行");
    assert_eq!(failure["message"], "RuntimeException: outer");
    assert_eq!(
        failure["previous"],
        serde_json::json!([
            {"message": "LogicException: middle", "file": "tests/A.php", "line": line - 1},
            {"message": "DomainException: root cause", "file": "tests/A.php", "line": line - 2},
        ])
    );
}

#[test]
fn an_exception_in_the_preparation_lists_its_previous_exceptions_too() {
    let project = Project::new().tests(
        "A",
        "#[BeforeEach] function prepare(): void {\n\
             throw new \\RuntimeException('no db', 0, new \\DomainException('refused'));\n\
         }\n\
         #[Test] function t(): void { assert_true(true); }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    let failure = &lines[0]["failures"][0];
    assert_eq!(failure["kind"], "setup");
    assert_eq!(
        failure["previous"][0]["message"],
        "DomainException: refused"
    );
}

#[test]
fn an_exception_without_a_previous_one_has_no_previous_item() {
    let project = Project::new().tests(
        "A",
        "#[Test] function t(): void { throw new \\RuntimeException('alone'); }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    assert!(lines[0]["failures"][0].get("previous").is_none());
}

#[test]
fn previous_exceptions_that_lead_back_to_an_earlier_one_are_listed_once() {
    let project = Project::new().tests(
        "A",
        "#[Test] function t(): void {\n\
             $a = new \\RuntimeException('a');\n\
             $b = new \\LogicException('b', 0, $a);\n\
             (new \\ReflectionProperty(\\Exception::class, 'previous'))->setValue($a, $b);\n\
             throw $b;\n\
         }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    let failure = &lines[0]["failures"][0];
    assert_eq!(failure["kind"], "exception", "{failure}");
    assert_eq!(failure["message"], "LogicException: b");
    let previous = failure["previous"].as_array().expect("原因の配列");
    assert_eq!(previous.len(), 1, "{failure}");
    assert_eq!(previous[0]["message"], "RuntimeException: a");
}

#[test]
fn text_shows_the_previous_exceptions_with_their_places() {
    let project = Project::new().tests("A", WRAPPED);

    let (stdout, _, _) = text(&project, &[]);

    let middle = stdout.find("LogicException: middle");
    let root = stdout.find("DomainException: root cause");
    assert!(middle.is_some() && middle < root, "{stdout}");
}
