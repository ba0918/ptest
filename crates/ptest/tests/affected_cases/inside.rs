//! 関数の本体の中の変更、全件に戻る条件、カバレッジの取り直し、出力、CI への持ち込み。

use super::*;

const MATH: &str = "<?php\nfunction add(int $a, int $b): int\n{\n    if ($a < 0) {\n        return 0;\n    }\n    return $a + $b;\n}\n\nfunction mul(int $a, int $b): int\n{\n    return $a * $b;\n}\n";

/// `src/math.php` の `add()` を `tests/A.php` の `adds` が、`mul()` を `tests/B.php` の `muls` が通る
/// プロジェクト。
fn math_project() -> Project {
    let project = Project::new();
    project
        .file("src/math.php", MATH)
        .tests(
            "A",
            "#[Test] function adds(): void { require_once __DIR__ . '/../src/math.php'; assert_eq(3, \\add(1, 2)); }\n",
        )
        .tests(
            "B",
            "#[Test] function muls(): void { require_once __DIR__ . '/../src/math.php'; assert_eq(6, \\mul(2, 3)); }\n",
        );
    project
}

/// `from` の `.ptest/coverage/` を `to` に写す。
fn copy_coverage(from: &Project, to: &Project) {
    let source = from.root().join(".ptest/coverage");
    let target = to.root().join(".ptest/coverage");
    fs::create_dir_all(&target).expect("作れる");
    for entry in fs::read_dir(source).expect("読める") {
        let entry = entry.expect("読める");
        fs::copy(entry.path(), target.join(entry.file_name())).expect("写せる");
    }
}

#[test]
fn only_the_tests_passing_a_function_whose_body_changed_are_run() {
    let project = math_project();
    project.coverage();

    project.edit("src/math.php", "return $a * $b;", "return $b * $a;");
    project.affected().assert_selected(&["T\\B\\muls"]);

    // どのテストも通っていない分岐の行でも、その関数を通るテストを選ぶ
    project.edit("src/math.php", "return 0;", "return -1;");
    project.affected().assert_selected(&["T\\A\\adds"]);

    // 変えていない関数の前に行を足しただけでは、何も選ばない
    project.edit("src/math.php", "<?php\n", "<?php\n\n\n\n");
    project.affected().assert_selected(&[]);
}

#[test]
fn a_test_left_out_by_the_filter_keeps_the_version_it_was_covered_with() {
    let project = math_project();
    project.coverage();
    project.edit("src/math.php", "return $a * $b;", "return $b * $a;");

    // muls を外して取り直しても、muls のカバレッジは変える前の版のまま
    let retaken = project.run(&["--coverage", "--filter", "adds"]);
    assert_eq!(
        retaken.code,
        Some(0),
        "{}{}",
        retaken.stdout,
        retaken.stderr
    );

    project.affected().assert_selected(&["T\\B\\muls"]);
}

#[test]
fn after_a_watched_file_changes_every_directory_runs_in_full_until_it_is_covered_again() {
    let project = Project::new();
    // テストファイルは tests/ の1つ下に置くので、src/ はもう1つ上にある
    let test_file = |space: &str| {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{space};"));
        format!("{header}{}", USES_TWICE.replace("/../src/", "/../../src/"))
    };
    project
        .file("src/twice.php", TWICE)
        .file("tests/Unit/A.php", &test_file("Unit"))
        .file("tests/Integration/B.php", &test_file("Integration"));
    project.coverage();
    project.coverage();
    project.file("ptest.toml", "# 書き足した\n");

    let unit = project.run(&["--affected", "tests/Unit"]);
    assert_eq!(unit.code, Some(0), "{}", unit.stdout);
    unit.assert_full();
    assert_eq!(unit.ran(), BTreeSet::from(["T\\Unit\\a".to_owned()]));

    let integration = project.run(&["--affected", "tests/Integration"]);
    assert_eq!(integration.code, Some(0), "{}", integration.stdout);
    integration.assert_full();
    assert_eq!(
        integration.ran(),
        BTreeSet::from(["T\\Integration\\a".to_owned()])
    );

    project.affected().assert_selected(&[]);
}

#[test]
fn with_a_filter_only_the_tests_it_keeps_are_candidates_and_run() {
    let project = math_project();
    project.coverage();
    project
        .edit("src/math.php", "return $a * $b;", "return $b * $a;")
        .edit("src/math.php", "return $a + $b;", "return $b + $a;");

    let run = project.run(&["--affected", "--filter", "adds"]);

    run.assert_selected(&["T\\A\\adds"]);
    assert_eq!(run.affected()["candidates"], 1, "{}", run.stdout);
}

