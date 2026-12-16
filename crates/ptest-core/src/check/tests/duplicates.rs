use super::*;

#[test]
fn file_that_cannot_be_parsed_is_a_syntax_error_with_file_and_line() {
    let project = Project::new().file("tests/broken.php", "<?php\n\n$a = ;\n");

    let problems = project.problems();

    assert_eq!(kinds(&problems), vec![ProblemKind::Syntax]);
    assert_eq!(problems[0].locations, vec![at("tests/broken.php", 3)]);
}

#[test]
fn functions_with_the_same_name_are_a_duplicate_with_both_locations() {
    let project = Project::new()
        .file(
            "tests/a.php",
            "<?php\nnamespace Tests;\nfunction setup(): void {}\n",
        )
        .file(
            "tests/b.php",
            "<?php\nnamespace Tests;\n\nfunction setup(): void {}\n",
        );

    let problems = project.problems();

    assert_eq!(kinds(&problems), vec![ProblemKind::DuplicateName]);
    assert_eq!(
        problems[0].locations,
        vec![at("tests/a.php", 3), at("tests/b.php", 4)]
    );
    assert!(problems[0].message.contains("namespace"), "{problems:?}");
}

#[test]
fn same_function_name_in_different_namespaces_is_not_a_duplicate() {
    let project = Project::new()
        .file(
            "tests/a.php",
            "<?php\nnamespace A;\nfunction setup(): void {}\n",
        )
        .file(
            "tests/b.php",
            "<?php\nnamespace B;\nfunction setup(): void {}\n",
        );

    assert!(project.check(&[], None).is_ok());
}

#[test]
fn function_and_class_with_the_same_name_are_not_a_duplicate() {
    let project = Project::new()
        .file("tests/a.php", "<?php\nfunction money(): void {}\n")
        .file("tests/b.php", "<?php\nclass Money {}\n");

    assert!(project.check(&[], None).is_ok());
}

#[test]
fn class_and_enum_with_the_same_name_are_a_duplicate() {
    let project = Project::new()
        .file("tests/a.php", "<?php\nnamespace T;\nclass Status {}\n")
        .file("tests/b.php", "<?php\nnamespace T;\nenum Status {}\n");

    assert_eq!(kinds(&project.problems()), vec![ProblemKind::DuplicateName]);
}

#[test]
fn names_differing_only_in_case_are_a_duplicate() {
    let project = Project::new()
        .file("tests/a.php", "<?php\nfunction foo(): void {}\n")
        .file("tests/b.php", "<?php\nfunction Foo(): void {}\n");

    assert_eq!(kinds(&project.problems()), vec![ProblemKind::DuplicateName]);
}

#[test]
fn functions_in_top_level_if_blocks_are_checked_for_duplicates() {
    let project = Project::new()
        .file(
            "tests/a.php",
            "<?php\nif (!function_exists('h')) {\n    function h(): void {}\n}\n",
        )
        .file(
            "tests/b.php",
            "<?php\nif (!function_exists('h')) {\n    function h(): void {}\n}\n",
        );

    assert_eq!(kinds(&project.problems()), vec![ProblemKind::DuplicateName]);
}

#[test]
fn functions_inside_function_bodies_are_not_checked_for_duplicates() {
    let project = Project::new()
        .file(
            "tests/a.php",
            "<?php\nfunction a(): void { function h(): void {} }\n",
        )
        .file(
            "tests/b.php",
            "<?php\nfunction b(): void { function h(): void {} }\n",
        );

    assert!(project.check(&[], None).is_ok());
}

const TEST: &str = "<?php\nuse Ptest\\Test;\n#[Test] function t(): void {}\n";

#[test]
fn function_in_tests_and_in_sources_is_a_duplicate_with_both_locations() {
    let project = Project::new()
        .file("tests/a.php", TEST)
        .file("tests/b.php", "<?php\nfunction helper(): void {}\n")
        .file("src/helpers.php", "<?php\n\nfunction HELPER(): void {}\n");

    let problems = project.check_with_sources(&["src"]).unwrap_err();

    assert_eq!(kinds(&problems), vec![ProblemKind::DuplicateName]);
    assert_eq!(
        problems[0].locations,
        vec![at("tests/b.php", 2), at("src/helpers.php", 3)]
    );
    assert!(problems[0].message.contains("sources"), "{problems:?}");
}

