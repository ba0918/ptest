use super::*;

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
    assert!(message.contains("deferred"), "{message}");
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
    assert!(message.contains("deferred"), "{message}");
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
        assert!(message.contains("time limit"), "{message}");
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
    assert!(message.contains("time limit"), "{message}");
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
    assert!(message.contains("time limit"), "{message}");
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
        assert!(message.contains("time limit"), "{message}");
    }
    assert_eq!(consistent_summary(&lines)["total"], 3);
    assert_eq!(code, Some(1));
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
        message.contains("time limit") && message.contains("deferred"),
        "{message}"
    );
    assert_eq!(code, Some(1));
}
