use super::*;

#[test]
fn affected_without_the_extension_is_an_error_before_the_run() {
    let project = Project::new();
    project
        .file("ptest.toml", "php = \"php\"\n")
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);

    let run = project.affected();

    assert_eq!(run.error_kind(), "extension");
    assert_eq!(run.lines.len(), 1, "{}", run.stdout);
}

#[test]
fn coverage_and_affected_together_are_a_usage_error() {
    let project = Project::new();
    project.file("src/twice.php", TWICE).tests("A", USES_TWICE);

    let run = project.run(&["--coverage", "--affected"]);

    assert_eq!(run.error_kind(), "usage");
}

#[test]
fn affected_with_a_missing_sources_directory_is_a_config_error() {
    let project = Project::new();
    project
        .file("ptest.toml", "sources = [\"lib\"]\n")
        .tests("A", USES_TWICE);

    let run = project.affected();

    assert_eq!(run.error_kind(), "config");
}
