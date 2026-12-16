use super::*;

#[test]
fn text_shows_each_failed_test_with_its_place_values_and_output_and_the_summary() {
    let project = Project::new().tests("A", TEXT_TESTS);

    let (stdout, _, code) = text(&project, &[]);

    for expected in [
        "T\\A\\fails",
        "合計が合う",
        "tests/A.php:6",
        "100",
        "250",
        "printed by test",
    ] {
        assert!(stdout.contains(expected), "{expected}: {stdout}");
    }
    // 成功とスキップのテストは、--verbose が無ければ出さない
    assert!(!stdout.contains("T\\A\\passes"), "{stdout}");
    // 集計の件数: 対象 3、成功 1、失敗 1、スキップ 1
    let numbers: Vec<&str> = stdout
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .collect();
    for count in ["3", "1"] {
        assert!(numbers.contains(&count), "{count}: {stdout}");
    }
    assert_eq!(code, Some(1));
}

#[test]
fn text_lists_only_the_files_with_a_failure_or_a_skip_and_counts_the_rest() {
    let project = Project::new()
        .tests(
            "A",
            "#[Test] function ok(): void { assert_true(true); }\n\
             #[Test] function ng(): void { fail('x'); }\n",
        )
        .tests(
            "B",
            "#[Test] function ok(): void { assert_true(true); }\n\
             #[Test, Skip('後で')] function later(): void {}\n",
        )
        .tests("C", "#[Test] function ok(): void { assert_true(true); }\n")
        .tests("D", "#[Test] function ok(): void { assert_true(true); }\n");

    let (stdout, _, code) = text(&project, &[]);

    let line_of = |path: &str| stdout.lines().find(|l| l.contains(path));
    let failed = line_of("tests/A.php").unwrap_or_else(|| panic!("{stdout}"));
    assert!(
        failed.contains("2 tests") && failed.contains("✗ 1"),
        "{stdout}"
    );
    let skipped = line_of("tests/B.php").unwrap_or_else(|| panic!("{stdout}"));
    assert!(
        skipped.contains("2 tests") && skipped.contains("○ 1"),
        "{stdout}"
    );
    assert!(line_of("tests/C.php").is_none(), "{stdout}");
    assert!(line_of("tests/D.php").is_none(), "{stdout}");
    assert!(
        stdout.contains("All tests passed in 2 other files"),
        "{stdout}"
    );
    assert_eq!(code, Some(1));
}

#[test]
fn text_shows_two_lines_of_code_around_the_place_of_a_failure() {
    let project = Project::new().tests(
        "A",
        "// 5\n// 6\n// 7\n#[Test] function ng(): void {\n    assert_eq(1, 2);\n}\n// 11\n// 12\n",
    );

    let (stdout, _, _) = text(&project, &[]);

    let lines: Vec<&str> = stdout.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.trim() == "at tests/A.php:9")
        .unwrap_or_else(|| panic!("{stdout}"));
    let code: Vec<String> = lines[at + 1..at + 6]
        .iter()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        code,
        [
            "7 │ // 7",
            "8 │ #[Test] function ng(): void {",
            "➜ 9 │ assert_eq(1, 2);",
            "10 │ }",
            "11 │ // 11",
        ],
        "{stdout}"
    );
}

#[test]
fn text_without_the_file_of_the_failure_place_shows_the_place_without_code() {
    let project = Project::new()
        .file(
            "tests/helper.inc",
            "<?php\nfunction helper_fails(): void { \\Ptest\\fail('helper'); }\n",
        )
        .tests(
            "A",
            "#[Test] function ng(): void {\n\
             require __DIR__ . '/helper.inc';\n\
             unlink(__DIR__ . '/helper.inc');\n\
             \\helper_fails();\n}\n",
        );

    let (stdout, _, code) = text(&project, &[]);

    assert!(stdout.contains("at tests/helper.inc:2"), "{stdout}");
    assert!(!stdout.contains("│ <?php"), "{stdout}");
    assert!(stdout.contains("failed"), "{stdout}");
    assert_eq!(code, Some(1));
}

#[test]
fn text_with_verbose_lists_passed_and_skipped_tests() {
    let project = Project::new().tests("A", TEXT_TESTS);

    let (stdout, _, _) = text(&project, &["--verbose"]);

    assert!(stdout.contains("T\\A\\passes"), "{stdout}");
    assert!(stdout.contains("T\\A\\skipped"), "{stdout}");
}

#[test]
fn text_pre_run_error_goes_to_stderr_and_stdout_stays_empty() {
    let project = Project::new().file("tests/broken.php", "<?php\n$a = ;\n");

    let (stdout, stderr, code) = text(&project, &[]);

    assert_eq!(stdout, "");
    assert!(stderr.contains("tests/broken.php"), "{stderr}");
    assert_eq!(code, Some(2));
}

#[test]
fn text_abort_goes_to_stderr_without_the_summary() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nthrow new \\RuntimeException('準備ファイルの例外');\n",
        )
        .tests(
            "A",
            "#[Test] function exits(): void { assert_true(true); }\n",
        );

    let (stdout, stderr, code) = text(&project, &[]);

    assert!(!stderr.is_empty());
    assert!(!stdout.contains("T\\A\\exits"), "{stdout}");
    assert_eq!(code, Some(2));
}

#[test]
fn text_without_a_terminal_has_no_line_rewriting_control_characters() {
    let project = Project::new().tests("A", TEXT_TESTS);

    let (stdout, _, _) = text(&project, &["--verbose"]);

    assert!(
        !stdout.contains('\r') && !stdout.contains('\u{1b}'),
        "{stdout:?}"
    );
}

#[test]
fn text_abort_still_shows_the_tests_that_failed_before_it() {
    // 作り直したワーカーで準備ファイルが失敗して、中止する
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nif (file_exists('crashed')) { throw new \\RuntimeException('二度目'); }\n",
        )
        .tests(
            "A",
            "#[Test] function fails_first(): void { fail('先'); }\n\
             #[Test] function exits(): void { touch('crashed'); exit(1); }\n\
             #[Test] function after(): void { assert_true(true); }\n",
        );

    let (stdout, stderr, code) = text(&project, &[]);

    assert!(stdout.contains("T\\A\\fails_first"), "{stdout}");
    assert!(!stderr.is_empty());
    assert_eq!(code, Some(2));
}