#[test]
fn class_in_tests_and_in_sources_is_a_duplicate() {
    let project = Project::new()
        .file("tests/a.php", "<?php\nnamespace App;\nclass Clock {}\n")
        .file("src/Clock.php", "<?php\nnamespace App;\nenum Clock {}\n");

    let problems = project.check_with_sources(&["src"]).unwrap_err();

    assert_eq!(kinds(&problems), vec![ProblemKind::DuplicateName]);
}

#[test]
fn function_in_a_source_file_that_is_not_utf8_is_checked_for_duplicates() {
    let project = Project::new().file("tests/a.php", "<?php\nfunction helper(): void {}\n");
    fs::create_dir_all(project.root().join("src")).unwrap();
    fs::write(
        project.root().join("src/latin1.php"),
        b"<?php\n// caf\xE9\nfunction helper(): void {}\n",
    )
    .unwrap();

    let problems = project.check_with_sources(&["src"]).unwrap_err();

    assert_eq!(kinds(&problems), vec![ProblemKind::DuplicateName]);
    assert_eq!(
        problems[0].locations,
        vec![at("tests/a.php", 2), at("src/latin1.php", 3)]
    );
}

#[test]
fn duplicates_only_within_sources_are_not_checked() {
    let project = Project::new()
        .file("tests/a.php", TEST)
        .file(
            "src/a.php",
            "<?php\nif (true) { function polyfill(): void {} }\n",
        )
        .file("src/b.php", "<?php\nfunction polyfill(): void {}\n");

    assert_eq!(
        project.check_with_sources(&["src"]),
        Ok(vec!["t".to_owned()])
    );
}

#[test]
fn source_files_that_cannot_be_parsed_and_missing_sources_are_not_errors() {
    let project = Project::new()
        .file("tests/a.php", TEST)
        .file("src/broken.php", "<?php\nfunction f( {\n")
        .file("src/short.php", "<? function t(): void {}\n");

    assert_eq!(
        project.check_with_sources(&["src", "missing"]),
        Ok(vec!["t".to_owned()])
    );
}

#[test]
fn sources_containing_the_test_directory_do_not_duplicate_test_files() {
    let project = Project::new()
        .file("tests/a.php", TEST)
        .file("vendor/lib.php", "<?php\nfunction t(): void {}\n")
        .file(".ptest/copy.php", "<?php\nfunction t(): void {}\n");

    assert_eq!(project.check_with_sources(&["."]), Ok(vec!["t".to_owned()]));
}

#[test]
fn duplicate_in_the_same_file_is_reported() {
    let project = Project::new().file(
        "tests/a.php",
        "<?php\nfunction twice(): void {}\nfunction twice(): void {}\n",
    );

    let problems = project.problems();

    assert_eq!(
        problems[0].locations,
        vec![at("tests/a.php", 2), at("tests/a.php", 3)]
    );
}

#[test]
fn file_with_a_syntax_error_is_left_out_of_other_checks() {
    let project = Project::new()
        .file("tests/a.php", "<?php\nfunction same(): void {}\n$x = ;\n")
        .file("tests/b.php", "<?php\nfunction same(): void {}\n");

    assert_eq!(kinds(&project.problems()), vec![ProblemKind::Syntax]);
}

#[test]
fn two_problems_are_both_reported() {
    let project = Project::new()
        .file("tests/a.php", "<?php\n$x = ;\n")
        .file("tests/b.php", "<?php\nfunction d(): void {}\n")
        .file("tests/c.php", "<?php\nfunction d(): void {}\n");

    assert_eq!(
        kinds(&project.problems()),
        vec![ProblemKind::Syntax, ProblemKind::DuplicateName]
    );
}
