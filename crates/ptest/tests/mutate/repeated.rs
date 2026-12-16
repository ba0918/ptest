use super::*;

/// static の配列が空であることを検証してから、`call` の結果を足すテスト(結果は検証しない)。同じプロセスでの
/// 2回目の実行では失敗する。実行されるたびに、目印のファイル `runs` に1行足す。
fn filling_test(call: &str) -> String {
    format!(
        "final class Seen {{ public static array $items = []; }}\n\
         #[Test]\nfunction a_fills(): void {{ file_put_contents(getenv('MARKS') . '/runs', \"x\\n\", FILE_APPEND); assert_eq([], Seen::$items); Seen::$items[] = {call}; }}\n"
    )
}

#[test]
fn a_test_that_fails_when_run_again_in_the_same_process_is_reported_and_its_mutant_survives() {
    let project = source_project("twice", TWICE).tests("Fill", &filling_test("\\twice(2)"));
    assert_eq!(failed_in_run(&project), Vec::<String>::new());
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert!(run.failed_tests().is_empty(), "{}", run.stdout);
    let repeated = run.repeated();
    assert_eq!(repeated.len(), 1, "{}", run.stdout);
    assert_eq!(repeated[0]["id"], "T\\Fill\\a_fills");
    assert_eq!(
        repeated[0]["failures"][0]["kind"], "assertion",
        "{}",
        run.stdout
    );
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "survived", "{}", run.stdout);
    assert_eq!(twice["unexecuted"], true, "{}", run.stdout);
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        1,
        "{}",
        run.stdout
    );
    assert_eq!(run.summary()["tests_failed"], 0, "{}", run.stdout);
}

#[test]
fn a_test_found_to_fail_when_repeated_is_reported_once_and_not_run_for_later_mutants() {
    let project = source_project("twice", TWICE).tests("Fill", &filling_test("\\thrice(2)"));
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(run.repeated().len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        1,
        "{}",
        run.stdout
    );
    for function in ["twice", "thrice"] {
        let mutant = run.mutant_of(function);
        assert_eq!(mutant["status"], "survived", "{}", run.stdout);
        assert_eq!(mutant["unexecuted"], true, "{}", run.stdout);
    }
    // 通過記録を取る実行、最初の mutant の子、mutant なしでの実行の3回
    let runs = fs::read_to_string(project.marks().join("runs")).expect("読める");
    assert_eq!(runs.lines().count(), 3, "{}", run.stdout);
}

#[test]
fn a_test_after_one_that_fails_when_repeated_still_runs_and_kills_the_mutant() {
    let project = source_project("twice", TWICE).tests(
        "Fill",
        &(filling_test("\\twice(2)")
            + "#[Test]\nfunction b_checks(): void { assert_eq(4, \\twice(2)); }\n"),
    );
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "killed", "{}{}", run.stdout, run.stderr);
    assert_eq!(twice["killed_by"], "T\\Fill\\b_checks", "{}", run.stdout);
}

