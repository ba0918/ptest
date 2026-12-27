//! 別のプロセスの記録が今回の計装と食い違うか、返ってこなければ、計装する `ptest run` が止まる。

use crate::project::Project;
use crate::records::FORGE;
use crate::server::{Options, Server};
use crate::server_cases::{CALL, CONTAINER, ROUTER, ROUTES, project, start};

/// 書き込みに失敗したことを原因として示すエラーにだけある語。
pub const NOT_WRITTEN: &str = "could not write its data";

const SOURCE: &str =
    "<?php\nnamespace App;\n\nfunction add(int $a, int $b): int\n{\n    return $a + $b;\n}\n";

/// `forge` のファイルがあれば、`process_headers()` の値の ID で、`record` の引数の記録を書くテスト。
fn forging(record: &str) -> Project {
    Project::new(CONTAINER)
        .file("src/add.php", SOURCE)
        .tests(
            "forged",
            &format!(
                "require_once __DIR__ . '/../src/add.php';\n{FORGE}\n#[Test]\nfunction adds(): void {{\n    if (is_file(getcwd() . '/forge')) {{\n        forge_record('web', array_values(\\Ptest\\process_headers())[0]{record});\n    }}\n    assert_eq(3, \\App\\add(1, 2));\n}}\n"
            ),
        )
}

/// 一度記録を保存してから `forge` を置き、`--coverage` と、ソースを変えた後の `--affected` が止まり、テストの
/// 結果が出ず、保存したカバレッジが残る。
fn stops_and_keeps_the_saved_coverage(project: &Project) {
    project.ptest(&["run", "--coverage"]).assert_passed(1);
    let saved = project.saved();
    std::fs::write(project.root().join("forge"), "").expect("書ける");

    let run = project.ptest(&["run", "--coverage", "--verbose"]);
    run.assert_stopped("process");
    assert_eq!(run.ran(), Vec::<String>::new());

    project.edit("src/add.php", "return $a + $b;", "return $b + $a;");
    let run = project.ptest(&["run", "--affected", "--verbose"]);
    run.assert_stopped("process");
    assert_eq!(run.ran(), Vec::<String>::new());

    assert_eq!(project.saved(), saved);
    assert!(
        project.shared().keys().all(|path| !path.ends_with("/map")),
        "{:?}",
        project.shared().keys()
    );
}

#[test]
fn a_record_written_under_another_map_stops_the_run() {
    stops_and_keeps_the_saved_coverage(&forging(", '0000000000000000'"));
}

#[test]
fn a_record_written_by_another_version_of_the_extension_stops_the_run() {
    stops_and_tells_to_replace_the_extension(&forging(", null, '0.0.1'"));
}

#[test]
fn a_record_without_the_name_of_the_sapi_stops_the_run() {
    // 今の対応表と今のバージョンのまま、SAPI の名前だけが無い
    stops_and_tells_to_replace_the_extension(&forging(", sapi: null"));
}

