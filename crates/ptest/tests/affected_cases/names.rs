//! 関数の本体の外の変更: 変わったファイルと、その名前を書いてあるファイルでたどる。

use super::*;

const PLAIN: &str = "<?php\nfinal class Plain\n{\n    public static function one(): int\n    {\n        return 1;\n    }\n}\n";

const CONFIG: &str = "<?php\nfinal class Config\n{\n    public const RATE = 2;\n}\n";

const AUTOLOAD: &str = "<?php\nspl_autoload_register(function (string $class): void {\n    foreach (['/src/', '/tests/Fakes/'] as $dir) {\n        $path = __DIR__ . $dir . $class . '.php';\n        if (is_file($path)) {\n            require $path;\n            return;\n        }\n    }\n});\n";

/// クラスを `src/` と `tests/Fakes/` から自動で読み込むプロジェクト(テストファイルにクラスのファイルの名前を
/// 書かずに済むようにする)。
fn autoloaded() -> Project {
    let project = Project::new();
    project
        .file("ptest.toml", "bootstrap = \"bootstrap.php\"\n")
        .file("bootstrap.php", AUTOLOAD);
    project
}

/// `tests/{name}.php` の、`body` を実行するテスト(関数名は `name` を小文字にしたもの)。
fn test_using(project: &Project, name: &str, body: &str) {
    project.tests(
        name,
        &format!(
            "#[Test] function {}(): void {{ {body} }}\n",
            name.to_lowercase()
        ),
    );
}

/// `Plain::one()` だけを通るテスト `T\Other\other` を足す。
fn with_plain(project: &Project) {
    project.file("src/Plain.php", PLAIN);
    test_using(project, "Other", "assert_eq(1, \\Plain::one());");
}

/// 実行した text 形式の先頭の行の、数字の並び。
fn numbers_in_first_line(project: &Project) -> Vec<u64> {
    let (code, text) = project.run_text(&["--affected"]);
    assert_eq!(code, Some(0), "{text}");
    let first = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .expect("行がある");
    first
        .replace(',', "")
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().expect("数"))
        .collect()
}

#[test]
fn a_class_constant_read_by_a_function_in_another_file_selects_the_tests_passing_that_file() {
    let project = autoloaded();
    project.file("src/Config.php", CONFIG).file(
        "src/Service.php",
        "<?php\nfinal class Service\n{\n    public static function price(int $n): int\n    {\n        return $n * Config::RATE;\n    }\n}\n",
    );
    test_using(&project, "Prices", "assert_true(\\Service::price(3) > 0);");
    with_plain(&project);
    project.coverage();

    project.edit("src/Config.php", "RATE = 2", "RATE = 3");

    project.affected().assert_selected(&["T\\Prices\\prices"]);
}

#[test]
fn a_method_added_to_a_child_class_selects_the_tests_passing_files_that_name_the_child() {
    let project = autoloaded();
    project
        .file(
            "src/Base.php",
            "<?php\nclass Base\n{\n    public function kind(): string\n    {\n        return 'base';\n    }\n}\n",
        )
        .file("src/Child.php", "<?php\nfinal class Child extends Base\n{\n}\n")
        .file(
            "src/Factory.php",
            "<?php\nfinal class Factory\n{\n    public static function make(): Base\n    {\n        return new Child();\n    }\n}\n",
        );
    test_using(
        &project,
        "Kinds",
        "assert_true(\\Factory::make()->kind() !== '');",
    );
    with_plain(&project);
    project.coverage();

    project.edit(
        "src/Child.php",
        "{\n}",
        "{\n    public function kind(): string\n    {\n        return 'child';\n    }\n}",
    );

    project.affected().assert_selected(&["T\\Kinds\\kinds"]);
}

