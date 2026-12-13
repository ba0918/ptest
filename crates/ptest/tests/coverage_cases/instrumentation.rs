use super::*;

fn with_autoload(project: Project) -> Project {
    project
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file("tests/bootstrap.php", AUTOLOAD)
}

#[test]
fn lines_that_a_test_passed_in_a_class_from_the_autoloader_and_in_a_required_file_reach_the_main_program()
 {
    let project = with_autoload(Project::new())
        .file("src/Greeter.php", GREETER)
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function uses(): void {\n\
             require_once __DIR__ . '/../src/twice.php';\n\
             assert_eq('hello a', (new \\App\\Greeter())->greet('a'));\n\
             assert_eq(4, \\twice(2));\n\
             }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(
        run.covered("T\\A\\uses"),
        vec![
            place("src/Greeter.php", 8),
            place("src/Greeter.php", 11),
            place("src/twice.php", 4)
        ]
    );
}

#[test]
fn file_loaded_by_require_include_and_their_once_forms_and_by_paths_that_are_not_normalized_runs_instrumented()
 {
    let mut project = Project::new();
    let forms = [
        ("req", "require 'src/req.php';"),
        ("inc", "include __DIR__ . '/../src/inc.php';"),
        (
            "inc_once",
            "include_once __DIR__ . '/../tests/../src/inc_once.php';",
        ),
        ("req_once", "require_once './src/../src/req_once.php';"),
    ];
    let mut tests = String::new();
    for (name, load) in forms {
        project = project.file(
            &format!("src/{name}.php"),
            &format!("<?php\nfunction {name}(): int\n{{\n    return 1;\n}}\n"),
        );
        tests.push_str(&format!(
            "#[Test] function t_{name}(): void {{ {load} assert_eq(1, \\{name}()); }}\n"
        ));
    }
    let project = project.tests("A", &tests);

    let run = project.coverage();

    run.assert_passed(4);
    for (name, _) in forms {
        assert_eq!(
            run.covered(&format!("T\\A\\t_{name}")),
            vec![place(&format!("src/{name}.php"), 4)],
            "{name}"
        );
    }
}

#[test]
fn line_that_only_an_earlier_test_passed_is_not_in_the_coverage_of_a_later_test() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "require __DIR__ . '/../src/twice.php';\n\
         #[Test] function first(): void { assert_eq(4, \\twice(2)); }\n\
         #[Test] function second(): void { assert_true(true); }\n",
    );

    let run = project.coverage();

    run.assert_passed(2);
    assert_eq!(run.covered("T\\A\\first"), vec![place("src/twice.php", 4)]);
    assert_eq!(run.covered("T\\A\\second"), Vec::new());
}

#[test]
fn lines_passed_only_while_loading_the_test_file_and_in_the_cases_from_function_are_in_no_test() {
    let project = Project::new()
        .file(
            "src/stages.php",
            "<?php\nnamespace App;\nfunction atLoad(): void\n{\n    $x = 1;\n}\nfunction inProvider(): array\n{\n    return [[1], [2]];\n}\nfunction inTest(): int\n{\n    return 1;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/stages.php';\n\
             \\App\\atLoad();\n\
             function rows(): array { return \\App\\inProvider(); }\n\
             #[Test, CasesFrom('rows')] function each(int $n): void { assert_eq(1, \\App\\inTest()); }\n\
             #[Test] function plain(): void { assert_eq(1, \\App\\inTest()); }\n",
        );

    let run = project.coverage();

    run.assert_passed(3);
    for id in ["T\\A\\each[0]", "T\\A\\each[1]", "T\\A\\plain"] {
        assert_eq!(run.covered(id), vec![place("src/stages.php", 13)], "{id}");
    }
}

