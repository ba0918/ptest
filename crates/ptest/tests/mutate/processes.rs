//! 別のプロセス(同じマシンの子プロセスと `php -S`)でだけ動くコードの mutant が、同じプロセスで呼ぶ場合と同じ
//! 判定になり、プロセスの側の問題では止まる。
//!
//! ここのプロジェクトは、子プロセスに拡張を付けるため、拡張を設定の `extension` で本体に読み込ませる
//! (`php_args()` が同じ読み込みの指定を返す)。

use super::*;
use crate::fpm::CLIENT;
use crate::records::FORGE;
use crate::server::{Options, Server};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;

/// テストが互いに状態を残さない題材。`count_up` の `+` を `-` にすると止まらなくなる。`positive` の mutant は
/// テストが弱いので残る。`pick` の `+` は、`$more` のときだけ実行する。`unused` はどのテストも呼ばない。
pub const CALC: &str = "<?php\nnamespace App;\n\nfunction count_up(int $n): int\n{\n    $i = 0;\n    while ($i < $n) {\n        $i = $i + 1;\n    }\n    return $i;\n}\n\nfunction positive(int $a): bool\n{\n    return $a * 2 > 0;\n}\n\nfunction pick(bool $more, int $a): int\n{\n    if ($more) {\n        return $a + 1;\n    }\n    return $a;\n}\n\nfunction unused(int $a): int\n{\n    return $a - 3;\n}\n";

/// `call_app()` を使うテスト。
pub const TESTS: &str = "#[Test]\nfunction counts(): void { assert_eq(3, call_app('count_up', [3])); }\n#[Test]\nfunction positive(): void { assert_true(call_app('positive', [2])); }\n#[Test]\nfunction picks_less(): void { assert_eq(4, call_app('pick', [false, 4])); }\n#[Test]\nfunction picks_more(): void { assert_true(call_app('pick', [true, 4]) > 4); }\n";

/// 同じプロセスで呼ぶ `call_app()`。
const IN_PROCESS: &str = "require_once __DIR__ . '/../src/calc.php';\nfunction call_app(string $name, array $args): mixed { return ('\\\\App\\\\' . $name)(...$args); }\n";

/// 子プロセスで呼ぶ `call_app()`。
const IN_CHILD: &str = "function call_app(string $name, array $args): mixed {\n    $command = [PHP_BINARY, ...\\Ptest\\php_args(), __DIR__ . '/../bin/call.php', $name, json_encode($args)];\n    $p = proc_open($command, [1 => ['pipe', 'w']], $pipes);\n    $out = stream_get_contents($pipes[1]);\n    fclose($pipes[1]);\n    proc_close($p);\n    return json_decode($out, true);\n}\n";

const BIN: &str = "<?php\nrequire __DIR__ . '/../src/calc.php';\necho json_encode(('\\\\App\\\\' . $argv[1])(...json_decode($argv[2], true)));\n";

/// `php -S` で呼ぶ `call_app()`(サーバーの URL は `server-url` に書く)。
const IN_SERVER: &str = "function call_app(string $name, array $args): mixed {\n    $lines = [];\n    foreach (\\Ptest\\process_headers() as $key => $value) {\n        $lines[] = \"{$key}: {$value}\";\n    }\n    $context = stream_context_create(['http' => ['header' => implode(\"\\r\\n\", $lines), 'ignore_errors' => true]]);\n    $url = trim((string) file_get_contents(dirname(__DIR__) . '/server-url')) . '/call?' . http_build_query(['name' => $name, 'args' => json_encode($args)]);\n    return json_decode((string) file_get_contents($url, false, $context), true);\n}\n";

pub const ROUTER: &str = "<?php\nrequire __DIR__ . '/../src/calc.php';\n$path = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);\nif ($path === '/call') {\n    echo json_encode(('\\\\App\\\\' . $_GET['name'])(...json_decode($_GET['args'], true)));\n}\n";

pub const CONTAINER: &str = "[[containers]]\nname = \"web\"\nshare = \".ptest/share\"\n";

/// 拡張を設定の `extension` で読み込み、`[[containers]]` に `web` を書いたプロジェクト。
pub fn process_project(config: &str) -> Project {
    Project::new().file(
        "ptest.toml",
        &format!(
            "php = \"php\"\nextension = \"{}\"\n{config}{CONTAINER}",
            support::extension().display()
        ),
    )
}

fn calc_project(call: &str) -> Project {
    process_project("timeout = 20\n")
        .file("src/calc.php", CALC)
        .file("bin/call.php", BIN)
        .file("public/index.php", ROUTER)
        .tests("app", &format!("{call}{TESTS}"))
}

