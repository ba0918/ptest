//! 起動したままの `php -S` が、計装が変わった後の実行で、起動し直したサーバーと同じ記録を返す。

use serde_json::Value;

use crate::project::{Project, Run};
use crate::server_cases::{project, start_with};

const EXTRA: &str = "<?php\nnamespace App;\n\nfunction extra(): string\n{\n    $x = 1;\n    return 'extra' . $x;\n}\n";

/// 実行の結果のうちカバレッジに関わるもの(ファイルごとの行と、集計)と、保存したカバレッジ。
fn coverage_of(project: &Project, run: &Run) -> (Vec<Value>, Value, String) {
    run.assert_passed(1);
    let files = run
        .lines
        .iter()
        .filter(|l| l["type"] == "file")
        .cloned()
        .collect();
    (
        files,
        run.summary()["coverage"].clone(),
        format!("{:?}", project.saved()),
    )
}

fn rewrite(project: &Project) {
    project.edit(
        "src/routes.php",
        "function left(): string\n{\n",
        "function left(): string\n{\n    $unused = 0;\n",
    );
}

fn add(project: &Project) {
    let _ = std::fs::write(project.root().join("src/extra.php"), EXTRA);
}

fn both(project: &Project) {
    rewrite(project);
    add(project);
}

/// サーバーを起動したまま `change` の前後で `--coverage` を実行した結果が、変えた後に起動し直したサーバーでの
/// 結果と同じになる。
fn the_same_as_a_restarted_server(settings: &[&str], change: fn(&Project)) {
    let project = project(&[(
        "calls",
        "#[Test]\nfunction calls(): void {\n    assert_eq('left', call('/left', \\Ptest\\process_headers()));\n    call('/extra', \\Ptest\\process_headers());\n}\n",
    )]);
    let kept = start_with(&project, Some(2), settings);
    project.ptest(&["run", "--coverage"]).assert_passed(1);
    change(&project);

    let warm = coverage_of(&project, &project.ptest(&["run", "--coverage"]));
    drop(kept);
    let _fresh = start_with(&project, Some(2), settings);
    let cold = coverage_of(&project, &project.ptest(&["run", "--coverage"]));

    assert!(warm.1.is_object() && !warm.0.is_empty(), "{warm:?}");
    assert_eq!(warm, cold);
}

#[test]
fn rewriting_a_file_with_opcache() {
    the_same_as_a_restarted_server(&[], rewrite);
}

#[test]
fn adding_a_file_with_opcache() {
    the_same_as_a_restarted_server(&[], add);
}

#[test]
fn rewriting_and_adding_with_opcache() {
    the_same_as_a_restarted_server(&[], both);
}

#[test]
fn rewriting_a_file_without_opcache() {
    the_same_as_a_restarted_server(&["opcache.enable=0"], rewrite);
}

#[test]
fn adding_a_file_without_opcache() {
    the_same_as_a_restarted_server(&["opcache.enable=0"], add);
}

#[test]
fn rewriting_and_adding_without_opcache() {
    the_same_as_a_restarted_server(&["opcache.enable=0"], both);
}
