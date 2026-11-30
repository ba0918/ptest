//! 一時的なプロジェクトで `ptest run --coverage` を実行して、計装済みのコードが実行されること、通過記録が
//! テストごとに本体に届くこと、結果が `--coverage` の有無で変わらないことを確かめる。
//!
//! 本体に届いた通過記録は、保存ができるまでの検査用の出力(環境変数 `PTEST_COVERAGE_REPORT` に指定した
//! ファイル)で見る。

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Isolated, Skip, Test};\nuse function Ptest\\{assert_eq, assert_false, assert_true, fail};\n";

/// 1回の実行を待つ上限。
const RUN_LIMIT: Duration = Duration::from_secs(120);

struct Project {
    dir: tempfile::TempDir,
    /// 検査用の出力と、ptest の出力を受けるファイルの置き場。プロジェクトの外に置く。
    logs: tempfile::TempDir,
}

/// 1回の実行の結果。
struct Run {
    lines: Vec<Value>,
    code: Option<i32>,
    stdout: String,
    stderr: String,
    /// テストの ID ごとの、本体に届いた通過記録(ファイルと行)。`--coverage` でなければ空。
    covered: BTreeMap<String, Vec<(String, u32)>>,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        fs::create_dir(dir.path().join("tests")).expect("tests を作れる");
        fs::create_dir(dir.path().join("src")).expect("src を作れる");
        Project {
            dir,
            logs: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn file(self, relative: &str, text: &str) -> Self {
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
        self
    }

    /// `tests/{name}.php` に、名前空間 `T\{name}` のテストを書く。
    fn tests(self, name: &str, body: &str) -> Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(&format!("tests/{name}.php"), &format!("{header}{body}"))
    }

    /// `ptest run --format jsonl --verbose` に `args` を付けて、環境に `env` を足して実行する。
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command
            .args(["run", "--format", "jsonl", "--verbose"])
            .args(args);
        self.run_command(command, env)
    }

    /// `run` と同じく実行する。ただし、開けるファイルの数の上限を `files` にする。
    fn run_with_file_limit(&self, files: u32, args: &[&str]) -> Run {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(format!("ulimit -n {files} && exec \"$0\" \"$@\""))
            .arg(env!("CARGO_BIN_EXE_ptest"))
            .args(["run", "--format", "jsonl", "--verbose"])
            .args(args);
        self.run_command(command, &[])
    }

    fn run_command(&self, mut command: Command, env: &[(&str, &str)]) -> Run {
        let report = self.logs.path().join("coverage-report");
        let _ignored = fs::remove_file(&report);
        let stdout = self.logs.path().join("stdout");
        let stderr = self.logs.path().join("stderr");
        let mut child = command
            .env("PTEST_COVERAGE_REPORT", &report)
            .envs(env.iter().copied())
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
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect();
        Run {
            lines,
            code: status.code(),
            stdout,
            stderr: String::from_utf8_lossy(&fs::read(&stderr).expect("読める")).into_owned(),
            covered: fs::read_to_string(&report)
                .map(|text| parse_report(&text))
                .unwrap_or_default(),
        }
    }

    fn coverage(&self) -> Run {
        self.run(&["--coverage"], &[])
    }

    fn plain(&self) -> Run {
        self.run(&[], &[])
    }
}

/// 検査用の出力: 1行がテスト1件で、テストの ID の後に、タブで区切って `ファイル:行` が続く。
fn parse_report(text: &str) -> BTreeMap<String, Vec<(String, u32)>> {
    text.lines()
        .map(|line| {
            let mut fields = line.split('\t');
            let id = fields.next().expect("ID がある").to_owned();
            let places = fields
                .map(|field| {
                    let (file, line) = field.rsplit_once(':').expect("ファイル:行");
                    (file.to_owned(), line.parse().expect("行は数"))
                })
                .collect();
            (id, places)
        })
        .collect()
}

impl Run {
    fn summary(&self) -> &Value {
        let summary = self.lines.last().expect("行がある");
        assert_eq!(summary["type"], "summary", "{}{}", self.stdout, self.stderr);
        summary
    }

    fn assert_passed(&self, passed: u64) {
        assert_eq!(self.code, Some(0), "{}{}", self.stdout, self.stderr);
        assert_eq!(self.summary()["passed"], passed, "{}", self.stdout);
    }

    /// テスト `id` に届いた通過記録。
    fn covered(&self, id: &str) -> Vec<(String, u32)> {
        match self.covered.get(id) {
            Some(places) => places.clone(),
            None => panic!(
                "{id} の通過記録が届いていない: {:?}\n{}",
                self.covered, self.stderr
            ),
        }
    }

    /// 失敗したテストの行を、ID ごとに、時間を除いて。
    fn failures(&self) -> BTreeMap<String, Value> {
        self.lines
            .iter()
            .filter(|l| l["type"] == "test" && l["status"] == "failed")
            .map(|l| {
                let mut line = l.clone();
                line["duration_ms"] = Value::Null;
                (l["id"].as_str().expect("ID").to_owned(), line)
            })
            .collect()
    }

    /// 結果の行(ID、状態、失敗の内容)。時間は除く。
    fn results(&self) -> BTreeMap<String, Value> {
        self.lines
            .iter()
            .filter(|l| l["type"] == "test")
            .map(|l| {
                let mut line = l.clone();
                line["duration_ms"] = Value::Null;
                line["worker"] = Value::Null;
                (l["id"].as_str().expect("ID").to_owned(), line)
            })
            .collect()
    }

    fn assert_no_ptest_paths(&self) {
        for text in [&self.stdout, &self.stderr] {
            assert!(!text.contains(".ptest"), "{text}");
        }
    }
}

fn place(file: &str, line: u32) -> (String, u32) {
    (file.to_owned(), line)
}

const GREETER: &str = "<?php\nnamespace App;\n\nfinal class Greeter\n{\n    public function greet(string $name): string\n    {\n        if ($name === '') {\n            return 'nobody';\n        }\n        return \"hello {$name}\";\n    }\n}\n";

/// `src` のクラスを、正規化されていないパス(`tests/../src/...`)で読み込むオートローダー。
const AUTOLOAD: &str = "<?php\nspl_autoload_register(static function (string $class): void {\n    $file = __DIR__ . '/../src/' . substr(strrchr($class, '\\\\'), 1) . '.php';\n    if (is_file($file)) {\n        require $file;\n    }\n});\n";

const TWICE: &str = "<?php\nfunction twice(int $n): int\n{\n    return $n * 2;\n}\n";

fn with_autoload(project: Project) -> Project {
    project
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file("tests/bootstrap.php", AUTOLOAD)
}

#[test]
fn lines_that_a_test_passed_in_a_class_from_the_autoloader_and_in_a_required_file_reach_the_main_program()
 {
    let project = with_autoload(Project::new())
        .file("src/Greeter.php", GREETER)
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function uses(): void {\n\
             require_once __DIR__ . '/../src/twice.php';\n\
             assert_eq('hello a', (new \\App\\Greeter())->greet('a'));\n\
             assert_eq(4, \\twice(2));\n\
             }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(
        run.covered("T\\A\\uses"),
        vec![
            place("src/Greeter.php", 8),
            place("src/Greeter.php", 11),
            place("src/twice.php", 4)
        ]
    );
}

#[test]
fn file_loaded_by_require_include_and_their_once_forms_and_by_paths_that_are_not_normalized_runs_instrumented()
 {
    let mut project = Project::new();
    let forms = [
        ("req", "require 'src/req.php';"),
        ("inc", "include __DIR__ . '/../src/inc.php';"),
        (
            "inc_once",
            "include_once __DIR__ . '/../tests/../src/inc_once.php';",
        ),
        ("req_once", "require_once './src/../src/req_once.php';"),
    ];
    let mut tests = String::new();
    for (name, load) in forms {
        project = project.file(
            &format!("src/{name}.php"),
            &format!("<?php\nfunction {name}(): int\n{{\n    return 1;\n}}\n"),
        );
        tests.push_str(&format!(
            "#[Test] function t_{name}(): void {{ {load} assert_eq(1, \\{name}()); }}\n"
        ));
    }
    let project = project.tests("A", &tests);

    let run = project.coverage();

    run.assert_passed(4);
    for (name, _) in forms {
        assert_eq!(
            run.covered(&format!("T\\A\\t_{name}")),
            vec![place(&format!("src/{name}.php"), 4)],
            "{name}"
        );
    }
}

#[test]
fn line_that_only_an_earlier_test_passed_is_not_in_the_coverage_of_a_later_test() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "require __DIR__ . '/../src/twice.php';\n\
         #[Test] function first(): void { assert_eq(4, \\twice(2)); }\n\
         #[Test] function second(): void { assert_true(true); }\n",
    );

    let run = project.coverage();

    run.assert_passed(2);
    assert_eq!(run.covered("T\\A\\first"), vec![place("src/twice.php", 4)]);
    assert_eq!(run.covered("T\\A\\second"), Vec::new());
}

