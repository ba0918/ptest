use super::*;

/// `operation` をするテスト、warning を出す次のテスト、テストの外(`#[CasesFrom]` の関数)で warning を
/// 出すテストを、準備ファイル `bootstrap` で実行する。操作をするテストと次のテストの結果、テストの外の
/// テストの結果を返す。ワーカーを作り直すことになったら、操作をするテストの結果だけを返す。
fn after_handler_operation(
    bootstrap: Option<&str>,
    operation: &str,
) -> (Session, CaseResult, Option<(CaseResult, CaseResult)>) {
    let project = Project::new();
    let mut session = project.session(
        bootstrap,
        true,
        &format!(
            "function probe(): array {{ trigger_error('outside', E_USER_WARNING); return [[0]]; }}\n\
             #[Test] function operates(): void {{ {operation} assert_true(true); }}\n\
             #[Test] function warns(): void {{ $a = []; $a['y']; assert_true(true); }}\n\
             #[Test] #[CasesFrom('probe')] function after(int $x): void {{ assert_eq([], $GLOBALS['boot_seen'] ?? []); }}\n"
        ),
    );
    session
        .worker
        .send(&Command::Run(test("operates")))
        .expect("指示を送れる");
    let operates = match session.next() {
        Reply::Result(result) => result,
        reply => panic!("{reply:?}"),
    };
    if operates.restart {
        return (session, operates, None);
    }
    assert_eq!(session.next(), Reply::Done);
    let warns = session.result(test("warns"));
    let after = session.results(from("after", "probe"));
    assert_eq!(after.len(), 1);
    let after = after.into_iter().next().expect("1件ある");
    (session, operates, Some((warns, after)))
}

#[test]
fn error_reporting_changed_by_a_test_does_not_hide_warnings_of_the_next_test() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function quiet(): void { error_reporting(0); assert_true(true); }\n\
         #[Test] function warns(): void { $a = []; $a['x']; assert_true(true); }\n",
    );

    let quiet = session.result(test("quiet"));
    let warns = session.result(test("warns"));

    assert_eq!(quiet.failures, Vec::new());
    assert_eq!(kinds(&warns), vec![FailureKind::Warning]);
    session.quit();
}

#[test]
fn warning_after_the_test_removed_the_ptest_handler_still_fails_that_test() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function restores(): void { restore_error_handler(); $a = []; $a['x']; assert_true(true); }\n\
         #[Test] function warns(): void { $a = []; $a['y']; assert_true(true); }\n",
    );

    let restores = session.result(test("restores"));
    let warns = session.result(test("warns"));

    assert_eq!(kinds(&restores), vec![FailureKind::Warning]);
    assert_eq!(kinds(&warns), vec![FailureKind::Warning]);
    assert_eq!(session.warnings(), Vec::<&Notice>::new());
    session.quit();
}

#[test]
fn test_that_removes_the_ptest_handler_once_fails_only_by_its_own_warnings_and_restarts_with_a_bootstrap_handler()
 {
    let project = Project::new();
    let mut session = project.session(
        Some(BOOTSTRAP_HANDLER),
        true,
        "#[Test] function restores(): void { restore_error_handler(); $a = []; $a['x']; assert_true(true); }\n",
    );

    let restores = session.restarting_result(test("restores"));

    // 1回余分に外された後の warning も数える。準備ファイルのハンドラがあるので、元どおりにはできない
    assert_eq!(kinds(&restores), vec![FailureKind::Warning]);
    assert!(restores.handler.is_some(), "{restores:?}");
    assert_eq!(session.notices, Vec::new());
    session.quit();
}

#[test]
fn handlers_left_by_a_test_are_removed_down_to_the_bootstrap_handler() {
    let project = Project::new();
    let mut session = project.session(
        Some(BOOTSTRAP_HANDLER),
        true,
        &format!(
            "{PROBE}\
             #[Test] function leaves(): void {{\n\
               set_error_handler($GLOBALS['boot']);\n\
               set_error_handler(null);\n\
               set_error_handler(static fn () => true);\n\
               assert_true(true);\n\
             }}\n\
             #[Test] function warns(): void {{ $a = []; $a['y']; assert_true(true); }}\n\
             #[Test] #[CasesFrom('probe')] function after(int $x): void {{\n\
               assert_true($GLOBALS['top'] === $GLOBALS['boot']);\n\
               assert_eq(1, count($GLOBALS['boot_seen']));\n\
             }}\n"
        ),
    );

    let leaves = session.result(test("leaves"));
    let warns = session.result(test("warns"));
    let after = session.results(from("after", "probe"));

    assert_eq!(leaves.failures, Vec::new());
    assert_eq!(kinds(&warns), vec![FailureKind::Warning]);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].failures, Vec::new(), "{after:?}");
    assert_eq!(session.notices, Vec::new());
    session.quit();
}