#[test]
fn places_of_the_code_and_of_its_failures_are_the_same_with_and_without_coverage() {
    let project = with_autoload(Project::new())
        .file("src/Probe.php", PROBE)
        .file("var/Probe.original", PROBE)
        .tests(
            "A",
            "#[Test] function throws(): void { \\App\\Probe::boom(); }\n\
             #[Test] function reports(): void {\n\
             $file = realpath(__DIR__ . '/../src/Probe.php');\n\
             try { \\App\\Probe::boom(); } catch (\\RuntimeException $e) { }\n\
             $seen = [\\App\\Probe::where(), (new \\ReflectionClass(\\App\\Probe::class))->getFileName(), $e->getFile(), $e->getLine(), in_array($file, get_included_files(), true), file_get_contents($file) === file_get_contents(__DIR__ . '/../var/Probe.original')];\n\
             assert_eq([[$file, dirname($file), 8], $file, $file, 13, true, true], $seen);\n\
             fail(json_encode($seen));\n\
             }\n",
        );

    let plain = project.plain();
    let covered = project.coverage();

    assert_eq!(plain.failures(), covered.failures());
    let throws = &covered.failures()["T\\A\\throws"];
    assert_eq!(throws["failures"][0]["file"], "src/Probe.php", "{throws}");
    assert_eq!(throws["failures"][0]["line"], 13, "{throws}");
    let reports = &covered.failures()["T\\A\\reports"];
    assert_eq!(reports["failures"][0]["kind"], "assertion", "{reports}");
    assert!(
        reports["failures"][0]["message"]
            .as_str()
            .unwrap()
            .contains("src\\/Probe.php"),
        "{reports}"
    );
    covered.assert_no_ptest_paths();
    assert_eq!(
        covered.covered("T\\A\\throws"),
        vec![place("src/Probe.php", 13)]
    );
}

#[test]
fn file_functions_behave_as_the_native_ones_inside_a_test_with_coverage() {
    let project = Project::new().tests(
        "A",
        "#[Test] function natives(): void {\n\
         $file = tempnam(sys_get_temp_dir(), 'ptest');\n\
         $handle = fopen($file, 'r+');\n\
         assert_true(fsync($handle));\n\
         assert_eq('plainfile', stream_get_meta_data($handle)['wrapper_type']);\n\
         fclose($handle);\n\
         unlink($file);\n\
         }\n\
         #[Test] function missing(): void { fopen('/ptest/no/such/file', 'r'); }\n\
         #[Test] function mkdir_fails(): void { mkdir('/ptest/no/such/dir/x'); }\n",
    );

    let plain = project.plain();
    let covered = project.coverage();

    assert_eq!(
        covered.results()["T\\A\\natives"]["status"],
        "passed",
        "{}",
        covered.stdout
    );
    assert_eq!(plain.failures(), covered.failures());
    assert_eq!(covered.failures().len(), 2, "{}", covered.stdout);
    let missing = &covered.failures()["T\\A\\missing"]["failures"][0];
    assert_eq!(missing["file"], "tests/A.php", "{missing}");
}

#[test]
fn counts_and_failed_tests_of_a_mixed_run_are_the_same_with_and_without_coverage() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file(
            "src/late.php",
            "<?php\nfunction late($a = 1, $b)\n{\n    return $b;\n}\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/twice.php';\n\
             #[Test] function passes(): void { assert_eq(4, \\twice(2)); }\n\
             #[Test] function fails(): void { assert_eq(5, \\twice(2)); }\n\
             #[Test, Skip('later')] function skipped(): void { assert_true(true); }\n\
             #[Test] function throws(): void { throw new \\LogicException('x'); }\n\
             #[Test, Cases([[1, 2], [2, 4]])] function cases(int $n, int $m): void { assert_eq($m, \\twice($n)); }\n\
             #[Test] function exits(): void { exit(3); }\n\
             #[Test] function compile_time_deprecation(): void { require_once __DIR__ . '/../src/late.php'; assert_eq(2, \\late(1, 2)); }\n",
        )
        .tests(
            "B",
            "#[Test, Isolated] function alone(): void { assert_eq(4, \\twice(2)); }\n\
             #[BeforeEach] function load(): void { require_once __DIR__ . '/../src/twice.php'; }\n\
             #[Test] function after(): void { assert_eq(6, \\twice(3)); }\n",
        );

    let plain = project.plain();
    let covered = project.coverage();

    for key in [
        "total",
        "passed",
        "failed",
        "skipped",
        "not_run",
        "deprecations",
        "warnings",
    ] {
        assert_eq!(
            plain.summary()[key],
            covered.summary()[key],
            "{key}: {}",
            covered.stdout
        );
    }
    assert_eq!(covered.summary()["deprecations"], 1, "{}", covered.stdout);
    let failed = |run: &Run| run.failures().keys().cloned().collect::<Vec<_>>();
    assert_eq!(failed(&plain), failed(&covered));
    assert_eq!(
        failed(&covered),
        vec!["T\\A\\exits", "T\\A\\fails", "T\\A\\throws"]
    );
    assert_eq!(plain.code, covered.code);
}