#[test]
fn lines_passed_only_while_loading_the_test_file_and_in_the_cases_from_function_are_in_no_test() {
    let project = Project::new()
        .file(
            "src/stages.php",
            "<?php\nnamespace App;\nfunction atLoad(): void\n{\n    $x = 1;\n}\nfunction inProvider(): array\n{\n    return [[1], [2]];\n}\nfunction inTest(): int\n{\n    return 1;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/stages.php';\n\
             \\App\\atLoad();\n\
             function rows(): array { return \\App\\inProvider(); }\n\
             #[Test, CasesFrom('rows')] function each(int $n): void { assert_eq(1, \\App\\inTest()); }\n\
             #[Test] function plain(): void { assert_eq(1, \\App\\inTest()); }\n",
        );

    let run = project.coverage();

    run.assert_passed(3);
    for id in ["T\\A\\each[0]", "T\\A\\each[1]", "T\\A\\plain"] {
        assert_eq!(run.covered(id), vec![place("src/stages.php", 13)], "{id}");
    }
}

const PROBE: &str = "<?php\nnamespace App;\n\nfinal class Probe\n{\n    public static function where(): array\n    {\n        return [__FILE__, __DIR__, __LINE__];\n    }\n\n    public static function boom(): void\n    {\n        throw new \\RuntimeException('boom');\n    }\n}\n";

#[test]
fn places_of_the_code_and_of_its_failures_are_the_same_with_and_without_coverage() {
    let project = with_autoload(Project::new())
        .file("src/Probe.php", PROBE)
        .file("var/Probe.original", PROBE)
        .tests(
            "A",
            "#[Test] function throws(): void { \\App\\Probe::boom(); }\n\
             #[Test] function reports(): void {\n\
             $file = realpath(__DIR__ . '/../src/Probe.php');\n\
             try { \\App\\Probe::boom(); } catch (\\RuntimeException $e) { }\n\
             $seen = [\\App\\Probe::where(), (new \\ReflectionClass(\\App\\Probe::class))->getFileName(), $e->getFile(), $e->getLine(), in_array($file, get_included_files(), true), file_get_contents($file) === file_get_contents(__DIR__ . '/../var/Probe.original')];\n\
             assert_eq([[$file, dirname($file), 8], $file, $file, 13, true, true], $seen);\n\
             fail(json_encode($seen));\n\
             }\n",
        );

    let plain = project.plain();
    let covered = project.coverage();

    assert_eq!(plain.failures(), covered.failures());
    let throws = &covered.failures()["T\\A\\throws"];
    assert_eq!(throws["failures"][0]["file"], "src/Probe.php", "{throws}");
    assert_eq!(throws["failures"][0]["line"], 13, "{throws}");
    let reports = &covered.failures()["T\\A\\reports"];
    assert_eq!(reports["failures"][0]["kind"], "assertion", "{reports}");
    assert!(
        reports["failures"][0]["message"]
            .as_str()
            .unwrap()
            .contains("src\\/Probe.php"),
        "{reports}"
    );
    covered.assert_no_ptest_paths();
    assert_eq!(
        covered.covered("T\\A\\throws"),
        vec![place("src/Probe.php", 13)]
    );
}

#[test]
fn file_functions_behave_as_the_native_ones_inside_a_test_with_coverage() {
    let project = Project::new().tests(
        "A",
        "#[Test] function natives(): void {\n\
         $file = tempnam(sys_get_temp_dir(), 'ptest');\n\
         $handle = fopen($file, 'r+');\n\
         assert_true(fsync($handle));\n\
         assert_eq('plainfile', stream_get_meta_data($handle)['wrapper_type']);\n\
         fclose($handle);\n\
         unlink($file);\n\
         }\n\
         #[Test] function missing(): void { fopen('/ptest/no/such/file', 'r'); }\n\
         #[Test] function mkdir_fails(): void { mkdir('/ptest/no/such/dir/x'); }\n",
    );

    let plain = project.plain();
    let covered = project.coverage();

    assert_eq!(
        covered.results()["T\\A\\natives"]["status"],
        "passed",
        "{}",
        covered.stdout
    );
    assert_eq!(plain.failures(), covered.failures());
    assert_eq!(covered.failures().len(), 2, "{}", covered.stdout);
    let missing = &covered.failures()["T\\A\\missing"]["failures"][0];
    assert_eq!(missing["file"], "tests/A.php", "{missing}");
}

#[test]
fn counts_and_failed_tests_of_a_mixed_run_are_the_same_with_and_without_coverage() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file(
            "src/late.php",
            "<?php\nfunction late($a = 1, $b)\n{\n    return $b;\n}\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/twice.php';\n\
             #[Test] function passes(): void { assert_eq(4, \\twice(2)); }\n\
             #[Test] function fails(): void { assert_eq(5, \\twice(2)); }\n\
             #[Test, Skip('later')] function skipped(): void { assert_true(true); }\n\
             #[Test] function throws(): void { throw new \\LogicException('x'); }\n\
             #[Test, Cases([[1, 2], [2, 4]])] function cases(int $n, int $m): void { assert_eq($m, \\twice($n)); }\n\
             #[Test] function exits(): void { exit(3); }\n\
             #[Test] function compile_time_deprecation(): void { require_once __DIR__ . '/../src/late.php'; assert_eq(2, \\late(1, 2)); }\n",
        )
        .tests(
            "B",
            "#[Test, Isolated] function alone(): void { assert_eq(4, \\twice(2)); }\n\
             #[BeforeEach] function load(): void { require_once __DIR__ . '/../src/twice.php'; }\n\
             #[Test] function after(): void { assert_eq(6, \\twice(3)); }\n",
        );

    let plain = project.plain();
    let covered = project.coverage();

    for key in [
        "total",
        "passed",
        "failed",
        "skipped",
        "not_run",
        "deprecations",
        "warnings",
    ] {
        assert_eq!(
            plain.summary()[key],
            covered.summary()[key],
            "{key}: {}",
            covered.stdout
        );
    }
    assert_eq!(covered.summary()["deprecations"], 1, "{}", covered.stdout);
    let failed = |run: &Run| run.failures().keys().cloned().collect::<Vec<_>>();
    assert_eq!(failed(&plain), failed(&covered));
    assert_eq!(
        failed(&covered),
        vec!["T\\A\\exits", "T\\A\\fails", "T\\A\\throws"]
    );
    assert_eq!(plain.code, covered.code);
}

/// `.ptest/` の直下の名前。
fn ptest_dir_names(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root.join(".ptest"))
        .expect(".ptest を読める")
        .map(|e| {
            e.expect("読める")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// 設定の `php` を、渡された引数を1回ごとに1行ずつ `php-args.log` に書いてから php を起動するスクリプトにする。
fn log_php_arguments(project: &Project) {
    let script = project.root().join("bin/php.sh");
    fs::create_dir_all(script.parent().expect("親がある")).expect("作れる");
    fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/../php-args.log\"\nexec php \"$@\"\n",
    )
    .expect("書ける");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("権限を変えられる");
    fs::write(
        project.root().join("ptest.toml"),
        format!("php = \"{}\"\n", script.display()),
    )
    .expect("書ける");
}

/// `php-args.log` の行のうち、`script` を実行した行。
fn php_runs(project: &Project, script: &str) -> Vec<String> {
    fs::read_to_string(project.root().join("php-args.log"))
        .expect("php が起動された")
        .lines()
        .filter(|line| line.contains(script))
        .map(str::to_owned)
        .collect()
}

#[test]
fn run_without_coverage_creates_no_instrumented_code_nor_cache_and_passes_no_opcache_setting() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", "#[Test] function a(): void { assert_eq(4, 2 * 2); }\n");
    log_php_arguments(&project);

    let run = project.plain();

    run.assert_passed(1);
    assert_eq!(ptest_dir_names(project.root()), vec!["lib"]);
    let log = fs::read_to_string(project.root().join("php-args.log")).expect("読める");
    assert!(!log.contains("opcache"), "{log}");
    assert!(run.covered.is_empty());
}

#[test]
fn every_kind_of_php_process_gets_the_opcache_settings_and_workers_never_write_the_cache() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    log_php_arguments(&project);
    let run = project.coverage();
    run.assert_passed(1);
    let primers = php_runs(&project, "prime.php");
    let workers = php_runs(&project, "worker.php");
    assert!(!primers.is_empty());
    for primer in &primers {
        assert!(primer.contains("-d opcache.file_cache_only=1"), "{primer}");
        assert!(
            primer.contains("-d opcache.file_update_protection=0"),
            "{primer}"
        );
    }
    for worker in &workers {
        assert!(worker.contains("-d opcache.enable_cli=1"), "{worker}");
        assert!(worker.contains("-d opcache.file_cache_only=0"), "{worker}");
        assert!(
            worker.contains("-d opcache.file_cache_read_only=1"),
            "{worker}"
        );
        assert!(
            worker.contains("-d opcache.file_update_protection=2"),
            "{worker}"
        );
        assert!(worker.contains("-d opcache.jit=disable"), "{worker}");
    }

    let isolated = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a(): void { assert_true(true); }\n\
         #[Test, Isolated] function b(): void { assert_true(true); }\n",
    );
    log_php_arguments(&isolated);
    isolated.coverage().assert_passed(2);
    let workers = php_runs(&isolated, "worker.php");
    assert_eq!(workers.len(), 2, "{workers:?}");
    for worker in &workers {
        assert!(
            worker.contains("-d opcache.file_cache_read_only=1"),
            "{worker}"
        );
    }
}

/// `src/conf.php` を別の内容のファイルと入れ替えて読み込み、`rename` で元に戻すテスト。
const SWAPS_CONF: &str = "#[Test] function a_swaps(): void {\n\
     $file = dirname(__DIR__) . '/src/conf.php';\n\
     rename($file, \"$file.bak\");\n\
     file_put_contents($file, \"<?php\\nreturn (function (): int {\\n    return 2;\\n})();\\n\");\n\
     try {\n\
         assert_eq(2, include $file);\n\
     } finally {\n\
         rename(\"$file.bak\", $file);\n\
     }\n\
     }\n";

