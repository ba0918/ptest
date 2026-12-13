//! テストの外(準備ファイルとテストファイルの読み込み、`#[CasesFrom]` の関数)で通った関数。

use super::*;

const APP: &str = "<?php\nfinal class App\n{\n    public static function configure(): int\n    {\n        return 1;\n    }\n}\n";

const TABLE: &str = "<?php\nfinal class Table\n{\n    public static function rows(): array\n    {\n        return [[1], [2]];\n    }\n}\n";

const CALC: &str = "<?php\nfinal class Calc\n{\n    public static function double(int $n): int\n    {\n        return $n * 2;\n    }\n}\n";

const BOOTSTRAP: &str = "<?php\nrequire __DIR__ . '/src/App.php';\nrequire __DIR__ . '/src/Table.php';\nrequire __DIR__ . '/src/Calc.php';\nApp::configure();\n";

/// 準備ファイルが `App::configure()` を呼び、`tests/A.php` の `#[CasesFrom]` の関数が `Table::rows()` を
/// 呼ぶプロジェクト。どのテストも `Calc::double()` だけを通る。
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
             #[Test]\n#[CasesFrom('rows')]\nfunction doubles(int $n): void { assert_eq($n * 2, \\Calc::double($n)); }\n",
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