#[test]
fn lines_passed_in_the_collection_at_the_end_of_a_worker_go_to_the_test_that_waited_for_it() {
    let project = Project::new()
        .file(
            "src/destructed.php",
            "<?php\nfunction destructed(): void\n{\n    $x = 1;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/destructed.php';\n\
             final class Loop { public ?Loop $self = null; public function __construct() { $this->self = $this; } public function __destruct() { \\destructed(); } }\n\
             #[Test] function warm(): void { assert_true(true); }\n\
             #[Test] function leaves(): void { new Loop(); assert_true(true); }\n\
             #[Test] function last(): void { assert_true(true); }\n",
        );

    let run = project.run(
        &["--coverage", "--workers", "1"],
        &[("PTEST_COLLECT_LIMITS", "0:0:1")],
    );

    run.assert_passed(3);
    assert_eq!(run.summary()["collections_skipped"], true, "{}", run.stdout);
    assert_eq!(run.covered("T\\A\\leaves"), Vec::new());
    assert_eq!(
        run.covered("T\\A\\last"),
        vec![place("src/destructed.php", 4)]
    );
}

#[test]
fn unused_array_element_of_an_undefined_variable_fails_with_and_without_coverage_whatever_the_age_of_the_files()
 {
    for aged in [false, true] {
        let project = Project::new()
            .file(
                "src/calc.php",
                "<?php\nfunction calc(int $a): int\n{\n    $debug = [$a, $typo];\n    return $a + 1;\n}\n",
            )
            .tests(
                "A",
                "#[Test] function in_source(): void { require_once __DIR__ . '/../src/calc.php'; assert_eq(2, \\calc(1)); }\n\
                 #[Test] function in_test_file(): void { $x = [1, $typo]; assert_true(true); }\n",
            );
        if aged {
            age(&project, &["src/calc.php", "tests/A.php"], 10);
        }

        let plain = project.plain();
        let covered = project.coverage();

        assert_eq!(plain.summary()["failed"], 2, "{}", plain.stdout);
        assert_eq!(
            plain.results(),
            covered.results(),
            "aged: {aged}\n{}{}",
            covered.stdout,
            covered.stderr
        );
    }
}

#[test]
fn message_of_a_failed_assert_with_a_closure_in_its_arguments_is_the_same_with_and_without_coverage()
 {
    let project = Project::new()
        .file(
            "src/check.php",
            "<?php\nnamespace App;\n\nfunction all_positive(array $xs): bool\n{\n    assert((function () use ($xs) {\n        foreach ($xs as $x) {\n            if ($x <= 0) {\n                return false;\n            }\n        }\n        return true;\n    })());\n    return true;\n}\n\nfunction not_empty(array $xs): bool\n{\n    \\assert((function () use ($xs) {\n        return $xs !== [];\n    })());\n    return true;\n}\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/check.php';\n\
             #[Test] function negative(): void { assert_true(\\App\\all_positive([1, -1])); }\n\
             #[Test] function nothing(): void { assert_true(\\App\\not_empty([])); }\n",
        );

    let plain = project.run(&[], &[]);
    let covered = project.coverage();

    assert_eq!(plain.summary()["failed"], 2, "{}", plain.stdout);
    assert_eq!(plain.results(), covered.results(), "{}", covered.stdout);
    assert_eq!(
        covered.covered("T\\A\\negative"),
        vec![place("src/check.php", 6)]
    );
}

#[test]
fn ticks_of_a_source_file_with_a_ticks_declaration_are_counted_the_same_with_and_without_coverage()
{
    let project = Project::new()
        .file(
            "src/t.php",
            "<?php\ndeclare(ticks=1);\nfunction work(): int\n{\n    $a = 1;\n    $b = 2;\n    return $a + $b;\n}\n",
        )
        .tests(
            "A",
            "#[Test] function counts(): void {\n\
             $n = 0;\n\
             $tick = function () use (&$n): void { $n++; };\n\
             register_tick_function($tick);\n\
             require __DIR__ . '/../src/t.php';\n\
             \\work();\n\
             unregister_tick_function($tick);\n\
             fail(\"ticks: {$n}\");\n\
             }\n",
        );

    let plain = project.plain();
    let covered = project.coverage();

    let message = |run: &Run| run.failures()["T\\A\\counts"]["failures"][0]["message"].clone();
    assert!(
        message(&plain)
            .as_str()
            .is_some_and(|m| m.contains("ticks: ")),
        "{}",
        plain.stdout
    );
    assert_eq!(message(&plain), message(&covered), "{}", covered.stderr);
    assert_eq!(covered.covered("T\\A\\counts"), Vec::new());
}