#[test]
fn a_test_that_does_not_reach_the_operator_in_the_child_is_shown_on_its_survived_mutant() {
    let project = source_project(
        "cached",
        "<?php\nfunction twice($n) {\n    return $n + $n;\n}\nfunction cached_twice($n) {\n    static $memo = [];\n    if (!isset($memo[$n])) {\n        $memo[$n] = twice($n);\n    }\n    return $memo[$n];\n}\nfunction same($n) {\n    return $n + 0;\n}\n",
    )
    .tests(
        "Cache",
        "#[Test]\nfunction caches(): void { \\same(1); assert_eq(8, \\cached_twice(4)); }\n",
    );
    let run = project.mutate(&["src/cached.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "survived", "{}", run.stdout);
    assert_eq!(
        twice["tests_not_reaching"],
        serde_json::json!(["T\\Cache\\caches"]),
        "{}",
        run.stdout
    );
    assert_eq!(twice["tests_not_reaching_total"], 1, "{}", run.stdout);
    let same = run.mutant_of("same");
    assert_eq!(same["status"], "survived", "{}", run.stdout);
    assert!(same.get("tests_not_reaching").is_none(), "{same}");
    assert!(same.get("tests_not_reaching_total").is_none(), "{same}");
}

#[test]
fn a_test_that_does_not_pass_the_line_of_a_mutant_is_run_only_in_the_pass_record_run() {
    let project = source_project("twice", TWICE).tests(
        "Two",
        "#[Test]\nfunction a_checks(): void { assert_eq(4, \\twice(2)); }\n\
         #[Test]\nfunction b_other(): void { file_put_contents(getenv('MARKS') . '/runs', \"x\\n\", FILE_APPEND); assert_true(true); }\n",
    );
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    assert_eq!(run.mutant_of("twice")["status"], "killed", "{}", run.stdout);
    let runs = fs::read_to_string(project.marks().join("runs")).expect("読める");
    assert_eq!(runs.lines().count(), 1, "{}", run.stdout);
}

#[test]
fn a_parent_recreated_in_the_pass_record_run_is_started_again_and_runs_the_tests_before_it() {
    // a_sets が静的プロパティに入れた値は、b_exits で作り直した親には無い。起動し直した親は a_sets を実行
    // するので、その子の c_checks には見える。d_once は2回目に実行されると(どのプロセスでも)exit() を呼ぶので、
    // 起動し直しの中で親を止め、2回目に失敗するテストになる
    let project = child_project()
        .file("src/twice.php", TWICE)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\nrequire __DIR__ . '/../src/twice.php';\n{CHILD_HELPERS}"
            ),
        )
        .tests(
            "Restart",
            "final class Box { public static int $value = 0; }\n\
             #[Test]\nfunction a_sets(): void { Box::$value = 7; assert_true(true); }\n\
             #[Test]\nfunction b_exits(): void { exit(3); }\n\
             #[Test]\nfunction c_checks(): void { if (\\in_child() && Box::$value === 7) { file_put_contents(getenv('MARKS') . '/saw-a', ''); } assert_eq(4, \\twice(2)); }\n\
             #[Test]\nfunction d_once(): void { $ran = getenv('MARKS') . '/d-ran'; if (file_exists($ran)) { exit(4); } touch($ran); assert_true(true); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Restart\\b_exits".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        marks_named(&project, "saw-"),
        vec!["saw-a".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    let repeated = run.repeated();
    assert_eq!(repeated.len(), 1, "{}", run.stdout);
    assert_eq!(repeated[0]["id"], "T\\Restart\\d_once");
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        1,
        "{}",
        run.stdout
    );
}

#[test]
fn a_running_child_of_another_parent_ends_after_its_current_test_once_the_mutant_is_killed() {
    // A のテストは、B の子が1件目を始めるのを待ってから印 stop-a を書き、mutant で失敗する。B の1件目は、子の
    // 中で印 stop-a ができるのを待ってから 1 秒眠る(その間に A で killed が決まる)。B の2件目は、子の中で実行
    // されたら印 stop-b を書く(どのテストも、通過記録を取る実行で mutant の演算子を実行する)
    let project = child_project()
        .tests(
            "A",
            "#[Test]\nfunction kills(): void {\n\
             $flag = \\flag();\n\
             if (\\in_child() && $flag !== 2) {\n\
                 $until = microtime(true) + 10;\n\
                 while (!file_exists(getenv('MARKS') . '/waiting-b') && microtime(true) < $until) { usleep(1000); }\n\
                 touch(getenv('MARKS') . '/stop-a');\n\
             }\n\
             assert_eq(2, $flag);\n}\n",
        )
        .tests(
            "B",
            "#[Test]\nfunction a_waits(): void {\n\
             $flag = \\flag();\n\
             // 通過記録を取る実行で 0.3 秒かかるので、子の中での上限は約 3 秒になる\n\
             if (!\\in_child()) { usleep(300000); }\n\
             if (\\in_child() && $flag !== 2) {\n\
                 touch(getenv('MARKS') . '/waiting-b');\n\
                 $until = microtime(true) + 10;\n\
                 while (!file_exists(getenv('MARKS') . '/stop-a') && microtime(true) < $until) { usleep(1000); }\n\
                 sleep(1);\n\
             }\n\
             assert_true(true);\n}\n\
             #[Test]\nfunction b_marks(): void { $flag = \\flag(); if (\\in_child() && $flag !== 2) { touch(getenv('MARKS') . '/stop-b'); } assert_true(true); }\n",
        );
    let run = project.mutate(&["--workers", "2", "--verbose"]);
    let flag = run.mutant_of("flag");
    assert_eq!(flag["status"], "killed", "{}{}", run.stdout, run.stderr);
    assert_eq!(flag["tests_total"], 3, "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "stop-"),
        vec!["stop-a".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_parent_that_ends_while_mutants_run_stops_the_run_without_starting_it_again() {
    // mutant を有効にした子の中でだけ、テストが自分の親を止める
    let project = child_project()
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\n{CHILD_HELPERS}\
                 function parent_pid(): int {{ $stat = (string) file_get_contents('/proc/self/stat'); return (int) explode(' ', substr($stat, strrpos($stat, ')') + 2))[1]; }}\n"
            ),
        )
        .tests(
            "Kill",
            "#[Test]\nfunction kills(): void { if (\\flag() !== 2) { exec('kill -9 ' . \\parent_pid()); usleep(200000); } assert_true(true); }\n",
        );
    let run = project.mutate(&["--workers", "1"]);
    run.assert_error("internal");
    assert_eq!(
        marks_named(&project, "bootstrap-").len(),
        1,
        "{}",
        run.stderr
    );
}

#[test]
fn a_mutant_whose_operator_no_test_runs_is_survived_and_unexecuted_and_not_no_tests() {
    let project = source_project("guard", GUARD).tests(
        "Guard",
        "#[Test]\nfunction small(): void { assert_false(\\guard(1, 1)); }\n",
    );
    let run = project.mutate(&["src/guard.php", "--verbose"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    let times = mutants
        .iter()
        .find(|m| m["original"] == "$y * 2")
        .expect("* の mutant");
    assert_eq!(times["status"], "survived", "{times}");
    assert_eq!(times["unexecuted"], true, "{times}");
    // `$x > 10` の `>` の mutant と、`$x > 10` の条件の mutant
    let compared: Vec<&&Value> = mutants
        .iter()
        .filter(|m| m["original"] == "$x > 10")
        .collect();
    assert_eq!(compared.len(), 4, "{}", run.stdout);
    for mutant in compared {
        assert_eq!(mutant["unexecuted"], false, "{mutant}");
    }
    let right: Vec<&&Value> = mutants
        .iter()
        .filter(|m| m["original"] == "$y * 2 > 100")
        .collect();
    assert_eq!(right.len(), 4, "{}", run.stdout);
    for mutant in right {
        assert_eq!(mutant["unexecuted"], true, "{mutant}");
    }
    assert!(
        mutants.iter().all(|m| m["status"] != "no_tests"),
        "{}",
        run.stdout
    );
}

#[test]
fn each_test_in_a_child_gets_its_own_time_limit() {
    // a_slow は通過記録を取る実行で約 0.5 秒(上限は約 5.1 秒)、b_quick は数ミリ秒(最後の実行し直しの上限は
    // 下限の 3 秒)。mutant を有効にすると b_quick だけが 3.5 秒かかる。上限をテストごとの上限の合計にすると、
    // b_quick は合計の中に収まってしまう
    let project = source_project("inc", "<?php\nfunction inc($n) {\n    return $n + 1;\n}\n").tests(
        "Limit",
        "#[Test]\nfunction a_slow(): void { usleep(500000); \\inc(1); assert_true(true); }\n\
         #[Test]\nfunction b_quick(): void { if (\\inc(1) !== 2) { usleep(3500000); } assert_true(true); }\n",
    );
    let run = project.mutate(&["src/inc.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "killed", "{}", run.stdout);
    assert_eq!(mutants[0]["killed_kind"], "timeout", "{}", run.stdout);
    assert_eq!(
        mutants[0]["killed_by"], "T\\Limit\\b_quick",
        "{}",
        run.stdout
    );
}
