//! `ptest fuzz` が、試行の中で別のプロセスで通った行を、その試行の新しい行の判定に使い、記録が食い違うか返って
//! こなければ止まる。

use serde_json::Value;

use crate::project::{Project, Run};
use crate::records::FORGE;
use crate::server::{Options, Server};
use crate::server_cases::{CALL, CONTAINER, ROUTER, ROUTES, start};

/// 入力の値で分かれる関数。サーバーの中でだけ呼ばれる。
const CLASSIFY: &str = "<?php\nnamespace App;\n\nfunction classify(int $n): string\n{\n    if ($n < 2) {\n        return 'a';\n    }\n    if ($n < 4) {\n        return 'b';\n    }\n    if ($n < 6) {\n        return 'c';\n    }\n    if ($n < 8) {\n        return 'd';\n    }\n    return 'e';\n}\n";

fn router() -> String {
    ROUTER
        .replace(
            "require __DIR__ . '/../src/routes.php';\n",
            "require __DIR__ . '/../src/routes.php';\nrequire __DIR__ . '/../src/classify.php';\n",
        )
        .replace(
            "    default => 'none',\n",
            "    '/classify' => \\App\\classify((int) $_GET['n']),\n    default => 'none',\n",
        )
}

/// PBT のテストが、入力の値を `headers` の値を付けてサーバーに送るプロジェクト。
fn classifying(headers: &str) -> Project {
    Project::new(CONTAINER)
        .file("src/routes.php", ROUTES)
        .file("src/classify.php", CLASSIFY)
        .file("public/index.php", &router())
        .tests(
            "classes",
            &format!(
                "{CALL}#[Test]\nfunction classifies(\\Ptest\\Draw $d): void {{\n    $n = $d->int(0, 9);\n    assert_true(in_array(call('/classify?n=' . $n, {headers}), ['a', 'b', 'c', 'd', 'e'], true));\n}}\n"
            ),
        )
}

fn corpus(run: &Run) -> &Value {
    &run.summary()["corpus"]
}

fn fuzz(project: &Project) -> Run {
    project.ptest(&["fuzz", "--duration", "1s"])
}

#[test]
fn inputs_reaching_new_lines_only_in_the_server_stay_in_the_corpus() {
    let project = classifying("\\Ptest\\process_headers()");
    let _server = start(&project, Some(2));

    let run = fuzz(&project);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(
        corpus(&run).as_u64().is_some_and(|n| n > 1),
        "{}",
        run.stdout
    );
    let saved = std::fs::read_dir(project.root().join(".ptest/fuzz"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert!(saved > 0, "{}", run.stdout);
}

#[test]
fn without_the_values_no_input_stays_for_reaching_new_lines() {
    let project = classifying("[]");
    let _server = start(&project, Some(2));

    let run = fuzz(&project);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(
        corpus(&run).as_u64().is_some_and(|n| n <= 1),
        "{}",
        run.stdout
    );
}

#[test]
fn a_mismatched_record_in_a_trial_stops_the_fuzz() {
    let project = Project::new(CONTAINER).tests(
        "forged",
        &format!(
            "{FORGE}#[Test]\nfunction trials(\\Ptest\\Draw $d): void {{\n    $d->int(0, 9);\n    forge_record('web', array_values(\\Ptest\\process_headers())[0], '0000000000000000');\n    assert_true(true);\n}}\n"
        ),
    );

    fuzz(&project).assert_stopped("process");
}

#[test]
fn a_request_to_a_server_without_the_extension_stops_the_fuzz() {
    let project = classifying("\\Ptest\\process_headers()");
    let server = Server::start(
        project.root(),
        "public/index.php",
        &Options {
            name: "web",
            workers: Some(2),
            extension: false,
            settings: &[],
        },
    );
    std::fs::write(project.root().join("server-url"), &server.url).expect("書ける");

    fuzz(&project).assert_stopped("process");
}

#[test]
fn a_child_started_without_the_values_of_php_args_stops_the_fuzz() {
    let project = Project::new("").tests(
        "unpassed",
        "#[Test]\nfunction trials(\\Ptest\\Draw $d): void {\n    $d->int(0, 9);\n    \\Ptest\\php_args();\n    exec(escapeshellarg(PHP_BINARY) . ' -r \"echo 1;\"', $output);\n    assert_eq(['1'], $output);\n}\n",
    );

    fuzz(&project).assert_stopped("process");
}

#[test]
fn a_property_run_with_coverage_takes_the_server_lines_of_every_trial() {
    let project = classifying("\\Ptest\\process_headers()");
    let _server = start(&project, Some(2));

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    let lines = project.saved_lines("T\\classes\\classifies", "src/classify.php");
    assert!(lines.len() > 4, "{lines:?}");
}
