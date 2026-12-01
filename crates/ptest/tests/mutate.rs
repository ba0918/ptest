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

/// `source` を計装の対象 `lib.php` にして、`script` を実行する(`ptest.mutate=1`)。
fn run_switched(source: &str, script: &str) -> String {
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
    php_n(&[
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