#[test]
fn test_that_sets_the_same_handler_as_the_bootstrap_is_not_counted_as_a_warning() {
    let project = Project::new();
    let mut session = project.session(
        Some(
            "<?php\n$GLOBALS['boot_seen'] = [];\n\
             function boot_h(int $type, string $message): bool { $GLOBALS['boot_seen'][] = $message; return true; }\n\
             set_error_handler('boot_h');\n",
        ),
        false,
        &format!(
            "{PROBE}\
             #[Test] function same(): void {{ set_error_handler('boot_h'); assert_true(true); }}\n\
             #[Test] #[CasesFrom('probe')] function after(int $x): void {{\n\
               assert_true($GLOBALS['top'] === 'boot_h');\n\
               assert_eq(1, count($GLOBALS['boot_seen']));\n\
             }}\n\
             #[Test] function warns(): void {{ $a = []; $a['y']; assert_true(true); }}\n"
        ),
    );

    let same = session.result(test("same"));
    let after = session.results(from("after", "probe"));
    assert_eq!(same.failures, Vec::new());
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].failures, Vec::new(), "{after:?}");
    assert_eq!(session.notices, Vec::new());

    let warns = session.result(test("warns"));
    assert_eq!(warns.failures, Vec::new());
    let warnings = session.warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].in_test);
    session.quit();
}

#[test]
fn test_that_sets_null_like_the_bootstrap_passes_and_the_next_test_still_fails_by_its_warning() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\nset_error_handler(null);\n"),
        true,
        "function probe(): array { $GLOBALS['top'] = get_error_handler(); return [[0]]; }\n\
         #[Test] function same(): void { set_error_handler(null); assert_true(true); }\n\
         #[Test] function warns(): void { $a = []; $a['y']; assert_true(true); }\n\
         #[Test] #[CasesFrom('probe')] function after(int $x): void { assert_true($GLOBALS['top'] === null); }\n",
    );

    let same = session.result(test("same"));
    let warns = session.result(test("warns"));
    let after = session.results(from("after", "probe"));

    assert_eq!(same.failures, Vec::new());
    assert_eq!(kinds(&warns), vec![FailureKind::Warning]);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].failures, Vec::new(), "{after:?}");
    session.quit();
}

#[test]
fn test_that_removes_the_ptest_handler_without_a_warning_passes_when_the_bootstrap_set_none() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function restores(): void { restore_error_handler(); assert_true(true); }\n",
    );

    let restores = session.result(test("restores"));

    assert_eq!(restores.failures, Vec::new());
    session.quit();
}

#[test]
fn handler_operations_of_a_test_without_a_bootstrap_handler_fail_nothing_and_keep_the_worker() {
    for (name, operation) in HANDLER_OPERATIONS {
        let (session, operates, rest) = after_handler_operation(None, operation);

        assert_eq!(operates.failures, Vec::new(), "{name}: {operates:?}");
        let (warns, after) = rest.unwrap_or_else(|| panic!("{name}: ワーカーの作り直しを求めた"));
        assert_eq!(
            kinds(&warns),
            vec![FailureKind::Warning],
            "{name}: {warns:?}"
        );
        assert_eq!(after.failures, Vec::new(), "{name}: {after:?}");
        // テストの外の warning は ptest が受け取って数える
        let outside: Vec<&Notice> = session
            .warnings()
            .into_iter()
            .filter(|n| !n.in_test)
            .collect();
        assert_eq!(outside.len(), 1, "{name}: {:?}", session.notices);
        session.quit();
    }
}

