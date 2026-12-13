use super::*;

/// `spin` を `setting` にした実行で、スピン待ちの上限より長いテスト、出力して失敗するテスト、
/// fork するテスト、ワーカーを終わらせるテストが、それぞれ正しい結果になる。
fn tests_run_correctly_with_spin(setting: &str) {
    let fork = if php_has_pcntl() {
        "#[Test] function forks(): void { $pid = pcntl_fork(); if ($pid === 0) { return; } pcntl_waitpid($pid, $status); assert_true(true); }\n"
    } else {
        "#[Test] function forks(): void { assert_true(true); }\n"
    };
    let project = Project::new()
        .file("ptest.toml", &format!("spin = \"{setting}\"\n"))
        .tests(
            "A",
            &format!(
                "#[Test] function passes(): void {{ assert_true(true); }}\n\
                 #[Test] function sleeps(): void {{ usleep(20000); assert_true(true); }}\n\
                 #[Test] function echoes(): void {{ echo 'mine'; fail('x'); }}\n\
                 {fork}\
                 #[Test] function exits(): void {{ exit(4); }}\n\
                 #[Test] function after(): void {{ echo 'after'; fail('x'); }}\n"
            ),
        );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    for passed in ["passes", "sleeps", "forks"] {
        assert_eq!(
            test_line(&lines, &format!("T\\A\\{passed}"))["status"],
            "passed",
            "{lines:?}"
        );
    }
    assert_eq!(test_line(&lines, "T\\A\\echoes")["output"], "mine");
    assert_eq!(kinds(test_line(&lines, "T\\A\\exits")), vec!["crash"]);
    assert_eq!(test_line(&lines, "T\\A\\after")["output"], "after");
    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 6);
    assert_eq!(summary["failed"], 3);
    assert_eq!(code, Some(1));
}

#[test]
fn run_where_the_loopback_has_no_ipv6_passes() {
    // ユーザとネットワークの名前空間を作れない環境(ip、sysctl が無い環境を含む)では確かめられない
    let prepared = Command::new("unshare")
        .args(["-rn", "sh", "-c", WITHOUT_IPV6_LOOPBACK])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !prepared {
        eprintln!("ネットワークの名前空間を用意できないので、この検査を飛ばした");
        return;
    }
    // 準備が効いていることを、テストの中で確かめる
    let project = Project::new().tests(
        "A",
        "#[Test] function has_no_ipv6_loopback(): void { assert_eq(false, @stream_socket_server('tcp://[::1]:0')); }\n",
    );
    let mut command = Command::new("unshare");
    command
        .args([
            "-rn",
            "sh",
            "-c",
            &format!("{WITHOUT_IPV6_LOOPBACK} && exec \"$@\""),
            "sh",
        ])
        .arg(env!("CARGO_BIN_EXE_ptest"))
        .args(RUN_ARGS)
        .current_dir(project.dir.path());

    let output = bounded(&mut command);

    assert_passed(&output, 1);
}

#[test]
fn main_process_listens_no_more_once_every_worker_has_connected() {
    // どちらのテストも、両方のワーカーがテストを動かし始めてから(長くても 2 秒待って)確かめる
    let body = |name: &str| {
        format!(
            "#[Test] function t(): void {{\n\
               touch('running-{name}');\n\
               for ($n = 0; $n < 200 && !(file_exists('running-A') && file_exists('running-B')); $n++) {{ usleep(10000); }}\n\
               assert_true(file_exists('running-A') && file_exists('running-B'));\n\
               {MAIN_LISTENING_PHP}\
               assert_true($sockets > 0);\n\
               assert_eq([], $listening);\n\
             }}\n"
        )
    };
    let project = Project::new().tests("A", &body("A")).tests("B", &body("B"));

    let output = project.run(&["--format", "jsonl", "--verbose", "--workers", "2"]);

    assert_passed(&output, 2);
}

#[test]
fn worker_that_ends_with_a_nonzero_status_after_returning_every_result_does_not_stop_the_run() {
    let project = Project::new().tests(
        "A",
        "register_shutdown_function(static function (): void { exit(3); });\n\
         #[Test] function passes(): void { assert_true(true); }\n\
         #[Test] function fails(): void { fail('理由'); }\n",
    );

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(of_type(&lines, "test").len(), 2, "{lines:?}");
    assert!(of_type(&lines, "error").is_empty(), "{lines:?}");
    let summary = summary(&lines);
    assert_eq!(summary["passed"], 1);
    assert_eq!(summary["failed"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn tests_of_each_file_run_on_one_worker_and_ptest_worker_is_its_number() {
    let body: String = (0..3)
        .map(|i| {
            format!("#[Test] function t{i}(): void {{ fail((string) getenv('PTEST_WORKER')); }}\n")
        })
        .collect();
    let project = Project::new()
        .tests("A", &body)
        .tests("B", &body)
        .tests("C", &body);

    let (lines, _) = project.jsonl(&["--workers", "2"]);

    for file in ["tests/A.php", "tests/B.php", "tests/C.php"] {
        let tests: Vec<&Value> = of_type(&lines, "test")
            .into_iter()
            .filter(|t| t["file"] == file)
            .collect();
        assert_eq!(tests.len(), 3);
        for test in &tests {
            assert_eq!(test["worker"], tests[0]["worker"]);
            assert_eq!(
                test["failures"][0]["message"].as_str().unwrap(),
                tests[0]["worker"].to_string()
            );
        }
    }
    assert_eq!(summary(&lines)["workers"], 2);
}

#[test]
fn tests_run_correctly_with_spin_on() {
    tests_run_correctly_with_spin("on");
}

#[test]
fn tests_run_correctly_with_spin_off() {
    tests_run_correctly_with_spin("off");
}
