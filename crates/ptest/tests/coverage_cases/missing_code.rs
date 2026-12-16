use super::*;

/// 計装済みのコードを全て消すテストの関数 `name`。
fn deletes_instrumented_code(name: &str) -> String {
    format!(
        "#[Test] function {name}(): void {{ foreach (glob(dirname(__DIR__) . '/.ptest/instrumented/code/*.php') as $f) {{ unlink($f); }} assert_true(true); }}\n"
    )
}

/// 計装済みのコードを消してから `src/twice.php` を読み込み、`then` を実行するテストの本体。
fn deletes_and_loads_then(then: &str) -> String {
    format!(
        "foreach (glob(dirname(__DIR__) . '/.ptest/instrumented/code/*.php') as $f) {{ unlink($f); }} require_once dirname(__DIR__) . '/src/twice.php'; {then}"
    )
}

#[test]
fn instrumented_code_deleted_during_the_run_stops_the_run_when_its_file_is_loaded() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a_deletes(): void { foreach (glob(dirname(__DIR__) . '/.ptest/instrumented/code/*.php') as $f) { unlink($f); } assert_true(true); }\n\
         #[Test] function b_loads(): void { require dirname(__DIR__) . '/src/twice.php'; assert_eq(4, \\twice(2)); }\n\
         #[Test] function c_after(): void { assert_true(true); }\n",
    );

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    let error = stopped(&run);
    assert_eq!(error["kind"], "internal", "{error}");
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("src/twice.php"), "{message}");
    assert!(message.contains("Aborted"), "{message}");
    let reported: Vec<&str> = run
        .lines
        .iter()
        .filter(|l| l["type"] == "test")
        .map(|l| l["id"].as_str().expect("ID"))
        .collect();
    assert_eq!(reported, vec!["T\\A\\a_deletes"], "{}", run.stdout);
    run.assert_no_ptest_paths();
}

#[test]
fn instrumented_code_deleted_before_it_is_loaded_outside_a_test_body_stops_the_run() {
    let loads = "require_once dirname(__DIR__) . '/src/twice.php';\n";
    let at_top_of_a_test_file = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", &deletes_instrumented_code("deletes"))
        .tests(
            "B",
            &format!("{loads}#[Test] function b(): void {{ assert_true(true); }}\n"),
        );
    let in_an_isolated_process = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "{}#[Test, Isolated] function alone(): void {{ {loads} assert_true(true); }}\n",
            deletes_instrumented_code("deletes")
        ),
    );
    let in_the_bootstrap_of_a_worker_started_again = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            &format!("<?php\nif (!is_file(dirname(__DIR__) . '/var/first')) {{ @mkdir(dirname(__DIR__) . '/var'); touch(dirname(__DIR__) . '/var/first'); }} else {{ {loads} }}\n"),
        )
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            &format!(
                "{}#[Test] function exits(): void {{ exit(3); }}\n#[Test] function after(): void {{ assert_true(true); }}\n",
                deletes_instrumented_code("deletes")
            ),
        );
    let in_the_collection_at_the_end_of_a_worker = Project::new()
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            &format!(
                "final class Loop {{ public ?Loop $self = null; public function __construct() {{ $this->self = $this; }} public function __destruct() {{ {loads} }} }}\n\
                 #[Test] function warm(): void {{ assert_true(true); }}\n\
                 {}#[Test] function leaves(): void {{ new Loop(); assert_true(true); }}\n",
                deletes_instrumented_code("deletes")
            ),
        );

    for (project, reported) in [
        (&at_top_of_a_test_file, vec!["T\\A\\deletes"]),
        (&in_an_isolated_process, vec!["T\\A\\deletes"]),
        (
            &in_the_bootstrap_of_a_worker_started_again,
            vec!["T\\A\\deletes", "T\\A\\exits"],
        ),
        (
            &in_the_collection_at_the_end_of_a_worker,
            vec!["T\\A\\deletes", "T\\A\\warm"],
        ),
    ] {
        let run = project.run(
            &["--coverage", "--workers", "1"],
            &[("PTEST_COLLECT_LIMITS", "0:0:1")],
        );

        let error = stopped(&run);
        assert_eq!(error["kind"], "internal", "{error}");
        let message = error["message"].as_str().expect("文字列");
        assert!(message.contains("src/twice.php"), "{message}");
        let mut ids: Vec<&str> = run
            .lines
            .iter()
            .filter(|l| l["type"] == "test")
            .map(|l| l["id"].as_str().expect("ID"))
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, reported, "{}", run.stdout);
        run.assert_no_instrumented_paths();
    }
}

