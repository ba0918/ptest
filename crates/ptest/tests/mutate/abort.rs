use super::*;

#[test]
fn a_test_that_does_not_end_times_out_and_the_next_test_runs_in_a_new_parent() {
    let mark = |name: &str| {
        format!("file_put_contents(getenv('MARKS') . '/ran-{name}-' . getmypid(), '');")
    };
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Slow",
            &format!(
                "#[Test]\nfunction a_hangs(): void {{ {} while (true) {{ usleep(1000); }} }}\n#[Test]\nfunction b_next(): void {{ {} assert_true(true); }}\n",
                mark("a"),
                mark("b")
            ),
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\Slow\\a_hangs".to_owned()]);
    assert_eq!(run.of_type("test")[0]["failures"][0]["kind"], "timeout");
    let pid_of = |name: &str| -> Vec<String> {
        marks_named(&project, &format!("ran-{name}-"))
            .iter()
            .map(|mark| mark.trim_start_matches(&format!("ran-{name}-")).to_owned())
            .collect()
    };
    // b_next は、通過記録を取る実行の新しい親と、起動し直した親で実行される(止まったテストは実行し直さない)
    assert_eq!(pid_of("a").len(), 1, "{}", run.stderr);
    assert!(!pid_of("b").is_empty(), "{}", run.stderr);
    assert!(!pid_of("b").contains(&pid_of("a")[0]), "{}", run.stderr);
}

#[test]
fn a_bootstrap_that_throws_stops_the_run_before_any_test() {
    let project = marked_project()
        .file(
            "tests/bootstrap.php",
            "<?php\nthrow new \\RuntimeException('boot');\n",
        )
        .tests(
            "A",
            &format!("#[Test]\nfunction a(): void {{ {MARK_CHILD} assert_true(true); }}\n"),
        );
    let run = project.mutate(&[]);
    run.assert_error("bootstrap");
    assert!(marks_named(&project, "child-").is_empty());
}

#[test]
fn a_bootstrap_that_does_not_end_stops_the_run_at_the_timeout() {
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .file("tests/bootstrap.php", &format!("<?php\n{BUSY}\n"))
        .tests(
            "A",
            &format!("#[Test]\nfunction a(): void {{ {MARK_CHILD} assert_true(true); }}\n"),
        );
    let started = Instant::now();
    let run = project.mutate(&[]);
    assert!(started.elapsed() < Duration::from_secs(20));
    run.assert_error("bootstrap");
    assert!(marks_named(&project, "child-").is_empty());
}

#[test]
fn a_parent_that_stops_answering_after_a_child_ends_stops_the_run_at_the_timeout() {
    // 準備ファイルが登録したシグナルハンドラの中で、親が子の終わりの後に動き続ける。テストは mutant に届く
    // ので、子が1つ以上 fork される
    let project = child_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\n{CHILD_HELPERS}$parent = getmypid();\npcntl_async_signals(true);\npcntl_signal(SIGCHLD, function () use ($parent) {{ if (getmypid() === $parent) {{ {BUSY} }} }});\n"
            ),
        )
        .tests(
            "A",
            "#[Test]\nfunction a(): void { \\flag(); assert_true(true); }\n",
        );
    let started = Instant::now();
    let run = project.mutate(&[]);
    assert!(started.elapsed() < Duration::from_secs(20));
    run.assert_error("internal");
}

#[test]
fn tests_of_a_file_whose_loading_does_not_end_fail_at_the_timeout() {
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Slow",
            &format!("{BUSY}\n#[Test]\nfunction a(): void {{ assert_true(true); }}\n"),
        );
    let started = Instant::now();
    let run = project.mutate(&[]);
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\Slow\\a".to_owned()]);
    assert_eq!(run.of_type("test")[0]["failures"][0]["kind"], "load");
}

#[test]
fn a_test_that_closes_its_connection_and_keeps_running_fails_without_waiting_for_it() {
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 2\n",
        )
        .tests(
            "Closing",
            &format!(
                "#[Test]\nfunction a_closes(): void {{ foreach (get_resources('stream') as $r) {{ if (str_contains(stream_get_meta_data($r)['stream_type'], 'socket')) {{ fclose($r); }} }} {BUSY} }}\n\
                 #[Test]\nfunction b_next(): void {{ assert_true(true); }}\n"
            ),
        );
    let started = Instant::now();
    let run = project.mutate(&[]);
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\Closing\\a_closes".to_owned()]);
}

#[test]
fn instrumented_code_deleted_during_the_run_stops_the_run() {
    let project = Project::new()
        .file("src/twice.php", "<?php\nfunction twice($n) {\n    return $n * 2;\n}\n")
        .tests(
            "A",
            "#[Test]\nfunction a_deletes(): void { foreach (glob(dirname(__DIR__) . '/.ptest/mutate/code/*.php') as $f) { unlink($f); } assert_true(true); }\n\
             #[Test]\nfunction b_loads(): void { require dirname(__DIR__) . '/src/twice.php'; assert_eq(4, \\twice(2)); }\n",
        );
    let run = project.mutate(&["--workers", "1"]);
    run.assert_error("internal");
    // 計装済みコードを読めなかったテストは、失敗したテストとして出さない
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
}
