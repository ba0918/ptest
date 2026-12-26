//! テストが `process_headers()` の値を付けて、同じマシンの `php -S` に送ったリクエストの記録。

use crate::project::Project;
use crate::server::{Options, Server};

pub const CONTAINER: &str = "[[containers]]\nname = \"web\"\nshare = \".ptest/share\"\n";

/// `?wait` を付けたときだけ、自分の PID を記録して相手のハンドラが入るまで待つ。
pub const ROUTES: &str = r"<?php
namespace App;

function left(): string
{
    wait('l', 'r');
    return 'left';
}

function right(): string
{
    wait('r', 'l');
    return 'right';
}

function wait(string $mine, string $theirs): void
{
    if (!isset($_GET['wait'])) {
        return;
    }
    require_once __DIR__ . '/../sync.php';
    file_put_contents(__DIR__ . '/../' . $mine, (string) getmypid());
    \awaitHandler($theirs);
}
";

pub const ROUTER: &str = "<?php\nrequire __DIR__ . '/../src/routes.php';\n$path = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);\nif ($path === '/park') {\n    $name = $_GET['name'];\n    file_put_contents(getcwd() . \"/parked-{$name}\", (string) getmypid());\n    $until = microtime(true) + 30;\n    while (!is_file(getcwd() . \"/release-{$name}\") && microtime(true) < $until) {\n        usleep(5000);\n    }\n    return;\n}\necho match ($path) {\n    '/pid' => getmypid(),\n    '/left' => \\App\\left(),\n    '/right' => \\App\\right(),\n    '/visible' => class_exists('Ptest\\\\Internal\\\\Coverage', false) ? 'visible' : 'hidden',\n    '/extra' => is_file(__DIR__ . '/../src/extra.php') ? (require_once __DIR__ . '/../src/extra.php') && \\App\\extra() : 'none',\n    default => 'none',\n};\n";

/// テストから、`server-url` に書いたサーバーにリクエストを送る関数 `call()`。
pub const CALL: &str = "function call(string $path, array $headers): string {\n    $lines = [];\n    foreach ($headers as $name => $value) {\n        $lines[] = \"{$name}: {$value}\";\n    }\n    $context = stream_context_create(['http' => ['header' => implode(\"\\r\\n\", $lines), 'ignore_errors' => true]]);\n    return (string) file_get_contents(trim((string) file_get_contents(getcwd() . '/server-url')) . $path, false, $context);\n}\n";

pub fn project(tests: &[(&str, &str)]) -> Project {
    let mut project = Project::new(CONTAINER)
        .file("src/routes.php", ROUTES)
        .file("public/index.php", ROUTER);
    for (name, body) in tests {
        project = project.tests(name, &format!("{CALL}{body}"));
    }
    project
}

pub fn start(project: &Project, workers: Option<u32>) -> Server {
    start_with(project, workers, &[])
}

/// `settings` を `-d` で足して起動する。
pub fn start_with(project: &Project, workers: Option<u32>, settings: &[&str]) -> Server {
    let server = Server::start(
        project.root(),
        "public/index.php",
        &Options {
            name: "web",
            workers,
            extension: true,
            settings,
        },
    );
    std::fs::write(project.root().join("server-url"), &server.url).expect("書ける");
    server
}

fn records(project: &Project) -> Vec<String> {
    project
        .shared()
        .into_keys()
        .filter(|path| path.ends_with(".out"))
        .collect()
}

#[test]
fn lines_run_by_a_request_given_the_headers_go_to_the_test() {
    let project = project(&[
        (
            "given",
            "#[Test]\nfunction calls(): void { assert_eq('left', call('/left', \\Ptest\\process_headers())); }\n",
        ),
        (
            "bare",
            "#[Test]\nfunction calls(): void { assert_eq('right', call('/right', [])); }\n",
        ),
    ]);
    let _server = start(&project, Some(2));

    project.ptest(&["run", "--coverage"]).assert_passed(2);

    assert_eq!(
        project.saved_lines("T\\given\\calls", "src/routes.php"),
        vec![6, 7, 18, 19]
    );
    assert_eq!(
        project.saved_lines("T\\bare\\calls", "src/routes.php"),
        Vec::<u32>::new()
    );
}

#[test]
fn a_request_is_recorded_when_variables_order_leaves_the_server_variables_empty() {
    // 名前を小文字にして送る HTTP クライアントもある
    let project = project(&[(
        "app",
        "#[Test]\nfunction left(): void { assert_eq('left0', call('/', \\Ptest\\process_headers())); }\n#[Test]\nfunction lower(): void { assert_eq('left0', call('/', array_change_key_case(\\Ptest\\process_headers()))); }\n",
    )])
    .file(
        "public/index.php",
        "<?php\nrequire __DIR__ . '/../src/routes.php';\necho \\App\\left(), count($_SERVER);\n",
    );
    let _server = start_with(&project, Some(2), &["variables_order=GPC"]);

    project.ptest(&["run", "--coverage"]).assert_passed(2);

    for test in ["T\\app\\left", "T\\app\\lower"] {
        assert_eq!(
            project.saved_lines(test, "src/routes.php"),
            [6, 7, 18, 19],
            "{test}"
        );
    }
}

