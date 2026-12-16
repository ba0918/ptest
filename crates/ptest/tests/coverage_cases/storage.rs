use super::*;

/// `tests/A.php` に、`first` と、`flag` があれば異常終了する `second` を書く。
fn renamed_project() -> Project {
    Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test] function first(): void {{ assert_eq(1, \\one()); }}\n\
             #[Test] function second(): void {{ \\two(); if ({FLAG}) {{ exit(1); }} assert_true(true); }}\n"
        ),
    )
}

#[test]
fn files_and_lines_that_each_test_passed_are_saved_per_test() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n\
         #[Test] function first(): void { assert_eq(1, \\one()); }\n\
         #[Test] function second(): void { assert_eq(2, \\two()); }\n",
    );

    project.coverage().assert_passed(2);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\first", &[("src/lines.php", 4)]),
            ("T\\A\\second", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn run_of_one_test_by_filter_keeps_the_saved_coverage_of_the_others() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test] function first(): void {{ assert_eq(1, \\one()); }}\n\
             #[Test] function second(): void {{ assert_true({FLAG} ? \\two() === 2 : \\one() === 1); }}\n"
        ),
    );
    project.coverage().assert_passed(2);
    project.raise_flag();

    project
        .run(&["--coverage", "--filter", "second"], &[])
        .assert_passed(1);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\first", &[("src/lines.php", 4)]),
            ("T\\A\\second", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn coverage_of_a_test_that_now_fails_replaces_the_previous_one() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test] function flips(): void {{ if ({FLAG}) {{ \\two(); fail('壊れた'); }} assert_eq(1, \\one()); }}\n"
        ),
    );
    project.coverage().assert_passed(1);
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(run.code, Some(1), "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\flips", &[("src/lines.php", 8)])])
    );
}

#[test]
fn coverage_of_a_test_that_crashes_times_out_or_fails_to_load_is_deleted() {
    let project = Project::new()
        .file("ptest.toml", "timeout = 1\n")
        .file("src/lines.php", LINES)
        .tests(
            "Crash",
            &format!(
                "require_once __DIR__ . '/../src/lines.php';\n\
                 #[Test] function dies(): void {{ \\one(); if ({FLAG}) {{ exit(1); }} assert_true(true); }}\n\
                 #[Test] function stays(): void {{ assert_eq(2, \\two()); }}\n"
            ),
        )
        .tests(
            "Timeout",
            &format!(
                "require_once __DIR__ . '/../src/lines.php';\n\
                 #[Test] function loops(): void {{ \\one(); while ({FLAG}) {{}} assert_true(true); }}\n\
                 #[Test] function stays(): void {{ assert_eq(2, \\two()); }}\n"
            ),
        )
        .tests(
            "Load",
            // ワーカーの読み込みは通り、2回目の読み込み(#[Isolated] のテストのプロセス)だけが失敗する
            &format!(
                "require_once __DIR__ . '/../src/lines.php';\n\
                 if ({FLAG}) {{ $loads = dirname(__DIR__) . '/loads'; if (is_file($loads)) {{ throw new \\RuntimeException('読み込めない'); }} touch($loads); }}\n\
                 #[Test] function loaded(): void {{ assert_eq(1, \\one()); }}\n\
                 #[Test, Isolated] function isolated(): void {{ assert_eq(2, \\two()); }}\n"
            ),
        );
    project.coverage().assert_passed(6);
    assert_eq!(project.saved().len(), 6, "{:?}", project.saved());
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(run.summary()["failed"], 3, "{}", run.stdout);
    assert_eq!(
        run.failures()["T\\Load\\isolated"]["failures"][0]["kind"],
        "load",
        "{}",
        run.stdout
    );
    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\Crash\\stays", &[("src/lines.php", 8)]),
            ("T\\Load\\loaded", &[("src/lines.php", 4)]),
            ("T\\Timeout\\stays", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn skipped_and_not_run_tests_keep_their_coverage_and_a_test_run_before_fail_fast_stopped_is_saved()
{
    let file = |skip: &str, fails: &str| {
        format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test] function a_first(): void {{ {fails} }}\n\
             #[Test] function b_second(): void {{ assert_eq(1, \\one()); }}\n\
             #[Test{skip}] function c_skipped(): void {{ assert_eq(2, \\two()); }}\n"
        )
    };
    let project = Project::new()
        .file("src/lines.php", LINES)
        .tests("A", &file("", "assert_eq(1, \\one());"));
    project.coverage().assert_passed(3);
    fs::write(
        project.root().join("tests/A.php"),
        format!(
            "{}{}",
            HEADER.replace("namespace T;", "namespace T\\A;"),
            file(", Skip('後で')", "\\two(); fail('止める');")
        ),
    )
    .expect("書ける");

    let run = project.run(&["--coverage", "--fail-fast", "--workers", "1"], &[]);

    assert_eq!(run.summary()["failed"], 1, "{}", run.stdout);
    assert_eq!(run.summary()["not_run"], 2, "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\a_first", &[("src/lines.php", 8)]),
            ("T\\A\\b_second", &[("src/lines.php", 4)]),
            ("T\\A\\c_skipped", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn coverage_of_each_case_is_saved_under_its_key() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n\
         #[Test, Cases(['x' => [1], 'y' => [2]])] function each(int $n): void { assert_true($n === 1 ? \\one() === 1 : \\two() === 2); }\n",
    );

    project.coverage().assert_passed(2);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\each[x]", &[("src/lines.php", 4)]),
            ("T\\A\\each[y]", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn coverage_of_a_key_that_the_cases_from_function_no_longer_returns_is_deleted() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             function rows(): array {{ return {FLAG} ? ['x' => [1]] : ['x' => [1], 'y' => [2]]; }}\n\
             #[Test, CasesFrom('rows')] function each(int $n): void {{ assert_true($n === 1 ? \\one() === 1 : \\two() === 2); }}\n"
        ),
    );
    project.coverage().assert_passed(2);
    project.raise_flag();

    project.coverage().assert_passed(1);

    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\each[x]", &[("src/lines.php", 4)])])
    );
}

