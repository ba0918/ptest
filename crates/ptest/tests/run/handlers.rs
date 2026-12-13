use super::*;

#[test]
fn warnings_after_the_test_removed_every_handler_are_counted_in_clean_up_and_in_destructors_ptest_discards()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{NOISY}\
             #[Test] function in_cleanup(): void {{ \\Ptest\\cleanup(static function (): void {{ $a = []; $b = $a['in cleanup']; }}); {REMOVES_EVERY_HANDLER} assert_true(true); }}\n\
             #[Test] function in_destructor(): void {{ $o = new Noisy(); \\Ptest\\cleanup(static function () use ($o): void {{}}); unset($o); {REMOVES_EVERY_HANDLER} assert_true(true); }}\n\
             #[Test] function in_set_up(): void {{ assert_true(true); }}\n\
             #[Test] function after(): void {{ assert_true(true); }}\n"
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    for id in ["T\\A\\in_cleanup", "T\\A\\in_destructor"] {
        let line = test_line(&lines, id);
        assert_eq!(kinds(line), vec!["warning"], "{line}");
    }
    assert_eq!(test_line(&lines, "T\\A\\after")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn warning_in_a_set_up_after_an_earlier_set_up_removed_every_handler_is_counted() {
    let project = Project::new().tests(
        "A",
        &format!(
            "#[BeforeEach] function removes(): void {{ {REMOVES_EVERY_HANDLER} }}\n\
             #[BeforeEach] function warns(): void {{ $a = []; $b = $a['in set-up']; }}\n\
             #[Test] function t(): void {{ assert_true(true); }}\n"
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    assert_eq!(kinds(test_line(&lines, "T\\A\\t")), vec!["warning"]);
    assert_eq!(code, Some(1));
}

#[test]
fn suppressed_excluded_and_deprecated_after_the_test_removed_every_handler_fail_nothing() {
    let project = Project::new().tests(
        "A",
        &format!(
            "#[Test] function suppressed(): void {{ \\Ptest\\cleanup(static function (): void {{ $a = []; $b = @$a['x']; }}); {REMOVES_EVERY_HANDLER} assert_true(true); }}\n\
             #[Test] function excluded(): void {{ \\Ptest\\cleanup(static function (): void {{ error_reporting(E_ALL & ~E_WARNING); $a = []; $b = $a['x']; }}); {REMOVES_EVERY_HANDLER} assert_true(true); }}\n\
             #[Test] function deprecated(): void {{ \\Ptest\\cleanup(static function (): void {{ trigger_error('old', E_USER_DEPRECATED); }}); {REMOVES_EVERY_HANDLER} assert_true(true); }}\n"
        ),
    );

    let (lines, code) = project.jsonl(&["--verbose", "--workers", "1"]);

    for id in ["T\\A\\suppressed", "T\\A\\excluded", "T\\A\\deprecated"] {
        assert_eq!(test_line(&lines, id)["status"], "passed", "{lines:?}");
    }
    assert_eq!(consistent_summary(&lines)["deprecations"], 1);
    assert_eq!(code, Some(0));
}