const SWAPPED_CONF: &str = "<?php\nreturn (function (): int {\n    return 1;\n})();\n";

#[test]
fn source_file_swapped_for_a_moment_and_restored_by_rename_runs_instrumented_afterwards() {
    for isolated in [false, true] {
        let mut body = SWAPS_CONF.to_owned();
        body.push_str("#[Test] function b_same_worker(): void { assert_eq(1, include dirname(__DIR__) . '/src/conf.php'); }\n");
        if isolated {
            body.push_str("#[Test, Isolated] function c_new_process(): void { assert_eq(1, include dirname(__DIR__) . '/src/conf.php'); }\n");
        }
        let project = Project::new()
            .file("src/conf.php", SWAPPED_CONF)
            .tests("A", &body);
        age(&project, &["src/conf.php"], 10);

        let run = project.coverage();

        run.assert_passed(if isolated { 3 } else { 2 });
        assert_eq!(
            run.covered("T\\A\\b_same_worker"),
            vec![place("src/conf.php", 3)],
            "isolated: {isolated}"
        );
        if isolated {
            assert_eq!(
                run.covered("T\\A\\c_new_process"),
                vec![place("src/conf.php", 3)]
            );
        }
    }

    let only_isolated_after = Project::new().file("src/conf.php", SWAPPED_CONF).tests(
        "A",
        &format!("{SWAPS_CONF}#[Test, Isolated] function c_new_process(): void {{ assert_eq(1, include dirname(__DIR__) . '/src/conf.php'); }}\n"),
    );
    age(&only_isolated_after, &["src/conf.php"], 10);

    let run = only_isolated_after.coverage();

    run.assert_passed(2);
    assert_eq!(
        run.covered("T\\A\\c_new_process"),
        vec![place("src/conf.php", 3)]
    );
}

#[test]
fn worker_started_again_and_the_process_of_an_isolated_test_run_the_instrumented_code() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "require_once __DIR__ . '/../src/twice.php';\n\
         #[Test] function crashes(): void { exit(3); }\n\
         #[Test] function after(): void { assert_eq(4, \\twice(2)); }\n\
         #[Test, Isolated] function alone(): void { assert_eq(6, \\twice(3)); }\n",
    );

    let run = project.coverage();

    assert_eq!(run.summary()["passed"], 2, "{}{}", run.stdout, run.stderr);
    assert_eq!(run.covered("T\\A\\after"), vec![place("src/twice.php", 4)]);
    assert_eq!(run.covered("T\\A\\alone"), vec![place("src/twice.php", 4)]);
}

#[test]
fn missing_sources_directory_with_coverage_is_an_error_before_the_run() {
    let project = Project::new().tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    fs::remove_dir(project.root().join("src")).expect("消せる");

    let plain = project.plain();
    let covered = project.coverage();

    plain.assert_passed(1);
    assert_eq!(covered.code, Some(2));
    assert_eq!(covered.lines[0]["type"], "error", "{}", covered.stdout);
    assert_eq!(covered.lines[0]["kind"], "config");
}

#[test]
fn source_file_with_a_syntax_error_with_coverage_is_an_error_before_the_run() {
    let project = Project::new()
        .file("src/broken.php", "<?php\nfunction f() {\n  $a = ;\n}\n")
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");

    let covered = project.coverage();

    assert_eq!(covered.code, Some(2));
    assert_eq!(covered.lines[0]["kind"], "syntax", "{}", covered.stdout);
    assert_eq!(covered.lines[0]["locations"][0]["file"], "src/broken.php");
    assert_eq!(covered.lines[0]["locations"][0]["line"], 3);
}

#[test]
fn file_written_just_before_the_run_is_run_instrumented() {
    let project = Project::new().tests(
        "A",
        "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );
    // 書いた直後(更新時刻が今)のファイルは、php の既定の設定では2秒の間キャッシュに入れない
    let project = project.file("src/twice.php", TWICE);

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
}

#[test]
fn file_that_a_test_rewrites_and_includes_again_runs_its_new_content_every_time() {
    let project = Project::new().tests(
        "A",
        "#[Test] function rewrites(): void {\n\
         $file = dirname(__DIR__) . '/var/generated.php';\n\
         @mkdir(dirname($file));\n\
         $seen = [];\n\
         for ($i = 0; $i < 50; $i++) {\n\
             file_put_contents($file, \"<?php return {$i};\");\n\
             $seen[] = include $file;\n\
         }\n\
         assert_eq(range(0, 49), $seen);\n\
         }\n",
    );

    project.coverage().assert_passed(1);
}

#[test]
fn coverage_with_the_opcache_settings_of_the_user_set_against_it_still_reaches_and_leaves_the_cache_of_the_user_alone()
 {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
        );
    let ini = project.logs.path().join("ini");
    let user_cache = project.logs.path().join("user-cache");
    fs::create_dir_all(&ini).expect("作れる");
    fs::create_dir_all(&user_cache).expect("作れる");
    let blacklist = project.logs.path().join("blacklist.txt");
    fs::write(
        &blacklist,
        format!("{}/*\n", project.root().join("src").display()),
    )
    .expect("書ける");
    let preload = project.logs.path().join("preload.php");
    fs::write(&preload, "<?php\nthrow new Exception('preload');\n").expect("書ける");
    fs::write(
        ini.join("zz-hostile.ini"),
        format!(
            "opcache.enable=0\nopcache.validate_timestamps=0\nopcache.file_cache_only=1\n\
             opcache.file_cache={}\nopcache.restrict_api=/nowhere\nopcache.blacklist_filename={}\n\
             opcache.preload={}\nopcache.jit=tracing\nopcache.jit_buffer_size=16M\nopcache.save_comments=0\n\
             opcache.memory_consumption=16\nopcache.max_accelerated_files=200\nopcache.record_warnings=0\n\
             opcache.max_file_size=10\nopcache.revalidate_freq=60\nopcache.file_update_protection=60\n",
            user_cache.display(),
            blacklist.display(),
            preload.display()
        ),
    )
    .expect("書ける");
    let scan = format!(":{}", ini.display());

    let run = project.run(&["--coverage"], &[("PHP_INI_SCAN_DIR", &scan)]);

    run.assert_passed(1);
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
    assert_eq!(
        fs::read_dir(&user_cache).expect("読める").count(),
        0,
        "利用者のキャッシュの置き場に書かれた"
    );
}

/// `ini` の内容を、利用者の php の設定(`PHP_INI_SCAN_DIR` で読ませる追加の ini)にして実行する。
fn run_with_user_ini(project: &Project, args: &[&str], ini: &str) -> Run {
    let dir = project.logs.path().join("ini");
    fs::create_dir_all(&dir).expect("作れる");
    fs::write(dir.join("zz-user.ini"), ini).expect("書ける");
    let scan = format!(":{}", dir.display());
    project.run(args, &[("PHP_INI_SCAN_DIR", &scan)])
}

#[test]
fn old_file_that_a_test_rewrites_and_includes_again_runs_its_new_content_whatever_the_user_sets_for_revalidation()
 {
    let project = Project::new()
        .file("var/v.php", "<?php\nreturn 1;\n")
        .tests(
            "A",
            "#[Test] function rewrites_an_old_file(): void {\n\
             $file = dirname(__DIR__) . '/var/v.php';\n\
             $a = include $file;\n\
             file_put_contents($file, \"<?php\\nreturn 2;\\n\");\n\
             $b = include $file;\n\
             assert_eq([1, 2], [$a, $b]);\n\
             }\n",
        );
    for ini in [
        "opcache.validate_timestamps=0\n",
        "opcache.revalidate_freq=60\n",
    ] {
        fs::write(project.root().join("var/v.php"), "<?php\nreturn 1;\n").expect("書ける");
        age(&project, &["var/v.php"], 3600);

        let run = run_with_user_ini(&project, &["--coverage"], ini);

        assert_eq!(run.code, Some(0), "{ini}{}{}", run.stdout, run.stderr);
    }
}

#[test]
fn doc_comments_of_the_test_file_are_kept_with_coverage_when_the_user_drops_them() {
    let project = Project::new().tests(
        "A",
        "/** 説明 */\nfunction documented(): void {}\n\
         #[Test] function reads(): void { assert_eq('/** 説明 */', (new \\ReflectionFunction('T\\A\\documented'))->getDocComment()); }\n",
    );

    // 書いた直後のファイルは、ワーカーの OPcache がキャッシュに入れないので古くする
    age(&project, &["tests/A.php"], 3600);

    let plain = run_with_user_ini(&project, &[], "opcache.save_comments=0\n");
    let covered = run_with_user_ini(&project, &["--coverage"], "opcache.save_comments=0\n");

    plain.assert_passed(1);
    covered.assert_passed(1);
}

#[test]
fn is_readable_of_an_included_file_made_unreadable_is_false_with_coverage_when_the_user_enables_the_file_override()
 {
    let project = Project::new()
        .file("var/locked.php", "<?php\nreturn 1;\n")
        .tests(
            "A",
            "#[Test] function unreadable(): void {\n\
             $file = dirname(__DIR__) . '/var/locked.php';\n\
             include $file;\n\
             chmod($file, 0);\n\
             try {\n\
                 assert_false(is_readable($file));\n\
             } finally {\n\
                 chmod($file, 0644);\n\
             }\n\
             }\n",
        );
    age(&project, &["var/locked.php"], 3600);

    let ini = "opcache.enable_cli=1\nopcache.enable_file_override=1\n";
    let plain = run_with_user_ini(&project, &[], "opcache.enable_file_override=1\n");
    let covered = run_with_user_ini(&project, &["--coverage"], ini);

    plain.assert_passed(1);
    covered.assert_passed(1);
}

