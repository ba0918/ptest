use super::*;

#[test]
fn a_class_the_parent_did_not_use_is_loaded_in_the_child_when_used() {
    // 親はクラス Later を使わず、子の中でだけ使う
    let project = child_project()
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\n{CHILD_HELPERS}spl_autoload_register(function ($class) {{ if ($class === 'Later') {{ require __DIR__ . '/Later.inc'; }} }});\n"
            ),
        )
        .file("tests/Later.inc", "<?php\nfinal class Later { public const V = 7; }\n")
        .tests(
            "Lazy",
            "#[Test]\nfunction loads_on_use(): void {\n\
             \\flag();\n\
             if (\\in_child()) {\n\
                 assert_false(class_exists('Later', false));\n\
                 assert_eq(7, \\Later::V);\n\
                 file_put_contents(getenv('MARKS') . '/loaded-in-child', '');\n\
             }\n\
             assert_true(true);\n}\n",
        );
    let run = project.mutate(&[]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        marks_named(&project, "loaded-"),
        vec!["loaded-in-child".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn cleanup_runs_in_the_child_before_the_result_and_its_failure_is_reported() {
    // 片付けは、mutant を有効にした子の中でだけ失敗する
    let project = child_project().tests(
        "Clean",
        "#[Test]\nfunction cleans(): void { \\Ptest\\cleanup(function () { if (\\flag() !== 2) { throw new \\RuntimeException('cleanup broke'); } }); assert_true(true); }\n",
    );
    let run = project.mutate(&["--verbose"]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "killed", "{}", run.stdout);
    assert_eq!(mutants[0]["killed_kind"], "cleanup", "{}", run.stdout);
}

#[test]
fn an_isolated_test_runs_in_a_child_without_starting_a_new_process() {
    // 2つの #[Isolated] のテスト関数は、どちらも2件の mutant に届く(結果は検証しないので survived)
    let project = source_project("twice", TWICE).tests(
        "Iso",
        "#[Test]\n#[Isolated]\nfunction one(): void { \\thrice(1); assert_true(true); }\n\
         #[Test]\n#[Isolated]\nfunction two(): void { \\thrice(2); assert_true(true); }\n\
         #[Test]\nfunction three(): void { assert_true(true); }\n",
    );
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert!(
        run.of_type("test").is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["survived"], 2, "{}", run.stdout);
    // テストを実行した親 1 つと、#[Isolated] のテストのあるファイルの、テストを実行していない親 1 つ
    let loads = marks_named(&project, "bootstrap-").len();
    assert!(loads <= 2, "{loads}");
}

#[test]
fn a_test_and_an_isolated_test_of_one_file_both_pass_in_the_pass_record_run() {
    let project = source_project("twice", TWICE).tests(
        "Iso",
        "final class Box { public static int $value = 0; }\n\
         #[Test]\nfunction a_sets(): void { Box::$value = 5; assert_eq(4, \\twice(2)); }\n\
         #[Test]\n#[Isolated]\nfunction b_initial(): void { assert_eq(0, Box::$value); }\n",
    );
    let run = project.mutate(&["src/twice.php"]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["tests_failed"], 0, "{}", run.stdout);
}

#[test]
fn ptest_worker_of_an_isolated_child_is_that_of_the_parent_its_file_was_dealt_to() {
    let test = |name: &str| {
        format!(
            "#[Test]\nfunction a_plain(): void {{ file_put_contents(getenv('MARKS') . '/plain-{name}-' . getenv('PTEST_WORKER'), ''); assert_true(true); }}\n\
             #[Test]\n#[Isolated]\nfunction b_isolated(): void {{ file_put_contents(getenv('MARKS') . '/isolated-{name}-' . getenv('PTEST_WORKER'), ''); assert_true(true); }}\n"
        )
    };
    let project = marked_project()
        .tests("A", &test("A"))
        .tests("B", &test("B"));
    let run = project.mutate(&["--workers", "2"]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    for name in ["A", "B"] {
        let worker = |kind: &str| {
            marks_named(&project, &format!("{kind}-{name}-"))
                .iter()
                .map(|m| m.rsplit('-').next().expect("番号").to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(worker("plain").len(), 1);
        assert_eq!(worker("plain"), worker("isolated"), "{name}");
    }
}

#[test]
fn cases_from_is_called_once_per_test_function_in_the_parent_and_once_per_case_in_children() {
    // 3つの組は、どれも mutant の演算子を実行する(結果は検証しないので、mutant は survived)
    let project = child_project().tests(
        "Rows",
        "function rows(): array { file_put_contents(getenv('MARKS') . '/rows-' . getmypid() . '-' . uniqid(), ''); return ['a' => [1], 'b' => [2], 'c' => [3]]; }\n\
         #[Test]\n#[CasesFrom('rows')]\nfunction positive(int $n): void { \\flag(); assert_true($n > 0); }\n",
    );
    let run = project.mutate(&["--workers", "1"]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["survived"], 1, "{}", run.stdout);
    let parents: Vec<String> = marks_named(&project, "bootstrap-")
        .iter()
        .map(|name| name.trim_start_matches("bootstrap-").to_owned())
        .collect();
    let calls = marks_named(&project, "rows-");
    let (in_parents, in_children): (Vec<&String>, Vec<&String>) = calls.iter().partition(|call| {
        let pid = call.split('-').nth(1).expect("pid");
        parents.iter().any(|p| p == pid)
    });
    assert_eq!(in_parents.len(), 1, "{calls:?} / {parents:?}");
    assert_eq!(in_children.len(), 3, "{calls:?} / {parents:?}");
}

#[test]
fn ptest_worker_of_a_child_is_its_parents_and_differs_between_tests_running_at_once() {
    // 目印と待ち合わせは、mutant を有効にした子の中でだけ行う(mutant は survived)
    let project = child_project()
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/parent-' . getenv('PTEST_WORKER') . '-' . getmypid(), '');\n\
                 {CHILD_HELPERS}\
                 function parent_pid(): int {{ $stat = (string) file_get_contents('/proc/self/stat'); return (int) explode(' ', substr($stat, strrpos($stat, ')') + 2))[1]; }}\n\
                 function mark_worker(): void {{ file_put_contents(getenv('MARKS') . '/worker-' . getenv('PTEST_WORKER') . '-' . parent_pid(), ''); }}\n\
                 function meet(string $me, string $other): void {{\n\
                     if (\\flag() === 2) {{ return; }}\n\
                     \\mark_worker();\n\
                     file_put_contents(getenv('MARKS') . '/running-' . $me . '-' . getenv('PTEST_WORKER'), '');\n\
                     $until = microtime(true) + 10;\n\
                     while (glob(getenv('MARKS') . '/running-' . $other . '-*') === []) {{\n\
                         if (microtime(true) > $until) {{ \\Ptest\\fail(\"{{$other}} が同時に実行されなかった\"); }}\n\
                         usleep(1000);\n\
                     }}\n\
                 }}\n"
            ),
        )
        .tests(
            "A",
            "#[Test]\nfunction a(): void { \\meet('a', 'b'); assert_true(true); }\n",
        )
        .tests(
            "B",
            "#[Test]\nfunction b(): void { \\meet('b', 'a'); assert_true(true); }\n",
        );
    let run = project.mutate(&["--workers", "2"]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["survived"], 1, "{}{}", run.stdout, run.stderr);
    // 2件は互いを待つので、同時に実行中だった
    let running = marks_named(&project, "running-");
    assert_eq!(running.len(), 2, "{running:?}");
    let worker_of = |name: &str| name.rsplit('-').next().map(str::to_owned);
    assert_ne!(
        worker_of(&running[0]),
        worker_of(&running[1]),
        "{running:?}"
    );
    let parents: Vec<String> = marks_named(&project, "parent-")
        .iter()
        .map(|name| name.trim_start_matches("parent-").to_owned())
        .collect();
    for child in marks_named(&project, "worker-") {
        let rest = child.trim_start_matches("worker-");
        assert!(
            parents.iter().any(|parent| parent == rest),
            "子 {child} の PTEST_WORKER が親({parents:?})と違う"
        );
    }
}

#[test]
fn test_files_are_dealt_to_the_parents_in_path_order_one_by_one_in_turn() {
    let test = |name: &str, wait: &str| {
        format!(
            "#[Test]\nfunction runs(): void {{ {wait} file_put_contents(getenv('MARKS') . '/ran-{name}-' . getmypid() . '-' . getenv('PTEST_WORKER'), ''); assert_true(true); }}\n"
        )
    };
    // A が遅いので、手の空いた親が次のファイルを取る配り方なら、C は B の親に配られる
    let project = marked_project()
        .tests("A", &test("A", "usleep(500000);"))
        .tests("B", &test("B", ""))
        .tests("C", &test("C", ""));
    let run = project.mutate(&["--workers", "2"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let parent_of = |name: &str| -> String {
        let marks = marks_named(&project, &format!("ran-{name}-"));
        assert_eq!(marks.len(), 1, "{marks:?}");
        marks[0]
            .trim_start_matches(&format!("ran-{name}-"))
            .to_owned()
    };
    assert_eq!(parent_of("A"), parent_of("C"));
    assert_ne!(parent_of("A"), parent_of("B"));
}

#[test]
fn a_php_without_pcntl_and_posix_that_loads_only_the_extension_runs_mutate() {
    let script = {
        let dir = tempfile::tempdir().expect("作れる");
        let path = dir.path().join("php-n");
        fs::write(
            &path,
            "#!/bin/sh\nexec php -n -d \"extension=$PTEST_TEST_EXTENSION\" \"$@\"\n",
        )
        .expect("書ける");
        let mut permissions = fs::metadata(&path).expect("ある").permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        fs::set_permissions(&path, permissions).expect("変えられる");
        (dir, path)
    };
    let project = adding_project().file(
        "ptest.toml",
        &format!(
            "php = \"{}\"\nbootstrap = \"tests/bootstrap.php\"\n",
            script.1.display()
        ),
    );
    let run = project.mutate(&["--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.of_type("mutant");
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "killed");
}

#[test]
fn a_mutant_that_makes_the_child_die_is_killed_as_a_crash_without_running_parent_shutdown_functions()
 {
    let project = source_project(
        "deep",
        "<?php\nfunction depth($n) {\n    return $n <= 0 ? 0 : 1 + depth($n - 1);\n}\n",
    )
    .file("src/flag.php", FLAG)
    .file(
        "tests/bootstrap.php",
        &format!(
            "<?php\nrequire __DIR__ . '/../src/deep.php';\n{CHILD_HELPERS}\
             register_shutdown_function(function () {{ file_put_contents(getenv('MARKS') . '/shutdown-' . getmypid(), ''); }});\n"
        ),
    )
    // 上限は通過記録を取る実行の時間の 10倍 + 0.1 秒で、数ミリ秒のテストでは、メモリを使い切るまでの再帰
    // (約 0.1 秒)と変わらない。1回目(通過記録を取る実行)だけ 0.2 秒眠って、上限を約 2 秒にする
    .tests(
        "Deep",
        &format!(
            "#[Test]\nfunction depth3(): void {{ {MARK_IN_CHILD}\n\
             $first = getenv('MARKS') . '/first';\n\
             if (!file_exists($first)) {{ touch($first); usleep(200000); }}\n\
             assert_eq(3, \\depth(3)); }}\n"
        ),
    );
    let run = project.mutate(&["src/deep.php", "--verbose"]);
    let crashed = run
        .mutants()
        .into_iter()
        .filter(|m| m["killed_kind"] == "crash")
        .count();
    assert!(crashed >= 1, "{}", run.stdout);
    let children: Vec<String> = marks_named(&project, "child-")
        .iter()
        .map(|n| n.trim_start_matches("child-").to_owned())
        .collect();
    for name in marks_named(&project, "shutdown-") {
        let pid = name.trim_start_matches("shutdown-");
        assert!(!children.iter().any(|c| c == pid), "子で {name}");
    }
}

#[test]
fn the_bootstrap_is_loaded_as_many_times_as_there_are_parents_and_fewer_than_mutants_are_run() {
    let mut body = String::new();
    for n in 1..=6 {
        body.push_str(&format!(
            "#[Test]\nfunction t{n}(): void {{ {MARK_IN_CHILD} assert_eq(5, \\add(2, 3)); assert_eq(1, \\sub(3, 2)); assert_eq(6, \\mul(2, 3)); }}\n"
        ));
    }
    let project = source_project("arith", ARITH)
        .file("src/flag.php", FLAG)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid() . '-' . uniqid(), '');\nrequire __DIR__ . '/../src/arith.php';\n{CHILD_HELPERS}"
            ),
        )
        .tests("Runs", &body);
    let run = project.mutate(&["src/arith.php", "--workers", "1"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    // mutant 3件は、それぞれ子の最初のテストで killed になる
    let children = marks_named(&project, "child-").len();
    let bootstraps = marks_named(&project, "bootstrap-").len();
    assert_eq!(bootstraps, 1, "{bootstraps} / {children}");
    assert!(bootstraps < children, "{bootstraps} / {children}");
}

#[test]
fn a_mutant_is_not_enabled_in_a_php_the_test_starts_as_another_process() {
    let project = source_project("arith", ARITH).tests(
        "Proc",
        "#[Test]\nfunction in_another_process(): void {\n\
         $php = PHP_BINARY;\n\
         $ext = getenv('PTEST_TEST_EXTENSION');\n\
         $src = dirname(__DIR__) . '/src/arith.php';\n\
         $out = shell_exec(escapeshellarg($php) . ' -d extension=' . escapeshellarg($ext) . ' -r ' . escapeshellarg(\"require '$src'; echo add(2, 3);\"));\n\
         assert_eq('5', $out);\n\
         assert_eq(0, \\add(0, 0));\n}\n",
    );
    let run = project.mutate(&["src/arith.php", "--verbose"]);
    let add = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "add")
        .expect("add の mutant")
        .clone();
    // 別のプロセスで mutant が有効なら、add(2, 3) が -1 になって killed になる
    assert_eq!(add["status"], "survived", "{}{}", run.stdout, run.stderr);
}
