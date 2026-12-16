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

/// `$a() && $b()` を返す関数。
const CALLS: &str = "<?php\nfunction calls($a, $b) {\n    return $a() && $b();\n}\n";

/// `calls()` に、呼ばれるたびに名前とプロセスの pid を外のファイル `calls` に書く関数を渡すテスト。
const CALLING: &str = "function mark(string $name): bool { file_put_contents(getenv('MARKS') . '/calls', $name . ' ' . getmypid() . \"\\n\", FILE_APPEND); return true; }\n\
     #[Test]\nfunction calls(): void { assert_true(\\calls(fn() => mark('a'), fn() => mark('b'))); }\n";

/// 外のファイル `calls` の、プロセスごとの呼び出しの並び(書かれた順のプロセスごと)。
fn calls_by_process(project: &Project) -> Vec<Vec<String>> {
    let text = fs::read_to_string(project.marks().join("calls")).expect("読める");
    let mut processes: Vec<(String, Vec<String>)> = Vec::new();
    for line in text.lines() {
        let (name, pid) = line.split_once(' ').expect("名前と pid");
        match processes.iter_mut().find(|(p, _)| p == pid) {
            Some((_, names)) => names.push(name.to_owned()),
            None => processes.push((pid.to_owned(), vec![name.to_owned()])),
        }
    }
    processes.into_iter().map(|(_, names)| names).collect()
}

#[test]
fn an_enabled_condition_mutant_evaluates_the_condition_as_often_as_the_original_and_short_circuits_on_its_value()
 {
    for (replacement, expected) in [
        // killed にしたテストは、mutant なしでも実行する(3つ目のプロセス)
        ("false", vec![vec!["a", "b"], vec!["a"], vec!["a", "b"]]),
        ("true", vec![vec!["a", "b"], vec!["a", "b"]]),
    ] {
        let project = source_project("calls", CALLS).tests("Calls", CALLING);
        let id = condition_ids(&project, "src/calls.php")
            .into_iter()
            .find(|id| id.contains(&format!("#condition>{replacement}#")))
            .expect("$a() の mutant");
        let run = project.mutate(&["--id", &id, "--verbose"]);
        assert_eq!(run.summary()["mutants"], 1, "{}{}", run.stdout, run.stderr);
        // 通過記録を取る実行(mutant が無効)の親と、mutant を有効にした子の順
        assert_eq!(
            calls_by_process(&project),
            expected,
            "{replacement}: {}",
            run.stdout
        );
    }
}

#[test]
fn a_condition_that_the_test_does_not_evaluate_lists_the_test_but_does_not_run_it() {
    let project = source_project("guard", GUARD).tests(
        "Guard",
        "#[Test]\nfunction small(): void { file_put_contents(getenv('MARKS') . '/runs', \"x\\n\", FILE_APPEND); assert_false(\\guard(1, 1)); }\n",
    );
    let ids = condition_ids(&project, "src/guard.php");
    // 条件は `$x > 10` と `$y * 2 > 100` の順で、それぞれ true と false の2件
    let right = &ids[2];
    let run = project.mutate(&["--id", right, "--verbose"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let mutant = &run.mutants()[0];
    assert_eq!(mutant["original"], "$y * 2 > 100", "{mutant}");
    assert_eq!(
        mutant["tests"],
        serde_json::json!(["T\\Guard\\small"]),
        "{mutant}"
    );
    assert_eq!(mutant["unexecuted"], true, "{mutant}");
    let runs = fs::read_to_string(project.marks().join("runs")).expect("読める");
    assert_eq!(runs.lines().count(), 1, "{}", run.stdout);
}

#[test]
fn a_test_that_does_not_evaluate_the_condition_in_the_child_is_shown_on_its_survived_mutant() {
    let project = source_project(
        "cached",
        "<?php\nfunction both($a, $b) {\n    return $a && $b;\n}\nfunction cached_both($a, $b) {\n    static $memo = null;\n    if ($memo === null) {\n        $memo = both($a, $b);\n    }\n    return $memo;\n}\n",
    )
    .tests(
        "Cache",
        "#[Test]\nfunction caches(): void { assert_true(\\cached_both(true, true)); }\n",
    );
    let run = project.mutate(&["src/cached.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let survived: Vec<&Value> = run
        .mutants()
        .into_iter()
        .filter(|m| m["function"] == "both")
        .collect();
    // false にする2件は、子の中で条件を評価しないので killed にならない
    assert_eq!(survived.len(), 4, "{}", run.stdout);
    for mutant in survived {
        assert_eq!(mutant["status"], "survived", "{mutant}");
        assert_eq!(
            mutant["tests_not_reaching"],
            serde_json::json!(["T\\Cache\\caches"]),
            "{mutant}"
        );
    }
}

#[test]
fn a_path_and_an_id_select_condition_mutants_and_the_ids_stay_after_adding_a_function_above() {
    let project = both_project().file(
        "src/other.php",
        "<?php\nfunction other($a, $b) {\n    return $a || $b;\n}\n",
    );
    let ids = condition_ids(&project, "src/both.php");
    let run = project.mutate(&["src/both.php", "--id", &ids[1]]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let selected: Vec<&str> = run
        .mutants()
        .iter()
        .map(|m| m["id"].as_str().expect("文字列"))
        .collect();
    assert!(
        selected.is_empty(),
        "killed は --verbose なしで出ない: {}",
        run.stdout
    );
    assert_eq!(run.summary()["mutants"], 1, "{}", run.stdout);
    assert_eq!(
        project
            .mutate(&["src/other.php", "--id", &ids[1]])
            .summary()["mutants"],
        0
    );
    let shifted = project.file(
        "src/both.php",
        &BOTH.replacen(
            "<?php\n",
            "<?php\nfunction before($x) {\n    return $x;\n}\n",
            1,
        ),
    );
    assert_eq!(condition_ids(&shifted, "src/both.php"), ids);
}

#[test]
fn mutate_conditions_that_is_not_a_boolean_is_a_config_error_before_the_run() {
    let project = both_project().file(
        "ptest.toml",
        "bootstrap = \"tests/bootstrap.php\"\nmutate_conditions = \"no\"\n",
    );
    let run = project.mutate(&["src/both.php"]);
    run.assert_error("config");
    assert!(run.of_type("summary").is_empty(), "{}", run.stdout);
}