#[test]
fn opcache_settings_of_the_user_that_make_php_write_logs_and_opcodes_leave_stderr_as_without_coverage()
 {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n\
             #[Test, Isolated] function b(): void { require __DIR__ . '/../src/twice.php'; assert_eq(6, \\twice(3)); }\n",
        );
    let ini = project.logs.path().join("ini");
    fs::create_dir_all(&ini).expect("作れる");
    fs::write(
        ini.join("zz-verbose.ini"),
        "opcache.log_verbosity_level=4\nopcache.opt_debug_level=0x30000\n",
    )
    .expect("書ける");
    let scan = format!(":{}", ini.display());

    let plain = project.run(&[], &[("PHP_INI_SCAN_DIR", &scan)]);
    let covered = project.run(&["--coverage"], &[("PHP_INI_SCAN_DIR", &scan)]);

    plain.assert_passed(2);
    covered.assert_passed(2);
    assert_eq!(plain.stderr, covered.stderr);
    assert_eq!(covered.covered("T\\A\\b"), vec![place("src/twice.php", 4)]);
}

/// `file` の stream wrapper を、読み込む PHP のソースから `final ` を取り除くもの(ソースを書き換える道具が
/// この方法を使う)に差し替える関数 `replace_file_wrapper()`。
const REWRITING_WRAPPER: &str = r#"<?php
final class RewritingWrapper
{
    /** @var resource|null */
    public $context;
    /** @var resource|false */
    private $handle = false;
    private string $path = '';

    public static function register(): void
    {
        stream_wrapper_unregister('file');
        stream_wrapper_register('file', self::class);
    }

    private static function native(callable $step): mixed
    {
        stream_wrapper_restore('file');
        try {
            return $step();
        } finally {
            self::register();
        }
    }

    public function stream_open(string $path, string $mode, int $options, ?string &$opened): bool
    {
        $this->path = $path;
        $handle = self::native(static fn () => @fopen($path, $mode));
        if ($handle !== false && ($options & 128) !== 0) {
            $source = stream_get_contents($handle);
            fclose($handle);
            $handle = fopen('php://memory', 'r+');
            fwrite($handle, str_replace('final class', 'class', $source));
            rewind($handle);
        }
        $this->handle = $handle;
        return $handle !== false;
    }

    public function stream_read(int $count): string|false { return fread($this->handle, $count); }
    public function stream_write(string $data): int|false { return fwrite($this->handle, $data); }
    public function stream_eof(): bool { return feof($this->handle); }
    public function stream_close(): void { fclose($this->handle); }
    public function stream_flush(): bool { return fflush($this->handle); }
    public function stream_tell(): int|false { return ftell($this->handle); }
    public function stream_seek(int $offset, int $whence): bool { return fseek($this->handle, $offset, $whence) === 0; }
    // 書き換えた内容ではなく、元のファイルの情報を返す(ソースを書き換える道具はそうする。OPcache は、これで
    // キャッシュにあるコードを使ってよいかを判断する)
    public function stream_stat(): array|false { $path = $this->path; return self::native(static fn () => @stat($path)); }
    public function stream_set_option(int $option, int $arg1, ?int $arg2): bool { return false; }
    public function stream_lock(int $operation): bool { return true; }
    public function url_stat(string $path, int $flags): array|false
    {
        return self::native(static fn () => ($flags & STREAM_URL_STAT_LINK) !== 0 ? @lstat($path) : @stat($path));
    }
}

function replace_file_wrapper(): void
{
    RewritingWrapper::register();
}
"#;

const LOCKED: &str = "<?php\nnamespace App;\n\nfinal class Locked\n{\n    public function value(): int\n    {\n        return 1;\n    }\n}\n";

/// `final` を外す wrapper が効いて、`final` のクラスを継承できたかを確かめるテスト。
const EXTENDS_LOCKED: &str = "#[Test] function rewritten(): void {\n\
     assert_false((new \\ReflectionClass(\\App\\Locked::class))->isFinal());\n\
     assert_eq(1, (new \\App\\Locked())->value());\n\
     }\n";

/// 標準エラー出力の、wrapper を差し替えたことを知らせる行の数。
fn wrapper_notices(run: &Run) -> usize {
    run.stderr
        .matches("stream wrapper を差し替えました")
        .count()
}

/// 標準エラー出力の、OPcache が止められたことを知らせる行の数。
fn opcache_notices(run: &Run) -> usize {
    run.stderr.matches("OPcache を止めました").count()
}

fn rewriting_project(bootstrap_replaces: bool) -> Project {
    let bootstrap = if bootstrap_replaces {
        format!("{AUTOLOAD}\nrequire __DIR__ . '/wrapper.php';\nreplace_file_wrapper();\n")
    } else {
        format!("{AUTOLOAD}\nrequire __DIR__ . '/wrapper.php';\n")
    };
    Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file("tests/bootstrap.php", &bootstrap)
        .file("tests/wrapper.php", REWRITING_WRAPPER)
        .file("src/Locked.php", LOCKED)
}

#[test]
fn bootstrap_that_replaces_the_file_wrapper_gets_the_same_results_with_coverage_and_one_line_on_stderr()
 {
    let project = rewriting_project(true)
        .tests("A", EXTENDS_LOCKED)
        .tests("B", EXTENDS_LOCKED)
        .tests(
            "C",
            &EXTENDS_LOCKED.replace(
                "#[Test] function rewritten",
                "#[Test, Isolated] function rewritten",
            ),
        );

    for workers in ["1", "3"] {
        let plain = project.run(&["--workers", workers], &[]);
        let covered = project.run(&["--coverage", "--workers", workers], &[]);

        plain.assert_passed(3);
        assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
        assert_eq!(wrapper_notices(&covered), 1, "{}", covered.stderr);
        assert_eq!(wrapper_notices(&plain), 0, "{}", plain.stderr);
        assert_eq!(opcache_notices(&covered), 0, "{}", covered.stderr);
        covered.assert_no_ptest_paths();
    }
}

#[test]
fn bootstrap_or_setup_that_turns_opcache_off_gets_the_same_results_with_coverage_and_one_line_on_stderr()
 {
    let uses_twice = "#[Test] function a(): void { require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n";
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nini_set('opcache.enable', false);\n",
        )
        .file("src/twice.php", TWICE)
        .tests("A", uses_twice)
        .tests("B", uses_twice)
        .tests("C", &uses_twice.replace("#[Test]", "#[Test, Isolated]"));

    for workers in ["1", "3"] {
        let plain = project.run(&["--workers", workers], &[]);
        let covered = project.run(&["--coverage", "--workers", workers], &[]);

        plain.assert_passed(3);
        assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
        assert_eq!(opcache_notices(&covered), 1, "{}", covered.stderr);
        assert_eq!(wrapper_notices(&covered), 0, "{}", covered.stderr);
        assert_eq!(opcache_notices(&plain), 0, "{}", plain.stderr);
        covered.assert_no_ptest_paths();
    }

    let setup = Project::new()
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            &format!("#[BeforeEach] function off(): void {{ ini_set('opcache.enable', 'off'); }}\n{uses_twice}"),
        );

    let plain = setup.plain();
    let covered = setup.coverage();

    plain.assert_passed(1);
    assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
    assert_eq!(opcache_notices(&covered), 1, "{}", covered.stderr);
}

#[test]
fn setup_of_a_test_that_replaces_the_file_wrapper_gets_the_same_results_with_coverage() {
    let project = rewriting_project(false).tests(
        "A",
        &format!(
            "#[BeforeEach] function replace(): void {{ \\replace_file_wrapper(); }}\n{EXTENDS_LOCKED}"
        ),
    );

    let plain = project.plain();
    let covered = project.coverage();

    plain.assert_passed(1);
    assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
    assert_eq!(wrapper_notices(&covered), 1, "{}", covered.stderr);
    assert_eq!(opcache_notices(&covered), 0, "{}", covered.stderr);
}

/// 標準エラー出力の、wrapper の差し替えを見つける前に `file` が読み込まれたことを知らせる行の数。
fn loaded_before_notices(run: &Run, file: &str) -> usize {
    run.stderr
        .lines()
        .filter(|line| line.contains(file) && line.contains("差し替えを ptest が見つける前に"))
        .count()
}

/// 前準備で `file` の stream wrapper を `class` に差し替えるテストファイル。`class` は、開かれたパスを
/// `$path`、開くモードを `$mode` として受け、`stream_open` の本体を `open` にする。
fn wrapper_test_file(class: &str, open: &str, tests: &str) -> String {
    format!(
        "final class {class} {{\n\
         public static array $opened = [];\n\
         public $context; private $h;\n\
         public function stream_open($path, $mode, $options, &$opened) {{ {open} stream_wrapper_restore('file'); try {{ $this->h = fopen($path, $mode); }} finally {{ stream_wrapper_unregister('file'); stream_wrapper_register('file', self::class); }} return $this->h !== false; }}\n\
         public function stream_read($n) {{ return fread($this->h, $n); }}\n\
         public function stream_eof() {{ return feof($this->h); }}\n\
         public function stream_stat() {{ return fstat($this->h); }}\n\
         public function stream_close() {{ fclose($this->h); }}\n\
         public function stream_set_option($o, $a, $b) {{ return false; }}\n\
         }}\n\
         #[BeforeEach] function replace(): void {{ {class}::$opened = []; stream_wrapper_unregister('file'); stream_wrapper_register('file', {class}::class); }}\n\
         {tests}"
    )
}

