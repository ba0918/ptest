use super::*;

fn two_files() -> Project {
    Project::new()
            .file(
                "tests/unit/cart.php",
                &format!("<?php\nnamespace Unit;\n{}#[Test] function cart_total(): void {{}}\n#[Test, Cases(['bulk' => [1], [2]])] function price(int $a): void {{}}\n", &TEST_USE[6..]),
            )
            .file(
                "tests/db/repo.php",
                &format!("<?php\nnamespace Db;\n{}#[Test, CasesFrom('rows')] function saves(int $a): void {{}}\n#[Test] function Cart_loads(): void {{}}\n", &TEST_USE[6..]),
            )
}

fn filter_problem(result: Result<Vec<String>, Vec<Problem>>) -> Problem {
    let problems = result.unwrap_err();
    assert_eq!(kinds(&problems), vec![ProblemKind::Filter], "{problems:?}");
    problems.into_iter().next().unwrap()
}

#[test]
fn path_that_does_not_exist_is_a_filter_error() {
    let project = two_files();

    filter_problem(project.check(&["tests/nope.php"], None));
}

#[test]
fn path_outside_the_test_directories_is_a_filter_error() {
    let project = two_files().file("src/Cart.php", "<?php\n");

    filter_problem(project.check(&["src/Cart.php"], None));
}

#[test]
fn path_selects_the_tests_under_it() {
    let project = two_files();

    assert_eq!(
        project.check(&["tests/unit"], None),
        Ok(vec![
            "Unit\\cart_total".to_owned(),
            "Unit\\price[bulk]".to_owned(),
            "Unit\\price[1]".to_owned(),
        ])
    );
    assert_eq!(
        project
            .check(&["tests/db/repo.php"], None)
            .map(|ids| ids.len()),
        Ok(2)
    );
}

#[test]
fn filter_is_matched_case_sensitively_against_ids() {
    let project = two_files();

    assert_eq!(
        project.check(&[], Some("cart")),
        Ok(vec!["Unit\\cart_total".to_owned()])
    );
}

#[test]
fn filter_matches_the_key_of_a_cases_test() {
    let project = two_files();

    assert_eq!(
        project.check(&[], Some("[bulk]")),
        Ok(vec!["Unit\\price[bulk]".to_owned()])
    );
}

#[test]
fn filter_matches_a_cases_from_test_by_its_id_without_a_key() {
    let project = two_files();

    assert_eq!(
        project.check(&[], Some("saves")),
        Ok(vec!["Db\\saves".to_owned()])
    );
    filter_problem(project.check(&[], Some("saves[")));
}

#[test]
fn only_tests_matching_both_path_and_filter_remain() {
    let project = two_files();

    assert_eq!(
        project.check(&["tests/db"], Some("Cart")),
        Ok(vec!["Db\\Cart_loads".to_owned()])
    );
    filter_problem(project.check(&["tests/unit"], Some("Cart")));
}

#[test]
fn no_test_selected_by_a_filter_is_a_filter_error() {
    let project = two_files();

    let problem = filter_problem(project.check(&[], Some("nothing matches")));

    assert!(problem.message.contains("nothing matches"), "{problem:?}");
}

#[test]
fn no_test_selected_is_not_reported_when_there_is_a_syntax_error() {
    let project = two_files().file("tests/broken.php", "<?php\n$a = ;\n");

    let problems = project.check(&[], Some("nothing matches")).unwrap_err();

    assert_eq!(kinds(&problems), vec![ProblemKind::Syntax]);
}

#[test]
fn duplicates_outside_the_given_path_are_still_reported() {
    let project = two_files()
        .file("tests/other/a.php", "<?php\nfunction same(): void {}\n")
        .file("tests/other/b.php", "<?php\nfunction same(): void {}\n");

    let problems = project.check(&["tests/unit"], None).unwrap_err();

    assert_eq!(kinds(&problems), vec![ProblemKind::DuplicateName]);
}

#[test]
fn no_tests_at_all_without_path_or_filter_is_not_an_error() {
    let project = Project::new();

    assert_eq!(project.check(&[], None), Ok(Vec::new()));
}

#[test]
fn path_argument_with_a_parent_after_a_link_selects_what_the_os_reaches() {
    let project = Project::new()
        .file(
            "tests/t.php",
            &format!("{TEST_USE}#[Test] function in_t(): void {{}}\n"),
        )
        .file(
            "tests/deep/d.php",
            "<?php\nnamespace D;\nuse Ptest\\Test;\n#[Test] function in_d(): void {}\n",
        );
    std::os::unix::fs::symlink(
        project.root().join("tests/deep"),
        project.root().join("shortcut"),
    )
    .unwrap();

    assert_eq!(
        project.check(&["shortcut/../t.php"], None),
        Ok(vec!["in_t".to_owned()])
    );
}

#[test]
fn path_argument_that_is_not_utf8_is_shown_with_its_invalid_bytes_escaped() {
    use std::os::unix::ffi::OsStrExt;
    let project = Project::new().file(
        "tests/t.php",
        &format!("{TEST_USE}#[Test] function t(): void {{}}\n"),
    );
    fs::create_dir(
        project
            .root()
            .join(std::ffi::OsStr::from_bytes(b"tests/d\xE9")),
    )
    .unwrap();
    let dirs = [PathBuf::from("tests")];
    let discovery = discover(project.root(), &dirs, SyntaxVersion::Php85).unwrap();
    for (path, shown) in [
        (&b"tests/caf\xE9.php"[..], "tests/caf\\xE9.php"),
        (&b"tests/d\xE9"[..], "tests/d\\xE9"),
    ] {
        let paths = [PathBuf::from(std::ffi::OsStr::from_bytes(path))];
        let selection = Selection {
            paths: &paths,
            filter: None,
        };

        let problems = check(project.root(), &dirs, &discovery, &selection).unwrap_err();

        assert_eq!(kinds(&problems), vec![ProblemKind::Filter], "{problems:?}");
        assert!(problems[0].message.contains(shown), "{problems:?}");
        assert!(!problems[0].message.contains('\u{FFFD}'), "{problems:?}");
    }
}

#[test]
fn directory_argument_selects_a_file_reached_through_a_link_inside_it() {
    let project = Project::new().file(
        "tests/a/x.php",
        &format!("{TEST_USE}#[Test] function x(): void {{}}\n"),
    );
    fs::create_dir(project.root().join("tests/b")).unwrap();
    std::os::unix::fs::symlink("../a/x.php", project.root().join("tests/b/link.php")).unwrap();

    let through_link = Ok(vec!["x".to_owned()]);
    assert_eq!(project.check(&["tests/b/link.php"], None), through_link);
    assert_eq!(project.check(&["tests/b"], None), through_link);
}

#[test]
fn tests_of_a_valid_project_are_selected_in_order() {
    let project = Project::new()
            .file("tests/b.php", &format!("{TEST_USE}#[Test] function in_b(): void {{}}\n"))
            .file(
                "tests/a.php",
                &format!("{TEST_USE}#[Test] function first(): void {{}}\n#[Test] function second(): void {{}}\n"),
            );

    assert_eq!(
        project.check(&[], None),
        Ok(vec![
            "first".to_owned(),
            "second".to_owned(),
            "in_b".to_owned()
        ])
    );
}