#[test]
fn a_change_to_any_watched_file_runs_every_test_and_a_missing_watched_path_is_not_an_error() {
    let project = Project::new();
    project
        .file(
            "ptest.toml",
            "bootstrap = \"bootstrap.php\"\naffected_watch = [\"fixtures/data.txt\", \"missing/*.txt\"]\n",
        )
        .file("bootstrap.php", "<?php\n")
        .file("composer.lock", "{}\n")
        .file("tests/helper.php", "<?php\n")
        .file("fixtures/data.txt", "1\n")
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE)
        .tests("B", "#[Test] function b(): void { assert_true(true); }\n");
    project.coverage();
    project.affected().assert_selected(&[]);

    for (file, from, to) in [
        ("bootstrap.php", "<?php\n", "<?php\n// 書き足した\n"),
        ("ptest.toml", "bootstrap", "# 書き足した\nbootstrap"),
        ("composer.lock", "{}", "{ }"),
        ("tests/helper.php", "<?php\n", "<?php\n\n"),
        ("fixtures/data.txt", "1", "2"),
    ] {
        project.edit(file, from, to);

        let run = project.affected();

        assert_eq!(run.code, Some(0), "{file}: {}{}", run.stdout, run.stderr);
        run.assert_full();
        assert_eq!(run.ran().len(), 2, "{file}: {}", run.stdout);
        project.affected().assert_selected(&[]);
    }
}

#[test]
fn coverage_retaken_by_affected_replaces_the_lines_passed_as_well_as_the_version() {
    let project = Project::new();
    project
        .file(
            "src/fg.php",
            "<?php\nfunction f(): int\n{\n    return 1;\n}\n\nfunction g(): int\n{\n    return 0;\n}\n",
        )
        .tests(
            "A",
            "#[Test] function uses_f(): void { require_once __DIR__ . '/../src/fg.php'; assert_eq(1, \\f()); }\n",
        )
        .tests("B", "#[Test] function other(): void { assert_true(true); }\n");
    project.coverage();

    project.edit("src/fg.php", "return 1;", "return 2 - 1;");
    project.affected().assert_selected(&["T\\A\\uses_f"]);
    project.affected().assert_selected(&[]);

    project.edit("src/fg.php", "return 2 - 1;", "return 1 + g();");
    project.affected().assert_selected(&["T\\A\\uses_f"]);
    project.edit("src/fg.php", "return 0;", "return 1 - 1;");
    project.affected().assert_selected(&["T\\A\\uses_f"]);
}

#[test]
fn summary_and_text_line_tell_the_candidates_the_selected_and_the_reason_for_a_full_run() {
    let project = math_project();
    project.coverage();
    project.edit("src/math.php", "return $a * $b;", "return $b * $a;");

    let selected = project.affected();
    selected.assert_selected(&["T\\B\\muls"]);
    assert_eq!(selected.summary()["total"], 1, "{}", selected.stdout);
    assert_eq!(selected.affected()["candidates"], 2, "{}", selected.stdout);

    project.edit("src/math.php", "return $b * $a;", "return $a * $b;");
    let (code, text) = project.run_text(&["--affected"]);
    assert_eq!(code, Some(0), "{text}");
    let first = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .expect("行がある");
    assert!(first.contains("Affected tests"), "{text}");
    assert!(first.contains('2') && first.contains('1'), "{text}");

    fs::remove_dir_all(project.root().join(".ptest/coverage")).expect("消せる");
    let full = project.affected();
    full.assert_full();
    assert_eq!(full.summary()["total"], 2, "{}", full.stdout);
    assert_eq!(full.affected()["candidates"], 2, "{}", full.stdout);
    assert_eq!(full.affected()["selected"], 2, "{}", full.stdout);
    let reason = full.affected()["full_reason"]
        .as_str()
        .expect("文字列")
        .to_owned();

    fs::remove_dir_all(project.root().join(".ptest/coverage")).expect("消せる");
    let (code, text) = project.run_text(&["--affected"]);
    assert_eq!(code, Some(0), "{text}");
    let first = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .expect("行がある");
    assert!(first.contains("Affected tests"), "{text}");
    assert!(text.contains(&reason), "{text}");
}

#[test]
fn coverage_copied_to_a_checkout_elsewhere_is_compared_as_it_is() {
    let original = math_project();
    original.coverage();
    let copy = math_project();
    copy_coverage(&original, &copy);

    copy.affected().assert_selected(&[]);
    copy.edit("src/math.php", "return $a * $b;", "return $b * $a;");
    copy.affected().assert_selected(&["T\\B\\muls"]);
}

#[test]
fn a_changed_test_file_runs_all_its_tests_and_no_others() {
    let project = math_project();
    project.tests(
        "A",
        "#[Test] function adds(): void { require_once __DIR__ . '/../src/math.php'; assert_eq(3, \\add(1, 2)); }\n\
         #[Test] function nothing(): void { assert_true(true); }\n",
    );
    project.coverage();

    project.edit("tests/A.php", "assert_true(true);", "assert_false(false);");

    project
        .affected()
        .assert_selected(&["T\\A\\adds", "T\\A\\nothing"]);
}

