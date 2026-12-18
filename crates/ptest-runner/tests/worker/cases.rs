use super::*;

#[test]
fn listed_cases_run_one_result_per_selected_case() {
    let project = Project::new();
    let mut session = project.tests(CASES);

    let all = session.results(listed("same", &["0", "two", "2"], &[0, 1, 2]));
    let some = session.results(listed("same", &["0", "two", "2"], &[1]));

    let summary: Vec<(Option<usize>, bool)> = all
        .iter()
        .map(|r| (r.case, r.failures.is_empty()))
        .collect();
    assert_eq!(
        summary,
        vec![(Some(0), true), (Some(1), false), (Some(2), true)]
    );
    assert_eq!(some.len(), 1);
    assert_eq!(some[0].case, Some(1));
    session.quit();
}

#[test]
fn listed_cases_whose_keys_do_not_match_the_source_are_a_mismatch() {
    let project = Project::new();
    let mut session = project.tests(CASES);

    let replies = session.run(listed("same", &["0", "other", "2"], &[0]));

    assert!(
        matches!(replies.as_slice(), [Reply::Mismatch { .. }]),
        "{replies:?}"
    );
    session.quit();
}

#[test]
fn listed_cases_whose_values_cannot_be_built_are_each_a_data_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test]\n#[Cases(['a' => [new Missing()], 'b' => [1]])]\nfunction t(mixed $v): void { assert_true(true); }\n",
    );

    let results = session.results(listed("t", &["a", "b"], &[0, 1]));

    let summary: Vec<(Option<usize>, Vec<FailureKind>)> =
        results.iter().map(|r| (r.case, kinds(r))).collect();
    assert_eq!(
        summary,
        vec![
            (Some(0), vec![FailureKind::Data]),
            (Some(1), vec![FailureKind::Data])
        ]
    );
    session.quit();
}

#[test]
fn cases_from_reports_the_cases_before_running_each_of_them() {
    let project = Project::new();
    let mut session = project.tests(
        "function provider(): iterable { yield 'one' => [1, 1]; yield [2, 3]; yield 'three' => [3, 3]; }\n\
         #[Test]\n#[CasesFrom('provider')]\nfunction same(int $a, int $b): void { assert_eq($a, $b); }\n",
    );

    let replies = session.run(from("same", "provider"));

    let Reply::Cases { labels, .. } = &replies[0] else {
        panic!("{replies:?}");
    };
    assert_eq!(
        labels,
        &vec![b"one".to_vec(), b"1".to_vec(), b"three".to_vec()]
    );
    let results: Vec<(Option<usize>, bool)> = replies[1..]
        .iter()
        .map(|reply| match reply {
            Reply::Result(r) => (r.case, r.failures.is_empty()),
            reply => panic!("{reply:?}"),
        })
        .collect();
    assert_eq!(
        results,
        vec![(Some(0), true), (Some(1), false), (Some(2), true)]
    );
    session.quit();
}

#[test]
fn cases_from_function_is_looked_up_in_the_test_namespace_and_then_as_a_qualified_name() {
    let project = Project::new();
    project.file(
        "global.php",
        "<?php\nfunction global_provider(): array { return [[1]]; }\n",
    );
    let mut session = project.tests(
        "require __DIR__ . '/global.php';\n\
         function local(): array { return ['local' => [1]]; }\n\
         #[Test]\n#[CasesFrom('local')]\nfunction a(int $v): void { assert_eq(1, $v); }\n\
         #[Test]\n#[CasesFrom('global_provider')]\nfunction b(int $v): void { assert_eq(1, $v); }\n\
         #[Test]\n#[CasesFrom('\\T\\local')]\nfunction c(int $v): void { assert_eq(1, $v); }\n",
    );

    for (function, provider) in [
        ("a", "local"),
        ("b", "global_provider"),
        ("c", "\\T\\local"),
    ] {
        let results = session.results(from(function, provider));
        assert_eq!(results.len(), 1, "{function}");
        assert_eq!(results[0].failures, Vec::new(), "{function}: {results:?}");
    }
    session.quit();
}

