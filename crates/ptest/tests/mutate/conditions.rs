//! 条件の mutant: 設定で作らないようにすること、条件の式を元どおり評価すること、通過記録と子の中の回数。

use super::*;

/// `$a && $b` を返す関数と、`+` の mutant を1件持つ関数。
const BOTH: &str = "<?php\nfunction both($a, $b) {\n    return $a && $b;\n}\nfunction next_of($a) {\n    return $a + 1;\n}\n";

/// [`BOTH`] の全ての組を試すテストを持つプロジェクト。
fn both_project() -> Project {
    source_project("both", BOTH).tests(
        "Both",
        "#[Test]\nfunction pairs(): void {\n\
         assert_true(\\both(true, true));\n\
         assert_false(\\both(false, true));\n\
         assert_false(\\both(true, false));\n\
         assert_eq(2, \\next_of(1));\n}\n",
    )
}

/// `path` の、条件の mutant の ID(作る設定のときの、ソースの順)。
fn condition_ids(project: &Project, path: &str) -> Vec<String> {
    let source = fs::read(project.root().join(path)).expect("読める");
    ptest_core::mutation::mutations(
        &source,
        ptest_core::php_version::SyntaxVersion::Php85,
        path,
        true,
    )
    .expect("解析できる")
    .mutants
    .into_iter()
    .filter(|m| m.kind == ptest_core::mutation::MutantKind::Condition)
    .map(|m| m.id)
    .collect()
}

/// 準備ファイルを読み込ませ、`mutate_conditions = false` を書いた設定。
const WITHOUT_CONDITIONS: &str = "bootstrap = \"tests/bootstrap.php\"\nmutate_conditions = false\n";

#[test]
fn mutate_conditions_false_makes_no_condition_mutant_and_no_logical_one_instead() {
    let project = both_project();
    let run = project.mutate(&["src/both.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["mutants"], 5, "{}", run.stdout);
    let project = project.file("ptest.toml", WITHOUT_CONDITIONS);
    let run = project.mutate(&["src/both.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let originals: Vec<&str> = run
        .mutants()
        .iter()
        .map(|m| m["original"].as_str().expect("文字列"))
        .collect();
    assert_eq!(originals, ["$a + 1"], "{}", run.stdout);
}

#[test]
fn with_mutate_conditions_false_a_condition_id_is_a_filter_error_for_mutate_and_accept() {
    let project = both_project().file("ptest.toml", WITHOUT_CONDITIONS);
    let id = condition_ids(&project, "src/both.php")[0].clone();
    project.mutate(&["--id", &id]).assert_error("filter");
    project
        .accept(&[&id, "--reason", "r"])
        .assert_error("filter");
    assert_eq!(project.accepted(), None);
}

#[test]
fn with_mutate_conditions_false_a_record_of_a_condition_mutant_is_missing_and_keeps_the_exit_code()
{
    let project = both_project();
    let id = condition_ids(&project, "src/both.php")[0].clone();
    let accepted = project.accept(&[&id, "--reason", "r"]);
    assert_eq!(
        accepted.code,
        Some(0),
        "{}{}",
        accepted.stdout,
        accepted.stderr
    );
    let project = project.file("ptest.toml", WITHOUT_CONDITIONS);
    let run = project.mutate(&["src/both.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}", run.stdout);
    assert_eq!(records[0]["id"], id.as_str());
    assert_eq!(records[0]["state"], "missing");
}