#[test]
fn coverage_of_every_case_is_deleted_when_the_cases_from_function_throws() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             function rows(): array {{ if ({FLAG}) {{ throw new \\RuntimeException('組を作れない'); }} return ['x' => [1], 'y' => [2]]; }}\n\
             #[Test, CasesFrom('rows')] function each(int $n): void {{ assert_true($n === 1 ? \\one() === 1 : \\two() === 2); }}\n\
             #[Test] function other(): void {{ assert_eq(1, \\one()); }}\n"
        ),
    );
    project.coverage().assert_passed(3);
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(run.summary()["failed"], 1, "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\other", &[("src/lines.php", 4)])])
    );
}

#[test]
fn coverage_of_a_test_function_removed_from_its_file_is_deleted_when_the_file_is_saved_again() {
    let body = |second: &str| {
        format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test] function first(): void {{ assert_eq(1, \\one()); }}\n{second}"
        )
    };
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &body("#[Test] function second(): void { assert_eq(2, \\two()); }\n"),
    );
    project.coverage().assert_passed(2);
    fs::write(
        project.root().join("tests/A.php"),
        format!(
            "{}{}",
            HEADER.replace("namespace T;", "namespace T\\A;"),
            body("")
        ),
    )
    .expect("書ける");

    project.coverage().assert_passed(1);

    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\first", &[("src/lines.php", 4)])])
    );
}

#[test]
fn earlier_reason_to_stop_the_run_is_shown_rather_than_a_later_failure_to_save() {
    // 1件目が、計装済みコードを消し、カバレッジの置き場所をファイルに替える。2件目の読み込みで実行が
    // 中止され、その後の保存も失敗する
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "#[Test] function a_breaks(): void {\n\
         foreach (glob(dirname(__DIR__) . '/.ptest/instrumented/code/*.php') as $f) { unlink($f); }\n\
         $dir = dirname(__DIR__) . '/.ptest/coverage';\n\
         foreach (glob($dir . '/*') as $f) { unlink($f); }\n\
         rmdir($dir);\n\
         file_put_contents($dir, 'ディレクトリでない');\n\
         assert_true(true);\n\
         }\n\
         #[Test] function b_loads(): void { require dirname(__DIR__) . '/src/lines.php'; assert_eq(1, \\one()); }\n",
    );

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    let message = stopped(&run)["message"]
        .as_str()
        .expect("文字列")
        .to_owned();
    assert!(message.contains("src/lines.php"), "{message}");
    assert!(!message.contains("Cannot save"), "{message}");
    assert!(
        fs::metadata(project.root().join(".ptest/coverage")).is_ok_and(|m| m.is_file()),
        "保存も失敗する状態だった"
    );
}

#[test]
fn coverage_of_a_case_that_fails_in_data_preparation_is_deleted() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             function rows(): array {{ return ['x' => [1], 'y' => {FLAG} ? [2, 3] : [2]]; }}\n\
             #[Test, CasesFrom('rows')] function each(int $n): void {{ assert_true($n === 1 ? \\one() === 1 : \\two() === 2); }}\n"
        ),
    );
    project.coverage().assert_passed(2);
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(
        run.failures()["T\\A\\each[y]"]["failures"][0]["kind"],
        "data",
        "{}",
        run.stdout
    );
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\each[x]", &[("src/lines.php", 4)])])
    );
}

