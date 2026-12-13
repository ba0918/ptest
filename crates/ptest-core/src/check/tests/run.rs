use super::*;

fn run_files(
    project: &Project,
    paths: &[&str],
    filter: Option<&str>,
) -> Result<Vec<RunFile>, Vec<Problem>> {
    let dirs = [PathBuf::from("tests")];
    let discovery = discover(project.root(), &dirs, SyntaxVersion::Php85).unwrap();
    let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    let selection = Selection {
        paths: &paths,
        filter,
    };
    check_for_run(project.root(), &dirs, &discovery, &selection)
}

#[test]
fn run_files_carry_what_the_worker_needs() {
    let project = Project::new().file(
            "tests/cart.php",
            "<?php\nnamespace Tests;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Skip, Test, Throws};\nuse Domain\\Invalid;\n\
             #[BeforeEach] function setup(): void {}\n\
             #[Test('表示名'), Throws(Invalid::class)] function throws(): void {}\n\
             #[Test, Cases([[1], 'b' => [2]])] function listed(int $v): void {}\n\
             #[Test, CasesFrom('provider')] function from(int $v): void {}\n\
             #[Test, Skip('理由')] function skipped(): void {}\n",
        );

    let files = run_files(&project, &[], None).unwrap();

    assert_eq!(files.len(), 1);
    let file = &files[0];
    assert_eq!(file.path, PathBuf::from("tests/cart.php"));
    assert_eq!(file.absolute, project.root().join("tests/cart.php"));
    let tests = &file.tests;
    assert_eq!(tests.len(), 4);
    assert_eq!(tests[0].id, "Tests\\throws");
    assert_eq!(tests[0].name, "表示名");
    assert_eq!(tests[0].line, 6);
    assert_eq!(tests[0].before_each, vec!["Tests\\setup".to_owned()]);
    assert_eq!(tests[0].throws, Some("Domain\\Invalid".to_owned()));
    assert_eq!(tests[0].cases, RunCases::None);
    assert_eq!(
        tests[1].cases,
        RunCases::Listed {
            labels: ["0".to_owned(), "b".to_owned()].into(),
            selected: vec![0, 1],
        }
    );
    assert_eq!(tests[2].cases, RunCases::From("provider".to_owned()));
    assert_eq!(tests[3].skip_reason, Some("理由".to_owned()));
}

#[test]
fn filter_matching_some_cases_selects_only_those_and_cases_from_is_matched_without_its_key() {
    let project = Project::new().file(
            "tests/a.php",
            "<?php\nuse Ptest\\{Cases, CasesFrom, Test};\n\
             #[Test, Cases(['small' => [1], 'big' => [2], 'bigger' => [3]])] function size(int $v): void {}\n\
             #[Test, CasesFrom('p')] function big_from(int $v): void {}\n\
             #[Test] function other(): void {}\n",
        );

    let files = run_files(&project, &[], Some("big")).unwrap();

    let tests = &files[0].tests;
    assert_eq!(tests.len(), 2);
    assert_eq!(
        tests[0].cases,
        RunCases::Listed {
            labels: ["small".to_owned(), "big".to_owned(), "bigger".to_owned()].into(),
            selected: vec![1, 2],
        }
    );
    assert_eq!(tests[1].id, "big_from");
}

#[test]
fn run_and_list_report_the_same_errors_when_no_case_matches() {
    let project = Project::new().file(
        "tests/a.php",
        "<?php use Ptest\\{Test, Cases}; #[Test, Cases([[1]])] function t($x) {}",
    );
    for paths in [&[][..], &["missing.php"][..]] {
        let filter = Some("t[1]");
        let errors = run_files(&project, paths, filter).unwrap_err();
        assert_eq!(errors, project.check(paths, filter).unwrap_err());
    }
}

#[test]
fn file_whose_tests_are_all_left_out_is_not_run() {
    let project = Project::new()
        .file(
            "tests/a.php",
            &format!("{TEST_USE}#[Test] function in_a(): void {{}}\n"),
        )
        .file(
            "tests/b.php",
            &format!("{TEST_USE}#[Test] function in_b(): void {{}}\n"),
        );

    let files = run_files(&project, &["tests/b.php"], None).unwrap();

    let paths: Vec<&Path> = files.iter().map(|f| f.path.as_path()).collect();
    assert_eq!(paths, vec![Path::new("tests/b.php")]);
}

#[test]
fn isolated_test_to_run_carries_the_line_of_its_attribute() {
    let project = Project::new().file(
            "tests/a.php",
            &format!("{TEST_USE}#[Test]\n#[Isolated]\nfunction alone(): void {{}}\n#[Test] function other(): void {{}}\n"),
        );

    let files = run_files(&project, &[], None).unwrap();

    let isolated: Vec<Option<u32>> = files[0].tests.iter().map(|t| t.isolated).collect();
    assert_eq!(isolated, vec![Some(4), None]);
}