fn stops_and_tells_to_replace_the_extension(project: &Project) {
    stops_and_keeps_the_saved_coverage(project);

    // 返ってこなかった記録とは違い、拡張を置き直すよう案内する
    let run = project.ptest(&["run", "--coverage"]);
    assert!(
        run.stdout.contains("ptest setup --output"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_mismatched_record_from_outside_any_test_stops_the_run() {
    let project = Project::new(CONTAINER).tests(
        "outside",
        &format!(
            "{FORGE}\nforge_record('web', array_values(\\Ptest\\process_headers())[0] ?? 'none', '0000000000000000');\n#[Test]\nfunction passes(): void {{ assert_true(true); }}\n"
        ),
    );
    project.ptest(&["run"]).assert_passed(1);

    project
        .ptest(&["run", "--coverage"])
        .assert_stopped("process");
}

#[test]
fn a_request_to_a_server_without_the_extension_stops_the_run() {
    let project = project(&[(
        "bare_server",
        "#[Test]\nfunction calls(): void { assert_eq('left', call('/left', \\Ptest\\process_headers())); }\n",
    )]);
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

    project.ptest(&["run"]).assert_passed(1);
    let run = project.ptest(&["run", "--coverage", "--verbose"]);
    run.assert_stopped("process");
    assert_eq!(run.ran(), Vec::<String>::new());
    project
        .ptest(&["run", "--affected"])
        .assert_stopped("process");
}

#[test]
fn a_child_started_without_the_values_of_php_args_stops_the_run() {
    let project = Project::new("").tests(
        "unpassed",
        "#[Test]\nfunction runs(): void {\n    \\Ptest\\php_args();\n    exec(escapeshellarg(PHP_BINARY) . ' -r \"echo 1;\"', $output);\n    assert_eq(['1'], $output);\n}\n",
    );

    project.ptest(&["run"]).assert_passed(1);
    project
        .ptest(&["run", "--coverage"])
        .assert_stopped("process");
    project
        .ptest(&["run", "--affected"])
        .assert_stopped("process");
}

#[test]
fn waiting_for_a_missing_record_does_not_make_a_finished_test_a_timeout() {
    let project = Project::new("timeout = 1\n").tests(
        "unpassed",
        "#[Test]\nfunction runs(): void {\n    usleep(300000);\n    \\Ptest\\php_args();\n    assert_true(true);\n}\n",
    );

    // テストは上限時間の中で終わるが、その後に記録を待つ時間を足すと上限を超える
    let run = project.ptest(&["run", "--coverage"]);

    run.assert_stopped("process");
    assert!(
        run.lines
            .iter()
            .all(|l| l["type"] != "test" && l["type"] != "summary"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_missing_record_of_a_request_names_the_servers_it_may_have_gone_to() {
    let project = Project::new(
        "[[containers]]\nname = \"api\"\nshare = \".ptest/share\"\n\n[[containers]]\nname = \"web\"\nshare = \".ptest/share\"\n",
    )
    .tests(
        "unsent",
        "#[Test]\nfunction sends_nothing(): void {\n    \\Ptest\\process_headers();\n    assert_true(true);\n}\n",
    );

    let run = project.ptest(&["run", "--coverage"]);

    run.assert_stopped("process");
    let message = run
        .lines
        .iter()
        .find(|l| l["type"] == "error")
        .map(|l| l["message"].as_str().unwrap_or_default().to_owned())
        .unwrap_or_default();
    assert!(
        message.contains("api") && message.contains("web"),
        "{message}"
    );
}

#[test]
fn a_request_running_no_instrumented_line_and_a_redirect_do_not_stop_the_run() {
    let router = ROUTER.replace(
        "    default => 'none',\n",
        "    '/redirect' => (function () { header('Location: /left'); return ''; })(),\n    default => 'none',\n",
    );
    let project = Project::new(CONTAINER)
        .file("src/routes.php", ROUTES)
        .file("public/index.php", &router)
        .tests(
            "quiet",
            &format!(
                "{CALL}#[Test]\nfunction none(): void {{ assert_eq('none', call('/elsewhere', \\Ptest\\process_headers())); }}\n#[Test]\nfunction redirect(): void {{ assert_eq('left', call('/redirect', \\Ptest\\process_headers())); }}\n"
            ),
        );
    let _server = start(&project, Some(2));

    project.ptest(&["run", "--coverage"]).assert_passed(2);
    assert_eq!(
        project.saved_lines("T\\quiet\\redirect", "src/routes.php"),
        vec![6, 7, 18, 19]
    );
    project.edit(
        "src/routes.php",
        "    wait('l', 'r');\n",
        "    wait('l', 'r');\n    $left = 1;\n",
    );
    let run = project.ptest(&["run", "--affected", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.ran(), vec!["T\\quiet\\redirect".to_owned()]);
}

#[test]
fn a_test_timing_out_while_the_server_waits_is_a_timeout() {
    let router = ROUTER.replace(
        "    default => 'none',\n",
        "    '/hang' => (function () { sleep(30); return ''; })(),\n    default => 'none',\n",
    );
    let project = Project::new(&format!("timeout = 1\n{CONTAINER}"))
        .file("src/routes.php", ROUTES)
        .file("public/index.php", &router)
        .tests(
            "hangs",
            &format!(
                "{CALL}#[Test]\nfunction waits(): void {{ call('/hang', \\Ptest\\process_headers()); assert_true(true); }}\n"
            ),
        );
    let _server = start(&project, Some(2));

    let plain = project.ptest(&["run"]);
    let run = project.ptest(&["run", "--coverage"]);

    assert_eq!(run.code, plain.code, "{}{}", run.stdout, run.stderr);
    assert_eq!(run.error_kinds(), plain.error_kinds());
    assert!(!run.error_kinds().contains(&"process".to_owned()));
    let failure = run
        .lines
        .iter()
        .find(|l| l["type"] == "test")
        .map(|l| l["failures"][0]["kind"].clone());
    assert_eq!(failure, Some("timeout".into()), "{}", run.stdout);
    assert_eq!(
        run.summary()["failed"],
        plain.summary()["failed"],
        "{}",
        run.stdout
    );
}

#[test]
fn a_mismatched_record_from_a_cases_from_function_that_throws_stops_the_run() {
    let project = Project::new(CONTAINER).tests(
        "provider",
        &format!(
            "{FORGE}\nfunction rows(): array\n{{\n    forge_record('web', array_values(\\Ptest\\process_headers())[0] ?? 'none', '0000000000000000');\n    throw new \\RuntimeException('no rows');\n}}\n#[Test]\n#[CasesFrom('rows')]\nfunction uses(int $n): void {{ assert_true(true); }}\n"
        ),
    );

    let run = project.ptest(&["run", "--coverage"]);

    run.assert_stopped("process");
    assert!(
        !run.lines
            .iter()
            .any(|l| l["type"] == "test" || l["type"] == "summary"),
        "{}",
        run.stdout
    );
}

/// `leave` の PHP が、値を渡しただけで何も起動していないリクエストの後に動くプロジェクト。
fn leaving_marks(leave: &str) -> Project {
    Project::new(CONTAINER).tests(
        "leaves",
        &format!("#[Test]\nfunction leaves(): void {{\n    $id = array_values(\\Ptest\\process_headers())[0];\n    $share = getcwd() . '/.ptest/share';\n{leave}    assert_true(true);\n}}\n"),
    )
}

#[test]
fn a_missing_record_is_blamed_on_a_failed_write_only_by_the_mark_of_its_own_id() {
    for (leave, blamed) in [
        ("    touch(\"{$share}/web/{$id}.1.1.unwritten\");\n", true),
        ("", false),
        // 前の実行や別のリクエストの目印。番号の始めが同じ ID もある
        (
            "    touch(\"{$share}/web/0123456789abcdef-1-0123456789ab-1.1.1.unwritten\");\n    touch(\"{$share}/web/{$id}0.1.1.unwritten\");\n",
            false,
        ),
    ] {
        let run = leaving_marks(leave).ptest(&["run", "--coverage"]);

        run.assert_stopped("process");
        assert_eq!(
            run.stdout.contains(NOT_WRITTEN),
            blamed,
            "{leave}: {}",
            run.stdout
        );
        assert_ne!(
            run.stdout.contains("uses the ptest extension"),
            blamed,
            "{leave}: {}",
            run.stdout
        );
    }
}

#[test]
fn marks_of_the_run_before_are_removed_at_the_start_and_a_record_that_came_back_needs_none() {
    let project = Project::new(CONTAINER).tests(
        "marked",
        &format!("{FORGE}\n#[Test]\nfunction marked(): void {{\n    $id = array_values(\\Ptest\\process_headers())[0];\n    $share = getcwd() . '/.ptest/share/web';\n    assert_eq([], glob(\"{{$share}}/*.unwritten\"));\n    forge_record('web', $id);\n    touch(\"{{$share}}/{{$id}}.1.2.unwritten\");\n}}\n"),
    );
    let share = project.root().join(".ptest/share/web");
    std::fs::create_dir_all(&share).expect("ディレクトリを作れる");
    std::fs::write(share.join("old.1.1.unwritten"), "").expect("書ける");

    project.ptest(&["run", "--coverage"]).assert_passed(1);
}