#[test]
fn lines_that_an_isolated_test_passed_are_saved() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n\
         #[Test, Isolated] function alone(): void { assert_eq(2, \\two()); }\n\
         #[Test] function shared(): void { assert_eq(1, \\one()); }\n",
    );

    project.coverage().assert_passed(2);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\alone", &[("src/lines.php", 8)]),
            ("T\\A\\shared", &[("src/lines.php", 4)]),
        ])
    );
}

#[test]
fn lines_passed_in_a_php_process_that_a_test_starts_are_in_no_test() {
    let project = Project::new().file("src/lines.php", LINES);
    let starts = format!(
        "#[Test] function starts_php(): void {{\n\
         $out = shell_exec(escapeshellarg('{}') . ' -r ' . escapeshellarg('require \"src/lines.php\"; echo one();'));\n\
         assert_eq('1', $out);\n\
         }}\n",
        project.php().display()
    );
    let project = project.tests("A", &starts);

    project.coverage().assert_passed(1);

    assert_eq!(project.saved(), saved_of(&[("T\\A\\starts_php", &[])]));
}

#[test]
fn aborted_run_saves_the_tests_with_results_and_keeps_the_previous_coverage_of_the_others() {
    let project = Project::new()
        .file("src/lines.php", LINES)
        .file("src/b.php", "<?php\nfunction bee(): int\n{\n    return 3;\n}\n")
        .tests(
            "A",
            &format!(
                "#[Test] function a_deletes(): void {{\n\
                 require_once dirname(__DIR__) . '/src/lines.php';\n\
                 if ({FLAG}) {{ foreach (glob(dirname(__DIR__) . '/.ptest/instrumented/code/*.php') as $f) {{ unlink($f); }} \\two(); }} else {{ \\one(); }}\n\
                 assert_true(true);\n\
                 }}\n\
                 #[Test] function b_loads(): void {{ require dirname(__DIR__) . '/src/b.php'; assert_eq(3, \\bee()); }}\n"
            ),
        );
    project
        .run(&["--coverage", "--workers", "1"], &[])
        .assert_passed(2);
    project.raise_flag();

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    assert_eq!(stopped(&run)["kind"], "internal", "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\a_deletes", &[("src/lines.php", 8)]),
            ("T\\A\\b_loads", &[("src/b.php", 4)]),
        ])
    );
}

#[test]
fn coverage_saved_under_the_old_name_of_a_renamed_test_file_is_removed() {
    let project = renamed_project();
    project.coverage().assert_passed(2);
    fs::rename(
        project.root().join("tests/A.php"),
        project.root().join("tests/B.php"),
    )
    .expect("名前を替えられる");
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(run.summary()["failed"], 1, "{}", run.stdout);
    let saved = ptest_runner::store::read_all(project.root());
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(saved[0].test_file, Path::new("tests/B.php"));
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\first", &[("src/lines.php", 4)])])
    );
}

#[test]
fn coverage_of_a_deleted_test_file_is_removed() {
    let project = renamed_project().tests(
        "B",
        "#[Test] function other(): void { assert_true(true); }\n",
    );
    project.coverage().assert_passed(3);
    fs::remove_file(project.root().join("tests/B.php")).expect("消せる");

    project.coverage().assert_passed(2);

    assert_eq!(
        project.saved().keys().collect::<Vec<_>>(),
        ["T\\A\\first", "T\\A\\second"]
    );
}

#[test]
fn runs_narrowed_by_a_path_or_a_filter_keep_the_coverage_of_test_files_that_still_exist() {
    let project = renamed_project().tests(
        "B",
        "#[Test] function other(): void { assert_true(true); }\n",
    );
    project.coverage().assert_passed(3);
    let all = project.saved();

    project
        .run(&["--coverage", "--filter", "first"], &[])
        .assert_passed(1);
    project
        .run(&["--coverage", "tests/B.php"], &[])
        .assert_passed(1);

    assert_eq!(project.saved(), all);
}

#[test]
fn coverage_saved_by_one_run_survives_the_instrumented_code_made_again_by_the_next() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n\
         #[Test] function first(): void { assert_eq(1, \\one()); }\n\
         #[Test] function second(): void { assert_eq(2, \\two()); }\n",
    );

    project
        .run(&["--coverage", "--filter", "first"], &[])
        .assert_passed(1);
    project
        .run(&["--coverage", "--filter", "second"], &[])
        .assert_passed(1);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\first", &[("src/lines.php", 4)]),
            ("T\\A\\second", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn coverage_refuses_a_link_in_place_of_the_ptest_directory() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "#[Test] function first(): void { assert_true(true); }\n",
    );
    let outside = tempfile::tempdir().unwrap();
    let kept = outside.path().join("instrumented/keep");
    fs::create_dir(outside.path().join("instrumented")).unwrap();
    fs::write(&kept, "keep").unwrap();
    std::os::unix::fs::symlink(outside.path(), project.root().join(".ptest")).unwrap();
    let run = project.coverage();
    assert!(kept.is_file());
    assert_eq!(stopped(&run)["kind"], "internal");
}