#[test]
fn a_constant_expression_chain_selects_the_tests_reading_the_constant_at_its_end() {
    let project = autoloaded();
    project
        .file("src/Config.php", CONFIG)
        .file(
            "src/Doubled.php",
            "<?php\nfinal class Doubled\n{\n    public const DOUBLE = Config::RATE * 2;\n}\n",
        )
        .file(
            "src/Reader.php",
            "<?php\nfinal class Reader\n{\n    public static function read(): int\n    {\n        return Doubled::DOUBLE;\n    }\n}\n",
        );
    test_using(&project, "Reads", "assert_true(\\Reader::read() > 0);");
    with_plain(&project);
    project.coverage();

    project.edit("src/Config.php", "RATE = 2", "RATE = 3");

    project.affected().assert_selected(&["T\\Reads\\reads"]);
}

#[test]
fn a_change_in_a_file_that_is_not_instrumented_is_a_change_outside_the_function_bodies() {
    let project = autoloaded();
    project
        .file(
            "src/Config.php",
            "<?php\ndeclare(ticks=1);\nfinal class Config\n{\n    public const RATE = 2;\n}\n",
        )
        .file(
            "src/Service.php",
            "<?php\nfinal class Service\n{\n    public static function price(int $n): int\n    {\n        return $n * Config::RATE;\n    }\n}\n",
        );
    test_using(&project, "Prices", "assert_true(\\Service::price(3) > 0);");
    with_plain(&project);
    project.coverage();

    project.edit("src/Config.php", "RATE = 2", "RATE = 3");

    project.affected().assert_selected(&["T\\Prices\\prices"]);
}

#[test]
fn comments_and_spaces_change_nothing_and_a_docblock_changes_the_function_after_it() {
    let project = autoloaded();
    project.file(
        "src/twice.php",
        "<?php\n/** 2 倍にする。 */\nfunction twice(int $n): int\n{\n    return $n * 2;\n}\n",
    );
    project.tests("A", USES_TWICE);
    with_plain(&project);
    project.coverage();

    project.edit(
        "src/twice.php",
        "    return $n * 2;",
        "    // 掛ける\n    return   $n * /* 2 */ 2;  # 終わり\n",
    );
    project.affected().assert_selected(&[]);

    project.edit("src/twice.php", "/** 2 倍にする。 */", "/** @deprecated */");
    project.affected().assert_selected(&["T\\A\\a"]);
}

#[test]
fn a_changed_declaration_or_interface_selects_the_tests_passing_files_that_name_the_class() {
    let project = autoloaded();
    project
        .file(
            "src/Box.php",
            "<?php\nfinal class Box\n{\n    public function put(int $n): int\n    {\n        return $n;\n    }\n\n    public function size(): int\n    {\n        return 2;\n    }\n}\n",
        )
        .file(
            "src/Shape.php",
            "<?php\ninterface Shape\n{\n    public function area(): int;\n}\n",
        )
        .file(
            "src/Square.php",
            "<?php\nfinal class Square implements Shape\n{\n    public function area(): int\n    {\n        return 4;\n    }\n}\n",
        );
    project
        .file(
            "src/Hooks.php",
            "<?php\nfinal class Hooks\n{\n    public static function before(): void\n    {\n    }\n}\n",
        )
        .file(
            "src/Runner.php",
            "<?php\nfinal class Runner\n{\n    public static function run(): int\n    {\n        Hooks::before();\n        return 1;\n    }\n}\n",
        );
    test_using(&project, "Runs", "assert_eq(1, \\Runner::run());");
    test_using(&project, "Sizes", "assert_eq(2, (new \\Box())->size());");
    test_using(&project, "Areas", "assert_eq(4, (new \\Square())->area());");
    with_plain(&project);
    project.coverage();

    // put() を通るテストは無いが、引数の型は Box を通るテストに効きうる
    project.edit("src/Box.php", "put(int $n)", "put(int|float $n)");
    project.affected().assert_selected(&["T\\Sizes\\sizes"]);

    project.edit("src/Shape.php", "area(): int;", "area(): int|float;");
    project.affected().assert_selected(&["T\\Areas\\areas"]);

    // 本体が空の関数には通過記録が無く、それを通ったテストが分からない
    project.edit(
        "src/Hooks.php",
        "{\n    }",
        "{\n        $done = true;\n    }",
    );
    project.affected().assert_selected(&["T\\Runs\\runs"]);
}

