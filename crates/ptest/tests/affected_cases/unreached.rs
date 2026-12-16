//! 変わった関数のうち、保存したどのテストも通っていない関数の注意(`unreached`)。

use super::*;

const INVOICE: &str = "<?php\nnamespace Shop;\n\nfinal class Invoice\n{\n    public function __construct(public int $amount = 0)\n    {\n    }\n\n    public static function tax(int $n): int\n    {\n        return $n + 10;\n    }\n}\n\nfunction total(int $n): int\n{\n    return $n * 2;\n}\n";

/// `Shop\Invoice::tax` を `proc_open` で起動した php でだけ呼び、`Shop\total` をテストの中で呼ぶプロジェクト。
fn shop_project() -> Project {
    let project = Project::new();
    project
        .file("ptest.toml", "affected_watch = [\"watched.txt\"]\n")
        .file("watched.txt", "1\n")
        .file("src/Invoice.php", INVOICE)
        .file(
            "bin/tax.php",
            "<?php\nrequire __DIR__ . '/../src/Invoice.php';\necho \\Shop\\Invoice::tax(100);\n",
        )
        .tests(
            "A",
            "#[Test] function taxes_in_another_process(): void {\n\
                 $p = proc_open([PHP_BINARY, __DIR__ . '/../bin/tax.php'], [1 => ['pipe', 'w']], $pipes);\n\
                 $out = stream_get_contents($pipes[1]);\n\
                 fclose($pipes[1]);\n\
                 proc_close($p);\n\
                 assert_eq('110', $out);\n\
             }\n",
        )
        .tests(
            "B",
            "#[Test] function totals(): void { require_once __DIR__ . '/../src/Invoice.php'; assert_eq(4, \\Shop\\total(2)); }\n",
        );
    project
}

fn unreached(run: &Run) -> Value {
    run.affected()["unreached"].clone()
}

#[test]
fn changing_a_function_run_only_in_another_process_selects_nothing_but_names_it() {
    let project = shop_project();
    project.coverage();
    project.edit("src/Invoice.php", "return $n + 10;", "return 10 + $n;");

    let run = project.affected();

    run.assert_selected(&[]);
    assert_eq!(
        unreached(&run),
        serde_json::json!(["Shop\\Invoice::tax"]),
        "{}",
        run.stdout
    );
    let (code, text) = project.run_text(&["--affected"]);
    assert_eq!(code, Some(0), "{text}");
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!(lines[0].contains("Affected tests"), "{text}");
    assert!(lines[1].contains("Shop\\Invoice::tax"), "{text}");
    assert!(lines[1].contains('1'), "{text}");
}

#[test]
fn changing_only_functions_that_tests_pass_names_none() {
    let project = shop_project();
    project.coverage();
    project.edit("src/Invoice.php", "return $n * 2;", "return 2 * $n;");

    let run = project.affected();

    run.assert_selected(&["T\\B\\totals"]);
    assert_eq!(unreached(&run), serde_json::json!([]), "{}", run.stdout);
    let (code, text) = project.run_text(&["--affected"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(!text.contains("Shop\\"), "{text}");
}

#[test]
fn changing_a_constructor_with_only_promoted_properties_names_none() {
    let project = shop_project();
    project.coverage();
    project.edit(
        "src/Invoice.php",
        "public int $amount = 0",
        "public int $amount = 1",
    );

    let run = project.affected();

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(unreached(&run), serde_json::json!([]), "{}", run.stdout);
    let (_, text) = project.run_text(&["--affected"]);
    assert!(!text.contains("Shop\\"), "{text}");
}

#[test]
fn a_full_run_names_none() {
    let project = shop_project();
    project.coverage();
    project.edit("src/Invoice.php", "return $n + 10;", "return 10 + $n;");
    project.file("watched.txt", "2\n");

    let run = project.affected();

    run.assert_full();
    assert_eq!(unreached(&run), serde_json::json!([]), "{}", run.stdout);
}

#[test]
fn text_names_the_first_ten_and_the_count_while_jsonl_names_all() {
    let project = Project::new();
    let mut source = String::from("<?php\nnamespace Many;\n");
    for i in 1..=11 {
        source.push_str(&format!(
            "function f{i:02}(): int\n{{\n    return {i};\n}}\n"
        ));
    }
    project.file("src/many.php", &source).tests(
        "A",
        "#[Test] function nothing(): void { assert_true(true); }\n",
    );
    project.coverage();
    for i in 1..=11 {
        project.edit(
            "src/many.php",
            &format!("return {i};"),
            &format!("return {i} + 0;"),
        );
    }

    let run = project.affected();

    run.assert_selected(&[]);
    let all: Vec<String> = (1..=11).map(|i| format!("Many\\f{i:02}")).collect();
    assert_eq!(unreached(&run), serde_json::json!(all), "{}", run.stdout);
    let (_, text) = project.run_text(&["--affected"]);
    let note = text
        .lines()
        .find(|l| l.contains("Many\\f01"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(note.contains("11"), "{text}");
    assert!(note.contains("Many\\f10"), "{text}");
    assert!(!text.contains("Many\\f11"), "{text}");
}

#[test]
fn a_function_passed_by_a_test_outside_the_given_path_is_not_named() {
    let project = shop_project();
    project.coverage();
    project.edit("src/Invoice.php", "return $n * 2;", "return 2 * $n;");

    let run = project.run(&["--affected", "tests/A.php"]);

    run.assert_selected(&[]);
    assert_eq!(unreached(&run), serde_json::json!([]), "{}", run.stdout);
}

#[test]
fn removing_the_last_statement_of_a_function_no_test_passes_names_none() {
    let project = shop_project();
    project.edit(
        "src/Invoice.php",
        "public int $amount = 0)\n    {\n",
        "public int $amount = 0)\n    {\n        $this->amount += 1;\n",
    );
    project.coverage();
    project.edit("src/Invoice.php", "        $this->amount += 1;\n", "");

    let run = project.affected();

    run.assert_selected(&[]);
    assert_eq!(unreached(&run), serde_json::json!([]), "{}", run.stdout);
    let (code, text) = project.run_text(&["--affected"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(!text.contains("Shop\\"), "{text}");
}

#[test]
fn a_function_passed_only_by_a_removed_test_is_named() {
    let project = shop_project();
    project.tests(
        "C",
        "#[Test] function totals_too(): void { require_once __DIR__ . '/../src/Invoice.php'; assert_eq(6, \\Shop\\total(3)); }\n\
         #[Test] function stays(): void { assert_true(true); }\n",
    );
    project.tests(
        "B",
        "#[Test] function stays_too(): void { assert_true(true); }\n",
    );
    project.coverage();
    project.edit(
        "tests/C.php",
        "#[Test] function totals_too(): void { require_once __DIR__ . '/../src/Invoice.php'; assert_eq(6, \\Shop\\total(3)); }\n",
        "",
    );
    project.edit("src/Invoice.php", "return $n * 2;", "return 2 * $n;");

    for args in [&["--affected"][..], &["--affected", "tests/A.php"]] {
        let run = project.run(args);

        assert_eq!(run.code, Some(0), "{args:?}: {}{}", run.stdout, run.stderr);
        assert_eq!(
            unreached(&run),
            serde_json::json!(["Shop\\total"]),
            "{args:?}: {}",
            run.stdout
        );
    }
}
