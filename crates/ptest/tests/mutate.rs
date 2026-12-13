//! `ptest mutate`: 実行前のエラー、対象の mutant の絞り込み、fork での実行と判定、出力。

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Isolated, Skip, Test};\nuse function Ptest\\{assert_eq, assert_false, assert_true, fail};\n";

const RUN_LIMIT: Duration = Duration::from_secs(120);

struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
    /// プロジェクトの外の、目印のファイルと ptest の出力の置き場。
    logs: tempfile::TempDir,
}

struct Run {
    lines: Vec<Value>,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let root = dir.path().to_path_buf();
        fs::create_dir_all(root.join("tests")).expect("tests を作れる");
        fs::create_dir(root.join("src")).expect("src を作れる");
        Project {
            _dir: dir,
            root,
            logs: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        }
        .file("ptest.toml", "")
    }

    fn root(&self) -> &Path {
        &self.root
    }

    /// プロジェクトの外の目印のファイルの置き場。
    fn marks(&self) -> &Path {
        self.logs.path()
    }

    fn file(self, relative: &str, text: &str) -> Self {
        let text = if relative == "ptest.toml" && !text.contains("php = ") {
            format!("php = \"{}\"\n{text}", fixture("php-with-ptest").display())
        } else {
            text.to_owned()
        };
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
        self
    }

    fn tests(self, name: &str, body: &str) -> Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(&format!("tests/{name}.php"), &format!("{header}{body}"))
    }

    fn mutate(&self, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.args(["mutate", "--format", "jsonl"]).args(args);
        self.execute(command)
    }

    fn command(&self, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.args(args);
        self.execute(command)
    }

    fn execute(&self, mut command: Command) -> Run {
        let stdout = self.logs.path().join("stdout");
        let stderr = self.logs.path().join("stderr");
        let mut child = command
            .env("PTEST_TEST_EXTENSION", support::extension())
            .env("MARKS", self.marks())
            .current_dir(self.root())
            .stdin(Stdio::null())
            .stdout(fs::File::create(&stdout).expect("ファイルを作れる"))
            .stderr(fs::File::create(&stderr).expect("ファイルを作れる"))
            .spawn()
            .expect("ptest を起動できる");
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().expect("終了の状態を読める") {
                break status;
            }
            if started.elapsed() > RUN_LIMIT {
                let _ignored = child.kill();
                let _ignored = child.wait();
                panic!("ptest が {RUN_LIMIT:?} で終わらない");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let stdout = fs::read_to_string(&stdout).expect("標準出力は UTF-8");
        let lines = stdout
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        Run {
            lines,
            code: status.code(),
            stdout,
            stderr: String::from_utf8_lossy(&fs::read(&stderr).expect("読める")).into_owned(),
        }
    }
}

impl Run {
    fn of_type(&self, kind: &str) -> Vec<&Value> {
        self.lines.iter().filter(|l| l["type"] == kind).collect()
    }

    fn summary(&self) -> &Value {
        let summaries = self.of_type("summary");
        assert_eq!(summaries.len(), 1, "{}{}", self.stdout, self.stderr);
        summaries[0]
    }

    /// 実行前のエラーか実行の中止で、終了コード 2 と、`kind` の error の行が出た。
    fn assert_error(&self, kind: &str) {
        assert_eq!(self.code, Some(2), "{}{}", self.stdout, self.stderr);
        let errors = self.of_type("error");
        assert!(
            errors.iter().any(|e| e["kind"] == kind),
            "{kind} の error が無い: {}{}",
            self.stdout,
            self.stderr
        );
    }
}

/// `a + b` を返す関数(mutant が1件)と、それを検証するテスト。
fn adding_project() -> Project {
    Project::new()
        .file(
            "src/math.php",
            "<?php\nfunction add($a, $b) {\n    return $a + $b;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/math.php';\n",
        )
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .tests(
            "Add",
            "#[Test]\nfunction adds(): void { assert_eq(3, \\add(1, 2)); }\n",
        )
}

/// どのテストも通らない関数(mutant が1件)。対象の mutant を0件にしないために置く。
const SPARE: &str = "<?php\nfunction spare($a) {\n    return $a + 1;\n}\n";

/// 準備ファイルが読み込まれるたびに、目印 `bootstrap-<pid>` を作るプロジェクト。
fn marked_project() -> Project {
    Project::new()
        .file("src/spare.php", SPARE)
        .file(
            "tests/bootstrap.php",
            "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\n",
        )
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
}

/// 準備ファイルの、`flag()`(`1 + 1` を返す。mutant が1件で、有効にすると 0 を返す)を読み込み、`in_child()`
/// (準備ファイルを読み込んだ親から fork した子の中か)を定義する部分。
const CHILD_HELPERS: &str = "require __DIR__ . '/../src/flag.php';\n\
     define('TEST_PARENT_PID', getmypid());\n\
     function in_child(): bool { return getmypid() !== TEST_PARENT_PID; }\n";

/// `flag()` を返す関数のソース。
const FLAG: &str = "<?php\nfunction flag() {\n    return 1 + 1;\n}\n";

/// 準備ファイルが読み込まれるたびに目印 `bootstrap-<pid>` を作り、`flag()` と `in_child()` を用意する
/// プロジェクト([`CHILD_HELPERS`])。
fn child_project() -> Project {
    Project::new()
        .file("src/flag.php", FLAG)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\n{CHILD_HELPERS}"
            ),
        )
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
}

/// 親から fork した子の中でだけ、テストの子の pid を目印 `child-<pid>` で残すコード。
const MARK_IN_CHILD: &str =
    "if (\\in_child()) { file_put_contents(getenv('MARKS') . '/child-' . getmypid(), ''); }";

/// 目印のファイルのうち、名前が `prefix` で始まるものの名前。
fn marks_named(project: &Project, prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(project.marks())
        .expect("読める")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(prefix))
        .collect();
    names.sort();
    names
}

/// `ptest run --format jsonl` で失敗したテストの ID。
fn failed_in_run(project: &Project) -> Vec<String> {
    let run = project.command(&["run", "--format", "jsonl"]);
    let mut ids: Vec<String> = run
        .of_type("test")
        .iter()
        .filter(|t| t["status"] == "failed")
        .map(|t| t["id"].as_str().expect("文字列").to_owned())
        .collect();
    ids.sort();
    ids
}

impl Run {
    /// 通過記録を取る実行で失敗したテストの ID(並べたもの)。
    fn failed_tests(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .of_type("test")
            .iter()
            .filter(|t| t["status"] == "failed")
            .map(|t| t["id"].as_str().expect("文字列").to_owned())
            .collect();
        ids.sort();
        ids
    }
}

#[test]
fn a_test_that_reads_what_an_earlier_test_of_its_file_left_passes_in_the_pass_record_run() {
    let project = marked_project().tests(
        "State",
        "final class Box { public static int $value = 0; }\n\
         #[Test]\nfunction a_sets(): void { Box::$value = 5; assert_eq(5, Box::$value); }\n\
         #[Test]\nfunction b_reads(): void { assert_eq(5, Box::$value); }\n",
    );
    assert_eq!(failed_in_run(&project), Vec::<String>::new());
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
    assert_eq!(run.summary()["tests_failed"], 0, "{}", run.stdout);
}

#[test]
fn a_path_that_does_not_exist_or_lies_outside_the_sources_is_a_filter_error() {
    let project = adding_project();
    project.mutate(&["src/nothing.php"]).assert_error("filter");
    project.mutate(&["tests/Add.php"]).assert_error("filter");
}

#[test]
fn an_id_of_no_mutant_is_a_filter_error() {
    adding_project()
        .mutate(&["--id", "src/math.php#add#+>-#0000000000000000#1"])
        .assert_error("filter");
}

#[test]
fn missing_sources_or_sources_that_do_not_parse_are_errors_before_the_run() {
    let project = adding_project();
    fs::remove_dir_all(project.root().join("src")).expect("消せる");
    project.mutate(&[]).assert_error("config");
    let project = adding_project().file("src/broken.php", "<?php\nfunction (\n");
    project.mutate(&[]).assert_error("syntax");
}

#[test]
fn preloaded_extension_needs_only_one_php_query_before_mutation() {
    use std::os::unix::fs::PermissionsExt;
    let project = adding_project()
        .file(
            "ptest.toml",
            "php = \"./php\"\nbootstrap = \"tests/bootstrap.php\"\n",
        )
        .file(
            "php",
            r#"#!/bin/sh
if [ "$1" = "-r" ]; then echo probe >> "$MARKS/queries"; fi
exec php -d "extension=$PTEST_TEST_EXTENSION" "$@"
"#,
        );
    fs::set_permissions(
        project.root().join("php"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let run = project.mutate(&[]);
    assert_eq!(run.summary()["killed"], 1);
    assert_eq!(
        fs::read_to_string(project.marks().join("queries")).unwrap(),
        "probe\n"
    );
}

#[test]
fn a_php_without_the_extension_is_an_extension_error() {
    let project = adding_project().file(
        "ptest.toml",
        "php = \"php\"\nbootstrap = \"tests/bootstrap.php\"\n",
    );
    // `-n` でない php は、利用者の設定で ptest の拡張を読み込んでいない
    project.mutate(&[]).assert_error("extension");
}

#[test]
fn no_mutant_to_run_ends_with_an_empty_summary_without_running_tests() {
    let project = Project::new()
        .file(
            "src/plain.php",
            "<?php\nfunction one() {\n    return 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\n",
        )
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .tests(
            "Plain",
            "#[Test]\nfunction one(): void { assert_eq(1, \\one()); }\n",
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["mutants"], 0);
    let marks = fs::read_dir(project.marks())
        .expect("読める")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("bootstrap-"))
        .count();
    assert_eq!(marks, 0, "準備ファイルが読み込まれた");
}

#[test]
fn filters_by_path_and_id_combine() {
    let project = adding_project().file(
        "src/other.php",
        "<?php\nfunction sub($a, $b) {\n    return $a - $b;\n}\n",
    );
    let source = fs::read(project.root().join("src/math.php")).expect("読める");
    let id = ptest_core::mutation::mutations(
        &source,
        ptest_core::php_version::SyntaxVersion::Php85,
        "src/math.php",
    )
    .expect("解析できる")
    .mutants[0]
        .id
        .clone();
    let both = project.mutate(&["src/math.php", "--id", &id]);
    assert_eq!(both.code, Some(0), "{}{}", both.stdout, both.stderr);
    assert_eq!(both.summary()["mutants"], 1);
    let neither = project.mutate(&["src/other.php", "--id", &id]);
    assert_eq!(
        neither.code,
        Some(0),
        "{}{}",
        neither.stdout,
        neither.stderr
    );
    assert_eq!(neither.summary()["mutants"], 0);
    assert_eq!(project.mutate(&["src/other.php"]).summary()["mutants"], 1);
}

#[test]
fn mutate_does_not_touch_the_saved_coverage() {
    let project = adding_project();
    let run = project.command(&["run", "--coverage", "--format", "jsonl"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let saved = project.root().join(".ptest/coverage");
    let before = snapshot(&saved);
    assert!(!before.is_empty(), "カバレッジが保存されていない");
    let _ = project.mutate(&[]);
    assert_eq!(snapshot(&saved), before);
}

/// ディレクトリの中のファイルの名前と中身。
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((path.clone(), fs::read(&path).expect("読める")));
            }
        }
    }
    out.sort();
    out
}

// ---- ptest の拡張の、fork の関数と mutant の切り替え ----

/// 拡張だけを読み込んだ `php -n` で `args` を実行し、標準出力を返す。
fn php_n(args: &[&str]) -> String {
    let output = Command::new("php")
        .arg("-n")
        .arg("-d")
        .arg(format!("extension={}", support::extension().display()))
        .args(args)
        .output()
        .expect("php を起動できる");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn the_extension_forks_waits_and_ends_a_child_without_pcntl_or_posix() {
    let out = php_n(&[
        "-d",
        "display_errors=0",
        "-r",
        r#"
        echo json_encode([extension_loaded('pcntl'), extension_loaded('posix')]), "\n";
        register_shutdown_function(function () { echo "shutdown ", getmypid() === $GLOBALS['parent'] ? 'parent' : 'child', "\n"; });
        $GLOBALS['parent'] = getmypid();
        $pid = \Ptest\Internal\fork();
        if ($pid === 0) { register_shutdown_function(fn() => \Ptest\Internal\exit_now(5)); throw new Exception('x'); }
        echo json_encode(\Ptest\Internal\wait($pid)), "\n";
        "#,
    ]);
    assert_eq!(
        out,
        "[false,false]\n{\"exited\":5,\"signal\":null}\nshutdown parent\n"
    );
}

/// php の設定ファイルを読む php(`ptest mutate` がワーカーに使うのと同じ形)で、拡張を足して `args` を実行し、
/// 標準出力を返す。
fn php_with_ptest(args: &[&str]) -> String {
    let output = Command::new(fixture("php-with-ptest"))
        .env("PTEST_TEST_EXTENSION", support::extension())
        .args(args)
        .output()
        .expect("php を起動できる");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// `source` を計装の対象 `lib.php` にして、`script` を実行する(`ptest.mutate=1`)。
fn run_switched(source: &str, script: &str) -> String {
    run_switched_with(php_n, source, script)
}

fn run_switched_with(php: fn(&[&str]) -> String, source: &str, script: &str) -> String {
    let dir = tempfile::tempdir().expect("作れる");
    let original = dir.path().join("lib.php");
    fs::write(&original, source).expect("書ける");
    let keys = ptest_core::instrument::KeySpace::new()
        .reserve(ptest_core::instrument::line_count(source.as_bytes()))
        .expect("予約できる");
    let result = ptest_core::instrument::instrument_mutating(
        source.as_bytes(),
        ptest_core::php_version::SyntaxVersion::Php85,
        &keys,
        "lib.php",
        1,
    )
    .expect("計装できる");
    let instrumented = dir.path().join("lib.instrumented.php");
    fs::write(&instrumented, &result.instrumented.source).expect("書ける");
    let fingerprint = |bytes: &[u8]| ptest_core::coverage::Fingerprint::of(bytes);
    let (o, i) = (
        fingerprint(source.as_bytes()),
        fingerprint(&result.instrumented.source),
    );
    let mut map = Vec::new();
    for field in [
        fs::canonicalize(&original)
            .expect("ある")
            .display()
            .to_string(),
        instrumented.display().to_string(),
        o.length.to_string(),
        ptest_core::xxh64::hex(o.hash),
        i.length.to_string(),
        ptest_core::xxh64::hex(i.hash),
    ] {
        map.extend_from_slice(field.as_bytes());
        map.push(0);
    }
    let map_file = dir.path().join("map");
    fs::write(&map_file, map).expect("書ける");
    let script = format!("require '{}';\n{script}", original.display());
    php(&[
        "-d",
        &format!("ptest.map={}", map_file.display()),
        "-d",
        "ptest.records=64",
        "-d",
        "ptest.mutate=1",
        "-r",
        &script,
    ])
}

#[test]
fn an_enabled_mutant_makes_its_operator_work_as_the_replacement() {
    let source = "<?php
function add($a, $b) {
    return $a + $b;
}
function less($a, $b) {
    return $a < $b;
}
function both($a, $b) {
    return $a && $b;
}
";
    // 番号: + が 1、< が 2 と 3(<= と >=)、&& が 4
    let script = r#"
        $show = fn() => json_encode([add(2, 3), less(2, 2), less(3, 2), both(true, false), both(false, true)]);
        $out = [];
        foreach ([0, 1, 2, 3, 4] as $n) { \Ptest\Internal\Coverage::mutant($n); $out[] = $show(); }
        echo implode("\n", $out), "\n";
    "#;
    assert_eq!(
        run_switched(source, script),
        "[5,false,false,false,false]\n\
         [-1,false,false,false,false]\n\
         [5,true,false,false,false]\n\
         [5,true,true,false,false]\n\
         [5,false,false,true,true]\n"
    );
}

#[test]
fn an_error_of_the_replacement_operator_is_reported_where_the_operator_is() {
    let source = "<?php
function times($a, $b) {
    return $a
        * $b;
}
";
    let script = r#"
        \Ptest\Internal\Coverage::mutant(1);
        try { times(1, 0); } catch (\DivisionByZeroError $e) {
            echo basename($e->getFile()), ':', $e->getLine(), ' ', count($e->getTrace()), ' ', $e->getTrace()[0]['function'], "\n";
        }
    "#;
    assert_eq!(run_switched(source, script), "lib.php:4 1 times\n");
}

#[test]
fn an_enabled_mutant_compares_the_value_of_a_variable_that_holds_a_reference() {
    let source = "<?php
function by_reference(&$a) {
    return $a === null;
}
function kept() {
    static $x = 1;
    return $x !== 1;
}
function shared() {
    $y = 2;
    $f = function () use (&$y) { return $y === 2; };
    return $f();
}
";
    // 番号: by_reference の === が 1、kept の !== が 2、shared の === が 3
    let script = r#"
        $out = [];
        foreach ([0, 1, 2, 3] as $n) {
            \Ptest\Internal\Coverage::mutant($n);
            $v = null;
            $out[] = json_encode([by_reference($v), kept(), shared()]);
        }
        echo implode("\n", $out), "\n";
    "#;
    assert_eq!(
        run_switched(source, script),
        "[true,false,true]\n\
         [false,false,true]\n\
         [true,true,true]\n\
         [true,false,false]\n"
    );
}

#[test]
fn a_signal_handler_that_throws_between_an_operand_and_its_operator_leaves_inactive_mutants_as_written()
 {
    let source = "<?php
function caught($a, $b) {
    try {
        $x = $a * late($b);
    } catch (\\RuntimeException $e) {
        $x = 'caught';
    }
    return [$x, $a * $b];
}
function escaping($a, $b) {
    return $a * late($b);
}
";
    // 番号: caught の * が 1 と 2、escaping の * が 3。
    // late() が送ったシグナルのハンドラは、もう一度シグナルを送る。2つめのハンドラは、late() の結果を
    // 包む呼び出しの直後(* の命令の前)に実行され、例外を投げる。
    let script = r#"
        pcntl_async_signals(true);
        $handled = 0;
        pcntl_signal(SIGUSR1, function () use (&$handled) {
            $handled++;
            if ($handled % 2 === 1) { posix_kill(getmypid(), SIGUSR1); return; }
            throw new \RuntimeException('signal');
        });
        function late($b) { posix_kill(getmypid(), SIGUSR1); return $b; }
        $out = [];
        foreach ([0, 2] as $n) {
            \Ptest\Internal\Coverage::mutant($n);
            $row = caught(6, 3);
            try { escaping(6, 3); } catch (\RuntimeException $e) { $row[] = 'escaped'; }
            $row[] = caught(6, 3)[1];
            $out[] = json_encode($row);
        }
        echo implode("\n", $out), " ", $handled, "\n";
    "#;
    assert_eq!(
        run_switched_with(php_with_ptest, source, script),
        "[\"caught\",18,\"escaped\",18]\n[\"caught\",2,\"escaped\",2] 12\n"
    );
}

// ---- fork での実行と、通過記録を取る実行 ----

/// 準備ファイルと `auto_prepend_file` が、shutdown 関数と、終わりまで残るオブジェクトのデストラクタで、
/// 目印 `<名前>-<pid>` を作るプロジェクト。
fn shutdown_project(body: &str) -> Project {
    let prepend = "<?php\n\
        register_shutdown_function(function () { file_put_contents(getenv('MARKS') . '/prepend-shutdown-' . getmypid(), ''); });\n\
        final class PrependKeeper { public function __destruct() { file_put_contents(getenv('MARKS') . '/prepend-destruct-' . getmypid(), ''); } }\n\
        $GLOBALS['prepend_keeper'] = new PrependKeeper();\n";
    let project = child_project().file(
        "src/flags.php",
        "<?php\nfunction dying_flag() {\n    return 2 + 2;\n}\nfunction exiting_flag() {\n    return 3 + 3;\n}\n",
    );
    let prepend_path = project.root().join("prepend.php");
    project
        .file("prepend.php", prepend)
        .file(
            "ptest.toml",
            &format!(
                "php = \"{}\"\nbootstrap = \"tests/bootstrap.php\"\n",
                write_php_with_prepend(&prepend_path).display()
            ),
        )
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\n\
                 file_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\n\
                 {CHILD_HELPERS}\
                 require __DIR__ . '/../src/flags.php';\n\
                 register_shutdown_function(function () {{ file_put_contents(getenv('MARKS') . '/shutdown-' . getmypid(), ''); }});\n\
                 final class Keeper {{ public function __destruct() {{ file_put_contents(getenv('MARKS') . '/destruct-' . getmypid(), ''); }} }}\n\
                 $GLOBALS['keeper'] = new Keeper();\n"
            ),
        )
        .tests("Ends", body)
}