#[test]
fn exception_that_the_wrapper_of_the_user_throws_at_the_check_of_ptest_does_not_reach_the_test() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &wrapper_test_file(
            "Strict",
            "if (!str_ends_with($path, 'A.php')) { throw new \\LogicException('unexpected file access: ' . basename($path)); }",
            "#[Test] function reads(): void { $s = file_get_contents(__FILE__); stream_wrapper_restore('file'); assert_true(strlen($s) > 0); }\n\
             #[Test] function second(): void { stream_wrapper_restore('file'); assert_true(true); }\n",
        ),
    );

    let plain = project.plain();
    let covered = project.coverage();

    plain.assert_passed(2);
    assert_eq!(
        plain.results(),
        covered.results(),
        "{}{}",
        covered.stdout,
        covered.stderr
    );
    assert_eq!(wrapper_notices(&covered), 1, "{}", covered.stderr);
    covered.assert_no_ptest_paths();
}

#[test]
fn the_wrapper_of_the_user_sees_one_access_from_ptest_and_it_is_the_check() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &wrapper_test_file(
            "Rec",
            "self::$opened[] = basename($path);",
            "#[Test] function records(): void { file_get_contents(__FILE__); stream_wrapper_restore('file'); fail(json_encode(Rec::$opened)); }\n",
        ),
    );

    let message = |run: &Run| {
        run.failures()["T\\A\\records"]["failures"][0]["message"]
            .as_str()
            .expect("文字列")
            .to_owned()
    };
    let plain = project.plain();
    let covered = project.coverage();

    assert_eq!(message(&plain), "[\"A.php\"]");
    assert_eq!(
        message(&covered),
        "[\"ptest.php\",\"A.php\"]",
        "{}",
        covered.stderr
    );
}

#[test]
fn test_with_open_basedir_set_sees_no_warning_nor_last_error_from_the_check_of_ptest() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "final class S { public static array $errs = []; }\n\
             #[BeforeEach] function narrow(): void { S::$errs = []; set_error_handler(function ($n, $m) { S::$errs[] = $m; return true; }); ini_set('open_basedir', __DIR__ . PATH_SEPARATOR . dirname(__DIR__) . '/src'); error_clear_last(); }\n\
             #[Test, Isolated] function nothing_reported(): void { $last = error_get_last(); restore_error_handler(); assert_eq([[], null], [S::$errs, $last]); }\n\
             #[Test] function same_in_a_worker(): void { $last = error_get_last(); restore_error_handler(); assert_eq([[], null], [S::$errs, $last]); }\n",
        );

    let plain = project.plain();
    let covered = project.coverage();

    plain.assert_passed(2);
    assert_eq!(
        plain.results(),
        covered.results(),
        "{}{}",
        covered.stdout,
        covered.stderr
    );
    assert_eq!(wrapper_notices(&covered), 0, "{}", covered.stderr);
}

#[test]
fn check_that_cannot_open_its_file_because_descriptors_ran_out_keeps_the_instrumented_code_on() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "final class Fd { public static array $h = []; }\n\
         #[Test] function a_runs_out(): void { while (($h = @fopen('/dev/null', 'r')) !== false) { Fd::$h[] = $h; } error_clear_last(); assert_true(count(Fd::$h) > 10); }\n\
         #[Test] function b_later(): void { $last = error_get_last(); Fd::$h = []; require dirname(__DIR__) . '/src/twice.php'; assert_eq([null, 4], [$last, \\twice(2)]); }\n",
    );

    let plain = project.run_with_file_limit(256, &["--workers", "1"]);
    let covered = project.run_with_file_limit(256, &["--coverage", "--workers", "1"]);

    plain.assert_passed(2);
    assert_eq!(
        plain.results(),
        covered.results(),
        "{}{}",
        covered.stdout,
        covered.stderr
    );
    assert_eq!(covered.stderr, "");
    assert_eq!(
        covered.covered("T\\A\\b_later"),
        vec![place("src/twice.php", 4)]
    );
}

#[test]
fn wrapper_replaced_or_opcache_turned_off_in_the_body_of_the_last_test_is_noticed() {
    let replaces_in_body = |isolated: bool| {
        let attribute = if isolated {
            "#[Test, Isolated]"
        } else {
            "#[Test]"
        };
        format!(
            "{attribute} function rewritten(): void {{\n\
             \\replace_file_wrapper();\n\
             require_once __DIR__ . '/../src/Locked.php';\n\
             assert_false((new \\ReflectionClass(\\App\\Locked::class))->isFinal());\n\
             }}\n"
        )
    };
    for isolated in [false, true] {
        let project = rewriting_project(false).tests("A", &replaces_in_body(isolated));

        let covered = project.coverage();

        assert_eq!(
            wrapper_notices(&covered),
            1,
            "isolated: {isolated}\n{}",
            covered.stderr
        );
        assert_eq!(
            loaded_before_notices(&covered, "src/Locked.php"),
            1,
            "{}",
            covered.stderr
        );
    }

    let turns_off = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function off(): void { ini_set('opcache.enable', '0'); assert_true(true); }\n",
    );

    let covered = turns_off.coverage();

    covered.assert_passed(1);
    assert_eq!(opcache_notices(&covered), 1, "{}", covered.stderr);
}

#[test]
fn source_file_loaded_after_the_wrapper_is_replaced_and_before_the_next_check_is_named_once_on_stderr()
 {
    let locked = "require __DIR__ . '/../src/Locked.php';\n";
    let in_bootstrap = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            &format!("<?php\nrequire __DIR__ . '/wrapper.php';\nreplace_file_wrapper();\n{locked}"),
        )
        .file("tests/wrapper.php", REWRITING_WRAPPER)
        .file("src/Locked.php", LOCKED)
        .tests("A", EXTENDS_LOCKED)
        .tests("B", EXTENDS_LOCKED)
        .tests(
            "C",
            &EXTENDS_LOCKED.replace(
                "#[Test] function rewritten",
                "#[Test, Isolated] function rewritten",
            ),
        );
    let in_test_file = rewriting_project(false).tests(
        "A",
        &format!("\\replace_file_wrapper();\n{locked}{EXTENDS_LOCKED}"),
    );
    let in_setup = rewriting_project(false).tests(
        "A",
        &format!(
            "#[BeforeEach] function replace(): void {{ \\replace_file_wrapper(); require_once __DIR__ . '/../src/Locked.php'; }}\n{EXTENDS_LOCKED}"
        ),
    );

    for (project, workers) in [
        (&in_bootstrap, "1"),
        (&in_bootstrap, "3"),
        (&in_test_file, "1"),
        (&in_setup, "1"),
    ] {
        let plain = project.run(&["--workers", workers], &[]);
        let covered = project.run(&["--coverage", "--workers", workers], &[]);

        assert_eq!(plain.code, Some(0), "{}{}", plain.stdout, plain.stderr);
        assert_eq!(
            loaded_before_notices(&covered, "src/Locked.php"),
            1,
            "{}",
            covered.stderr
        );
        assert_eq!(wrapper_notices(&covered), 1, "{}", covered.stderr);
        assert_eq!(plain.stderr, "");
        covered.assert_no_ptest_paths();
    }
}

#[test]
fn source_file_loaded_before_the_wrapper_is_replaced_in_an_earlier_step_is_not_named() {
    let project = with_autoload(Project::new())
        .file(
            "tests/bootstrap.php",
            &format!("{AUTOLOAD}\nrequire __DIR__ . '/wrapper.php';\nrequire __DIR__ . '/../src/twice.php';\n"),
        )
        .file("tests/wrapper.php", REWRITING_WRAPPER)
        .file("src/twice.php", TWICE)
        .file("src/Locked.php", LOCKED)
        .tests(
            "A",
            &format!("#[BeforeEach] function replace(): void {{ \\replace_file_wrapper(); }}\n{EXTENDS_LOCKED}"),
        );

    let covered = project.coverage();

    covered.assert_passed(1);
    assert_eq!(wrapper_notices(&covered), 1, "{}", covered.stderr);
    assert_eq!(
        loaded_before_notices(&covered, "src/"),
        0,
        "{}",
        covered.stderr
    );
}

/// 設定の `php` を、`script` の後で php を起動するスクリプトにする。`script` の中では、`$*` が php に渡す引数、
/// `$root` がプロジェクトのルート。
fn wrap_php(project: &Project, script: &str) {
    let path = project.root().join("bin/php.sh");
    fs::create_dir_all(path.parent().expect("親がある")).expect("作れる");
    fs::write(
        &path,
        format!("#!/bin/sh\nroot=\"$(dirname \"$0\")/..\"\n{script}\nexec php \"$@\"\n"),
    )
    .expect("書ける");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("権限を変えられる");
    fs::write(
        project.root().join("ptest.toml"),
        format!("php = \"{}\"\n", path.display()),
    )
    .expect("書ける");
}

/// 実行の中止(終了コード 2)の行。
fn stopped(run: &Run) -> &Value {
    assert_eq!(run.code, Some(2), "{}{}", run.stdout, run.stderr);
    let error = run.lines.last().expect("行がある");
    assert_eq!(error["type"], "error", "{}", run.stdout);
    error
}