#[test]
fn a_change_in_a_file_that_declares_no_name_runs_every_test() {
    let project = autoloaded();
    project
        .file("src/settings.php", "<?php\nreturn ['rate' => 2];\n")
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    with_plain(&project);
    project.coverage();

    project.edit("src/settings.php", "2", "3");

    let run = project.affected();
    run.assert_full();
    assert_eq!(run.ran().len(), 2, "{}", run.stdout);
}

#[test]
fn a_class_named_only_inside_a_string_in_other_case_selects_that_test_file() {
    let project = autoloaded();
    project.file(
        "src/Config.php",
        "<?php\nnamespace App;\nfinal class Config\n{\n    public const RATE = 2;\n}\n",
    );
    project.tests(
        "Names",
        "#[Test] function names(): void { assert_eq('app\\\\CONFIG', strtolower('app\\\\') . 'CONFIG'); }\n",
    );
    with_plain(&project);
    project.coverage();

    project.edit("src/Config.php", "RATE = 2", "RATE = 3");

    project.affected().assert_selected(&["T\\Names\\names"]);
}

#[test]
fn a_helper_in_the_tests_directory_extending_a_class_carries_the_change_to_the_tests_naming_it() {
    let project = autoloaded();
    project
        .file(
            "src/Repo.php",
            "<?php\nabstract class Repo\n{\n    public const LIMIT = 10;\n}\n",
        )
        .file(
            "tests/Fakes/InMemoryRepo.php",
            "<?php\nfinal class InMemoryRepo extends Repo\n{\n}\n",
        )
        .tests(
            "Stores",
            "#[Test] function stores(): void { assert_eq(10, \\InMemoryRepo::LIMIT); }\n",
        );
    with_plain(&project);
    project.coverage();

    project.edit("src/Repo.php", "LIMIT = 10", "LIMIT = 5 + 5");

    project.affected().assert_selected(&["T\\Stores\\stores"]);
}

#[test]
fn names_that_refer_to_each_other_do_not_loop_and_a_default_value_is_followed() {
    let project = autoloaded();
    project
        .file(
            "src/Ping.php",
            "<?php\nfinal class Ping\n{\n    public const X = Pong::Y;\n    public const Z = 1;\n}\n",
        )
        .file(
            "src/Pong.php",
            "<?php\nfinal class Pong\n{\n    public const Y = 2;\n    public const W = Ping::Z;\n}\n",
        )
        .file(
            "src/Width.php",
            "<?php\nfinal class Width\n{\n    public const SIZE = 3;\n}\n",
        )
        .file(
            "src/Fmt.php",
            "<?php\nfinal class Fmt\n{\n    public static function pad(int $n = Width::SIZE): int\n    {\n        return $n;\n    }\n}\n",
        );
    // Fmt.php のどの行も通らず、既定値だけを読む(Width から Fmt へは、既定値の中の名前でだけたどれる)
    test_using(
        &project,
        "Pads",
        "assert_eq(3, (new \\ReflectionParameter([\\Fmt::class, 'pad'], 0))->getDefaultValue());",
    );
    with_plain(&project);
    project.coverage();

    project.edit("src/Ping.php", "Z = 1", "Z = 2");
    project.affected().assert_selected(&[]);

    project.edit("src/Width.php", "SIZE = 3", "SIZE = 1 + 2");
    project.affected().assert_selected(&["T\\Pads\\pads"]);
}

