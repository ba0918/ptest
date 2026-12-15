//! `[[containers]]` の誤り。

use crate::project::Project;

#[test]
fn duplicate_container_names_stop_the_run_before_any_test() {
    let project = Project::new(
        "[[containers]]\nname = \"api\"\nshare = \"/ptest\"\n\n[[containers]]\nname = \"api\"\nshare = \".ptest/share\"\n",
    )
    .tests("a", "#[Test]\nfunction runs(): void { assert_true(true); }\n");

    let run = project.ptest(&["run"]);

    run.assert_stopped("config");
    assert!(
        !run.lines.iter().any(|l| l["type"] == "test"),
        "{}",
        run.stdout
    );
}

#[test]
fn valid_containers_leave_a_plain_run_as_it_was() {
    let project = Project::new(
        "[[containers]]\nname = \"api\"\nshare = \"/ptest\"\npaths = { \"src\" = \"/app/src\" }\n\n[[containers]]\nname = \"web\"\nshare = \".ptest/share\"\n",
    )
    .tests("a", "#[Test]\nfunction runs(): void { assert_true(true); }\n");

    let run = project.ptest(&["run"]);

    run.assert_passed(1);
}