#[test]
fn worker_that_finds_a_target_missing_from_the_cache_stops_the_run() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );
    wrap_php(
        &project,
        "case \"$*\" in *worker.php*) find \"$root/.ptest\" -name '*.bin' -delete ;; esac",
    );

    let run = project.coverage();

    let error = stopped(&run);
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("src/twice.php"), "{message}");
    assert!(message.contains("中止"), "{message}");
    assert_eq!(run.lines.iter().filter(|l| l["type"] == "test").count(), 0);
    run.assert_no_ptest_paths();
}

#[test]
fn shared_memory_of_opcache_that_fills_up_stops_the_run() {
    let mut project = Project::new();
    for i in 0..240 {
        project = project.file(
            &format!("src/f{i}.php"),
            &format!("<?php\nfunction f{i}(): int\n{{\n    return {i};\n}}\n"),
        );
    }
    let project = project.tests(
        "A",
        "#[Test] function loads(): void {\n\
         foreach (glob(__DIR__ . '/../src/*.php') as $file) { require_once $file; }\n\
         assert_eq(1, \\f1());\n\
         }\n\
         #[Test] function next(): void { assert_true(true); }\n",
    );

    let plain = project.plain();
    let run = project.run(&["--coverage"], &[("PTEST_OPCACHE_MAX_FILES", "200")]);

    plain.assert_passed(2);
    let error = stopped(&run);
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("満杯"), "{message}");
    assert_eq!(
        run.lines.iter().filter(|l| l["type"] == "test").count(),
        0,
        "{}",
        run.stdout
    );
}

#[test]
fn php_with_opcache_that_cannot_start_stops_the_run_with_what_php_wrote() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    wrap_php(
        &project,
        "case \"$*\" in *opcache.enable=1*worker.php*) echo 'Fatal Error Unable to allocate shared memory segment' >&2; exit 254 ;; esac",
    );

    let plain = project.plain();
    let run = project.coverage();

    plain.assert_passed(1);
    let error = stopped(&run);
    let message = error["message"].as_str().expect("文字列");
    assert!(
        message.contains("Unable to allocate shared memory segment"),
        "{message}"
    );
    assert!(message.contains("254"), "{message}");
}

#[test]
fn source_file_rewritten_during_the_run_does_not_stop_a_worker_started_after_it() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function rewrites(): void {\n\
         $file = __DIR__ . '/../src/twice.php';\n\
         file_put_contents($file, str_replace('$n * 2', '$n + $n', file_get_contents($file)));\n\
         touch($file, time() + 10);\n\
         assert_true(true);\n\
         }\n\
         #[Test] function crashes(): void { exit(3); }\n\
         #[Test] function after(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );

    let run = project.coverage();

    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["passed"], 2, "{}", run.stdout);
    // 書き換えた後のコードは計装されていないので、通った行は届かない
    assert_eq!(run.covered("T\\A\\after"), Vec::new());
}

#[test]
fn source_file_deleted_during_the_run_does_not_stop_a_process_started_after_it() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file("src/tmp.php", "<?php\nfunction tmp(): int\n{\n    return 1;\n}\n")
        .tests(
            "A",
            "#[Test] function deletes(): void { unlink(dirname(__DIR__) . '/src/tmp.php'); assert_true(true); }\n\
             #[Test, Isolated] function alone(): void { require dirname(__DIR__) . '/src/twice.php'; assert_eq(4, \\twice(2)); }\n",
        );

    let run = project.coverage();

    run.assert_passed(2);
    assert_eq!(run.covered("T\\A\\alone"), vec![place("src/twice.php", 4)]);
}

#[test]
fn source_files_that_the_auto_prepend_file_of_the_user_loads_run_instrumented() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file(
            "src/conf.php",
            "<?php\nreturn function (): int {\n    return 1;\n};\n",
        )
        .file(
            "prepend.php",
            "<?php\nrequire_once __DIR__ . '/src/twice.php';\n$GLOBALS['conf'] = require __DIR__ . '/src/conf.php';\n",
        )
        .tests(
            "A",
            "#[Test] function declared(): void { assert_eq(4, \\twice(2)); }\n\
             #[Test] function returned(): void { assert_eq(1, ($GLOBALS['conf'])()); }\n",
        );
    let prepend = project.root().join("prepend.php");
    wrap_php(
        &project,
        &format!("set -- -d auto_prepend_file='{}' \"$@\"", prepend.display()),
    );

    let plain = project.plain();
    let run = project.coverage();

    plain.assert_passed(2);
    run.assert_passed(2);
    assert_eq!(
        run.covered("T\\A\\declared"),
        vec![place("src/twice.php", 4)]
    );
    assert_eq!(
        run.covered("T\\A\\returned"),
        vec![place("src/conf.php", 3)]
    );
}

#[test]
fn coverage_with_the_opcache_of_the_user_enabled_with_another_file_cache_reaches_and_leaves_that_cache_alone()
 {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );
    let ini = project.logs.path().join("ini");
    let user_cache = project.logs.path().join("user-cache");
    fs::create_dir_all(&ini).expect("作れる");
    fs::create_dir_all(&user_cache).expect("作れる");
    fs::write(
        ini.join("zz-user.ini"),
        format!(
            "opcache.enable=1\nopcache.enable_cli=1\nopcache.file_cache={}\nopcache.file_cache_only=0\nopcache.file_update_protection=0\n",
            user_cache.display()
        ),
    )
    .expect("書ける");
    let scan = format!(":{}", ini.display());

    let run = project.run(&["--coverage"], &[("PHP_INI_SCAN_DIR", &scan)]);

    run.assert_passed(1);
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
    assert_eq!(
        fs::read_dir(&user_cache).expect("読める").count(),
        0,
        "利用者のキャッシュの置き場に書かれた"
    );
    // この設定の php は、--coverage でなければ利用者の置き場に書く(上の確認が、置き場を見ていることの確かめ)
    project
        .run(&[], &[("PHP_INI_SCAN_DIR", &scan)])
        .assert_passed(1);
    assert!(fs::read_dir(&user_cache).expect("読める").count() > 0);
}

/// 設定の `php` を、`-d auto_prepend_file=<prepend>` を付けて php を起動するスクリプトにする。`extra` は php に
/// 渡す引数を足す。
fn use_auto_prepend(project: &Project, prepend: &str, extra: &str) {
    wrap_php(
        project,
        &format!("set -- {extra} -d auto_prepend_file='{prepend}' \"$@\""),
    );
}

const CONF: &str = "<?php\nreturn function (): int {\n    return 1;\n};\n";

#[test]
fn auto_prepend_file_of_the_user_that_runs_source_code_gets_the_same_result_with_coverage() {
    let project = Project::new()
        .file("src/conf.php", CONF)
        .file(
            "prepend.php",
            "<?php\n$GLOBALS['conf'] = require __DIR__ . '/src/conf.php';\n$GLOBALS['value'] = ($GLOBALS['conf'])();\n",
        )
        .tests(
            "A",
            "#[Test] function a(): void { $f = require __DIR__ . '/../src/conf.php'; assert_eq(1, $f()); assert_eq(1, $GLOBALS['value']); }\n",
        );
    let prepend = project.root().join("prepend.php");
    use_auto_prepend(&project, &prepend.display().to_string(), "");

    let plain = project.plain();
    let run = project.coverage();

    plain.assert_passed(1);
    run.assert_passed(1);
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/conf.php", 3)]);
}

#[test]
fn auto_prepend_file_of_the_user_runs_once_in_every_process_before_the_bootstrap_with_coverage() {
    let log = "file_put_contents(dirname(__DIR__) . '/order.log', '%s ' . getmypid() . \"\\n\", FILE_APPEND);";
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file("prepend.php", &format!("<?php\n{}\n", log.replace("dirname(__DIR__)", "__DIR__").replace("%s", "prepend")))
        .file("ptest.toml", "")
        .file("tests/bootstrap.php", &format!("<?php\n{}\n", log.replace("%s", "bootstrap")))
        .tests(
            "A",
            "#[Test] function crashes(): void { exit(3); }\n\
             #[Test] function after(): void { require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n\
             #[Test, Isolated] function alone(): void { require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
        );
    let prepend = project.root().join("prepend.php");
    use_auto_prepend(&project, &prepend.display().to_string(), "");
    let toml = fs::read_to_string(project.root().join("ptest.toml")).expect("読める");
    fs::write(
        project.root().join("ptest.toml"),
        format!("{toml}bootstrap = \"tests/bootstrap.php\"\n"),
    )
    .expect("書ける");

    let run = project.coverage();

    assert_eq!(run.summary()["passed"], 2, "{}{}", run.stdout, run.stderr);
    let text = fs::read_to_string(project.root().join("order.log")).expect("読める");
    let mut by_process: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in text.lines() {
        let (what, pid) = line.split_once(' ').expect("2つの欄");
        by_process
            .entry(pid.to_owned())
            .or_default()
            .push(what.to_owned());
    }
    // 最初のワーカー、作り直したワーカー、#[Isolated] のプロセス
    assert_eq!(by_process.len(), 3, "{text}");
    for (pid, order) in &by_process {
        assert_eq!(
            order,
            &vec!["prepend".to_owned(), "bootstrap".to_owned()],
            "{pid}: {text}"
        );
    }
    assert_eq!(run.covered("T\\A\\after"), vec![place("src/twice.php", 4)]);
    assert_eq!(run.covered("T\\A\\alone"), vec![place("src/twice.php", 4)]);
}

