use super::*;

/// `.ptest/` の下にあるもの: 直下の名前と、`.ptest/lib` の直下のライブラリの数(`current` のリンクを除く)。
/// 書き出したライブラリだけなら `(["lib"], 1)`。
fn ptest_dir_contents(root: &Path) -> (Vec<String>, usize) {
    let names = |dir: &Path| -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("ディレクトリを読める")
            .map(|e| {
                e.expect("ディレクトリを読める")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    };
    let ptest = root.join(".ptest");
    // `current` は、ライブラリのディレクトリを指すリンクで、ライブラリの数に入れない
    let libraries = names(&ptest.join("lib"))
        .into_iter()
        .filter(|name| name != "current")
        .count();
    (names(&ptest), libraries)
}

#[test]
fn environment_variables_whose_names_are_not_identifiers_and_pwd_reach_the_test_unchanged() {
    let project = Project::new().tests(
        "A",
        "#[Test] function sees(): void {\n\
         $seen = [getenv('A.B'), getenv('C-D'), getenv('E F'), getenv('PWD')];\n\
         assert_eq(['1', '2', '3', '/ptest/stale/pwd'], $seen);\n\
         }\n",
    );

    let output = bounded(
        ptest_run(project.dir.path())
            .env("A.B", "1")
            .env("C-D", "2")
            .env("E F", "3")
            .env("PWD", "/ptest/stale/pwd"),
    );

    assert_passed(&output, 1);
}

#[test]
fn project_whose_absolute_root_is_longer_than_150_bytes_runs() {
    let project = Project::new();
    let root = project
        .dir
        .path()
        .join("a".repeat(60))
        .join("b".repeat(60))
        .join("c".repeat(60));
    assert!(root.as_os_str().len() > 150, "{}", root.display());
    fs::create_dir_all(root.join("tests")).expect("ディレクトリを作れる");
    fs::write(
        root.join("tests/A.php"),
        format!("{HEADER}#[Test] function passes(): void {{ assert_true(true); }}\n"),
    )
    .expect("ファイルを書ける");

    let output = bounded(&mut ptest_run(&root));

    assert_passed(&output, 1);
}

#[test]
fn php_setting_that_changes_the_directory_before_starting_php_runs() {
    let project = Project::new().tests("A", PASSES);
    use_php_wrapper(project.dir.path(), "#!/bin/sh\ncd /tmp\nexec php \"$@\"\n");

    let output = bounded(&mut ptest_run(project.dir.path()));

    assert_passed(&output, 1);
}

#[test]
fn auto_prepend_file_that_changes_the_directory_runs() {
    let project = Project::new()
        .tests("A", PASSES)
        .file("prepend.php", "<?php\nchdir('/');\n");
    let prepend = project.dir.path().join("prepend.php");
    use_php_wrapper(
        project.dir.path(),
        &format!(
            "#!/bin/sh\nexec php -d auto_prepend_file='{}' \"$@\"\n",
            prepend.display()
        ),
    );

    let output = bounded(&mut ptest_run(project.dir.path()));

    assert_passed(&output, 1);
}

#[test]
fn umask_without_the_owner_write_bit_runs_once_the_library_is_exported() {
    let project = Project::new().tests("A", PASSES);
    assert_passed(&bounded(&mut ptest_run(project.dir.path())), 1);

    for umask in ["0222", "0277"] {
        let mut command = Command::new("sh");
        command
            .args(["-c", "umask \"$0\" && exec \"$@\"", umask])
            .arg(env!("CARGO_BIN_EXE_ptest"))
            .args(RUN_ARGS)
            .current_dir(project.dir.path());

        let output = bounded(&mut command);

        assert_passed(&output, 1);
    }
}

#[test]
fn read_only_ptest_directory_runs_once_the_library_is_exported() {
    let project = Project::new().tests("A", PASSES);
    assert_passed(&bounded(&mut ptest_run(project.dir.path())), 1);
    let ptest = project.dir.path().join(".ptest");
    assert_eq!(
        ptest_dir_contents(project.dir.path()),
        (vec!["lib".to_owned()], 1)
    );
    set_directory_modes(&ptest, 0o555);
    let _restore = WritableAgain(&ptest);

    let output = bounded(&mut ptest_run(project.dir.path()));

    assert_passed(&output, 1);
}

#[test]
fn php_command_and_project_paths_with_spaces_start_the_worker() {
    let project = Project::new();
    let root = project.dir.path().join("my project");
    let wrapper = root.join("php bin/php wrapper.sh");
    fs::create_dir_all(wrapper.parent().expect("親がある")).expect("ディレクトリを作れる");
    fs::create_dir_all(root.join("tests")).expect("ディレクトリを作れる");
    fs::write(&wrapper, "#!/bin/sh\nexec php \"$@\"\n").expect("ファイルを書ける");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("権限を変えられる");
    fs::write(
        root.join("ptest.toml"),
        format!("php = \"{}\"\n", wrapper.display()),
    )
    .expect("ファイルを書ける");
    fs::write(
        root.join("tests/A.php"),
        format!("{HEADER}#[Test] function passes(): void {{ assert_true(true); }}\n"),
    )
    .expect("ファイルを書ける");

    let output = bounded(&mut ptest_run(&root));

    assert_passed(&output, 1);
}

#[test]
fn php_with_a_startup_warning_runs_the_tests_as_usual() {
    let project = Project::new().tests("A", PASSES);
    let scan = tempfile::tempdir().expect("一時ディレクトリを作れる");
    fs::write(
        scan.path().join("zz-bad.ini"),
        "extension=/ptest-no-such-extension.so\n",
    )
    .expect("ファイルを書ける");

    let output = bounded(
        ptest_run(project.dir.path())
            .env("PHP_INI_SCAN_DIR", format!(":{}", scan.path().display())),
    );

    assert_passed(&output, 1);
}
