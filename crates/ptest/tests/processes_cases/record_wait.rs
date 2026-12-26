//! 応答を先に返してから処理を続けるサーバーの記録を、設定の `record_wait` まで待つ。

use std::time::{Duration, Instant};

use crate::fpm::{self, CLIENT, Fpm, Options, STATIC_2};
use crate::project::Project;
use crate::server_cases::{CONTAINER, start};

/// `after()` の本体は 11 から 13 行。
const LATE: &str = "<?php\nnamespace App;\n\nfunction before(): string\n{\n    return 'before';\n}\n\nfunction after(int $seconds): int\n{\n    sleep($seconds);\n    $done = $seconds + 1;\n    return $done;\n}\n";

/// 応答を返し終えてから、`/late` なら 2 秒かかる `after()` を実行する。他は、`after()` を実行してから、異常に
/// 終わる。
const ROUTER: &str = "<?php\nrequire __DIR__ . '/../src/late.php';\n$body = \\App\\before();\nheader('Content-Length: ' . strlen($body));\necho $body;\nif (function_exists('fastcgi_finish_request')) {\n    fastcgi_finish_request();\n} else {\n    while (ob_get_level() > 0) {\n        ob_end_flush();\n    }\n    flush();\n}\n$path = $_SERVER['REQUEST_URI'];\nif ($path === '/late') {\n    \\App\\after(2);\n} elseif ($path !== '/') {\n    \\App\\after(0);\n    if ($path === '/exit') {\n        exit(1);\n    }\n    if ($path === '/fatal') {\n        no_such_function();\n    }\n    set_time_limit(1);\n    while (true) {\n    }\n}\n";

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

/// `check` を、`php -S` を起動して行う。
fn with_php_s(project: &Project, check: fn(&Project)) {
    let _server = start(project, Some(2));
    check(project);
}

/// `check` を、php-fpm を起動して行う。
fn with_php_fpm(project: &Project, check: fn(&Project)) {
    if !fpm::available() {
        return;
    }
    let _server = Fpm::start(
        project.root(),
        &Options {
            pool: STATIC_2,
            settings: &fpm::instrumented(project.root()),
            ini: None,
        },
    );
    check(project);
}

fn late_lines_go_to_their_test(project: &Project) {
    project.ptest(&["run", "--coverage"]).assert_passed(2);

    assert_eq!(lines_after_the_response(project, "late"), [11, 12, 13]);
    assert_eq!(lines_after_the_response(project, "plain"), [0; 0]);
}

#[test]
fn lines_run_after_the_response_go_to_the_test_within_record_wait_with_php_s() {
    let project = project("record_wait = 3\n", &format!("{LATE_TEST}{PLAIN_TEST}"));
    with_php_s(&project, late_lines_go_to_their_test);
}

#[test]
fn lines_run_after_the_response_go_to_the_test_within_record_wait_with_php_fpm() {
    let project = project("record_wait = 3\n", &format!("{LATE_TEST}{PLAIN_TEST}"));
    with_php_fpm(&project, late_lines_go_to_their_test);
}

fn stops_and_names_record_wait(project: &Project) {
    let run = project.ptest(&["run", "--coverage"]);

    run.assert_stopped("process");
    assert!(run.stdout.contains("record_wait"), "{}", run.stdout);
}

#[test]
fn a_record_later_than_the_default_wait_stops_the_run_and_names_record_wait_with_php_s() {
    with_php_s(&project("", LATE_TEST), stops_and_names_record_wait);
}

#[test]
fn a_record_later_than_the_default_wait_stops_the_run_and_names_record_wait_with_php_fpm() {
    with_php_fpm(&project("", LATE_TEST), stops_and_names_record_wait);
}