#[test]
fn worker_started_without_the_record_store_stops_the_run_instead_of_running_uninstrumented() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    // ワーカーにだけ、ptest が足した拡張の設定(-d ptest.map=… -d ptest.records=…)を渡さない
    wrap_php(&project, "case \"$*\" in *worker.php*) shift 4 ;; esac");

    let run = project.coverage();

    let error = stopped(&run);
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("coverage buffer"), "{message}");
    assert_eq!(run.lines.iter().filter(|l| l["type"] == "test").count(), 0);
    assert!(run.covered.is_empty());
}

#[test]
fn syntax_check_of_the_instrumented_code_that_php_cannot_carry_out_stops_the_run_before_any_test() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    for (lint, what) in [("exit 1", "exit status: 1"), ("kill -9 $$", "signal: 9")] {
        wrap_php(
            &project,
            &format!("case \"$*\" in \"-n \"*) {lint} ;; esac"),
        );

        let run = project.coverage();

        let error = stopped(&run);
        assert_eq!(error["kind"], "internal", "{error}");
        let message = error["message"].as_str().expect("文字列");
        assert!(message.contains("syntax check"), "{message}");
        assert!(message.contains(what), "{message}");
        assert_eq!(run.lines.iter().filter(|l| l["type"] == "test").count(), 0);
        run.assert_no_ptest_paths();
    }
}

#[test]
fn instrumented_code_that_cannot_be_used_stops_the_php_that_loads_it_and_the_run() {
    let after = "#[Test] function z_after(): void { assert_true(true); }\n";
    let deletes_the_copy = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test] function removes(): void {{ {} }}\n{after}",
            deletes_and_loads_then("assert_true(true);")
        ),
    );
    let removes_the_directory = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test] function removes(): void {{ {REMOVES_INSTRUMENTED} require_once dirname(__DIR__) . '/src/twice.php'; assert_eq(4, \\twice(2)); }}\n{after}"
        ),
    );
    let in_an_isolated_process = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test, Isolated] function removes(): void {{ {} }}\n{after}",
            deletes_and_loads_then("assert_true(true);")
        ),
    );
    let without_descriptors = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "final class Fd {{ public static array $h = []; }}\n\
             #[Test] function removes(): void {{\n\
             posix_setrlimit(POSIX_RLIMIT_NOFILE, 64, 64);\n\
             while (($h = @fopen('/dev/null', 'r')) !== false) {{ Fd::$h[] = $h; }}\n\
             array_pop(Fd::$h);\n\
             @include dirname(__DIR__) . '/src/twice.php';\n\
             Fd::$h = [];\n\
             assert_true(true);\n\
             }}\n{after}"
        ),
    );

    for (name, project) in [
        ("deleted copy", &deletes_the_copy),
        ("removed directory", &removes_the_directory),
        ("#[Isolated]", &in_an_isolated_process),
        ("descriptors", &without_descriptors),
    ] {
        let run = project.run(&["--coverage", "--workers", "1"], &[]);

        let error = stopped(&run);
        assert_eq!(error["kind"], "internal", "{name}: {error}");
        let message = error["message"].as_str().expect("文字列");
        assert!(message.contains("src/twice.php"), "{name}: {message}");
        assert_eq!(
            run.lines.iter().filter(|l| l["type"] == "test").count(),
            0,
            "{name}: {}",
            run.stdout
        );
        run.assert_no_instrumented_paths();
    }
}

#[test]
fn child_that_a_test_forks_and_that_cannot_use_the_instrumented_code_stops_the_run() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test] function a_forks(): void {{\n\
             {REMOVES_INSTRUMENTED}\n\
             $pid = pcntl_fork();\n\
             if ($pid === 0) {{ require_once dirname(__DIR__) . '/src/twice.php'; \\twice(1); posix_kill(getmypid(), SIGKILL); }}\n\
             pcntl_waitpid($pid, $status);\n\
             assert_true(true);\n\
             }}\n\
             #[Test] function b_after(): void {{ assert_true(true); }}\n"
        ),
    );

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    let error = stopped(&run);
    assert_eq!(error["kind"], "internal", "{error}");
    assert!(
        error["message"]
            .as_str()
            .expect("文字列")
            .contains("src/twice.php"),
        "{error}"
    );
    run.assert_no_instrumented_paths();
}

#[test]
fn instrumented_code_read_by_a_worker_started_through_a_php_setting_that_does_not_exec_stops_the_run()
 {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test] function exits(): void {{ {} }}\n#[Test] function z_after(): void {{ assert_true(true); }}\n",
            deletes_and_loads_then("exit(0);")
        ),
    );
    // php を exec せずに子のプロセスとして起動する(ptest が起動したプロセスと、php ワーカーのプロセスが違う)
    use_script(
        &project,
        &format!("'{}' \"$@\"\nexit $?\n", project.php().display()),
    );

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    let error = stopped(&run);
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("src/twice.php"), "{message}");
    assert_eq!(
        run.lines.iter().filter(|l| l["type"] == "test").count(),
        0,
        "{}",
        run.stdout
    );
}