#[test]
fn cases_from_problems_are_one_data_failure_without_a_case() {
    let project = Project::new();
    let mut session = project.tests(
        "function throws(): iterable { throw new \\RuntimeException('データ'); }\n\
         function not_iterable(): int { return 1; }\n\
         function not_an_array(): array { return [[1], 2]; }\n\
         function empty_cases(): array { return []; }\n\
         function duplicated(): iterable { yield 'k' => [1]; yield 'k' => [2]; }\n\
         function future_position(): iterable { yield '2' => [1]; yield [2]; yield [3]; }\n\
         function throws_while_yielding(): iterable { yield [1]; throw new \\RuntimeException('途中'); }\n\
         class Broken { public function __destruct() { throw new \\RuntimeException('解放'); } }\n\
         function throws_releasing_key(): iterable { yield new Broken() => [1]; }\n\
         function throws_releasing_generator(): iterable { yield [1]; return new Broken(); }\n\
         #[Test]\n#[CasesFrom('x')]\nfunction t(int $v): void { assert_true(true); }\n",
    );

    for provider in [
        "missing",
        "throws",
        "not_iterable",
        "not_an_array",
        "empty_cases",
        "duplicated",
        "future_position",
        "throws_while_yielding",
        "throws_releasing_key",
        "throws_releasing_generator",
    ] {
        let replies = session.run(from("t", provider));
        let [Reply::Result(result)] = replies.as_slice() else {
            panic!("{provider}: {replies:?}");
        };
        assert_eq!(result.case, None, "{provider}");
        assert_eq!(kinds(result), vec![FailureKind::Data], "{provider}");
        // 場所を省くのは、関数が見つからない場合だけ
        assert_eq!(
            result.failures[0].place.is_some(),
            provider != "missing",
            "{provider}"
        );
    }
    session.quit();
}

#[test]
fn cases_from_failure_place_is_where_the_exception_was_thrown_or_absent_when_not_found() {
    let project = Project::new();
    let mut session = project.tests(
        "function throws(): iterable { throw new \\RuntimeException('データ'); }\n\
         #[Test]\n#[CasesFrom('x')]\nfunction t(int $v): void { assert_true(true); }\n",
    );

    let thrown = session.results(from("t", "throws"));
    let missing = session.results(from("t", "missing"));

    assert!(thrown[0].failures[0].place.is_some());
    assert_eq!(missing[0].failures[0].place, None);
    session.quit();
}

#[test]
fn cases_from_rejects_both_too_few_and_too_many_arguments_and_continues() {
    let project = Project::new();
    let mut session = project.tests(
        "function provider(): array { return ['short' => [1], 'full' => [1, 1, 1], 'long' => [1, 1, 1, 1], 'optional' => [1, 1]]; }\n\
         #[Test]\n#[CasesFrom('provider')]\nfunction t(int $a, int $b, int $c = 0): void { assert_true(true); }\n",
    );

    let results = session.results(from("t", "provider"));

    let summary: Vec<Vec<FailureKind>> = results.iter().map(kinds).collect();
    assert_eq!(
        summary,
        vec![
            vec![FailureKind::Data],
            vec![],
            vec![FailureKind::Data],
            vec![]
        ]
    );
    for index in [0, 2] {
        let failure = &results[index].failures[0];
        assert!(failure.place.is_some());
        let message = String::from_utf8_lossy(&failure.message);
        assert!(message.contains("required: 2, total: 3"), "{message}");
    }
    session.quit();
}

#[test]
fn cases_from_variadic_arguments_have_no_upper_bound() {
    let project = Project::new();
    let mut session = project.tests(
        "function provider(): array { return [[1], [1, 2, 3]]; }\n\
         #[Test, CasesFrom('provider')] function t(int $first, int ...$rest): void { assert_eq(1, $first); }\n",
    );
    let results = session.results(from("t", "provider"));
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r.failures.is_empty()), "{results:?}");
    session.quit();
}

