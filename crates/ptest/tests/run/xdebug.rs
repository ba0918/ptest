use super::*;

/// php に Xdebug が入っているか。入っていなければ、検査を飛ばす理由を出す。
fn xdebug_is_loaded() -> bool {
    let loaded = Command::new("php")
        .env_remove("XDEBUG_MODE")
        .args(["-r", "echo extension_loaded('xdebug') ? 'yes' : 'no';"])
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|output| output.stdout == b"yes");
    if !loaded {
        eprintln!("php に Xdebug が入っていないので、この検査を飛ばした");
    }
    loaded
}

/// 環境変数 `XDEBUG_MODE` を `mode` にして(`None` なら消して)`root` で `ptest run` を実行する。
/// 検査を実行する環境の `XDEBUG_MODE` に左右されないようにする。
fn run_with_xdebug_mode(root: &Path, mode: Option<&str>) -> Output {
    let mut command = ptest_run(root);
    match mode {
        Some(mode) => command.env("XDEBUG_MODE", mode),
        None => command.env_remove("XDEBUG_MODE"),
    };
    bounded(&mut command)
}

/// テストの中から見た、Xdebug の有効なモードが `expected`(カンマ区切り)であることを確かめるテスト。
fn xdebug_modes_test(expected: &str) -> String {
    format!(
        "#[Test] function modes(): void {{ assert_eq('{expected}', implode(',', xdebug_info('mode'))); }}\n"
    )
}

#[test]
fn xdebug_develop_mode_from_the_environment_is_off_inside_the_tests() {
    if !xdebug_is_loaded() {
        return;
    }
    let project = Project::new().tests("A", &xdebug_modes_test(""));

    let output = run_with_xdebug_mode(project.dir.path(), Some("develop"));

    assert_passed(&output, 1);
}

#[test]
fn xdebug_develop_mode_from_the_ini_is_off_inside_the_tests() {
    if !xdebug_is_loaded() {
        return;
    }
    let project = Project::new().tests("A", &xdebug_modes_test(""));
    use_php_wrapper(
        project.dir.path(),
        "#!/bin/sh\nexec php -d xdebug.mode=develop \"$@\"\n",
    );

    let output = run_with_xdebug_mode(project.dir.path(), None);

    assert_passed(&output, 1);
}

#[test]
fn xdebug_modes_other_than_develop_stay_on_inside_the_tests() {
    if !xdebug_is_loaded() {
        return;
    }
    for (mode, expected) in [("debug,develop", "debug"), ("develop,coverage", "coverage")] {
        let project = Project::new().tests("A", &xdebug_modes_test(expected));

        let output = run_with_xdebug_mode(project.dir.path(), Some(mode));

        assert_passed(&output, 1);
    }
}

#[test]
fn object_passed_to_a_function_that_threw_is_freed_inside_the_test() {
    let project = Project::new().tests("A", FREED_AFTER_THROW);

    let output = run_with_xdebug_mode(project.dir.path(), None);

    assert_passed(&output, 1);
}

#[test]
fn object_passed_to_a_function_that_threw_is_freed_inside_the_test_in_xdebug_develop_mode() {
    if !xdebug_is_loaded() {
        return;
    }
    let project = Project::new().tests("A", FREED_AFTER_THROW);

    let output = run_with_xdebug_mode(project.dir.path(), Some("develop"));

    assert_passed(&output, 1);
}

#[test]
fn php_started_without_xdebug_runs_the_tests() {
    let project = Project::new().tests(
        "A",
        "#[Test] function no_xdebug(): void { assert_eq(false, extension_loaded('xdebug')); }\n",
    );
    // -n は php.ini を読まないので、php.ini で読み込む Xdebug も読み込まれない
    use_php_wrapper(project.dir.path(), "#!/bin/sh\nexec php -n \"$@\"\n");

    let output = run_with_xdebug_mode(project.dir.path(), None);

    assert_passed(&output, 1);
}
