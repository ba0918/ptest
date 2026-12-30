use super::*;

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
fn error_reporting_changed_by_a_cycle_destructor_is_restored_before_the_next_test() {
    let project = Project::new().tests(
        "A",
        "final class Loop {\n\
           public function __construct() { $this->self = $this; }\n\
           public Loop $self;\n\
           public function __destruct() { error_reporting(0); }\n\
         }\n\
         #[Test] function leaves(): void { new Loop(); assert_true(true); }\n\
         #[Test] function next(): void { trigger_error('visible', E_USER_WARNING); assert_true(true); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\next")), vec!["warning"]);
    assert_eq!(code, Some(1));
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
            .filter(|l| l.contains("restarted PHP worker"))
            .collect();
        assert_eq!(reasons.len(), 1, "{name}: {stderr}");
        assert!(reasons[0].contains("T\\A\\removes"), "{name}: {stderr}");
        assert!(reasons[0].contains("error handler"), "{name}: {stderr}");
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

    for expected in [
        "T\\A\\leaves",
        "harness",
        "output buffer",
        "Restarted the PHP worker",
    ] {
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