pub fn start_server(project: &Project, workers: Option<u32>) -> Server {
    let server = Server::start(
        project.root(),
        "public/index.php",
        &Options {
            name: "web",
            workers,
            extension: true,
            settings: &[],
        },
    );
    fs::write(project.root().join("server-url"), &server.url).expect("書ける");
    server
}

/// mutant の行の、判定に関わる項目(ID の順)。
fn judgments(run: &Run) -> Vec<Value> {
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let mut found: Vec<Value> = run
        .mutants()
        .into_iter()
        .map(|m| {
            serde_json::json!({
                "id": m["id"],
                "status": m["status"],
                "killed_kind": m["killed_kind"],
                "tests_not_reaching": m["tests_not_reaching"],
            })
        })
        .collect();
    found.sort_by_key(|m| m["id"].as_str().unwrap_or_default().to_owned());
    found
}

pub fn judge(project: &Project) -> Vec<Value> {
    judgments(&project.mutate(&["src/calc.php", "--workers", "1", "--verbose"]))
}

#[test]
fn mutants_of_code_run_in_another_process_are_judged_as_in_the_same_process() {
    let same = judge(&calc_project(IN_PROCESS));
    let statuses: Vec<&Value> = same.iter().map(|m| &m["status"]).collect();
    assert!(statuses.contains(&&Value::from("killed")), "{same:?}");
    assert!(statuses.contains(&&Value::from("survived")), "{same:?}");
    assert!(statuses.contains(&&Value::from("no_tests")), "{same:?}");
    assert!(
        same.iter().any(|m| m["killed_kind"] == "timeout"),
        "{same:?}"
    );

    let child = judge(&calc_project(IN_CHILD));
    assert_eq!(child, same);

    let project = calc_project(IN_SERVER);
    let _server = start_server(&project, Some(2));
    assert_eq!(judge(&project), same);
}