#[test]
fn relative_auto_prepend_file_is_found_through_the_include_path_with_coverage() {
    let project = Project::new()
        .file("src/conf.php", CONF)
        .file(
            "lib/prepend.php",
            "<?php\n$GLOBALS['conf'] = require dirname(__DIR__) . '/src/conf.php';\n$GLOBALS['where'] = __FILE__;\n",
        )
        .tests(
            "A",
            "#[Test] function a(): void { assert_eq(1, ($GLOBALS['conf'])()); assert_eq(realpath(__DIR__ . '/../lib/prepend.php'), $GLOBALS['where']); }\n",
        );
    let lib = project.root().join("lib");
    use_auto_prepend(
        &project,
        "prepend.php",
        &format!("-d include_path='.:{}'", lib.display()),
    );

    let plain = project.plain();
    let run = project.coverage();

    plain.assert_passed(1);
    run.assert_passed(1);
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/conf.php", 3)]);
}

#[test]
fn missing_auto_prepend_file_stops_the_run_with_and_without_coverage_with_the_message_of_php() {
    let project = Project::new()
        .file("src/conf.php", CONF)
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    use_auto_prepend(&project, "no-such-prepend.php", "");

    let plain = project.plain();
    let run = project.coverage();

    for run in [&plain, &run] {
        let error = stopped(run);
        let message = error["message"].as_str().expect("文字列");
        assert!(
            message.contains("Failed opening required 'no-such-prepend.php'"),
            "{message}"
        );
    }
    run.assert_no_ptest_paths();
}

#[test]
fn project_without_an_auto_prepend_file_gets_no_prepend_setting_with_coverage() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    log_php_arguments(&project);

    project.coverage().assert_passed(1);

    for worker in php_runs(&project, "worker.php") {
        assert!(!worker.contains("auto_prepend_file"), "{worker}");
    }
}

#[test]
fn source_file_that_php_cannot_compile_even_as_written_is_left_out_and_the_run_goes_on() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file(
            "src/collide.php",
            "<?php\nnamespace N;\nuse Other\\X;\nclass X {\n    public function f(): int\n    {\n        return 1;\n    }\n}\n",
        )
        .tests(
            "A",
            "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n\
             #[Test] function loads_it(): void { require __DIR__ . '/../src/collide.php'; }\n",
        );

    let plain = project.plain();
    let run = project.coverage();

    assert_eq!(plain.code, Some(1), "{}", plain.stdout);
    assert_eq!(
        plain.results(),
        run.results(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
}

const DUP_A: &str = "<?php\nfunction dup(): int\n{\n    return 1;\n}\n";
const DUP_B: &str = "<?php\nfunction dup(): int\n{\n    return 2;\n}\n";

#[test]
fn source_files_that_declare_the_same_function_are_each_instrumented_whatever_the_number_of_workers()
 {
    let project = Project::new()
        .file("src/a.php", DUP_A)
        .file("src/b.php", DUP_B)
        .file(
            "src/c.php",
            "<?php\nfunction other(): int\n{\n    return 3;\n}\n",
        )
        .tests(
            "A",
            "#[Test] function uses_b(): void {\n\
             require __DIR__ . '/../src/b.php';\n\
             require __DIR__ . '/../src/c.php';\n\
             assert_eq(2, \\dup());\n\
             assert_eq(3, \\other());\n\
             }\n",
        )
        .tests("B", "#[Test] function b(): void { assert_true(true); }\n")
        .tests("C", "#[Test] function c(): void { assert_true(true); }\n");

    for workers in ["1", "3"] {
        let run = project.run(&["--coverage", "--workers", workers], &[]);

        run.assert_passed(3);
        assert_eq!(
            run.covered("T\\A\\uses_b"),
            vec![place("src/b.php", 4), place("src/c.php", 4)],
            "workers: {workers}"
        );
    }
}

#[test]
fn child_class_whose_parent_has_two_variants_in_the_sources_runs_with_coverage() {
    let base = |param: &str, value: u32| {
        format!(
            "<?php\nclass Base\n{{\n    public function f({param} $x): int\n    {{\n        return {value};\n    }}\n}}\n"
        )
    };
    let project = Project::new()
        .file("src/a1/Base.php", &base("int", 1))
        .file("src/a2/Base.php", &base("string", 2))
        .file(
            "src/z/Child.php",
            "<?php\nclass Child extends Base\n{\n    public function f(string $x): int\n    {\n        return 3;\n    }\n}\n",
        )
        .tests(
            "A",
            "#[Test] function uses(): void {\n\
             require __DIR__ . '/../src/a2/Base.php';\n\
             require __DIR__ . '/../src/z/Child.php';\n\
             assert_eq(3, (new \\Child())->f('x'));\n\
             }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(run.covered("T\\A\\uses"), vec![place("src/z/Child.php", 6)]);
}

#[test]
fn source_file_whose_modification_time_is_zero_stops_the_run_with_the_cause_and_the_remedy() {
    let project = Project::new()
        .file("src/old.php", TWICE)
        .file("src/twice.php", TWICE)
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    fs::File::options()
        .write(true)
        .open(project.root().join("src/old.php"))
        .expect("開ける")
        .set_modified(std::time::UNIX_EPOCH)
        .expect("更新時刻を変えられる");

    let run = project.coverage();

    let error = stopped(&run);
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("src/old.php"), "{message}");
    assert!(message.contains("更新時刻が 0"), "{message}");
    assert!(message.contains("touch"), "{message}");
    run.assert_no_ptest_paths();
}

#[test]
fn source_file_whose_name_is_too_long_for_the_cache_stops_the_run_with_the_cause() {
    let long = format!("src/{}.php", "a".repeat(248));
    let fits = format!("src/{}.php", "b".repeat(247));
    let project = Project::new()
        .file(&long, TWICE)
        .file(&fits, TWICE)
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");

    let run = project.coverage();

    let error = stopped(&run);
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains(&long), "{message}");
    assert!(!message.contains(&fits), "{message}");
    assert!(message.contains("名前が長すぎ"), "{message}");
    run.assert_no_ptest_paths();
}

#[test]
fn instrumented_copy_that_php_cannot_compile_while_the_original_can_stops_the_run() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");

    let run = project.run(
        &["--coverage"],
        &[("PTEST_BREAK_INSTRUMENTED", "src/twice.php")],
    );

    let error = stopped(&run);
    assert_eq!(error["locations"][0]["file"], "src/twice.php", "{error}");
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("計装"), "{message}");
    run.assert_no_ptest_paths();
}

#[test]
fn bootstrap_or_test_file_that_only_unregisters_the_file_wrapper_gets_the_same_results_with_coverage()
 {
    let in_bootstrap = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/twice.php';\nstream_wrapper_unregister('file');\n",
        )
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function a(): void { assert_eq(4, \\twice(2)); }\n",
        );
    // テストファイルは読み込まれた後なので、その後のテストで sources のファイルを読み込めるかが比べられる
    let in_test_file = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "stream_wrapper_unregister('file');\n\
         #[Test] function loads(): void { $loaded = @include __DIR__ . '/../src/twice.php'; assert_eq(true, function_exists('twice'), (string) $loaded); }\n\
         #[Test] function restores_and_loads(): void { stream_wrapper_restore('file'); require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );

    for project in [&in_bootstrap, &in_test_file] {
        let plain = project.plain();
        let covered = project.coverage();

        assert_eq!(
            plain.results(),
            covered.results(),
            "{}{}",
            covered.stdout,
            covered.stderr
        );
        assert_eq!(plain.code, covered.code);
        assert_eq!(wrapper_notices(&covered), 1, "{}", covered.stderr);
    }
    // 外されたのを見つけた後は、wrapper が戻されても、そのプロセスでは計装済みのコードを使わない
    assert_eq!(
        in_test_file.coverage().covered("T\\A\\restores_and_loads"),
        Vec::new()
    );
}

#[test]
fn test_that_narrows_open_basedir_is_not_taken_for_one_that_replaced_the_file_wrapper() {
    let project = Project::new()
        .file("src/late.php", "<?php\nfunction late_value(): int\n{\n    return 3;\n}\n")
        .tests(
            "A",
            "#[Test] function a_narrows(): void {\n\
             $root = realpath(__DIR__ . '/..');\n\
             ini_set('open_basedir', $root . '/src' . PATH_SEPARATOR . $root . '/tests');\n\
             assert_true(true);\n\
             }\n\
             #[Test] function b_loads_after(): void { require __DIR__ . '/../src/late.php'; assert_eq(3, \\late_value()); }\n",
        );

    let plain = project.run(&["--workers", "1"], &[]);
    let covered = project.run(&["--coverage", "--workers", "1"], &[]);

    plain.assert_passed(2);
    assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
    assert_eq!(wrapper_notices(&covered), 0, "{}", covered.stderr);
    assert_eq!(
        covered.covered("T\\A\\b_loads_after"),
        vec![place("src/late.php", 4)]
    );
}

#[test]
fn php_that_makes_the_cache_and_cannot_start_stops_the_run_with_what_php_wrote() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    wrap_php(
        &project,
        "case \"$*\" in *prime.php*) echo 'Fatal Error Unable to allocate shared memory segment' >&2; exit 254 ;; esac",
    );

    let run = project.coverage();

    let error = stopped(&run);
    let message = error["message"].as_str().expect("文字列");
    assert!(
        message.contains("Unable to allocate shared memory segment"),
        "{message}"
    );
    assert!(message.contains("254"), "{message}");
    assert_eq!(run.lines.iter().filter(|l| l["type"] == "test").count(), 0);
}

