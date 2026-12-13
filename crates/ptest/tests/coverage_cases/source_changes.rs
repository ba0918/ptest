use super::*;

fn rewrite_with_same_metadata(before_write: &str) -> Run {
    let project = Project::new().file("src/conf.php", SWAPPED_CONF).tests(
        "A",
        r#"#[Test] function rewrites(): void {
            $file = dirname(__DIR__) . '/src/conf.php';
            $before = stat($file);
            BEFORE_WRITE
            file_put_contents($file, str_replace('return 1;', 'return 2;', file_get_contents($file)));
            touch($file, $before['mtime']);
            clearstatcache();
            $after = stat($file);
            assert_eq([$before['size'], $before['mtime']], [$after['size'], $after['mtime']]);
            assert_eq(2, include $file);
        }"#.replace("BEFORE_WRITE", before_write).as_str(),
    );
    let run = project.coverage();
    run.assert_passed(1);
    run
}

#[test]
fn source_file_swapped_for_a_moment_and_restored_by_rename_runs_instrumented_afterwards() {
    for isolated in [false, true] {
        let mut body = SWAPS_CONF.to_owned();
        body.push_str("#[Test] function b_same_worker(): void { assert_eq(1, include dirname(__DIR__) . '/src/conf.php'); }\n");
        if isolated {
            body.push_str("#[Test, Isolated] function c_new_process(): void { assert_eq(1, include dirname(__DIR__) . '/src/conf.php'); }\n");
        }
        let project = Project::new()
            .file("src/conf.php", SWAPPED_CONF)
            .tests("A", &body);
        age(&project, &["src/conf.php"], 10);

        let run = project.coverage();

        run.assert_passed(if isolated { 3 } else { 2 });
        assert_eq!(
            run.covered("T\\A\\b_same_worker"),
            vec![place("src/conf.php", 3)],
            "isolated: {isolated}"
        );
        if isolated {
            assert_eq!(
                run.covered("T\\A\\c_new_process"),
                vec![place("src/conf.php", 3)]
            );
        }
    }

    let only_isolated_after = Project::new().file("src/conf.php", SWAPPED_CONF).tests(
        "A",
        &format!("{SWAPS_CONF}#[Test, Isolated] function c_new_process(): void {{ assert_eq(1, include dirname(__DIR__) . '/src/conf.php'); }}\n"),
    );
    age(&only_isolated_after, &["src/conf.php"], 10);

    let run = only_isolated_after.coverage();

    run.assert_passed(2);
    assert_eq!(
        run.covered("T\\A\\c_new_process"),
        vec![place("src/conf.php", 3)]
    );
}

#[test]
fn file_written_just_before_the_run_is_run_instrumented() {
    let project = Project::new().tests(
        "A",
        "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );
    // 書いた直後(更新時刻が今)のファイルは、php の既定の設定では2秒の間キャッシュに入れない
    let project = project.file("src/twice.php", TWICE);

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
}

#[test]
fn file_that_a_test_rewrites_and_includes_again_runs_its_new_content_every_time() {
    let project = Project::new().tests(
        "A",
        "#[Test] function rewrites(): void {\n\
         $file = dirname(__DIR__) . '/var/generated.php';\n\
         @mkdir(dirname($file));\n\
         $seen = [];\n\
         for ($i = 0; $i < 50; $i++) {\n\
             file_put_contents($file, \"<?php return {$i};\");\n\
             $seen[] = include $file;\n\
         }\n\
         assert_eq(range(0, 49), $seen);\n\
         }\n",
    );

    project.coverage().assert_passed(1);
}

#[test]
fn source_file_rewritten_during_the_run_does_not_stop_a_worker_started_after_it() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function rewrites(): void {\n\
         $file = __DIR__ . '/../src/twice.php';\n\
         file_put_contents($file, str_replace('$n * 2', '$n + $n', file_get_contents($file)));\n\
         touch($file, time() + 10);\n\
         assert_true(true);\n\
         }\n\
         #[Test] function crashes(): void { exit(3); }\n\
         #[Test] function after(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );

    let run = project.coverage();

    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["passed"], 2, "{}", run.stdout);
    // 書き換えた後のコードは計装されていないので、通った行は届かない
    assert_eq!(run.covered("T\\A\\after"), Vec::new());
}

#[test]
fn source_file_deleted_during_the_run_does_not_stop_a_process_started_after_it() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file("src/tmp.php", "<?php\nfunction tmp(): int\n{\n    return 1;\n}\n")
        .tests(
            "A",
            "#[Test] function deletes(): void { unlink(dirname(__DIR__) . '/src/tmp.php'); assert_true(true); }\n\
             #[Test, Isolated] function alone(): void { require dirname(__DIR__) . '/src/twice.php'; assert_eq(4, \\twice(2)); }\n",
        );

    let run = project.coverage();

    run.assert_passed(2);
    assert_eq!(run.covered("T\\A\\alone"), vec![place("src/twice.php", 4)]);
}

#[test]
fn a_source_rewritten_before_its_first_include_uses_the_new_bytes_even_with_the_same_mtime() {
    let run = rewrite_with_same_metadata("");
    assert!(run.covered("T\\A\\rewrites").is_empty());
}

#[test]
fn source_file_that_a_test_rewrites_keeping_its_size_and_time_runs_its_new_content() {
    let run = rewrite_with_same_metadata("assert_eq(1, include $file);");
    // 書き換える前の内容は計装済みのコードで、書き換えた後の内容は計装されないまま実行された
    assert_eq!(
        run.covered("T\\A\\rewrites"),
        vec![place("src/conf.php", 3)]
    );
    assert_eq!(run.stderr, "");
}