#[test]
fn a_new_test_without_coverage_is_run_and_no_coverage_at_all_runs_every_test() {
    let project = math_project();
    project.coverage();

    project.tests(
        "C",
        "#[Test] function added(): void { assert_true(true); }\n",
    );
    project.affected().assert_selected(&["T\\C\\added"]);

    fs::remove_dir_all(project.root().join(".ptest/coverage")).expect("消せる");
    let full = project.affected();
    full.assert_full();
    assert_eq!(full.ran().len(), 3, "{}", full.stdout);
}

#[test]
fn a_change_inside_a_closure_counts_as_a_change_of_the_named_function_around_it() {
    let project = Project::new();
    project
        .file(
            "src/apply.php",
            "<?php\nfunction apply(): int\n{\n    $f = function (): int {\n        return 1;\n    };\n    return $f();\n}\n",
        )
        .tests(
            "A",
            "#[Test] function applies(): void { require_once __DIR__ . '/../src/apply.php'; assert_eq(1, \\apply()); }\n",
        )
        .tests("B", "#[Test] function other(): void { assert_true(true); }\n");
    project.coverage();

    project.edit("src/apply.php", "return 1;", "return 2 - 1;");

    project.affected().assert_selected(&["T\\A\\applies"]);
}

#[test]
fn a_source_file_rewritten_by_a_test_is_compared_with_the_content_that_was_instrumented() {
    let project = Project::new();
    project
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function rewrites(): void {\n\
             require_once __DIR__ . '/../src/twice.php';\n\
             assert_eq(4, \\twice(2));\n\
             $path = __DIR__ . '/../src/twice.php';\n\
             file_put_contents($path, str_replace('$n * 2', '$n + $n', file_get_contents($path)));\n\
             }\n",
        )
        .tests("B", "#[Test] function other(): void { assert_true(true); }\n");
    project.coverage();

    project.affected().assert_selected(&["T\\A\\rewrites"]);
}

#[test]
fn one_test_covered_by_another_ptest_version_runs_every_test() {
    let project = math_project();
    project.coverage();
    let test_file = Path::new("tests/A.php");
    let mut version =
        ptest_runner::store::version_of(project.root(), test_file, "T\\A\\adds").expect("版がある");
    version.ptest = format!("{}-other", version.ptest);
    ptest_runner::store::set_version(project.root(), test_file, "T\\A\\adds", &version)
        .expect("書ける");

    let run = project.affected();

    run.assert_full();
    assert_eq!(run.ran().len(), 2, "{}", run.stdout);
}

#[test]
fn a_watched_file_inside_the_sources_runs_every_test_when_it_changes() {
    let project = math_project();
    project
        .file("ptest.toml", "affected_watch = [\"src/*.json\"]\n")
        .file("src/data.json", "{}\n");
    project.coverage();

    project.edit("src/data.json", "{}", "{\"a\": 1}");

    project.affected().assert_full();
}

#[test]
fn sources_outside_the_root_are_compared_after_copying_to_the_same_layout_elsewhere() {
    let make = || {
        let project = Project::at(tempfile::tempdir().expect("一時ディレクトリ"), "app");
        let shared = project.root().join("../shared/src");
        fs::create_dir_all(&shared).expect("作れる");
        fs::write(shared.join("math.php"), MATH).expect("書ける");
        project
            .file("ptest.toml", "sources = [\"../shared/src\"]\n")
            .tests(
                "A",
                "#[Test] function adds(): void { require_once __DIR__ . '/../../shared/src/math.php'; assert_eq(3, \\add(1, 2)); }\n",
            )
            .tests(
                "B",
                "#[Test] function muls(): void { require_once __DIR__ . '/../../shared/src/math.php'; assert_eq(6, \\mul(2, 3)); }\n",
            );
        project
    };
    let original = make();
    original.coverage();
    let copy = make();
    copy_coverage(&original, &copy);

    copy.affected().assert_selected(&[]);
    copy.edit(
        "../shared/src/math.php",
        "return $a * $b;",
        "return $b * $a;",
    );
    copy.affected().assert_selected(&["T\\B\\muls"]);
}

#[test]
fn affected_tells_no_coverage_percentage() {
    let project = math_project();
    project.coverage();

    let run = project.affected();
    assert!(run.summary().get("coverage").is_none(), "{}", run.stdout);

    let (code, text) = project.run_text(&["--affected"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(!text.contains("Coverage:"), "{text}");
}

#[test]
fn a_statement_added_to_an_empty_function_sharing_a_line_with_another_selects_the_test_using_it() {
    let project = Project::new();
    project
        .file(
            "src/hooks.php",
            "<?php\nfunction unused(): int { return 1; } function hook(): void {}\n",
        )
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function hooks(): void { require_once __DIR__ . '/../src/hooks.php'; \\hook(); assert_true(true); }\n",
        )
        .tests("B", USES_TWICE);
    project.coverage();

    project.edit(
        "src/hooks.php",
        "function hook(): void {}",
        "function hook(): void { throw new \\RuntimeException('壊した'); }",
    );

    let run = project.affected();
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.ran(),
        BTreeSet::from(["T\\A\\hooks".to_owned()]),
        "{}",
        run.stdout
    );
}
