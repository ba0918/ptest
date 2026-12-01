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
             function mark_worker(): void { file_put_contents(getenv('MARKS') . '/worker-' . getenv('PTEST_WORKER') . '-' . parent_pid(), ''); }\n",
        )
        .tests(
            "A",
            "#[Test]\nfunction a(): void { \\mark_worker(); assert_true(true); }\n",
        )
        .tests(
            "B",
            "#[Test]\nfunction b(): void { \\mark_worker(); assert_true(true); }\n",
        );
    let run = project.mutate(&["--workers", "2"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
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
}
