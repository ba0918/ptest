//! テストの外(準備ファイルとテストファイルの読み込み、`#[CasesFrom]` の関数)で通った関数。

use super::*;

const APP: &str = "<?php\nfinal class App\n{\n    public static function configure(): int\n    {\n        return 1;\n    }\n}\n";

const TABLE: &str = "<?php\nfinal class Table\n{\n    public static function rows(): array\n    {\n        return [[1], [2]];\n    }\n}\n";

const CALC: &str = "<?php\nfinal class Calc\n{\n    public static function double(int $n): int\n    {\n        return $n * 2;\n    }\n}\n";

const BOOTSTRAP: &str = "<?php\nrequire __DIR__ . '/src/App.php';\nrequire __DIR__ . '/src/Table.php';\nrequire __DIR__ . '/src/Calc.php';\nApp::configure();\n";

/// 準備ファイルが `App::configure()` を呼び、`tests/A.php` の `#[CasesFrom]` の関数が `Table::rows()` を
/// 呼ぶプロジェクト。`tests/A.php` には `#[CasesFrom]` を付けないテスト `also` もある。どのテストも
/// `Calc::double()` だけを通る。
fn outside_project() -> Project {
    let project = Project::new();
    project
        .file("ptest.toml", "bootstrap = \"bootstrap.php\"\n")
        .file("bootstrap.php", BOOTSTRAP)
        .file("src/App.php", APP)
        .file("src/Table.php", TABLE)
        .file("src/Calc.php", CALC)
        .tests(
            "A",
            "function rows(): array { return \\Table::rows(); }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction doubles(int $n): void { assert_eq($n * 2, \\Calc::double($n)); }\n\
             #[Test] function also(): void { assert_eq(6, \\Calc::double(3)); }\n",
        )
        .tests(
            "B",
            "#[Test] function plain(): void { assert_eq(4, \\Calc::double(2)); }\n",
        );
    project
}

#[test]
fn lines_passed_outside_the_tests_are_not_counted_in_the_coverage() {
    let project = outside_project();

    let run = project.coverage();

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let coverage = &run.summary()["coverage"];
    // 通過記録を置いた行は、3つの関数の return の行。テストの実行中に通るのは Calc::double() の行だけ
    assert_eq!(coverage["lines_total"], 3, "{}", run.stdout);
    assert_eq!(coverage["lines_covered"], 1, "{}", run.stdout);
}

#[test]
fn a_function_passed_by_a_cases_from_provider_selects_the_tests_of_that_file() {
    let project = outside_project();
    project.coverage();

    project.edit(
        "src/Table.php",
        "return [[1], [2]];",
        "return [[1], [2], [3]];",
    );

    let run = project.affected();
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.affected()["full_reason"], Value::Null, "{}", run.stdout);
    let ran = run.ran();
    assert!(ran.contains("T\\A\\also"), "{}", run.stdout);
    assert!(
        ran.iter().any(|id| id.starts_with("T\\A\\doubles[")),
        "{}",
        run.stdout
    );
    assert!(!ran.contains("T\\B\\plain"), "{}", run.stdout);
    assert_eq!(run.affected()["selected"], 2, "{}", run.stdout);
}

#[test]
fn a_test_covered_earlier_is_judged_by_the_bootstrap_lines_of_its_own_run() {
    let project = Project::new();
    project
        .file("ptest.toml", "bootstrap = \"bootstrap.php\"\n")
        .file(
            "bootstrap.php",
            "<?php\nrequire __DIR__ . '/src/Val.php';\ndefine('V', Val::value());\n",
        )
        .file(
            "src/Val.php",
            "<?php\nfinal class Val\n{\n    public static function value(): int\n    {\n        return 1;\n    }\n}\n",
        )
        .tests(
            "A",
            "#[Test] function first(): void { assert_true(true); }\n\
             #[Test] function second(): void { assert_eq(1, V); }\n",
        );
    project.coverage();
    project.edit(
        "bootstrap.php",
        "define('V', Val::value());",
        "define('V', 1);",
    );
    let first = project.run(&["--coverage", "--filter", "first"]);
    assert_eq!(first.code, Some(0), "{}{}", first.stdout, first.stderr);
    project
        .edit(
            "bootstrap.php",
            "define('V', 1);",
            "define('V', Val::value());",
        )
        .edit("src/Val.php", "return 1;", "return 2;");

    let run = project.run(&["--affected", "--filter", "second"]);

    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.ran(),
        BTreeSet::from(["T\\A\\second".to_owned()]),
        "{}",
        run.stdout
    );
}

#[test]
fn a_cases_from_test_with_a_case_whose_coverage_was_lost_is_selected() {
    let project = Project::new();
    project
        .file("data/state.txt", "crash\n")
        .file("src/Calc.php", CALC)
        .tests(
            "A",
            "function rows(): array { return [[1], [2]]; }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction doubles(int $n): void {\n\
                 require_once __DIR__ . '/../src/Calc.php';\n\
                 if ($n === 2 && trim(file_get_contents(__DIR__ . '/../data/state.txt')) === 'crash') { exit(1); }\n\
                 assert_eq($n * 2, \\Calc::double($n));\n\
             }\n",
        )
        .tests(
            "B",
            "#[Test] function plain(): void { require_once __DIR__ . '/../src/Calc.php'; assert_eq(4, \\Calc::double(2)); }\n",
        );
    let crashed = project.run(&["--coverage"]);
    assert_eq!(
        crashed.code,
        Some(1),
        "{}{}",
        crashed.stdout,
        crashed.stderr
    );
    project.file("data/state.txt", "ok\n");
    let plain = project.run(&[]);
    assert_eq!(plain.code, Some(0), "{}{}", plain.stdout, plain.stderr);

    let run = project.affected();

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.affected()["full_reason"], Value::Null, "{}", run.stdout);
    let ran = run.ran();
    assert!(
        !ran.is_empty() && ran.iter().all(|id| id.starts_with("T\\A\\doubles[")),
        "{}",
        run.stdout
    );
}

#[test]
fn a_function_passed_by_the_bootstrap_runs_every_test() {
    let project = outside_project();
    project.coverage();

    project.edit("src/App.php", "return 1;", "return 2 - 1;");

    let run = project.affected();
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    run.assert_full();
    assert!(run.ran().contains("T\\B\\plain"), "{}", run.stdout);
}

#[test]
fn coverage_percentage_stays_the_same_after_a_function_passed_outside_the_tests_changes() {
    let project = outside_project();
    let before = project.coverage();

    project
        .edit("src/Table.php", "return [[1], [2]];", "return [[2], [1]];")
        .edit("src/App.php", "return 1;", "return 2 - 1;");
    let after = project.coverage();

    for key in ["lines_total", "lines_covered"] {
        assert_eq!(
            before.summary()["coverage"][key],
            after.summary()["coverage"][key],
            "{}",
            after.stdout
        );
    }
}

#[test]
fn a_cases_from_provider_selects_the_other_tests_of_its_file_even_when_filtered_out() {
    let project = outside_project();
    project.coverage();

    project.edit(
        "src/Table.php",
        "return [[1], [2]];",
        "return [[1], [2], [3]];",
    );

    project
        .run(&["--affected", "--filter", "also"])
        .assert_selected(&["T\\A\\also"]);
}