#[test]
fn second_run_after_editing_a_source_file_runs_the_new_instrumented_code() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );
    let first = project.coverage();
    first.assert_passed(1);
    assert_eq!(first.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
    // 同じ秒のうちに書き換えても、新しいコードが計装されて実行される
    let project = project.file(
        "src/twice.php",
        "<?php\nfunction twice(int $n): int\n{\n    $m = $n;\n    return $m + $n;\n}\n",
    );

    let second = project.coverage();

    second.assert_passed(1);
    assert_eq!(
        second.covered("T\\A\\a"),
        vec![place("src/twice.php", 4), place("src/twice.php", 5)]
    );
}

#[test]
fn phar_files_that_are_not_in_the_map_give_the_same_results_with_and_without_coverage() {
    let project = Project::new().file("src/twice.php", TWICE);
    let var = project.root().join("var");
    fs::create_dir_all(&var).expect("作れる");
    let made = Command::new("php")
        .args(["-d", "phar.readonly=0", "-r"])
        .env("XDEBUG_MODE", "off")
        .arg(
            "foreach ([['plain.phar', null], ['gz.phar', Phar::GZ]] as [$name, $compression]) {\n\
                 $phar = new Phar($name);\n\
                 $phar->addFromString('lib.php', \"<?php\\nfunction from_{$compression}(): string\\n{\\n    return __FILE__;\\n}\\nreturn 7;\\n\");\n\
                 if ($compression !== null) { $phar->compressFiles($compression); }\n\
             }\n\
             $zip = new Phar('zip.phar');\n\
             $zip->addFromString('lib.php', \"<?php\\nreturn 8;\\n\");\n\
             $zip->convertToExecutable(Phar::ZIP);\n",
        )
        .current_dir(&var)
        .output()
        .expect("php を起動できる");
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stdout)
    );
    let project = project.tests(
        "A",
        "#[Test] function plain(): void { $v = include 'phar://' . dirname(__DIR__) . '/var/plain.phar/lib.php'; fail(json_encode([$v, basename(\\from_())])); }\n\
         #[Test] function gz(): void { $v = include 'phar://' . dirname(__DIR__) . '/var/gz.phar/lib.php'; fail(json_encode([$v, basename(\\from_4096())])); }\n\
         #[Test] function zip(): void { $a = include 'phar://' . dirname(__DIR__) . '/var/zip.phar.zip/lib.php'; $b = include 'phar://' . dirname(__DIR__) . '/var/zip.phar.zip/lib.php'; fail(json_encode([$a, $b])); }\n\
         #[Test] function twice_after(): void { require_once dirname(__DIR__) . '/src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );

    let plain = project.plain();
    let covered = project.coverage();

    let message = |run: &Run, id: &str| run.failures()[id]["failures"][0]["message"].clone();
    assert_eq!(
        message(&plain, "T\\A\\plain"),
        "[7,\"lib.php\"]",
        "{}",
        plain.stdout
    );
    assert_eq!(
        message(&plain, "T\\A\\gz"),
        "[7,\"lib.php\"]",
        "{}",
        plain.stdout
    );
    assert_eq!(message(&plain, "T\\A\\zip"), "[8,8]", "{}", plain.stdout);
    assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
    assert_eq!(
        covered.covered("T\\A\\twice_after"),
        vec![place("src/twice.php", 4)]
    );
}

#[test]
fn xdebug_loaded_php_gets_the_same_results_with_and_without_coverage_and_coverage_is_taken() {
    let modules = Command::new("php")
        .arg("-m")
        .output()
        .expect("php を起動できる");
    if !String::from_utf8_lossy(&modules.stdout).contains("Xdebug") {
        eprintln!("この php は Xdebug を読み込まないので、Xdebug を読み込んだ場合を飛ばす");
        return;
    }
    let project = with_autoload(Project::new())
        .file("src/Probe.php", PROBE)
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            &format!("{USES_TWICE}#[Test] function throws(): void {{ \\App\\Probe::boom(); }}\n"),
        );
    for mode in ["coverage", "develop,debug", "off"] {
        let env = [("XDEBUG_MODE", mode)];
        let plain = project.run(&[], &env);
        let covered = project.run(&["--coverage"], &env);

        assert_eq!(plain.summary()["passed"], 1, "{mode}: {}", plain.stdout);
        assert_eq!(
            plain.results(),
            covered.results(),
            "{mode}: {}",
            covered.stderr
        );
        assert_eq!(
            covered.covered("T\\A\\a"),
            vec![place("src/twice.php", 4)],
            "{mode}"
        );
        assert_eq!(
            covered.covered("T\\A\\throws"),
            vec![place("src/Probe.php", 13)],
            "{mode}"
        );
    }
}