#[test]
fn cases_from_generator_is_read_to_the_end_before_the_first_case_and_outside_the_test() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         function provider(): iterable {{ Log::$entries[] = 'yield 1'; echo 'from provider'; $a = []; $a['x']; yield [1]; Log::$entries[] = 'yield 2'; yield [2]; }}\n\
         #[Test]\n#[CasesFrom('provider')]\nfunction t(int $v): void {{ Log::$entries[] = \"case {{$v}}\"; assert_true(true); }}\n\
         #[Test] function check(): void {{ assert_eq(['yield 1', 'yield 2', 'case 1', 'case 2'], Log::$entries); }}\n"
    ));

    let results = session.results(from("t", "provider"));
    let check = session.result(test("check"));

    assert!(results.iter().all(|r| r.failures.is_empty()), "{results:?}");
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    assert_eq!(session.warnings().len(), 1);
    assert!(!session.warnings()[0].in_test);
    session.quit();
    assert!(project.worker_output().contains("from provider"));
}

#[test]
fn cases_from_keys_that_are_neither_strings_nor_integers_use_the_position() {
    let project = Project::new();
    let mut session = project.tests(
        "function provider(): iterable { yield 1.5 => [1]; yield new \\stdClass() => [2]; yield 'name' => [3]; }\n\
         #[Test]\n#[CasesFrom('provider')]\nfunction t(int $v): void { assert_true(true); }\n",
    );

    let replies = session.run(from("t", "provider"));

    let Reply::Cases { labels, .. } = &replies[0] else {
        panic!("{replies:?}");
    };
    assert_eq!(
        labels,
        &vec![b"0".to_vec(), b"1".to_vec(), b"name".to_vec()]
    );
    session.quit();
}

#[test]
fn cases_from_string_key_that_equals_the_position_of_another_case_is_one_data_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "function provider(): iterable { yield [1]; yield [2]; yield '1' => [3]; }\n\
         #[Test]\n#[CasesFrom('provider')]\nfunction t(int $v): void { assert_true(true); }\n",
    );

    let replies = session.run(from("t", "provider"));

    let [Reply::Result(result)] = replies.as_slice() else {
        panic!("{replies:?}");
    };
    assert_eq!(result.case, None);
    assert_eq!(kinds(result), vec![FailureKind::Data]);
    session.quit();
}

#[test]
fn cases_from_continued_runs_only_the_remaining_cases_after_the_same_keys() {
    let project = Project::new();
    let mut session = project.tests(
        "function rows(): array { return ['a' => [1], 'b' => [2], 'c' => [3]]; }\n\
         #[Test] #[CasesFrom('rows')] function each(int $v): void { file_put_contents('ran', (string) $v, FILE_APPEND); assert_true(true); }\n",
    );

    let replies = session.run(again("each", "rows", &["a", "b", "c"], &[2]));

    let Reply::Cases { labels, .. } = &replies[0] else {
        panic!("{replies:?}");
    };
    assert_eq!(labels, &vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);
    let results: Vec<&CaseResult> = replies[1..]
        .iter()
        .map(|reply| match reply {
            Reply::Result(result) => result,
            reply => panic!("{reply:?}"),
        })
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].case, Some(2));
    assert_eq!(results[0].failures, Vec::new());
    assert_eq!(
        fs::read_to_string(project.dir.path().join("ran")).unwrap(),
        "3"
    );
    session.quit();
}

#[test]
fn cases_from_continued_after_other_keys_fails_the_remaining_cases_without_running_them() {
    let project = Project::new();
    let mut session = project.tests(
        "function rows(): array { return ['x' => [1], 'y' => [2], 'z' => [3]]; }\n\
         #[Test] #[CasesFrom('rows')] function each(int $v): void { touch('ran'); assert_true(true); }\n",
    );

    let replies = session.run(again("each", "rows", &["a", "b", "c"], &[1, 2]));

    let results: Vec<&CaseResult> = replies
        .iter()
        .map(|reply| match reply {
            Reply::Result(result) => result,
            reply => panic!("{reply:?}"),
        })
        .collect();
    assert_eq!(
        results.iter().map(|r| r.case).collect::<Vec<_>>(),
        vec![Some(1), Some(2)]
    );
    for result in &results {
        assert_eq!(kinds(result), vec![FailureKind::Data], "{result:?}");
        assert!(result.failures[0].place.is_some(), "{result:?}");
    }
    assert!(!project.dir.path().join("ran").exists());
    session.quit();
}
