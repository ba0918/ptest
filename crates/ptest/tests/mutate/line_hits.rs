use super::*;

/// テストファイル A が、読み込みの間に `prepare()` を呼んでから `ending` で終わり、B は読み込める
/// プロジェクトで、`prepare()` の mutant が `load_only` になり、A のテストが読み込みの失敗として出て、
/// 終了コードが 1 になることを確かめる。`config` は ptest.toml に足す行。
fn assert_load_only_after_the_load_ends_with(ending: &str, config: &str) {
    let project = marked_project()
        .file(
            "ptest.toml",
            &format!("bootstrap = \"tests/bootstrap.php\"\n{config}"),
        )
        .file(
            "src/setup.php",
            "<?php\nfunction configure($n) {\n    return $n * 2;\n}\nfunction prepare($n) {\n    return $n + 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/setup.php';\n$GLOBALS['configured'] = configure(2);\n",
        )
        .file("lib/again.php", "<?php\nfunction prepare($n) {\n    return $n;\n}\n")
        .tests(
            "A",
            &format!("\\prepare(1);\n{ending}\n#[Test]\nfunction a(): void {{ assert_true(true); }}\n"),
        )
        .tests("B", "#[Test]\nfunction b(): void { assert_true(true); }\n");
    let run = project.mutate(&["src/setup.php", "--workers", "1"]);
    assert_eq!(
        run.mutant_of("prepare")["status"],
        "load_only",
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\A\\a".to_owned()]);
    assert_eq!(run.of_type("test")[0]["failures"][0]["kind"], "load");
}

#[test]
fn a_mutant_of_a_function_only_the_bootstrap_calls_is_load_only_and_keeps_the_exit_code() {
    let project = marked_project()
        .file(
            "src/setup.php",
            "<?php\nfunction configure($n) {\n    return $n * 2;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/setup.php';\n$GLOBALS['configured'] = configure(2);\n",
        )
        .tests("Any", "#[Test]\nfunction any(): void { assert_true(true); }\n");
    let run = project.mutate(&["src/setup.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.of_type("mutant");
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "load_only");
    assert_eq!(run.summary()["load_only"], 1);
}

#[test]
fn lines_run_while_loading_count_for_load_only_even_when_the_test_file_fails_to_load() {
    // 準備ファイルが呼ぶ関数と、読み込みに失敗するテストファイルが失敗の前に呼ぶ関数。後者は、別のテスト
    // ファイルが読み込めても、その読み込みの間には通らない
    let project = marked_project()
        .file(
            "src/setup.php",
            "<?php\nfunction configure($n) {\n    return $n * 2;\n}\nfunction prepare($n) {\n    return $n + 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/setup.php';\n$GLOBALS['configured'] = configure(2);\n",
        )
        .tests(
            "A",
            "\\prepare(1);\nthrow new \\RuntimeException('broken');\n#[Test]\nfunction a(): void { assert_true(true); }\n",
        );
    let run = project.mutate(&["src/setup.php", "--workers", "1"]);
    for function in ["configure", "prepare"] {
        assert_eq!(
            run.mutant_of(function)["status"],
            "load_only",
            "{}{}",
            run.stdout,
            run.stderr
        );
    }
    let run = project
        .tests("B", "#[Test]\nfunction b(): void { assert_true(true); }\n")
        .mutate(&["src/setup.php", "--workers", "1"]);
    assert_eq!(
        run.mutant_of("prepare")["status"],
        "load_only",
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_lost_record_after_a_worker_exit_does_not_count_as_no_tests() {
    let project = child_project().tests(
        "A",
        "\\flag(); unlink(ini_get('ptest.hits_file')); exit(3);\n#[Test] function a(): void { assert_true(true); }\n",
    );
    project.mutate(&["--workers", "1"]).assert_error("internal");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_the_load_ends_with_exit() {
    assert_load_only_after_the_load_ends_with("exit(3);", "");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_the_load_exhausts_the_memory_limit() {
    assert_load_only_after_the_load_ends_with("str_repeat('x', 4 * 1024 * 1024 * 1024);", "");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_the_load_redeclares_a_function() {
    assert_load_only_after_the_load_ends_with("require __DIR__ . '/../lib/again.php';", "");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_the_load_exceeds_the_timeout() {
    assert_load_only_after_the_load_ends_with(BUSY, "timeout = 1\n");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_the_worker_crashes_while_loading() {
    // php の終了処理を通らずに終わる(SIGSEGV と同じく、shutdown 関数もデストラクタも動かない)。ptest の拡張の
    // _exit() で終わらせるのは、コアダンプを作らず、ptest mutate が頼らない posix 拡張を使わないため
    assert_load_only_after_the_load_ends_with("\\Ptest\\Internal\\exit_now(1);", "");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_only_the_load_for_isolated_tests_ends() {
    // テストファイルは、読み込みの間にロックを取る。`#[Isolated]` のテストのために別のプロセスがこのファイルを
    // 読み込むときは、先に読み込んだワーカーがロックを持っているので取れず、`prepare()` を呼んで終わる
    let project = marked_project()
        .file(
            "src/setup.php",
            "<?php\nfunction prepare($n) {\n    return $n + 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/setup.php';\n",
        )
        .tests(
            "B",
            "$GLOBALS['lock'] = fopen(getenv('MARKS') . '/lock', 'c');\nif (!flock($GLOBALS['lock'], LOCK_EX | LOCK_NB)) {\n    \\prepare(1);\n    exit(3);\n}\n#[Test]\nfunction b(): void { assert_true(true); }\n#[Test]\n#[Isolated]\nfunction alone(): void { assert_true(true); }\n",
        );
    let run = project.mutate(&["src/setup.php", "--workers", "1"]);
    assert_eq!(
        run.mutant_of("prepare")["status"],
        "load_only",
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\B\\alone".to_owned()]);
}

#[test]
fn a_test_that_backs_up_every_static_property_passes_as_in_ptest_run() {
    // 静的プロパティを退避して戻すテストやライブラリと同じく、宣言された全てのクラスの静的プロパティを
    // 写し取り、`sources` のコードを通ってから手放す
    let project = marked_project()
        .file(
            "src/setup.php",
            "<?php\nfunction prepare($n) {\n    return $n + 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/setup.php';\n",
        )
        .tests(
            "A",
            "#[Test]\nfunction a(): void {\n    $backup = [];\n    foreach (get_declared_classes() as $class) {\n        $backup[$class] = (new \\ReflectionClass($class))->getStaticProperties();\n    }\n    assert_eq(2, \\prepare(1));\n    unset($backup);\n    assert_eq(3, \\prepare(2));\n}\n",
        );
    let run = project.command(&["run", "--format", "jsonl"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let run = project.mutate(&["src/setup.php", "--workers", "1"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["killed"], 1, "{}", run.stdout);
}

#[test]
fn a_mutant_whose_line_only_failed_tests_pass_is_excluded_tests_even_if_also_run_while_loading() {
    let project = marked_project()
        .file(
            "src/twice.php",
            "<?php\nfunction twice($n) {\n    return $n * 2;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/twice.php';\n$GLOBALS['t'] = twice(1);\n",
        )
        .tests(
            "Fails",
            "#[Test]\nfunction fails(): void { assert_eq(5, \\twice(2)); }\n",
        );
    let run = project.mutate(&["src/twice.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let mutants = run.of_type("mutant");
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "excluded_tests");
    assert_eq!(mutants[0]["tests"][0], "T\\Fails\\fails");
}

#[test]
fn mutants_on_lines_no_test_passes_are_no_tests_and_keep_the_exit_code_zero() {
    let project = marked_project().tests(
        "Any",
        "#[Test]\nfunction any(): void { assert_true(true); }\n",
    );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.of_type("mutant");
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "no_tests");
    assert_eq!(run.summary()["no_tests"], 1);
}

#[test]
fn a_line_run_only_by_a_forked_child_of_a_test_is_not_recorded_for_the_test() {
    // テストが自分で fork した子の中で通った行は、そのテストの通過の記録に入らない。子が記録を親と共有すると、
    // `helper()` の mutant はこのテストに割り当てられ、テストが何も確かめないので survived になる
    let project = source_project(
        "helper",
        "<?php\nfunction helper($n) {\n    return $n + 1;\n}\n",
    )
    .tests(
        "Forks",
        "#[Test]\nfunction forks(): void {\n    $pid = \\Ptest\\Internal\\fork();\n    if ($pid === 0) {\n        \\helper(1);\n        \\Ptest\\Internal\\exit_now(0);\n    }\n    \\Ptest\\Internal\\wait($pid);\n    assert_true(true);\n}\n",
    );
    let run = project.mutate(&["src/helper.php", "--workers", "1"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "no_tests", "{}", run.stdout);
}

#[test]
fn a_mutant_on_a_line_run_while_loading_and_by_tests_is_run_and_marked() {
    let project = source_project(
        "twice",
        "<?php\nfunction twice($n) {\n    return $n * 2;\n}\n",
    )
    .file(
        "tests/bootstrap.php",
        "<?php\nrequire __DIR__ . '/../src/twice.php';\n$GLOBALS['t'] = twice(1);\n",
    )
    .tests(
        "Twice",
        "#[Test]\nfunction twice_of_three(): void { assert_eq(6, \\twice(3)); }\n",
    );
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "killed");
    assert_eq!(mutants[0]["also_in_load"], true);
}
