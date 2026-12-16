use super::*;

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
        ("exit", "exit(3);", 1, "exit code 3"),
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
    assert!(stderr.contains("error[bootstrap]"), "{stderr}");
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

#[test]
fn every_test_of_a_file_that_fails_to_load_is_a_load_failure_and_the_next_file_runs() {
    for (name, top, message) in [
        (
            "exception",
            "throw new \\RuntimeException('読み込みの例外');",
            "読み込みの例外",
        ),
        ("exit", "exit(3);", "exit code 3"),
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
    assert!(message.contains("deferred"), "{message}");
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
