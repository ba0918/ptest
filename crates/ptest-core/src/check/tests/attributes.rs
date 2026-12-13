use super::*;

fn attribute_problems(body: &str) -> Vec<Problem> {
    let project = Project::new().file("tests/t.php", &format!("{TEST_USE}{body}"));
    let problems = project.problems();
    assert!(
        problems.iter().all(|p| p.kind == ProblemKind::Attribute),
        "{problems:?}"
    );
    problems
}

fn assert_attribute_error(body: &str) {
    let problems = attribute_problems(body);
    assert_eq!(problems.len(), 1, "{problems:?}");
}

#[test]
fn attribute_error_has_the_file_and_line_of_the_attribute() {
    let problems =
        attribute_problems("class C {\n    #[Test]\n    public function m(): void {}\n}\n");

    assert_eq!(problems[0].locations, vec![at("tests/t.php", 4)]);
}

#[test]
fn test_on_a_method_is_an_attribute_error() {
    assert_attribute_error("class C { #[Test] public function m(): void {} }\n");
}

#[test]
fn test_on_a_closure_is_an_attribute_error() {
    assert_attribute_error("$f = #[Test] function (): void {};\n");
}

#[test]
fn before_each_on_a_method_is_an_attribute_error() {
    assert_attribute_error(
        "#[Test] function t(): void {}\nclass C { #[BeforeEach] public function m(): void {} }\n",
    );
}

#[test]
fn test_on_a_function_inside_a_block_is_an_attribute_error() {
    assert_attribute_error("if (true) {\n    #[Test] function t(): void {}\n}\n");
}

#[test]
fn test_and_before_each_on_one_function_is_an_attribute_error() {
    assert_attribute_error("#[Test, BeforeEach] function t(): void {}\n");
}

#[test]
fn before_each_taking_arguments_is_an_attribute_error() {
    assert_attribute_error(
        "#[Test] function t(): void {}\n#[BeforeEach] function setup(int $a): void {}\n",
    );
}

#[test]
fn before_each_in_a_file_without_tests_is_an_attribute_error() {
    assert_attribute_error("#[BeforeEach] function setup(): void {}\n");
}

#[test]
fn cases_and_cases_from_on_one_test_is_an_attribute_error() {
    assert_attribute_error(
        "#[Test, Cases([[1]]), CasesFrom('data')] function t(int $a): void {}\n",
    );
}

#[test]
fn the_same_attribute_twice_is_an_attribute_error() {
    assert_attribute_error("#[Test, Test] function t(): void {}\n");
    assert_attribute_error("#[Test, Skip('a'), Skip('b')] function t(): void {}\n");
}

#[test]
fn skip_without_a_reason_is_an_attribute_error() {
    assert_attribute_error("#[Test, Skip] function t(): void {}\n");
    assert_attribute_error("#[Test, Skip('')] function t(): void {}\n");
    assert_attribute_error("#[Test, Skip('  ')] function t(): void {}\n");
}

#[test]
fn modifier_attributes_on_a_function_without_test_are_attribute_errors() {
    for attribute in [
        "Cases([[1]])",
        "CasesFrom('data')",
        "Throws(\\RuntimeException::class)",
        "Skip('why')",
        "Isolated",
    ] {
        let problems = attribute_problems(&format!(
            "#[Test] function t(): void {{}}\n#[{attribute}] function not_a_test(int $a): void {{}}\n"
        ));
        assert_eq!(problems.len(), 1, "{attribute}: {problems:?}");
    }
}

#[test]
fn arguments_that_are_not_writable_expressions_are_attribute_errors() {
    for attribute in [
        "Test(self::NAME)",
        "Test(NAME)",
        "Test('a' . 'b')",
        "Test(name: 'named')",
        "Test, Skip(REASON)",
        "Test, Throws('RuntimeException')",
        "Test, CasesFrom(DATA)",
        "Test, Cases(DATA)",
        "Test, Cases([DATA])",
        "Test, Cases([...DATA])",
        "Test, Cases([KEY => [1]])",
        "Test, Isolated(true)",
    ] {
        let params = if attribute.contains("Cases") {
            "int $a"
        } else {
            ""
        };
        let problems =
            attribute_problems(&format!("#[{attribute}] function t({params}): void {{}}\n"));
        assert_eq!(problems.len(), 1, "{attribute}: {problems:?}");
    }
}

#[test]
fn writable_arguments_are_accepted() {
    let project = Project::new().file(
            "tests/t.php",
            &format!(
                "{TEST_USE}#[Test('表示名'), Skip(<<<'EOT'\n理由\nEOT), Throws(\\RuntimeException::class), Isolated]\nfunction t(): void {{}}\n#[Test, Cases([[new \\ArrayObject([]), 1 + 2], 'k' => [PHP_INT_MAX, [1, 2]]])]\nfunction c($a, $b): void {{}}\n"
            ),
        );

    assert!(
        project.check(&[], None).is_ok(),
        "{:?}",
        project.check(&[], None)
    );
}

