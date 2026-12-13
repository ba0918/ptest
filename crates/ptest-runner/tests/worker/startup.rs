use super::*;

#[test]
fn bootstrap_reads_ptest_worker_and_runs_before_the_test_file() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\nconst WORKER_IN_BOOTSTRAP = 'worker ' . PHP_EOL;\n$GLOBALS['worker'] = getenv('PTEST_WORKER');\n"),
        true,
        "#[Test] function reads(): void { assert_eq('1', $GLOBALS['worker']); assert_eq(false, getenv('PTEST_TOKEN')); }\n",
    );

    let result = session.result(test("reads"));

    assert_eq!(result.failures, Vec::new(), "{result:?}");
    session.quit();
}

#[test]
fn spin_setting_is_not_in_the_environment_seen_by_the_test() {
    let project = Project::spinning();
    let mut session = project.tests(
        "#[Test] function reads(): void { assert_eq([false, false, false], [getenv('PTEST_SPIN'), isset($_SERVER['PTEST_SPIN']), isset($_ENV['PTEST_SPIN'])]); }\n",
    );

    let result = session.result(test("reads"));

    assert_eq!(result.failures, Vec::new(), "{result:?}");
    session.quit();
}

#[test]
fn separator_of_the_output_is_not_in_the_environment_seen_by_the_test() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function reads(): void { assert_eq([false, false, false], [getenv('PTEST_SEPARATOR'), isset($_SERVER['PTEST_SEPARATOR']), isset($_ENV['PTEST_SEPARATOR'])]); }\n",
    );

    let result = session.result(test("reads"));

    assert_eq!(result.failures, Vec::new(), "{result:?}");
    session.quit();
}

#[test]
fn standard_input_seen_by_the_test_is_empty() {
    let project = Project::new();
    // 標準入力が /dev/null でなければ、読む前に失敗する(読むと、空でない標準入力では待ち続ける)
    let mut session = project.tests(
        "#[Test] function reads_stdin(): void {\n\
         assert_eq('/dev/null', readlink('/proc/self/fd/0'));\n\
         assert_eq(false, fgets(STDIN));\n\
         assert_true(feof(STDIN));\n\
         assert_eq('', file_get_contents('php://stdin'));\n\
         }\n",
    );

    let result = session.result(test("reads_stdin"));

    assert_eq!(result.failures, Vec::new(), "{result:?}");
    session.quit();
}

#[test]
fn process_started_by_a_test_that_reads_standard_input_does_not_take_the_instructions() {
    let project = Project::new();
    // 標準入力が空でなければ、cat は 5 秒で止められ、読んだものを返す
    let mut session = project.tests(
        "#[Test] function runs_cat(): void { exec('timeout 5 cat', $lines, $code); assert_eq([], $lines); assert_eq(0, $code); }\n\
         #[Test] function next(): void { assert_true(true); }\n",
    );

    let cat = session.result(test("runs_cat"));
    let next = session.result(test("next"));

    assert_eq!(cat.failures, Vec::new(), "{cat:?}");
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn php_that_cannot_be_started_is_a_spawn_error() {
    let project = Project::new();
    let mut config = project.config();
    config.php = project.dir.path().join("no-such-php").display().to_string();

    let started = start_within_limit(&config, 1);

    match started {
        Err(WorkerError::Spawn(_)) => {}
        Err(error) => panic!("{}", describe(&error)),
        Ok(_) => panic!("起動できないはずの php で起動できた"),
    }
}

#[test]
fn worker_that_ends_before_connecting_is_an_exit_with_its_status_and_output() {
    let project = Project::new();
    let mut config = project.config();
    config.php = project
        .executable("php.sh", "#!/bin/sh\necho gone >&2\nexit 3\n")
        .display()
        .to_string();

    let started = start_within_limit(&config, 1);

    match started {
        Err(WorkerError::Exited { status, output }) => {
            assert_eq!(status.and_then(|s| s.code()), Some(3));
            assert_eq!(output, b"gone\n");
        }
        Err(error) => panic!("{}", describe(&error)),
        Ok(_) => panic!("接続しないワーカーを起動できたことになった"),
    }
}
