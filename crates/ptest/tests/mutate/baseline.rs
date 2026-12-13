use super::*;

#[test]
fn tests_of_a_file_that_fails_to_load_and_a_test_whose_cases_from_throws_fail() {
    let project = marked_project()
        .tests(
            "Broken",
            "throw new \\RuntimeException('cannot load');\n#[Test]\nfunction never(): void { assert_true(true); }\n",
        )
        .tests(
            "Data",
            "function rows(): array { throw new \\RuntimeException('no rows'); }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction uses(int $n): void { assert_true(true); }\n",
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Broken\\never".to_owned(), "T\\Data\\uses".to_owned()]
    );
    let kinds: Vec<&Value> = run
        .of_type("test")
        .iter()
        .map(|t| &t["failures"][0]["kind"])
        .collect();
    assert!(kinds.contains(&&Value::from("load")), "{}", run.stdout);
    assert!(kinds.contains(&&Value::from("data")), "{}", run.stdout);
}

#[test]
fn a_skipped_test_is_not_run_nor_reported() {
    let project = marked_project().tests(
        "Skips",
        &format!(
            "#[Test]\n#[Skip('later')]\nfunction skipped(): void {{ {MARK_CHILD} fail('ran'); }}\n#[Test]\nfunction runs(): void {{ assert_true(true); }}\n"
        ),
    );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(marks_named(&project, "child-").is_empty());
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
}

#[test]
fn filtering_mutants_by_path_or_id_still_runs_every_test_in_the_pass_record_run() {
    let project = adding_project().tests(
        "Other",
        &format!("#[Test]\nfunction elsewhere(): void {{ {MARK_CHILD} assert_true(true); }}\n"),
    );
    let run = project.mutate(&["src/math.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(marks_named(&project, "child-").len(), 1);
}

#[test]
fn tests_that_fail_in_the_pass_record_run_are_the_tests_that_fail_in_run_when_no_test_depends_on_another_file()
 {
    let project = marked_project()
        .file(
            "src/calc.php",
            "<?php\nfunction half($n) {\n    return intdiv(\n        $n,\n        2\n    ) + 0;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/calc.php';\n",
        )
        .tests(
            "Kinds",
            "final class Box { public static int $value = 0; }\n\
             #[Test]\nfunction asserts(): void { assert_eq(3, \\half(4)); }\n\
             #[Test]\nfunction throws(): void { throw new \\LogicException('x'); }\n\
             #[Test]\nfunction warns(): void { $a = []; $a['missing']; assert_true(true); }\n\
             #[Test]\nfunction nothing(): void { }\n\
             #[Test]\nfunction passes(): void { assert_eq(2, \\half(4)); }\n\
             #[Test]\nfunction sets(): void { Box::$value = 5; assert_eq(5, Box::$value); }\n\
             #[Test]\nfunction reads_what_sets_left(): void { assert_eq(5, Box::$value); }\n",
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), failed_in_run(&project));
    assert_eq!(run.failed_tests().len(), 4);
}

#[test]
fn a_failure_after_a_multi_line_expression_is_reported_at_the_same_line_as_in_run() {
    let project = marked_project()
        .file(
            "src/multi.php",
            "<?php\nfunction multi($a, $b) {\n    $x = $a\n        +\n        $b\n        * 2;\n    throw new \\RuntimeException((string) $x);\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/multi.php';\n",
        )
        .tests(
            "Multi",
            "#[Test]\nfunction fails(): void { \\multi(1, 2); }\n",
        );
    let in_run = project.command(&["run", "--format", "jsonl"]);
    let run = project.mutate(&[]);
    let place = |lines: Vec<&Value>| lines[0]["failures"][0]["trace"][0].clone();
    assert_eq!(
        place(run.of_type("test")),
        place(in_run.of_type("test")),
        "{}",
        run.stdout
    );
    assert_eq!(place(run.of_type("test"))["line"], 7);
}

#[test]
fn short_circuit_operands_are_evaluated_in_the_same_order_and_number_as_in_run() {
    let project = marked_project()
        .file(
            "src/logic.php",
            "<?php\nfunction both($a, $b) {\n    return $a() && $b();\n}\nfunction either($a, $b) {\n    return $a() || $b();\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/logic.php';\n",
        )
        .tests(
            "Logic",
            "#[Test]\nfunction calls_in_order(): void {\n\
             $log = [];\n\
             $t = function () use (&$log) { $log[] = 't'; return true; };\n\
             $f = function () use (&$log) { $log[] = 'f'; return false; };\n\
             \\both($f, $t); \\both($t, $f); \\either($t, $f); \\either($f, $t);\n\
             assert_eq(['f', 't', 'f', 't', 'f', 't'], $log);\n}\n",
        );
    let run = project.mutate(&[]);
    assert!(
        run.of_type("test").is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
}
