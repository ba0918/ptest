use super::*;

#[test]
fn coverage_in_the_summary_is_the_lines_tests_passed_out_of_the_recorded_lines_of_the_sources() {
    let project = Project::new()
        .file(
            "src/work.php",
            &format!(
                "<?php\n{}{}",
                statements("forty", 40),
                statements("sixty", 60)
            ),
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/work.php';\n\
             #[Test] function works(): void { \\forty(); assert_true(true); }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(
        coverage_of(&run),
        &serde_json::json!({"lines_total": 100, "lines_covered": 40, "percent": 40.0, "branches_total": 0, "branches_covered": 0, "branches_percent": null})
    );
}

#[test]
fn lines_of_a_source_file_that_no_test_loads_are_in_the_total() {
    let project = Project::new()
        .file("src/used.php", &format!("<?php\n{}", statements("used", 1)))
        .file("src/unused.php", &format!("<?php\n{}", statements("unused", 3)))
        .tests(
            "A",
            "#[Test] function uses(): void { require __DIR__ . '/../src/used.php'; \\used(); assert_true(true); }\n",
        );

    let run = project.coverage();

    assert_eq!(coverage_of(&run)["lines_total"], 4, "{}", run.stdout);
    assert_eq!(coverage_of(&run)["lines_covered"], 1, "{}", run.stdout);
}

#[test]
fn percent_is_null_when_the_sources_have_no_recorded_line() {
    let project = Project::new()
        .file("src/top.php", "<?php\n$x = 1;\n")
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");

    let run = project.coverage();

    assert_eq!(
        coverage_of(&run),
        &serde_json::json!({"lines_total": 0, "lines_covered": 0, "percent": null, "branches_total": 0, "branches_covered": 0, "branches_percent": null})
    );
}

#[test]
fn percent_is_rounded_half_up_to_one_decimal_place() {
    for (calls, percent) in [("\\a();", 33.3), ("\\a(); \\b();", 66.7)] {
        let project = Project::new()
            .file(
                "src/three.php",
                &format!(
                    "<?php\n{}{}{}",
                    statements("a", 1),
                    statements("b", 1),
                    statements("c", 1)
                ),
            )
            .tests(
                "A",
                &format!(
                    "require __DIR__ . '/../src/three.php';\n\
                     #[Test] function calls(): void {{ {calls} assert_true(true); }}\n"
                ),
            );

        let run = project.coverage();

        assert_eq!(coverage_of(&run)["percent"], percent, "{}", run.stdout);
    }
}

#[test]
fn lines_passed_only_in_the_cases_from_function_or_while_making_case_values_are_not_covered() {
    let project = Project::new()
        .file(
            "src/stages.php",
            "<?php\nnamespace App;\nfunction inProvider(): array\n{\n    return [[1]];\n}\nfinal class Made\n{\n    public function __construct()\n    {\n        $this->x = 1;\n    }\n    public int $x = 0;\n}\nfunction inTest(): int\n{\n    return 1;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/stages.php';\n\
             function rows(): array { return \\App\\inProvider(); }\n\
             #[Test, CasesFrom('rows')] function from(int $n): void { assert_eq(1, \\App\\inTest()); }\n\
             #[Test, Cases([[new \\App\\Made()]])] function made(\\App\\Made $m): void { assert_eq(1, \\App\\inTest()); }\n",
        );

    let run = project.coverage();

    run.assert_passed(2);
    assert_eq!(coverage_of(&run)["lines_total"], 3, "{}", run.stdout);
    assert_eq!(coverage_of(&run)["lines_covered"], 1, "{}", run.stdout);
}

#[test]
fn lines_passed_only_while_loading_the_bootstrap_or_the_test_file_are_not_covered() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "src/stages.php",
            "<?php\nnamespace App;\nfunction atBoot(): void\n{\n    $x = 1;\n}\nfunction atLoad(): void\n{\n    $x = 1;\n}\nfunction inTest(): int\n{\n    return 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/stages.php';\n\\App\\atBoot();\n",
        )
        .tests(
            "A",
            "\\App\\atLoad();\n\
             #[Test] function a(): void { assert_eq(1, \\App\\inTest()); }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(coverage_of(&run)["lines_total"], 3, "{}", run.stdout);
    assert_eq!(coverage_of(&run)["lines_covered"], 1, "{}", run.stdout);
}

