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
