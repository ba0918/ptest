//! プロセスが複数の `php -S` で、計装する実行が始まるときにリクエストの途中だったプロセスが、その後に
//! 計装せずにコンパイルしたコードが、OPcache を分け合う他のプロセスに残らない。
//!
//! 計装しない実行は、計装する実行の間も同じサーバーに届いてよい(同時の実行)。途中のリクエストは、始めに
//! 見た対応表のままでコンパイルする。そのリクエストがまだ終わっていなくても、他のプロセスは計装したコードで動く。

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;

use crate::project::Project;
use crate::server::Server;
use crate::server_cases::{CALL, CONTAINER, ROUTES, start, start_with};

/// `/park` は、放されるまで止まり、放された後に `src/extra.php` を初めて読み込む。`hold` があれば、読み込んだ後も
/// `end-{name}` が置かれるまで終わらない。
const ROUTER: &str = "<?php\nrequire __DIR__ . '/../src/routes.php';\n$path = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);\nif ($path === '/park') {\n    $name = $_GET['name'];\n    file_put_contents(getcwd() . \"/parked-{$name}\", (string) getmypid());\n    $until = microtime(true) + 30;\n    while (!is_file(getcwd() . \"/release-{$name}\") && microtime(true) < $until) {\n        usleep(5000);\n    }\n}\nif ($path === '/park' || $path === '/extra') {\n    require_once __DIR__ . '/../src/extra.php';\n    if ($path === '/park' && isset($_GET['hold'])) {\n        touch(getcwd() . \"/compiled-{$name}\");\n        $until = microtime(true) + 30;\n        while (!is_file(getcwd() . \"/end-{$name}\") && microtime(true) < $until) {\n            usleep(5000);\n        }\n    }\n    echo \\App\\extra();\n    return;\n}\necho match ($path) {\n    '/left' => \\App\\left(),\n    default => 'none',\n};\n";

const EXTRA: &str =
    "<?php\nnamespace App;\n\nfunction extra(): string\n{\n    return 'extra';\n}\n";

/// テストの中で待つ関数 `await()`。`name` のファイルが現れるまで待つ。
const AWAIT: &str = "function await(string $name): void {\n    $until = microtime(true) + 30;\n    while (!is_file(getcwd() . \"/{$name}\") && microtime(true) < $until) {\n        usleep(5000);\n    }\n}\n";

/// 計装する実行のテスト。止めてあるリクエスト `a` があれば、値を付けたリクエストの後でそれを放し、終わるのを
/// 待ってから、値を付けて `/extra` を送る。
const STARTS: &str = "#[Test]\nfunction serves(): void {\n    assert_eq('left', call('/left', \\Ptest\\process_headers()));\n    if (is_file(getcwd() . '/parked-a')) {\n        touch(getcwd() . '/release-a');\n        await('finished-a');\n    }\n    assert_eq('extra', call('/extra', \\Ptest\\process_headers()));\n}\n";

/// 計装する実行のテスト。止めてあるリクエスト `a` があれば放し、それが `src/extra.php` を読み込んだ(まだ終わっていない)
/// ところで、値を付けて `/extra` を送る。
const HOLDS: &str = "#[Test]\nfunction serves(): void {\n    assert_eq('left', call('/left', \\Ptest\\process_headers()));\n    if (is_file(getcwd() . '/parked-a')) {\n        touch(getcwd() . '/release-a');\n        await('compiled-a');\n    }\n    assert_eq('extra', call('/extra', \\Ptest\\process_headers()));\n}\n";

fn project() -> Project {
    Project::new(CONTAINER)
        .file("src/routes.php", ROUTES)
        .file("src/extra.php", EXTRA)
        .file("public/index.php", ROUTER)
        .tests("serve", &format!("{CALL}{AWAIT}{STARTS}"))
        .tests("hold", &format!("{CALL}{AWAIT}{HOLDS}"))
}

/// 値を付けない `/park?name=a` を送り、受けたプロセスが止まるまで待つ。返すのは、その接続。
fn park(project: &Project, server: &Server) -> TcpStream {
    send_park(project, server, "/park?name=a")
}

fn send_park(project: &Project, server: &Server, target: &str) -> TcpStream {
    let mut stream =
        TcpStream::connect(server.url.trim_start_matches("http://")).expect("接続できる");
    stream
        .write_all(format!("GET {target} HTTP/1.0\r\n\r\n").as_bytes())
        .expect("送れる");
    project.wait_for("parked-a");
    stream
}

/// 止めてあるリクエストが終わる(php -S が接続を閉じる)まで待つ。返すのは、応答の本文。
fn finish(mut stream: TcpStream) -> String {
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("読める");
    response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default()
}

const ID: &str = "T\\serve\\serves";

#[test]
fn a_file_a_request_in_flight_compiles_after_an_instrumented_run_started_is_recorded() {
    let project = project();
    let server = start(&project, Some(2));
    project
        .ptest(&["run", "--coverage", "tests/serve.php"])
        .assert_passed(1);
    let control = project.saved_lines(ID, "src/extra.php");
    assert_ne!(control, Vec::<u32>::new());

    let parked = park(&project, &server);
    let run = project.start(&["run", "--coverage", "tests/serve.php"]);
    // 計装する実行のテストが `a` を放す
    assert_eq!(finish(parked), "extra");
    fs::write(project.root().join("finished-a"), "").expect("書ける");
    run.finish().assert_passed(1);

    assert_eq!(project.saved_lines(ID, "src/extra.php"), control);
}

#[test]
fn a_file_a_request_in_flight_compiled_is_recorded_while_that_request_still_runs() {
    let project = project();
    // 書いたばかりのファイルも、使われているファイルと同じく OPcache に置かれるように
    let server = start_with(&project, Some(2), &["opcache.file_update_protection=0"]);
    project
        .ptest(&["run", "--coverage", "tests/hold.php"])
        .assert_passed(1);
    let hold = "T\\hold\\serves";
    let control = project.saved_lines(hold, "src/extra.php");
    assert_ne!(control, Vec::<u32>::new());

    let parked = send_park(&project, &server, "/park?name=a&hold=1");
    // 計装する実行のテストが `a` を放し、`a` が読み込んだ後の `/extra` を送る。`a` はその間も終わらない
    project
        .ptest(&["run", "--coverage", "tests/hold.php"])
        .assert_passed(1);
    fs::write(project.root().join("end-a"), "").expect("書ける");
    assert_eq!(finish(parked), "extra");

    assert_eq!(project.saved_lines(hold, "src/extra.php"), control);
}
