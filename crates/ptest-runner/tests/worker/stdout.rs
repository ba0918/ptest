use super::*;

/// 遅いテスト(120 ミリ秒)の直後に、`large` がパイプの容量を超えて書く。`large` の結果が届くまでの
/// 時間の合計を返し、出力がそのテストのものであることを確かめる。
fn slow_then_large(large: &str, byte: u8) -> Duration {
    let project = Project::new();
    let bytes = 96 * 1024;
    let mut session = project.tests(&format!(
        "file_put_contents('pid', getmypid());\n\
         #[Test] function slow(): void {{ usleep(120000); assert_true(true); }}\n\
         #[Test] function large(): void {{ $data = str_repeat(chr({byte}), {bytes}); {large}; fail('x'); }}\n"
    ));
    // Linux では同時に開いているパイプの数によって、1 MiB まで広がることも 8 KiB のままのこともある。
    // どちらでも読み取りが必要になり、1 ms ごとの読み取りを十数回で終えられる量にする。
    #[cfg(target_os = "linux")]
    {
        let pid = fs::read_to_string(project.dir.path().join("pid")).expect("pid を読める");
        let pipe = fs::File::open(format!("/proc/{pid}/fd/1")).expect("標準出力のパイプを開ける");
        let capacity = rustix::pipe::fcntl_setpipe_size(&pipe, 8192).expect("容量を指定できる");
        assert!(capacity < bytes);
    }
    let mut total = Duration::ZERO;
    for _ in 0..SLOW_THEN_LARGE_ROUNDS {
        session.result(test("slow"));
        let started = Instant::now();
        let result = session.result(test("large"));
        total += started.elapsed();
        assert_eq!(result.output, vec![byte; bytes]);
    }
    session.quit();
    total
}

fn php_has_pcntl() -> bool {
    std::process::Command::new("php")
        .args(["-r", "exit(function_exists('pcntl_fork') ? 0 : 1);"])
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
fn test_that_passes_has_no_failures_and_its_output_is_dropped() {
    let project = Project::new();
    let mut session =
        project.tests("#[Test] function passes(): void { echo 'out'; assert_true(true); }\n");

    let result = session.result(test("passes"));

    assert_eq!(result.failures, Vec::new());
    assert_eq!(result.output, Vec::<u8>::new());
    session.quit();
}

#[test]
fn failing_test_returns_its_output() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function fails(): void { echo 'before'; print ' and '; printf('%s', 'after'); fail('理由'); }\n",
    );

    let result = session.result(test("fails"));

    assert_eq!(kinds(&result), vec![FailureKind::Assertion]);
    assert_eq!(result.output, b"before and after");
    session.quit();
}

#[test]
fn output_buffer_left_open_by_the_test_is_included() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function leaves_buffer(): void { echo 'a'; ob_start(); echo 'b'; ob_start(); echo 'c'; fail('x'); }\n",
    );

    let result = session.result(test("leaves_buffer"));

    assert_eq!(result.output, b"abc");
    session.quit();
}

#[test]
fn direct_writes_and_output_of_child_processes_are_the_output_of_the_failing_test() {
    let project = Project::new();
    // 記述子を渡さない proc_open の子は、ワーカーの標準出力をそのまま使う
    let mut session = project.tests(
        "#[Test] function t(): void { echo 'e'; fwrite(STDOUT, 'f'); $p = proc_open('printf c', [], $pipes); proc_close($p); fail('x'); }\n",
    );

    let result = session.result(test("t"));
    session.quit();

    assert_eq!(result.output, b"efc");
    assert!(!project.worker_output().contains("efc"));
}

#[test]
fn output_is_the_bytes_written_whether_or_not_it_ends_with_a_newline() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function line(): void { echo \"one\\ntwo\\n\"; fail('x'); }\n\
         #[Test] function partial(): void { echo \"one\\ntwo\"; fail('x'); }\n",
    );

    let line = session.result(test("line"));
    let partial = session.result(test("partial"));

    assert_eq!(line.output, b"one\ntwo\n");
    assert_eq!(partial.output, b"one\ntwo");
    session.quit();
}

