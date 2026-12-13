use super::*;

#[test]
fn before_each_functions_run_in_order_before_the_body_and_cleanups_in_reverse_after() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         #[BeforeEach] function first(): void {{ Log::$entries[] = 'first'; cleanup(static function () {{ Log::$entries[] = 'cleanup first'; }}); }}\n\
         #[BeforeEach] function second(): void {{ Log::$entries[] = 'second'; }}\n\
         #[Test] function body(): void {{ Log::$entries[] = 'body'; cleanup(static function () {{ Log::$entries[] = 'cleanup A'; }}); cleanup(static function () {{ Log::$entries[] = 'cleanup B'; }}); assert_no_exception(); }}\n\
         #[Test] function check(): void {{ assert_eq(['first', 'second', 'body', 'cleanup B', 'cleanup A', 'cleanup first'], Log::$entries); }}\n"
    ));

    let body = session.result(with_before_each("body", &["first", "second"]));
    let check = session.result(test("check"));

    assert_eq!(body.failures, Vec::new());
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    session.quit();
}

#[test]
fn exception_in_before_each_skips_the_rest_and_the_body_but_runs_cleanups() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         #[BeforeEach] function first(): void {{ cleanup(static function () {{ Log::$entries[] = 'cleanup'; }}); throw new \\RuntimeException('前準備'); }}\n\
         #[BeforeEach] function second(): void {{ Log::$entries[] = 'second'; }}\n\
         #[Test] function body(): void {{ Log::$entries[] = 'body'; assert_true(true); }}\n\
         #[Test] function check(): void {{ assert_eq(['cleanup'], Log::$entries); }}\n"
    ));

    let body = session.result(with_before_each("body", &["first", "second"]));
    let check = session.result(test("check"));

    assert_eq!(kinds(&body), vec![FailureKind::Setup]);
    assert!(message(&body.failures[0]).contains("前準備"));
    assert!(body.failures[0].place.is_some());
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    session.quit();
}

#[test]
fn assertion_failure_in_before_each_is_a_setup_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "#[BeforeEach] function setup(): void { assert_eq(1, 2); }\n#[Test] function body(): void { assert_true(true); }\n",
    );

    let result = session.result(with_before_each("body", &["setup"]));

    assert_eq!(kinds(&result), vec![FailureKind::Setup]);
    session.quit();
}

#[test]
fn exception_in_the_body_still_runs_the_cleanups_registered_before_it() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         #[Test] function body(): void {{ cleanup(static function () {{ Log::$entries[] = 'cleanup'; }}); throw new \\LogicException('本体'); }}\n\
         #[Test] function check(): void {{ assert_eq(['cleanup'], Log::$entries); }}\n"
    ));

    let body = session.result(test("body"));
    let check = session.result(test("check"));

    assert_eq!(kinds(&body), vec![FailureKind::Exception]);
    let failure = &body.failures[0];
    assert!(message(failure).contains("LogicException") && message(failure).contains("本体"));
    assert!(failure.trace.is_some());
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    session.quit();
}

#[test]
fn error_thrown_by_the_body_is_an_exception_failure() {
    let project = Project::new();
    let mut session = project.tests("#[Test] function type_error(): void { strlen([]); }\n");

    let result = session.result(test("type_error"));

    assert_eq!(kinds(&result), vec![FailureKind::Exception]);
    assert!(message(&result.failures[0]).contains("TypeError"));
    session.quit();
}

#[test]
fn every_cleanup_runs_even_when_some_throw_and_each_is_a_cleanup_failure() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         #[Test] function body(): void {{\n\
           cleanup(static function () {{ Log::$entries[] = 'A'; }});\n\
           cleanup(static function () {{ throw new \\RuntimeException('B'); }});\n\
           cleanup(static function () {{ assert_eq(1, 2); }});\n\
           assert_true(true);\n\
         }}\n\
         #[Test] function check(): void {{ assert_eq(['A'], Log::$entries); }}\n"
    ));

    let body = session.result(test("body"));
    let check = session.result(test("check"));

    assert_eq!(
        kinds(&body),
        vec![FailureKind::Cleanup, FailureKind::Cleanup]
    );
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    session.quit();
}

#[test]
fn failures_of_several_kinds_are_returned_in_the_order_they_happened() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function many(): void {\n\
           cleanup(static function () { throw new \\RuntimeException('片付け'); });\n\
           $a = [];\n\
           $a['missing'];\n\
           try { assert_eq(1, 2); } catch (\\Throwable) {}\n\
           throw new \\LogicException('本体');\n\
         }\n",
    );

    let result = session.result(test("many"));

    assert_eq!(
        kinds(&result),
        vec![
            FailureKind::Warning,
            FailureKind::Assertion,
            FailureKind::Exception,
            FailureKind::Cleanup
        ]
    );
    session.quit();
}

#[test]
fn caught_assertion_failure_makes_the_test_fail() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function swallowed(): void { try { assert_eq(1, 2); } catch (\\Throwable) {} }\n",
    );

    let result = session.result(test("swallowed"));

    assert_eq!(kinds(&result), vec![FailureKind::Assertion]);
    session.quit();
}

