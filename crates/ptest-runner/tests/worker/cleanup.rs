use super::*;

/// デストラクタの動きごとに、`holder`(`Loop` を残す文。`%` を動きに置き換える)を実行するテストの結果と、
/// その次のテストの結果。`echo` のテストは、出力を見るために本体で失敗させる。
fn left_loops(holder: &str) -> Vec<(&'static str, CaseResult, CaseResult)> {
    ["fail", "throw", "warn", "echo"]
        .into_iter()
        .map(|action| {
            let project = Project::new();
            let leave = holder.replace('%', action);
            let end = if action == "echo" {
                "fail('body');"
            } else {
                "assert_true(true);"
            };
            let mut session = project.tests(&format!(
                "{SELF_LOOP}\
                 #[Test] function leaves(): void {{ {leave} {end} }}\n\
                 #[Test] function next(): void {{ assert_true(true); }}\n"
            ));
            let leaves = session.result(test("leaves"));
            let next = session.result(test("next"));
            session.quit();
            (action, leaves, next)
        })
        .collect()
}

/// `left_loops` の結果が、デストラクタの動きをそのテストの結果と出力にし、次のテストを成功させていること。
fn assert_destructors_belong_to_the_test(results: &[(&str, CaseResult, CaseResult)]) {
    for (action, leaves, next) in results {
        let expected = match *action {
            "fail" | "throw" => vec![FailureKind::Cleanup],
            "warn" => vec![FailureKind::Warning],
            _ => vec![FailureKind::Assertion],
        };
        assert_eq!(kinds(leaves), expected, "{action}: {leaves:?}");
        if *action == "echo" {
            assert_eq!(leaves.output, b"from destructor", "{action}: {leaves:?}");
        }
        assert_eq!(next.failures, Vec::new(), "{action}: {next:?}");
    }
}

#[test]
fn exception_from_the_destructor_of_a_context_value_is_a_cleanup_failure_and_the_next_test_runs() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{THROWS_ON_DESTRUCT}\
         #[Test] function holds(): void {{ context(Bomb::class); assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let holds = session.result(test("holds"));
    let next = session.result(test("next"));

    assert_eq!(kinds(&holds), vec![FailureKind::Cleanup], "{holds:?}");
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn warning_and_output_from_the_destructor_of_a_context_value_belong_to_the_test() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Warns { public function __destruct() { echo 'from destructor'; $a = []; $a['missing']; } }\n\
         #[Test] function holds(): void { context(Warns::class); assert_true(true); }\n",
    );

    let holds = session.result(test("holds"));

    assert_eq!(kinds(&holds), vec![FailureKind::Warning], "{holds:?}");
    assert!(
        String::from_utf8_lossy(&holds.output).contains("from destructor"),
        "{holds:?}"
    );
    assert!(
        session.notices.iter().all(|n| n.in_test),
        "{:?}",
        session.notices
    );
    session.quit();
    assert!(!project.worker_output().contains("from destructor"));
}