#[test]
fn output_of_a_failing_test_is_not_in_the_output_of_the_next_failing_test() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function first(): void { echo 'first'; fail('x'); }\n\
         #[Test] function second(): void { echo 'second'; fail('x'); }\n",
    );

    let first = session.result(test("first"));
    let second = session.result(test("second"));

    assert_eq!(first.output, b"first");
    assert_eq!(second.output, b"second");
    session.quit();
}

#[test]
fn test_that_writes_more_than_the_pipe_holds_without_a_newline_finishes_with_its_output() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function large(): void { echo str_repeat('x', 1024 * 1024); fail('x'); }\n\
         #[Test] function direct(): void { fwrite(STDOUT, str_repeat('y', 300 * 1024)); fail('x'); }\n",
    );

    let large = session.result(test("large"));
    let direct = session.result(test("direct"));

    assert_eq!(large.output, vec![b'x'; 1024 * 1024]);
    assert_eq!(direct.output, vec![b'y'; 300 * 1024]);
    session.quit();
}

#[test]
fn echo_far_beyond_the_pipe_right_after_a_slow_test_does_not_wait_for_the_reply_timeout() {
    let total = slow_then_large("echo $data", b'e');

    assert!(total < SLOW_THEN_LARGE_LIMIT, "{total:?}");
}

#[test]
fn direct_write_far_beyond_the_pipe_right_after_a_slow_test_does_not_wait_for_the_reply_timeout() {
    // 中継を通らないので、ワーカーは読むよう頼めない
    let total = slow_then_large("fwrite(STDOUT, $data)", b'd');

    assert!(total < SLOW_THEN_LARGE_LIMIT, "{total:?}");
}

#[test]
fn tests_that_write_less_than_the_request_threshold_send_no_request_to_read() {
    let project = Project::new();
    // 1件ずつは少なく、合わせると多い。数えるのは結果ごとに始め直す
    let mut session = project.tests(
        "#[Test] function small(): void { for ($i = 0; $i < 8; $i++) { echo str_repeat('s', 1000); } fail('x'); }\n",
    );

    for _ in 0..50 {
        let result = session.result(test("small"));
        assert_eq!(result.output, vec![b's'; 8000]);
    }

    assert_eq!(session.worker.read_requests(), 0);
    session.quit();
}

#[test]
fn test_that_echoes_more_than_the_pipe_holds_asks_the_main_program_to_read() {
    let project = Project::new();
    let mut session = project
        .tests("#[Test] function large(): void { echo str_repeat('x', 300 * 1024); fail('x'); }\n");

    let result = session.result(test("large"));

    assert_eq!(result.output, vec![b'x'; 300 * 1024]);
    // 本体が読まないまま、パイプの容量(64 KiB)を超えて書かない
    assert!(
        session.worker.read_requests() >= 300 / 64,
        "{}",
        session.worker.read_requests()
    );
    session.quit();
}

#[test]
fn child_forked_by_a_test_that_echoes_a_lot_neither_asks_to_read_nor_is_made_to_exit() {
    if !php_has_pcntl() {
        return;
    }
    let project = Project::new();
    // 子は、書き終えてから印のファイルを作る。途中で終わらされると、ファイルが無い
    let mut session = project.tests(
        "#[Test] function forks(): void { $pid = pcntl_fork(); if ($pid === 0) { echo str_repeat('c', 300 * 1024); file_put_contents('child-done', 'yes'); return; } pcntl_waitpid($pid, $status); fail('x'); }\n\
         #[Test] function after(): void { echo 'after'; fail('x'); }\n",
    );

    let forks = session.result(test("forks"));
    let after = session.result(test("after"));

    assert!(project.dir.path().join("child-done").exists());
    assert_eq!(forks.output, vec![b'c'; 300 * 1024]);
    assert_eq!(after.output, b"after");
    assert_eq!(session.worker.read_requests(), 0);
    session.quit();
}

