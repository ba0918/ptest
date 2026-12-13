use super::*;

/// `.ptest/` の直下の名前。
fn ptest_dir_names(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root.join(".ptest"))
        .expect(".ptest を読める")
        .map(|e| {
            e.expect("読める")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// ワーカーを起動した引数のうち、`-d` で渡した設定。
fn settings_of(worker: &str) -> Vec<&str> {
    let words: Vec<&str> = worker.split(' ').collect();
    words
        .windows(2)
        .filter(|pair| pair[0] == "-d")
        .map(|pair| pair[1])
        .collect()
}

#[test]
fn run_without_coverage_creates_no_instrumented_code_nor_map_and_adds_nothing_to_php() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", "#[Test] function a(): void { assert_eq(4, 2 * 2); }\n");
    log_php_arguments(&project);

    let run = project.plain();

    run.assert_passed(1);
    assert_eq!(ptest_dir_names(project.root()), vec!["lib"]);
    let workers = php_runs(&project, "worker.php");
    assert_eq!(workers.len(), 1, "{workers:?}");
    for worker in &workers {
        assert!(!worker.contains("-d "), "{worker}");
    }
    assert!(run.covered.is_empty());
    assert_eq!(run.summary().get("coverage"), None, "{}", run.stdout);
}

#[test]
fn syntax_check_before_the_tests_uses_the_cores_whatever_the_number_of_workers() {
    let mut project = Project::new();
    for i in 0..4 {
        project = project.file(
            &format!("src/f{i}.php"),
            &format!("<?php\nfunction f{i}(): int\n{{\n    return {i};\n}}\n"),
        );
    }
    let project = project.tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    log_php_arguments(&project);

    project
        .run(&["--coverage", "--workers", "1"], &[])
        .assert_passed(1);

    // 4 つのファイルを、コアの数までの php に、同じ数ずつ(端数は切り上げ)分ける
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let per = 4_usize.div_ceil(cores.min(4));
    let checks = php_runs(&project, "memory_limit=-1 -l");
    assert_eq!(checks.len(), 4_usize.div_ceil(per), "{checks:?}");
}

#[test]
fn every_kind_of_php_process_gets_only_the_settings_of_the_extension() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a(): void { assert_true(true); }\n\
         #[Test] function b_crashes(): void { exit(3); }\n\
         #[Test] function c_after(): void { assert_true(true); }\n\
         #[Test, Isolated] function d_alone(): void { assert_true(true); }\n",
    );
    log_php_arguments(&project);

    let run = project.coverage();

    assert_eq!(run.summary()["passed"], 3, "{}{}", run.stdout, run.stderr);
    // 最初のワーカー、作り直したワーカー、#[Isolated] のプロセス
    let workers = php_runs(&project, "worker.php");
    assert_eq!(workers.len(), 3, "{workers:?}");
    // 置き場の長さは、キーの最大値(src/twice.php の行数。最後の改行の後ろも1行と数える)に 1 を足したもの
    let records = format!("ptest.records={}", TWICE.matches('\n').count() + 1 + 1);
    for worker in &workers {
        let mut settings = settings_of(worker);
        settings.sort_unstable();
        assert_eq!(settings.len(), 2, "{worker}");
        assert!(settings[0].starts_with("ptest.map=.ptest/"), "{worker}");
        assert_eq!(settings[1], records, "{worker}");
    }
}

#[test]
fn worker_started_again_and_the_process_of_an_isolated_test_run_the_instrumented_code() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "require_once __DIR__ . '/../src/twice.php';\n\
         #[Test] function crashes(): void { exit(3); }\n\
         #[Test] function after(): void { assert_eq(4, \\twice(2)); }\n\
         #[Test, Isolated] function alone(): void { assert_eq(6, \\twice(3)); }\n",
    );

    let run = project.coverage();

    assert_eq!(run.summary()["passed"], 2, "{}{}", run.stdout, run.stderr);
    assert_eq!(run.covered("T\\A\\after"), vec![place("src/twice.php", 4)]);
    assert_eq!(run.covered("T\\A\\alone"), vec![place("src/twice.php", 4)]);
}

#[test]
fn missing_sources_directory_with_coverage_is_an_error_before_the_run() {
    let project = Project::new().tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    fs::remove_dir(project.root().join("src")).expect("消せる");

    let plain = project.plain();
    let covered = project.coverage();

    plain.assert_passed(1);
    assert_eq!(covered.code, Some(2));
    assert_eq!(covered.lines[0]["type"], "error", "{}", covered.stdout);
    assert_eq!(covered.lines[0]["kind"], "config");
}

#[test]
fn source_file_with_a_syntax_error_with_coverage_is_an_error_before_the_run() {
    let project = Project::new()
        .file("src/broken.php", "<?php\nfunction f() {\n  $a = ;\n}\n")
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");

    let covered = project.coverage();

    assert_eq!(covered.code, Some(2));
    assert_eq!(covered.lines[0]["kind"], "syntax", "{}", covered.stdout);
    assert_eq!(covered.lines[0]["locations"][0]["file"], "src/broken.php");
    assert_eq!(covered.lines[0]["locations"][0]["line"], 3);
}