#[test]
fn files_behind_links_in_the_place_of_the_instrumented_code_are_not_deleted() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n#[Test] function first(): void { assert_eq(1, \\one()); }\n",
    );
    // 計装済みコードのディレクトリ(`code`)と、その親(`instrumented`)が、プロジェクトの外へのリンクの場合
    let outside = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let kept = [
        outside.path().join("code/0.php"),
        outside.path().join("instrumented/code/0.php"),
    ];
    for file in &kept {
        fs::create_dir_all(file.parent().expect("親がある")).expect("作れる");
        fs::write(file, "残す").expect("書ける");
    }
    let instrumented = project.root().join(".ptest/instrumented");
    fs::create_dir_all(&instrumented).expect("作れる");
    std::os::unix::fs::symlink(outside.path().join("code"), instrumented.join("code"))
        .expect("リンクを作れる");

    project.coverage().assert_passed(1);
    fs::remove_dir_all(&instrumented).expect("消せる");
    std::os::unix::fs::symlink(outside.path().join("instrumented"), &instrumented)
        .expect("リンクを作れる");
    project.coverage().assert_passed(1);

    for file in &kept {
        assert!(file.is_file(), "{} が消えた", file.display());
    }
}

#[test]
fn run_that_cannot_write_the_coverage_before_or_during_the_tests_stops_with_exit_code_2() {
    let before = Project::new()
        .file("src/lines.php", LINES)
        .file(".ptest/coverage", "ディレクトリでない")
        .tests(
            "A",
            "#[Test] function first(): void { assert_true(true); }\n",
        );
    // 前からある、書き込めないディレクトリ
    let read_only = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "#[Test] function first(): void { assert_true(true); }\n",
    );
    let locked = read_only.root().join(".ptest/coverage");
    fs::create_dir_all(&locked).expect("作れる");
    fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o555))
        .expect("権限を変えられる");
    // 最初のテストファイルの結果が出た後に、置き場所をファイルに替える
    let during = Project::new()
        .file("src/lines.php", LINES)
        .tests(
            "A",
            "#[Test] function replaces(): void {\n\
             $dir = dirname(__DIR__) . '/.ptest/coverage';\n\
             foreach (glob($dir . '/*') as $f) { unlink($f); }\n\
             rmdir($dir);\n\
             file_put_contents($dir, 'ディレクトリでない');\n\
             assert_true(true);\n\
             }\n",
        )
        .tests(
            "B",
            "#[Test] function later(): void { assert_true(true); }\n",
        );

    for (project, named) in [
        (&before, "coverage storage"),
        (&read_only, "coverage storage"),
        (&during, "tests/A.php"),
    ] {
        let run = project.run(&["--coverage", "--workers", "1"], &[]);

        let error = stopped(&run);
        assert_eq!(error["kind"], "internal", "{error}");
        let message = error["message"].as_str().expect("文字列");
        assert!(message.contains("coverage"), "{message}");
        assert!(message.contains(named), "{message}");
        if named == "coverage storage" {
            // テストを始める前に止まる
            assert!(
                !run.lines.iter().any(|l| l["type"] == "test"),
                "{}",
                run.stdout
            );
        }
    }
}

#[test]
fn lines_that_each_case_of_an_isolated_test_passed_are_saved_under_its_key() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n\
         #[Test, Isolated, Cases(['x' => [1], 'y' => [2]])] function each(int $n): void { assert_true($n === 1 ? \\one() === 1 : \\two() === 2); }\n",
    );

    project.coverage().assert_passed(2);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\each[x]", &[("src/lines.php", 4)]),
            ("T\\A\\each[y]", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn coverage_of_an_isolated_test_whose_process_calls_exit_is_deleted() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test, Isolated] function exits(): void {{ \\two(); if ({FLAG}) {{ exit(1); }} assert_true(true); }}\n\
             #[Test] function stays(): void {{ assert_eq(1, \\one()); }}\n"
        ),
    );
    project.coverage().assert_passed(2);
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(
        run.failures()["T\\A\\exits"]["failures"][0]["kind"],
        "crash",
        "{}",
        run.stdout
    );
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\stays", &[("src/lines.php", 4)])])
    );
}