#[test]
fn process_left_by_a_test_that_keeps_writing_to_the_worker_output_does_not_stop_the_next_tests() {
    let project = Project::new();
    // yes は、ワーカーの標準出力に書き続ける。1行をパイプの容量より長くして、パイプを常に満たす。
    // pid を書いておき、検査の最後に止める
    let mut session = project.tests(
        "#[Test] function leaves(): void { $p = proc_open(['yes', str_repeat('y', 100000)], [], $pipes); file_put_contents('yes-pid', (string) proc_get_status($p)['pid']); fail('x'); }\n\
         #[Test] function next(): void { echo 'next'; fail('x'); }\n",
    );

    let started = Instant::now();
    let leaves = session.result(test("leaves"));
    let next = session.result(test("next"));
    let elapsed = started.elapsed();
    let pid = fs::read_to_string(project.dir.path().join("yes-pid")).unwrap_or_default();
    let _ignored = std::process::Command::new("kill")
        .args(["-9", &pid])
        .status();

    assert_eq!(kinds(&leaves), vec![FailureKind::Assertion]);
    // 残したプロセスの書いた内容は、どのテストの出力になるかを保証しない
    assert!(
        next.output.windows(4).any(|w| w == b"next"),
        "{:?}",
        next.output.len()
    );
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    session.worker.kill();
}

#[test]
fn output_after_an_echo_does_not_make_header_or_session_start_warn_in_the_next_test() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function prints(): void { echo 'printed'; assert_true(!headers_sent()); }\n\
         #[Test] function sends_header(): void { header('X-Test: 1'); assert_true(true); }\n\
         #[Test] function starts_session(): void { session_start(); session_write_close(); assert_true(true); }\n",
    );

    let prints = session.result(test("prints"));
    let header = session.result(test("sends_header"));
    let session_start = session.result(test("starts_session"));

    assert_eq!(prints.failures, Vec::new(), "{prints:?}");
    assert_eq!(header.failures, Vec::new(), "{header:?}");
    assert_eq!(session_start.failures, Vec::new(), "{session_start:?}");
    session.quit();
}

#[test]
fn buffer_left_open_by_the_bootstrap_is_closed_and_its_content_goes_to_the_worker_output() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\nob_start();\necho 'from bootstrap';\n"),
        true,
        "#[Test] function t(): void { echo 'mine'; fail('x'); }\n",
    );

    let result = session.result(test("t"));
    session.quit();

    assert_eq!(result.output, b"mine");
    assert!(project.worker_output().contains("from bootstrap"));
}

#[test]
fn buffer_that_cannot_be_closed_left_by_the_bootstrap_is_a_load_failure() {
    let project = Project::new();
    let bootstrap = project.file("bootstrap.php", "<?php\nob_start(null, 0, 0);\n");
    let mut worker = project.start(1);

    worker
        .send(&Command::Init {
            bootstrap: Some(bootstrap),
            fail_on_warning: true,
            fail_fast: false,
            isolated: false,
            coverage: None,
            operators: false,
            processes: Default::default(),
        })
        .expect("指示を送れる");
    let reply = worker.receive().expect("返事がある");

    let Reply::LoadFailed {
        failure: Failure { message, .. },
        ..
    } = reply
    else {
        panic!("{reply:?}");
    };
    assert!(
        String::from_utf8_lossy(&message).contains("non-removable output buffer"),
        "{}",
        String::from_utf8_lossy(&message)
    );
    worker.kill();
}

#[test]
fn buffer_left_open_by_a_cases_from_function_is_closed_outside_the_tests() {
    let project = Project::new();
    let mut session = project.tests(
        "function rows(): array { ob_start(); echo 'from provider'; return [[1]]; }\n\
         #[Test, CasesFrom('rows')] function each(int $v): void { echo 'case'; fail('x'); }\n",
    );

    let results = session.results(from("each", "rows"));
    session.quit();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].output, b"case");
    assert!(project.worker_output().contains("from provider"));
}

#[test]
fn buffer_that_cannot_be_closed_left_by_a_cases_from_function_cannot_be_continued() {
    let project = Project::new();
    let mut session = project.tests(
        "function rows(): array { ob_start(null, 0, 0); return [[1]]; }\n\
         #[Test, CasesFrom('rows')] function each(int $v): void { assert_true(true); }\n",
    );

    let replies = session.run_until_unrecoverable(from("each", "rows"));

    assert!(replies.contains("non-removable output buffer"), "{replies}");
    session.worker.kill();
}