#[test]
fn lines_passed_in_the_collection_at_the_end_of_a_worker_go_to_the_test_that_waited_for_it() {
    let project = Project::new()
        .file(
            "src/destructed.php",
            "<?php\nfunction destructed(): void\n{\n    $x = 1;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/destructed.php';\n\
             final class Loop { public ?Loop $self = null; public function __construct() { $this->self = $this; } public function __destruct() { \\destructed(); } }\n\
             #[Test] function warm(): void { assert_true(true); }\n\
             #[Test] function leaves(): void { new Loop(); assert_true(true); }\n\
             #[Test] function last(): void { assert_true(true); }\n",
        );

    let run = project.run(
        &["--coverage", "--workers", "1"],
        &[("PTEST_COLLECT_LIMITS", "0:0:1")],
    );

    run.assert_passed(3);
    assert_eq!(run.summary()["collections_skipped"], true, "{}", run.stdout);
    assert_eq!(run.covered("T\\A\\leaves"), Vec::new());
    assert_eq!(
        run.covered("T\\A\\last"),
        vec![place("src/destructed.php", 4)]
    );
}

/// `files` の更新時刻を、`seconds` 秒前にする。
fn age(project: &Project, files: &[&str], seconds: u64) {
    let when = std::time::SystemTime::now() - Duration::from_secs(seconds);
    for file in files {
        fs::File::options()
            .write(true)
            .open(project.root().join(file))
            .expect("開ける")
            .set_modified(when)
            .expect("更新時刻を変えられる");
    }
}

#[test]
fn unused_array_element_of_an_undefined_variable_fails_with_and_without_coverage_whatever_the_age_of_the_files()
 {
    for aged in [false, true] {
        let project = Project::new()
            .file(
                "src/calc.php",
                "<?php\nfunction calc(int $a): int\n{\n    $debug = [$a, $typo];\n    return $a + 1;\n}\n",
            )
            .tests(
                "A",
                "#[Test] function in_source(): void { require_once __DIR__ . '/../src/calc.php'; assert_eq(2, \\calc(1)); }\n\
                 #[Test] function in_test_file(): void { $x = [1, $typo]; assert_true(true); }\n",
            );
        if aged {
            age(&project, &["src/calc.php", "tests/A.php"], 10);
        }

        let plain = project.plain();
        let covered = project.coverage();

        assert_eq!(plain.summary()["failed"], 2, "{}", plain.stdout);
        assert_eq!(
            plain.results(),
            covered.results(),
            "aged: {aged}\n{}{}",
            covered.stdout,
            covered.stderr
        );
    }
}

/// 時計の秒が変わった直後まで待つ。
fn just_after_a_second_begins() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("1970 年より後");
    std::thread::sleep(
        Duration::from_millis(1050) - Duration::from_nanos(u64::from(now.subsec_nanos())),
    );
}

/// `src/conf.php` を書き換えて読み込み直すテスト。
const REWRITES_CONF: &str = "#[Test] function rewrites(): void {\n\
     $file = dirname(__DIR__) . '/src/conf.php';\n\
     file_put_contents($file, \"<?php\\nreturn (function (): int {\\n    return 2;\\n})();\\n\");\n\
     assert_eq(2, include $file);\n\
     }\n";

#[test]
fn source_file_saved_in_the_second_the_run_starts_and_rewritten_by_a_test_runs_its_new_content() {
    for round in 0..2 {
        let project = Project::new().tests("A", REWRITES_CONF);
        just_after_a_second_begins();
        let project = project.file("src/conf.php", SWAPPED_CONF);

        let run = project.coverage();

        assert_eq!(
            run.code,
            Some(0),
            "round {round}: {}{}",
            run.stdout,
            run.stderr
        );
    }
}

#[test]
fn source_file_dated_in_the_future_does_not_stop_the_wait_for_one_saved_in_the_second_the_run_starts()
 {
    for round in 0..2 {
        let project = Project::new()
            .file(
                "src/other.php",
                "<?php\nfunction other(): int\n{\n    return 1;\n}\n",
            )
            .tests("A", REWRITES_CONF);
        fs::File::options()
            .write(true)
            .open(project.root().join("src/other.php"))
            .expect("開ける")
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_893_456_000))
            .expect("更新時刻を変えられる");
        just_after_a_second_begins();
        let project = project.file("src/conf.php", SWAPPED_CONF);

        let run = project.coverage();

        assert_eq!(
            run.code,
            Some(0),
            "round {round}: {}{}",
            run.stdout,
            run.stderr
        );
    }
}

#[test]
fn run_whose_source_files_are_old_does_not_wait_for_the_second_to_end() {
    let project = Project::new()
        .file("src/conf.php", SWAPPED_CONF)
        .tests("A", REWRITES_CONF);
    age(&project, &["src/conf.php"], 10);
    let fresh = Project::new()
        .file("src/conf.php", SWAPPED_CONF)
        .tests("A", REWRITES_CONF);

    project.coverage().assert_passed(1);
    fresh.coverage().assert_passed(1);

    let names = |project: &Project| -> Vec<String> {
        fs::read_dir(project.root().join(".ptest/coverage"))
            .expect("読める")
            .map(|e| {
                e.expect("読める")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    };
    // 待つかどうかは、ファイルシステムの時計を読むために書くファイルがあるかで分かる
    assert!(
        !names(&project).contains(&"clock".to_owned()),
        "{:?}",
        names(&project)
    );
    assert!(
        names(&fresh).contains(&"clock".to_owned()),
        "{:?}",
        names(&fresh)
    );
}

#[test]
fn message_of_a_failed_assert_with_a_closure_in_its_arguments_is_the_same_with_and_without_coverage()
 {
    let project = Project::new()
        .file(
            "src/check.php",
            "<?php\nnamespace App;\n\nfunction all_positive(array $xs): bool\n{\n    assert((function () use ($xs) {\n        foreach ($xs as $x) {\n            if ($x <= 0) {\n                return false;\n            }\n        }\n        return true;\n    })());\n    return true;\n}\n\nfunction not_empty(array $xs): bool\n{\n    \\assert((function () use ($xs) {\n        return $xs !== [];\n    })());\n    return true;\n}\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/check.php';\n\
             #[Test] function negative(): void { assert_true(\\App\\all_positive([1, -1])); }\n\
             #[Test] function nothing(): void { assert_true(\\App\\not_empty([])); }\n",
        );

    let plain = project.run(&[], &[]);
    let covered = project.coverage();

    assert_eq!(plain.summary()["failed"], 2, "{}", plain.stdout);
    assert_eq!(plain.results(), covered.results(), "{}", covered.stdout);
    assert_eq!(
        covered.covered("T\\A\\negative"),
        vec![place("src/check.php", 6)]
    );
}

#[test]
fn ticks_of_a_source_file_with_a_ticks_declaration_are_counted_the_same_with_and_without_coverage()
{
    let project = Project::new()
        .file(
            "src/t.php",
            "<?php\ndeclare(ticks=1);\nfunction work(): int\n{\n    $a = 1;\n    $b = 2;\n    return $a + $b;\n}\n",
        )
        .tests(
            "A",
            "#[Test] function counts(): void {\n\
             $n = 0;\n\
             $tick = function () use (&$n): void { $n++; };\n\
             register_tick_function($tick);\n\
             require __DIR__ . '/../src/t.php';\n\
             \\work();\n\
             unregister_tick_function($tick);\n\
             fail(\"ticks: {$n}\");\n\
             }\n",
        );

    let plain = project.plain();
    let covered = project.coverage();

    let message = |run: &Run| run.failures()["T\\A\\counts"]["failures"][0]["message"].clone();
    assert!(
        message(&plain)
            .as_str()
            .is_some_and(|m| m.contains("ticks: ")),
        "{}",
        plain.stdout
    );
    assert_eq!(message(&plain), message(&covered), "{}", covered.stderr);
    assert_eq!(covered.covered("T\\A\\counts"), Vec::new());
}

#[test]
fn opcache_turned_off_in_the_collection_at_the_end_of_a_worker_is_noticed() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "final class Loop { public ?Loop $self = null; public function __construct() { $this->self = $this; } public function __destruct() { ini_set('opcache.enable', '0'); } }\n\
         #[Test] function warm(): void { assert_true(true); }\n\
         #[Test] function leaves(): void { new Loop(); assert_true(true); }\n",
    );

    let run = project.run(
        &["--coverage", "--workers", "1"],
        &[("PTEST_COLLECT_LIMITS", "0:0:1")],
    );

    run.assert_passed(2);
    assert_eq!(run.summary()["collections_skipped"], true, "{}", run.stdout);
    assert_eq!(opcache_notices(&run), 1, "{}", run.stderr);
}

#[test]
fn second_run_after_editing_a_source_file_runs_the_new_instrumented_code() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );
    let first = project.coverage();
    first.assert_passed(1);
    assert_eq!(first.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
    // 同じ秒のうちに書き換えても、新しいコードが計装されて実行される
    let project = project.file(
        "src/twice.php",
        "<?php\nfunction twice(int $n): int\n{\n    $m = $n;\n    return $m + $n;\n}\n",
    );

    let second = project.coverage();

    second.assert_passed(1);
    assert_eq!(
        second.covered("T\\A\\a"),
        vec![place("src/twice.php", 4), place("src/twice.php", 5)]
    );
}
