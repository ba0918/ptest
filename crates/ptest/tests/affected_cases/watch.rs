//! 見張るファイルの集め方と、`affected_watch` の書き方。

use super::*;

#[test]
fn a_fifo_in_the_tests_directory_does_not_stop_the_run() {
    let project = Project::new();
    project.file("src/twice.php", TWICE).tests("A", USES_TWICE);
    let made = Command::new("mkfifo")
        .arg(project.root().join("tests/pipe"))
        .status()
        .expect("mkfifo を起動できる");
    assert!(made.success());
    project.coverage();

    project.affected().assert_selected(&[]);
}

#[test]
fn a_parent_in_affected_watch_is_resolved_after_the_link_before_it() {
    let project = Project::new();
    project
        .file("ptest.toml", "affected_watch = [\"alias/../x.txt\"]\n")
        .file("other/sub/.keep", "")
        .file("other/x.txt", "1\n")
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    std::os::unix::fs::symlink("other/sub", project.root().join("alias")).expect("リンクを作れる");
    project.coverage();
    project.affected().assert_selected(&[]);

    project.edit("other/x.txt", "1", "2");

    project.affected().assert_full();
}

#[test]
fn a_file_matching_a_wildcard_is_watched_even_if_its_name_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt;

    let project = Project::new();
    project
        .file("ptest.toml", "affected_watch = [\"data/*.txt\"]\n")
        .file("data/.keep", "")
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    let file = project
        .root()
        .join("data")
        .join(std::ffi::OsStr::from_bytes(b"\xff.txt"));
    fs::write(&file, "1\n").expect("書ける");
    project.coverage();
    project.affected().assert_selected(&[]);

    fs::write(&file, "2\n").expect("書ける");

    project.affected().assert_full();
}
