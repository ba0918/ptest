use super::*;

/// `pid` のプロセスを止め、終わるまで(長くても `REPLY_LIMIT`)待つ。終わっても、親が待つまでは
/// ゾンビとして残る。
fn kill_and_wait(pid: &str) {
    let killed = std::process::Command::new("kill")
        .args(["-9", pid])
        .status()
        .expect("kill を実行できる");
    assert!(killed.success());
    let started = Instant::now();
    while started.elapsed() < REPLY_LIMIT {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        // 3つ目の項目が状態。Z はゾンビ
        if stat.split(' ').nth(2).is_none_or(|state| state == "Z") {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("php のプロセス {pid} が終わらない");
}

#[test]
fn top_level_code_of_the_test_file_runs_once_in_the_global_scope() {
    let project = Project::new();
    let mut session = project.tests(
        "$loaded = ($loaded ?? 0) + 1;\n\
         #[Test] function first(): void { global $loaded; assert_eq(1, $loaded); }\n\
         #[Test] function second(): void { global $loaded; assert_eq(1, $loaded); }\n",
    );

    let first = session.result(test("first"));
    let second = session.result(test("second"));

    assert_eq!(first.failures, Vec::new(), "{first:?}");
    assert_eq!(second.failures, Vec::new(), "{second:?}");
    session.quit();
}

#[test]
fn static_state_set_by_a_test_is_visible_to_the_next_test_of_the_file() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Counter { public static int $n = 0; }\n\
         #[Test] function sets(): void { Counter::$n = 5; assert_true(true); }\n\
         #[Test] function reads(): void { assert_eq(5, Counter::$n); }\n",
    );

    session.result(test("sets"));
    let reads = session.result(test("reads"));

    assert_eq!(reads.failures, Vec::new(), "{reads:?}");
    session.quit();
}

#[test]
fn context_value_set_in_before_each_is_read_by_the_body_and_not_by_the_next_test() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Box { public int $value = 0; }\n\
         #[BeforeEach] function setup(): void { if (\\Ptest\\context(Box::class)->value === 0) { \\Ptest\\context(Box::class)->value = 7; } }\n\
         #[Test] function reads(): void { assert_eq(7, context(Box::class)->value); context(Box::class)->value = 9; }\n\
         #[Test] function fresh(): void { assert_eq(0, context(Box::class)->value); }\n",
    );

    let reads = session.result(with_before_each("reads", &["setup"]));
    let fresh = session.result(test("fresh"));

    assert_eq!(reads.failures, Vec::new(), "{reads:?}");
    assert_eq!(fresh.failures, Vec::new(), "{fresh:?}");
    session.quit();
}

#[test]
fn duration_is_measured() {
    let project = Project::new();
    let mut session =
        project.tests("#[Test] function sleeps(): void { usleep(20000); assert_true(true); }\n");

    let result = session.result(test("sleeps"));

    assert!(result.duration_ns >= 20_000_000, "{}", result.duration_ns);
    session.quit();
}

#[test]
fn invalid_utf8_in_output_and_exception_message_is_returned_as_bytes() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function bytes(): void { echo \"caf\\xE9\"; throw new \\RuntimeException(\"m\\xE9\"); }\n",
    );

    let result = session.result(test("bytes"));

    assert_eq!(result.output, b"caf\xE9");
    assert!(result.failures[0].message.ends_with(b"m\xE9"));
    session.quit();
}

#[test]
fn output_outside_tests_goes_to_the_worker_output_and_a_direct_write_in_a_test_to_its_result() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\necho 'from bootstrap';\n"),
        true,
        "echo 'at load';\n#[Test] function t(): void { fwrite(STDOUT, 'direct'); fail('x'); }\n",
    );

    let result = session.result(test("t"));
    session.quit();

    assert_eq!(result.output, b"direct");
    let output = project.worker_output();
    for expected in ["from bootstrap", "at load"] {
        assert!(output.contains(expected), "{expected}: {output}");
    }
    assert!(!output.contains("direct"), "{output}");
}

#[test]
fn worker_without_a_bootstrap_runs_tests() {
    let project = Project::new();
    let mut session = project.tests("#[Test] function t(): void { assert_true(true); }\n");

    let result = session.result(test("t"));

    assert_eq!(result.failures, Vec::new());
    session.quit();
}

#[test]
fn exception_thrown_while_loading_is_reported() {
    let project = Project::new();
    let file = project.file(
        "broken.php",
        "<?php\nthrow new \\RuntimeException('読み込み');\n",
    );
    let mut worker = project.start(1);
    worker
        .send(&Command::Init {
            bootstrap: None,
            fail_on_warning: true,
            fail_fast: false,
            isolated: false,
            coverage: None,
            operators: false,
            processes: Default::default(),
        })
        .unwrap();
    assert_eq!(worker.receive().unwrap(), Reply::Ready);

    worker.send(&Command::Load(file)).unwrap();
    let reply = worker.receive().unwrap();

    let Reply::LoadFailed {
        failure: Failure { message, .. },
        ..
    } = reply
    else {
        panic!("{reply:?}");
    };
    assert!(String::from_utf8_lossy(&message).contains("読み込み"));
    worker.quit().unwrap();
}

#[test]
fn worker_that_exits_during_a_test_is_reported_with_its_last_output() {
    let project = Project::new();
    let mut session = project
        .tests("#[Test] function exits(): void { fwrite(STDERR, 'last words'); exit(3); }\n");

    session.worker.send(&Command::Run(test("exits"))).unwrap();
    let error = session.worker.receive().unwrap_err();

    let WorkerError::Exited { status, output } = error else {
        panic!("{error:?}");
    };
    assert_eq!(status.and_then(|s| s.code()), Some(3));
    assert!(String::from_utf8_lossy(&output).contains("last words"));
}

#[test]
fn worker_that_ends_during_a_test_has_received_it_and_keeps_what_the_test_wrote() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function exits(): void { echo 'echoed '; fwrite(STDOUT, 'written'); ob_start(); echo ' buffered'; exit(3); }\n",
    );

    session.worker.send(&Command::Run(test("exits"))).unwrap();
    let error = session.worker.receive().unwrap_err();

    assert!(matches!(error, WorkerError::Exited { .. }), "{error:?}");
    assert!(session.worker.received());
    assert_eq!(session.worker.crash_output(), b"echoed written buffered");
}

#[test]
fn worker_that_ended_between_tests_has_not_received_the_next_instruction() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function records(): void { file_put_contents('pid', (string) getmypid()); assert_true(true); }\n\
         #[Test] function next(): void { assert_true(true); }\n",
    );
    let result = session.result(test("records"));
    assert_eq!(result.failures, Vec::new());
    let pid = fs::read_to_string(project.dir.path().join("pid")).expect("pid が書かれている");

    // 終わりを返して、次の指示を待っている間に終わる
    kill_and_wait(&pid);
    let sent = session.worker.send(&Command::Run(test("next")));
    let reply = sent.and_then(|()| session.worker.receive());

    assert!(
        matches!(reply, Err(WorkerError::Exited { .. })),
        "{reply:?}"
    );
    assert!(!session.worker.received());
    assert_eq!(session.worker.crash_output(), b"");
}

#[test]
fn context_returns_the_same_instance_for_a_class_and_its_alias() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Box {}\nclass_alias(Box::class, 'T\\\\Alias');\n\
         #[Test] function t(): void { \\Ptest\\assert_same(context(Box::class), context('T\\\\Alias')); }\n",
    );

    let result = session.result(test("t"));

    assert_eq!(result.failures, Vec::new());
    session.quit();
}
