use super::*;

#[test]
fn warning_fails_the_test_after_it_runs_to_the_end_with_each_warning_reported() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         #[Test] function warns(): void {{ $a = []; $a['x']; $a['y']; Log::$entries[] = 'end'; assert_true(true); }}\n\
         #[Test] function check(): void {{ assert_eq(['end'], Log::$entries); }}\n"
    ));

    let result = session.result(test("warns"));
    let check = session.result(test("check"));

    assert_eq!(
        kinds(&result),
        vec![FailureKind::Warning, FailureKind::Warning]
    );
    let failure = &result.failures[0];
    assert!(
        message(failure).contains("Undefined array key"),
        "{failure:?}"
    );
    assert!(failure.place.is_some());
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    session.quit();
}

#[test]
fn warning_message_is_not_mixed_into_the_test_output() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function warns(): void { echo 'mine'; $a = []; $a['x']; assert_true(true); }\n",
    );

    let result = session.result(test("warns"));

    assert_eq!(result.output, b"mine");
    session.quit();
}

#[test]
fn warning_suppressed_with_at_is_not_counted() {
    let project = Project::new();
    let mut session = project
        .tests("#[Test] function suppressed(): void { $a = []; @$a['x']; assert_true(true); }\n");

    let result = session.result(test("suppressed"));

    assert_eq!(result.failures, Vec::new());
    assert_eq!(session.notices, Vec::new());
    session.quit();
}

#[test]
fn deprecation_is_not_a_failure_but_is_reported_with_its_place() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function deprecated(): void { trigger_error('古い', E_USER_DEPRECATED); assert_true(true); }\n",
    );

    let result = session.result(test("deprecated"));

    assert_eq!(result.failures, Vec::new());
    let deprecations = session.deprecations();
    assert_eq!(deprecations.len(), 1);
    assert!(deprecations[0].in_test);
    assert!(deprecations[0].place.is_some());
    assert!(String::from_utf8_lossy(&deprecations[0].message).contains("古い"));
    session.quit();
}

#[test]
fn warning_does_not_fail_the_test_when_fail_on_warning_is_false() {
    let project = Project::new();
    let mut session = project.session(
        None,
        false,
        "#[Test] function warns(): void { $a = []; $a['x']; assert_true(true); }\n",
    );

    let result = session.result(test("warns"));

    assert_eq!(result.failures, Vec::new());
    let warnings = session.warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].in_test);
    session.quit();
}

#[test]
fn handler_set_by_the_test_receives_warnings_and_deprecations_instead_of_ptest() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function own_handler(): void {\n\
           set_error_handler(static fn () => true);\n\
           $a = [];\n\
           $a['x'];\n\
           trigger_error('古い', E_USER_DEPRECATED);\n\
           assert_true(true);\n\
         }\n\
         #[Test] function after(): void { $a = []; $a['x']; assert_true(true); }\n",
    );

    let own = session.result(test("own_handler"));
    let after = session.result(test("after"));

    assert_eq!(own.failures, Vec::new());
    assert_eq!(session.notices, Vec::new());
    // テストの後は、ptest のハンドラに戻る
    assert_eq!(kinds(&after), vec![FailureKind::Warning]);
    session.quit();
}

#[test]
fn warnings_outside_tests_are_counted_and_not_failures() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\n$a = [];\n$a['in bootstrap'];\ntrigger_error('準備ファイル', E_USER_DEPRECATED);\n"),
        true,
        "$b = [];\n$b['at load'];\n#[Test] function t(): void { assert_true(true); }\n",
    );

    let result = session.result(test("t"));

    assert_eq!(result.failures, Vec::new());
    assert_eq!(session.warnings().len(), 2);
    assert!(session.warnings().iter().all(|n| !n.in_test));
    assert_eq!(session.deprecations().len(), 1);
    assert!(!session.deprecations()[0].in_test);
    session.quit();
}

#[test]
fn handler_set_by_the_bootstrap_receives_what_happens_outside_tests() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\nset_error_handler(static fn () => true);\n"),
        true,
        "$b = [];\n$b['at load'];\n#[Test] function warns(): void { $a = []; $a['x']; assert_true(true); }\n",
    );

    let result = session.result(test("warns"));

    assert_eq!(session.notices, Vec::new());
    // テストの間は ptest のハンドラに置き換わる
    assert_eq!(kinds(&result), vec![FailureKind::Warning]);
    session.quit();
}