fn passes_without_waiting(project: &Project) {
    let started = Instant::now();
    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn records_that_came_back_are_not_waited_for_with_php_s() {
    let project = project("record_wait = 30\n", PLAIN_TEST);
    with_php_s(&project, passes_without_waiting);
}

#[test]
fn records_that_came_back_are_not_waited_for_with_php_fpm() {
    let project = project("record_wait = 30\n", PLAIN_TEST);
    with_php_fpm(&project, passes_without_waiting);
}

fn waits_past_the_time_limit(project: &Project) {
    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(lines_after_the_response(project, "late"), [11, 12, 13]);
}

#[test]
fn waiting_longer_than_the_time_limit_of_the_test_is_not_a_timeout_with_php_s() {
    let project = project("timeout = 1\nrecord_wait = 3\n", LATE_TEST);
    with_php_s(&project, waits_past_the_time_limit);
}

#[test]
fn waiting_longer_than_the_time_limit_of_the_test_is_not_a_timeout_with_php_fpm() {
    let project = project("timeout = 1\nrecord_wait = 3\n", LATE_TEST);
    with_php_fpm(&project, waits_past_the_time_limit);
}

/// 応答の後に、`exit()`、fatal error、php の実行時間の上限(1 秒)で終わるリクエストを送るテスト。
const ENDING_TESTS: &str = "#[Test]\nfunction exits(): void { assert_eq('before', \\Client\\call('/exit', \\Ptest\\process_headers())); }\n#[Test]\nfunction fails(): void { assert_eq('before', \\Client\\call('/fatal', \\Ptest\\process_headers())); }\n#[Test]\nfunction is_cut(): void { assert_eq('before', \\Client\\call('/limit', \\Ptest\\process_headers())); }\n";

#[test]
fn requests_ending_abnormally_after_the_response_return_their_records_with_php_fpm() {
    let project = project("record_wait = 10\n", ENDING_TESTS);
    with_php_fpm(&project, |project| {
        project.ptest(&["run", "--coverage"]).assert_passed(3);
        for test in ["exits", "fails", "is_cut"] {
            assert_eq!(
                lines_after_the_response(project, test),
                [11, 12, 13],
                "{test}"
            );
        }
    });
}

/// 今の試行の番号(1 から)を返す `turn()` と、記録を `$ms` ミリ秒の後に返す子プロセスを、待たずに起動する
/// `returns_later()`。
const TRIALS: &str = "function turn(): int {\n    file_put_contents(getcwd() . '/turns', '.', FILE_APPEND);\n    return strlen((string) file_get_contents(getcwd() . '/turns'));\n}\nfunction returns_later(int $ms): void {\n    $command = [PHP_BINARY, ...\\Ptest\\php_args(), '-r', 'usleep(' . $ms * 1000 . ');'];\n    exec(implode(' ', array_map('escapeshellarg', $command)) . ' > /dev/null 2>&1 &');\n}\n";

/// 試行ごとに `turns`(`turn()` の番号の `match` の中身)を実行する、PBT のテスト1件のプロジェクト。
fn property(config: &str, turns: &str) -> Project {
    Project::new(config).tests(
        "app",
        &format!(
            "{TRIALS}#[Test]\n#[\\Ptest\\Runs(2)]\nfunction trials(\\Ptest\\Draw $d): void {{\n    $d->int(100, 100000);\n    $passes = match (turn()) {{\n{turns}    }};\n    assert_true($passes);\n}}\n"
        ),
    )
}

/// 結果の出たテスト1件の、失敗の種別。
fn failure_kinds(run: &crate::project::Run) -> Vec<String> {
    let test = run
        .lines
        .iter()
        .find(|l| l["type"] == "test")
        .unwrap_or_else(|| panic!("{}{}", run.stdout, run.stderr));
    test["failures"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| f["kind"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[test]
fn a_trial_after_one_that_waited_for_a_record_is_still_cut_at_the_time_limit_of_the_test() {
    let project = property(
        "timeout = 1\nrecord_wait = 30\n",
        "        1 => returns_later(300) ?? true,\n        default => sleep(3) === 0,\n",
    );

    let run = project.ptest(&["run", "--coverage"]);

    assert_eq!(failure_kinds(&run), ["timeout"], "{}", run.stdout);
}

#[test]
fn a_candidate_after_one_that_waited_for_a_record_is_still_cut_at_the_time_limit_of_the_test() {
    // 1番目の試行の失敗を縮小する。2番目は、上限時間より長く記録を待つ候補、3番目は上限時間を超える候補
    let project = property(
        "timeout = 2\nrecord_wait = 30\n",
        "        1 => false,\n        2 => returns_later(2500) ?? true,\n        3 => sleep(5) !== 0 || touch(getcwd() . '/overran') === false,\n        default => false,\n",
    );

    let run = project.ptest(&["run", "--coverage"]);

    assert_eq!(failure_kinds(&run), ["assertion"], "{}", run.stdout);
    let turns = std::fs::read_to_string(project.root().join("turns")).expect("テストが書いた");
    assert_eq!(turns, "...");
    assert!(!project.root().join("overran").exists());
}

#[test]
fn the_time_waited_for_a_record_does_not_shorten_the_time_of_later_trials() {
    let project = property(
        "timeout = 1\nrecord_wait = 10\n",
        "        1 => returns_later(1500) ?? true,\n        default => true,\n",
    );

    project.ptest(&["run", "--coverage"]).assert_passed(1);
}
