//! 計装する実行の間も、`php -S` で読み込めなかった対応表のファイルの warning は、拡張が無いときと同じ回数で出る。
//! 読めないファイルでも、open_basedir の外にあるファイルでも同じ。

use std::fs;

use crate::project::Project;
use crate::server_cases::{CALL, CONTAINER, start_with};

/// `/denied` は `src/ret.php` を include して、その戻り値を出す。`/basedir` は open_basedir を `public/` に絞ってから
/// 同じことをする。warning は応答に出る。
const ROUTER: &str = "<?php\nini_set('display_errors', '1');\nini_set('html_errors', '0');\nerror_reporting(E_ALL);\n$path = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);\nif ($path === '/basedir') {\n    ini_set('open_basedir', __DIR__);\n}\nif ($path === '/denied' || $path === '/basedir') {\n    $r = include dirname(__DIR__) . '/src/ret.php';\n    echo 'R=', var_export($r, true);\n}\n";

/// 計装する実行のテスト。`src/ret.php` を読めなくして、値を付けたリクエストと付けないリクエストを送り、それぞれの
/// 応答を `tagged` と `plain` に書く。
const DENIES: &str = "#[Test]\nfunction denies(): void {\n    $file = dirname(__DIR__) . '/src/ret.php';\n    chmod($file, 0);\n    try {\n        file_put_contents(getcwd() . '/tagged', call('/denied', \\Ptest\\process_headers()));\n        file_put_contents(getcwd() . '/plain', call('/denied', []));\n    } finally {\n        chmod($file, 0644);\n    }\n    assert_true(true);\n}\n";

/// 計装する実行のテスト。open_basedir の外の `src/ret.php` を読み込む、値を付けたリクエストと付けないリクエストを
/// 送り、それぞれの応答を `tagged` と `plain` に書く。
const OUTSIDE: &str = "#[Test]\nfunction outside(): void {\n    file_put_contents(getcwd() . '/tagged', call('/basedir', \\Ptest\\process_headers()));\n    file_put_contents(getcwd() . '/plain', call('/basedir', []));\n    assert_true(true);\n}\n";

fn count(project: &Project, name: &str, warning: &str) -> usize {
    fs::read_to_string(project.root().join(name))
        .expect("読める")
        .matches(warning)
        .count()
}

fn opened(project: &Project, name: &str) -> usize {
    count(project, name, "Failed to open stream")
}

fn read(project: &Project, name: &str) -> String {
    fs::read_to_string(project.root().join(name)).expect("読める")
}

fn a_file_that_cannot_be_opened_warns_once(settings: &[&str]) {
    let project = Project::new(CONTAINER)
        .file("src/ret.php", "<?php\nreturn 'ret';\n")
        .file("public/index.php", ROUTER)
        .tests("deny", &format!("{CALL}{DENIES}"));
    let _server = start_with(&project, Some(2), settings);

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(
        (opened(&project, "tagged"), opened(&project, "plain")),
        (1, 1)
    );
}

#[test]
fn a_file_of_the_map_that_cannot_be_opened_warns_once_during_an_instrumented_run() {
    a_file_that_cannot_be_opened_warns_once(&[]);
}

#[test]
fn a_file_of_the_map_that_cannot_be_opened_warns_once_without_opcache() {
    a_file_that_cannot_be_opened_warns_once(&["opcache.enable=0"]);
}

fn a_file_outside_open_basedir_warns_once(settings: &[&str]) {
    let project = Project::new(CONTAINER)
        .file("src/ret.php", "<?php\nreturn 'ret';\n")
        .file("public/index.php", ROUTER)
        .tests("outside", &format!("{CALL}{OUTSIDE}"));
    let _server = start_with(&project, Some(2), settings);

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    let restricted = "open_basedir restriction in effect";
    assert_eq!(
        (
            count(&project, "tagged", restricted),
            count(&project, "plain", restricted)
        ),
        (1, 1)
    );
    assert!(read(&project, "tagged").ends_with("R=false"));
    assert!(read(&project, "plain").ends_with("R=false"));
}

#[test]
fn a_file_of_the_map_outside_open_basedir_warns_once_during_an_instrumented_run() {
    a_file_outside_open_basedir_warns_once(&[]);
}

#[test]
fn a_file_of_the_map_outside_open_basedir_warns_once_without_opcache() {
    a_file_outside_open_basedir_warns_once(&["opcache.enable=0"]);
}