#[test]
fn cases_without_any_case_is_an_attribute_error() {
    assert_attribute_error("#[Test, Cases([])] function t(int $a): void {}\n");
}

#[test]
fn repeated_string_key_in_cases_is_an_attribute_error() {
    assert_attribute_error(
        "#[Test, Cases(['a' => [1], 'a' => [2]])] function t(int $a): void {}\n",
    );
}

#[test]
fn repeated_explicit_integer_key_in_cases_is_an_attribute_error() {
    assert_attribute_error("#[Test, Cases([0 => [1], 0 => [2]])] function t(int $a): void {}\n");
}

#[test]
fn keys_php_treats_as_the_same_are_an_attribute_error() {
    assert_attribute_error("#[Test, Cases([[1], 0 => [2]])] function t(int $a): void {}\n");
    assert_attribute_error("#[Test, Cases([1 => [1], '1' => [2]])] function t(int $a): void {}\n");
    assert_attribute_error(
        "#[Test, Cases([5 => [1], [2], 6 => [3]])] function t(int $a): void {}\n",
    );
}

#[test]
fn distinct_keys_in_cases_are_accepted() {
    let project = Project::new().file(
            "tests/t.php",
            &format!(
                "{TEST_USE}#[Test, Cases([[1], 5 => [2], [3], '01' => [4], 'a' => [5], -1 => [6], [7]])] function t(int $a): void {{}}\n"
            ),
        );

    assert_eq!(project.check(&[], None).map(|ids| ids.len()), Ok(7));
}

#[test]
fn case_with_the_wrong_number_of_elements_is_an_attribute_error() {
    assert_attribute_error("#[Test, Cases([[1]])] function t(int $a, int $b): void {}\n");
    assert_attribute_error("#[Test, Cases([[1, 2, 3]])] function t(int $a, int $b): void {}\n");
}

#[test]
fn keyed_element_in_a_case_is_an_attribute_error_at_the_cases_attribute() {
    for case in ["[0 => 1, 0 => 2]", "['a' => 1, 'b' => 2]", "[1, 'b' => 2]"] {
        let problems = attribute_problems(&format!(
            "#[Test]\n#[Cases([{case}])]\nfunction t($a, $b): void {{}}\n"
        ));

        assert_eq!(problems.len(), 1, "{case}: {problems:?}");
        assert_eq!(problems[0].locations, vec![at("tests/t.php", 4)], "{case}");
    }
}

#[test]
fn attribute_value_that_is_not_utf8_is_an_attribute_error_at_the_attribute() {
    let header: &[u8] = b"<?php\nuse Ptest\\{Cases, CasesFrom, Skip, Test, Throws};\n";
    for body in [
        &b"#[Test(\"caf\\xE9\")]\nfunction t(): void {}\n"[..],
        b"#[Test, Skip(\"\\377\")]\nfunction t(): void {}\n",
        b"#[Test, CasesFrom(\"r\\xE9\")]\nfunction t(int $a): void {}\n",
        b"#[Test, Cases([\"k\\xE9\" => [1]])]\nfunction t(int $a): void {}\n",
        b"#[Test, Cases([\"k\\xE9\" => [1], \"k\\xE8\" => [2]])]\nfunction t(int $a): void {}\n",
    ] {
        let shown = String::from_utf8_lossy(body);
        let project = Project::new().file_bytes(b"tests/t.php", &[header, body].concat());

        let problems = project.problems();

        assert_eq!(
            kinds(&problems),
            vec![ProblemKind::Attribute],
            "{shown}: {problems:?}"
        );
        assert_eq!(problems[0].locations, vec![at("tests/t.php", 3)], "{shown}");
        assert!(
            !problems[0].message.contains('\u{FFFD}'),
            "{shown}: {problems:?}"
        );
    }
}

#[test]
fn case_matching_optional_and_variadic_arguments_is_accepted() {
    let project = Project::new().file(
            "tests/t.php",
            &format!(
                "{TEST_USE}#[Test, Cases([[1], [1, 2]])] function opt(int $a, int $b = 0): void {{}}\n#[Test, Cases([[1], [1, 2, 3, 4]])] function rest(int $a, int ...$r): void {{}}\n"
            ),
        );

    assert!(
        project.check(&[], None).is_ok(),
        "{:?}",
        project.check(&[], None)
    );
}

#[test]
fn test_with_arguments_but_no_cases_is_an_attribute_error() {
    assert_attribute_error("#[Test] function t(int $a): void {}\n");
}

#[test]
fn test_on_a_constant_is_an_attribute_error() {
    assert_attribute_error("#[Test]\nconst X = 1;\n");
}
