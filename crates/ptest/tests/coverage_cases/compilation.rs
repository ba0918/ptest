use super::*;

#[test]
fn source_file_that_php_cannot_compile_even_as_written_is_left_out_and_the_run_goes_on() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file(
            "src/collide.php",
            "<?php\nnamespace N;\nuse Other\\X;\nclass X {\n    public function f(): int\n    {\n        return 1;\n    }\n}\n",
        )
        .tests(
            "A",
            "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n\
             #[Test] function loads_it(): void { require __DIR__ . '/../src/collide.php'; }\n",
        );

    let plain = project.plain();
    let run = project.coverage();

    assert_eq!(plain.code, Some(1), "{}", plain.stdout);
    assert_eq!(
        plain.results(),
        run.results(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
    // 外したファイルの行は、分母にも入らない
    assert_eq!(
        run.summary()["coverage"]["lines_total"],
        1,
        "{}",
        run.stdout
    );
}

#[test]
fn source_files_that_declare_the_same_function_are_each_instrumented_whatever_the_number_of_workers()
 {
    let project = Project::new()
        .file("src/a.php", DUP_A)
        .file("src/b.php", DUP_B)
        .file(
            "src/c.php",
            "<?php\nfunction other(): int\n{\n    return 3;\n}\n",
        )
        .tests(
            "A",
            "#[Test] function uses_b(): void {\n\
             require __DIR__ . '/../src/b.php';\n\
             require __DIR__ . '/../src/c.php';\n\
             assert_eq(2, \\dup());\n\
             assert_eq(3, \\other());\n\
             }\n",
        )
        .tests("B", "#[Test] function b(): void { assert_true(true); }\n")
        .tests("C", "#[Test] function c(): void { assert_true(true); }\n");

    for workers in ["1", "3"] {
        let run = project.run(&["--coverage", "--workers", workers], &[]);

        run.assert_passed(3);
        assert_eq!(
            run.covered("T\\A\\uses_b"),
            vec![place("src/b.php", 4), place("src/c.php", 4)],
            "workers: {workers}"
        );
    }
}

#[test]
fn child_class_whose_parent_has_two_variants_in_the_sources_runs_with_coverage() {
    let base = |param: &str, value: u32| {
        format!(
            "<?php\nclass Base\n{{\n    public function f({param} $x): int\n    {{\n        return {value};\n    }}\n}}\n"
        )
    };
    let project = Project::new()
        .file("src/a1/Base.php", &base("int", 1))
        .file("src/a2/Base.php", &base("string", 2))
        .file(
            "src/z/Child.php",
            "<?php\nclass Child extends Base\n{\n    public function f(string $x): int\n    {\n        return 3;\n    }\n}\n",
        )
        .tests(
            "A",
            "#[Test] function uses(): void {\n\
             require __DIR__ . '/../src/a2/Base.php';\n\
             require __DIR__ . '/../src/z/Child.php';\n\
             assert_eq(3, (new \\Child())->f('x'));\n\
             }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(run.covered("T\\A\\uses"), vec![place("src/z/Child.php", 6)]);
}

#[test]
fn instrumented_copy_that_php_cannot_compile_while_the_original_can_stops_the_run() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");

    let run = project.run(
        &["--coverage"],
        &[("PTEST_BREAK_INSTRUMENTED", "src/twice.php")],
    );

    let error = stopped(&run);
    assert_eq!(error["locations"][0]["file"], "src/twice.php", "{error}");
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("instrument"), "{message}");
    run.assert_no_ptest_paths();
}
