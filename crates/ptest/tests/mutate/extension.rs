use super::*;

/// ptest の拡張を読み込んでいない php(設定の `php` が `php`)で、`extension` に `path` を書いた [`adding_project`]。
fn adding_project_with_extension_file(path: &str) -> Project {
    adding_project().file(
        "ptest.toml",
        &format!("php = \"php\"\nbootstrap = \"tests/bootstrap.php\"\nextension = '{path}'\n"),
    )
}

#[test]
fn extension_file_of_the_config_is_loaded_into_the_workers_of_mutate() {
    let absolute = support::extension().display().to_string();
    for path in [absolute.as_str(), ".ptest/ext/ptest.so"] {
        let project = adding_project_with_extension_file(path).tests(
            "Alone",
            "#[Test, Isolated]\nfunction adds_alone(): void { assert_eq(5, \\add(2, 3)); }\n",
        );
        let placed = project.root().join(".ptest/ext");
        fs::create_dir_all(&placed).expect("作れる");
        fs::copy(support::extension(), placed.join("ptest.so")).expect("写せる");

        let run = project.mutate(&[]);

        assert_eq!(run.code, Some(0), "{path}: {}{}", run.stdout, run.stderr);
        assert_eq!(run.summary()["killed"], 1, "{path}: {}", run.stdout);
    }
}

#[test]
fn missing_extension_file_stops_mutate_before_it_naming_the_path() {
    let run = adding_project_with_extension_file("missing/ptest.so").mutate(&[]);

    assert_eq!(run.code, Some(2), "{}{}", run.stdout, run.stderr);
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
    assert!(run.of_type("mutant").is_empty(), "{}", run.stdout);
    assert!(
        run.of_type("error").iter().any(|l| l["message"]
            .as_str()
            .is_some_and(|m| m.contains("missing/ptest.so"))),
        "{}",
        run.stdout
    );
}
