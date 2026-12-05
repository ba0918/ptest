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
    /// 単独で失敗したテストの ID(並べたもの)。
    fn failed_alone(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .of_type("test")
            .iter()
            .map(|t| t["id"].as_str().expect("文字列").to_owned())
            .collect();
        ids.sort();
        ids
    }
}

#[test]
fn a_test_that_reads_what_an_earlier_test_left_fails_alone_in_mutate_and_passes_in_run() {
    let project = marked_project().tests(
        "State",
        "final class Box { public static int $value = 0; }\n\
         #[Test]\nfunction a_sets(): void { Box::$value = 5; assert_eq(5, Box::$value); }\n\
         #[Test]\nfunction b_reads(): void { assert_eq(5, Box::$value); }\n",
    );
    assert_eq!(failed_in_run(&project), Vec::<String>::new());
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_alone(), vec!["T\\State\\b_reads".to_owned()]);
    let line = run.of_type("test")[0];
    assert_eq!(line["status"], "failed");
    assert_eq!(line["failures"][0]["kind"], "assertion");
    assert_eq!(run.summary()["tests_failed_alone"], 1);
}

#[test]
fn a_test_that_checks_a_static_property_is_initial_passes_after_one_that_sets_it() {
    let project = marked_project().tests(
        "State",
        "final class Box { public static int $value = 0; }\n\
         #[Test]\nfunction a_sets(): void { Box::$value = 5; assert_eq(5, Box::$value); }\n\
         #[Test]\nfunction b_initial(): void {\n\
             file_put_contents(getenv('MARKS') . '/ran-b', '');\n\
             assert_eq(0, Box::$value);\n}\n",
    );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
    assert_eq!(marks_named(&project, "ran-"), vec!["ran-b".to_owned()]);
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

// ---- fork での実行と、単独での実行 ----

/// 準備ファイルと `auto_prepend_file` が、shutdown 関数と、終わりまで残るオブジェクトのデストラクタで、
/// 目印 `<名前>-<pid>` を作るプロジェクト。
fn shutdown_project(body: &str) -> Project {
    let prepend = "<?php\n\
        register_shutdown_function(function () { file_put_contents(getenv('MARKS') . '/prepend-shutdown-' . getmypid(), ''); });\n\
        final class PrependKeeper { public function __destruct() { file_put_contents(getenv('MARKS') . '/prepend-destruct-' . getmypid(), ''); } }\n\
        $GLOBALS['prepend_keeper'] = new PrependKeeper();\n";
    let project = marked_project();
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
            "<?php\n\
             file_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\n\
             register_shutdown_function(function () { file_put_contents(getenv('MARKS') . '/shutdown-' . getmypid(), ''); });\n\
             final class Keeper { public function __destruct() { file_put_contents(getenv('MARKS') . '/destruct-' . getmypid(), ''); } }\n\
             $GLOBALS['keeper'] = new Keeper();\n",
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

/// テストの子の pid を、目印 `child-<pid>` で残すコード。
const MARK_CHILD: &str = "file_put_contents(getenv('MARKS') . '/child-' . getmypid(), '');";

#[test]
fn shutdown_functions_and_destructors_of_the_parent_never_run_in_a_child_however_it_ends() {
    let project = shutdown_project(&format!(
        "#[Test]\nfunction passes(): void {{ {MARK_CHILD} register_shutdown_function(function () {{ file_put_contents(getenv('MARKS') . '/test-shutdown-' . getmypid(), ''); }}); assert_true(true); }}\n\
         #[Test]\nfunction dies(): void {{ {MARK_CHILD} \\undefined_function_here(); }}\n\
         #[Test]\nfunction exits(): void {{ {MARK_CHILD} exit(3); }}\n"
    ));
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let children: Vec<String> = marks_named(&project, "child-")
        .iter()
        .map(|name| name.trim_start_matches("child-").to_owned())
        .collect();
    assert_eq!(children.len(), 3, "{children:?}");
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
    assert_eq!(
        run.failed_alone(),
        vec!["T\\Ends\\dies".to_owned(), "T\\Ends\\exits".to_owned()]
    );
    // 親は終わるときに、自分の shutdown 関数を実行する
    assert!(!marks_named(&project, "shutdown-").is_empty());
}

#[test]
fn a_class_the_parent_did_not_use_is_loaded_in_the_child_when_used() {
    let project = marked_project()
        .file(
            "tests/bootstrap.php",
            "<?php\nspl_autoload_register(function ($class) { if ($class === 'Later') { require __DIR__ . '/Later.inc'; } });\n",
        )
        .file("tests/Later.inc", "<?php\nfinal class Later { public const V = 7; }\n")
        .tests(
            "Lazy",
            "#[Test]\nfunction loads_on_use(): void { assert_false(class_exists('Later', false)); assert_eq(7, \\Later::V); }\n",
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
}

#[test]
fn cleanup_runs_in_the_child_before_the_result_and_its_failure_is_reported() {
    let project = marked_project().tests(
        "Clean",
        "#[Test]\nfunction cleans(): void { \\Ptest\\cleanup(function () { throw new \\RuntimeException('cleanup broke'); }); assert_true(true); }\n",
    );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let line = run.of_type("test")[0];
    assert_eq!(line["failures"][0]["kind"], "cleanup", "{line}");
}

#[test]
fn an_isolated_test_runs_in_a_child_without_starting_a_new_process() {
    let body = |isolated: &str| {
        format!(
            "#[Test]{isolated}\nfunction one(): void {{ assert_true(true); }}\n#[Test]\nfunction two(): void {{ assert_true(true); }}\n"
        )
    };
    let plain = marked_project().tests("Iso", &body(""));
    let isolated = marked_project().tests("Iso", &body("\n#[Isolated]"));
    let run = plain.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let run = isolated.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        marks_named(&plain, "bootstrap-").len(),
        marks_named(&isolated, "bootstrap-").len()
    );
}

#[test]
fn cases_from_is_called_once_per_case_and_once_more_in_children_and_never_in_the_parent() {
    let project = marked_project().tests(
        "Rows",
        "function rows(): array { file_put_contents(getenv('MARKS') . '/rows-' . getmypid() . '-' . uniqid(), ''); return ['a' => [1], 'b' => [2], 'c' => [3]]; }\n\
         #[Test]\n#[CasesFrom('rows')]\nfunction positive(int $n): void { assert_true($n > 0); }\n",
    );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let calls = marks_named(&project, "rows-");
    assert_eq!(calls.len(), 4, "{calls:?}");
    let parents: Vec<String> = marks_named(&project, "bootstrap-")
        .iter()
        .map(|name| name.trim_start_matches("bootstrap-").to_owned())
        .collect();
    for call in &calls {
        let pid = call.split('-').nth(1).expect("pid");
        assert!(!parents.iter().any(|p| p == pid), "親で呼ばれた: {call}");
    }
}

#[test]
fn ptest_worker_of_a_child_is_its_parents_and_differs_between_tests_running_at_once() {
    let project = marked_project()
        .file(
            "tests/bootstrap.php",
            "<?php\nfile_put_contents(getenv('MARKS') . '/parent-' . getenv('PTEST_WORKER') . '-' . getmypid(), '');\n\
             function parent_pid(): int { $stat = (string) file_get_contents('/proc/self/stat'); return (int) explode(' ', substr($stat, strrpos($stat, ')') + 2))[1]; }\n\
             function mark_worker(): void { file_put_contents(getenv('MARKS') . '/worker-' . getenv('PTEST_WORKER') . '-' . parent_pid(), ''); }\n\
             function meet(string $me, string $other): void {\n\
                 file_put_contents(getenv('MARKS') . '/running-' . $me . '-' . getenv('PTEST_WORKER'), '');\n\
                 $until = microtime(true) + 10;\n\
                 while (glob(getenv('MARKS') . '/running-' . $other . '-*') === []) {\n\
                     if (microtime(true) > $until) { \\Ptest\\fail(\"{$other} が同時に実行されなかった\"); }\n\
                     usleep(1000);\n\
                 }\n\
             }\n",
        )
        .tests(
            "A",
            "#[Test]\nfunction a(): void { \\mark_worker(); \\meet('a', 'b'); assert_true(true); }\n",
        )
        .tests(
            "B",
            "#[Test]\nfunction b(): void { \\mark_worker(); \\meet('b', 'a'); assert_true(true); }\n",
        );
    let run = project.mutate(&["--workers", "2"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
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
fn tests_of_a_file_that_fails_to_load_and_a_test_whose_cases_from_throws_fail_alone() {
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
        run.failed_alone(),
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
fn filtering_mutants_by_path_or_id_still_runs_every_test_alone() {
    let project = adding_project().tests(
        "Other",
        &format!("#[Test]\nfunction elsewhere(): void {{ {MARK_CHILD} assert_true(true); }}\n"),
    );
    let run = project.mutate(&["src/math.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(marks_named(&project, "child-").len(), 1);
}

#[test]
fn tests_that_fail_alone_are_the_tests_that_fail_in_run_when_no_test_depends_on_another() {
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
            "#[Test]\nfunction asserts(): void { assert_eq(3, \\half(4)); }\n\
             #[Test]\nfunction throws(): void { throw new \\LogicException('x'); }\n\
             #[Test]\nfunction warns(): void { $a = []; $a['missing']; assert_true(true); }\n\
             #[Test]\nfunction nothing(): void { }\n\
             #[Test]\nfunction passes(): void { assert_eq(2, \\half(4)); }\n",
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_alone(), failed_in_run(&project));
    assert_eq!(run.failed_alone().len(), 4);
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
fn a_mutant_whose_line_only_tests_that_fail_alone_pass_is_excluded_tests_even_if_also_run_while_loading()
 {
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
fn a_test_that_does_not_end_times_out_alone_and_the_next_test_runs_in_the_same_parent() {
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Slow",
            &format!(
                "#[Test]\nfunction a_hangs(): void {{ while (true) {{ usleep(1000); }} }}\n#[Test]\nfunction b_next(): void {{ {MARK_CHILD} assert_true(true); }}\n"
            ),
        );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_alone(), vec!["T\\Slow\\a_hangs".to_owned()]);
    assert_eq!(run.of_type("test")[0]["failures"][0]["kind"], "timeout");
    assert_eq!(marks_named(&project, "child-").len(), 1);
    assert_eq!(marks_named(&project, "bootstrap-").len(), 1);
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
    // 準備ファイルが登録したシグナルハンドラの中で、親が子の終わりの後に動き続ける
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\n$parent = getmypid();\npcntl_async_signals(true);\npcntl_signal(SIGCHLD, function () use ($parent) {{ if (getmypid() === $parent) {{ {BUSY} }} }});\n"
            ),
        )
        .tests(
            "A",
            "#[Test]\nfunction a(): void { assert_true(true); }\n",
        );
    let started = Instant::now();
    let run = project.mutate(&[]);
    assert!(started.elapsed() < Duration::from_secs(20));
    run.assert_error("internal");
}

#[test]
fn tests_of_a_file_whose_loading_does_not_end_fail_alone_at_the_timeout() {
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
    assert_eq!(run.failed_alone(), vec!["T\\Slow\\a".to_owned()]);
    assert_eq!(run.of_type("test")[0]["failures"][0]["kind"], "load");
}

#[test]
fn a_test_that_closes_its_connection_and_keeps_running_fails_alone_without_waiting_for_it() {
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
    assert_eq!(run.failed_alone(), vec!["T\\Closing\\a_closes".to_owned()]);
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
    // 読めなかった子のテストは、単独で失敗したテストとして出さない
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
fn a_project_whose_mutants_are_all_killed_and_whose_tests_all_pass_alone_ends_with_zero() {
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
fn the_summary_counts_tests_failed_alone_and_at_most_the_workers_asked_for() {
    let project = source_project("arith", ARITH).tests(
        "Mixed",
        "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n\
         #[Test]\nfunction broken(): void { fail('no'); }\n\
         #[Test]\nfunction broken_too(): void { fail('no'); }\n",
    );
    let run = project.mutate(&["--workers", "2"]);
    let summary = run.summary();
    assert_eq!(summary["tests_failed_alone"], 2);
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
fn text_output_shows_the_survived_mutant_and_the_test_failed_alone() {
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
fn a_mutant_only_a_test_failing_alone_in_the_last_file_passes_is_excluded_tests_with_four_workers()
{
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
fn a_test_failing_alone_does_not_stop_mutants_from_running_and_survived_ones_are_reported() {
    let project = source_project("arith", ARITH).tests(
        "Both",
        "final class Box { public static int $v = 0; }\n\
         #[Test]\nfunction a_sets(): void { Box::$v = 1; assert_eq(0, \\add(0, 0)); }\n\
         #[Test]\nfunction b_reads(): void { assert_eq(1, Box::$v); }\n",
    );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_alone(), vec!["T\\Both\\b_reads".to_owned()]);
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
    .file(
        "tests/bootstrap.php",
        "<?php\nrequire __DIR__ . '/../src/deep.php';\n\
         register_shutdown_function(function () { file_put_contents(getenv('MARKS') . '/shutdown-' . getmypid(), ''); });\n",
    )
    // 上限は単独での実行の時間の 10倍 + 0.1 秒で、数ミリ秒のテストでは、メモリを使い切るまでの再帰
    // (約 0.1 秒)と変わらない。1回目(単独での実行)だけ 0.2 秒眠って、上限を約 2 秒にする
    .tests(
        "Deep",
        &format!(
            "#[Test]\nfunction depth3(): void {{ {MARK_CHILD}\n\
             $solo = getenv('MARKS') . '/solo';\n\
             if (!file_exists($solo)) {{ touch($solo); usleep(200000); }}\n\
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
fn the_bootstrap_is_loaded_fewer_times_than_tests_run_with_a_mutant() {
    let mut body = String::new();
    for n in 1..=6 {
        body.push_str(&format!(
            "#[Test]\nfunction t{n}(): void {{ {MARK_CHILD} assert_eq(5, \\add(2, 3)); assert_eq(1, \\sub(3, 2)); assert_eq(6, \\mul(2, 3)); }}\n"
        ));
    }
    let project = source_project("arith", ARITH).tests("Runs", &body);
    let run = project.mutate(&["src/arith.php", "--workers", "1"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let children = marks_named(&project, "child-").len();
    let bootstraps = marks_named(&project, "bootstrap-").len();
    // 単独での実行で 6件、mutant 3件はそれぞれ最初のテストで killed になる
    assert!(children > 6, "{children}");
    assert!(bootstraps < children - 6, "{bootstraps} / {children}");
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
    // 1回目(単独での実行)は 0.2 秒眠り、2回目(ファイル単位の子)と3回目(その実行し直し)は上限より長く眠り、
    // 4回目(最後の実行し直しのファイル単位の子)は速い。上限は単独での実行の時間の 10倍 + 0.1 秒なので、
    // 1回目が数ミリ秒だと、速い4回目も負荷で上限を超え得る。1回目を眠らせて、上限を設定の 2 秒にする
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
         if ($count === 2 || $count === 3) { sleep(3); }\n\
         assert_eq(4, \\once(4));\n}\n",
    );
    let run = project.mutate(&["src/once.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "survived", "{}", run.stdout);
    assert_eq!(
        fs::read_to_string(project.marks().join("count")).expect("読める"),
        "4"
    );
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
fn states_do_not_depend_on_the_number_of_workers() {
    let mut project = source_project("arith", ARITH);
    for n in 1..=4 {
        project = project.tests(
            &format!("W{n}"),
            "#[Test]\nfunction a(): void { assert_eq(0, \\add(0, 0)); }\n\
             #[Test]\nfunction s(): void { assert_eq(1, \\sub(3, 2)); }\n",
        );
    }
    let one = project.mutate(&["--workers", "1", "--verbose"]);
    let four = project.mutate(&["--workers", "4", "--verbose"]);
    assert_eq!(one.statuses(), four.statuses());
    assert_eq!(one.statuses().len(), 4, "{}", one.stdout);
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
fn a_connection_the_bootstrap_leaves_open_stops_the_run_before_any_mutant() {
    let server = Server::new();
    let project = connecting_project(&server, "");
    let run = project.mutate(&["src/arith.php", "--verbose"]);
    run.assert_error("connection");
    let error = run.of_type("error")[0];
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("tests/bootstrap.php"), "{message}");
    assert!(message.contains('1'), "{message}");
    // 確認は最初の fork の前に行うので、テストを実行した子は(mutant を有効にした子も)1つも無い
    assert!(marks_named(&project, "child-").is_empty());
}

#[test]
fn allowing_inherited_connections_runs_to_the_end_and_tells_about_them() {
    let server = Server::new();
    let project = connecting_project(&server, "allow_inherited_connections = true\n");
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let notices = run.of_type("notice");
    assert!(
        notices.iter().any(|n| n["kind"] == "inherited_connections"),
        "{}",
        run.stdout
    );
    assert_eq!(run.summary()["killed"], 1);
}

#[test]
fn allowing_inherited_connections_tells_about_a_connection_only_a_later_parent_opens() {
    let server = Server::new();
    // 単独での実行の親の読み込みでは接続を開かず、mutant の実行の親の読み込みで初めて開く
    let project = source_project("arith", ARITH)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\n$earlier = glob(getenv('MARKS') . '/bootstrap-*') !== [];\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid() . '-' . uniqid(), '');\nrequire __DIR__ . '/../src/arith.php';\nif ($earlier) {{ $GLOBALS['conn'] = stream_socket_client('tcp://{}'); }}\n",
                server.address()
            ),
        )
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\nallow_inherited_connections = true\n",
        )
        .tests(
            "Conn",
            "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n",
        );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(
        run.of_type("notice")
            .iter()
            .any(|n| n["kind"] == "inherited_connections"),
        "{}",
        run.stdout
    );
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
fn a_connection_a_test_file_leaves_open_stops_the_run_naming_that_file() {
    let server = Server::new();
    let project = source_project("arith", ARITH).tests(
        "Conn",
        &format!(
            "$GLOBALS['conn'] = stream_socket_client('tcp://{}');\n#[Test]\nfunction adds(): void {{ assert_eq(5, \\add(2, 3)); }}\n",
            server.address()
        ),
    );
    let run = project.mutate(&["src/arith.php"]);
    run.assert_error("connection");
    let message = run.of_type("error")[0]["message"]
        .as_str()
        .expect("文字列")
        .to_owned();
    assert!(message.contains("tests/Conn.php"), "{message}");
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

#[test]
fn a_parent_with_inherited_connections_is_started_again_after_a_child_times_out() {
    let server = Server::new();
    let project = connecting_project(&server, "allow_inherited_connections = true\ntimeout = 1\n")
        .tests(
            "Hang",
            "#[Test]\nfunction a_hangs(): void { while (true) { usleep(1000); } }\n#[Test]\nfunction b_next(): void { assert_true(true); }\n",
        );
    let plain = connecting_project(&server, "allow_inherited_connections = true\ntimeout = 1\n")
        .tests(
            "Hang",
            "#[Test]\nfunction a_quick(): void { assert_true(true); }\n#[Test]\nfunction b_next(): void { assert_true(true); }\n",
        );
    let _ = plain.mutate(&["src/arith.php"]);
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.failed_alone(), vec!["T\\Hang\\a_hangs".to_owned()]);
    assert!(
        marks_named(&project, "bootstrap-").len() > marks_named(&plain, "bootstrap-").len(),
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_parent_with_inherited_connections_is_started_again_after_a_child_listing_cases_times_out() {
    let server = Server::new();
    let project = connecting_project(&server, "allow_inherited_connections = true\ntimeout = 1\n")
        .tests(
            "Hang",
            "function rows(): array { while (true) { usleep(1000); } }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction a_hangs(int $n): void { assert_true(true); }\n\
             #[Test]\nfunction b_next(): void { assert_true(true); }\n",
        );
    let plain = connecting_project(&server, "allow_inherited_connections = true\ntimeout = 1\n")
        .tests(
            "Hang",
            "function rows(): array { return ['a' => [1]]; }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction a_quick(int $n): void { assert_true(true); }\n\
             #[Test]\nfunction b_next(): void { assert_true(true); }\n",
        );
    let _ = plain.mutate(&["src/arith.php"]);
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.failed_alone(), vec!["T\\Hang\\a_hangs".to_owned()]);
    assert!(
        marks_named(&project, "bootstrap-").len() > marks_named(&plain, "bootstrap-").len(),
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn allow_inherited_connections_that_is_not_a_boolean_is_a_config_error() {
    weak_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\nallow_inherited_connections = \"yes\"\n",
        )
        .mutate(&[])
        .assert_error("config");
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

/// 静的プロパティを true にして `call` を呼ぶテスト a1 と、`call` を呼んでからその静的プロパティが false で
/// あることを検証するテスト a2(どちらも `call` の結果は検証しない)。
fn flag_tests(call: &str) -> String {
    format!(
        "final class Flag {{ public static bool $on = false; }}\n\
         #[Test]\nfunction a1(): void {{ Flag::$on = true; {call}; assert_true(true); }}\n\
         #[Test]\nfunction a2(): void {{ {call}; assert_false(Flag::$on); }}\n"
    )
}

impl Run {
    /// `changed` の行の (test, change) を並べたもの。
    fn changes(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .of_type("changed")
            .iter()
            .map(|c| {
                (
                    c["test"].as_str().expect("文字列").to_owned(),
                    c["change"].as_str().expect("文字列").to_owned(),
                )
            })
            .collect();
        out.sort();
        out
    }
}

#[test]
fn a_test_that_fails_only_after_another_in_the_same_child_is_run_again_and_reported_as_failed_after_others()
 {
    let project = source_project(
        "add",
        "<?php\nfunction add($a, $b) {\n    return $a + $b;\n}\n",
    )
    .tests("Flag", &flag_tests("\\add(1, 2)"));
    let run = project.mutate(&["src/add.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "survived", "{}", run.stdout);
    assert_eq!(run.code, Some(1));
    assert_eq!(
        run.changes(),
        vec![("T\\Flag\\a2".to_owned(), "failed_after_others".to_owned())],
        "{}",
        run.stdout
    );
    let changed = run.of_type("changed")[0];
    assert_eq!(changed["mutant"], mutants[0]["id"], "{changed}");
}

#[test]
fn a_test_that_changes_with_two_mutants_is_reported_once_and_counted_in_the_summary() {
    let project = source_project(
        "add",
        "<?php\nfunction add($a, $b) {\n    return $a + $b;\n}\nfunction both($a, $b) {\n    return add($a, $b) - 0;\n}\n",
    )
    .tests("Flag", &flag_tests("\\both(1, 2)"));
    let run = project.mutate(&["src/add.php", "--verbose"]);
    assert_eq!(
        run.statuses()
            .iter()
            .filter(|(_, s)| s == "survived")
            .count(),
        2,
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        run.changes(),
        vec![("T\\Flag\\a2".to_owned(), "failed_after_others".to_owned())],
        "{}",
        run.stdout
    );
    assert_eq!(run.summary()["tests_changed"], 1, "{}", run.stdout);
}

#[test]
fn each_test_in_a_file_unit_child_gets_its_own_time_limit() {
    // a_slow は単独で約 0.5 秒、b_quick は約 10 ミリ秒。mutant を有効にすると b_quick だけが 1.5 秒かかる。
    // 上限をテストごとの上限の合計にすると、b_quick は合計の中に収まってしまう
    let project = source_project("inc", "<?php\nfunction inc($n) {\n    return $n + 1;\n}\n").tests(
        "Limit",
        "#[Test]\nfunction a_slow(): void { usleep(500000); \\inc(1); assert_true(true); }\n\
         #[Test]\nfunction b_quick(): void { if (\\inc(1) !== 2) { usleep(1500000); } assert_true(true); }\n",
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

#[test]
fn a_test_that_passes_without_running_the_operator_after_another_is_run_again_and_kills_the_mutant()
{
    // b1 は twice を呼んでからメモの 4 番に 8 を入れる。b2 は、メモに無ければ twice を呼ぶ lookup の結果を
    // 検証する
    let project = source_project(
        "twice",
        "<?php\nfunction twice($n) {\n    return $n + $n;\n}\nfinal class Memo { public static array $values = []; }\nfunction lookup($n) {\n    if (!isset(Memo::$values[$n])) {\n        Memo::$values[$n] = twice($n);\n    }\n    return Memo::$values[$n];\n}\n",
    )
    .tests(
        "Memo",
        "#[Test]\nfunction b1(): void { \\twice(4); \\Memo::$values[4] = 8; assert_true(true); }\n\
         #[Test]\nfunction b2(): void { assert_eq(8, \\lookup(4)); }\n",
    );
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "killed", "{}", run.stdout);
    assert_eq!(mutants[0]["killed_by"], "T\\Memo\\b2", "{}", run.stdout);
    assert_eq!(
        run.changes(),
        vec![("T\\Memo\\b2".to_owned(), "passed_after_others".to_owned())],
        "{}",
        run.stdout
    );
    // 結果が変わったテストがあったことだけでは、終了コードを変えない
    let id = mutants[0]["id"].as_str().expect("文字列").to_owned();
    let only = project.mutate(&["--id", &id]);
    assert_eq!(only.code, Some(0), "{}{}", only.stdout, only.stderr);
    assert_eq!(only.of_type("changed").len(), 1, "{}", only.stdout);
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
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "survived", "{}", run.stdout);
    assert!(run.of_type("changed").is_empty(), "{}", run.stdout);
}

#[test]
fn a_test_after_an_isolated_one_does_not_see_what_a_test_before_it_left_while_mutants_run() {
    let project = touching_project(
        "#[Test]\nfunction a_sets(): void { Box::$value = 5; \\touch_it(1); assert_true(true); }\n\
         #[Test]\n#[Isolated]\nfunction b_isolated(): void { \\touch_it(1); assert_true(true); }\n\
         #[Test]\nfunction c_after(): void { \\touch_it(1); assert_eq(0, Box::$value); }\n",
    );
    let run = project.mutate(&["src/touch.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "survived", "{}", run.stdout);
    assert!(run.of_type("changed").is_empty(), "{}", run.stdout);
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
fn a_collection_skipped_in_a_file_unit_child_is_made_at_its_end_and_counts_for_its_last_test() {
    // 境界の回収を省く設定で、b_leaves が残した循環参照のデストラクタは、子の終わりの回収で動く。mutant を
    // 有効にした子でだけ失敗する
    let project = source_project("inc", "<?php\nfunction inc($n) {\n    return $n + 1;\n}\n").tests(
        "Late",
        "final class Loop { public ?Loop $self = null; public function __construct() { $this->self = $this; } public function __destruct() { if (\\inc(1) !== 2) { fail('from destructor'); } } }\n\
         #[Test]\nfunction a_warm(): void { \\inc(1); assert_true(true); }\n\
         #[Test]\nfunction b_leaves(): void { \\inc(1); new Loop(); assert_true(true); }\n\
         #[Test]\nfunction c_last(): void { \\inc(1); assert_true(true); }\n",
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command
        .args(["mutate", "--format", "jsonl", "src/inc.php", "--verbose"])
        .env("PTEST_COLLECT_LIMITS", "0:0:1");
    let run = project.execute(command);
    assert!(
        run.failed_alone().is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        run.changes(),
        vec![(
            "T\\Late\\c_last".to_owned(),
            "failed_after_others".to_owned()
        )],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_connection_the_bootstrap_leaves_open_only_in_a_parent_running_mutants_stops_the_run() {
    let server = Server::new();
    // 準備ファイルは、2回目に読み込まれたとき(mutant の実行の親)だけ接続を開いたままにする
    let project = adding_project().file(
        "tests/bootstrap.php",
        &format!(
            "<?php\nrequire __DIR__ . '/../src/math.php';\n$count = getenv('MARKS') . '/loads';\n$loads = (int) @file_get_contents($count) + 1;\nfile_put_contents($count, (string) $loads);\nif ($loads === 2) {{ $GLOBALS['conn'] = stream_socket_client('tcp://{}'); }}\n",
            server.address()
        ),
    );
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    run.assert_error("connection");
    assert!(run.mutants().is_empty(), "{}", run.stdout);
}

/// mutant ごとの (id, status)、`changed` の行の (test, change)、集計の件数。
type Outcome = (Vec<(String, String)>, Vec<(String, String)>, Value);

impl Run {
    /// mutant ごとの (id, status)、`changed` の行の (test, change)、集計の件数(時間を除く)。
    fn outcome(&self) -> Outcome {
        let mut summary = self.summary().clone();
        summary
            .as_object_mut()
            .expect("集計は JSON のオブジェクト")
            .remove("duration_ms");
        (self.statuses(), self.changes(), summary)
    }
}

#[test]
fn a_run_without_preload_is_the_same_as_one_with_preload_set_to_false() {
    let project = source_project(
        "add",
        "<?php\nfunction add($a, $b) {\n    return $a + $b;\n}\n",
    )
    .tests("Flag", &flag_tests("\\add(1, 2)"));
    let unset = project.mutate(&["src/add.php", "--verbose"]);
    let project = project.file(
        "ptest.toml",
        "bootstrap = \"tests/bootstrap.php\"\npreload = false\n",
    );
    let off = project.mutate(&["src/add.php", "--verbose"]);
    assert_eq!(off.code, unset.code, "{}{}", off.stdout, off.stderr);
    assert_eq!(off.outcome(), unset.outcome());
    assert!(!unset.changes().is_empty(), "{}", unset.stdout);
    for run in [&unset, &off] {
        assert!(
            run.of_type("changed")
                .iter()
                .all(|c| c["change"] != "differs_with_preload"),
            "{}",
            run.stdout
        );
    }
}

/// `src/inc.php` の関数 `inc` と、`lib/` のクラスを読み込むオートローダーを持つ準備ファイルのプロジェクト。
/// `lib` は (ファイル名, 中身) の並び。`preload` は設定の値。
fn preloading_project(lib: &[(&str, &str)], preload: bool, tests: &str) -> Project {
    let mut project = source_project("inc", "<?php\nfunction inc($n) {\n    return $n + 1;\n}\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/inc.php';\nspl_autoload_register(static function (string $class): void {\n    $file = __DIR__ . '/../lib/' . $class . '.php';\n    if (is_file($file)) { require $file; }\n});\n",
        )
        .file(
            "ptest.toml",
            &format!("bootstrap = \"tests/bootstrap.php\"\npreload = {preload}\n"),
        );
    for (name, text) in lib {
        project = project.file(&format!("lib/{name}"), text);
    }
    project.tests("Pre", tests)
}

/// `differs_with_preload` の `changed` の行のテストの ID(並べたもの)。
fn differing(run: &Run) -> Vec<String> {
    let mut ids: Vec<String> = run
        .of_type("changed")
        .iter()
        .filter(|c| c["change"] == "differs_with_preload")
        .map(|c| {
            assert!(c.get("mutant").is_none(), "{c}");
            c["test"].as_str().expect("文字列").to_owned()
        })
        .collect();
    ids.sort();
    ids
}

const CHECKS_FOO: &str = "#[Test]\nfunction a_checks(): void { \\inc(1); assert_false(class_exists(\\Foo::class, false)); }\n\
     #[Test]\nfunction b_uses(): void { assert_true(new \\Foo() instanceof \\Foo); }\n";

#[test]
fn a_test_that_checks_a_class_is_not_declared_yet_differs_with_preload_only_when_its_file_declares_only()
 {
    let declaring = preloading_project(&[("Foo.php", "<?php\nclass Foo {}\n")], true, CHECKS_FOO);
    let run = declaring.mutate(&["src/inc.php"]);
    assert_eq!(
        differing(&run),
        vec!["T\\Pre\\a_checks".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.summary()["tests_changed"], 1, "{}", run.stdout);

    let running = preloading_project(
        &[("Foo.php", "<?php\nclass Foo {}\nstrlen('x');\n")],
        true,
        CHECKS_FOO,
    );
    let run = running.mutate(&["src/inc.php"]);
    assert!(differing(&run).is_empty(), "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_test_that_requires_a_file_another_test_uses_differs_with_preload_and_keeps_the_statuses() {
    let tests = "#[Test]\nfunction a_requires(): void { require __DIR__ . '/../lib/Bar.php'; assert_eq(2, \\inc(1)); }\n\
         #[Test]\nfunction b_uses(): void { \\inc(1); assert_true(new \\Bar() instanceof \\Bar); }\n";
    let lib = [("Bar.php", "<?php\nclass Bar {}\n")];
    let on = preloading_project(&lib, true, tests).mutate(&["src/inc.php", "--verbose"]);
    let off = preloading_project(&lib, false, tests).mutate(&["src/inc.php", "--verbose"]);
    assert_eq!(
        differing(&on),
        vec!["T\\Pre\\a_requires".to_owned()],
        "{}{}",
        on.stdout,
        on.stderr
    );
    assert_eq!(on.statuses(), off.statuses(), "{}{}", on.stdout, off.stdout);
    assert_eq!(on.statuses().len(), 1, "{}", on.stdout);
    assert!(differing(&off).is_empty(), "{}", off.stdout);
}

#[test]
fn mutants_run_in_children_of_a_preloading_parent_so_a_check_on_an_undeclared_class_lets_one_survive()
 {
    // mutant だけが通る経路で、Foo が宣言済みでないことを調べる。先読みしなければ killed、先読みすると
    // survived になる(このことを示す出力は無い)
    let tests = "#[Test]\nfunction a_checks(): void { if (\\inc(1) !== 2 && !class_exists('Foo', false)) { fail('Foo is not declared'); } assert_true(true); }\n\
         #[Test]\nfunction b_uses(): void { assert_true(new \\Foo() instanceof \\Foo); }\n";
    let lib = [("Foo.php", "<?php\nclass Foo {}\n")];
    let off = preloading_project(&lib, false, tests).mutate(&["src/inc.php", "--verbose"]);
    let on = preloading_project(&lib, true, tests).mutate(&["src/inc.php", "--verbose"]);
    assert_eq!(
        off.mutants()[0]["status"],
        "killed",
        "{}{}",
        off.stdout,
        off.stderr
    );
    assert_eq!(
        on.mutants()[0]["status"],
        "survived",
        "{}{}",
        on.stdout,
        on.stderr
    );
    assert!(differing(&on).is_empty(), "{}", on.stdout);
}

#[test]
fn a_parent_whose_preload_fails_is_not_used_and_every_test_of_its_file_differs_with_preload() {
    // One.php と Two.php は同じ名前のクラスを宣言する。単独での実行では別々の子が読み込むが、先読みでは
    // 2つ目の読み込みが fatal error になる
    let tests = "#[Test]\nfunction a_one(): void { require __DIR__ . '/../lib/One.php'; assert_eq(2, \\inc(1)); }\n\
         #[Test]\nfunction b_two(): void { require __DIR__ . '/../lib/Two.php'; \\inc(1); assert_true(true); }\n\
         #[Test]\n#[Skip('理由')]\nfunction c_skipped(): void { assert_true(true); }\n";
    let lib = [
        ("One.php", "<?php\nclass Same {}\n"),
        ("Two.php", "<?php\nclass Same {}\n"),
    ];
    let on = preloading_project(&lib, true, tests).mutate(&["src/inc.php", "--verbose"]);
    let off = preloading_project(&lib, false, tests).mutate(&["src/inc.php", "--verbose"]);
    assert_eq!(on.code, off.code, "{}{}", on.stdout, on.stderr);
    assert_eq!(
        differing(&on),
        vec!["T\\Pre\\a_one".to_owned(), "T\\Pre\\b_two".to_owned()],
        "{}{}",
        on.stdout,
        on.stderr
    );
    assert_eq!(on.statuses(), off.statuses(), "{}{}", on.stdout, off.stdout);
    // 先読みの fatal error の文は、利用者の標準エラー出力に出さない
    assert!(!on.stderr.contains("Fatal"), "{}", on.stderr);
}

#[test]
fn a_connection_preloading_leaves_open_stops_the_run_naming_the_preload() {
    let server = Server::new();
    // Holder.php は最上位に宣言と `const` だけを持つ。その `new` が、接続を開く Conn を作る
    let conn = format!(
        "<?php\nclass Conn {{ public $socket; public function __construct() {{ $this->socket = stream_socket_client('tcp://{}'); }} }}\n",
        server.address()
    );
    let lib = [
        ("Conn.php", conn.as_str()),
        (
            "Holder.php",
            "<?php\nclass Holder {}\nconst HELD = new Conn();\n",
        ),
    ];
    let tests = "#[Test]\nfunction a_holds(): void { assert_true(new \\Holder() instanceof \\Holder); assert_eq(2, \\inc(1)); }\n";
    let run = preloading_project(&lib, true, tests).mutate(&["src/inc.php", "--verbose"]);
    run.assert_error("connection");
    let error = run.of_type("error")[0];
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("先読み"), "{message}");
    assert!(message.contains("tests/Pre.php"), "{message}");
}

#[test]
fn instrumented_code_deleted_before_preloading_stops_the_run_with_its_explanation() {
    // 準備ファイルは、2回目と3回目に読み込まれたとき(先読みする親)に、計装済みコードを消す。先読みする
    // Foo.php は sources の中にあるので、計装済みコードを使えない
    let project = Project::new()
        .file("src/inc.php", "<?php\nfunction inc($n) {\n    return $n + 1;\n}\n")
        .file("src/Foo.php", "<?php\nclass Foo {}\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/inc.php';\nspl_autoload_register(static function (string $class): void {\n    $file = __DIR__ . '/../src/' . $class . '.php';\n    if (is_file($file)) { require $file; }\n});\n$count = getenv('MARKS') . '/loads';\n$loads = (int) @file_get_contents($count) + 1;\nfile_put_contents($count, (string) $loads);\nif ($loads === 2 || $loads === 3) { foreach (glob(dirname(__DIR__) . '/.ptest/mutate/code/*.php') as $f) { unlink($f); } }\n",
        )
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\npreload = true\n",
        )
        .tests(
            "Pre",
            "#[Test]\nfunction a_uses(): void { assert_true(new \\Foo() instanceof \\Foo); assert_eq(2, \\inc(1)); }\n",
        );
    let run = project.mutate(&["--workers", "1"]);
    run.assert_error("internal");
    let error = run.of_type("error")[0];
    let message = error["message"].as_str().expect("文字列");
    assert!(
        message.contains("計装されないままのコードでは mutant を判定できない"),
        "{message}"
    );
    assert!(!message.contains("予期しない返事をしました"), "{message}");
}
