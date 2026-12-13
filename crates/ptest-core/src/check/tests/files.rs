use super::*;

/// 権限を無視できる利用者(root など)では読めない状況を作れないので、そのときは `false`。
fn make_unreadable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    fs::read_dir(path).is_err() && fs::read(path).is_err()
}

#[test]
fn unreadable_php_file_is_reported_as_a_syntax_error() {
    let project = Project::new().file("tests/secret.php", "<?php\n");
    if !make_unreadable(&project.root().join("tests/secret.php")) {
        return;
    }

    let problems = project.problems();

    assert_eq!(kinds(&problems), vec![ProblemKind::Syntax]);
    assert_eq!(problems[0].locations, vec![at("tests/secret.php", 1)]);
}

#[test]
fn php_link_that_does_not_lead_to_a_file_is_reported_as_a_syntax_error() {
    let project = Project::new().file("tests/ok.php", "<?php\n");
    let tests = project.root().join("tests");
    std::os::unix::fs::symlink(tests.join("missing.php"), tests.join("dangling.php")).unwrap();
    std::os::unix::fs::symlink(tests.join("loop_b.php"), tests.join("loop_a.php")).unwrap();
    std::os::unix::fs::symlink(tests.join("loop_a.php"), tests.join("loop_b.php")).unwrap();

    let problems = project.problems();

    assert_eq!(
        kinds(&problems),
        vec![ProblemKind::Syntax; 3],
        "{problems:?}"
    );
    let locations: Vec<_> = problems.iter().flat_map(|p| p.locations.clone()).collect();
    assert_eq!(
        locations,
        vec![
            at("tests/dangling.php", 1),
            at("tests/loop_a.php", 1),
            at("tests/loop_b.php", 1),
        ]
    );
}

#[test]
fn php_entry_that_is_not_a_regular_file_is_reported_without_being_read() {
    let project = Project::new();
    let fifo = project.root().join("tests/pipe.php");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());

    let problems = project.problems();

    assert_eq!(kinds(&problems), vec![ProblemKind::Syntax], "{problems:?}");
    assert_eq!(problems[0].locations, vec![at("tests/pipe.php", 1)]);
}

#[test]
fn directory_and_link_to_a_directory_named_php_are_not_reported() {
    let project = Project::new().file("tests/dir.php/a.txt", "");
    let tests = project.root().join("tests");
    std::os::unix::fs::symlink(tests.join("dir.php"), tests.join("link.php")).unwrap();

    assert_eq!(project.check(&[], None), Ok(Vec::new()));
}

#[test]
fn unreadable_directory_is_reported_as_a_syntax_error() {
    let project = Project::new().file("tests/locked/a.php", "<?php\n");
    let locked = project.root().join("tests/locked");
    if !make_unreadable(&locked) {
        return;
    }

    let problems = project.problems();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(kinds(&problems), vec![ProblemKind::Syntax], "{problems:?}");
    assert!(problems[0].message.contains("tests/locked"), "{problems:?}");
}

#[test]
fn file_that_is_not_utf8_is_one_syntax_error_and_left_out_of_other_checks() {
    let project = Project::new()
            .file_bytes(
                b"tests/a.php",
                b"<?php\nfunction same(): void {}\n/* \xE9 */\n#[\\Ptest\\Skip] function s(): void {}\n",
            )
            .file("tests/b.php", "<?php\nfunction same(): void {}\n");

    let problems = project.problems();

    assert_eq!(kinds(&problems), vec![ProblemKind::Syntax], "{problems:?}");
    assert_eq!(problems[0].locations, vec![at("tests/a.php", 3)]);
}

#[test]
fn php_file_whose_path_is_not_utf8_is_one_syntax_error_and_left_out_of_other_checks() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let project = Project::new()
        .file_bytes(b"tests/b.php", b"<?php\nfunction same(): void {}\n")
        .file_bytes(b"tests/caf\xE9.php", b"<?php\nfunction same(): void {}\n");

    let problems = project.problems();

    assert_eq!(kinds(&problems), vec![ProblemKind::Syntax], "{problems:?}");
    let path = PathBuf::from(OsStr::from_bytes(b"tests/caf\xE9.php"));
    assert_eq!(
        problems[0].locations,
        vec![Location {
            file: path,
            line: 1
        }]
    );
    assert!(!problems[0].message.contains('\u{FFFD}'), "{problems:?}");
}

#[test]
fn replacement_character_written_in_valid_utf8_is_an_ordinary_character() {
    let project = Project::new().file(
            "tests/t.php",
            "<?php\nnamespace N;\nuse Ptest\\Test;\n// \u{FFFD}\n#[Test('\u{FFFD}')] function a\u{FFFD}(): void {}\n",
        );

    assert_eq!(
        project.check(&[], None),
        Ok(vec!["N\\a\u{FFFD}".to_owned()])
    );
}