#[test]
fn source_file_reached_by_two_paths_is_counted_once() {
    let project = Project::new()
        .file("src/real.php", &format!("<?php\n{}", statements("real", 2)))
        .tests(
            "A",
            "#[Test] function a(): void { require __DIR__ . '/../src/alias.php'; \\real(); assert_true(true); }\n",
        );
    std::os::unix::fs::symlink("real.php", project.root().join("src/alias.php"))
        .expect("リンクを作れる");

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(
        coverage_of(&run),
        &serde_json::json!({"lines_total": 2, "lines_covered": 2, "percent": 100.0, "branches_total": 0, "branches_covered": 0, "branches_percent": null})
    );
}

#[test]
fn lines_of_files_with_a_ticks_declaration_or_halt_compiler_are_not_in_the_total() {
    let project = Project::new()
        .file(
            "src/ticks.php",
            &format!("<?php\ndeclare(ticks=1);\n{}", statements("ticked", 2)),
        )
        .file(
            "src/halt.php",
            &format!("<?php\n{}__halt_compiler();data", statements("halted", 2)),
        )
        .file("src/plain.php", &format!("<?php\n{}", statements("plain", 1)))
        .tests(
            "A",
            "require __DIR__ . '/../src/ticks.php';\n\
             require __DIR__ . '/../src/halt.php';\n\
             require __DIR__ . '/../src/plain.php';\n\
             #[Test] function a(): void { \\ticked(); \\halted(); \\plain(); assert_true(true); }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(
        coverage_of(&run),
        &serde_json::json!({"lines_total": 1, "lines_covered": 1, "percent": 100.0, "branches_total": 0, "branches_covered": 0, "branches_percent": null})
    );
}

#[test]
fn coverage_is_in_the_summary_even_when_every_test_is_skipped() {
    let project = Project::new()
        .file("src/work.php", &format!("<?php\n{}", statements("work", 2)))
        .tests(
            "A",
            "#[Test, Skip('後で')] function later(): void { assert_true(true); }\n",
        );

    let run = project.coverage();

    assert_eq!(
        coverage_of(&run),
        &serde_json::json!({"lines_total": 2, "lines_covered": 0, "percent": 0.0, "branches_total": 0, "branches_covered": 0, "branches_percent": null})
    );
}

#[test]
fn text_summary_has_a_line_of_coverage_after_the_counts() {
    let counted = Project::new()
        .file(
            "src/three.php",
            &format!("<?php\n{}{}", statements("a", 1), statements("b", 2)),
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/three.php';\n\
             #[Test] function a(): void { \\a(); assert_true(true); }\n",
        );
    let nothing = Project::new()
        .file("src/top.php", "<?php\n$x = 1;\n")
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    let text = |project: &Project, args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.arg("run").args(args);
        project.execute(command, &[]).1
    };

    // (プロジェクト、--coverage で件数の行の後に増える行(穴のあるファイルの行、穴の無いファイルの数の行、
    // カバレッジの行、通っていない位置を見るコマンドの行)が含むもの)
    let cases: [(&Project, &[&[&str]]); 2] = [
        (
            &counted,
            &[
                &["src/three.php", "33.3", "1/3"],
                &["33.3", "1/3"],
                &["ptest coverage src"],
            ],
        ),
        (&nothing, &[&["1"], &[]]),
    ];
    for (project, added) in cases {
        let stdout = text(project, &["--coverage"]);
        let plain = text(project, &[]);
        let counts_of = |text: &str| {
            text.lines()
                .position(|l| l.contains(" passed  ") && l.contains(" failed  "))
                .unwrap_or_else(|| panic!("{text}"))
        };
        let (counts, plain_counts) = (counts_of(&stdout), counts_of(&plain));
        let lines: Vec<&str> = stdout.lines().collect();
        let rest = counts + 1 + added.len();
        assert!(rest <= lines.len(), "{stdout}");
        for (line, parts) in lines[counts + 1..rest].iter().zip(added) {
            for part in *parts {
                assert!(line.contains(part), "{part}: {stdout}");
            }
        }
        assert!(!lines[rest - 1].contains("src/three.php"), "{stdout}");
        assert_eq!(
            lines[rest..],
            plain.lines().skip(plain_counts + 1).collect::<Vec<_>>()[..],
            "{stdout}{plain}"
        );
        assert!(!plain.contains("Coverage:"), "--coverage なしには出ない");
    }
}
