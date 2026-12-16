use super::*;

/// 関数 `name` を、通過記録を置く文 `statements` 個で書いたファイルの内容。
fn function_of_statements(name: &str, statements: usize) -> String {
    let body: String = (0..statements)
        .map(|i| format!("    $x = {i};\n"))
        .collect();
    format!("<?php\nfunction {name}(): void\n{{\n{body}}}\n")
}

/// 自分自身を指し、デストラクタで `destructed()` を呼んでから `$then` を実行するクラス `Loop`。
fn destructed_loop(then: &str) -> String {
    format!(
        "require_once __DIR__ . '/../src/destructed.php';\n\
         final class Loop {{ public ?Loop $self = null; public function __construct() {{ $this->self = $this; }} public function __destruct() {{ \\destructed(); {then} }} }}\n"
    )
}

#[test]
fn lines_of_a_test_are_sent_whole_for_none_one_piece_and_several_pieces() {
    // ワーカーは通過記録を 64 KiB(16384 行分)ずつ送る
    let project = Project::new()
        .file("src/p1.php", &function_of_statements("p1", 16384))
        .file("src/p2.php", &function_of_statements("p2", 16384))
        .file("src/p3.php", &function_of_statements("p3", 100))
        .tests(
            "A",
            "require_once __DIR__ . '/../src/p1.php';\n\
             require_once __DIR__ . '/../src/p2.php';\n\
             require_once __DIR__ . '/../src/p3.php';\n\
             #[Test] function a_none(): void { assert_true(true); }\n\
             #[Test] function b_one_piece(): void { \\p1(); assert_true(true); }\n\
             #[Test] function c_two_pieces(): void { \\p1(); \\p2(); assert_true(true); }\n\
             #[Test] function d_two_pieces_and_more(): void { \\p1(); \\p2(); \\p3(); assert_true(true); }\n\
             #[Test] function e_after(): void { \\p3(); assert_true(true); }\n",
        );

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    run.assert_passed(5);
    let count = |id: &str| run.covered(id).len();
    assert_eq!(count("T\\A\\a_none"), 0);
    assert_eq!(count("T\\A\\b_one_piece"), 16384);
    assert_eq!(count("T\\A\\c_two_pieces"), 2 * 16384);
    assert_eq!(count("T\\A\\d_two_pieces_and_more"), 2 * 16384 + 100);
    assert_eq!(count("T\\A\\e_after"), 100);
}

#[test]
fn source_code_that_a_signal_handler_runs_while_the_lines_are_sent_does_not_break_the_reply() {
    // シグナルのハンドラは、通過記録を送る処理(Hits::send)の途中で呼ばれたときだけ、まだ通っていない行を通る。
    // テストが fork した子が、2 秒の間シグナルを送り続ける
    let mut project = Project::new().file("ptest.toml", "timeout = 20\n");
    for f in 0..12 {
        project = project.file(
            &format!("src/s{f}.php"),
            &function_of_statements(&format!("s{f}"), 5000),
        );
    }
    let loads: String = (0..12)
        .map(|f| format!("require_once __DIR__ . '/../src/s{f}.php';\n"))
        .collect();
    let calls: String = (0..11).map(|f| format!("\\s{f}(); ")).collect();
    let project = project.tests(
        "A",
        &format!(
            "{loads}\
             #[Test] function a_signalled(): void {{\n\
             pcntl_async_signals(true);\n\
             pcntl_signal(SIGUSR1, function () {{ foreach (debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS) as $f) {{ if (($f['function'] ?? '') === 'send' && str_ends_with($f['class'] ?? '', 'Hits')) {{ \\s11(); return; }} }} }});\n\
             $parent = getmypid();\n\
             if (pcntl_fork() === 0) {{ $end = hrtime(true) + 2_000_000_000; while (hrtime(true) < $end) {{ posix_kill($parent, SIGUSR1); usleep(200); }} posix_kill(getmypid(), SIGKILL); }}\n\
             {calls}\n\
             assert_true(true);\n\
             }}\n\
             #[Test] function b_waits(): void {{ $end = hrtime(true) + 2_500_000_000; while (hrtime(true) < $end) {{ }} pcntl_signal(SIGUSR1, SIG_DFL); assert_true(true); }}\n\
             #[Test] function c_after(): void {{ \\s0(); assert_true(true); }}\n"
        ),
    );

    let started = Instant::now();
    let plain = project.run(&["--workers", "1"], &[]);
    let covered = project.run(&["--coverage", "--workers", "1"], &[]);

    plain.assert_passed(3);
    assert_eq!(
        plain.results(),
        covered.results(),
        "{}{}",
        covered.stdout,
        covered.stderr
    );
    assert!(
        !covered.stderr.contains("restarted PHP worker"),
        "{}",
        covered.stderr
    );
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(covered.covered("T\\A\\c_after").len(), 5000);
}