#[test]
fn each_case_run_one_after_another_has_its_own_output() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test, Cases(['a' => ['a'], 'b' => ['b'], 'c' => ['c']])] function each(string $v): void { echo $v; fail('x'); }\n",
    );

    let results = session.results(listed("each", &["a", "b", "c"], &[0, 1, 2]));

    let outputs: Vec<&[u8]> = results.iter().map(|r| r.output.as_slice()).collect();
    assert_eq!(outputs, vec![&b"a"[..], b"b", b"c"]);
    session.quit();
}

#[test]
fn buffer_that_cannot_be_closed_left_by_a_test_is_a_harness_failure_with_its_content_in_the_output()
{
    // 閉じられないバッファと、flush はできるが閉じられないバッファ
    for flags in ["0", "PHP_OUTPUT_HANDLER_FLUSHABLE"] {
        let project = Project::new();
        let mut session = project.tests(&format!(
            "#[Test] function leaves(): void {{ ob_start(null, 0, {flags}); echo 'stuck'; assert_true(false); }}\n"
        ));

        let leaves = session.restarting_result(test("leaves"));

        assert_eq!(
            kinds(&leaves),
            vec![FailureKind::Assertion, FailureKind::Harness],
            "{flags}: {leaves:?}"
        );
        assert!(
            message(&leaves.failures[1]).contains("output buffer"),
            "{leaves:?}"
        );
        assert_eq!(leaves.output, b"stuck", "{flags}");
        session.quit();
    }
}

#[test]
fn output_written_after_the_test_closes_the_ptest_buffer_is_still_its_output_and_a_harness_failure()
{
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function closes(): void { echo 'before'; ob_end_flush(); echo 'after'; fail('x'); }\n",
    );

    let result = session.restarting_result(test("closes"));
    session.quit();

    // ptest の中継のバッファを通らずに書くと、PHP は「ヘッダーは送信済み」になる
    assert_eq!(
        kinds(&result),
        vec![FailureKind::Assertion, FailureKind::Harness]
    );
    assert!(
        message(&result.failures[1]).contains("headers"),
        "{result:?}"
    );
    assert_eq!(result.output, b"beforeafter");
    let output = project.worker_output();
    assert!(!output.contains("after"), "{output}");
}

#[test]
fn test_that_closes_the_ptest_buffer_and_writes_nothing_after_passes_and_the_next_test_has_its_own_output()
 {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function closes(): void { echo 'before'; ob_end_clean(); assert_true(true); }\n\
         #[Test] function takes(): void { echo 'g1'; ob_get_clean(); assert_true(true); }\n\
         #[Test] function next(): void { echo 'next'; fail('x'); }\n",
    );

    let closes = session.result(test("closes"));
    let takes = session.result(test("takes"));
    let next = session.result(test("next"));

    assert_eq!(closes.failures, Vec::new(), "{closes:?}");
    assert_eq!(takes.failures, Vec::new(), "{takes:?}");
    assert_eq!(next.output, b"next");
    session.quit();
}

#[test]
fn closing_a_buffer_when_none_is_left_is_a_warning_of_the_test() {
    let project = Project::new();
    // 1回目は ptest のバッファを閉じ、2回目は閉じるバッファが無い
    let mut session = project.tests(
        "#[Test] function closes_twice(): void { ob_end_clean(); ob_end_clean(); assert_true(true); }\n",
    );

    let result = session.result(test("closes_twice"));

    assert_eq!(kinds(&result), vec![FailureKind::Warning]);
    session.quit();
}

#[test]
fn test_that_takes_the_ptest_buffer_with_ob_get_clean_and_writes_after_is_only_a_harness_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function takes(): void { echo 'g1'; ob_get_clean(); echo 'g2'; assert_true(true); }\n",
    );

    let takes = session.restarting_result(test("takes"));

    assert_eq!(kinds(&takes), vec![FailureKind::Harness], "{takes:?}");
    assert_eq!(session.notices, Vec::new());
    session.quit();
}

