use super::*;

/// 静的プロパティに値を入れて `touch` を呼ぶテストと、`touch` を呼んでから静的プロパティが初期値であることを
/// 検証するテスト(どちらも `touch` の結果は検証しない)。`tests` は、テストファイルの中身。
fn touching_project(tests: &str) -> Project {
    source_project(
        "touch",
        "<?php\nfunction touch_it($n) {\n    return $n + 1;\n}\n",
    )
    .tests(
        "Iso",
        &format!("final class Box {{ public static int $value = 0; }}\n{tests}"),
    )
}

#[test]
fn an_isolated_test_does_not_see_what_an_earlier_test_of_its_file_left_while_mutants_run() {
    let project = touching_project(
        "#[Test]\nfunction a_sets(): void { Box::$value = 5; \\touch_it(1); assert_true(true); }\n\
         #[Test]\n#[Isolated]\nfunction b_isolated(): void { \\touch_it(1); assert_eq(0, Box::$value); }\n",
    );
    let run = project.mutate(&["src/touch.php", "--verbose"]);
    // #[Isolated] のテストは、通過記録を取る実行で成功して mutant のテストになり、mutant の実行でも、
    // mutant なしでの実行でも、前のテストが入れた値を読まない
    assert!(
        run.of_type("test").is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["tests_failed"], 0, "{}", run.stdout);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "survived", "{}", run.stdout);
    assert_eq!(mutants[0]["unexecuted"], false, "{}", run.stdout);
}

#[test]
fn a_test_after_an_isolated_one_does_not_see_what_the_isolated_test_left() {
    let project = touching_project(
        "#[Test]\n#[Isolated]\nfunction a_isolated_sets(): void { Box::$value = 5; \\touch_it(1); assert_true(true); }\n\
         #[Test]\nfunction b_after(): void { \\touch_it(1); assert_eq(0, Box::$value); }\n",
    );
    let run = project.mutate(&["src/touch.php", "--verbose"]);
    assert!(
        run.of_type("test").is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["tests_failed"], 0, "{}", run.stdout);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "survived", "{}", run.stdout);
}

#[test]
fn the_tests_after_one_whose_boundary_asks_for_a_new_worker_still_run_with_the_mutant() {
    // a_breaks は、準備ファイルが置いたエラーハンドラを含めて全て外す。結果は成功のまま、テストの境界が
    // ワーカーの作り直しを求める
    let project = source_project("inc", "<?php\nfunction inc($n) {\n    return $n + 1;\n}\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/inc.php';\nset_error_handler(static fn (): bool => false);\n",
        )
        .tests(
            "Break",
            "#[Test]\nfunction a_breaks(): void { \\inc(1); while (get_error_handler() !== null) { restore_error_handler(); } assert_true(true); }\n\
             #[Test]\nfunction b_checks(): void { assert_eq(2, \\inc(1)); }\n",
        );
    let run = project.mutate(&["src/inc.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "killed", "{}", run.stdout);
    assert_eq!(
        mutants[0]["killed_by"], "T\\Break\\b_checks",
        "{}",
        run.stdout
    );
}

#[test]
fn an_isolated_test_that_ends_its_child_does_not_start_the_parent_of_its_file_again() {
    // b_exits は、テストを実行していない親の子で exit() を呼ぶ。止まったのはその子で、ファイルを配られた親は
    // 止まっていないので、起動し直さない(準備ファイルを読み込むのは、その2つの親だけ)
    let project = source_project("twice", TWICE).tests(
        "Iso",
        "#[Test]\nfunction a_checks(): void { assert_eq(4, \\twice(2)); }\n\
         #[Test]\n#[Isolated]\nfunction b_exits(): void { exit(3); }\n",
    );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Iso\\b_exits".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.mutant_of("twice")["status"], "killed", "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "bootstrap-").len(),
        2,
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn the_cases_after_one_of_an_isolated_test_whose_boundary_asks_for_a_new_worker_still_run() {
    // 組 a は、準備ファイルが置いたエラーハンドラを含めて全て外す。結果は成功のまま、テストの境界がワーカーの
    // 作り直しを求める。組 b は失敗する
    let project = source_project("inc", "<?php\nfunction inc($n) {\n    return $n + 1;\n}\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/inc.php';\nset_error_handler(static fn (): bool => false);\n",
        )
        .tests(
            "Break",
            "#[Test]\n#[Isolated]\n#[Cases(['a' => [true], 'b' => [false]])]\nfunction each(bool $breaks): void { \\inc(1); if ($breaks) { while (get_error_handler() !== null) { restore_error_handler(); } } assert_true($breaks); }\n",
        );
    let failed = vec!["T\\Break\\each[b]".to_owned()];
    assert_eq!(failed_in_run(&project), failed);
    let run = project.mutate(&["src/inc.php", "--verbose"]);
    assert_eq!(run.failed_tests(), failed, "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_parent_without_tests_run_that_has_a_connection_is_started_again_after_an_isolated_child_ends_in_the_pass_record_run()
 {
    // 準備ファイルが接続を開いて残す。組 a は、テストを実行していない親の子で exit() を呼ぶので、その親は
    // 起動し直され、組 b はその新しい親の子で実行される。準備ファイルを読み込むのは、ファイルを配られた親と、
    // テストを実行していない親の2回(起動し直しの分で 3回)
    let server = Server::new();
    let project = crashing_project(&server, true, "").tests(
        "Crash",
        "#[Test]\n#[Isolated]\n#[Cases(['a' => [true], 'b' => [false]])]\nfunction each(bool $exits): void { if ($exits) { exit(3); } assert_eq(2, \\step(1)); }\n",
    );
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Crash\\each[a]".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.mutant_of("step")["status"], "killed", "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "bootstrap-").len(),
        3,
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn the_cases_from_function_and_each_case_of_an_isolated_test_get_their_own_limit_in_the_pass_record_run()
 {
    // 組を返す関数と組の本体は、それぞれ 0.7 秒かかる。どちらも上限(1 秒)の中だが、合わせると超える
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Rows",
            "function rows(): array { usleep(700000); return ['a' => [1]]; }\n\
             #[Test]\n#[Isolated]\n#[CasesFrom('rows')]\nfunction slow(int $n): void { usleep(700000); assert_eq(1, $n); }\n",
        );
    assert_eq!(failed_in_run(&project), Vec::<String>::new());
    let run = project.mutate(&[]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn condition_mutants_that_only_an_isolated_test_kills_are_killed_by_it() {
    let project = source_project(
        "both",
        "<?php\nfunction both($a, $b) {\n    return $a && $b;\n}\n",
    )
    .tests(
        "Both",
        "#[Test]\nfunction a_weak(): void { \\both(true, true); assert_true(true); }\n\
         #[Test]\n#[Isolated]\nfunction b_pairs(): void { assert_true(\\both(true, true)); assert_false(\\both(false, true)); assert_false(\\both(true, false)); }\n",
    );
    let run = project.mutate(&["src/both.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 4, "{}", run.stdout);
    for mutant in mutants {
        assert_eq!(mutant["status"], "killed", "{mutant}");
        assert_eq!(mutant["killed_by"], "T\\Both\\b_pairs", "{mutant}");
    }
}
