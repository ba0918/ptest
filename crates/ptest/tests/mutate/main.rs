//! `ptest mutate`: 実行前のエラー、対象の mutant の絞り込み、fork での実行と判定、出力。

mod abort;
mod accept;
mod baseline;
mod conditions;
mod connections;
mod extension;
mod fork;
#[path = "fpm.rs"]
mod fpm_cases;
mod isolated;
mod line_hits;
mod no_record;
mod operators;
mod pbt;
mod processes;
mod repeated;
mod report;
mod restart;
mod saved;
mod selection;
mod since;
mod timeouts;

#[path = "../support/execution.rs"]
mod execution;
#[path = "../support/fpm.rs"]
#[expect(dead_code, reason = "小さい tmpfs は記録の書き込みの検査で使う")]
mod fpm;
#[path = "../support/records.rs"]
mod records;
#[path = "../support/server.rs"]
mod server;
#[path = "../support/mod.rs"]
mod support;
use execution::{HEADER, fixture};

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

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
        command
            .env("PTEST_TEST_EXTENSION", support::extension())
            .current_dir(self.root());
        command.env("MARKS", self.marks());
        let (code, stdout, stderr) = execution::capture(&mut command, self.logs.path());
        let lines = stdout
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        Run {
            lines,
            code,
            stdout,
            stderr,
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
        true,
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

// ---- fork での実行と、通過記録を取る実行 ----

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

/// `timeout` の1秒を超えて動き続ける PHP の文(30 秒で終わる。止められなかったときに残らないように)。
const BUSY: &str =
    "$until = microtime(true) + 30; while (microtime(true) < $until) { usleep(1000); }";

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

impl Project {
    /// 記録のファイルを読まずに、survived の mutant の ID を求める(ソースから作る)。
    fn survived_id_without_records(&self) -> String {
        let source = fs::read(self.root().join("src/calc.php")).expect("読める");
        ptest_core::mutation::mutations(
            &source,
            ptest_core::php_version::SyntaxVersion::Php85,
            "src/calc.php",
            true,
        )
        .expect("解析できる")
        .mutants[0]
            .id
            .clone()
    }
}

// ---- 差分の実行(--since) ----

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

// ---- mutant なしでの実行、子の中で演算子を実行しなかったテスト ----

/// `twice($n)` は `$n + $n`、`thrice($n)` は `twice($n) + $n`。
const TWICE: &str = "<?php\nfunction twice($n) {\n    return $n + $n;\n}\nfunction thrice($n) {\n    return twice($n) + $n;\n}\n";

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

/// `if ($x > 10 && $y * 2 > 100)` を持つ関数。
const GUARD: &str = "<?php\nfunction guard($x, $y) {\n    if ($x > 10 && $y * 2 > 100) {\n        return true;\n    }\n    return false;\n}\n";

impl Run {
    /// fails_when_repeated の行のテストの ID。
    fn repeated_ids(&self) -> Vec<String> {
        self.repeated()
            .iter()
            .map(|t| t["id"].as_str().expect("文字列").to_owned())
            .collect()
    }
}