#[test]
fn clean_and_flush_without_a_buffer_of_the_test_neither_drop_nor_repeat_what_was_written() {
    let project = Project::new();
    // テストが自分のバッファを開いていなければ、ptest のバッファに働く。そこには何も溜まっていない
    let mut session = project.tests(
        "#[Test] function t(): void { echo 'kept'; ob_clean(); echo 'a'; ob_flush(); echo 'b'; fail('x'); }\n",
    );

    let result = session.result(test("t"));

    assert_eq!(kinds(&result), vec![FailureKind::Assertion]);
    assert_eq!(result.output, b"keptab");
    session.quit();
}

#[test]
fn cleaned_output_of_a_buffer_opened_by_the_test_is_dropped() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function t(): void { ob_start(); echo 'gone'; ob_clean(); echo 'a'; ob_flush(); echo 'b'; ob_end_flush(); fail('x'); }\n",
    );

    let result = session.result(test("t"));

    assert_eq!(result.output, b"ab");
    session.quit();
}

#[test]
fn test_that_keeps_closing_buffers_until_none_is_left_ends_and_passes() {
    let project = Project::new();
    // 終わらないときに検査が止まったままにならないよう、回数に上限を付ける
    let drain = "$n = 0; while (ob_get_level() > 0) { if (++$n > 100) { throw new \\RuntimeException('終わらない'); } ob_end_clean(); }";
    let mut session = project.tests(&format!(
        "#[Test] function drains(): void {{ echo 'x'; {drain} assert_true(true); }}\n\
         #[Test] function drains_with_own_handler(): void {{ set_error_handler(static fn () => true); echo 'x'; {drain} assert_true(true); }}\n\
         #[Test] function next(): void {{ echo 'next output'; fail('x'); }}\n",
    ));

    let drains = session.result(test("drains"));
    let own = session.result(test("drains_with_own_handler"));
    let next = session.result(test("next"));

    assert_eq!(drains.failures, Vec::new());
    assert_eq!(own.failures, Vec::new());
    assert_eq!(kinds(&next), vec![FailureKind::Assertion]);
    assert!(String::from_utf8_lossy(&next.output).contains("next output"));
    session.quit();
}

#[test]
fn test_that_closes_every_buffer_and_then_writes_is_a_harness_failure() {
    let project = Project::new();
    let drain = "$n = 0; while (ob_get_level() > 0) { if (++$n > 100) { throw new \\RuntimeException('終わらない'); } ob_end_clean(); }";
    let mut session = project.tests(&format!(
        "#[Test] function drains(): void {{ {drain} echo 'after'; assert_true(true); }}\n",
    ));

    let drains = session.restarting_result(test("drains"));

    assert_eq!(kinds(&drains), vec![FailureKind::Harness], "{drains:?}");
    session.quit();
}

#[test]
fn test_that_closes_stdout_or_replaces_it_with_a_file_is_a_harness_failure_with_its_output_kept() {
    for leave in [
        "fclose(STDOUT);",
        "fclose(STDOUT); $GLOBALS['f'] = fopen('replaced', 'w');",
    ] {
        let project = Project::new();
        let mut session = project.tests(&format!(
            "#[Test] function closes(): void {{ echo 'before'; {leave} echo ' after'; assert_true(true); }}\n"
        ));

        let closes = session.restarting_result(test("closes"));

        assert_eq!(
            kinds(&closes),
            vec![FailureKind::Harness],
            "{leave}: {closes:?}"
        );
        assert!(
            message(&closes.failures[0]).contains("stdout"),
            "{closes:?}"
        );
        assert_eq!(closes.output, b"before after", "{leave}");
        session.quit();
    }
}

#[test]
fn test_that_closes_its_own_copies_of_stdout_passes_and_the_next_test_has_its_own_output() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function copies(): void { fclose(fopen('php://stdout', 'w')); fclose(fopen('php://fd/1', 'w')); assert_true(true); }\n\
         #[Test] function next(): void { echo 'next'; fwrite(STDOUT, ' direct'); fail('x'); }\n",
    );

    let copies = session.result(test("copies"));
    let next = session.result(test("next"));

    assert_eq!(copies.failures, Vec::new(), "{copies:?}");
    assert_eq!(next.output, b"next direct");
    session.quit();
}