#[test]
fn handler_operations_that_keep_the_ptest_handlers_with_a_bootstrap_handler_fail_nothing_and_keep_the_worker()
 {
    for (name, operation) in &HANDLER_OPERATIONS[5..] {
        let (session, operates, rest) =
            after_handler_operation(Some(RECORDING_BOOTSTRAP), operation);

        assert_eq!(operates.failures, Vec::new(), "{name}: {operates:?}");
        let (warns, after) = rest.unwrap_or_else(|| panic!("{name}: ワーカーの作り直しを求めた"));
        assert_eq!(
            kinds(&warns),
            vec![FailureKind::Warning],
            "{name}: {warns:?}"
        );
        // テストの外の warning は準備ファイルのハンドラが受け取る
        assert_eq!(
            kinds(&after),
            vec![FailureKind::Assertion],
            "{name}: {after:?}"
        );
        let actual = after.failures[0]
            .differences
            .as_ref()
            .and_then(|d| d.entries.first())
            .and_then(|d| d.actual.as_deref());
        assert!(
            actual.is_some_and(|a| String::from_utf8_lossy(a).contains("outside")),
            "{name}: {after:?}"
        );
        assert_eq!(session.notices, Vec::new(), "{name}");
        session.quit();
    }
}

#[test]
fn handler_operations_that_remove_a_ptest_handler_with_a_bootstrap_handler_restart_the_worker_without_failing()
 {
    for (name, operation) in &HANDLER_OPERATIONS[..5] {
        let (session, operates, rest) =
            after_handler_operation(Some(RECORDING_BOOTSTRAP), operation);

        assert!(rest.is_none(), "{name}: 作り直しを求めなかった");
        assert_eq!(operates.failures, Vec::new(), "{name}: {operates:?}");
        let reason = operates.handler.as_deref().map(String::from_utf8_lossy);
        assert!(
            reason
                .as_deref()
                .is_some_and(|r| r.contains("error handler")),
            "{name}: {operates:?}"
        );
        session.quit();
    }
}

#[test]
fn warning_after_one_extra_removal_and_in_the_test_after_one_that_removed_every_handler_is_counted()
{
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function once(): void { restore_error_handler(); $a = []; $a['x']; assert_true(true); }\n\
         #[Test] function drains(): void { while (get_error_handler() !== null) { restore_error_handler(); } assert_true(true); }\n\
         #[Test] function next(): void { $a = []; $a['y']; assert_true(true); }\n",
    );

    let once = session.result(test("once"));
    let drains = session.result(test("drains"));
    let next = session.result(test("next"));

    assert_eq!(kinds(&once), vec![FailureKind::Warning]);
    assert_eq!(drains.failures, Vec::new(), "{drains:?}");
    assert_eq!(kinds(&next), vec![FailureKind::Warning]);
    session.quit();
}

#[test]
fn filter_of_the_bootstrap_handler_stays_after_a_test() {
    let project = Project::new();
    let mut session = project.session(
        Some(
            "<?php\n$GLOBALS['boot_seen'] = [];\n\
             set_error_handler(static function (int $type, string $message): bool { $GLOBALS['boot_seen'][] = $message; return true; }, E_USER_WARNING);\n",
        ),
        true,
        "function probe(): array { trigger_error('warning outside', E_USER_WARNING); @trigger_error('notice outside', E_USER_NOTICE); return [[0]]; }\n\
         #[Test] function leaves(): void { set_error_handler(static fn () => true); assert_true(true); }\n\
         #[Test] #[CasesFrom('probe')] function after(int $x): void { assert_eq(['warning outside'], $GLOBALS['boot_seen']); }\n",
    );

    let leaves = session.result(test("leaves"));
    let after = session.results(from("after", "probe"));

    assert_eq!(leaves.failures, Vec::new());
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].failures, Vec::new(), "{after:?}");
    session.quit();
}

#[test]
fn destructor_warning_during_the_collection_belongs_to_the_test_with_a_bootstrap_handler() {
    let project = Project::new();
    let mut session = project.session(
        Some(RECORDING_BOOTSTRAP),
        true,
        &format!(
            "{SELF_LOOP}\
             #[Test] function leaves(): void {{ new Loop('warn'); assert_true(true); }}\n\
             #[Test] function handler(): void {{ set_error_handler(new Loop('warn')); assert_true(true); }}\n\
             #[Test] function seen(): void {{ assert_eq([], $GLOBALS['boot_seen']); }}\n"
        ),
    );

    let leaves = session.result(test("leaves"));
    let handler = session.result(test("handler"));
    let seen = session.result(test("seen"));

    assert_eq!(kinds(&leaves), vec![FailureKind::Warning], "{leaves:?}");
    assert_eq!(kinds(&handler), vec![FailureKind::Warning], "{handler:?}");
    assert_eq!(seen.failures, Vec::new(), "{seen:?}");
    session.quit();
}
