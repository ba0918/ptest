use super::*;

fn throwing(function: &str, class: &str) -> TestRequest {
    TestRequest {
        throws: Some(class.to_owned()),
        ..test(function)
    }
}

#[test]
fn throws_test_passes_when_the_class_or_a_subclass_is_thrown() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function throws_it(): void { throw new \\InvalidArgumentException('x'); }\n",
    );

    let exact = session.result(throwing("throws_it", "InvalidArgumentException"));
    let parent = session.result(throwing("throws_it", "LogicException"));

    assert_eq!(exact.failures, Vec::new());
    assert_eq!(parent.failures, Vec::new());
    session.quit();
}

#[test]
fn throws_test_fails_when_nothing_or_another_class_is_thrown() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function nothing(): void {}\n\
         #[Test] function other(): void { throw new \\RuntimeException('別'); }\n",
    );

    let nothing = session.result(throwing("nothing", "InvalidArgumentException"));
    let other = session.result(throwing("other", "InvalidArgumentException"));

    assert_eq!(kinds(&nothing), vec![FailureKind::Exception]);
    assert_eq!(nothing.failures[0].place, None);
    assert_eq!(kinds(&other), vec![FailureKind::Exception]);
    assert!(other.failures[0].place.is_some());
    session.quit();
}

#[test]
fn assertion_failure_is_not_the_exception_a_throws_test_expects() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function fails(): void { assert_eq(1, 2); }\n\
         #[Test] function caught_then_throws(): void { try { assert_eq(1, 2); } catch (\\Throwable) {} throw new \\RuntimeException('期待'); }\n\
         #[Test] function caught_then_nothing(): void { try { assert_eq(1, 2); } catch (\\Throwable) {} }\n",
    );

    let fails = session.result(throwing("fails", "Throwable"));
    let caught_then_throws = session.result(throwing("caught_then_throws", "RuntimeException"));
    let caught_then_nothing = session.result(throwing("caught_then_nothing", "RuntimeException"));

    assert_eq!(kinds(&fails), vec![FailureKind::Assertion]);
    assert_eq!(kinds(&caught_then_throws), vec![FailureKind::Assertion]);
    assert_eq!(kinds(&caught_then_nothing), vec![FailureKind::Assertion]);
    session.quit();
}

#[test]
fn throws_test_without_assertions_is_not_a_no_assertion_failure() {
    let project = Project::new();
    let mut session =
        project.tests("#[Test] function throws_it(): void { throw new \\RuntimeException(); }\n");

    let result = session.result(throwing("throws_it", "RuntimeException"));

    assert_eq!(result.failures, Vec::new());
    session.quit();
}