#[test]
fn condition_mutants_of_conditions_evaluated_in_a_child_process_are_recorded_and_killed() {
    let project = process_project("timeout = 20\n")
        .file(
            "src/both.php",
            "<?php\nnamespace App;\n\nfunction both(bool $a, bool $b): bool\n{\n    return $a && $b;\n}\n",
        )
        .file(
            "bin/both.php",
            "<?php\nrequire __DIR__ . '/../src/both.php';\necho json_encode(\\App\\both(...json_decode($argv[1], true)));\n",
        )
        .tests(
            "both",
            "function both_in_child(bool $a, bool $b): bool {\n    $command = [PHP_BINARY, ...\\Ptest\\php_args(), __DIR__ . '/../bin/both.php', json_encode([$a, $b])];\n    $p = proc_open($command, [1 => ['pipe', 'w']], $pipes);\n    $out = stream_get_contents($pipes[1]);\n    fclose($pipes[1]);\n    proc_close($p);\n    return json_decode($out, true);\n}\n\
             #[Test]\nfunction pairs(): void { assert_true(both_in_child(true, true)); assert_false(both_in_child(false, true)); assert_false(both_in_child(true, false)); }\n",
        );
    let run = project.mutate(&["src/both.php", "--workers", "1", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 4, "{}", run.stdout);
    for mutant in mutants {
        assert_eq!(mutant["status"], "killed", "{mutant}");
        assert_eq!(mutant["unexecuted"], false, "{mutant}");
    }
}

/// 実行の結果のうちカバレッジに関わるもの(ファイルごとの行と集計)と、保存したカバレッジのファイル。
pub fn coverage_of(project: &Project) -> (Vec<Value>, Value, Vec<u8>) {
    let run = project.command(&["run", "--coverage", "--format", "jsonl"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let files = run.of_type("file").into_iter().cloned().collect();
    let summary = run.summary()["coverage"].clone();
    let saved = read_tree(&project.root().join(".ptest/coverage"));
    assert!(!saved.is_empty());
    (files, summary, saved)
}

#[test]
fn coverage_and_mutate_alternate_on_a_server_kept_running() {
    let same = judge(&calc_project(IN_PROCESS));
    let project = calc_project(IN_SERVER);
    let kept = start_server(&project, Some(2));

    let before = coverage_of(&project);
    assert_eq!(judge(&project), same);
    let after = coverage_of(&project);
    drop(kept);
    let _fresh = start_server(&project, Some(2));
    let restarted = coverage_of(&project);

    assert!(before.1.is_object(), "{before:?}");
    assert_eq!(after, restarted);
    assert_eq!(after, before);
}

#[test]
fn a_single_process_server_running_a_mutant_operator_stops_before_any_mutant() {
    let project = calc_project(IN_SERVER);
    let _server = start_server(&project, None);

    let run = project.mutate(&["src/calc.php", "--workers", "1", "--verbose"]);

    run.assert_error("process");
    // 実行せずに決まる no_tests の行だけが出る
    assert!(
        run.mutants().iter().all(|m| m["status"] == "no_tests"),
        "{}",
        run.stdout
    );
    assert_eq!(run.of_type("summary"), Vec::<&Value>::new());
}

#[test]
fn a_single_process_server_running_a_mutant_operator_from_a_pbt_test_stops_before_any_mutant() {
    let project = process_project("timeout = 20\n")
        .file("src/calc.php", CALC)
        .file("public/index.php", ROUTER)
        .tests(
            "app",
            &format!(
                "{IN_SERVER}#[Test]\nfunction positive(\\Ptest\\Draw $d): void {{ assert_true(call_app('positive', [$d->int(1, 5)])); }}\n"
            ),
        );
    let _server = start_server(&project, None);

    let run = project.mutate(&["src/calc.php", "--workers", "1", "--verbose"]);

    run.assert_error("process");
    assert_eq!(run.of_type("summary"), Vec::<&Value>::new());
}

#[test]
fn a_single_process_server_of_a_later_isolated_file_stops_before_the_mutants_of_that_file() {
    // 準備ファイルを読み込んだ親から fork した子の中なら、目印 `{file}-child` を残す
    let mark = |file: &str| {
        format!(
            "#[BeforeEach]\nfunction mark(): void {{ if (getmypid() !== PARENT) {{ touch(getenv('MARKS') . '/{file}-child'); }} }}\n"
        )
    };
    let project = process_project(
        "timeout = 20\nisolate_files = true\nbootstrap = \"tests/bootstrap.php\"\n",
    )
    .file(
        "tests/bootstrap.php",
        "<?php\ndefine('PARENT', getmypid());\n",
    )
    .file("src/calc.php", CALC)
    .file("public/index.php", ROUTER)
    .tests("a", &format!("{IN_PROCESS}{}{TESTS}", mark("a")))
    .tests("b", &format!("{IN_SERVER}{}{TESTS}", mark("b")));
    let _server = start_server(&project, None);

    let run = project.mutate(&["src/calc.php", "--workers", "1", "--verbose"]);

    run.assert_error("process");
    assert_eq!(run.of_type("summary"), Vec::<&Value>::new());
    assert_eq!(marks_named(&project, "a-"), ["a-child"], "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "b-"),
        Vec::<String>::new(),
        "{}",
        run.stdout
    );
}

/// サーバーに届いてから失敗するテスト `fails` と、`picks` だけを自分のプロセスで実行するテスト。
fn failing_through_the_server(name: &str) -> String {
    format!(
        "require_once __DIR__ . '/../src/calc.php';\n{IN_SERVER}#[Test]\nfunction fails(): void {{ assert_eq(0, call_app('{name}', [3])); }}\n#[Test]\nfunction picks(): void {{ assert_eq(5, \\App\\pick(true, 4)); }}\n"
    )
}

#[test]
fn a_single_process_server_reached_only_by_a_failing_test_stops_when_another_test_judges_the_mutant()
 {
    let counts = format!(
        "{IN_PROCESS}#[Test]\nfunction counts(): void {{ assert_eq(3, call_app('count_up', [3])); }}\n"
    );
    let marked = |file: &str, tests: &str| {
        format!(
            "{tests}#[BeforeEach]\nfunction mark(): void {{ if (getmypid() !== PARENT) {{ touch(getenv('MARKS') . '/{file}-child'); }} }}\n"
        )
    };
    let failing = failing_through_the_server("count_up");
    for (config, first, second, started) in [
        ("", &counts, &failing, &[][..]),
        ("isolate_files = true\n", &counts, &failing, &["a-child"]),
        // サーバーの記録の方が先でも、mutant を判定するテストが見つかった時点で止まる
        ("", &failing, &counts, &[]),
        ("isolate_files = true\n", &failing, &counts, &["a-child"]),
    ] {
        let project = process_project(&format!(
            "timeout = 20\nbootstrap = \"tests/bootstrap.php\"\n{config}"
        ))
        .file(
            "tests/bootstrap.php",
            "<?php\ndefine('PARENT', getmypid());\n",
        )
        .file("src/calc.php", CALC)
        .file("public/index.php", ROUTER)
        .tests("a", &marked("a", first))
        .tests("b", &marked("b", second));
        let _server = start_server(&project, None);

        let run = project.mutate(&["src/calc.php", "--workers", "1", "--verbose"]);

        run.assert_error("process");
        assert_eq!(run.of_type("summary"), Vec::<&Value>::new());
        assert_eq!(marks_named(&project, "a-"), started, "{}", run.stdout);
        assert_eq!(
            marks_named(&project, "b-"),
            Vec::<String>::new(),
            "{}",
            run.stdout
        );
    }
}

#[test]
fn a_single_process_server_running_only_mutants_no_passing_test_reaches_does_not_stop() {
    for config in ["", "isolate_files = true\n"] {
        let project = process_project(&format!("timeout = 20\n{config}"))
            .file("src/calc.php", CALC)
            .file("public/index.php", ROUTER)
            .tests("a", &failing_through_the_server("count_up"));
        let _server = start_server(&project, None);

        let run = project.mutate(&["src/calc.php", "--workers", "1", "--verbose"]);

        assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
        assert_eq!(run.mutant_of("App\\pick")["status"], "killed");
        assert_eq!(
            run.mutant_of("App\\unused")["status"],
            "no_tests",
            "{}",
            run.stdout
        );
        assert!(
            run.mutants()
                .iter()
                .filter(|m| m["function"] == "App\\count_up")
                .all(|m| m["status"] == "excluded_tests"),
            "{}",
            run.stdout
        );
    }
}

#[test]
fn lines_a_process_started_while_loading_ran_are_recorded_even_when_an_isolated_only_file_fails_to_load()
 {
    let project = process_project("timeout = 20\nisolate_files = true\n")
        .file("src/calc.php", CALC)
        .file("bin/call.php", BIN)
        .tests(
            "only",
            &format!(
                "{IN_CHILD}call_app('unused', [5]);\nthrow new \\RuntimeException('broken');\n#[Test]\n#[Isolated]\nfunction one(): void {{ }}\n"
            ),
        );

    let run = project.mutate(&["src/calc.php", "--workers", "1"]);

    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.mutant_of("App\\unused")["status"],
        "load_only",
        "{}",
        run.stdout
    );
}

#[test]
fn a_single_process_server_running_no_target_mutant_does_not_stop() {
    let project = calc_project(IN_SERVER)
        .file("src/spare.php", "<?php\nfunction spare(int $a): int\n{\n    return $a + 1;\n}\n")
        .tests(
            "spare",
            "require_once __DIR__ . '/../src/spare.php';\n#[Test]\nfunction spares(): void { assert_eq(2, \\spare(1)); }\n",
        );
    let _server = start_server(&project, None);

    let run = project.mutate(&["src/spare.php", "--workers", "1"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["killed"], 1, "{}", run.stdout);
}

/// `$a === 7` を `!==` にする mutant だけが、`halt` の中の処理を実行する。
fn halting_project(halt: &str) -> Project {
    let guard = format!(
        "<?php\nnamespace App;\n\nfunction guard(int $a): int\n{{\n    if ($a === 7) {{\n        {halt}\n    }}\n    return $a;\n}}\n"
    );
    // `/park` は、サーバーの最初のプロセスなら、応答せずに止まり続ける([`park_first`])
    let router = "<?php\nif (parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH) === '/park') {\n    if (getmypid() === (int) file_get_contents(dirname(__DIR__) . '/server-pid')) {\n        while (true) {\n            sleep(1);\n        }\n    }\n    echo 'other';\n    return;\n}\nrequire __DIR__ . '/../src/guard.php';\necho json_encode(\\App\\guard((int) $_GET['a']));\n";
    process_project("timeout = 20\n")
        .file("src/guard.php", &guard)
        .file("public/index.php", router)
        .tests(
            "guarded",
            "function guarded(int $a): mixed {\n    $lines = [];\n    foreach (\\Ptest\\process_headers() as $key => $value) {\n        $lines[] = \"{$key}: {$value}\";\n    }\n    $context = stream_context_create(['http' => ['header' => implode(\"\\r\\n\", $lines), 'ignore_errors' => true]]);\n    return json_decode((string) @file_get_contents(trim((string) file_get_contents(dirname(__DIR__) . '/server-url')) . '/?a=' . $a, false, $context), true);\n}\n#[Test]\nfunction guards(): void { assert_eq(3, guarded(3)); }\n",
        )
}

/// `php -S` の最初のプロセスもリクエストを受け、そのプロセスが止まるとサーバー全体が接続を受けなくなる。
/// テストのリクエストが他のプロセスにだけ届くように、最初のプロセスを `/park` のリクエストで止めておく。返すのは、
/// 止めたリクエストの接続。
fn park_first(project: &Project, server: &Server) -> TcpStream {
    fs::write(project.root().join("server-pid"), server.pid().to_string()).expect("書ける");
    let address = server.url.trim_start_matches("http://").to_owned();
    for _ in 0..200 {
        let mut stream = TcpStream::connect(&address).expect("接続できる");
        stream
            .write_all(b"GET /park HTTP/1.0\r\n\r\n")
            .expect("送れる");
        stream
            .set_read_timeout(Some(Duration::from_millis(300)))
            .expect("設定できる");
        let mut answer = [0u8; 1];
        match stream.read_exact(&mut answer) {
            // 待っても答えないのは、最初のプロセスが止まっているから
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return stream;
            }
            // 他のプロセスが答えた
            _ => continue,
        }
    }
    panic!("php -S の最初のプロセスに /park が届かない");
}

#[test]
fn a_mutant_ending_its_request_process_is_killed_by_crash() {
    let project = halting_project("posix_kill(getmypid(), SIGKILL);");
    // php -S は止まったプロセスを起動し直さない。負荷で最初の実行がタイムアウトになると、実行し直しでもう1つ
    // 止まるので、mutant なしでの実行に1つ残す
    let server = start_server(&project, Some(3));
    let _parked = park_first(&project, &server);

    let run = project.mutate(&["src/guard.php", "--workers", "1", "--verbose"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let kinds: Vec<&Value> = run.mutants().iter().map(|m| &m["killed_kind"]).collect();
    assert_eq!(kinds, vec![&Value::from("crash")], "{}", run.stdout);
    assert_eq!(run.summary()["killed"], 1, "{}", run.stdout);
}

#[test]
fn a_mutant_leaving_the_server_stopped_stops_the_mutate() {
    let project = halting_project("posix_kill(-posix_getpgid(getmypid()), SIGKILL);");
    let _server = start_server(&project, Some(2));

    let run = project.mutate(&["src/guard.php", "--workers", "1", "--verbose"]);

    run.assert_error("process");
    assert_eq!(run.of_type("summary"), Vec::<&Value>::new());
}

#[test]
fn a_record_written_under_another_map_stops_the_mutate() {
    let forging = IN_SERVER.replace(
        "    return json_decode(",
        "    forge_record('web', array_values(\\Ptest\\process_headers())[0], '0000000000000000');\n    return json_decode(",
    );
    let project = calc_project(&format!("{FORGE}{forging}"));
    let _server = start_server(&project, Some(2));

    project
        .mutate(&["src/calc.php", "--workers", "1"])
        .assert_error("process");
}

#[test]
fn a_record_written_by_the_extension_of_0_2_1_stops_the_mutate_and_tells_to_replace_it() {
    let forging = IN_SERVER.replace(
        "    return json_decode(",
        "    forge_record('web', array_values(\\Ptest\\process_headers())[0], null, '0.2.1', null);\n    return json_decode(",
    );
    let project = calc_project(&format!("{FORGE}{forging}"));
    let _server = start_server(&project, Some(2));

    let run = project.mutate(&["src/calc.php", "--workers", "1"]);

    run.assert_error("process");
    assert!(
        run.stdout.contains("ptest setup --output"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_request_to_a_server_without_the_extension_stops_the_mutate() {
    let project = calc_project(IN_SERVER);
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
    fs::write(project.root().join("server-url"), &server.url).expect("書ける");

    project
        .mutate(&["src/calc.php", "--workers", "1"])
        .assert_error("process");
}

#[test]
fn a_child_started_without_the_values_of_php_args_stops_the_mutate() {
    let unpassed = IN_CHILD.replace("...\\Ptest\\php_args(), ", "");
    let project = calc_project(&unpassed.replace(
        "function call_app(string $name, array $args): mixed {\n",
        "function call_app(string $name, array $args): mixed {\n    \\Ptest\\php_args();\n",
    ));

    project
        .mutate(&["src/calc.php", "--workers", "1"])
        .assert_error("process");
}

#[test]
fn a_request_without_the_values_runs_the_original_operator() {
    let project = process_project("bootstrap = \"tests/bootstrap.php\"\n")
        .file("src/plus.php", "<?php\nfunction plus(int $a): int\n{\n    return $a + 1;\n}\n")
        .file(
            "public/index.php",
            "<?php\nrequire __DIR__ . '/../src/plus.php';\necho \\plus(2);\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/plus.php';\ndefine('TEST_PARENT_PID', getmypid());\n",
        )
        .tests(
            "plain",
            "function served(array $headers): string {\n    $lines = [];\n    foreach ($headers as $key => $value) {\n        $lines[] = \"{$key}: {$value}\";\n    }\n    $context = stream_context_create(['http' => ['header' => implode(\"\\r\\n\", $lines)]]);\n    return (string) file_get_contents(trim((string) file_get_contents(dirname(__DIR__) . '/server-url')), false, $context);\n}\n#[Test]\nfunction adds(): void {\n    if (getmypid() !== TEST_PARENT_PID) {\n        file_put_contents(getenv('MARKS') . '/served', served(\\Ptest\\process_headers()) . ',' . served([]) . \"\\n\", FILE_APPEND);\n    }\n    assert_eq(3, \\plus(2));\n}\n",
        );
    // 検査のためだけに、プロセス1つのサーバーの同じプロセスに、mutant の値を付けたリクエストと付けないリクエストを送る
    let _server = start_server(&project, None);

    let run = project.mutate(&["src/plus.php", "--workers", "1"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    // mutant を有効にした子と、その失敗を確かめる mutant なしの子が、1行ずつ書く
    let served = fs::read_to_string(project.marks().join("served")).expect("子が書いた");
    assert_eq!(served, "1,3\n3,3\n");
}

/// mutant を有効にした子が、`plus(2)` と実行時間の上限を返すサーバーに、受け取った値と、前の実行で受け取った値
/// (`before` のファイル)を付けて送る。前の実行の値が無ければ、受け取った値を `issued` に残す。
pub fn replaying_project() -> Project {
    process_project("timeout = 20\nbootstrap = \"tests/bootstrap.php\"\n")
        .file("client.php", CLIENT)
        .file("src/plus.php", "<?php\nfunction plus(int $a): int\n{\n    return $a + 1;\n}\n")
        .file(
            "public/index.php",
            "<?php\nrequire __DIR__ . '/../src/plus.php';\necho \\plus(2), ':', ini_get_all()['max_execution_time']['local_value'];\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../client.php';\nrequire __DIR__ . '/../src/plus.php';\ndefine('TEST_PARENT_PID', getmypid());\n",
        )
        .tests(
            "replays",
            "#[Test]\nfunction adds(): void {\n    if (getmypid() !== TEST_PARENT_PID) {\n        $given = \\Ptest\\process_headers();\n        $before = @file_get_contents(__DIR__ . '/../before');\n        if ($before === false) {\n            if (!is_file(__DIR__ . '/../issued')) {\n                file_put_contents(__DIR__ . '/../issued', $given['X-Ptest']);\n            }\n            \\Client\\call('/', $given);\n        } else {\n            file_put_contents(getenv('MARKS') . '/served', \\Client\\call('/', $given) . ',' . \\Client\\call('/', ['X-Ptest' => $before]) . \"\\n\", FILE_APPEND);\n        }\n    }\n    assert_eq(3, \\plus(2));\n}\n",
        )
}

/// 実行時間の上限を 77 秒にしたサーバーで、今の実行が発行した値だけが、mutant を有効にして上限を変える。
pub fn only_values_of_the_current_run_make_a_mutant_active(project: &Project) {
    let args = ["src/plus.php", "--workers", "1"];
    let run = project.mutate(&args);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    fs::rename(project.root().join("issued"), project.root().join("before")).expect("子が書いた");

    let run = project.mutate(&args);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    // mutant を有効にした子と、その失敗を確かめる mutant なしの子が、1行ずつ書く
    let served = fs::read_to_string(project.marks().join("served")).expect("子が書いた");
    let lines: Vec<&str> = served.lines().collect();
    assert_eq!(lines.len(), 2, "{served}");
    let (given, replayed) = lines[0].split_once(',').expect("応答が2つある");
    assert!(given.starts_with("1:") && given != "1:77", "{served}");
    assert_eq!(replayed, "3:77", "{served}");
    assert_eq!(lines[1], "3:77,3:77");
}

#[test]
fn a_value_issued_by_an_earlier_run_neither_makes_a_mutant_active_nor_changes_the_time_limit() {
    let project = replaying_project();
    let server = Server::start(
        project.root(),
        "public/index.php",
        &Options {
            name: "web",
            workers: Some(2),
            extension: true,
            settings: &["max_execution_time=77"],
        },
    );
    fs::write(project.root().join("server-url"), &server.url).expect("書ける");

    only_values_of_the_current_run_make_a_mutant_active(&project);
}

/// mutant を有効にした子が、`.ptest/share/` の下のファイルを全てサーバーから HTTP で受け取り、その中身の語を1つ
/// ずつ、合言葉の代わりに付けて送る。1行目は `process_headers()` の値での応答、2行目はそのまま配られたファイルの
/// 数、残りは、語を付けた値での応答の種類である。
const TRIES_SHARED_FILES: &str = r#"#[Test]
function adds(): void {
    $given = \Ptest\process_headers();
    $answer = \Client\call('/public/index.php', $given);
    $value = explode(',', $given['X-Ptest']);
    if (count($value) > 1) {
        $share = dirname(__DIR__) . '/.ptest/share';
        $served = 0;
        $words = [];
        foreach (new \RecursiveIteratorIterator(new \RecursiveDirectoryIterator($share, \FilesystemIterator::SKIP_DOTS)) as $file) {
            $body = \Client\call('/.ptest/share' . substr((string) $file, strlen($share)), []);
            $served += $body !== '' && $body === file_get_contents((string) $file) ? 1 : 0;
            $words = [...$words, ...preg_split('/[^\x21-\x7e]+/', $body, -1, PREG_SPLIT_NO_EMPTY)];
        }
        $answers = [];
        foreach ($words as $word) {
            $answers[\Client\call('/public/index.php', ['X-Ptest' => "a-1-{$word},{$value[1]},{$value[2]}"])] = true;
        }
        $lines = [$answer, $served, ...array_keys($answers)];
        file_put_contents(getenv('MARKS') . '/answers', implode("\n", $lines));
    }
    assert_eq(3, \plus(2));
}
"#;

#[test]
fn no_file_served_from_the_share_lets_a_client_make_a_mutant_active_or_change_the_time_limit() {
    let project = replaying_project().tests("replays", TRIES_SHARED_FILES);
    let server = Server::serving_root(
        project.root(),
        &Options {
            name: "web",
            workers: Some(2),
            extension: true,
            settings: &["max_execution_time=77"],
        },
    );
    fs::write(project.root().join("server-url"), &server.url).expect("書ける");

    let run = project.mutate(&["src/plus.php", "--workers", "1"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let answers = fs::read_to_string(project.marks().join("answers")).expect("子が書いた");
    let lines: Vec<&str> = answers.lines().collect();
    assert!(
        lines[0].starts_with("1:") && lines[0] != "1:77",
        "{answers}"
    );
    assert_ne!(lines[1], "0", "{answers}");
    assert_eq!(lines[2..], ["3:77"], "{answers}");
}

/// 子の中で、この実行の合言葉の無い値と、違う合言葉の値を付けて送り、残った書き出しの数を `left` に書くテスト。
const SENDS_VALUES_OF_OTHERS: &str = r#"#[Test]
function adds(): void {
    if (getmypid() !== TEST_PARENT_PID) {
        $wrong = str_repeat('0', 32);
        foreach (['other-1', 'other-2,1,5', "other-3-{$wrong}", "other-4-{$wrong},1,5", "other-5,0,0,{$wrong}"] as $value) {
            \Client\call('/', ['X-Ptest' => $value]);
        }
        // 同じプロセスがこのリクエストに答えるのは、前のリクエストの書き出しが終わった後である
        \Client\call('/', \Ptest\process_headers());
        file_put_contents(getenv('MARKS') . '/left', count(glob(getcwd() . '/.ptest/share/web/other-*')) . "\n", FILE_APPEND);
    }
    assert_eq(3, \plus(2));
}
"#;

pub fn sending_values_of_others() -> Project {
    replaying_project().tests("replays", SENDS_VALUES_OF_OTHERS)
}

/// プロセス1つのサーバーに、[`sending_values_of_others`] のテストが送る。
pub fn values_without_the_token_of_the_run_leave_no_record(project: &Project) {
    let run = project.mutate(&["src/plus.php", "--workers", "1"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["killed"], 1, "{}", run.stdout);
    // mutant を有効にした子と、その失敗を確かめる mutant なしの子が、1行ずつ書く
    let left = fs::read_to_string(project.marks().join("left")).expect("子が書いた");
    assert_eq!(left, "0\n0\n");
}

#[test]
fn a_request_without_the_token_of_the_run_leaves_no_record() {
    let project = sending_values_of_others();
    let _server = start_server(&project, None);

    values_without_the_token_of_the_run_leave_no_record(&project);
}

/// `dir` の下の全てのファイルの中身を、パスの順につなげたもの。
fn read_tree(dir: &Path) -> Vec<u8> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    files
        .iter()
        .flat_map(|path| fs::read(path).unwrap_or_default())
        .collect()
}

/// [`answering_first`] の `after()` の本体。1で呼ぶので何もしないが、`>` を反対にする mutant では止まらなくなる。
pub const LOOPING_WHEN_MUTATED: &str = "    while ($more > 5) {\n        $more = 1;\n    }\n";

/// 応答を先に返し、その後に、本体が `after` の関数 `after()` を実行するサーバー。`before()` の mutant はテストが
/// 見つけ、`loose()` の mutant は見つからない。
pub fn answering_first(config: &str, after: &str) -> Project {
    process_project(config)
        .file("client.php", CLIENT)
        .file(
            "src/late.php",
            &format!("<?php\nnamespace App;\n\nfunction before(int $a): int\n{{\n    return $a + 1;\n}}\n\nfunction loose(int $a): int\n{{\n    return $a * 2;\n}}\n\nfunction after(int $more): void\n{{\n{after}}}\n"),
        )
        .file(
            "public/index.php",
            "<?php\nrequire __DIR__ . '/../src/late.php';\n$body = \\App\\before(2) . (\\App\\loose(2) > 0 ? ' positive' : '');\nheader('Content-Length: ' . strlen($body));\necho $body;\nif (function_exists('fastcgi_finish_request')) {\n    fastcgi_finish_request();\n} else {\n    while (ob_get_level() > 0) {\n        ob_end_flush();\n    }\n    flush();\n}\n\\App\\after(1);\n",
        )
        .tests(
            "late",
            "require_once __DIR__ . '/../client.php';\n#[Test]\nfunction answers(): void { assert_eq('3 positive', \\Client\\call('/', \\Ptest\\process_headers())); }\n",
        )
}

/// mutant の、行、状態、`killed_kind`(行の順)。
pub fn verdicts(run: &Run) -> Vec<(u64, String, String)> {
    let mut found: Vec<(u64, String, String)> = run
        .mutants()
        .into_iter()
        .map(|m| {
            (
                m["line"].as_u64().unwrap_or_default(),
                m["status"].as_str().unwrap_or_default().to_owned(),
                m["killed_kind"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    found.sort();
    found
}

#[test]
fn work_after_the_response_does_not_change_the_verdicts_within_record_wait() {
    let project = answering_first("record_wait = 3\n", "    sleep(2);\n");
    let _server = start_server(&project, Some(2));

    let run = project.mutate(&["src/late.php", "--workers", "1", "--verbose"]);

    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        verdicts(&run),
        [
            (6, "killed".to_owned(), "assertion".to_owned()),
            (11, "survived".to_owned(), String::new()),
        ],
        "{}",
        run.stdout
    );
}

#[test]
fn a_mutant_whose_work_after_the_response_is_cut_by_the_time_limit_survives() {
    let project = answering_first("record_wait = 10\n", LOOPING_WHEN_MUTATED);
    let _server = start_server(&project, Some(3));

    let run = project.mutate(&["src/late.php", "--workers", "1", "--verbose"]);

    let cut = verdicts(&run)
        .into_iter()
        .filter(|(line, _, _)| *line == 16)
        .collect::<Vec<_>>();
    assert!(!cut.is_empty(), "{}", run.stdout);
    assert!(
        cut.iter().all(|(_, status, _)| status == "survived"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_trial_of_a_mutant_after_one_that_waited_for_a_record_is_still_cut_at_the_time_limit() {
    // mutant を有効にした子でだけ、1番目の試行が記録を待ち、2番目の試行が上限時間を超える
    let project = process_project("timeout = 1\nrecord_wait = 30\n")
        .file("src/plus.php", "<?php\nfunction plus(int $a): int\n{\n    return $a + 1;\n}\n")
        .tests(
            "trials",
            "require_once __DIR__ . '/../src/plus.php';\nfunction returns_later(int $ms): void {\n    $command = [PHP_BINARY, ...\\Ptest\\php_args(), '-r', 'usleep(' . $ms * 1000 . ');'];\n    exec(implode(' ', array_map('escapeshellarg', $command)) . ' > /dev/null 2>&1 &');\n}\n#[Test]\n#[\\Ptest\\Runs(2)]\nfunction adds(\\Ptest\\Draw $d): void {\n    $d->int();\n    if (\\plus(2) !== 3) {\n        $waited = getenv('MARKS') . '/waited-' . getmypid();\n        if (is_file($waited)) {\n            sleep(3);\n        } else {\n            touch($waited);\n            returns_later(300);\n        }\n    }\n    assert_true(true);\n}\n",
        );

    let run = project.mutate(&["src/plus.php", "--workers", "1", "--verbose"]);

    assert_eq!(
        verdicts(&run),
        [(4, "killed".to_owned(), "timeout".to_owned())],
        "{}",
        run.stdout
    );
}
