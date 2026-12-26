//! 応答を先に返してから処理を続けるサーバーの記録を、設定の `record_wait` まで待つ。

use std::time::{Duration, Instant};

use crate::project::Project;
use crate::server::Server;
use crate::server_cases::{CONTAINER, start};

/// 検査のテストがサーバーにリクエストを送るための PHP のファイル。
const CLIENT: &str = include_str!("../fixtures/client.php");

/// `after()` の本体は 11 から 13 行。
const LATE: &str = "<?php\nnamespace App;\n\nfunction before(): string\n{\n    return 'before';\n}\n\nfunction after(int $seconds): int\n{\n    sleep($seconds);\n    $done = $seconds + 1;\n    return $done;\n}\n";

/// 応答を返し終えてから、`/late` なら 2 秒かかる `after()` を実行する。
const ROUTER: &str = "<?php\nrequire __DIR__ . '/../src/late.php';\n$body = \\App\\before();\nheader('Content-Length: ' . strlen($body));\necho $body;\nif (function_exists('fastcgi_finish_request')) {\n    fastcgi_finish_request();\n} else {\n    while (ob_get_level() > 0) {\n        ob_end_flush();\n    }\n    flush();\n}\nif ($_SERVER['REQUEST_URI'] === '/late') {\n    \\App\\after(2);\n}\n";

const LATE_TEST: &str = "#[Test]\nfunction late(): void { assert_eq('before', \\Client\\call('/late', \\Ptest\\process_headers())); }\n";
const PLAIN_TEST: &str = "#[Test]\nfunction plain(): void { assert_eq('before', \\Client\\call('/', \\Ptest\\process_headers())); }\n";

/// テストは `tests` に書いた順に、同じワーカーで実行される。
fn project(config: &str, tests: &str) -> Project {
    Project::new(&format!("{config}{CONTAINER}"))
        .file("client.php", CLIENT)
        .file("src/late.php", LATE)
        .file("public/index.php", ROUTER)
        .tests(
            "app",
            &format!("require_once __DIR__ . '/../client.php';\n{tests}"),
        )
}

/// `after()` の行のうち、テスト `test` の記録に入ったもの。
fn lines_after_the_response(project: &Project, test: &str) -> Vec<u32> {
    let mut lines = project.saved_lines(&format!("T\\app\\{test}"), "src/late.php");
    lines.retain(|line| (11..=13).contains(line));
    lines
}

fn serve(project: &Project) -> Server {
    start(project, Some(2))
}

#[test]
fn lines_run_after_the_response_go_to_the_test_within_record_wait() {
    let project = project("record_wait = 3\n", &format!("{LATE_TEST}{PLAIN_TEST}"));
    let _server = serve(&project);

    project.ptest(&["run", "--coverage"]).assert_passed(2);

    assert_eq!(lines_after_the_response(&project, "late"), [11, 12, 13]);
    assert_eq!(lines_after_the_response(&project, "plain"), [0; 0]);
}

#[test]
fn a_record_later_than_the_default_wait_stops_the_run_and_names_record_wait() {
    let project = project("", LATE_TEST);
    let _server = serve(&project);

    let run = project.ptest(&["run", "--coverage"]);

    run.assert_stopped("process");
    assert!(run.stdout.contains("record_wait"), "{}", run.stdout);
}

#[test]
fn records_that_came_back_are_not_waited_for() {
    let project = project("record_wait = 30\n", PLAIN_TEST);
    let _server = serve(&project);

    let started = Instant::now();
    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn waiting_longer_than_the_time_limit_of_the_test_is_not_a_timeout() {
    let project = project("timeout = 1\nrecord_wait = 3\n", LATE_TEST);
    let _server = serve(&project);

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(lines_after_the_response(&project, "late"), [11, 12, 13]);
}
