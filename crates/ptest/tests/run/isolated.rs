use super::*;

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
                // 終了を待たずに次のテストを開始する実装なら、busy を観測できるようにする。
                usleep(100000);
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
    assert!(!stderr.contains("after returning a result"), "{stderr}");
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
    assert!(!stderr.contains("after returning a result"), "{stderr}");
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
