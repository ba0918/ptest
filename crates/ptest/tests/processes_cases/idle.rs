//! プロセスが複数の `php -S` で、計装する実行の間にリクエストを1つも受けなかったプロセスも、OPcache を分け合う
//! 他のプロセスがコンパイルした計装済みコードを使わずに、元のコードで動く。
//!
//! `PHP_CLI_SERVER_WORKERS=2` の `php -S` は、最初のプロセスと、それが fork した2つのプロセスの3つでリクエストを
//! 受ける。

use std::fs;
use std::io::Write;
use std::net::TcpStream;

use crate::project::Project;
use crate::server::Server;
use crate::server_cases::{CALL, CONTAINER, ROUTER, ROUTES, start};

/// サーバーに `/park` のリクエストを送り、テストの中で止めておく関数 `park()`。
const PARK: &str = "function park(string $name): void {\n    $url = parse_url(trim((string) file_get_contents(getcwd() . '/server-url')));\n    $socket = fsockopen($url['host'], $url['port']);\n    fwrite($socket, \"GET /park?name={$name} HTTP/1.0\\r\\n\\r\\n\");\n    $GLOBALS['parked'][] = $socket;\n    $until = microtime(true) + 10;\n    while (!is_file(getcwd() . \"/parked-{$name}\") && microtime(true) < $until) {\n        usleep(5000);\n    }\n}\n";

/// 計装する実行のテスト。値を付けたリクエストを送った後、そのリクエストを受けたプロセスを、`during` に書いた
/// 名前で止めておく(実行が終わった後のリクエストが、そのプロセスに届かないように)。
const SERVE: &str = "#[Test]\nfunction serves(): void {\n    assert_eq('left', call('/left', \\Ptest\\process_headers()));\n    if (is_file(dirname(__DIR__) . '/src/extra.php')) {\n        call('/extra', \\Ptest\\process_headers());\n    }\n    park(trim((string) file_get_contents(getcwd() . '/during')));\n}\n";

/// 計装しない実行のテスト。受けたプロセスと、置き場のクラスが見えるかと、ルートの結果を `seen` に書く。
const LOOK: &str = "#[Test]\nfunction looks(): void {\n    file_put_contents(getcwd() . '/seen', call('/pid', []) . ' ' . call('/visible', []) . call('/left', []) . call('/extra', []));\n    assert_true(true);\n}\n";

fn project() -> Project {
    Project::new(CONTAINER)
        .file("src/routes.php", ROUTES)
        .file("public/index.php", ROUTER)
        .tests("serve", &format!("{CALL}{PARK}{SERVE}"))
        .tests("look", &format!("{CALL}{LOOK}"))
}

/// 計装しない `/park` のリクエストを送り、受けたプロセスが止まるまで待つ。返すのは、その接続。
fn park(project: &Project, server: &Server, name: &str) -> TcpStream {
    let mut stream =
        TcpStream::connect(server.url.trim_start_matches("http://")).expect("接続できる");
    stream
        .write_all(format!("GET /park?name={name} HTTP/1.0\r\n\r\n").as_bytes())
        .expect("送れる");
    project.wait_for(&format!("parked-{name}"));
    stream
}

fn release(project: &Project, name: &str) {
    fs::write(project.root().join(format!("release-{name}")), "").expect("書ける");
}

fn read(project: &Project, name: &str) -> String {
    fs::read_to_string(project.root().join(name)).expect("読める")
}

/// `idle` と `spare` で止めたプロセスに、計装する実行のリクエストを届けない。実行の後、`busy` で止めたプロセス
/// (計装済みコードをコンパイルした)と `spare` をそのままにして `idle` を放し、計装しない実行のリクエストを
/// `idle` のプロセスに届ける。返すのは、`idle` のプロセスと、計装しない実行のテストが書いたもの。
fn round(project: &Project, server: &Server, [idle, spare, busy]: [&str; 3]) -> (String, String) {
    let _idle = park(project, server, idle);
    let _spare = park(project, server, spare);
    fs::write(project.root().join("during"), busy).expect("書ける");
    project
        .ptest(&["run", "--coverage", "tests/serve.php"])
        .assert_passed(1);
    let pid = |name: &str| read(project, &format!("parked-{name}"));
    assert_ne!(pid(busy), pid(idle));
    release(project, idle);
    project.ptest(&["run", "tests/look.php"]).assert_passed(1);
    (pid(idle), read(project, "seen"))
}

#[test]
fn a_process_that_served_nothing_during_an_instrumented_run_runs_the_original_code() {
    let project = project();
    let server = start(&project, Some(2));

    let (idle, seen) = round(&project, &server, ["a", "b", "c"]);
    assert_eq!(seen, format!("{idle} hiddenleftnone"));

    // 後の実行の対応表に、`idle` のプロセスが一度も見ていないファイルを足す
    release(&project, "b");
    release(&project, "c");
    fs::write(
        project.root().join("src/extra.php"),
        "<?php\nnamespace App;\n\nfunction extra(): string\n{\n    return 'extra';\n}\n",
    )
    .expect("書ける");
    let (idle, seen) = round(&project, &server, ["d", "e", "f"]);
    assert_eq!(seen, format!("{idle} hiddenleft1"));
    release(&project, "e");
    release(&project, "f");

    let records: Vec<String> = project
        .shared()
        .into_keys()
        .filter(|path| path.ends_with(".out"))
        .collect();
    assert_eq!(records, Vec::<String>::new());
}