#[test]
fn roots_of_the_garbage_collector_in_the_first_tests_of_a_file_are_the_same_with_and_without_coverage()
 {
    let project = Project::new()
        .file(
            "src/add.php",
            "<?php\nnamespace App;\nfunction add(int $a, int $b): int\n{\n    $c = $a + $b;\n    return $c;\n}\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/add.php';\n\
             #[Test] function t1(): void { \\App\\add(1, 2); fail('roots: ' . gc_status()['roots']); }\n\
             #[Test] function t2(): void { \\App\\add(1, 2); fail('roots: ' . gc_status()['roots']); }\n\
             #[Test] function t3(): void { \\App\\add(1, 2); fail('roots: ' . gc_status()['roots']); }\n",
        )
        .tests(
            "B",
            "#[Test] function t1(): void { fail('roots: ' . gc_status()['roots']); }\n",
        );

    let plain = project.run(&["--workers", "1"], &[]);
    let covered = project.run(&["--coverage", "--workers", "1"], &[]);

    let message = |run: &Run, id: &str| run.failures()[id]["failures"][0]["message"].clone();
    for id in ["T\\A\\t1", "T\\A\\t2", "T\\A\\t3", "T\\B\\t1"] {
        assert_eq!(message(&plain, id), message(&covered, id), "{id}");
    }
}

#[test]
fn lines_of_a_destructor_that_php_collects_inside_a_later_test_go_to_that_test() {
    // `next` は PHP の自動の回収が動く数の循環参照を作る。回収を省いた `leaves` のデストラクタは、その中で動く
    let project = Project::new()
        .file("src/destructed.php", DESTRUCTED)
        .tests(
            "A",
            &format!(
                "{}\
                 #[Test] function warm(): void {{ assert_true(true); }}\n\
                 #[Test] function leaves(): void {{ new Loop(); assert_true(true); }}\n\
                 #[Test] function next(): void {{ for ($i = 0; $i < 30000; $i++) {{ $o = new \\stdClass(); $o->self = $o; }} assert_true(true); }}\n\
                 #[Test] function last(): void {{ assert_true(true); }}\n",
                destructed_loop("")
            ),
        );

    let run = project.run(
        &["--coverage", "--workers", "1"],
        &[("PTEST_COLLECT_LIMITS", "0:0:1")],
    );

    run.assert_passed(4);
    assert_eq!(run.summary()["collections_skipped"], true, "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\last", &[]),
            ("T\\A\\leaves", &[]),
            ("T\\A\\next", &[("src/destructed.php", 4)]),
            ("T\\A\\warm", &[]),
        ])
    );
}

#[test]
fn lines_of_a_destructor_collected_in_a_cases_from_function_are_in_no_test() {
    let project = Project::new()
        .file("src/destructed.php", DESTRUCTED)
        .file("src/lines.php", LINES)
        .tests(
            "A",
            &format!(
                "{}require __DIR__ . '/../src/lines.php';\n\
                 #[Test] function warm(): void {{ assert_true(true); }}\n\
                 #[Test] function leaves(): void {{ new Loop(); assert_true(true); }}\n\
                 function rows(): array {{ gc_collect_cycles(); return ['x' => [1]]; }}\n\
                 #[Test, CasesFrom('rows')] function each(int $n): void {{ assert_eq($n, \\one()); }}\n",
                destructed_loop("")
            ),
        );

    let run = project.run(
        &["--coverage", "--workers", "1"],
        &[("PTEST_COLLECT_LIMITS", "0:0:1")],
    );

    run.assert_passed(3);
    assert_eq!(run.summary()["collections_skipped"], true, "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\each[x]", &[("src/lines.php", 4)]),
            ("T\\A\\leaves", &[]),
            ("T\\A\\warm", &[]),
        ])
    );
    assert_eq!(coverage_of(&run)["lines_covered"], 1, "{}", run.stdout);
}

