use super::*;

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