#[test]
fn the_text_line_counts_the_changed_functions_and_the_files_changed_outside_the_functions() {
    let project = autoloaded();
    project
        .file("src/Config.php", CONFIG)
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    with_plain(&project);
    project.coverage();

    project.edit("src/twice.php", "$n * 2", "2 * $n").edit(
        "src/Config.php",
        "RATE = 2",
        "RATE = 3",
    );

    // 実行 1 件、候補 2 件、変わった関数 1 個、関数の外が変わったファイル 1 個
    assert_eq!(numbers_in_first_line(&project), vec![1, 2, 1, 1]);
}

#[test]
fn an_added_class_file_and_a_deleted_one_select_the_tests_passing_files_that_name_the_class() {
    let project = autoloaded();
    project
        .file(
            "src/Maker.php",
            "<?php\nfinal class Maker\n{\n    public static function make(): bool\n    {\n        return class_exists('Gadget', false);\n    }\n}\n",
        )
        .file(
            "src/Tool.php",
            "<?php\nfinal class Tool\n{\n    public static function id(): int\n    {\n        return 1;\n    }\n}\n",
        )
        .file(
            "src/User.php",
            "<?php\nfinal class User\n{\n    public static function run(): int\n    {\n        return Tool::id();\n    }\n}\n",
        );
    test_using(&project, "Makes", "assert_false(\\Maker::make());");
    test_using(&project, "Uses", "assert_eq(1, \\User::run());");
    with_plain(&project);
    project.coverage();

    project.file("src/Gadget.php", "<?php\nfinal class Gadget\n{\n}\n");
    project.affected().assert_selected(&["T\\Makes\\makes"]);

    // 消したファイルを読み込むテストは失敗するが、選ばれることだけを見る
    project.remove("src/Tool.php");
    let run = project.affected();
    assert_eq!(run.affected()["full_reason"], Value::Null, "{}", run.stdout);
    assert_eq!(
        run.ran(),
        BTreeSet::from(["T\\Uses\\uses".to_owned()]),
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_class_declared_in_a_changed_test_file_selects_the_test_files_naming_it() {
    let project = Project::new();
    project
        .file("src/twice.php", TWICE)
        .tests(
            "Rates",
            "final class RateTable\n{\n    public const R = 1;\n}\n\
             #[Test] function rates(): void { assert_true(RateTable::R > 0); }\n",
        )
        .tests(
            "Names",
            "#[Test] function names(): void { assert_eq('T\\\\Rates\\\\RateTable', \\T\\Rates\\RateTable::class); }\n",
        )
        .tests("Other", USES_TWICE);
    project.coverage();

    project.edit("tests/Rates.php", "R = 1", "R = 2");

    project
        .affected()
        .assert_selected(&["T\\Rates\\rates", "T\\Names\\names"]);
}

#[test]
fn a_class_declared_in_a_deleted_test_file_selects_the_test_files_naming_it() {
    let project = Project::new();
    project
        .file("src/twice.php", TWICE)
        .tests(
            "Rates",
            "final class RateTable\n{\n    public const R = 1;\n}\n\
             #[Test] function rates(): void { assert_true(RateTable::R > 0); }\n",
        )
        .tests(
            "Names",
            "#[Test] function names(): void { assert_eq('T\\\\Rates\\\\RateTable', \\T\\Rates\\RateTable::class); }\n",
        )
        .tests("Other", USES_TWICE);
    project.coverage();

    project.remove("tests/Rates.php");

    project.affected().assert_selected(&["T\\Names\\names"]);
}

#[test]
fn a_constant_defined_with_named_arguments_in_another_order_selects_the_tests_naming_it() {
    let project = Project::new();
    project
        .file(
            "src/price.php",
            "<?php\ndefine(value: 1, constant_name: 'PRICE');\n",
        )
        .file("src/twice.php", TWICE)
        .tests(
            "Price",
            "#[Test] function price(): void { require_once __DIR__ . '/../src/price.php'; assert_true(\\PRICE > 0); }\n",
        )
        .tests("Other", USES_TWICE);
    project.coverage();

    project.edit("src/price.php", "value: 1", "value: 2");

    project.affected().assert_selected(&["T\\Price\\price"]);
}