#[test]
fn exception_from_the_destructor_of_a_cleanup_closure_or_a_case_value_is_a_cleanup_failure_of_that_test()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{THROWS_ON_DESTRUCT}\
         #[Test] function in_cleanup(): void {{ $held = new Bomb(); cleanup(static function () use ($held): void {{}}); assert_true(true); }}\n\
         function rows(): array {{ return [[new Bomb()], [new Bomb()]]; }}\n\
         #[Test] #[CasesFrom('rows')] function from_rows(Bomb $value): void {{ assert_true(true); }}\n\
         #[Test] #[Cases([[new Bomb()], [new Bomb()]])] function listed_rows(Bomb $value): void {{ assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let in_cleanup = session.result(test("in_cleanup"));
    let from_rows = session.results(from("from_rows", "rows"));
    let listed_rows = session.results(listed("listed_rows", &["0", "1"], &[0, 1]));
    let next = session.result(test("next"));

    assert_eq!(
        kinds(&in_cleanup),
        vec![FailureKind::Cleanup],
        "{in_cleanup:?}"
    );
    for result in from_rows.iter().chain(&listed_rows) {
        assert_eq!(kinds(result), vec![FailureKind::Cleanup], "{result:?}");
    }
    assert_eq!((from_rows.len(), listed_rows.len()), (2, 2));
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn exception_thrown_by_a_cleanup_whose_release_throws_is_a_cleanup_failure_and_the_next_test_runs()
{
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{THROWS_ON_DESTRUCT}\
         final class Carrying extends \\RuntimeException {{ public ?Bomb $bomb = null; }}\n\
         #[Test] function throws_in_cleanup(): void {{ cleanup(static function (): void {{ $e = new Carrying('cleanup'); $e->bomb = new Bomb(); throw $e; }}); assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let throws = session.result(test("throws_in_cleanup"));
    let next = session.result(test("next"));

    assert!(
        !kinds(&throws).is_empty() && kinds(&throws).iter().all(|k| *k == FailureKind::Cleanup),
        "{throws:?}"
    );
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn cleanup_registered_while_the_test_state_is_released_is_a_cleanup_failure_and_the_next_test_runs()
{
    let project = Project::new();
    let mut session = project.tests(
        "final class Registers { public function __destruct() { cleanup(static function (): void {}); } }\n\
         #[Test] function from_context(): void { context(Registers::class); assert_true(true); }\n\
         #[Test] #[Cases([[new Registers()]])] function from_case(Registers $value): void { assert_true(true); }\n\
         #[Test] function next(): void { assert_true(true); }\n",
    );

    let from_context = session.result(test("from_context"));
    let from_case = session.results(listed("from_case", &["0"], &[0]));
    let next = session.result(test("next"));

    assert_eq!(
        kinds(&from_context),
        vec![FailureKind::Cleanup],
        "{from_context:?}"
    );
    assert_eq!(from_case.len(), 1, "{from_case:?}");
    assert_eq!(
        kinds(&from_case[0]),
        vec![FailureKind::Cleanup],
        "{from_case:?}"
    );
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn context_requested_while_the_test_state_is_released_is_a_cleanup_failure_and_creates_nothing() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Late { public static int $made = 0; public function __construct() { self::$made++; } public function __destruct() { throw new \\RuntimeException('destructor'); } }\n\
         final class Requests { public function __destruct() { context(Late::class); } }\n\
         #[Test] function requests(): void { context(Requests::class); assert_true(true); }\n\
         #[Test] function none_made(): void { assert_eq(0, Late::$made); }\n",
    );

    let requests = session.result(test("requests"));
    let none_made = session.result(test("none_made"));

    assert_eq!(kinds(&requests), vec![FailureKind::Cleanup], "{requests:?}");
    assert_eq!(none_made.failures, Vec::new(), "{none_made:?}");
    session.quit();
}

#[test]
fn cleanup_and_context_called_from_a_registered_cleanup_still_work() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Box { public int $value = 0; }\n\
         final class Log { public static array $entries = []; }\n\
         #[Test] function registers(): void { context(Box::class)->value = 7; cleanup(static function (): void { Log::$entries[] = context(Box::class)->value; cleanup(static function (): void { Log::$entries[] = 'nested'; }); }); assert_true(true); }\n\
         #[Test] function order(): void { assert_eq([7, 'nested'], Log::$entries); }\n",
    );

    let registers = session.result(test("registers"));
    let order = session.result(test("order"));

    assert_eq!(registers.failures, Vec::new(), "{registers:?}");
    assert_eq!(order.failures, Vec::new(), "{order:?}");
    session.quit();
}

#[test]
fn exception_from_the_destructor_of_an_error_handler_left_by_the_test_is_a_failure_of_that_test() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{CALLABLE_THROWS_ON_DESTRUCT}\
         #[Test] function leaves_handler(): void {{ set_error_handler(new Handler()); assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let leaves = session.result(test("leaves_handler"));
    let next = session.result(test("next"));

    assert_eq!(kinds(&leaves), vec![FailureKind::Cleanup], "{leaves:?}");
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn exception_from_the_destructor_of_an_output_callback_left_by_the_test_is_a_failure_of_that_test()
{
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{CALLABLE_THROWS_ON_DESTRUCT}\
         #[Test] function leaves_buffer(): void {{ ob_start(new Handler()); assert_true(true); }}\n\
         #[Test] function next(): void {{ echo 'next output'; fail('x'); }}\n"
    ));

    let leaves = session.result(test("leaves_buffer"));
    let next = session.result(test("next"));

    assert_eq!(kinds(&leaves), vec![FailureKind::Cleanup], "{leaves:?}");
    assert_eq!(kinds(&next), vec![FailureKind::Assertion], "{next:?}");
    assert_eq!(next.output, b"next output", "{next:?}");
    session.quit();
}

