use super::*;

/// ディレクトリの中のファイルの名前と中身。
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((path.clone(), fs::read(&path).expect("読める")));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn a_test_that_reads_what_an_earlier_test_of_its_file_left_passes_in_the_pass_record_run() {
    let project = marked_project().tests(
        "State",
        "final class Box { public static int $value = 0; }\n\
         #[Test]\nfunction a_sets(): void { Box::$value = 5; assert_eq(5, Box::$value); }\n\
         #[Test]\nfunction b_reads(): void { assert_eq(5, Box::$value); }\n",
    );
    assert_eq!(failed_in_run(&project), Vec::<String>::new());
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
    assert_eq!(run.summary()["tests_failed"], 0, "{}", run.stdout);
}

#[test]
fn a_path_that_does_not_exist_or_lies_outside_the_sources_is_a_filter_error() {
    let project = adding_project();
    project.mutate(&["src/nothing.php"]).assert_error("filter");
    project.mutate(&["tests/Add.php"]).assert_error("filter");
}

#[test]
fn an_id_of_no_mutant_is_a_filter_error() {
    adding_project()
        .mutate(&["--id", "src/math.php#add#+>-#0000000000000000#1"])
        .assert_error("filter");
}

#[test]
fn missing_sources_or_sources_that_do_not_parse_are_errors_before_the_run() {
    let project = adding_project();
    fs::remove_dir_all(project.root().join("src")).expect("消せる");
    project.mutate(&[]).assert_error("config");
    let project = adding_project().file("src/broken.php", "<?php\nfunction (\n");
    project.mutate(&[]).assert_error("syntax");
}

#[test]
fn preloaded_extension_needs_only_one_php_query_before_mutation() {
    use std::os::unix::fs::PermissionsExt;
    let project = adding_project()
        .file(
            "ptest.toml",
            "php = \"./php\"\nbootstrap = \"tests/bootstrap.php\"\n",
        )
        .file(
            "php",
            r#"#!/bin/sh
if [ "$1" = "-r" ]; then echo probe >> "$MARKS/queries"; fi
exec php -d "extension=$PTEST_TEST_EXTENSION" "$@"
"#,
        );
    fs::set_permissions(
        project.root().join("php"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let run = project.mutate(&[]);
    assert_eq!(run.summary()["killed"], 1);
    assert_eq!(
        fs::read_to_string(project.marks().join("queries")).unwrap(),
        "probe\n"
    );
}

#[test]
fn a_php_without_the_extension_is_an_extension_error() {
    let project = adding_project().file(
        "ptest.toml",
        "php = \"php\"\nbootstrap = \"tests/bootstrap.php\"\n",
    );
    // `-n` でない php は、利用者の設定で ptest の拡張を読み込んでいない
    project.mutate(&[]).assert_error("extension");
}

#[test]
fn no_mutant_to_run_ends_with_an_empty_summary_without_running_tests() {
    let project = Project::new()
        .file(
            "src/plain.php",
            "<?php\nfunction one() {\n    return 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\n",
        )
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .tests(
            "Plain",
            "#[Test]\nfunction one(): void { assert_eq(1, \\one()); }\n",
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["mutants"], 0);
    let marks = fs::read_dir(project.marks())
        .expect("読める")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("bootstrap-"))
        .count();
    assert_eq!(marks, 0, "準備ファイルが読み込まれた");
}

#[test]
fn filters_by_path_and_id_combine() {
    let project = adding_project().file(
        "src/other.php",
        "<?php\nfunction sub($a, $b) {\n    return $a - $b;\n}\n",
    );
    let source = fs::read(project.root().join("src/math.php")).expect("読める");
    let id = ptest_core::mutation::mutations(
        &source,
        ptest_core::php_version::SyntaxVersion::Php85,
        "src/math.php",
        true,
    )
    .expect("解析できる")
    .mutants[0]
        .id
        .clone();
    let both = project.mutate(&["src/math.php", "--id", &id]);
    assert_eq!(both.code, Some(0), "{}{}", both.stdout, both.stderr);
    assert_eq!(both.summary()["mutants"], 1);
    let neither = project.mutate(&["src/other.php", "--id", &id]);
    assert_eq!(
        neither.code,
        Some(0),
        "{}{}",
        neither.stdout,
        neither.stderr
    );
    assert_eq!(neither.summary()["mutants"], 0);
    assert_eq!(project.mutate(&["src/other.php"]).summary()["mutants"], 1);
}

#[test]
fn mutate_does_not_touch_the_saved_coverage() {
    let project = adding_project();
    let run = project.command(&["run", "--coverage", "--format", "jsonl"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let saved = project.root().join(".ptest/coverage");
    let before = snapshot(&saved);
    assert!(!before.is_empty(), "カバレッジが保存されていない");
    let _ = project.mutate(&[]);
    assert_eq!(snapshot(&saved), before);
}

#[test]
fn the_extension_forks_waits_and_ends_a_child_without_pcntl_or_posix() {
    // pcntl か posix を php に組み込んでいると、-n でも読み込まれて、無い場合を観察できない
    let loaded = php_n(&[
        "-r",
        "echo json_encode([extension_loaded('pcntl'), extension_loaded('posix')]);",
    ]);
    if loaded != "[false,false]" {
        eprintln!("php に pcntl か posix が組み込まれているので、この検査を飛ばした: {loaded}");
        return;
    }
    let out = php_n(&[
        "-d",
        "display_errors=0",
        "-r",
        r#"
        echo json_encode([extension_loaded('pcntl'), extension_loaded('posix')]), "\n";
        register_shutdown_function(function () { echo "shutdown ", getmypid() === $GLOBALS['parent'] ? 'parent' : 'child', "\n"; });
        $GLOBALS['parent'] = getmypid();
        $pid = \Ptest\Internal\fork();
        if ($pid === 0) { register_shutdown_function(fn() => \Ptest\Internal\exit_now(5)); throw new Exception('x'); }
        echo json_encode(\Ptest\Internal\wait($pid)), "\n";
        "#,
    ]);
    assert_eq!(
        out,
        "[false,false]\n{\"exited\":5,\"signal\":null}\nshutdown parent\n"
    );
}

#[test]
fn ids_are_the_same_in_another_directory_and_after_adding_a_function_above() {
    let make = || {
        source_project("arith", ARITH).tests(
            "Ids",
            "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n",
        )
    };
    let first = make().mutate(&["--verbose"]).statuses();
    let second = make().mutate(&["--verbose"]).statuses();
    assert_eq!(first, second);
    let shifted = make()
        .file(
            "src/arith.php",
            &ARITH.replacen(
                "<?php\n",
                "<?php\nfunction before($x) {\n    return $x;\n}\n",
                1,
            ),
        )
        .mutate(&["--verbose"])
        .statuses();
    let ids = |s: &[(String, String)]| s.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
    for id in ids(&first) {
        assert!(ids(&shifted).contains(&id), "{id} が無い: {shifted:?}");
    }
}