#[test]
fn coverage_of_a_test_whose_carried_over_collection_exceeds_the_time_limit_is_deleted() {
    let project = Project::new()
        .file("ptest.toml", "timeout = 1\n")
        .file("src/destructed.php", DESTRUCTED)
        .file("src/lines.php", LINES)
        .tests(
            "A",
            &format!(
                "{}require __DIR__ . '/../src/lines.php';\n\
                 #[Test] function warm(): void {{ assert_true(true); }}\n\
                 #[Test] function leaves(): void {{ new Loop(); assert_true(true); }}\n\
                 #[Test] function last(): void {{ assert_eq(1, \\one()); }}\n",
                destructed_loop(&format!("while ({FLAG}) {{}}"))
            ),
        );
    let skip = [("PTEST_COLLECT_LIMITS", "0:0:1")];
    project
        .run(&["--coverage", "--workers", "1"], &skip)
        .assert_passed(3);
    assert_eq!(
        project.saved()["T\\A\\last"],
        vec![place("src/destructed.php", 4), place("src/lines.php", 4)]
    );
    project.raise_flag();

    let run = project.run(&["--coverage", "--workers", "1"], &skip);

    assert_eq!(
        run.failures()["T\\A\\last"]["failures"][0]["kind"],
        "timeout",
        "{}",
        run.stdout
    );
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\leaves", &[]), ("T\\A\\warm", &[])])
    );
}

#[test]
fn covered_lines_of_a_run_without_destructors_are_the_same_for_one_worker_and_several() {
    // `f*` の行は、テストファイルごとに重なる。`g*` の行は、1つのテストだけが通る。どのファイルも、他の
    // ワーカーが起動するまで1つのワーカーを占める
    let source: String = (0..4)
        .map(|i| statements(&format!("f{i}"), 2) + &statements(&format!("g{i}"), 2))
        .collect();
    let mut project = Project::new().file(
        "src/calc.php",
        &format!("<?php\n{source}{}", statements("unused", 2)),
    );
    for file in 0..4 {
        project = project.tests(
            &format!("F{file}"),
            &format!(
                "require_once __DIR__ . '/../src/calc.php';\n\
                 #[Test] function first(): void {{ \\f{file}(); \\g{file}(); usleep(200000); assert_true(true); }}\n\
                 #[Test] function second(): void {{ \\f{}(); assert_true(true); }}\n",
                (file + 1) % 4
            ),
        );
    }

    let one = project.run(&["--coverage", "--workers", "1"], &[]);
    let one_saved = project.saved();
    let several = project.run(&["--coverage", "--workers", "4"], &[]);

    one.assert_passed(8);
    several.assert_passed(8);
    let workers: std::collections::BTreeSet<String> = several
        .lines
        .iter()
        .filter(|l| l["type"] == "test")
        .map(|l| l["worker"].to_string())
        .collect();
    assert!(workers.len() > 1, "{}", several.stdout);
    assert_eq!(coverage_of(&several), coverage_of(&one));
    assert_eq!(
        coverage_of(&one),
        &serde_json::json!({"lines_total": 18, "lines_covered": 16, "percent": 88.9, "branches_total": 0, "branches_covered": 0, "branches_percent": null})
    );
    assert_eq!(several.covered, one_saved);
}

#[test]
fn statement_suspended_in_one_test_and_resumed_in_the_next_is_recorded_only_for_the_test_that_started_it()
 {
    let project = Project::new()
        .file("src/suspends.php", SUSPENDS)
        .tests(
            "Generator",
            "require_once __DIR__ . '/../src/suspends.php';\n\
             final class Held { public static ?\\Generator $g = null; }\n\
             #[Test] function a_starts(): void { Held::$g = \\paused(); assert_eq(1, Held::$g->current()); }\n\
             #[Test] function b_resumes(): void { Held::$g->send(2); assert_eq(2, Held::$g->getReturn()); }\n",
        )
        .tests(
            "Fiber",
            "require_once __DIR__ . '/../src/suspends.php';\n\
             final class Held { public static ?\\Fiber $f = null; }\n\
             #[Test] function a_starts(): void { Held::$f = new \\Fiber('fibered'); assert_eq(1, Held::$f->start()); }\n\
             #[Test] function b_resumes(): void { Held::$f->resume(2); assert_eq(2, Held::$f->getReturn()); }\n",
        );

    project.coverage().assert_passed(4);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\Fiber\\a_starts", &[("src/suspends.php", 9)]),
            ("T\\Fiber\\b_resumes", &[("src/suspends.php", 10)]),
            ("T\\Generator\\a_starts", &[("src/suspends.php", 4)]),
            ("T\\Generator\\b_resumes", &[("src/suspends.php", 5)]),
        ])
    );
}