#[test]
fn requests_of_tests_running_at_once_go_to_their_own_tests() {
    // php -S は最初のリクエストを処理する前に、同じプロセスで両方の接続を受け付けることがある。
    // 左のハンドラが実行に入ってから右を接続し、右のハンドラが入るまで左を返さない。
    let project = project(&[
        (
            "a",
            "#[Test]\nfunction left_side(): void { assert_eq('left', call('/left?wait=1', \\Ptest\\process_headers())); }\n",
        ),
        (
            "b",
            r"#[Test]
function right_side(): void {
    require_once __DIR__ . '/../sync.php';
    \awaitHandler('l');
    assert_eq('right', call('/right?wait=1', \Ptest\process_headers()));
}
",
        ),
    ])
    .file(
        "sync.php",
        r#"<?php
function awaitHandler(string $name): void {
    $path = __DIR__ . '/' . $name;
    $deadline = hrtime(true) + 10_000_000_000;
    while (!is_file($path)) {
        if (hrtime(true) >= $deadline) {
            throw new RuntimeException("Timed out waiting for handler $name");
        }
        usleep(5000);
    }
}
"#,
    );
    let _server = start_with(&project, Some(2), &["display_errors=1", "html_errors=0"]);

    project
        .ptest(&["run", "--coverage", "--workers", "2"])
        .assert_passed(2);

    let handler_pid = |name: &str| {
        std::fs::read_to_string(project.root().join(name))
            .expect("handler recorded its PID")
            .parse::<u32>()
            .expect("handler PID is a number")
    };
    assert_ne!(handler_pid("l"), handler_pid("r"));

    let left = project.saved_lines("T\\a\\left_side", "src/routes.php");
    let right = project.saved_lines("T\\b\\right_side", "src/routes.php");
    assert!(left.contains(&6) && !left.contains(&12), "{left:?}");
    assert!(right.contains(&12) && !right.contains(&6), "{right:?}");
}

#[test]
fn after_an_instrumented_run_the_server_runs_the_original_code_and_writes_nothing() {
    let project = project(&[(
        "visible",
        // 計装する実行で受け取ったヘッダーを残し、計装しない実行では、それをそのまま送り直す
        "#[Test]\nfunction sees(): void {\n    $given = [\\Ptest\\process_headers(), \\Ptest\\process_headers()];\n    if ($given[0] !== []) {\n        file_put_contents(getcwd() . '/headers', serialize($given));\n    } else {\n        $given = unserialize((string) file_get_contents(getcwd() . '/headers'));\n    }\n    file_put_contents(getcwd() . '/seen', call('/visible', $given[0]) . call('/left', $given[1]));\n    assert_true(true);\n}\n",
    )]);
    // プロセス1つのサーバーで、計装済みコードをコンパイルしたプロセスに、計装しない実行のリクエストも届ける
    let _server = start(&project, None);
    let seen = || std::fs::read_to_string(project.root().join("seen")).expect("読める");

    // 計装済みコードを先にコンパイルさせる(元のコードが先に OPcache に入ると、古い計装が残ることを確かめられない)
    project.ptest(&["run", "--coverage"]).assert_passed(1);
    assert_eq!(seen(), "visibleleft");

    project.ptest(&["run"]).assert_passed(1);
    assert_eq!(seen(), "hiddenleft");
    assert_eq!(records(&project), Vec::<String>::new());
}

#[test]
fn records_come_back_to_a_project_whose_path_has_pattern_characters() {
    let project = Project::named("pro[1]*?ject", CONTAINER)
        .file("src/routes.php", ROUTES)
        .file("public/index.php", ROUTER)
        .file(
            "bin/left.php",
            "<?php\nrequire __DIR__ . '/../src/routes.php';\necho \\App\\left();\n",
        )
        .tests(
            "both",
            &format!(
                "{CALL}#[Test]\nfunction calls(): void {{\n    exec(implode(' ', array_map('escapeshellarg', [PHP_BINARY, ...\\Ptest\\php_args(), __DIR__ . '/../bin/left.php'])), $output);\n    assert_eq(['left'], $output);\n    assert_eq('right', call('/right', \\Ptest\\process_headers()));\n}}\n"
            ),
        );
    let _server = start(&project, Some(2));

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(
        project.saved_lines("T\\both\\calls", "src/routes.php"),
        vec![6, 7, 12, 13, 18, 19]
    );
}

/// クラスを宣言する振り分けのスクリプト。宣言が残っていると、同じプロセスの次のリクエストが fatal error になる。
const DECLARING: &str =
    "<?php\nrequire __DIR__ . '/../src/routes.php';\nclass UserThing\n{\n}\necho 'served';\n";

/// サーバーに値を付けずに `/` を送り、応答の本文を返す。
fn get(server: &crate::server::Server) -> String {
    use std::io::{Read, Write};

    let mut stream =
        std::net::TcpStream::connect(server.url.trim_start_matches("http://")).expect("接続できる");
    stream.write_all(b"GET / HTTP/1.0\r\n\r\n").expect("送れる");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("読める");
    response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default()
}

/// プロセス1つのサーバーで、クラスを宣言するリクエストを、計装する実行の前と後に3回ずつ送る。どれも、前の
/// リクエストの宣言が残らずに最後まで動く。
fn requests_declaring_a_class_run_again(settings: &[&str]) {
    let project = Project::new(CONTAINER)
        .file("src/routes.php", ROUTES)
        .file("public/index.php", DECLARING)
        .tests(
            "calls",
            &format!(
                "{CALL}#[Test]\nfunction calls(): void {{ assert_eq('served', call('/', \\Ptest\\process_headers())); }}\n"
            ),
        );
    let server = start_with(&project, None, settings);

    let before: Vec<String> = (0..3).map(|_| get(&server)).collect();
    project.ptest(&["run", "--coverage"]).assert_passed(1);
    let after: Vec<String> = (0..3).map(|_| get(&server)).collect();

    assert_eq!(before, ["served"; 3]);
    assert_eq!(after, ["served"; 3]);
}

#[test]
fn requests_declaring_a_class_run_again_with_opcache() {
    requests_declaring_a_class_run_again(&[]);
}

#[test]
fn requests_declaring_a_class_run_again_without_opcache() {
    requests_declaring_a_class_run_again(&["opcache.enable=0"]);
}