#[test]
fn test_without_assertions_is_a_no_assertion_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "#[BeforeEach] function setup(): void { assert_true(true); cleanup(static fn () => assert_true(true)); }\n\
         #[Test] function empty_body(): void {}\n\
         #[Test] function only_no_exception(): void { \\Ptest\\assert_no_exception(); }\n\
         #[Test] function in_a_helper(): void { helper(); }\n\
         function helper(): void { assert_true(true); }\n",
    );

    let empty = session.result(with_before_each("empty_body", &["setup"]));
    let no_exception = session.result(test("only_no_exception"));
    let helper = session.result(test("in_a_helper"));

    assert_eq!(kinds(&empty), vec![FailureKind::NoAssertion]);
    assert_eq!(empty.failures[0].place, None);
    assert_eq!(no_exception.failures, Vec::new());
    assert_eq!(helper.failures, Vec::new());
    session.quit();
}

#[test]
fn no_assertion_is_given_only_when_there_is_no_other_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function warns(): void { $a = []; $a['x']; }\n\
         #[Test] function throws(): void { throw new \\RuntimeException('x'); }\n",
    );

    let warns = session.result(test("warns"));
    let throws = session.result(test("throws"));

    assert_eq!(kinds(&warns), vec![FailureKind::Warning]);
    assert_eq!(kinds(&throws), vec![FailureKind::Exception]);
    session.quit();
}

#[test]
fn assertion_failure_is_recorded_even_when_turning_the_values_into_text_throws() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Odd extends \\DateTimeImmutable { public function format(string $f): string { throw new \\RuntimeException('format'); } }\n\
         #[Test] function t(): void { try { \\Ptest\\assert_same(new Odd('2020-01-01'), new Odd('2020-01-01')); } catch (\\Throwable) {} }\n",
    );

    let result = session.result(test("t"));

    assert_eq!(kinds(&result), vec![FailureKind::Assertion], "{result:?}");
    session.quit();
}

#[test]
fn builtin_values_with_different_contents_are_not_equal_and_equal_ones_are() {
    let project = Project::new();
    let mut session = project.tests(BUILTIN_PAIRS);

    let different = session.run(from("compare", "different"));
    let equal = session.run(from("compare", "equal"));

    let summary = |replies: &[Reply]| -> Vec<(String, Vec<FailureKind>)> {
        let Some(Reply::Cases { labels, .. }) = replies.first() else {
            panic!("{replies:?}");
        };
        replies[1..]
            .iter()
            .map(|reply| match reply {
                Reply::Result(result) => (
                    String::from_utf8_lossy(&labels[result.case.expect("組がある")]).into_owned(),
                    kinds(result),
                ),
                reply => panic!("{reply:?}"),
            })
            .collect()
    };
    let wrong_different: Vec<_> = summary(&different)
        .into_iter()
        .filter(|(_, kinds)| kinds != &vec![FailureKind::Assertion])
        .collect();
    let wrong_equal: Vec<_> = summary(&equal)
        .into_iter()
        .filter(|(_, kinds)| !kinds.is_empty())
        .collect();
    assert_eq!(wrong_different, Vec::new());
    assert_eq!(wrong_equal, Vec::new());
    assert_eq!(session.warnings(), Vec::<&Notice>::new());
    session.quit();
}

#[test]
fn expected_and_actual_of_values_that_are_not_equal_differ() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{BUILTIN_PAIRS}\
         class Base {{ private int $v; public function __construct(int $v) {{ $this->v = $v; }} }}\n\
         final class Kid extends Base {{ private int $v; public function __construct(int $base, int $own) {{ parent::__construct($base); $this->v = $own; }} }}\n\
         function shown(): array {{ return different() + [\n\
             'same private name, parent differs' => [new Kid(1, 5), new Kid(2, 5)],\n\
             'same private name, child differs' => [new Kid(5, 1), new Kid(5, 2)],\n\
             'closures made on the same line' => closures(),\n\
             'resources' => [fopen('php://memory', 'r'), fopen('php://memory', 'r')],\n\
         ]; }}\n\
         function closures(): array {{ $made = []; for ($i = 0; $i < 2; $i++) {{ $made[] = static fn () => $i; }} return $made; }}\n"
    ));

    let replies = session.run(from("compare", "shown"));

    let Some(Reply::Cases { labels, .. }) = replies.first() else {
        panic!("{replies:?}");
    };
    let same_text: Vec<String> = replies[1..]
        .iter()
        .filter_map(|reply| {
            let Reply::Result(result) = reply else {
                panic!("{reply:?}");
            };
            let failure = &result.failures[0];
            // 値の違いがあれば、違いのそれぞれで、両方の値の文字列が違う
            let pairs = match &failure.differences {
                Some(differences) => differences
                    .entries
                    .iter()
                    .map(|d| (d.expected.clone(), d.actual.clone()))
                    .collect(),
                None => vec![(failure.expected.clone(), failure.actual.clone())],
            };
            pairs
                .into_iter()
                .find(|(expected, actual)| expected == actual)
                .map(|(expected, _)| {
                    format!(
                        "{}: {}",
                        String::from_utf8_lossy(&labels[result.case.expect("組がある")]),
                        String::from_utf8_lossy(expected.as_deref().unwrap_or_default())
                    )
                })
        })
        .collect();
    assert_eq!(same_text, Vec::<String>::new());
    session.quit();
}