#[test]
fn exception_from_the_destructor_of_a_case_not_selected_is_reported_outside_the_test_and_the_run_continues()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{NAMED_THROWS_ON_DESTRUCT}\
         #[Test] #[Cases(['a' => [1], 'b' => [new Named('not selected')]])] function listed_rows(mixed $value): void {{ assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let listed_rows = session.results(listed("listed_rows", &["a", "b"], &[0]));
    let next = session.result(test("next"));

    assert_eq!(listed_rows.len(), 1, "{listed_rows:?}");
    assert_eq!(listed_rows[0].failures, Vec::new(), "{listed_rows:?}");
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
    assert!(
        project.worker_output().contains("not selected"),
        "{}",
        project.worker_output()
    );
}

#[test]
fn exception_from_the_destructor_of_a_case_whose_size_does_not_fit_is_reported_outside_the_test_and_the_run_continues()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{NAMED_THROWS_ON_DESTRUCT}\
         function rows(): array {{ return [[1], [new Named('does not fit'), 2]]; }}\n\
         #[Test] #[CasesFrom('rows')] function from_rows(mixed $value): void {{ assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let from_rows = session.results(from("from_rows", "rows"));
    let next = session.result(test("next"));

    assert_eq!(
        from_rows.iter().map(kinds).collect::<Vec<_>>(),
        vec![vec![], vec![FailureKind::Data]],
        "{from_rows:?}"
    );
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
    assert!(
        project.worker_output().contains("does not fit"),
        "{}",
        project.worker_output()
    );
}

#[test]
fn exception_from_the_destructor_of_cases_read_before_a_wrong_one_is_reported_outside_the_test_and_the_run_continues()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{NAMED_THROWS_ON_DESTRUCT}\
         function rows(): array {{ return [[new Named('read before')], 'not a case']; }}\n\
         #[Test] #[CasesFrom('rows')] function from_rows(mixed $value): void {{ assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let from_rows = session.results(from("from_rows", "rows"));
    let next = session.result(test("next"));

    assert_eq!(
        from_rows.iter().map(kinds).collect::<Vec<_>>(),
        vec![vec![FailureKind::Data]],
        "{from_rows:?}"
    );
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
    assert!(
        project.worker_output().contains("read before"),
        "{}",
        project.worker_output()
    );
}

#[test]
fn exception_from_the_destructor_of_values_a_generator_yielded_before_a_wrong_case_is_reported_outside_the_test_and_the_run_continues()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{NAMED_THROWS_ON_DESTRUCT}\
         function rows(): \\Generator {{ yield [new Named('read before')]; yield new Named('not a case'); }}\n\
         #[Test] #[CasesFrom('rows')] function from_rows(mixed $value): void {{ assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let from_rows = session.results(from("from_rows", "rows"));
    let next = session.result(test("next"));

    assert_eq!(
        from_rows.iter().map(kinds).collect::<Vec<_>>(),
        vec![vec![FailureKind::Data]],
        "{from_rows:?}"
    );
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
    assert!(
        project.worker_output().contains("not a case"),
        "{}",
        project.worker_output()
    );
}

#[test]
fn destructor_of_an_object_pointing_to_itself_left_by_a_test_belongs_to_that_test() {
    assert_destructors_belong_to_the_test(&left_loops("new Loop('%');"));
}

#[test]
fn destructor_of_an_object_pointing_to_itself_held_only_by_an_error_handler_left_by_a_test_belongs_to_that_test()
 {
    assert_destructors_belong_to_the_test(&left_loops("set_error_handler(new Loop('%'));"));
}

#[test]
fn destructor_of_an_object_pointing_to_itself_held_only_by_an_output_callback_left_by_a_test_belongs_to_that_test()
 {
    assert_destructors_belong_to_the_test(&left_loops("ob_start(new Loop('%'));"));
}

#[test]
fn two_destructors_that_throw_in_one_collection_are_one_cleanup_failure() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{SELF_LOOP}\
         #[Test] function leaves(): void {{ new Loop('throw'); new Loop('throw'); assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let leaves = session.result(test("leaves"));
    let next = session.result(test("next"));

    assert_eq!(kinds(&leaves), vec![FailureKind::Cleanup], "{leaves:?}");
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn destructor_that_makes_a_new_cycle_on_every_collection_is_a_harness_failure_that_asks_for_a_restart()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{BREEDER}\
         #[Test] function breeds(): void {{ new Breeder(); fail('body'); }}\n"
    ));

    let breeds = session.restarting_result(test("breeds"));

    assert_eq!(
        kinds(&breeds),
        vec![FailureKind::Assertion, FailureKind::Harness],
        "{breeds:?}"
    );
    let harness = &breeds.failures[1];
    assert_eq!(harness.place, None, "{harness:?}");
    assert!(message(harness).contains("cycle collection"), "{harness:?}");
    session.quit();
}