/// `auto_prepend_file` を付けて、拡張を読み込ませる php のスクリプトを書く。
fn write_php_with_prepend(prepend: &Path) -> PathBuf {
    let dir = prepend.parent().expect("親がある");
    let script = dir.join("php-with-prepend");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nexec php -d \"extension=$PTEST_TEST_EXTENSION\" -d \"auto_prepend_file={}\" \"$@\"\n",
            prepend.display()
        ),
    )
    .expect("書ける");
    let mut permissions = fs::metadata(&script).expect("ある").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    fs::set_permissions(&script, permissions).expect("変えられる");
    script
}

/// テストを実行したプロセス(通過記録を取る実行の親か、親から fork した子)の pid を、目印 `child-<pid>` で
/// 残すコード。
const MARK_CHILD: &str = "file_put_contents(getenv('MARKS') . '/child-' . getmypid(), '');";

#[test]
fn shutdown_functions_and_destructors_of_the_parent_never_run_in_a_child_however_it_ends() {
    // dies と exits は、それぞれの mutant を有効にした子の中でだけ、fatal error と exit() を起こす。passes は、
    // どちらの mutant のテストでもあり、子の中で shutdown 関数を登録する
    let project = shutdown_project(&format!(
        "#[Test]\nfunction passes(): void {{ {MARK_IN_CHILD} \\dying_flag(); \\exiting_flag(); if (\\in_child()) {{ register_shutdown_function(function () {{ file_put_contents(getenv('MARKS') . '/test-shutdown-' . getmypid(), ''); }}); }} assert_true(true); }}\n\
         #[Test]\nfunction dies(): void {{ {MARK_IN_CHILD} if (\\dying_flag() !== 4) {{ ini_set('memory_limit', '4M'); $kept = str_repeat('x', 16 * 1024 * 1024); }} assert_true(true); }}\n\
         #[Test]\nfunction exits(): void {{ {MARK_IN_CHILD} if (\\exiting_flag() !== 6) {{ exit(3); }} assert_true(true); }}\n"
    ));
    let run = project.mutate(&["src/flags.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.failed_tests().is_empty(), "{}", run.stdout);
    let crashed = run
        .mutants()
        .into_iter()
        .filter(|m| m["killed_kind"] == "crash")
        .count();
    assert_eq!(crashed, 2, "{}", run.stdout);
    let children: Vec<String> = marks_named(&project, "child-")
        .iter()
        .map(|name| name.trim_start_matches("child-").to_owned())
        .collect();
    assert!(!children.is_empty(), "{children:?}");
    for prefix in [
        "shutdown-",
        "destruct-",
        "prepend-shutdown-",
        "prepend-destruct-",
        "test-shutdown-",
    ] {
        for name in marks_named(&project, prefix) {
            let pid = name.trim_start_matches(prefix);
            assert!(
                !children.iter().any(|child| child == pid),
                "{name} が子で作られた"
            );
        }
    }
    // 親は終わるときに、自分の shutdown 関数を実行する
    assert!(!marks_named(&project, "shutdown-").is_empty());
}

#[test]
fn a_class_the_parent_did_not_use_is_loaded_in_the_child_when_used() {
    // 親はクラス Later を使わず、子の中でだけ使う
    let project = child_project()
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\n{CHILD_HELPERS}spl_autoload_register(function ($class) {{ if ($class === 'Later') {{ require __DIR__ . '/Later.inc'; }} }});\n"
            ),
        )
        .file("tests/Later.inc", "<?php\nfinal class Later { public const V = 7; }\n")
        .tests(
            "Lazy",
            "#[Test]\nfunction loads_on_use(): void {\n\
             \\flag();\n\
             if (\\in_child()) {\n\
                 assert_false(class_exists('Later', false));\n\
                 assert_eq(7, \\Later::V);\n\
                 file_put_contents(getenv('MARKS') . '/loaded-in-child', '');\n\
             }\n\
             assert_true(true);\n}\n",
        );
    let run = project.mutate(&[]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        marks_named(&project, "loaded-"),
        vec!["loaded-in-child".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn cleanup_runs_in_the_child_before_the_result_and_its_failure_is_reported() {
    // 片付けは、mutant を有効にした子の中でだけ失敗する
    let project = child_project().tests(
        "Clean",
        "#[Test]\nfunction cleans(): void { \\Ptest\\cleanup(function () { if (\\flag() !== 2) { throw new \\RuntimeException('cleanup broke'); } }); assert_true(true); }\n",
    );
    let run = project.mutate(&["--verbose"]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "killed", "{}", run.stdout);
    assert_eq!(mutants[0]["killed_kind"], "cleanup", "{}", run.stdout);
}

#[test]
fn an_isolated_test_runs_in_a_child_without_starting_a_new_process() {
    // 2つの #[Isolated] のテスト関数は、どちらも2件の mutant に届く(結果は検証しないので survived)
    let project = source_project("twice", TWICE).tests(
        "Iso",
        "#[Test]\n#[Isolated]\nfunction one(): void { \\thrice(1); assert_true(true); }\n\
         #[Test]\n#[Isolated]\nfunction two(): void { \\thrice(2); assert_true(true); }\n\
         #[Test]\nfunction three(): void { assert_true(true); }\n",
    );
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert!(
        run.of_type("test").is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["survived"], 2, "{}", run.stdout);
    // テストを実行した親 1 つと、#[Isolated] のテストのあるファイルの、テストを実行していない親 1 つ
    let loads = marks_named(&project, "bootstrap-").len();
    assert!(loads <= 2, "{loads}");
}

#[test]
fn a_test_and_an_isolated_test_of_one_file_both_pass_in_the_pass_record_run() {
    let project = source_project("twice", TWICE).tests(
        "Iso",
        "final class Box { public static int $value = 0; }\n\
         #[Test]\nfunction a_sets(): void { Box::$value = 5; assert_eq(4, \\twice(2)); }\n\
         #[Test]\n#[Isolated]\nfunction b_initial(): void { assert_eq(0, Box::$value); }\n",
    );
    let run = project.mutate(&["src/twice.php"]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["tests_failed"], 0, "{}", run.stdout);
}

#[test]
fn ptest_worker_of_an_isolated_child_is_that_of_the_parent_its_file_was_dealt_to() {
    let test = |name: &str| {
        format!(
            "#[Test]\nfunction a_plain(): void {{ file_put_contents(getenv('MARKS') . '/plain-{name}-' . getenv('PTEST_WORKER'), ''); assert_true(true); }}\n\
             #[Test]\n#[Isolated]\nfunction b_isolated(): void {{ file_put_contents(getenv('MARKS') . '/isolated-{name}-' . getenv('PTEST_WORKER'), ''); assert_true(true); }}\n"
        )
    };
    let project = marked_project()
        .tests("A", &test("A"))
        .tests("B", &test("B"));
    let run = project.mutate(&["--workers", "2"]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    for name in ["A", "B"] {
        let worker = |kind: &str| {
            marks_named(&project, &format!("{kind}-{name}-"))
                .iter()
                .map(|m| m.rsplit('-').next().expect("番号").to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(worker("plain").len(), 1);
        assert_eq!(worker("plain"), worker("isolated"), "{name}");
    }
}

#[test]
fn cases_from_is_called_once_per_test_function_in_the_parent_and_once_per_case_in_children() {
    // 3つの組は、どれも mutant の演算子を実行する(結果は検証しないので、mutant は survived)
    let project = child_project().tests(
        "Rows",
        "function rows(): array { file_put_contents(getenv('MARKS') . '/rows-' . getmypid() . '-' . uniqid(), ''); return ['a' => [1], 'b' => [2], 'c' => [3]]; }\n\
         #[Test]\n#[CasesFrom('rows')]\nfunction positive(int $n): void { \\flag(); assert_true($n > 0); }\n",
    );
    let run = project.mutate(&["--workers", "1"]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["survived"], 1, "{}", run.stdout);
    let parents: Vec<String> = marks_named(&project, "bootstrap-")
        .iter()
        .map(|name| name.trim_start_matches("bootstrap-").to_owned())
        .collect();
    let calls = marks_named(&project, "rows-");
    let (in_parents, in_children): (Vec<&String>, Vec<&String>) = calls.iter().partition(|call| {
        let pid = call.split('-').nth(1).expect("pid");
        parents.iter().any(|p| p == pid)
    });
    assert_eq!(in_parents.len(), 1, "{calls:?} / {parents:?}");
    assert_eq!(in_children.len(), 3, "{calls:?} / {parents:?}");
}

#[test]
fn ptest_worker_of_a_child_is_its_parents_and_differs_between_tests_running_at_once() {
    // 目印と待ち合わせは、mutant を有効にした子の中でだけ行う(mutant は survived)
    let project = child_project()
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/parent-' . getenv('PTEST_WORKER') . '-' . getmypid(), '');\n\
                 {CHILD_HELPERS}\
                 function parent_pid(): int {{ $stat = (string) file_get_contents('/proc/self/stat'); return (int) explode(' ', substr($stat, strrpos($stat, ')') + 2))[1]; }}\n\
                 function mark_worker(): void {{ file_put_contents(getenv('MARKS') . '/worker-' . getenv('PTEST_WORKER') . '-' . parent_pid(), ''); }}\n\
                 function meet(string $me, string $other): void {{\n\
                     if (\\flag() === 2) {{ return; }}\n\
                     \\mark_worker();\n\
                     file_put_contents(getenv('MARKS') . '/running-' . $me . '-' . getenv('PTEST_WORKER'), '');\n\
                     $until = microtime(true) + 10;\n\
                     while (glob(getenv('MARKS') . '/running-' . $other . '-*') === []) {{\n\
                         if (microtime(true) > $until) {{ \\Ptest\\fail(\"{{$other}} が同時に実行されなかった\"); }}\n\
                         usleep(1000);\n\
                     }}\n\
                 }}\n"
            ),
        )
        .tests(
            "A",
            "#[Test]\nfunction a(): void { \\meet('a', 'b'); assert_true(true); }\n",
        )
        .tests(
            "B",
            "#[Test]\nfunction b(): void { \\meet('b', 'a'); assert_true(true); }\n",
        );
    let run = project.mutate(&["--workers", "2"]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["survived"], 1, "{}{}", run.stdout, run.stderr);
    // 2件は互いを待つので、同時に実行中だった
    let running = marks_named(&project, "running-");
    assert_eq!(running.len(), 2, "{running:?}");
    let worker_of = |name: &str| name.rsplit('-').next().map(str::to_owned);
    assert_ne!(
        worker_of(&running[0]),
        worker_of(&running[1]),
        "{running:?}"
    );
    let parents: Vec<String> = marks_named(&project, "parent-")
        .iter()
        .map(|name| name.trim_start_matches("parent-").to_owned())
        .collect();
    for child in marks_named(&project, "worker-") {
        let rest = child.trim_start_matches("worker-");
        assert!(
            parents.iter().any(|parent| parent == rest),
            "子 {child} の PTEST_WORKER が親({parents:?})と違う"
        );
    }
}

#[test]
fn test_files_are_dealt_to_the_parents_in_path_order_one_by_one_in_turn() {
    let test = |name: &str, wait: &str| {
        format!(
            "#[Test]\nfunction runs(): void {{ {wait} file_put_contents(getenv('MARKS') . '/ran-{name}-' . getmypid() . '-' . getenv('PTEST_WORKER'), ''); assert_true(true); }}\n"
        )
    };
    // A が遅いので、手の空いた親が次のファイルを取る配り方なら、C は B の親に配られる
    let project = marked_project()
        .tests("A", &test("A", "usleep(500000);"))
        .tests("B", &test("B", ""))
        .tests("C", &test("C", ""));
    let run = project.mutate(&["--workers", "2"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let parent_of = |name: &str| -> String {
        let marks = marks_named(&project, &format!("ran-{name}-"));
        assert_eq!(marks.len(), 1, "{marks:?}");
        marks[0]
            .trim_start_matches(&format!("ran-{name}-"))
            .to_owned()
    };
    assert_eq!(parent_of("A"), parent_of("C"));
    assert_ne!(parent_of("A"), parent_of("B"));
}

#[test]
fn a_php_without_pcntl_and_posix_that_loads_only_the_extension_runs_mutate() {
    let script = {
        let dir = tempfile::tempdir().expect("作れる");
        let path = dir.path().join("php-n");
        fs::write(
            &path,
            "#!/bin/sh\nexec php -n -d \"extension=$PTEST_TEST_EXTENSION\" \"$@\"\n",
        )
        .expect("書ける");
        let mut permissions = fs::metadata(&path).expect("ある").permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        fs::set_permissions(&path, permissions).expect("変えられる");
        (dir, path)
    };
    let project = adding_project().file(
        "ptest.toml",
        &format!(
            "php = \"{}\"\nbootstrap = \"tests/bootstrap.php\"\n",
            script.1.display()
        ),
    );
    let run = project.mutate(&["--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.of_type("mutant");
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "killed");
}

#[test]
fn tests_of_a_file_that_fails_to_load_and_a_test_whose_cases_from_throws_fail() {
    let project = marked_project()
        .tests(
            "Broken",
            "throw new \\RuntimeException('cannot load');\n#[Test]\nfunction never(): void { assert_true(true); }\n",
        )
        .tests(
            "Data",
            "function rows(): array { throw new \\RuntimeException('no rows'); }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction uses(int $n): void { assert_true(true); }\n",
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Broken\\never".to_owned(), "T\\Data\\uses".to_owned()]
    );
    let kinds: Vec<&Value> = run
        .of_type("test")
        .iter()
        .map(|t| &t["failures"][0]["kind"])
        .collect();
    assert!(kinds.contains(&&Value::from("load")), "{}", run.stdout);
    assert!(kinds.contains(&&Value::from("data")), "{}", run.stdout);
}

#[test]
fn a_skipped_test_is_not_run_nor_reported() {
    let project = marked_project().tests(
        "Skips",
        &format!(
            "#[Test]\n#[Skip('later')]\nfunction skipped(): void {{ {MARK_CHILD} fail('ran'); }}\n#[Test]\nfunction runs(): void {{ assert_true(true); }}\n"
        ),
    );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(marks_named(&project, "child-").is_empty());
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
}

#[test]
fn filtering_mutants_by_path_or_id_still_runs_every_test_in_the_pass_record_run() {
    let project = adding_project().tests(
        "Other",
        &format!("#[Test]\nfunction elsewhere(): void {{ {MARK_CHILD} assert_true(true); }}\n"),
    );
    let run = project.mutate(&["src/math.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(marks_named(&project, "child-").len(), 1);
}

#[test]
fn tests_that_fail_in_the_pass_record_run_are_the_tests_that_fail_in_run_when_no_test_depends_on_another_file()
 {
    let project = marked_project()
        .file(
            "src/calc.php",
            "<?php\nfunction half($n) {\n    return intdiv(\n        $n,\n        2\n    ) + 0;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/calc.php';\n",
        )
        .tests(
            "Kinds",
            "final class Box { public static int $value = 0; }\n\
             #[Test]\nfunction asserts(): void { assert_eq(3, \\half(4)); }\n\
             #[Test]\nfunction throws(): void { throw new \\LogicException('x'); }\n\
             #[Test]\nfunction warns(): void { $a = []; $a['missing']; assert_true(true); }\n\
             #[Test]\nfunction nothing(): void { }\n\
             #[Test]\nfunction passes(): void { assert_eq(2, \\half(4)); }\n\
             #[Test]\nfunction sets(): void { Box::$value = 5; assert_eq(5, Box::$value); }\n\
             #[Test]\nfunction reads_what_sets_left(): void { assert_eq(5, Box::$value); }\n",
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), failed_in_run(&project));
    assert_eq!(run.failed_tests().len(), 4);
}

#[test]
fn a_failure_after_a_multi_line_expression_is_reported_at_the_same_line_as_in_run() {
    let project = marked_project()
        .file(
            "src/multi.php",
            "<?php\nfunction multi($a, $b) {\n    $x = $a\n        +\n        $b\n        * 2;\n    throw new \\RuntimeException((string) $x);\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/multi.php';\n",
        )
        .tests(
            "Multi",
            "#[Test]\nfunction fails(): void { \\multi(1, 2); }\n",
        );
    let in_run = project.command(&["run", "--format", "jsonl"]);
    let run = project.mutate(&[]);
    let place = |lines: Vec<&Value>| lines[0]["failures"][0]["trace"][0].clone();
    assert_eq!(
        place(run.of_type("test")),
        place(in_run.of_type("test")),
        "{}",
        run.stdout
    );
    assert_eq!(place(run.of_type("test"))["line"], 7);
}

#[test]
fn short_circuit_operands_are_evaluated_in_the_same_order_and_number_as_in_run() {
    let project = marked_project()
        .file(
            "src/logic.php",
            "<?php\nfunction both($a, $b) {\n    return $a() && $b();\n}\nfunction either($a, $b) {\n    return $a() || $b();\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/logic.php';\n",
        )
        .tests(
            "Logic",
            "#[Test]\nfunction calls_in_order(): void {\n\
             $log = [];\n\
             $t = function () use (&$log) { $log[] = 't'; return true; };\n\
             $f = function () use (&$log) { $log[] = 'f'; return false; };\n\
             \\both($f, $t); \\both($t, $f); \\either($t, $f); \\either($f, $t);\n\
             assert_eq(['f', 't', 'f', 't', 'f', 't'], $log);\n}\n",
        );
    let run = project.mutate(&[]);
    assert!(
        run.of_type("test").is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_mutant_of_a_function_only_the_bootstrap_calls_is_load_only_and_keeps_the_exit_code() {
    let project = marked_project()
        .file(
            "src/setup.php",
            "<?php\nfunction configure($n) {\n    return $n * 2;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/setup.php';\n$GLOBALS['configured'] = configure(2);\n",
        )
        .tests("Any", "#[Test]\nfunction any(): void { assert_true(true); }\n");
    let run = project.mutate(&["src/setup.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.of_type("mutant");
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "load_only");
    assert_eq!(run.summary()["load_only"], 1);
}

#[test]
fn lines_run_while_loading_count_for_load_only_even_when_the_test_file_fails_to_load() {
    // 準備ファイルが呼ぶ関数と、読み込みに失敗するテストファイルが失敗の前に呼ぶ関数。後者は、別のテスト
    // ファイルが読み込めても、その読み込みの間には通らない
    let project = marked_project()
        .file(
            "src/setup.php",
            "<?php\nfunction configure($n) {\n    return $n * 2;\n}\nfunction prepare($n) {\n    return $n + 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/setup.php';\n$GLOBALS['configured'] = configure(2);\n",
        )
        .tests(
            "A",
            "\\prepare(1);\nthrow new \\RuntimeException('broken');\n#[Test]\nfunction a(): void { assert_true(true); }\n",
        );
    let run = project.mutate(&["src/setup.php", "--workers", "1"]);
    for function in ["configure", "prepare"] {
        assert_eq!(
            run.mutant_of(function)["status"],
            "load_only",
            "{}{}",
            run.stdout,
            run.stderr
        );
    }
    let run = project
        .tests("B", "#[Test]\nfunction b(): void { assert_true(true); }\n")
        .mutate(&["src/setup.php", "--workers", "1"]);
    assert_eq!(
        run.mutant_of("prepare")["status"],
        "load_only",
        "{}{}",
        run.stdout,
        run.stderr
    );
}

/// テストファイル A が、読み込みの間に `prepare()` を呼んでから `ending` で終わり、B は読み込める
/// プロジェクトで、`prepare()` の mutant が `load_only` になり、A のテストが読み込みの失敗として出て、
/// 終了コードが 1 になることを確かめる。`config` は ptest.toml に足す行。
fn assert_load_only_after_the_load_ends_with(ending: &str, config: &str) {
    let project = marked_project()
        .file(
            "ptest.toml",
            &format!("bootstrap = \"tests/bootstrap.php\"\n{config}"),
        )
        .file(
            "src/setup.php",
            "<?php\nfunction configure($n) {\n    return $n * 2;\n}\nfunction prepare($n) {\n    return $n + 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/setup.php';\n$GLOBALS['configured'] = configure(2);\n",
        )
        .file("lib/again.php", "<?php\nfunction prepare($n) {\n    return $n;\n}\n")
        .tests(
            "A",
            &format!("\\prepare(1);\n{ending}\n#[Test]\nfunction a(): void {{ assert_true(true); }}\n"),
        )
        .tests("B", "#[Test]\nfunction b(): void { assert_true(true); }\n");
    let run = project.mutate(&["src/setup.php", "--workers", "1"]);
    assert_eq!(
        run.mutant_of("prepare")["status"],
        "load_only",
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\A\\a".to_owned()]);
    assert_eq!(run.of_type("test")[0]["failures"][0]["kind"], "load");
}

#[test]
fn a_lost_record_after_a_worker_exit_does_not_count_as_no_tests() {
    let project = child_project().tests(
        "A",
        "\\flag(); unlink(ini_get('ptest.hits_file')); exit(3);\n#[Test] function a(): void { assert_true(true); }\n",
    );
    project.mutate(&["--workers", "1"]).assert_error("internal");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_the_load_ends_with_exit() {
    assert_load_only_after_the_load_ends_with("exit(3);", "");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_the_load_exhausts_the_memory_limit() {
    assert_load_only_after_the_load_ends_with("str_repeat('x', 4 * 1024 * 1024 * 1024);", "");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_the_load_redeclares_a_function() {
    assert_load_only_after_the_load_ends_with("require __DIR__ . '/../lib/again.php';", "");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_the_load_exceeds_the_timeout() {
    assert_load_only_after_the_load_ends_with(BUSY, "timeout = 1\n");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_the_worker_crashes_while_loading() {
    // php の終了処理を通らずに終わる(SIGSEGV と同じく、shutdown 関数もデストラクタも動かない)。ptest の拡張の
    // _exit() で終わらせるのは、コアダンプを作らず、ptest mutate が頼らない posix 拡張を使わないため
    assert_load_only_after_the_load_ends_with("\\Ptest\\Internal\\exit_now(1);", "");
}

#[test]
fn lines_run_while_loading_count_for_load_only_when_only_the_load_for_isolated_tests_ends() {
    // テストファイルは、読み込みの間にロックを取る。`#[Isolated]` のテストのために別のプロセスがこのファイルを
    // 読み込むときは、先に読み込んだワーカーがロックを持っているので取れず、`prepare()` を呼んで終わる
    let project = marked_project()
        .file(
            "src/setup.php",
            "<?php\nfunction prepare($n) {\n    return $n + 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/setup.php';\n",
        )
        .tests(
            "B",
            "$GLOBALS['lock'] = fopen(getenv('MARKS') . '/lock', 'c');\nif (!flock($GLOBALS['lock'], LOCK_EX | LOCK_NB)) {\n    \\prepare(1);\n    exit(3);\n}\n#[Test]\nfunction b(): void { assert_true(true); }\n#[Test]\n#[Isolated]\nfunction alone(): void { assert_true(true); }\n",
        );
    let run = project.mutate(&["src/setup.php", "--workers", "1"]);
    assert_eq!(
        run.mutant_of("prepare")["status"],
        "load_only",
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\B\\alone".to_owned()]);
}

#[test]
fn a_test_that_backs_up_every_static_property_passes_as_in_ptest_run() {
    // 静的プロパティを退避して戻すテストやライブラリと同じく、宣言された全てのクラスの静的プロパティを
    // 写し取り、`sources` のコードを通ってから手放す
    let project = marked_project()
        .file(
            "src/setup.php",
            "<?php\nfunction prepare($n) {\n    return $n + 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/setup.php';\n",
        )
        .tests(
            "A",
            "#[Test]\nfunction a(): void {\n    $backup = [];\n    foreach (get_declared_classes() as $class) {\n        $backup[$class] = (new \\ReflectionClass($class))->getStaticProperties();\n    }\n    assert_eq(2, \\prepare(1));\n    unset($backup);\n    assert_eq(3, \\prepare(2));\n}\n",
        );
    let run = project.command(&["run", "--format", "jsonl"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let run = project.mutate(&["src/setup.php", "--workers", "1"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["killed"], 1, "{}", run.stdout);
}

#[test]
fn a_mutant_whose_line_only_failed_tests_pass_is_excluded_tests_even_if_also_run_while_loading() {
    let project = marked_project()
        .file(
            "src/twice.php",
            "<?php\nfunction twice($n) {\n    return $n * 2;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/twice.php';\n$GLOBALS['t'] = twice(1);\n",
        )
        .tests(
            "Fails",
            "#[Test]\nfunction fails(): void { assert_eq(5, \\twice(2)); }\n",
        );
    let run = project.mutate(&["src/twice.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let mutants = run.of_type("mutant");
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "excluded_tests");
    assert_eq!(mutants[0]["tests"][0], "T\\Fails\\fails");
}

#[test]
fn mutants_on_lines_no_test_passes_are_no_tests_and_keep_the_exit_code_zero() {
    let project = marked_project().tests(
        "Any",
        "#[Test]\nfunction any(): void { assert_true(true); }\n",
    );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.of_type("mutant");
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "no_tests");
    assert_eq!(run.summary()["no_tests"], 1);
}

#[test]
fn a_line_run_only_by_a_forked_child_of_a_test_is_not_recorded_for_the_test() {
    // テストが自分で fork した子の中で通った行は、そのテストの通過の記録に入らない。子が記録を親と共有すると、
    // `helper()` の mutant はこのテストに割り当てられ、テストが何も確かめないので survived になる
    let project = source_project(
        "helper",
        "<?php\nfunction helper($n) {\n    return $n + 1;\n}\n",
    )
    .tests(
        "Forks",
        "#[Test]\nfunction forks(): void {\n    $pid = \\Ptest\\Internal\\fork();\n    if ($pid === 0) {\n        \\helper(1);\n        \\Ptest\\Internal\\exit_now(0);\n    }\n    \\Ptest\\Internal\\wait($pid);\n    assert_true(true);\n}\n",
    );
    let run = project.mutate(&["src/helper.php", "--workers", "1"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "no_tests", "{}", run.stdout);
}

#[test]
fn a_test_that_does_not_end_times_out_and_the_next_test_runs_in_a_new_parent() {
    let mark = |name: &str| {
        format!("file_put_contents(getenv('MARKS') . '/ran-{name}-' . getmypid(), '');")
    };
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Slow",
            &format!(
                "#[Test]\nfunction a_hangs(): void {{ {} while (true) {{ usleep(1000); }} }}\n#[Test]\nfunction b_next(): void {{ {} assert_true(true); }}\n",
                mark("a"),
                mark("b")
            ),
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\Slow\\a_hangs".to_owned()]);
    assert_eq!(run.of_type("test")[0]["failures"][0]["kind"], "timeout");
    let pid_of = |name: &str| -> Vec<String> {
        marks_named(&project, &format!("ran-{name}-"))
            .iter()
            .map(|mark| mark.trim_start_matches(&format!("ran-{name}-")).to_owned())
            .collect()
    };
    // b_next は、通過記録を取る実行の新しい親と、起動し直した親で実行される(止まったテストは実行し直さない)
    assert_eq!(pid_of("a").len(), 1, "{}", run.stderr);
    assert!(!pid_of("b").is_empty(), "{}", run.stderr);
    assert!(!pid_of("b").contains(&pid_of("a")[0]), "{}", run.stderr);
}

#[test]
fn a_bootstrap_that_throws_stops_the_run_before_any_test() {
    let project = marked_project()
        .file(
            "tests/bootstrap.php",
            "<?php\nthrow new \\RuntimeException('boot');\n",
        )
        .tests(
            "A",
            &format!("#[Test]\nfunction a(): void {{ {MARK_CHILD} assert_true(true); }}\n"),
        );
    let run = project.mutate(&[]);
    run.assert_error("bootstrap");
    assert!(marks_named(&project, "child-").is_empty());
}

/// `timeout` の1秒を超えて動き続ける PHP の文(30 秒で終わる。止められなかったときに残らないように)。
const BUSY: &str =
    "$until = microtime(true) + 30; while (microtime(true) < $until) { usleep(1000); }";

#[test]
fn a_bootstrap_that_does_not_end_stops_the_run_at_the_timeout() {
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .file("tests/bootstrap.php", &format!("<?php\n{BUSY}\n"))
        .tests(
            "A",
            &format!("#[Test]\nfunction a(): void {{ {MARK_CHILD} assert_true(true); }}\n"),
        );
    let started = Instant::now();
    let run = project.mutate(&[]);
    assert!(started.elapsed() < Duration::from_secs(20));
    run.assert_error("bootstrap");
    assert!(marks_named(&project, "child-").is_empty());
}

#[test]
fn a_parent_that_stops_answering_after_a_child_ends_stops_the_run_at_the_timeout() {
    // 準備ファイルが登録したシグナルハンドラの中で、親が子の終わりの後に動き続ける。テストは mutant に届く
    // ので、子が1つ以上 fork される
    let project = child_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\n{CHILD_HELPERS}$parent = getmypid();\npcntl_async_signals(true);\npcntl_signal(SIGCHLD, function () use ($parent) {{ if (getmypid() === $parent) {{ {BUSY} }} }});\n"
            ),
        )
        .tests(
            "A",
            "#[Test]\nfunction a(): void { \\flag(); assert_true(true); }\n",
        );
    let started = Instant::now();
    let run = project.mutate(&[]);
    assert!(started.elapsed() < Duration::from_secs(20));
    run.assert_error("internal");
}

#[test]
fn tests_of_a_file_whose_loading_does_not_end_fail_at_the_timeout() {
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Slow",
            &format!("{BUSY}\n#[Test]\nfunction a(): void {{ assert_true(true); }}\n"),
        );
    let started = Instant::now();
    let run = project.mutate(&[]);
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\Slow\\a".to_owned()]);
    assert_eq!(run.of_type("test")[0]["failures"][0]["kind"], "load");
}

#[test]
fn a_test_that_closes_its_connection_and_keeps_running_fails_without_waiting_for_it() {
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 2\n",
        )
        .tests(
            "Closing",
            &format!(
                "#[Test]\nfunction a_closes(): void {{ foreach (get_resources('stream') as $r) {{ if (str_contains(stream_get_meta_data($r)['stream_type'], 'socket')) {{ fclose($r); }} }} {BUSY} }}\n\
                 #[Test]\nfunction b_next(): void {{ assert_true(true); }}\n"
            ),
        );
    let started = Instant::now();
    let run = project.mutate(&[]);
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\Closing\\a_closes".to_owned()]);
}

#[test]
fn instrumented_code_deleted_during_the_run_stops_the_run() {
    let project = Project::new()
        .file("src/twice.php", "<?php\nfunction twice($n) {\n    return $n * 2;\n}\n")
        .tests(
            "A",
            "#[Test]\nfunction a_deletes(): void { foreach (glob(dirname(__DIR__) . '/.ptest/mutate/code/*.php') as $f) { unlink($f); } assert_true(true); }\n\
             #[Test]\nfunction b_loads(): void { require dirname(__DIR__) . '/src/twice.php'; assert_eq(4, \\twice(2)); }\n",
        );
    let run = project.mutate(&["--workers", "1"]);
    run.assert_error("internal");
    // 計装済みコードを読めなかったテストは、失敗したテストとして出さない
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
}

// ---- mutant の実行、状態、タイムアウト ----

/// `src/<name>.php` に `source` を置き、準備ファイルで読み込むプロジェクト。
fn source_project(name: &str, source: &str) -> Project {
    marked_project()
        .file(&format!("src/{name}.php"), source)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid() . '-' . uniqid(), '');\nrequire __DIR__ . '/../src/{name}.php';\n"
            ),
        )
}

impl Run {
    fn mutants(&self) -> Vec<&Value> {
        self.of_type("mutant")
    }

    /// mutant の (id, status) を、id の順に並べたもの。
    fn statuses(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .mutants()
            .iter()
            .map(|m| {
                (
                    m["id"].as_str().expect("文字列").to_owned(),
                    m["status"].as_str().expect("文字列").to_owned(),
                )
            })
            .collect();
        out.sort();
        out
    }
}

/// `a + b`、`a - b`、`a * b` の3つの関数。
const ARITH: &str = "<?php\nfunction add($a, $b) {\n    return $a + $b;\n}\nfunction sub($a, $b) {\n    return $a - $b;\n}\nfunction mul($a, $b) {\n    return $a * $b;\n}\n";

#[test]
fn a_project_whose_mutants_are_all_killed_and_whose_tests_all_pass_ends_with_zero() {
    let project = source_project("arith", ARITH).tests(
        "All",
        "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n\
         #[Test]\nfunction subs(): void { assert_eq(1, \\sub(3, 2)); }\n\
         #[Test]\nfunction muls(): void { assert_eq(6, \\mul(2, 3)); }\n",
    );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["killed"], 3);
}

#[test]
fn one_survived_mutant_and_two_killed_ones_give_one_mutant_line_and_exit_one() {
    // mul(2, 2) は * でも / でも… 4 と 1 なので killed。add(0, 0) は + でも - でも 0 なので survived
    let project = source_project("arith", ARITH).tests(
        "Some",
        "#[Test]\nfunction adds(): void { assert_eq(0, \\add(0, 0)); }\n\
         #[Test]\nfunction subs(): void { assert_eq(1, \\sub(3, 2)); }\n\
         #[Test]\nfunction muls(): void { assert_eq(4, \\mul(2, 2)); }\n\
         #[Test]\nfunction warns(): void { trigger_error('old', E_USER_DEPRECATED); assert_true(true); }\n",
    );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "survived");
    assert_eq!(mutants[0]["function"], "add");
    let summary = run.summary();
    assert_eq!(summary["mutants"], 3);
    assert_eq!(summary["killed"], 2);
    assert_eq!(summary["survived"], 1);
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
    assert!(run.of_type("deprecation").is_empty(), "{}", run.stdout);
    let verbose = project.mutate(&["src/arith.php", "--verbose"]);
    let killed: Vec<&Value> = verbose
        .mutants()
        .into_iter()
        .filter(|m| m["status"] == "killed")
        .collect();
    assert_eq!(killed.len(), 2, "{}", verbose.stdout);
    for mutant in killed {
        assert!(mutant["killed_by"].is_string(), "{mutant}");
        assert_eq!(mutant["killed_kind"], "assertion");
    }
    assert!(verbose.of_type("test").is_empty(), "{}", verbose.stdout);
    assert!(
        verbose.of_type("deprecation").is_empty(),
        "{}",
        verbose.stdout
    );
}

#[test]
fn a_mutant_line_shows_the_first_ten_of_eleven_tests_in_id_order_and_where_it_is() {
    let mut body = String::new();
    for n in (1..=11).rev() {
        body.push_str(&format!(
            "#[Test]\nfunction t{n:02}(): void {{ assert_true(\\add(1, 1) !== -5); }}\n"
        ));
    }
    let project = source_project("arith", ARITH).tests("Many", &body);
    let run = project.mutate(&["src/arith.php", "--verbose"]);
    let add = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "add")
        .expect("add の mutant")
        .clone();
    assert_eq!(add["tests_total"], 11, "{add}");
    let expected: Vec<String> = (1..=10).map(|n| format!("T\\Many\\t{n:02}")).collect();
    assert_eq!(add["tests"], serde_json::json!(expected));
    assert_eq!(add["file"], "src/arith.php");
    assert_eq!(add["line"], 3);
    assert!(add["original"].is_string() && add["replacement"].is_string());
    assert_eq!(add["also_in_load"], false);
}

#[test]
fn the_summary_counts_tests_failed_and_at_most_the_workers_asked_for() {
    let project = source_project("arith", ARITH).tests(
        "Mixed",
        "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n\
         #[Test]\nfunction broken(): void { fail('no'); }\n\
         #[Test]\nfunction broken_too(): void { fail('no'); }\n",
    );
    let run = project.mutate(&["--workers", "2"]);
    let summary = run.summary();
    assert_eq!(summary["tests_failed"], 2);
    assert!(summary["workers"].as_u64().expect("数") <= 2);
    let total: u64 = [
        "killed",
        "survived",
        "accepted",
        "excluded_tests",
        "load_only",
        "no_tests",
    ]
    .iter()
    .map(|k| summary[*k].as_u64().expect("数"))
    .sum();
    assert_eq!(Some(total), summary["mutants"].as_u64());
}

#[test]
fn text_output_shows_the_survived_mutant_and_the_failed_test() {
    let project = source_project("arith", ARITH).tests(
        "Text",
        "#[Test]\nfunction adds(): void { assert_eq(0, \\add(0, 0)); }\n\
         #[Test]\nfunction broken(): void { fail('no'); }\n",
    );
    let jsonl = project.mutate(&["src/arith.php"]);
    let id = jsonl.mutants()[0]["id"]
        .as_str()
        .expect("文字列")
        .to_owned();
    let text = project.command(&["mutate", "src/arith.php"]);
    assert_eq!(text.code, Some(1), "{}{}", text.stdout, text.stderr);
    assert!(text.stdout.contains(&id), "{}", text.stdout);
    assert!(text.stdout.contains("T\\Text\\broken"), "{}", text.stdout);
    // その行を通るテストの ID(JSONL の `tests` と同じ内容)
    assert!(text.stdout.contains("T\\Text\\adds"), "{}", text.stdout);
}

#[test]
fn a_mutant_only_a_failed_test_in_the_last_file_passes_is_excluded_tests_with_four_workers() {
    let mut project = source_project("arith", ARITH);
    for n in 1..=5 {
        project = project.tests(
            &format!("F{n}"),
            "#[Test]\nfunction other(): void { assert_eq(5, \\add(2, 3)); }\n",
        );
    }
    let project = project.tests(
        "Z",
        "#[Test]\nfunction last(): void { \\mul(2, 3); fail('always'); }\n",
    );
    let run = project.mutate(&["src/arith.php", "--workers", "4"]);
    let mul = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "mul")
        .expect("mul の mutant")
        .clone();
    assert_eq!(mul["status"], "excluded_tests", "{}", run.stdout);
}

#[test]
fn a_failed_test_does_not_stop_mutants_from_running_and_survived_ones_are_reported() {
    let project = source_project("arith", ARITH).tests(
        "Both",
        "#[Test]\nfunction a_adds(): void { assert_eq(0, \\add(0, 0)); }\n\
         #[Test]\nfunction b_fails(): void { fail('always'); }\n",
    );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\Both\\b_fails".to_owned()]);
    assert!(
        run.mutants().iter().any(|m| m["status"] == "survived"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_test_in_a_file_outside_the_path_filter_kills_the_mutant() {
    let project = source_project("arith", ARITH).tests(
        "Outside",
        "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n",
    );
    let run = project.mutate(&["src/arith.php", "--verbose"]);
    let add = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "add")
        .expect("add の mutant")
        .clone();
    assert_eq!(add["status"], "killed", "{}", run.stdout);
    assert_eq!(add["killed_by"], "T\\Outside\\adds");
}

#[test]
fn an_enabled_and_mutant_evaluates_like_or_and_each_replacement_of_less_than_is_judged_alone() {
    let project = source_project(
        "logic",
        "<?php\nfunction both($a, $b) {\n    return $a() && $b();\n}\nfunction below($a, $b) {\n    return $a < $b;\n}\n",
    )
    .tests(
        "Logic",
        "#[Test]\nfunction short_circuits(): void {\n\
         $log = [];\n\
         $t = function () use (&$log) { $log[] = 't'; return true; };\n\
         $f = function () use (&$log) { $log[] = 'f'; return false; };\n\
         $r = \\both($t, $f);\n\
         assert_eq(['t', 'f'], $log);\n\
         assert_false($r);\n}\n\
         #[Test]\nfunction boundary(): void { assert_false(\\below(2, 2)); }\n",
    );
    let run = project.mutate(&["src/logic.php", "--verbose"]);
    let by_replacement = |op: &str| -> String {
        run.mutants()
            .into_iter()
            .find(|m| {
                m["function"] == "below"
                    && m["replacement"].as_str().is_some_and(|r| r.contains(op))
            })
            .map(|m| m["status"].as_str().expect("文字列").to_owned())
            .expect("mutant")
    };
    // 2 <= 2 は true(killed)、2 >= 2 も true(killed)… 境界の検証で <= は killed
    assert_eq!(by_replacement("<="), "killed", "{}", run.stdout);
    let and = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "both")
        .expect("both の mutant")
        .clone();
    // || にすると、t の後に f を呼ばずに true を返すので、呼び出しの記録と戻り値の検証で killed になる
    assert_eq!(and["status"], "killed", "{}", run.stdout);
}

#[test]
fn a_logical_mutant_whose_left_operand_php_folds_at_compile_time_is_switched_and_killed() {
    let project = source_project(
        "folded",
        "<?php\nclass K {\n    const ON = true;\n    static function on($x) {\n        return self::ON && $x;\n    }\n}\n\
         function yes($x) {\n    return true && $x;\n}\n\
         function no($x) {\n    return false || $x;\n}\n\
         function sized($x) {\n    return \\PHP_INT_SIZE and $x;\n}\n\
         function negated($x) {\n    return !false && $x;\n}\n\
         function empty_list($x) {\n    return [] || $x;\n}\n",
    )
    .tests(
        "Folded",
        "#[Test]\nfunction follows(): void {\n\
         foreach (['\\K::on', '\\yes', '\\no', '\\sized', '\\negated', '\\empty_list'] as $f) {\n\
         assert_true($f(true));\n\
         assert_false($f(false));\n\
         }\n}\n",
    );
    let run = project.mutate(&["src/folded.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["killed"], 6, "{}", run.stdout);
}

#[test]
fn the_two_replacements_of_less_than_get_different_states() {
    let project = source_project(
        "cmp",
        "<?php\nfunction below($a, $b) {\n    return $a < $b;\n}\n",
    )
    .tests(
        "Cmp",
        "#[Test]\nfunction ordered(): void { assert_true(\\below(1, 2)); assert_false(\\below(3, 2)); }\n",
    );
    let run = project.mutate(&["src/cmp.php", "--verbose"]);
    let mut states: Vec<(String, String)> = run
        .mutants()
        .iter()
        .map(|m| {
            (
                m["replacement"].as_str().expect("文字列").to_owned(),
                m["status"].as_str().expect("文字列").to_owned(),
            )
        })
        .collect();
    states.sort();
    // 1 <= 2 と 3 <= 2 は元と同じ(survived)、1 >= 2 は false(killed)
    assert_eq!(
        states,
        vec![
            ("$a <= $b".to_owned(), "survived".to_owned()),
            ("$a >= $b".to_owned(), "killed".to_owned()),
        ]
    );
}

#[test]
fn a_mutant_that_makes_the_child_die_is_killed_as_a_crash_without_running_parent_shutdown_functions()
 {
    let project = source_project(
        "deep",
        "<?php\nfunction depth($n) {\n    return $n <= 0 ? 0 : 1 + depth($n - 1);\n}\n",
    )
    .file("src/flag.php", FLAG)
    .file(
        "tests/bootstrap.php",
        &format!(
            "<?php\nrequire __DIR__ . '/../src/deep.php';\n{CHILD_HELPERS}\
             register_shutdown_function(function () {{ file_put_contents(getenv('MARKS') . '/shutdown-' . getmypid(), ''); }});\n"
        ),
    )
    // 上限は通過記録を取る実行の時間の 10倍 + 0.1 秒で、数ミリ秒のテストでは、メモリを使い切るまでの再帰
    // (約 0.1 秒)と変わらない。1回目(通過記録を取る実行)だけ 0.2 秒眠って、上限を約 2 秒にする
    .tests(
        "Deep",
        &format!(
            "#[Test]\nfunction depth3(): void {{ {MARK_IN_CHILD}\n\
             $first = getenv('MARKS') . '/first';\n\
             if (!file_exists($first)) {{ touch($first); usleep(200000); }}\n\
             assert_eq(3, \\depth(3)); }}\n"
        ),
    );
    let run = project.mutate(&["src/deep.php", "--verbose"]);
    let crashed = run
        .mutants()
        .into_iter()
        .filter(|m| m["killed_kind"] == "crash")
        .count();
    assert!(crashed >= 1, "{}", run.stdout);
    let children: Vec<String> = marks_named(&project, "child-")
        .iter()
        .map(|n| n.trim_start_matches("child-").to_owned())
        .collect();
    for name in marks_named(&project, "shutdown-") {
        let pid = name.trim_start_matches("shutdown-");
        assert!(!children.iter().any(|c| c == pid), "子で {name}");
    }
}

#[test]
fn the_bootstrap_is_loaded_as_many_times_as_there_are_parents_and_fewer_than_mutants_are_run() {
    let mut body = String::new();
    for n in 1..=6 {
        body.push_str(&format!(
            "#[Test]\nfunction t{n}(): void {{ {MARK_IN_CHILD} assert_eq(5, \\add(2, 3)); assert_eq(1, \\sub(3, 2)); assert_eq(6, \\mul(2, 3)); }}\n"
        ));
    }
    let project = source_project("arith", ARITH)
        .file("src/flag.php", FLAG)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid() . '-' . uniqid(), '');\nrequire __DIR__ . '/../src/arith.php';\n{CHILD_HELPERS}"
            ),
        )
        .tests("Runs", &body);
    let run = project.mutate(&["src/arith.php", "--workers", "1"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    // mutant 3件は、それぞれ子の最初のテストで killed になる
    let children = marks_named(&project, "child-").len();
    let bootstraps = marks_named(&project, "bootstrap-").len();
    assert_eq!(bootstraps, 1, "{bootstraps} / {children}");
    assert!(bootstraps < children, "{bootstraps} / {children}");
}

#[test]
fn a_mutant_that_makes_a_loop_endless_is_killed_by_timeout_well_before_the_configured_limit() {
    let project = source_project(
        "spin",
        "<?php\nfunction count_up($n) {\n    $i = 0;\n    while ($i < $n) {\n        $i = $i + 1;\n    }\n    return $i;\n}\n",
    )
    .file(
        "ptest.toml",
        "bootstrap = \"tests/bootstrap.php\"\ntimeout = 60\n",
    )
    .tests(
        "Spin",
        "#[Test]\nfunction counts(): void { assert_eq(3, \\count_up(3)); }\n",
    );
    let started = Instant::now();
    let run = project.mutate(&["src/spin.php", "--verbose"]);
    assert!(started.elapsed() < Duration::from_secs(60));
    let timed_out = run
        .mutants()
        .into_iter()
        .filter(|m| m["killed_kind"] == "timeout")
        .count();
    assert!(timed_out >= 1, "{}", run.stdout);
}

#[test]
fn a_mutant_that_makes_a_loop_endless_while_it_keeps_writing_output_is_killed_by_timeout() {
    // 止められなかったときに残らないように、ループは 30 秒で終わる
    let project = source_project(
        "noisy",
        "<?php\nfunction count_noisily($n) {\n    $i = 0;\n    $until = microtime(true) + 30;\n    while ($i < $n && microtime(true) < $until) {\n        echo str_repeat('x', 4096);\n        $i = $i + 1;\n    }\n    return $i;\n}\n",
    )
    .file(
        "ptest.toml",
        "bootstrap = \"tests/bootstrap.php\"\ntimeout = 60\n",
    )
    .tests(
        "Noisy",
        "#[Test]\nfunction counts(): void { assert_eq(3, \\count_noisily(3)); }\n",
    );
    let started = Instant::now();
    let run = project.mutate(&["--verbose"]);
    assert!(started.elapsed() < Duration::from_secs(20));
    let timed_out = run
        .mutants()
        .into_iter()
        .filter(|m| m["killed_kind"] == "timeout")
        .count();
    assert!(timed_out >= 1, "{}", run.stdout);
}

#[test]
fn a_mutant_that_makes_cases_from_leave_an_unremovable_output_buffer_is_killed() {
    let project = source_project("flag", "<?php\nfunction flag() {\n    return 1 + 1;\n}\n").tests(
        "Rows",
        "function rows(): array { if (\\flag() !== 2) { ob_start(null, 0, 0); } return ['a' => [1]]; }\n\
         #[Test]\n#[CasesFrom('rows')]\nfunction uses(int $n): void { \\flag(); assert_eq(1, $n); }\n",
    );
    let run = project.mutate(&["src/flag.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "killed");
}

#[test]
fn a_mutant_that_changes_the_keys_cases_from_returns_is_killed_as_a_data_failure() {
    let project = source_project("flag", "<?php\nfunction flag() {\n    return 1 + 1;\n}\n").tests(
        "Rows",
        "function rows(): array { return ['k' . \\flag() => [1]]; }\n\
         #[Test]\n#[CasesFrom('rows')]\nfunction uses(int $n): void { \\flag(); assert_eq(1, $n); }\n",
    );
    let run = project.mutate(&["src/flag.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "killed");
    assert_eq!(mutants[0]["killed_kind"], "data");
}

#[test]
fn a_mutant_that_timed_out_once_is_judged_by_running_it_again() {
    // 1回目(通過記録を取る実行)は 0.2 秒眠り、2回目(並列の実行の子)は上限より長く眠り、3回目(最後の実行し
    // 直しの子)は速い。上限は通過記録を取る実行の時間の 10倍 + 0.1 秒なので、1回目が数ミリ秒だと、速い3回目も
    // 負荷で上限を超え得る。1回目を眠らせて、上限を設定の 2 秒にする
    let project = source_project(
        "once",
        "<?php\nfunction once($n) {\n    return $n + 0;\n}\n",
    )
    .file(
        "ptest.toml",
        "bootstrap = \"tests/bootstrap.php\"\ntimeout = 2\n",
    )
    .tests(
        "Once",
        "#[Test]\nfunction slow_second_time(): void {\n\
         $file = getenv('MARKS') . '/count';\n\
         $count = (int) @file_get_contents($file) + 1;\n\
         file_put_contents($file, (string) $count);\n\
         if ($count === 1) { usleep(200000); }\n\
         if ($count === 2) { sleep(3); }\n\
         assert_eq(4, \\once(4));\n}\n",
    );
    let run = project.mutate(&["src/once.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "survived", "{}", run.stdout);
    assert_eq!(
        fs::read_to_string(project.marks().join("count")).expect("読める"),
        "3"
    );
}

#[test]
fn a_mutant_that_only_makes_a_test_wait_about_a_second_survives() {
    let project = source_project(
        "wait",
        "<?php\nfunction wait_for($a, $b) {\n    usleep(($a - $b) * 1000);\n    return true;\n}\n",
    )
    .tests(
        "Wait",
        "#[Test]\nfunction waits(): void { assert_true(\\wait_for(500, 499)); }\n",
    );
    let run = project.mutate(&["src/wait.php", "--verbose"]);
    let minus = run
        .mutants()
        .into_iter()
        .find(|m| m["original"] == "$a - $b")
        .expect("- の mutant")
        .clone();
    assert_eq!(minus["status"], "survived", "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_test_that_waits_from_its_second_run_in_a_process_fails_when_repeated_and_its_mutant_survives()
{
    let project = source_project("twice", TWICE).tests(
        "Slow",
        "function slow_after_first(): void { static $seen = false; if ($seen) { sleep(5); } $seen = true; }\n\
         #[Test]\nfunction waits(): void { slow_after_first(); \\twice(2); assert_true(true); }\n",
    );
    assert_eq!(failed_in_run(&project), Vec::<String>::new());
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "survived", "{}", run.stdout);
    assert_eq!(twice["unexecuted"], true, "{}", run.stdout);
    let repeated = run.repeated();
    assert_eq!(repeated.len(), 1, "{}", run.stdout);
    assert_eq!(repeated[0]["id"], "T\\Slow\\waits");
}

#[test]
fn the_time_of_the_cases_from_function_counts_in_the_limit_of_each_case() {
    // 組を返す関数は 3.5 秒かかり、組の本体は数ミリ秒で終わる。関数の時間を組の時間に足さないと、上限が約
    // 0.1 秒になり、子の中で関数を呼び直すだけで上限を超える
    let project = source_project("twice", TWICE)
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 60\n",
        )
        .tests(
            "Rows",
            "function rows(): array { usleep(3500000); return ['a' => [2]]; }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction doubles(int $n): void { assert_eq(4, \\twice($n)); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "killed", "{}{}", run.stdout, run.stderr);
    assert_eq!(twice["killed_kind"], "assertion", "{}", run.stdout);
    assert!(run.repeated().is_empty(), "{}", run.stdout);
}

#[test]
fn a_mutant_on_a_line_run_while_loading_and_by_tests_is_run_and_marked() {
    let project = source_project(
        "twice",
        "<?php\nfunction twice($n) {\n    return $n * 2;\n}\n",
    )
    .file(
        "tests/bootstrap.php",
        "<?php\nrequire __DIR__ . '/../src/twice.php';\n$GLOBALS['t'] = twice(1);\n",
    )
    .tests(
        "Twice",
        "#[Test]\nfunction twice_of_three(): void { assert_eq(6, \\twice(3)); }\n",
    );
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "killed");
    assert_eq!(mutants[0]["also_in_load"], true);
}

#[test]
fn ids_are_the_same_in_another_directory_and_after_adding_a_function_above() {
    let make = || {
        source_project("arith", ARITH).tests(
            "Ids",
            "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n",
        )
    };
    let first = make().mutate(&["--verbose"]).statuses();
    let second = make().mutate(&["--verbose"]).statuses();
    assert_eq!(first, second);
    let shifted = make()
        .file(
            "src/arith.php",
            &ARITH.replacen(
                "<?php\n",
                "<?php\nfunction before($x) {\n    return $x;\n}\n",
                1,
            ),
        )
        .mutate(&["--verbose"])
        .statuses();
    let ids = |s: &[(String, String)]| s.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
    for id in ids(&first) {
        assert!(ids(&shifted).contains(&id), "{id} が無い: {shifted:?}");
    }
}

#[test]
fn a_mutant_is_not_enabled_in_a_php_the_test_starts_as_another_process() {
    let project = source_project("arith", ARITH).tests(
        "Proc",
        "#[Test]\nfunction in_another_process(): void {\n\
         $php = PHP_BINARY;\n\
         $ext = getenv('PTEST_TEST_EXTENSION');\n\
         $src = dirname(__DIR__) . '/src/arith.php';\n\
         $out = shell_exec(escapeshellarg($php) . ' -d extension=' . escapeshellarg($ext) . ' -r ' . escapeshellarg(\"require '$src'; echo add(2, 3);\"));\n\
         assert_eq('5', $out);\n\
         assert_eq(0, \\add(0, 0));\n}\n",
    );
    let run = project.mutate(&["src/arith.php", "--verbose"]);
    let add = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "add")
        .expect("add の mutant")
        .clone();
    // 別のプロセスで mutant が有効なら、add(2, 3) が -1 になって killed になる
    assert_eq!(add["status"], "survived", "{}{}", run.stdout, run.stderr);
}

// ---- 確認済みの記録と ptest accept ----

const CALC: &str = "<?php\nfunction calc($a) {\n    $b = $a + 1;\n    return $b;\n}\n";

/// `calc()` の mutant(+ を - に)が survived になるプロジェクト。
fn weak_project() -> Project {
    source_project("calc", CALC).tests(
        "Weak",
        "#[Test]\nfunction weak(): void { assert_true(is_int(\\calc(1))); }\n",
    )
}

impl Project {
    fn accepted(&self) -> Option<Vec<u8>> {
        fs::read(self.root().join("ptest-accepted.toml")).ok()
    }

    fn survived_id(&self) -> String {
        let run = self.mutate(&["src/calc.php"]);
        let survived: Vec<&Value> = run
            .mutants()
            .into_iter()
            .filter(|m| m["status"] == "survived")
            .collect();
        assert_eq!(survived.len(), 1, "{}{}", run.stdout, run.stderr);
        survived[0]["id"].as_str().expect("文字列").to_owned()
    }

    fn accept(&self, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.args(["accept", "--format", "jsonl"]).args(args);
        self.execute(command)
    }
}

#[test]
fn accept_reports_each_id_once_in_argument_order() {
    let project = weak_project();
    let run = project.mutate(&[]);
    let mutants = run.mutants();
    let first = mutants[0]["id"].as_str().expect("ID");
    let second = mutants[1]["id"].as_str().expect("ID");
    let accepted = project.accept(&[second, first, second, "--reason", "r"]);
    let ids: Vec<_> = accepted
        .of_type("record")
        .into_iter()
        .map(|r| r["id"].as_str().expect("ID"))
        .collect();
    assert_eq!(ids, [second, first]);
    assert_eq!(
        ptest_core::accepted::load(project.root())
            .expect("読める")
            .len(),
        2
    );
}

#[test]
fn an_accepted_survived_mutant_counts_as_accepted_and_the_run_ends_with_zero() {
    let project = weak_project();
    let id = project.survived_id();
    let accepted = project.accept(&[&id, "--reason", "is_int だけを見る"]);
    assert_eq!(
        accepted.code,
        Some(0),
        "{}{}",
        accepted.stdout,
        accepted.stderr
    );
    let records = accepted.of_type("record");
    assert_eq!(records.len(), 1, "{}", accepted.stdout);
    assert_eq!(records[0]["id"], id.as_str());
    assert_eq!(records[0]["state"], "recorded");
    let run = project.mutate(&["src/calc.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["accepted"], 1);
    assert_eq!(run.summary()["survived"], 0);
    assert_eq!(run.mutants()[0]["status"], "accepted");
    let quiet = project.mutate(&["src/calc.php"]);
    assert!(quiet.mutants().is_empty(), "{}", quiet.stdout);
}

#[test]
fn a_record_becomes_stale_when_another_statement_of_the_function_changes_but_not_for_a_comment() {
    let project = weak_project();
    let id = project.survived_id();
    let accepted = project.accept(&[&id, "--reason", "r"]);
    assert_eq!(
        accepted.code,
        Some(0),
        "{}{}",
        accepted.stdout,
        accepted.stderr
    );
    let commented = project.file(
        "src/calc.php",
        "<?php\nfunction calc($a) {\n    // 足す\n    $b = $a + 1;\n    return $b;\n}\n",
    );
    let run = commented.mutate(&["src/calc.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["accepted"], 1);
    let rewritten = commented.file(
        "src/calc.php",
        "<?php\nfunction calc($a) {\n    $b = $a + 1;\n    return ($b);\n}\n",
    );
    let run = rewritten.mutate(&["src/calc.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}", run.stdout);
    assert_eq!(records[0]["state"], "stale");
    assert_eq!(run.summary()["survived"], 1);
}

#[test]
fn accept_without_a_reason_or_with_an_empty_one_writes_nothing() {
    let project = weak_project();
    let id = project.survived_id();
    project.accept(&[&id]).assert_error("usage");
    project.accept(&[&id, "--reason", ""]).assert_error("usage");
    assert_eq!(project.accepted(), None);
    assert_eq!(project.accept(&[&id, "--reason", "r"]).code, Some(0));
    let before = project.accepted();
    project.accept(&[&id, "--reason", ""]).assert_error("usage");
    assert_eq!(project.accepted(), before);
}

#[test]
fn a_run_filtered_by_id_says_nothing_about_records_of_other_mutants() {
    let project = weak_project().file("src/calc.php", "<?php\nfunction calc($a) {\n    $b = $a + 1;\n    return $b;\n}\nfunction other($a) {\n    return $a - 1;\n}\n");
    let run = project.mutate(&["src/calc.php"]);
    assert_eq!(run.mutants().len(), 2, "{}", run.stdout);
    let id_in = |function: &str| -> String {
        run.mutants()
            .into_iter()
            .find(|m| m["function"] == function)
            .and_then(|m| m["id"].as_str())
            .expect(function)
            .to_owned()
    };
    let calc = id_in("calc");
    let other = id_in("other");
    assert_eq!(project.accept(&[&other, "--reason", "r"]).code, Some(0));
    // other を消して、その記録が該当する mutant の無いものになっても、--id の実行では出さない
    let project = project.file("src/calc.php", CALC);
    let run = project.mutate(&["--id", &calc]);
    assert!(run.of_type("record").is_empty(), "{}", run.stdout);
}

#[test]
fn accepting_an_id_twice_keeps_one_record_with_the_later_reason_and_a_killed_mutant_makes_it_unneeded()
 {
    let project = weak_project();
    let id = project.survived_id();
    assert_eq!(project.accept(&[&id, "--reason", "first"]).code, Some(0));
    assert_eq!(project.accept(&[&id, "--reason", "second"]).code, Some(0));
    let project = project.tests(
        "Strong",
        "#[Test]\nfunction strong(): void { assert_eq(2, \\calc(1)); }\n",
    );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}", run.stdout);
    assert_eq!(records[0]["state"], "unneeded");
    assert_eq!(records[0]["reason"], "second");
}

#[test]
fn a_record_of_a_no_tests_mutant_is_unneeded_and_keeps_the_exit_code() {
    let project = weak_project();
    let spare = project
        .mutate(&["src/spare.php"])
        .mutants()
        .first()
        .map(|m| m["id"].as_str().expect("文字列").to_owned())
        .expect("spare の mutant");
    assert_eq!(project.accept(&[&spare, "--reason", "r"]).code, Some(0));
    let run = project.mutate(&["src/spare.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}", run.stdout);
    assert_eq!(records[0]["state"], "unneeded");
}

#[test]
fn a_record_whose_mutant_or_file_is_gone_is_missing_in_unfiltered_and_path_filtered_runs() {
    let project = weak_project();
    let id = project.survived_id();
    assert_eq!(project.accept(&[&id, "--reason", "r"]).code, Some(0));
    let project = project.file(
        "src/calc.php",
        "<?php\nfunction calc($a) {\n    $b = $a;\n    return $b;\n}\n",
    );
    for args in [&[][..], &["src/calc.php"][..]] {
        let run = project.mutate(args);
        assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
        let records = run.of_type("record");
        assert_eq!(records.len(), 1, "{args:?}: {}", run.stdout);
        assert_eq!(records[0]["state"], "missing");
    }
    fs::remove_file(project.root().join("src/calc.php")).expect("消せる");
    let project = project.file("tests/bootstrap.php", "<?php\n");
    let run = project.mutate(&[]);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(records[0]["state"], "missing");
}

#[test]
fn a_malformed_record_file_is_an_accepted_error_for_mutate_and_accept_and_stays_as_it_was() {
    let project = weak_project().file("ptest-accepted.toml", "this is = = not toml\n");
    let before = project.accepted();
    project.mutate(&[]).assert_error("accepted");
    let id = project.survived_id_without_records();
    project
        .accept(&[&id, "--reason", "r"])
        .assert_error("accepted");
    assert_eq!(project.accepted(), before);
}

impl Project {
    /// 記録のファイルを読まずに、survived の mutant の ID を求める(ソースから作る)。
    fn survived_id_without_records(&self) -> String {
        let source = fs::read(self.root().join("src/calc.php")).expect("読める");
        ptest_core::mutation::mutations(
            &source,
            ptest_core::php_version::SyntaxVersion::Php85,
            "src/calc.php",
        )
        .expect("解析できる")
        .mutants[0]
            .id
            .clone()
    }
}

#[test]
fn mutate_does_not_rewrite_the_record_file() {
    let project = weak_project();
    let id = project.survived_id();
    assert_eq!(project.accept(&[&id, "--reason", "r"]).code, Some(0));
    let before = project.accepted();
    let _ = project.mutate(&[]);
    assert_eq!(project.accepted(), before);
}

#[test]
fn accept_with_an_unknown_id_among_known_ones_is_a_filter_error_and_writes_nothing() {
    let project = weak_project();
    let id = project.survived_id();
    project
        .accept(&[
            &id,
            "src/calc.php#calc#+>-#0000000000000000#9",
            "--reason",
            "r",
        ])
        .assert_error("filter");
    assert_eq!(project.accepted(), None);
}

// ---- 差分の実行(--since) ----

/// `root` で git を実行する。
fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(root)
        .output()
        .expect("git を起動できる");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// 2つの関数を持つソースのプロジェクトを、git のリポジトリにしてコミットしたもの。
fn committed_project() -> Project {
    let project = source_project(
        "two",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2;\n}\n\nfunction second($a) {\n    return $a - 1;\n}\n",
    )
    .tests(
        "Two",
        "#[Test]\nfunction both(): void { assert_eq(4, \\first(1)); assert_eq(0, \\second(1)); }\n",
    );
    git(project.root(), &["init", "-q"]);
    // ptest.toml は、php の絶対パスを持つのでコミットしない(sources の外なので差分に関わらない)
    git(project.root(), &["add", "src", "tests"]);
    git(project.root(), &["commit", "-q", "-m", "init"]);
    project
}

impl Run {
    fn functions(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .mutants()
            .iter()
            .map(|m| m["function"].as_str().expect("文字列").to_owned())
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

#[test]
fn since_outside_a_git_repository_is_a_git_error_while_a_plain_run_works() {
    let project = weak_project();
    let run = project.mutate(&["--since", "HEAD"]);
    run.assert_error("git");
    assert!(
        !run.of_type("error")[0]["message"]
            .as_str()
            .expect("文字列")
            .is_empty()
    );
    assert_ne!(project.mutate(&[]).code, Some(2));
}

#[test]
fn since_a_commit_that_does_not_exist_is_a_git_error() {
    committed_project()
        .mutate(&["--since", "no-such-commit"])
        .assert_error("git");
}

#[test]
fn since_without_git_on_the_path_is_a_git_error() {
    let project = committed_project();
    let bin = tempfile::tempdir().expect("作れる");
    let php = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v php"])
            .output()
            .expect("sh を起動できる")
            .stdout,
    )
    .expect("UTF-8");
    std::os::unix::fs::symlink(php.trim(), bin.path().join("php")).expect("作れる");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command
        .args(["mutate", "--format", "jsonl", "--since", "HEAD"])
        .env("PATH", bin.path());
    project.execute(command).assert_error("git");
}

#[test]
fn since_separates_changes_in_a_path_with_spaces_even_with_inter_hunk_context() {
    let path = "src/three functions.php";
    let source = "<?php\nfunction a($n) {return $n+1;}\nfunction b($n) {return $n+2;}\nfunction c($n) {return $n+3;}\n";
    let project = committed_project().file(path, source);
    git(project.root(), &["add", path]);
    git(project.root(), &["commit", "-qm", "three"]);
    git(project.root(), &["config", "diff.interHunkContext", "10"]);
    let project = project.file(path, &source.replace("+1", "+4").replace("+3", "+5"));
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(run.functions(), ["a", "c"], "{}{}", run.stdout, run.stderr);
}

#[test]
fn since_runs_every_mutant_of_a_changed_function_and_none_of_the_others() {
    let project = committed_project().file(
        "src/two.php",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2 + 0;\n}\n\nfunction second($a) {\n    return $a - 1;\n}\n",
    );
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(
        run.functions(),
        vec!["first".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    // + 1、* 2、+ 0 の3件(変更していない行の + 1 も入る)
    assert_eq!(run.summary()["mutants"], 3);
}

#[test]
fn since_reports_a_stale_record_of_an_unchanged_line_in_a_changed_function() {
    let project = committed_project().tests(
        "Two",
        "#[Test]\nfunction both(): void { assert_true(is_int(\\first(1))); assert_eq(0, \\second(1)); }\n",
    );
    let run = project.mutate(&["src/two.php"]);
    let plus = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "first" && m["original"] == "$a + 1")
        .map(|m| m["id"].as_str().expect("文字列").to_owned())
        .expect("first の + の mutant");
    assert_eq!(project.accept(&[&plus, "--reason", "r"]).code, Some(0));
    git(
        project.root(),
        &["add", "src", "tests", "ptest-accepted.toml"],
    );
    git(project.root(), &["commit", "-q", "-m", "accept"]);
    let project = project.file(
        "src/two.php",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 3;\n}\n\nfunction second($a) {\n    return $a - 1;\n}\n",
    );
    let run = project.mutate(&["--since", "HEAD"]);
    let stale: Vec<&Value> = run
        .of_type("record")
        .into_iter()
        .filter(|r| r["state"] == "stale")
        .collect();
    assert_eq!(stale.len(), 1, "{}{}", run.stdout, run.stderr);
}

/// `if` と `else` に同じ名前の `calc()` の宣言を持つソース。`else` の宣言の文 `last` を変えられる。
fn twice_declared(last: &str) -> String {
    format!(
        "<?php\nif (\\PHP_INT_SIZE < 0) {{\n    function calc($a) {{\n        return $a;\n    }}\n}} else {{\n    function calc($a) {{\n        $b = $a + 1;\n        {last}\n    }}\n}}\n"
    )
}

#[test]
fn since_runs_the_mutants_of_a_changed_declaration_of_a_name_declared_twice() {
    let project = weak_project().file("src/calc.php", &twice_declared("return $b;"));
    git(project.root(), &["init", "-q"]);
    git(project.root(), &["add", "src", "tests"]);
    git(project.root(), &["commit", "-q", "-m", "init"]);
    let project = project.file("src/calc.php", &twice_declared("return ($b);"));
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(run.summary()["mutants"], 1, "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_record_of_the_second_declaration_of_a_name_becomes_stale_when_that_declaration_changes() {
    let project = weak_project().file("src/calc.php", &twice_declared("return $b;"));
    let id = project.survived_id();
    assert_eq!(project.accept(&[&id, "--reason", "r"]).code, Some(0));
    let project = project.file("src/calc.php", &twice_declared("return ($b);"));
    let run = project.mutate(&["src/calc.php"]);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(records[0]["state"], "stale");
    assert_eq!(run.summary()["survived"], 1);
}

#[test]
fn since_counts_a_function_whose_lines_were_only_deleted_as_changed() {
    let project = committed_project().file(
        "src/two.php",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2;\n}\n\nfunction second($a) {\n    $unused = 1;\n    return $a - 1;\n}\n",
    );
    git(project.root(), &["add", "src"]);
    git(project.root(), &["commit", "-q", "-m", "more"]);
    let project = project.file(
        "src/two.php",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2;\n}\n\nfunction second($a) {\n    return $a - 1;\n}\n",
    );
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(
        run.functions(),
        vec!["second".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn since_runs_every_mutant_of_an_untracked_file_and_none_of_a_file_only_renamed() {
    let project = committed_project().file(
        "src/fresh.php",
        "<?php\nfunction fresh($a) {\n    return $a * 5;\n}\n",
    );
    git(project.root(), &["mv", "src/spare.php", "src/moved.php"]);
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(
        run.functions(),
        vec!["fresh".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn since_and_a_path_combine() {
    let project = committed_project()
        .file(
            "src/two.php",
            "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2 + 0;\n}\n\nfunction second($a) {\n    return $a - 1;\n}\n",
        )
        .file("src/fresh.php", "<?php\nfunction fresh($a) {\n    return $a * 5;\n}\n");
    let run = project.mutate(&["--since", "HEAD", "src/fresh.php", "--verbose"]);
    assert_eq!(
        run.functions(),
        vec!["fresh".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn since_without_changes_targets_nothing_and_runs_no_test() {
    let project = committed_project();
    let run = project.mutate(&["--since", "HEAD"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["mutants"], 0);
    assert!(marks_named(&project, "bootstrap-").is_empty());
}

// ---- fork の前に開いた接続 ----

/// 検査の中で開く TCP のサーバー。接続を受け付けるだけで、何も読み書きしない。
struct Server {
    listener: std::net::TcpListener,
}

impl Server {
    fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("待てる");
        Server { listener }
    }

    fn address(&self) -> String {
        self.listener.local_addr().expect("ある").to_string()
    }
}

/// `add()` の mutant が killed になり、準備ファイルが `server` への接続を開いたままにするプロジェクト。
/// テストを実行した子は、目印 `child-<pid>` を作る。
fn connecting_project(server: &Server, config: &str) -> Project {
    source_project("arith", ARITH)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid() . '-' . uniqid(), '');\nrequire __DIR__ . '/../src/arith.php';\n$GLOBALS['conn'] = stream_socket_client('tcp://{}');\n",
                server.address()
            ),
        )
        .file(
            "ptest.toml",
            &format!("bootstrap = \"tests/bootstrap.php\"\n{config}"),
        )
        .tests(
            "Conn",
            &format!("#[Test]\nfunction adds(): void {{ {MARK_CHILD} assert_eq(5, \\add(2, 3)); }}\n"),
        )
}

#[test]
fn a_connection_the_bootstrap_leaves_open_neither_stops_the_run_nor_is_told_about() {
    let server = Server::new();
    let project = connecting_project(&server, "");
    let run = project.mutate(&["src/arith.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.of_type("error").is_empty(), "{}", run.stdout);
    assert!(run.of_type("notice").is_empty(), "{}", run.stdout);
    assert_eq!(run.summary()["killed"], 1, "{}", run.stdout);
}

#[test]
fn a_connection_opened_in_setup_and_closed_in_cleanup_does_not_stop_the_run() {
    let server = Server::new();
    let project = source_project("arith", ARITH).tests(
        "Conn",
        &format!(
            "#[BeforeEach]\nfunction open(): void {{ $c = stream_socket_client('tcp://{}'); \\Ptest\\cleanup(function () use ($c) {{ fclose($c); }}); }}\n\
             #[Test]\nfunction adds(): void {{ assert_eq(5, \\add(2, 3)); }}\n",
            server.address()
        ),
    );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_file_the_bootstrap_leaves_open_does_not_stop_the_run() {
    let project = source_project("arith", ARITH)
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/arith.php';\n$GLOBALS['db'] = new \\PDO('sqlite:' . getenv('MARKS') . '/db.sqlite');\n$GLOBALS['log'] = fopen(getenv('MARKS') . '/log', 'a');\n",
        )
        .tests(
            "Files",
            "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n",
        );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
}

/// 準備ファイルが読み込まれるたびに目印 `bootstrap-<pid>-...` を作り(`connect` なら、`server` への接続を
/// 開いて残し)、mutant を有効にした子の中でだけ fatal error で止まるテストを持つプロジェクト。`test_prefix` は、
/// そのテストの最初に置く文。
fn crashing_project(server: &Server, connect: bool, test_prefix: &str) -> Project {
    let open = if connect {
        format!(
            "$GLOBALS['conn'] = stream_socket_client('tcp://{}');\n",
            server.address()
        )
    } else {
        String::new()
    };
    source_project("crash", "<?php\nfunction step($n) {\n    return $n + 1;\n}\n")
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid() . '-' . uniqid(), '');\nrequire __DIR__ . '/../src/crash.php';\n{open}"
            ),
        )
        .tests(
            "Crash",
            &format!(
                "#[Test]\nfunction dies_with_the_mutant(): void {{ {test_prefix} if (\\step(1) !== 2) {{ ini_set('memory_limit', '4M'); $kept = str_repeat('x', 16 * 1024 * 1024); }} assert_true(true); }}\n"
            ),
        )
}

#[test]
fn a_parent_with_a_connection_its_bootstrap_left_open_is_started_again_after_a_child_crashes() {
    let server = Server::new();
    let project = crashing_project(&server, true, "");
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.of_type("notice").is_empty(), "{}", run.stdout);
    assert!(run.of_type("error").is_empty(), "{}", run.stdout);
    assert_eq!(
        run.mutant_of("step")["killed_kind"],
        "crash",
        "{}",
        run.stdout
    );
    assert!(
        marks_named(&project, "bootstrap-").len() > 1,
        "{}",
        run.stderr
    );
}

#[test]
fn a_parent_without_open_connections_is_not_started_again_after_a_child_crashes() {
    let server = Server::new();
    let project = crashing_project(&server, false, "");
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.mutant_of("step")["killed_kind"],
        "crash",
        "{}",
        run.stdout
    );
    assert_eq!(
        marks_named(&project, "bootstrap-").len(),
        1,
        "{}",
        run.stderr
    );
}

#[test]
fn a_parent_with_a_connection_a_test_left_open_is_started_again_after_a_child_crashes() {
    let server = Server::new();
    let open = format!(
        "if (!isset($GLOBALS['conn'])) {{ $GLOBALS['conn'] = stream_socket_client('tcp://{}'); }}",
        server.address()
    );
    let project = crashing_project(&server, false, &open);
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.mutant_of("step")["killed_kind"],
        "crash",
        "{}",
        run.stdout
    );
    assert!(
        marks_named(&project, "bootstrap-").len() > 1,
        "{}",
        run.stderr
    );
}

#[test]
fn allow_inherited_connections_is_an_unknown_item_like_any_other() {
    for item in ["allow_inherited_connections = true\n", "bogus = true\n"] {
        let run = weak_project()
            .file(
                "ptest.toml",
                &format!("bootstrap = \"tests/bootstrap.php\"\n{item}"),
            )
            .mutate(&[]);
        run.assert_error("config");
        let message = run.of_type("error")[0]["message"].as_str().expect("文字列");
        assert!(message.contains("知らない項目"), "{item}: {message}");
    }
}

// ---- mutant なしでの実行、子の中で演算子を実行しなかったテスト ----

/// `twice($n)` は `$n + $n`、`thrice($n)` は `twice($n) + $n`。
const TWICE: &str = "<?php\nfunction twice($n) {\n    return $n + $n;\n}\nfunction thrice($n) {\n    return twice($n) + $n;\n}\n";

/// static の配列が空であることを検証してから、`call` の結果を足すテスト(結果は検証しない)。同じプロセスでの
/// 2回目の実行では失敗する。実行されるたびに、目印のファイル `runs` に1行足す。
fn filling_test(call: &str) -> String {
    format!(
        "final class Seen {{ public static array $items = []; }}\n\
         #[Test]\nfunction a_fills(): void {{ file_put_contents(getenv('MARKS') . '/runs', \"x\\n\", FILE_APPEND); assert_eq([], Seen::$items); Seen::$items[] = {call}; }}\n"
    )
}

impl Run {
    /// `status` が `fails_when_repeated` の `test` の行。
    fn repeated(&self) -> Vec<&Value> {
        self.of_type("test")
            .into_iter()
            .filter(|t| t["status"] == "fails_when_repeated")
            .collect()
    }

    /// 関数 `function` の mutant の行。
    fn mutant_of(&self, function: &str) -> Value {
        self.mutants()
            .into_iter()
            .find(|m| m["function"] == function)
            .unwrap_or_else(|| panic!("{function} の mutant が無い: {}", self.stdout))
            .clone()
    }
}

#[test]
fn a_test_that_fails_when_run_again_in_the_same_process_is_reported_and_its_mutant_survives() {
    let project = source_project("twice", TWICE).tests("Fill", &filling_test("\\twice(2)"));
    assert_eq!(failed_in_run(&project), Vec::<String>::new());
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert!(run.failed_tests().is_empty(), "{}", run.stdout);
    let repeated = run.repeated();
    assert_eq!(repeated.len(), 1, "{}", run.stdout);
    assert_eq!(repeated[0]["id"], "T\\Fill\\a_fills");
    assert_eq!(
        repeated[0]["failures"][0]["kind"], "assertion",
        "{}",
        run.stdout
    );
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "survived", "{}", run.stdout);
    assert_eq!(twice["unexecuted"], true, "{}", run.stdout);
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        1,
        "{}",
        run.stdout
    );
    assert_eq!(run.summary()["tests_failed"], 0, "{}", run.stdout);
}

#[test]
fn a_test_found_to_fail_when_repeated_is_reported_once_and_not_run_for_later_mutants() {
    let project = source_project("twice", TWICE).tests("Fill", &filling_test("\\thrice(2)"));
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(run.repeated().len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        1,
        "{}",
        run.stdout
    );
    for function in ["twice", "thrice"] {
        let mutant = run.mutant_of(function);
        assert_eq!(mutant["status"], "survived", "{}", run.stdout);
        assert_eq!(mutant["unexecuted"], true, "{}", run.stdout);
    }
    // 通過記録を取る実行、最初の mutant の子、mutant なしでの実行の3回
    let runs = fs::read_to_string(project.marks().join("runs")).expect("読める");
    assert_eq!(runs.lines().count(), 3, "{}", run.stdout);
}

#[test]
fn a_test_after_one_that_fails_when_repeated_still_runs_and_kills_the_mutant() {
    let project = source_project("twice", TWICE).tests(
        "Fill",
        &(filling_test("\\twice(2)")
            + "#[Test]\nfunction b_checks(): void { assert_eq(4, \\twice(2)); }\n"),
    );
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "killed", "{}{}", run.stdout, run.stderr);
    assert_eq!(twice["killed_by"], "T\\Fill\\b_checks", "{}", run.stdout);
}

#[test]
fn a_test_that_does_not_reach_the_operator_in_the_child_is_shown_on_its_survived_mutant() {
    let project = source_project(
        "cached",
        "<?php\nfunction twice($n) {\n    return $n + $n;\n}\nfunction cached_twice($n) {\n    static $memo = [];\n    if (!isset($memo[$n])) {\n        $memo[$n] = twice($n);\n    }\n    return $memo[$n];\n}\nfunction same($n) {\n    return $n + 0;\n}\n",
    )
    .tests(
        "Cache",
        "#[Test]\nfunction caches(): void { \\same(1); assert_eq(8, \\cached_twice(4)); }\n",
    );
    let run = project.mutate(&["src/cached.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "survived", "{}", run.stdout);
    assert_eq!(
        twice["tests_not_reaching"],
        serde_json::json!(["T\\Cache\\caches"]),
        "{}",
        run.stdout
    );
    assert_eq!(twice["tests_not_reaching_total"], 1, "{}", run.stdout);
    let same = run.mutant_of("same");
    assert_eq!(same["status"], "survived", "{}", run.stdout);
    assert!(same.get("tests_not_reaching").is_none(), "{same}");
    assert!(same.get("tests_not_reaching_total").is_none(), "{same}");
}

#[test]
fn a_test_that_does_not_pass_the_line_of_a_mutant_is_run_only_in_the_pass_record_run() {
    let project = source_project("twice", TWICE).tests(
        "Two",
        "#[Test]\nfunction a_checks(): void { assert_eq(4, \\twice(2)); }\n\
         #[Test]\nfunction b_other(): void { file_put_contents(getenv('MARKS') . '/runs', \"x\\n\", FILE_APPEND); assert_true(true); }\n",
    );
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    assert_eq!(run.mutant_of("twice")["status"], "killed", "{}", run.stdout);
    let runs = fs::read_to_string(project.marks().join("runs")).expect("読める");
    assert_eq!(runs.lines().count(), 1, "{}", run.stdout);
}

#[test]
fn a_parent_recreated_in_the_pass_record_run_is_started_again_and_runs_the_tests_before_it() {
    // a_sets が静的プロパティに入れた値は、b_exits で作り直した親には無い。起動し直した親は a_sets を実行
    // するので、その子の c_checks には見える。d_once は2回目に実行されると(どのプロセスでも)exit() を呼ぶので、
    // 起動し直しの中で親を止め、2回目に失敗するテストになる
    let project = child_project()
        .file("src/twice.php", TWICE)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\nrequire __DIR__ . '/../src/twice.php';\n{CHILD_HELPERS}"
            ),
        )
        .tests(
            "Restart",
            "final class Box { public static int $value = 0; }\n\
             #[Test]\nfunction a_sets(): void { Box::$value = 7; assert_true(true); }\n\
             #[Test]\nfunction b_exits(): void { exit(3); }\n\
             #[Test]\nfunction c_checks(): void { if (\\in_child() && Box::$value === 7) { file_put_contents(getenv('MARKS') . '/saw-a', ''); } assert_eq(4, \\twice(2)); }\n\
             #[Test]\nfunction d_once(): void { $ran = getenv('MARKS') . '/d-ran'; if (file_exists($ran)) { exit(4); } touch($ran); assert_true(true); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Restart\\b_exits".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        marks_named(&project, "saw-"),
        vec!["saw-a".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    let repeated = run.repeated();
    assert_eq!(repeated.len(), 1, "{}", run.stdout);
    assert_eq!(repeated[0]["id"], "T\\Restart\\d_once");
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        1,
        "{}",
        run.stdout
    );
}

#[test]
fn a_running_child_of_another_parent_ends_after_its_current_test_once_the_mutant_is_killed() {
    // A のテストは、B の子が1件目を始めるのを待ってから印 stop-a を書き、mutant で失敗する。B の1件目は、子の
    // 中で印 stop-a ができるのを待ってから 1 秒眠る(その間に A で killed が決まる)。B の2件目は、子の中で実行
    // されたら印 stop-b を書く(どのテストも、通過記録を取る実行で mutant の演算子を実行する)
    let project = child_project()
        .tests(
            "A",
            "#[Test]\nfunction kills(): void {\n\
             $flag = \\flag();\n\
             if (\\in_child() && $flag !== 2) {\n\
                 $until = microtime(true) + 10;\n\
                 while (!file_exists(getenv('MARKS') . '/waiting-b') && microtime(true) < $until) { usleep(1000); }\n\
                 touch(getenv('MARKS') . '/stop-a');\n\
             }\n\
             assert_eq(2, $flag);\n}\n",
        )
        .tests(
            "B",
            "#[Test]\nfunction a_waits(): void {\n\
             $flag = \\flag();\n\
             // 通過記録を取る実行で 0.3 秒かかるので、子の中での上限は約 3 秒になる\n\
             if (!\\in_child()) { usleep(300000); }\n\
             if (\\in_child() && $flag !== 2) {\n\
                 touch(getenv('MARKS') . '/waiting-b');\n\
                 $until = microtime(true) + 10;\n\
                 while (!file_exists(getenv('MARKS') . '/stop-a') && microtime(true) < $until) { usleep(1000); }\n\
                 sleep(1);\n\
             }\n\
             assert_true(true);\n}\n\
             #[Test]\nfunction b_marks(): void { $flag = \\flag(); if (\\in_child() && $flag !== 2) { touch(getenv('MARKS') . '/stop-b'); } assert_true(true); }\n",
        );
    let run = project.mutate(&["--workers", "2", "--verbose"]);
    let flag = run.mutant_of("flag");
    assert_eq!(flag["status"], "killed", "{}{}", run.stdout, run.stderr);
    assert_eq!(flag["tests_total"], 3, "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "stop-"),
        vec!["stop-a".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_parent_that_ends_while_mutants_run_stops_the_run_without_starting_it_again() {
    // mutant を有効にした子の中でだけ、テストが自分の親を止める
    let project = child_project()
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\n{CHILD_HELPERS}\
                 function parent_pid(): int {{ $stat = (string) file_get_contents('/proc/self/stat'); return (int) explode(' ', substr($stat, strrpos($stat, ')') + 2))[1]; }}\n"
            ),
        )
        .tests(
            "Kill",
            "#[Test]\nfunction kills(): void { if (\\flag() !== 2) { exec('kill -9 ' . \\parent_pid()); usleep(200000); } assert_true(true); }\n",
        );
    let run = project.mutate(&["--workers", "1"]);
    run.assert_error("internal");
    assert_eq!(
        marks_named(&project, "bootstrap-").len(),
        1,
        "{}",
        run.stderr
    );
}

/// `if ($x > 10 && $y * 2 > 100)` を持つ関数。
const GUARD: &str = "<?php\nfunction guard($x, $y) {\n    if ($x > 10 && $y * 2 > 100) {\n        return true;\n    }\n    return false;\n}\n";

#[test]
fn a_mutant_whose_operator_no_test_runs_is_survived_and_unexecuted_and_not_no_tests() {
    let project = source_project("guard", GUARD).tests(
        "Guard",
        "#[Test]\nfunction small(): void { assert_false(\\guard(1, 1)); }\n",
    );
    let run = project.mutate(&["src/guard.php", "--verbose"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    let times = mutants
        .iter()
        .find(|m| m["original"] == "$y * 2")
        .expect("* の mutant");
    assert_eq!(times["status"], "survived", "{times}");
    assert_eq!(times["unexecuted"], true, "{times}");
    let compared: Vec<&&Value> = mutants
        .iter()
        .filter(|m| m["original"] == "$x > 10")
        .collect();
    assert!(!compared.is_empty(), "{}", run.stdout);
    for mutant in compared {
        assert_eq!(mutant["unexecuted"], false, "{mutant}");
    }
    assert!(
        mutants.iter().all(|m| m["status"] != "no_tests"),
        "{}",
        run.stdout
    );
}

#[test]
fn each_test_in_a_child_gets_its_own_time_limit() {
    // a_slow は通過記録を取る実行で約 0.5 秒(上限は約 5.1 秒)、b_quick は数ミリ秒(最後の実行し直しの上限は
    // 下限の 3 秒)。mutant を有効にすると b_quick だけが 3.5 秒かかる。上限をテストごとの上限の合計にすると、
    // b_quick は合計の中に収まってしまう
    let project = source_project("inc", "<?php\nfunction inc($n) {\n    return $n + 1;\n}\n").tests(
        "Limit",
        "#[Test]\nfunction a_slow(): void { usleep(500000); \\inc(1); assert_true(true); }\n\
         #[Test]\nfunction b_quick(): void { if (\\inc(1) !== 2) { usleep(3500000); } assert_true(true); }\n",
    );
    let run = project.mutate(&["src/inc.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "killed", "{}", run.stdout);
    assert_eq!(mutants[0]["killed_kind"], "timeout", "{}", run.stdout);
    assert_eq!(
        mutants[0]["killed_by"], "T\\Limit\\b_quick",
        "{}",
        run.stdout
    );
}

/// 静的プロパティに値を入れて `touch` を呼ぶテストと、`touch` を呼んでから静的プロパティが初期値であることを
/// 検証するテスト(どちらも `touch` の結果は検証しない)。`tests` は、テストファイルの中身。
fn touching_project(tests: &str) -> Project {
    source_project(
        "touch",
        "<?php\nfunction touch_it($n) {\n    return $n + 1;\n}\n",
    )
    .tests(
        "Iso",
        &format!("final class Box {{ public static int $value = 0; }}\n{tests}"),
    )
}

#[test]
fn an_isolated_test_does_not_see_what_an_earlier_test_of_its_file_left_while_mutants_run() {
    let project = touching_project(
        "#[Test]\nfunction a_sets(): void { Box::$value = 5; \\touch_it(1); assert_true(true); }\n\
         #[Test]\n#[Isolated]\nfunction b_isolated(): void { \\touch_it(1); assert_eq(0, Box::$value); }\n",
    );
    let run = project.mutate(&["src/touch.php", "--verbose"]);
    // #[Isolated] のテストは、通過記録を取る実行で成功して mutant のテストになり、mutant の実行でも、
    // mutant なしでの実行でも、前のテストが入れた値を読まない
    assert!(
        run.of_type("test").is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["tests_failed"], 0, "{}", run.stdout);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "survived", "{}", run.stdout);
    assert_eq!(mutants[0]["unexecuted"], false, "{}", run.stdout);
}

#[test]
fn a_test_after_an_isolated_one_does_not_see_what_the_isolated_test_left() {
    let project = touching_project(
        "#[Test]\n#[Isolated]\nfunction a_isolated_sets(): void { Box::$value = 5; \\touch_it(1); assert_true(true); }\n\
         #[Test]\nfunction b_after(): void { \\touch_it(1); assert_eq(0, Box::$value); }\n",
    );
    let run = project.mutate(&["src/touch.php", "--verbose"]);
    assert!(
        run.of_type("test").is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["tests_failed"], 0, "{}", run.stdout);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "survived", "{}", run.stdout);
}

#[test]
fn the_tests_after_one_whose_boundary_asks_for_a_new_worker_still_run_with_the_mutant() {
    // a_breaks は、準備ファイルが置いたエラーハンドラを含めて全て外す。結果は成功のまま、テストの境界が
    // ワーカーの作り直しを求める
    let project = source_project("inc", "<?php\nfunction inc($n) {\n    return $n + 1;\n}\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/inc.php';\nset_error_handler(static fn (): bool => false);\n",
        )
        .tests(
            "Break",
            "#[Test]\nfunction a_breaks(): void { \\inc(1); while (get_error_handler() !== null) { restore_error_handler(); } assert_true(true); }\n\
             #[Test]\nfunction b_checks(): void { assert_eq(2, \\inc(1)); }\n",
        );
    let run = project.mutate(&["src/inc.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "killed", "{}", run.stdout);
    assert_eq!(
        mutants[0]["killed_by"], "T\\Break\\b_checks",
        "{}",
        run.stdout
    );
}

#[test]
fn an_isolated_test_that_ends_its_child_does_not_start_the_parent_of_its_file_again() {
    // b_exits は、テストを実行していない親の子で exit() を呼ぶ。止まったのはその子で、ファイルを配られた親は
    // 止まっていないので、起動し直さない(準備ファイルを読み込むのは、その2つの親だけ)
    let project = source_project("twice", TWICE).tests(
        "Iso",
        "#[Test]\nfunction a_checks(): void { assert_eq(4, \\twice(2)); }\n\
         #[Test]\n#[Isolated]\nfunction b_exits(): void { exit(3); }\n",
    );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Iso\\b_exits".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.mutant_of("twice")["status"], "killed", "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "bootstrap-").len(),
        2,
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn the_cases_after_one_of_an_isolated_test_whose_boundary_asks_for_a_new_worker_still_run() {
    // 組 a は、準備ファイルが置いたエラーハンドラを含めて全て外す。結果は成功のまま、テストの境界がワーカーの
    // 作り直しを求める。組 b は失敗する
    let project = source_project("inc", "<?php\nfunction inc($n) {\n    return $n + 1;\n}\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/inc.php';\nset_error_handler(static fn (): bool => false);\n",
        )
        .tests(
            "Break",
            "#[Test]\n#[Isolated]\n#[Cases(['a' => [true], 'b' => [false]])]\nfunction each(bool $breaks): void { \\inc(1); if ($breaks) { while (get_error_handler() !== null) { restore_error_handler(); } } assert_true($breaks); }\n",
        );
    let failed = vec!["T\\Break\\each[b]".to_owned()];
    assert_eq!(failed_in_run(&project), failed);
    let run = project.mutate(&["src/inc.php", "--verbose"]);
    assert_eq!(run.failed_tests(), failed, "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_parent_without_tests_run_that_has_a_connection_is_started_again_after_an_isolated_child_ends_in_the_pass_record_run()
 {
    // 準備ファイルが接続を開いて残す。組 a は、テストを実行していない親の子で exit() を呼ぶので、その親は
    // 起動し直され、組 b はその新しい親の子で実行される。準備ファイルを読み込むのは、ファイルを配られた親と、
    // テストを実行していない親の2回(起動し直しの分で 3回)
    let server = Server::new();
    let project = crashing_project(&server, true, "").tests(
        "Crash",
        "#[Test]\n#[Isolated]\n#[Cases(['a' => [true], 'b' => [false]])]\nfunction each(bool $exits): void { if ($exits) { exit(3); } assert_eq(2, \\step(1)); }\n",
    );
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Crash\\each[a]".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.mutant_of("step")["status"], "killed", "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "bootstrap-").len(),
        3,
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn the_cases_from_function_and_each_case_of_an_isolated_test_get_their_own_limit_in_the_pass_record_run()
 {
    // 組を返す関数と組の本体は、それぞれ 0.7 秒かかる。どちらも上限(1 秒)の中だが、合わせると超える
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Rows",
            "function rows(): array { usleep(700000); return ['a' => [1]]; }\n\
             #[Test]\n#[Isolated]\n#[CasesFrom('rows')]\nfunction slow(int $n): void { usleep(700000); assert_eq(1, $n); }\n",
        );
    assert_eq!(failed_in_run(&project), Vec::<String>::new());
    let run = project.mutate(&[]);
    assert!(
        run.failed_tests().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn every_case_of_a_cases_from_test_whose_function_stops_a_parent_started_again_fails_when_repeated()
{
    // a_exits が親を止めるので、親を起動し直す。b_rows の組を返す関数は、2回目の呼び出し(起動し直した親での
    // 呼び出し)でだけ exit() を呼び、組の一覧が届く前に親を止める
    let project = source_project("twice", TWICE).tests(
        "Rows",
        "function rows(): array { $calls = getenv('MARKS') . '/calls'; file_put_contents($calls, \"x\\n\", FILE_APPEND); if (count(file($calls)) === 2) { exit(4); } return ['a' => [1], 'b' => [2]]; }\n\
         #[Test]\nfunction a_exits(): void { exit(3); }\n\
         #[Test]\n#[CasesFrom('rows')]\nfunction b_rows(int $n): void { assert_eq(2 * $n, \\twice($n)); }\n",
    );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Rows\\a_exits".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    let mut repeated: Vec<&str> = run
        .repeated()
        .iter()
        .map(|t| t["id"].as_str().expect("文字列"))
        .collect();
    repeated.sort_unstable();
    assert_eq!(
        repeated,
        vec!["T\\Rows\\b_rows[a]", "T\\Rows\\b_rows[b]"],
        "{}",
        run.stdout
    );
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        2,
        "{}",
        run.stdout
    );
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "survived", "{}", run.stdout);
    assert_eq!(twice["unexecuted"], true, "{}", run.stdout);
}

#[test]
fn a_parent_recreated_by_a_cases_from_function_that_times_out_is_started_again_and_runs_the_tests_before_it()
 {
    // b_rows の組を返す関数は上限時間(1 秒)を超えるので、親は作り直される。a_sets が静的プロパティに入れた値は、
    // 作り直した親には無い。起動し直した親は a_sets を実行するので、その子の c_checks には見える
    let project = child_project()
        .file("src/twice.php", TWICE)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\nrequire __DIR__ . '/../src/twice.php';\n{CHILD_HELPERS}"
            ),
        )
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Slow",
            "final class Box { public static int $value = 0; }\n\
             function rows(): array { usleep(2000000); return ['a' => [1]]; }\n\
             #[Test]\nfunction a_sets(): void { Box::$value = 7; assert_true(true); }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction b_rows(int $n): void { assert_true(true); }\n\
             #[Test]\nfunction c_checks(): void { if (\\in_child() && Box::$value === 7) { file_put_contents(getenv('MARKS') . '/saw-a', ''); } assert_eq(4, \\twice(2)); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Slow\\b_rows".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.mutant_of("twice")["status"], "killed", "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "saw-"),
        vec!["saw-a".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn every_case_of_a_cases_from_test_whose_function_times_out_in_a_parent_started_again_fails_when_repeated()
 {
    // a_exits が親を止めるので、親を起動し直す。b_rows の組を返す関数は、2回目の呼び出し(起動し直した親での
    // 呼び出し)でだけ上限時間(1 秒)を超え、組の一覧が届く前に親を止める
    let project = source_project("twice", TWICE)
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Rows",
            "function rows(): array { $calls = getenv('MARKS') . '/calls'; file_put_contents($calls, \"x\\n\", FILE_APPEND); if (count(file($calls)) === 2) { usleep(2000000); } return ['a' => [1], 'b' => [2]]; }\n\
             #[Test]\nfunction a_exits(): void { exit(3); }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction b_rows(int $n): void { assert_eq(2 * $n, \\twice($n)); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    let mut repeated: Vec<&str> = run
        .repeated()
        .iter()
        .map(|t| t["id"].as_str().expect("文字列"))
        .collect();
    repeated.sort_unstable();
    assert_eq!(
        repeated,
        vec!["T\\Rows\\b_rows[a]", "T\\Rows\\b_rows[b]"],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        run.mutant_of("twice")["status"],
        "survived",
        "{}",
        run.stdout
    );
}

#[test]
fn a_parent_recreated_to_load_a_file_again_after_a_destructor_stopped_its_loading_is_started_again()
{
    // 境界の回収を省くので、A の b_leaves が残した循環参照は、B の読み込みの間の回収で壊され、そのデストラクタが
    // 投げた例外で読み込みが止まる。本体は新しいワーカーで B を読み込み直すので、その親は a_sets を実行して
    // いない。起動し直した親は a_sets を実行するので、その子の B\checks には a_sets が入れた値が見える
    let project = child_project()
        .file("src/twice.php", TWICE)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\nrequire __DIR__ . '/../src/twice.php';\n{CHILD_HELPERS}"
            ),
        )
        .tests(
            "A",
            "final class Box { public static int $value = 0; }\n\
             final class Loop { public ?Loop $self = null; public function __construct() { $this->self = $this; } public function __destruct() { throw new \\RuntimeException('loop'); } }\n\
             #[Test]\nfunction a_sets(): void { Box::$value = 7; assert_true(true); }\n\
             #[Test]\nfunction b_leaves(): void { new Loop(); assert_true(true); }\n",
        )
        .tests(
            "B",
            "for ($i = 0; $i < 30000; $i++) { $o = new \\stdClass(); $o->self = $o; unset($o); }\n\
             #[Test]\nfunction checks(): void { if (\\in_child() && \\T\\A\\Box::$value === 7) { file_put_contents(getenv('MARKS') . '/saw-a', ''); } assert_eq(4, \\twice(2)); }\n",
        );
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command
        .args([
            "mutate",
            "--format",
            "jsonl",
            "src/twice.php",
            "--workers",
            "1",
            "--verbose",
        ])
        .env("PTEST_COLLECT_LIMITS", "0:0:1");
    let run = project.execute(command);
    assert_eq!(run.mutant_of("twice")["status"], "killed", "{}", run.stdout);
    // 読み込みを止めたのは b_leaves が残したものなので、起動し直した親は b_leaves を実行しない。b_leaves は、
    // 通過記録を取る実行の失敗として1回だけ出る
    assert!(run.repeated().is_empty(), "{}", run.stdout);
    let leaves: Vec<&Value> = run
        .of_type("test")
        .into_iter()
        .filter(|t| t["id"] == "T\\A\\b_leaves")
        .collect();
    assert_eq!(leaves.len(), 1, "{}", run.stdout);
    assert_eq!(leaves[0]["status"], "failed", "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "saw-"),
        vec!["saw-a".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

/// 失敗した `test` の行の (ID, 最初の失敗の種別)。ID の順。
fn failure_kinds(run: &Run) -> Vec<(String, String)> {
    let mut kinds: Vec<(String, String)> = run
        .of_type("test")
        .iter()
        .filter(|t| t["status"] == "failed")
        .map(|t| {
            (
                t["id"].as_str().expect("文字列").to_owned(),
                t["failures"][0]["kind"]
                    .as_str()
                    .expect("文字列")
                    .to_owned(),
            )
        })
        .collect();
    kinds.sort();
    kinds
}

#[test]
fn a_cases_from_function_of_an_isolated_test_that_times_out_fails_as_in_run() {
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Rows",
            "function rows(): array { usleep(2000000); return ['a' => [1]]; }\n\
             #[Test]\n#[Isolated]\n#[CasesFrom('rows')]\nfunction slow(int $n): void { assert_eq(1, $n); }\n",
        );
    let expected = vec![("T\\Rows\\slow".to_owned(), "data".to_owned())];
    assert_eq!(
        failure_kinds(&project.command(&["run", "--format", "jsonl"])),
        expected
    );
    let run = project.mutate(&[]);
    assert_eq!(
        failure_kinds(&run),
        expected,
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_cases_from_function_of_an_isolated_test_that_times_out_when_called_again_fails_as_in_run() {
    // 組 a は exit() を呼ぶので、残りの組は関数を呼び直して続ける。関数は、2回目の呼び出しでだけ上限時間
    // (1 秒)を超える
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Rows",
            "function rows(): array { $calls = getenv('MARKS') . '/calls'; file_put_contents($calls, \"x\\n\", FILE_APPEND); if (count(file($calls)) === 2) { usleep(2000000); } return ['a' => [true], 'b' => [false]]; }\n\
             #[Test]\n#[Isolated]\n#[CasesFrom('rows')]\nfunction each(bool $exits): void { if ($exits) { exit(3); } assert_true(true); }\n",
        );
    let in_run = failure_kinds(&project.command(&["run", "--format", "jsonl"]));
    assert_eq!(
        in_run,
        vec![
            ("T\\Rows\\each[a]".to_owned(), "crash".to_owned()),
            ("T\\Rows\\each[b]".to_owned(), "data".to_owned()),
        ]
    );
    fs::remove_file(project.marks().join("calls")).expect("消せる");
    let run = project.mutate(&[]);
    assert_eq!(failure_kinds(&run), in_run, "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_file_that_loaded_and_failed_to_load_again_after_its_test_stopped_the_parent_is_loaded_in_the_restart()
 {
    // B は読み込みの間に A の関数を呼ぶ。b2 が親を止めると、新しいワーカーは A を読み込まずに B を読み込み直す
    // ので失敗する。B は通過記録を取る実行で読み込めて、b1 が成功したので、起動し直した親は B を読み込む
    let project = source_project("twice", TWICE)
        .tests(
            "A",
            "function helper(): int { return 1; }\n#[Test]\nfunction a(): void { assert_true(true); }\n",
        )
        .tests(
            "B",
            "\\T\\A\\helper();\n\
             #[Test]\nfunction b1(): void { assert_eq(4, \\twice(2)); }\n\
             #[Test]\nfunction b2(): void { exit(3); }\n\
             #[Test]\nfunction b3(): void { assert_true(true); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert!(
        run.of_type("error").is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.mutant_of("twice")["status"], "killed", "{}", run.stdout);
}

#[test]
fn a_test_that_failed_in_the_pass_record_run_is_not_also_output_as_failing_when_repeated_when_its_file_fails_to_load()
 {
    // 起動し直した親では、a_defines が残した値のために B を読み込めない。B の y_crashes は、通過記録を取る
    // 実行で失敗として出たので、2回目に失敗するテストとしては出ない。成功していた z_checks だけが出る
    let project = source_project("twice", TWICE)
        .tests(
            "A",
            "#[Test]\nfunction a_defines(): void { $GLOBALS['poison'] = true; assert_true(true); }\n\
             #[Test]\nfunction x_crashes(): void { exit(3); }\n",
        )
        .tests(
            "B",
            "if (isset($GLOBALS['poison'])) { throw new \\RuntimeException('poisoned'); }\n\
             #[Test]\nfunction y_crashes(): void { exit(4); }\n\
             #[Test]\nfunction z_checks(): void { assert_eq(4, \\twice(2)); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\A\\x_crashes".to_owned(), "T\\B\\y_crashes".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    let repeated: Vec<&Value> = run.repeated();
    assert_eq!(repeated.len(), 1, "{}", run.stdout);
    assert_eq!(repeated[0]["id"], "T\\B\\z_checks", "{}", run.stdout);
    assert_eq!(run.summary()["tests_failed"], 2, "{}", run.stdout);
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        1,
        "{}",
        run.stdout
    );
}

/// 境界の回収を省かせて(`PTEST_COLLECT_LIMITS=0:0:1`)、`--workers 1` で `src/twice.php` の mutant を実行する。
/// A の b_leaves は、デストラクタが `destructor` を実行する循環参照を残す。c_checks は `twice` を検証する。
/// `more` は、A の後ろに置くテストファイル(無ければ空)。
fn leaving_garbage_run(destructor: &str, more: &str) -> Run {
    let mut project = child_project().file("src/twice.php", TWICE).file(
        "tests/bootstrap.php",
        &format!("<?php\nrequire __DIR__ . '/../src/twice.php';\n{CHILD_HELPERS}"),
    );
    project = project.tests(
        "A",
        &format!(
            "final class Loop {{ public ?Loop $self = null; public function __construct() {{ $this->self = $this; }} public function __destruct() {{ {destructor} }} }}\n\
             #[Test]\nfunction a_first(): void {{ assert_true(true); }}\n\
             #[Test]\nfunction b_leaves(): void {{ new Loop(); assert_true(true); }}\n\
             #[Test]\nfunction c_checks(): void {{ assert_eq(4, \\twice(2)); }}\n\
             #[Test]\nfunction d_plain(): void {{ assert_true(true); }}\n"
        ),
    );
    if !more.is_empty() {
        project = project.tests("B", more);
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command
        .args([
            "mutate",
            "--format",
            "jsonl",
            "src/twice.php",
            "--workers",
            "1",
            "--verbose",
        ])
        .env("PTEST_COLLECT_LIMITS", "0:0:1");
    project.execute(command)
}

impl Run {
    /// fails_when_repeated の行のテストの ID。
    fn repeated_ids(&self) -> Vec<String> {
        self.repeated()
            .iter()
            .map(|t| t["id"].as_str().expect("文字列").to_owned())
            .collect()
    }
}

#[test]
fn a_destructor_left_while_collections_are_skipped_that_stops_the_next_load_in_a_restart_blames_no_later_test()
 {
    // B の読み込みの間の回収で、b_leaves が残した循環参照のデストラクタが例外を投げて、読み込みが止まる。
    // 起動し直した親は境界の回収を省かないので、デストラクタは b_leaves の境界で動き、後のテストを止めた
    // テストにしない
    let run = leaving_garbage_run(
        "throw new \\RuntimeException('loop');",
        "for ($i = 0; $i < 30000; $i++) { $o = new \\stdClass(); $o->self = $o; unset($o); }\n\
         #[Test]\nfunction checks(): void { assert_true(true); }\n",
    );
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "killed", "{}{}", run.stdout, run.stderr);
    assert_eq!(twice["killed_by"], "T\\A\\c_checks", "{}", run.stdout);
    assert!(
        !run.repeated_ids().contains(&"T\\A\\c_checks".to_owned()),
        "{}",
        run.stdout
    );
}

#[test]
fn a_destructor_left_while_collections_are_skipped_that_exits_in_the_last_collection_of_a_restart_blames_no_later_test()
 {
    let run = leaving_garbage_run("exit(3);", "");
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "killed", "{}{}", run.stdout, run.stderr);
    assert_eq!(twice["killed_by"], "T\\A\\c_checks", "{}", run.stdout);
    assert!(
        !run.repeated_ids().contains(&"T\\A\\c_checks".to_owned()),
        "{}",
        run.stdout
    );
}

/// 境界の回収を省かせて(`PTEST_COLLECT_LIMITS=0:0:1`)、`--workers 1` で `src/twice.php` の mutant を実行する。
/// 最後のテスト b_leaves は、デストラクタが `twice` の結果を検証する循環参照を残す(`twice` を呼ぶのは
/// そのデストラクタだけ)。
fn destructor_checking_run() -> Run {
    let project = source_project("twice", TWICE).tests(
        "A",
        "final class Loop { public ?Loop $self = null; public function __construct() { $this->self = $this; } public function __destruct() { assert_eq(4, \\twice(2)); } }\n\
         #[Test]\nfunction a_first(): void { assert_true(true); }\n\
         #[Test]\nfunction b_leaves(): void { new Loop(); assert_true(true); }\n",
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command
        .args([
            "mutate",
            "--format",
            "jsonl",
            "src/twice.php",
            "--workers",
            "1",
            "--verbose",
        ])
        .env("PTEST_COLLECT_LIMITS", "0:0:1");
    project.execute(command)
}

#[test]
fn a_mutant_only_a_destructor_run_in_the_last_skipped_collection_reaches_is_run() {
    let run = destructor_checking_run();
    let twice = run.mutant_of("twice");
    assert_eq!(twice["unexecuted"], false, "{}{}", run.stdout, run.stderr);
    assert_eq!(twice["status"], "killed", "{}", run.stdout);
    assert_eq!(twice["killed_by"], "T\\A\\b_leaves", "{}", run.stdout);
}

/// ptest の拡張を読み込んでいない php(設定の `php` が `php`)で、`extension` に `path` を書いた [`adding_project`]。
fn adding_project_with_extension_file(path: &str) -> Project {
    adding_project().file(
        "ptest.toml",
        &format!("php = \"php\"\nbootstrap = \"tests/bootstrap.php\"\nextension = '{path}'\n"),
    )
}

#[test]
fn extension_file_of_the_config_is_loaded_into_the_workers_of_mutate() {
    let absolute = support::extension().display().to_string();
    for path in [absolute.as_str(), ".ptest/ext/ptest.so"] {
        let project = adding_project_with_extension_file(path).tests(
            "Alone",
            "#[Test, Isolated]\nfunction adds_alone(): void { assert_eq(5, \\add(2, 3)); }\n",
        );
        let placed = project.root().join(".ptest/ext");
        fs::create_dir_all(&placed).expect("作れる");
        fs::copy(support::extension(), placed.join("ptest.so")).expect("写せる");

        let run = project.mutate(&[]);

        assert_eq!(run.code, Some(0), "{path}: {}{}", run.stdout, run.stderr);
        assert_eq!(run.summary()["killed"], 1, "{path}: {}", run.stdout);
    }
}

#[test]
fn missing_extension_file_stops_mutate_before_it_naming_the_path() {
    let run = adding_project_with_extension_file("missing/ptest.so").mutate(&[]);

    assert_eq!(run.code, Some(2), "{}{}", run.stdout, run.stderr);
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
    assert!(run.of_type("mutant").is_empty(), "{}", run.stdout);
    assert!(
        run.of_type("error").iter().any(|l| l["message"]
            .as_str()
            .is_some_and(|m| m.contains("missing/ptest.so"))),
        "{}",
        run.stdout
    );
}
