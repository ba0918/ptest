//! 一時的なプロジェクトで `ptest run --coverage` を実行して、計装済みのコードが実行されること、テスト単位の
//! カバレッジが保存され、集計に出ること、結果が `--coverage` の有無で変わらないことを確かめる。
//!
//! 保存したカバレッジは、`ptest_runner::store` で読む。
//!
//! php には、検査の初めにビルドした ptest の拡張を読み込ませる。設定の `php` を、`-d extension=<ビルドした
//! もの>` を足して php を起動するスクリプトにする(利用者の設定で拡張を読み込んでいる場合に当たる)。

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Isolated, Skip, Test};\nuse function Ptest\\{assert_eq, assert_false, assert_true, fail};\n";

/// 1回の実行を待つ上限。
const RUN_LIMIT: Duration = Duration::from_secs(120);

struct Project {
    /// 一時ディレクトリ。消えないように持つ。
    _dir: tempfile::TempDir,
    /// プロジェクトのルート(一時ディレクトリか、その下のディレクトリ)。
    root: std::path::PathBuf,
    /// 検査用の出力と、ptest の出力を受けるファイルの置き場。プロジェクトの外に置く。
    logs: tempfile::TempDir,
}

/// 検査のためのコマンド(`tests/fixtures/`)。検査の中でスクリプトを書いてすぐ実行すると、同時に動く他の検査が
/// 起動したプロセスに書き込みのファイルが引き継がれ、実行に失敗することがある(Text file busy)ので、実行する
/// コマンドは置いてあるものだけにする。
fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// 設定の `php` を、プロジェクトの `bin/php.sh` を sh で実行するコマンドにして、`bin/php.sh` に `body` を書く。
/// `body` は、ptest が php を起動したカレントディレクトリ(プロジェクトのルート)で実行される。
fn use_script(project: &Project, body: &str) {
    let script = project.root().join("bin/php.sh");
    fs::create_dir_all(script.parent().expect("親がある")).expect("作れる");
    fs::write(&script, body).expect("書ける");
    fs::write(
        project.root().join("ptest.toml"),
        format!("php = \"{}\"\n", fixture("scripted-php").display()),
    )
    .expect("書ける");
}

/// 1回の実行の結果。
struct Run {
    lines: Vec<Value>,
    code: Option<i32>,
    stdout: String,
    stderr: String,
    /// 実行の後に保存してあったカバレッジ: テストの ID ごとの、通ったファイルと行。
    covered: BTreeMap<String, Vec<(String, u32)>>,
}

impl Project {
    fn new() -> Self {
        Project::named("")
    }

    /// 一時ディレクトリの下の `name` をルートにしたプロジェクト(`name` が空なら、一時ディレクトリがルート)。
    fn named(name: &str) -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let root = dir.path().join(name);
        fs::create_dir_all(root.join("tests")).expect("tests を作れる");
        fs::create_dir(root.join("src")).expect("src を作れる");
        Project {
            _dir: dir,
            root,
            logs: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        }
        .file("ptest.toml", "")
    }

    /// ptest の拡張を読み込ませて php を起動するコマンド(拡張のパスは、実行のときに環境変数で渡す)。
    fn php(&self) -> std::path::PathBuf {
        fixture("php-with-ptest")
    }

    fn root(&self) -> &Path {
        &self.root
    }

    /// `relative` に `text` を書く。`ptest.toml` に `php` の設定が無ければ、[`Project::php`] を足す。
    fn file(self, relative: &str, text: &str) -> Self {
        let text = if relative == "ptest.toml" && !text.contains("php = ") {
            format!("php = \"{}\"\n{text}", self.php().display())
        } else {
            text.to_owned()
        };
        let text = text.as_str();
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

    fn run_command(&self, command: Command, env: &[(&str, &str)]) -> Run {
        let (code, stdout, stderr) = self.execute(command, env);
        let lines = stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect();
        Run {
            lines,
            code,
            stdout,
            stderr,
            covered: self.saved(),
        }
    }

    /// `command` をプロジェクトのルートで実行し、終了コード、標準出力、標準エラー出力を返す。
    fn execute(&self, mut command: Command, env: &[(&str, &str)]) -> (Option<i32>, String, String) {
        let stdout = self.logs.path().join("stdout");
        let stderr = self.logs.path().join("stderr");
        let mut child = command
            .env("PTEST_TEST_EXTENSION", support::extension())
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
        (
            status.code(),
            fs::read_to_string(&stdout).expect("標準出力は UTF-8"),
            String::from_utf8_lossy(&fs::read(&stderr).expect("読める")).into_owned(),
        )
    }

    fn coverage(&self) -> Run {
        self.run(&["--coverage"], &[])
    }

    fn plain(&self) -> Run {
        self.run(&[], &[])
    }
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

    /// テスト `id` の、保存してあったカバレッジ。
    fn covered(&self, id: &str) -> Vec<(String, u32)> {
        match self.covered.get(id) {
            Some(places) => places.clone(),
            None => panic!(
                "{id} のカバレッジが保存されていない: {:?}\n{}",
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

    /// 計装済みのコードのパスが出ていないこと(php の fatal error の呼び出しの履歴には、`--coverage` の有無に
    /// 関わらず、ptest のライブラリの `.ptest/lib` が出る)。
    fn assert_no_instrumented_paths(&self) {
        for text in [&self.stdout, &self.stderr] {
            assert!(!text.contains(".ptest/instrumented"), "{text}");
            assert!(!text.contains("ptest-extension:"), "{text}");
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
    wrap_php(project, "");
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
fn run_without_coverage_creates_no_instrumented_code_nor_map_and_adds_nothing_to_php() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", "#[Test] function a(): void { assert_eq(4, 2 * 2); }\n");
    log_php_arguments(&project);

    let run = project.plain();

    run.assert_passed(1);
    assert_eq!(ptest_dir_names(project.root()), vec!["lib"]);
    let workers = php_runs(&project, "worker.php");
    assert_eq!(workers.len(), 1, "{workers:?}");
    for worker in &workers {
        assert!(!worker.contains("-d "), "{worker}");
    }
    assert!(run.covered.is_empty());
    assert_eq!(run.summary().get("coverage"), None, "{}", run.stdout);
}

#[test]
fn syntax_check_before_the_tests_uses_the_cores_whatever_the_number_of_workers() {
    let mut project = Project::new();
    for i in 0..4 {
        project = project.file(
            &format!("src/f{i}.php"),
            &format!("<?php\nfunction f{i}(): int\n{{\n    return {i};\n}}\n"),
        );
    }
    let project = project.tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    log_php_arguments(&project);

    project
        .run(&["--coverage", "--workers", "1"], &[])
        .assert_passed(1);

    // 4 つのファイルを、コアの数までの php に、同じ数ずつ(端数は切り上げ)分ける
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let per = 4_usize.div_ceil(cores.min(4));
    let checks = php_runs(&project, "memory_limit=-1 -l");
    assert_eq!(checks.len(), 4_usize.div_ceil(per), "{checks:?}");
}

/// ワーカーを起動した引数のうち、`-d` で渡した設定。
fn settings_of(worker: &str) -> Vec<&str> {
    let words: Vec<&str> = worker.split(' ').collect();
    words
        .windows(2)
        .filter(|pair| pair[0] == "-d")
        .map(|pair| pair[1])
        .collect()
}

#[test]
fn every_kind_of_php_process_gets_only_the_settings_of_the_extension() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a(): void { assert_true(true); }\n\
         #[Test] function b_crashes(): void { exit(3); }\n\
         #[Test] function c_after(): void { assert_true(true); }\n\
         #[Test, Isolated] function d_alone(): void { assert_true(true); }\n",
    );
    log_php_arguments(&project);

    let run = project.coverage();

    assert_eq!(run.summary()["passed"], 3, "{}{}", run.stdout, run.stderr);
    // 最初のワーカー、作り直したワーカー、#[Isolated] のプロセス
    let workers = php_runs(&project, "worker.php");
    assert_eq!(workers.len(), 3, "{workers:?}");
    // 置き場の長さは、キーの最大値(src/twice.php の行数。最後の改行の後ろも1行と数える)に 1 を足したもの
    let records = format!("ptest.records={}", TWICE.matches('\n').count() + 1 + 1);
    for worker in &workers {
        let mut settings = settings_of(worker);
        settings.sort_unstable();
        assert_eq!(settings.len(), 2, "{worker}");
        assert!(settings[0].starts_with("ptest.map=.ptest/"), "{worker}");
        assert_eq!(settings[1], records, "{worker}");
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
fn php_whose_user_settings_enable_opcache_and_its_file_override_for_the_cli_is_an_extension_error()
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
    log_php_arguments(&project);

    let ini = "opcache.enable_cli=1\nopcache.enable_file_override=1\n";
    let plain = run_with_user_ini(&project, &[], "opcache.enable_file_override=1\n");
    let covered = run_with_user_ini(&project, &["--coverage"], ini);

    plain.assert_passed(1);
    assert_extension_error(&covered, "opcache.enable_cli");
    assert_no_opcache_setting_added(&project);
}

/// 実行前の拡張のエラー(終了コード 2、テストは1件も実行されない)で、説明に `condition` があること。
fn assert_extension_error(run: &Run, condition: &str) {
    assert_eq!(run.code, Some(2), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.lines.len(), 1, "{}", run.stdout);
    let error = &run.lines[0];
    assert_eq!(error["type"], "error", "{}", run.stdout);
    assert_eq!(error["kind"], "extension", "{}", run.stdout);
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains(condition), "{message}");
}

/// 本体が php に、OPcache の設定を足していないこと(`php-args.log` に書かれた引数で見る)。
fn assert_no_opcache_setting_added(project: &Project) {
    let log = fs::read_to_string(project.root().join("php-args.log")).expect("php が起動された");
    assert!(!log.contains("-d opcache"), "{log}");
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

/// 標準エラー出力の、計装の対象のファイルが利用者の stream wrapper かフィルタを通して読まれたことを知らせる
/// 行。
fn wrapper_notices(run: &Run) -> Vec<&str> {
    run.stderr
        .lines()
        .filter(|line| line.contains("stream wrapper かフィルタを通して読み込まれた"))
        .collect()
}

/// 知らせる行が1つだけで、`file` を最初のファイルとして示していること。
fn assert_one_wrapper_notice(run: &Run, file: &str) {
    let notices = wrapper_notices(run);
    assert_eq!(notices.len(), 1, "{}", run.stderr);
    assert!(
        notices[0].contains(&format!("最初に見つけたファイル: {file})")),
        "{}",
        notices[0]
    );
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
        assert_one_wrapper_notice(&covered, "src/Locked.php");
        assert_eq!(wrapper_notices(&plain).len(), 0, "{}", plain.stderr);
        covered.assert_no_ptest_paths();
    }
}

#[test]
fn setup_of_a_test_that_replaces_the_file_wrapper_gets_the_same_results_with_coverage() {
    let replaces = format!(
        "#[BeforeEach] function replace(): void {{ \\replace_file_wrapper(); }}\n{EXTENDS_LOCKED}"
    );
    let in_workers = rewriting_project(false)
        .tests("A", &replaces)
        .tests("B", &replaces.replace("rewritten", "rewritten_too"));
    let in_isolated = rewriting_project(false).tests(
        "A",
        &replaces.replace("#[Test] function", "#[Test, Isolated] function"),
    );

    for (project, workers, passed) in [(&in_workers, "2", 2), (&in_isolated, "1", 1)] {
        let plain = project.run(&["--workers", workers], &[]);
        let covered = project.run(&["--coverage", "--workers", workers], &[]);

        plain.assert_passed(passed);
        assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
        assert_one_wrapper_notice(&covered, "src/Locked.php");
    }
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
fn wrapper_of_the_user_that_throws_on_unexpected_files_gets_the_same_results_with_coverage() {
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
    covered.assert_no_ptest_paths();
}

#[test]
fn the_wrapper_of_the_user_sees_the_same_accesses_with_and_without_coverage() {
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
    assert_eq!(message(&covered), message(&plain), "{}", covered.stderr);
}

/// 設定の `php` を、`script` の後で php を起動するスクリプトにする。`script` の中では、`$*` が php に渡す引数、
/// `$root` がプロジェクトのルート。`script` の前に、ptest が渡した引数を `php-args.log` に書く。
fn wrap_php(project: &Project, script: &str) {
    php_script(
        project,
        script,
        &project.php().display().to_string(),
        &project.root().join("php-args.log"),
    );
}

/// 実行の中止(終了コード 2)の行。
fn stopped(run: &Run) -> &Value {
    assert_eq!(run.code, Some(2), "{}{}", run.stdout, run.stderr);
    let error = run.lines.last().expect("行がある");
    assert_eq!(error["type"], "error", "{}", run.stdout);
    error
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
    let project = project.tests("S", &prepend_setting_test(&prepend.display().to_string()));
    wrap_php(
        &project,
        &format!("set -- -d auto_prepend_file='{}' \"$@\"", prepend.display()),
    );

    let plain = project.plain();
    let run = project.coverage();

    plain.assert_passed(3);
    run.assert_passed(3);
    assert_no_prepend_setting_added(&project);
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
fn php_whose_user_settings_enable_opcache_for_the_cli_is_an_extension_error_and_gets_no_opcache_setting()
 {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );
    log_php_arguments(&project);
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

    assert_extension_error(&run, "opcache.enable_cli");
    assert_no_opcache_setting_added(&project);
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

/// テストの中の `ini_get('auto_prepend_file')` が `expected` であることを確かめるテスト(`--coverage` の有無で
/// 同じ結果になれば、値が同じである)。
fn prepend_setting_test(expected: &str) -> String {
    format!(
        "#[Test] function prepend_setting(): void {{ assert_eq('{expected}', ini_get('auto_prepend_file')); }}\n"
    )
}

/// 本体が php に、`auto_prepend_file` の設定を足していないこと(`php-args.log` に書かれた、ptest が渡した
/// 引数で見る)。
fn assert_no_prepend_setting_added(project: &Project) {
    let workers = php_runs(project, "worker.php");
    assert!(!workers.is_empty());
    for worker in &workers {
        assert!(!worker.contains("auto_prepend_file"), "{worker}");
    }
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
    let project = project.tests("S", &prepend_setting_test(&prepend.display().to_string()));
    use_auto_prepend(&project, &prepend.display().to_string(), "");

    let plain = project.plain();
    let run = project.coverage();

    plain.assert_passed(2);
    run.assert_passed(2);
    assert_no_prepend_setting_added(&project);
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/conf.php", 3)]);
}

#[test]
fn auto_prepend_file_of_the_user_runs_once_in_every_process_before_the_bootstrap_with_coverage() {
    let log = "file_put_contents(dirname(__DIR__) . '/order.log', '%s ' . getmypid() . \"\\n\", FILE_APPEND);";
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file(
            "prepend.php",
            &format!(
                "<?php\n{}\n",
                log.replace("dirname(__DIR__)", "__DIR__")
                    .replace("%s", "prepend")
            ),
        )
        .file("ptest.toml", "")
        .file(
            "tests/bootstrap.php",
            &format!("<?php\n{}\n", log.replace("%s", "bootstrap")),
        );
    let prepend = project.root().join("prepend.php");
    // テストファイルを1つにする(ワーカーが1つだけ起動して作り直され、#[Isolated] のプロセスが1つ起動する)
    let project = project.tests(
        "A",
        &format!(
            "#[Test] function crashes(): void {{ exit(3); }}\n\
             #[Test] function after(): void {{ require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }}\n\
             #[Test, Isolated] function alone(): void {{ require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }}\n{}",
            prepend_setting_test(&prepend.display().to_string())
        ),
    );
    use_auto_prepend(&project, &prepend.display().to_string(), "");
    let toml = fs::read_to_string(project.root().join("ptest.toml")).expect("読める");
    fs::write(
        project.root().join("ptest.toml"),
        format!("{toml}bootstrap = \"tests/bootstrap.php\"\n"),
    )
    .expect("書ける");

    let run = project.coverage();

    assert_eq!(run.summary()["passed"], 3, "{}{}", run.stdout, run.stderr);
    assert_no_prepend_setting_added(&project);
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
        )
        .tests("S", &prepend_setting_test("prepend.php"));
    let lib = project.root().join("lib");
    use_auto_prepend(
        &project,
        "prepend.php",
        &format!("-d include_path='.:{}'", lib.display()),
    );

    let plain = project.plain();
    let run = project.coverage();

    plain.assert_passed(2);
    run.assert_passed(2);
    assert_no_prepend_setting_added(&project);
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
    assert_no_prepend_setting_added(&project);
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
    // 外したファイルの行は、分母にも入らない
    assert_eq!(
        run.summary()["coverage"]["lines_total"],
        1,
        "{}",
        run.stdout
    );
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
    }
    // wrapper が戻された後に読み込んだファイルは、計装済みのコードで実行される
    assert_eq!(
        in_test_file.coverage().covered("T\\A\\restores_and_loads"),
        vec![place("src/twice.php", 4)]
    );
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

/// 設定の `php` を、ptest が渡した引数を `log` に書き、`script` を実行してから `php` を起動するもの
/// ([`use_script`])にする。`script` の中では、`$*` が php に渡す引数、`$root` がプロジェクトのルート。
fn php_script(project: &Project, script: &str, php: &str, log: &Path) {
    use_script(
        project,
        &format!(
            "root=\"$(pwd)\"\nprintf '%s\\n' \"$*\" >> '{}'\n{script}\nexec {php} \"$@\"\n",
            log.display()
        ),
    );
}

const USES_TWICE: &str = "#[Test] function a(): void { require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n";

#[test]
fn php_without_the_extension_stops_coverage_before_the_run_and_tells_how_to_install_it() {
    let project = Project::new()
        .file("ptest.toml", "php = \"php\"\n")
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);

    let covered = project.coverage();
    let plain = project.plain();

    assert_extension_error(&covered, "ext/");
    assert!(
        covered.lines[0]["message"]
            .as_str()
            .expect("文字列")
            .contains("extension=")
    );
    assert!(!project.root().join(".ptest/instrumented").exists());
    plain.assert_passed(1);
}

/// 拡張の確認の問い合わせに、`fields`(読み込まれているか、バージョン、ZTS か、SAPI、CLI で OPcache が有効か、
/// 拡張のディレクトリ)を答え、それ以外は拡張を読み込んだ php を起動するスクリプトにする。
fn answer_probe(project: &Project, fields: [&str; 6]) {
    let answer = format!(
        "printf '\\000ptest-extension-probe\\000%s\\000%s\\000%s\\000%s\\000%s\\000%s\\000' {}",
        fields.map(|f| format!("'{f}'")).join(" ")
    );
    php_script(
        project,
        &format!("case \"$*\" in *ptest-extension-probe*) {answer}; exit 0 ;; esac"),
        &project.php().display().to_string(),
        &project.logs.path().join("answering.log"),
    );
}

/// リポジトリの `ext/php_ptest.h` に書かれた、拡張のバージョン。
fn extension_version() -> String {
    let header =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ext/php_ptest.h"))
            .expect("拡張のヘッダを読める");
    header
        .lines()
        .find_map(|line| line.strip_prefix("#define PHP_PTEST_VERSION \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .expect("バージョンが書かれている")
        .to_owned()
}

#[test]
fn php_with_another_version_of_the_extension_or_not_the_cli_or_thread_safe_stops_coverage_before_the_run()
 {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    let version = extension_version();
    let version = version.as_str();
    for (fields, condition) in [
        (["1", "9.9.9", "0", "cli", "0", "/x"], "9.9.9"),
        (["1", version, "0", "cgi-fcgi", "0", "/x"], "cgi-fcgi"),
        (["1", version, "1", "cli", "0", "/x"], "ZTS"),
        (["1", version, "0", "cli", "1", "/x"], "opcache.enable_cli"),
    ] {
        answer_probe(&project, fields);

        let run = project.coverage();

        assert_extension_error(&run, condition);
        assert!(run.covered.is_empty());
    }
    // 同じスクリプトで、正しい答えなら実行される(上の答えのバージョンが、この ptest の求めるものである確かめ)
    answer_probe(&project, ["1", version, "0", "cli", "0", "/x"]);
    project.coverage().assert_passed(1);
}

#[test]
fn extension_in_the_extension_directory_is_loaded_by_ptest_and_neither_way_shows_a_warning() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE)
        .tests("B", "#[Test, Isolated] function alone(): void { require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n");

    // 利用者の設定で読み込まれている php
    let loaded = project.coverage();

    loaded.assert_passed(2);
    assert_eq!(loaded.stderr, "");
    assert_eq!(loaded.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);

    let dir = project.logs.path().join("ext");
    fs::create_dir_all(&dir).expect("作れる");
    fs::copy(support::extension(), dir.join("ptest.so")).expect("写せる");
    let check = Command::new("php")
        .arg("-d")
        .arg(format!("extension_dir={}", dir.display()))
        .arg("-m")
        .output()
        .expect("php を起動できる");
    let text = String::from_utf8_lossy(&check.stdout).into_owned()
        + &String::from_utf8_lossy(&check.stderr);
    if !check.status.success() || text.contains("Warning") {
        eprintln!(
            "この php は extension_dir を差し替えると他の拡張を読み込めないので、拡張のディレクトリにあるだけの場合を飛ばす: {text}"
        );
        return;
    }
    let log = project.logs.path().join("in-dir.log");
    php_script(
        &project,
        "",
        &format!("php -d extension_dir='{}'", dir.display()),
        &log,
    );

    let in_dir = project.coverage();

    in_dir.assert_passed(2);
    assert_eq!(in_dir.stderr, "");
    assert_eq!(
        in_dir.covered("T\\B\\alone"),
        vec![place("src/twice.php", 4)]
    );
    let workers: Vec<String> = fs::read_to_string(&log)
        .expect("読める")
        .lines()
        .filter(|l| l.contains("worker.php"))
        .map(str::to_owned)
        .collect();
    assert!(workers.len() >= 2, "{workers:?}");
    for worker in &workers {
        assert!(
            worker.starts_with("-d extension=ptest -d ptest.map="),
            "{worker}"
        );
    }
}

#[test]
fn php_that_a_test_starts_during_a_coverage_run_gets_the_same_result_as_without_coverage() {
    let project = Project::new().file("src/twice.php", TWICE);
    let child = format!(
        "#[Test] function starts_php(): void {{\n\
         $code = 'require \"src/twice.php\"; echo json_encode([extension_loaded(\"ptest\"), class_exists(\"Ptest\\\\Internal\\\\Coverage\"), ini_get(\"ptest.map\"), ini_get(\"ptest.records\"), twice(2)]);';\n\
         $out = shell_exec(escapeshellarg('{}') . ' -r ' . escapeshellarg($code));\n\
         fail((string) $out);\n\
         }}\n",
        project.php().display()
    );
    let project = project.tests("A", &child);

    let plain = project.plain();
    let covered = project.coverage();

    let message = |run: &Run| run.failures()["T\\A\\starts_php"]["failures"][0]["message"].clone();
    assert_eq!(
        message(&plain),
        "[true,false,\"\",\"0\",4]",
        "{}",
        plain.stdout
    );
    assert_eq!(message(&plain), message(&covered), "{}", covered.stderr);
}

#[test]
fn php_that_loads_the_extension_through_its_settings_runs_without_coverage_as_one_that_does_not() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            &format!("{USES_TWICE}#[Test] function fails(): void {{ assert_eq(5, 2 + 2); }}\n#[Test, Isolated] function alone(): void {{ assert_true(true); }}\n"),
        );
    let runs = |php: &str, log: &str| {
        let log = project.logs.path().join(log);
        php_script(&project, "", php, &log);
        let run = project.plain();
        let workers: Vec<String> = fs::read_to_string(&log)
            .expect("読める")
            .lines()
            .filter(|l| l.contains("worker.php"))
            .map(str::to_owned)
            .collect();
        (run, workers)
    };

    let (without, without_args) = runs("php", "without");
    let (with, with_args) = runs(&project.php().display().to_string(), "with");

    assert_eq!(without.results(), with.results());
    assert_eq!(without.code, with.code);
    assert_eq!(without.stderr, with.stderr);
    assert_eq!(without_args, with_args);
    assert_eq!(with_args.len(), 2, "{with_args:?}");
}

#[test]
fn phar_files_that_are_not_in_the_map_give_the_same_results_with_and_without_coverage() {
    let project = Project::new().file("src/twice.php", TWICE);
    let var = project.root().join("var");
    fs::create_dir_all(&var).expect("作れる");
    let made = Command::new("php")
        .args(["-d", "phar.readonly=0", "-r"])
        .env("XDEBUG_MODE", "off")
        .arg(
            "foreach ([['plain.phar', null], ['gz.phar', Phar::GZ]] as [$name, $compression]) {\n\
                 $phar = new Phar($name);\n\
                 $phar->addFromString('lib.php', \"<?php\\nfunction from_{$compression}(): string\\n{\\n    return __FILE__;\\n}\\nreturn 7;\\n\");\n\
                 if ($compression !== null) { $phar->compressFiles($compression); }\n\
             }\n\
             $zip = new Phar('zip.phar');\n\
             $zip->addFromString('lib.php', \"<?php\\nreturn 8;\\n\");\n\
             $zip->convertToExecutable(Phar::ZIP);\n",
        )
        .current_dir(&var)
        .output()
        .expect("php を起動できる");
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stdout)
    );
    let project = project.tests(
        "A",
        "#[Test] function plain(): void { $v = include 'phar://' . dirname(__DIR__) . '/var/plain.phar/lib.php'; fail(json_encode([$v, basename(\\from_())])); }\n\
         #[Test] function gz(): void { $v = include 'phar://' . dirname(__DIR__) . '/var/gz.phar/lib.php'; fail(json_encode([$v, basename(\\from_4096())])); }\n\
         #[Test] function zip(): void { $a = include 'phar://' . dirname(__DIR__) . '/var/zip.phar.zip/lib.php'; $b = include 'phar://' . dirname(__DIR__) . '/var/zip.phar.zip/lib.php'; fail(json_encode([$a, $b])); }\n\
         #[Test] function twice_after(): void { require_once dirname(__DIR__) . '/src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );

    let plain = project.plain();
    let covered = project.coverage();

    let message = |run: &Run, id: &str| run.failures()[id]["failures"][0]["message"].clone();
    assert_eq!(
        message(&plain, "T\\A\\plain"),
        "[7,\"lib.php\"]",
        "{}",
        plain.stdout
    );
    assert_eq!(
        message(&plain, "T\\A\\gz"),
        "[7,\"lib.php\"]",
        "{}",
        plain.stdout
    );
    assert_eq!(message(&plain, "T\\A\\zip"), "[8,8]", "{}", plain.stdout);
    assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
    assert_eq!(
        covered.covered("T\\A\\twice_after"),
        vec![place("src/twice.php", 4)]
    );
}

#[test]
fn xdebug_loaded_php_gets_the_same_results_with_and_without_coverage_and_coverage_is_taken() {
    let modules = Command::new("php")
        .arg("-m")
        .output()
        .expect("php を起動できる");
    if !String::from_utf8_lossy(&modules.stdout).contains("Xdebug") {
        eprintln!("この php は Xdebug を読み込まないので、Xdebug を読み込んだ場合を飛ばす");
        return;
    }
    let project = with_autoload(Project::new())
        .file("src/Probe.php", PROBE)
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            &format!("{USES_TWICE}#[Test] function throws(): void {{ \\App\\Probe::boom(); }}\n"),
        );
    for mode in ["coverage", "develop,debug", "off"] {
        let env = [("XDEBUG_MODE", mode)];
        let plain = project.run(&[], &env);
        let covered = project.run(&["--coverage"], &env);

        assert_eq!(plain.summary()["passed"], 1, "{mode}: {}", plain.stdout);
        assert_eq!(
            plain.results(),
            covered.results(),
            "{mode}: {}",
            covered.stderr
        );
        assert_eq!(
            covered.covered("T\\A\\a"),
            vec![place("src/twice.php", 4)],
            "{mode}"
        );
        assert_eq!(
            covered.covered("T\\A\\throws"),
            vec![place("src/Probe.php", 13)],
            "{mode}"
        );
    }
}

#[test]
fn source_file_that_a_test_rewrites_keeping_its_size_and_time_runs_its_new_content() {
    let project = Project::new()
        .file("src/conf.php", SWAPPED_CONF)
        .tests(
            "A",
            "#[Test] function rewrites(): void {\n\
             $file = dirname(__DIR__) . '/src/conf.php';\n\
             $before = stat($file);\n\
             $first = include $file;\n\
             file_put_contents($file, str_replace('return 1;', 'return 2;', file_get_contents($file)));\n\
             touch($file, $before['mtime']);\n\
             clearstatcache();\n\
             $after = stat($file);\n\
             assert_eq([$before['size'], $before['mtime']], [$after['size'], $after['mtime']]);\n\
             assert_eq([1, 2], [$first, include $file]);\n\
             }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    // 書き換える前の内容は計装済みのコードで、書き換えた後の内容は計装されないまま実行された
    assert_eq!(
        run.covered("T\\A\\rewrites"),
        vec![place("src/conf.php", 3)]
    );
    assert_eq!(run.stderr, "");
}

#[test]
fn instrumented_code_deleted_during_the_run_stops_the_run_when_its_file_is_loaded() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a_deletes(): void { foreach (glob(dirname(__DIR__) . '/.ptest/instrumented/code/*.php') as $f) { unlink($f); } assert_true(true); }\n\
         #[Test] function b_loads(): void { require dirname(__DIR__) . '/src/twice.php'; assert_eq(4, \\twice(2)); }\n\
         #[Test] function c_after(): void { assert_true(true); }\n",
    );

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    let error = stopped(&run);
    assert_eq!(error["kind"], "internal", "{error}");
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("src/twice.php"), "{message}");
    assert!(message.contains("中止"), "{message}");
    let reported: Vec<&str> = run
        .lines
        .iter()
        .filter(|l| l["type"] == "test")
        .map(|l| l["id"].as_str().expect("ID"))
        .collect();
    assert_eq!(reported, vec!["T\\A\\a_deletes"], "{}", run.stdout);
    run.assert_no_ptest_paths();
}

#[test]
fn memory_measured_around_a_call_of_a_target_function_is_the_same_with_and_without_coverage() {
    let project = Project::new()
        .file(
            "src/work.php",
            "<?php\nfunction work(int $n): int\n{\n    $sum = 0;\n    for ($i = 0; $i < $n; $i++) {\n        $sum += $i;\n    }\n    return $sum;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/work.php';\n\
             #[Test] function measures(): void {\n\
             \\work(1);\n\
             $before = memory_get_usage();\n\
             \\work(10);\n\
             fail('grew: ' . (memory_get_usage() - $before));\n\
             }\n",
        );

    let plain = project.plain();
    let covered = project.coverage();

    let message = |run: &Run| run.failures()["T\\A\\measures"]["failures"][0]["message"].clone();
    assert_eq!(message(&plain), "grew: 0", "{}", plain.stdout);
    assert_eq!(message(&plain), message(&covered), "{}", covered.stderr);
    assert_eq!(
        covered.covered("T\\A\\measures"),
        vec![
            place("src/work.php", 4),
            place("src/work.php", 5),
            place("src/work.php", 6),
            place("src/work.php", 8)
        ]
    );
}

#[test]
fn resource_numbers_and_included_files_seen_in_a_target_are_the_same_with_and_without_coverage() {
    let project = Project::new()
        .file(
            "src/look.php",
            "<?php\nfunction look(): array\n{\n    $handle = fopen(__FILE__, 'r');\n    $number = (int) $handle;\n    fclose($handle);\n    return [$number, get_included_files()];\n}\n",
        )
        .tests(
            "A",
            "#[Test] function looks(): void { require __DIR__ . '/../src/look.php'; fail(json_encode(\\look())); }\n\
             #[Test] function roots_1(): void { \\look(); fail('roots: ' . gc_status()['roots'] . ' memory: ' . memory_get_usage()); }\n\
             #[Test] function roots_2(): void { \\look(); fail('roots: ' . gc_status()['roots'] . ' memory: ' . memory_get_usage()); }\n\
             #[Test] function roots_3(): void { \\look(); fail('roots: ' . gc_status()['roots'] . ' memory: ' . memory_get_usage()); }\n",
        );

    let plain = project.run(&["--workers", "1"], &[]);
    let covered = project.run(&["--coverage", "--workers", "1"], &[]);

    let message = |run: &Run, id: &str| run.failures()[id]["failures"][0]["message"].clone();
    assert!(
        message(&plain, "T\\A\\looks")
            .as_str()
            .is_some_and(|m| m.contains("look.php")),
        "{}",
        plain.stdout
    );
    assert_eq!(
        message(&plain, "T\\A\\looks"),
        message(&covered, "T\\A\\looks"),
        "{}",
        covered.stderr
    );
    // roots は同じ。メモリの使用量は、起動時からの差(計装済みのコードと通過記録の置き場の分)を除き、テストの
    // 間で同じだけ変わる(ptest が通過記録を扱うことで、テストの間に増えたり減ったりしない)
    let seen = |run: &Run| -> Vec<(String, i64)> {
        ["T\\A\\roots_1", "T\\A\\roots_2", "T\\A\\roots_3"]
            .into_iter()
            .map(|id| {
                let text = message(run, id).as_str().expect("文字列").to_owned();
                let (roots, memory) = text.split_once(" memory: ").expect("形");
                (roots.to_owned(), memory.parse().expect("数"))
            })
            .collect()
    };
    let (plain_seen, covered_seen) = (seen(&plain), seen(&covered));
    for at in 0..3 {
        assert_eq!(
            plain_seen[at].0, covered_seen[at].0,
            "{at}: {}",
            covered.stderr
        );
    }
    for at in 1..3 {
        assert_eq!(
            plain_seen[at].1 - plain_seen[at - 1].1,
            covered_seen[at].1 - covered_seen[at - 1].1,
            "{plain_seen:?} {covered_seen:?}"
        );
    }
}

/// 計装済みのコードを全て消すテストの関数 `name`。
fn deletes_instrumented_code(name: &str) -> String {
    format!(
        "#[Test] function {name}(): void {{ foreach (glob(dirname(__DIR__) . '/.ptest/instrumented/code/*.php') as $f) {{ unlink($f); }} assert_true(true); }}\n"
    )
}

#[test]
fn instrumented_code_deleted_before_it_is_loaded_outside_a_test_body_stops_the_run() {
    let loads = "require_once dirname(__DIR__) . '/src/twice.php';\n";
    let at_top_of_a_test_file = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", &deletes_instrumented_code("deletes"))
        .tests(
            "B",
            &format!("{loads}#[Test] function b(): void {{ assert_true(true); }}\n"),
        );
    let in_an_isolated_process = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "{}#[Test, Isolated] function alone(): void {{ {loads} assert_true(true); }}\n",
            deletes_instrumented_code("deletes")
        ),
    );
    let in_the_bootstrap_of_a_worker_started_again = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            &format!("<?php\nif (!is_file(dirname(__DIR__) . '/var/first')) {{ @mkdir(dirname(__DIR__) . '/var'); touch(dirname(__DIR__) . '/var/first'); }} else {{ {loads} }}\n"),
        )
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            &format!(
                "{}#[Test] function exits(): void {{ exit(3); }}\n#[Test] function after(): void {{ assert_true(true); }}\n",
                deletes_instrumented_code("deletes")
            ),
        );
    let in_the_collection_at_the_end_of_a_worker = Project::new()
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            &format!(
                "final class Loop {{ public ?Loop $self = null; public function __construct() {{ $this->self = $this; }} public function __destruct() {{ {loads} }} }}\n\
                 #[Test] function warm(): void {{ assert_true(true); }}\n\
                 {}#[Test] function leaves(): void {{ new Loop(); assert_true(true); }}\n",
                deletes_instrumented_code("deletes")
            ),
        );

    for (project, reported) in [
        (&at_top_of_a_test_file, vec!["T\\A\\deletes"]),
        (&in_an_isolated_process, vec!["T\\A\\deletes"]),
        (
            &in_the_bootstrap_of_a_worker_started_again,
            vec!["T\\A\\deletes", "T\\A\\exits"],
        ),
        (
            &in_the_collection_at_the_end_of_a_worker,
            vec!["T\\A\\deletes", "T\\A\\warm"],
        ),
    ] {
        let run = project.run(
            &["--coverage", "--workers", "1"],
            &[("PTEST_COLLECT_LIMITS", "0:0:1")],
        );

        let error = stopped(&run);
        assert_eq!(error["kind"], "internal", "{error}");
        let message = error["message"].as_str().expect("文字列");
        assert!(message.contains("src/twice.php"), "{message}");
        let mut ids: Vec<&str> = run
            .lines
            .iter()
            .filter(|l| l["type"] == "test")
            .map(|l| l["id"].as_str().expect("ID"))
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, reported, "{}", run.stdout);
        run.assert_no_instrumented_paths();
    }
}

#[test]
fn source_file_read_through_the_wrapper_of_the_user_at_the_top_of_a_test_file_is_told_once() {
    let project = rewriting_project(false).tests(
        "A",
        &format!(
            "\\replace_file_wrapper();\nrequire __DIR__ . '/../src/Locked.php';\n{EXTENDS_LOCKED}"
        ),
    );

    let plain = project.plain();
    let covered = project.coverage();

    plain.assert_passed(1);
    assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
    assert_one_wrapper_notice(&covered, "src/Locked.php");
}

#[test]
fn worker_started_without_the_record_store_stops_the_run_instead_of_running_uninstrumented() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    // ワーカーにだけ、ptest が足した拡張の設定(-d ptest.map=… -d ptest.records=…)を渡さない
    wrap_php(&project, "case \"$*\" in *worker.php*) shift 4 ;; esac");

    let run = project.coverage();

    let error = stopped(&run);
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("置き場"), "{message}");
    assert_eq!(run.lines.iter().filter(|l| l["type"] == "test").count(), 0);
    assert!(run.covered.is_empty());
}

#[test]
fn syntax_check_of_the_instrumented_code_that_php_cannot_carry_out_stops_the_run_before_any_test() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    for (lint, what) in [("exit 1", "exit status: 1"), ("kill -9 $$", "signal: 9")] {
        wrap_php(
            &project,
            &format!("case \"$*\" in \"-n \"*) {lint} ;; esac"),
        );

        let run = project.coverage();

        let error = stopped(&run);
        assert_eq!(error["kind"], "internal", "{error}");
        let message = error["message"].as_str().expect("文字列");
        assert!(message.contains("構文の確認"), "{message}");
        assert!(message.contains(what), "{message}");
        assert_eq!(run.lines.iter().filter(|l| l["type"] == "test").count(), 0);
        run.assert_no_ptest_paths();
    }
}

#[test]
fn memory_that_ptest_uses_to_send_the_lines_a_test_passed_does_not_grow_with_the_number_of_lines() {
    // 40 個の関数に 5000 行ずつ、通過記録を置く文を書く(1 件のテストで 20 万行を通る)
    let mut project = Project::new();
    for f in 0..40 {
        let body: String = (0..5000).map(|i| format!("    $x = {i};\n")).collect();
        project = project.file(
            &format!("src/big{f}.php"),
            &format!("<?php\nfunction big{f}(): int\n{{\n    $x = 0;\n{body}    return $x;\n}}\n"),
        );
    }
    let calls: String = (0..40).map(|f| format!("\\big{f}(); ")).collect();
    let loads: String = (0..40)
        .map(|f| format!("require_once __DIR__ . '/../src/big{f}.php'; "))
        .collect();
    let project = project.tests(
        "A",
        &format!(
            "#[Test] function a_load(): void {{ {loads}assert_true(true); }}\n\
             #[Test] function b_many(): void {{ {calls}assert_true(true); memory_reset_peak_usage(); }}\n\
             #[Test] function c_peak(): void {{ fail('peak: ' . (memory_get_peak_usage() - memory_get_usage())); }}\n"
        ),
    );
    let peak = |run: &Run| -> i64 {
        run.failures()["T\\A\\c_peak"]["failures"][0]["message"]
            .as_str()
            .and_then(|m| m.strip_prefix("peak: "))
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{}", run.stdout))
    };

    let plain = project.run(&["--workers", "1"], &[]);
    let covered = project.run(&["--coverage", "--workers", "1"], &[]);

    let hits = covered.covered("T\\A\\b_many").len() as i64;
    assert_eq!(hits, 40 * 5002);
    let extra = peak(&covered) - peak(&plain);
    eprintln!("ptest が通過記録を送るのに使ったメモリ: {extra} バイト({hits} 行)");
    // 通過記録は 64 KiB ずつ送るので、その2つ分(送り切れなかった残りの写し)と、内容の serialize() の分まで
    assert!(extra <= 160 * 1024, "{extra} バイト({hits} 行)");
}

#[test]
fn project_whose_directory_name_has_characters_special_to_php_settings_gets_the_same_results_with_coverage()
 {
    for name in [
        "q\"quote",
        "q${HOME}x",
        "with space",
        "semi;colon",
        "single'quote",
        "back\\slash",
        "名前",
        "new\nline",
    ] {
        let project = Project::named(name)
            .file("src/twice.php", TWICE)
            .tests("A", &format!("{USES_TWICE}#[Test, Isolated] function alone(): void {{ require_once __DIR__ . '/../src/twice.php'; assert_eq(6, \\twice(3)); }}\n"));

        let plain = project.plain();
        let covered = project.coverage();

        plain.assert_passed(2);
        assert_eq!(
            plain.results(),
            covered.results(),
            "{name}: {}{}",
            covered.stdout,
            covered.stderr
        );
        assert_eq!(
            covered.covered("T\\A\\a"),
            vec![place("src/twice.php", 4)],
            "{name}"
        );
        assert_eq!(
            covered.covered("T\\A\\alone"),
            vec![place("src/twice.php", 4)],
            "{name}"
        );
    }
}

/// 計装済みのコードを消してから `src/twice.php` を読み込み、`then` を実行するテストの本体。
fn deletes_and_loads_then(then: &str) -> String {
    format!(
        "foreach (glob(dirname(__DIR__) . '/.ptest/instrumented/code/*.php') as $f) {{ unlink($f); }} require_once dirname(__DIR__) . '/src/twice.php'; {then}"
    )
}

#[test]
fn source_file_that_php_compiles_only_with_the_memory_limit_of_the_user_is_instrumented() {
    let numbers: Vec<String> = (0..2_500_000).map(|n| n.to_string()).collect();
    let project = Project::new()
        .file(
            "src/big.php",
            &format!(
                "<?php\nnamespace App;\nfunction big(): int\n{{\n    return 1;\n}}\nconst BIG = [{}];\n",
                numbers.join(",")
            ),
        )
        .tests(
            "A",
            "#[Test] function a(): void { require_once __DIR__ . '/../src/big.php'; assert_eq(1, \\App\\big()); }\n",
        );

    let plain = run_with_user_ini(&project, &[], "memory_limit=-1\n");
    let covered = run_with_user_ini(&project, &["--coverage"], "memory_limit=-1\n");

    plain.assert_passed(1);
    covered.assert_passed(1);
    assert_eq!(covered.covered("T\\A\\a"), vec![place("src/big.php", 5)]);
}

/// `.ptest/instrumented` を丸ごと消すテストのコード(拡張は、報告のファイルを書けなくなる)。
const REMOVES_INSTRUMENTED: &str = "$rm = function (string $d) use (&$rm): void { foreach (scandir($d) as $e) { if ($e === '.' || $e === '..') { continue; } $p = \"$d/$e\"; is_dir($p) ? $rm($p) : unlink($p); } rmdir($d); }; $rm(dirname(__DIR__) . '/.ptest/instrumented');";

#[test]
fn instrumented_code_that_cannot_be_used_stops_the_php_that_loads_it_and_the_run() {
    let after = "#[Test] function z_after(): void { assert_true(true); }\n";
    let deletes_the_copy = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test] function removes(): void {{ {} }}\n{after}",
            deletes_and_loads_then("assert_true(true);")
        ),
    );
    let removes_the_directory = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test] function removes(): void {{ {REMOVES_INSTRUMENTED} require_once dirname(__DIR__) . '/src/twice.php'; assert_eq(4, \\twice(2)); }}\n{after}"
        ),
    );
    let in_an_isolated_process = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test, Isolated] function removes(): void {{ {} }}\n{after}",
            deletes_and_loads_then("assert_true(true);")
        ),
    );
    let without_descriptors = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "final class Fd {{ public static array $h = []; }}\n\
             #[Test] function removes(): void {{\n\
             posix_setrlimit(POSIX_RLIMIT_NOFILE, 64, 64);\n\
             while (($h = @fopen('/dev/null', 'r')) !== false) {{ Fd::$h[] = $h; }}\n\
             array_pop(Fd::$h);\n\
             @include dirname(__DIR__) . '/src/twice.php';\n\
             Fd::$h = [];\n\
             assert_true(true);\n\
             }}\n{after}"
        ),
    );

    for (name, project) in [
        ("deleted copy", &deletes_the_copy),
        ("removed directory", &removes_the_directory),
        ("#[Isolated]", &in_an_isolated_process),
        ("descriptors", &without_descriptors),
    ] {
        let run = project.run(&["--coverage", "--workers", "1"], &[]);

        let error = stopped(&run);
        assert_eq!(error["kind"], "internal", "{name}: {error}");
        let message = error["message"].as_str().expect("文字列");
        assert!(message.contains("src/twice.php"), "{name}: {message}");
        assert_eq!(
            run.lines.iter().filter(|l| l["type"] == "test").count(),
            0,
            "{name}: {}",
            run.stdout
        );
        run.assert_no_instrumented_paths();
    }
}

#[test]
fn child_that_a_test_forks_and_that_cannot_use_the_instrumented_code_stops_the_run() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test] function a_forks(): void {{\n\
             {REMOVES_INSTRUMENTED}\n\
             $pid = pcntl_fork();\n\
             if ($pid === 0) {{ require_once dirname(__DIR__) . '/src/twice.php'; \\twice(1); posix_kill(getmypid(), SIGKILL); }}\n\
             pcntl_waitpid($pid, $status);\n\
             assert_true(true);\n\
             }}\n\
             #[Test] function b_after(): void {{ assert_true(true); }}\n"
        ),
    );

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    let error = stopped(&run);
    assert_eq!(error["kind"], "internal", "{error}");
    assert!(
        error["message"]
            .as_str()
            .expect("文字列")
            .contains("src/twice.php"),
        "{error}"
    );
    run.assert_no_instrumented_paths();
}

#[test]
fn instrumented_code_read_by_a_worker_started_through_a_php_setting_that_does_not_exec_stops_the_run()
 {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test] function exits(): void {{ {} }}\n#[Test] function z_after(): void {{ assert_true(true); }}\n",
            deletes_and_loads_then("exit(0);")
        ),
    );
    // php を exec せずに子のプロセスとして起動する(ptest が起動したプロセスと、php ワーカーのプロセスが違う)
    use_script(
        &project,
        &format!("'{}' \"$@\"\nexit $?\n", project.php().display()),
    );

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    let error = stopped(&run);
    let message = error["message"].as_str().expect("文字列");
    assert!(message.contains("src/twice.php"), "{message}");
    assert_eq!(
        run.lines.iter().filter(|l| l["type"] == "test").count(),
        0,
        "{}",
        run.stdout
    );
}

/// 関数 `name` を、通過記録を置く文 `statements` 個で書いたファイルの内容。
fn function_of_statements(name: &str, statements: usize) -> String {
    let body: String = (0..statements)
        .map(|i| format!("    $x = {i};\n"))
        .collect();
    format!("<?php\nfunction {name}(): void\n{{\n{body}}}\n")
}

#[test]
fn lines_of_a_test_are_sent_whole_for_none_one_piece_and_several_pieces() {
    // ワーカーは通過記録を 64 KiB(16384 行分)ずつ送る
    let project = Project::new()
        .file("src/p1.php", &function_of_statements("p1", 16384))
        .file("src/p2.php", &function_of_statements("p2", 16384))
        .file("src/p3.php", &function_of_statements("p3", 100))
        .tests(
            "A",
            "require_once __DIR__ . '/../src/p1.php';\n\
             require_once __DIR__ . '/../src/p2.php';\n\
             require_once __DIR__ . '/../src/p3.php';\n\
             #[Test] function a_none(): void { assert_true(true); }\n\
             #[Test] function b_one_piece(): void { \\p1(); assert_true(true); }\n\
             #[Test] function c_two_pieces(): void { \\p1(); \\p2(); assert_true(true); }\n\
             #[Test] function d_two_pieces_and_more(): void { \\p1(); \\p2(); \\p3(); assert_true(true); }\n\
             #[Test] function e_after(): void { \\p3(); assert_true(true); }\n",
        );

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    run.assert_passed(5);
    let count = |id: &str| run.covered(id).len();
    assert_eq!(count("T\\A\\a_none"), 0);
    assert_eq!(count("T\\A\\b_one_piece"), 16384);
    assert_eq!(count("T\\A\\c_two_pieces"), 2 * 16384);
    assert_eq!(count("T\\A\\d_two_pieces_and_more"), 2 * 16384 + 100);
    assert_eq!(count("T\\A\\e_after"), 100);
}

#[test]
fn source_code_that_a_signal_handler_runs_while_the_lines_are_sent_does_not_break_the_reply() {
    // シグナルのハンドラは、通過記録を送る処理(Hits::send)の途中で呼ばれたときだけ、まだ通っていない行を通る。
    // テストが fork した子が、2 秒の間シグナルを送り続ける
    let mut project = Project::new().file("ptest.toml", "timeout = 20\n");
    for f in 0..12 {
        project = project.file(
            &format!("src/s{f}.php"),
            &function_of_statements(&format!("s{f}"), 5000),
        );
    }
    let loads: String = (0..12)
        .map(|f| format!("require_once __DIR__ . '/../src/s{f}.php';\n"))
        .collect();
    let calls: String = (0..11).map(|f| format!("\\s{f}(); ")).collect();
    let project = project.tests(
        "A",
        &format!(
            "{loads}\
             #[Test] function a_signalled(): void {{\n\
             pcntl_async_signals(true);\n\
             pcntl_signal(SIGUSR1, function () {{ foreach (debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS) as $f) {{ if (($f['function'] ?? '') === 'send' && str_ends_with($f['class'] ?? '', 'Hits')) {{ \\s11(); return; }} }} }});\n\
             $parent = getmypid();\n\
             if (pcntl_fork() === 0) {{ $end = hrtime(true) + 2_000_000_000; while (hrtime(true) < $end) {{ posix_kill($parent, SIGUSR1); usleep(200); }} posix_kill(getmypid(), SIGKILL); }}\n\
             {calls}\n\
             assert_true(true);\n\
             }}\n\
             #[Test] function b_waits(): void {{ $end = hrtime(true) + 2_500_000_000; while (hrtime(true) < $end) {{ }} pcntl_signal(SIGUSR1, SIG_DFL); assert_true(true); }}\n\
             #[Test] function c_after(): void {{ \\s0(); assert_true(true); }}\n"
        ),
    );

    let started = Instant::now();
    let plain = project.run(&["--workers", "1"], &[]);
    let covered = project.run(&["--coverage", "--workers", "1"], &[]);

    plain.assert_passed(3);
    assert_eq!(
        plain.results(),
        covered.results(),
        "{}{}",
        covered.stdout,
        covered.stderr
    );
    assert!(
        !covered.stderr.contains("作り直しました"),
        "{}",
        covered.stderr
    );
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(covered.covered("T\\A\\c_after").len(), 5000);
}

#[test]
fn roots_of_the_garbage_collector_in_the_first_tests_of_a_file_are_the_same_with_and_without_coverage()
 {
    let project = Project::new()
        .file(
            "src/add.php",
            "<?php\nnamespace App;\nfunction add(int $a, int $b): int\n{\n    $c = $a + $b;\n    return $c;\n}\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/add.php';\n\
             #[Test] function t1(): void { \\App\\add(1, 2); fail('roots: ' . gc_status()['roots']); }\n\
             #[Test] function t2(): void { \\App\\add(1, 2); fail('roots: ' . gc_status()['roots']); }\n\
             #[Test] function t3(): void { \\App\\add(1, 2); fail('roots: ' . gc_status()['roots']); }\n",
        )
        .tests(
            "B",
            "#[Test] function t1(): void { fail('roots: ' . gc_status()['roots']); }\n",
        );

    let plain = project.run(&["--workers", "1"], &[]);
    let covered = project.run(&["--coverage", "--workers", "1"], &[]);

    let message = |run: &Run, id: &str| run.failures()[id]["failures"][0]["message"].clone();
    for id in ["T\\A\\t1", "T\\A\\t2", "T\\A\\t3", "T\\B\\t1"] {
        assert_eq!(message(&plain, id), message(&covered, id), "{id}");
    }
}

#[test]
fn source_file_read_through_a_filter_by_a_process_that_then_ends_or_in_a_shutdown_function_is_told_once()
 {
    let filtered = "include 'php://filter/read=string.tolower/resource=' . dirname(__DIR__) . '/src/twice.php';";
    let exits_in_isolated = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test, Isolated] function exits(): void {{ {filtered} exit(0); }}\n{USES_TWICE}"
        ),
    );
    let in_a_shutdown_function = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test] function registers(): void {{ register_shutdown_function(function () {{ {filtered} }}); assert_true(true); }}\n"
        ),
    );

    for project in [&exits_in_isolated, &in_a_shutdown_function] {
        let plain = project.plain();
        let covered = project.coverage();

        assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
        assert_eq!(plain.code, covered.code);
        assert_one_wrapper_notice(&covered, "src/twice.php");
        assert!(
            !covered.stderr.contains("ptest-extension:"),
            "{}",
            covered.stderr
        );
    }
}

// ---- 保存 ----

/// `one()` は 4 行目、`two()` は 8 行目を通る。
const LINES: &str =
    "<?php\nfunction one(): int\n{\n    return 1;\n}\nfunction two(): int\n{\n    return 2;\n}\n";

/// テストが、プロジェクトのルートに `flag` があるか。
const FLAG: &str = "is_file(dirname(__DIR__) . '/flag')";

impl Project {
    /// 保存してあるカバレッジ: テストの ID ごとの、通ったファイルと行。
    fn saved(&self) -> BTreeMap<String, Vec<(String, u32)>> {
        ptest_runner::store::read_all(self.root())
            .into_iter()
            .flat_map(|file| file.tests)
            .map(|(id, places)| {
                let places = places
                    .into_iter()
                    .map(|p| (p.file.to_string_lossy().into_owned(), p.line))
                    .collect();
                (id, places)
            })
            .collect()
    }

    /// プロジェクトのルートに `flag` を置く。
    fn raise_flag(&self) {
        fs::write(self.root().join("flag"), "").expect("書ける");
    }
}

fn saved_of(pairs: &[(&str, &[(&str, u32)])]) -> BTreeMap<String, Vec<(String, u32)>> {
    pairs
        .iter()
        .map(|(id, places)| {
            (
                (*id).to_owned(),
                places
                    .iter()
                    .map(|(file, line)| place(file, *line))
                    .collect(),
            )
        })
        .collect()
}

#[test]
fn files_and_lines_that_each_test_passed_are_saved_per_test() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n\
         #[Test] function first(): void { assert_eq(1, \\one()); }\n\
         #[Test] function second(): void { assert_eq(2, \\two()); }\n",
    );

    project.coverage().assert_passed(2);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\first", &[("src/lines.php", 4)]),
            ("T\\A\\second", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn run_of_one_test_by_filter_keeps_the_saved_coverage_of_the_others() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test] function first(): void {{ assert_eq(1, \\one()); }}\n\
             #[Test] function second(): void {{ assert_true({FLAG} ? \\two() === 2 : \\one() === 1); }}\n"
        ),
    );
    project.coverage().assert_passed(2);
    project.raise_flag();

    project
        .run(&["--coverage", "--filter", "second"], &[])
        .assert_passed(1);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\first", &[("src/lines.php", 4)]),
            ("T\\A\\second", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn coverage_of_a_test_that_now_fails_replaces_the_previous_one() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test] function flips(): void {{ if ({FLAG}) {{ \\two(); fail('壊れた'); }} assert_eq(1, \\one()); }}\n"
        ),
    );
    project.coverage().assert_passed(1);
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(run.code, Some(1), "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\flips", &[("src/lines.php", 8)])])
    );
}

#[test]
fn coverage_of_a_test_that_crashes_times_out_or_fails_to_load_is_deleted() {
    let project = Project::new()
        .file("ptest.toml", "timeout = 1\n")
        .file("src/lines.php", LINES)
        .tests(
            "Crash",
            &format!(
                "require_once __DIR__ . '/../src/lines.php';\n\
                 #[Test] function dies(): void {{ \\one(); if ({FLAG}) {{ exit(1); }} assert_true(true); }}\n\
                 #[Test] function stays(): void {{ assert_eq(2, \\two()); }}\n"
            ),
        )
        .tests(
            "Timeout",
            &format!(
                "require_once __DIR__ . '/../src/lines.php';\n\
                 #[Test] function loops(): void {{ \\one(); while ({FLAG}) {{}} assert_true(true); }}\n\
                 #[Test] function stays(): void {{ assert_eq(2, \\two()); }}\n"
            ),
        )
        .tests(
            "Load",
            // ワーカーの読み込みは通り、2回目の読み込み(#[Isolated] のテストのプロセス)だけが失敗する
            &format!(
                "require_once __DIR__ . '/../src/lines.php';\n\
                 if ({FLAG}) {{ $loads = dirname(__DIR__) . '/loads'; if (is_file($loads)) {{ throw new \\RuntimeException('読み込めない'); }} touch($loads); }}\n\
                 #[Test] function loaded(): void {{ assert_eq(1, \\one()); }}\n\
                 #[Test, Isolated] function isolated(): void {{ assert_eq(2, \\two()); }}\n"
            ),
        );
    project.coverage().assert_passed(6);
    assert_eq!(project.saved().len(), 6, "{:?}", project.saved());
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(run.summary()["failed"], 3, "{}", run.stdout);
    assert_eq!(
        run.failures()["T\\Load\\isolated"]["failures"][0]["kind"],
        "load",
        "{}",
        run.stdout
    );
    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\Crash\\stays", &[("src/lines.php", 8)]),
            ("T\\Load\\loaded", &[("src/lines.php", 4)]),
            ("T\\Timeout\\stays", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn skipped_and_not_run_tests_keep_their_coverage_and_a_test_run_before_fail_fast_stopped_is_saved()
{
    let file = |skip: &str, fails: &str| {
        format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test] function a_first(): void {{ {fails} }}\n\
             #[Test] function b_second(): void {{ assert_eq(1, \\one()); }}\n\
             #[Test{skip}] function c_skipped(): void {{ assert_eq(2, \\two()); }}\n"
        )
    };
    let project = Project::new()
        .file("src/lines.php", LINES)
        .tests("A", &file("", "assert_eq(1, \\one());"));
    project.coverage().assert_passed(3);
    fs::write(
        project.root().join("tests/A.php"),
        format!(
            "{}{}",
            HEADER.replace("namespace T;", "namespace T\\A;"),
            file(", Skip('後で')", "\\two(); fail('止める');")
        ),
    )
    .expect("書ける");

    let run = project.run(&["--coverage", "--fail-fast", "--workers", "1"], &[]);

    assert_eq!(run.summary()["failed"], 1, "{}", run.stdout);
    assert_eq!(run.summary()["not_run"], 2, "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\a_first", &[("src/lines.php", 8)]),
            ("T\\A\\b_second", &[("src/lines.php", 4)]),
            ("T\\A\\c_skipped", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn coverage_of_each_case_is_saved_under_its_key() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n\
         #[Test, Cases(['x' => [1], 'y' => [2]])] function each(int $n): void { assert_true($n === 1 ? \\one() === 1 : \\two() === 2); }\n",
    );

    project.coverage().assert_passed(2);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\each[x]", &[("src/lines.php", 4)]),
            ("T\\A\\each[y]", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn coverage_of_a_key_that_the_cases_from_function_no_longer_returns_is_deleted() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             function rows(): array {{ return {FLAG} ? ['x' => [1]] : ['x' => [1], 'y' => [2]]; }}\n\
             #[Test, CasesFrom('rows')] function each(int $n): void {{ assert_true($n === 1 ? \\one() === 1 : \\two() === 2); }}\n"
        ),
    );
    project.coverage().assert_passed(2);
    project.raise_flag();

    project.coverage().assert_passed(1);

    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\each[x]", &[("src/lines.php", 4)])])
    );
}

#[test]
fn coverage_of_every_case_is_deleted_when_the_cases_from_function_throws() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             function rows(): array {{ if ({FLAG}) {{ throw new \\RuntimeException('組を作れない'); }} return ['x' => [1], 'y' => [2]]; }}\n\
             #[Test, CasesFrom('rows')] function each(int $n): void {{ assert_true($n === 1 ? \\one() === 1 : \\two() === 2); }}\n\
             #[Test] function other(): void {{ assert_eq(1, \\one()); }}\n"
        ),
    );
    project.coverage().assert_passed(3);
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(run.summary()["failed"], 1, "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\other", &[("src/lines.php", 4)])])
    );
}

#[test]
fn coverage_of_a_test_function_removed_from_its_file_is_deleted_when_the_file_is_saved_again() {
    let body = |second: &str| {
        format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test] function first(): void {{ assert_eq(1, \\one()); }}\n{second}"
        )
    };
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &body("#[Test] function second(): void { assert_eq(2, \\two()); }\n"),
    );
    project.coverage().assert_passed(2);
    fs::write(
        project.root().join("tests/A.php"),
        format!(
            "{}{}",
            HEADER.replace("namespace T;", "namespace T\\A;"),
            body("")
        ),
    )
    .expect("書ける");

    project.coverage().assert_passed(1);

    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\first", &[("src/lines.php", 4)])])
    );
}

#[test]
fn earlier_reason_to_stop_the_run_is_shown_rather_than_a_later_failure_to_save() {
    // 1件目が、計装済みコードを消し、カバレッジの置き場所をファイルに替える。2件目の読み込みで実行が
    // 中止され、その後の保存も失敗する
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "#[Test] function a_breaks(): void {\n\
         foreach (glob(dirname(__DIR__) . '/.ptest/instrumented/code/*.php') as $f) { unlink($f); }\n\
         $dir = dirname(__DIR__) . '/.ptest/coverage';\n\
         foreach (glob($dir . '/*') as $f) { unlink($f); }\n\
         rmdir($dir);\n\
         file_put_contents($dir, 'ディレクトリでない');\n\
         assert_true(true);\n\
         }\n\
         #[Test] function b_loads(): void { require dirname(__DIR__) . '/src/lines.php'; assert_eq(1, \\one()); }\n",
    );

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    let message = stopped(&run)["message"]
        .as_str()
        .expect("文字列")
        .to_owned();
    assert!(message.contains("src/lines.php"), "{message}");
    assert!(!message.contains("保存できません"), "{message}");
    assert!(
        fs::metadata(project.root().join(".ptest/coverage")).is_ok_and(|m| m.is_file()),
        "保存も失敗する状態だった"
    );
}

#[test]
fn coverage_of_a_case_that_fails_in_data_preparation_is_deleted() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             function rows(): array {{ return ['x' => [1], 'y' => {FLAG} ? [2, 3] : [2]]; }}\n\
             #[Test, CasesFrom('rows')] function each(int $n): void {{ assert_true($n === 1 ? \\one() === 1 : \\two() === 2); }}\n"
        ),
    );
    project.coverage().assert_passed(2);
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(
        run.failures()["T\\A\\each[y]"]["failures"][0]["kind"],
        "data",
        "{}",
        run.stdout
    );
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\each[x]", &[("src/lines.php", 4)])])
    );
}

#[test]
fn lines_that_an_isolated_test_passed_are_saved() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n\
         #[Test, Isolated] function alone(): void { assert_eq(2, \\two()); }\n\
         #[Test] function shared(): void { assert_eq(1, \\one()); }\n",
    );

    project.coverage().assert_passed(2);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\alone", &[("src/lines.php", 8)]),
            ("T\\A\\shared", &[("src/lines.php", 4)]),
        ])
    );
}

#[test]
fn lines_passed_in_a_php_process_that_a_test_starts_are_in_no_test() {
    let project = Project::new().file("src/lines.php", LINES);
    let starts = format!(
        "#[Test] function starts_php(): void {{\n\
         $out = shell_exec(escapeshellarg('{}') . ' -r ' . escapeshellarg('require \"src/lines.php\"; echo one();'));\n\
         assert_eq('1', $out);\n\
         }}\n",
        project.php().display()
    );
    let project = project.tests("A", &starts);

    project.coverage().assert_passed(1);

    assert_eq!(project.saved(), saved_of(&[("T\\A\\starts_php", &[])]));
}

#[test]
fn aborted_run_saves_the_tests_with_results_and_keeps_the_previous_coverage_of_the_others() {
    let project = Project::new()
        .file("src/lines.php", LINES)
        .file("src/b.php", "<?php\nfunction bee(): int\n{\n    return 3;\n}\n")
        .tests(
            "A",
            &format!(
                "#[Test] function a_deletes(): void {{\n\
                 require_once dirname(__DIR__) . '/src/lines.php';\n\
                 if ({FLAG}) {{ foreach (glob(dirname(__DIR__) . '/.ptest/instrumented/code/*.php') as $f) {{ unlink($f); }} \\two(); }} else {{ \\one(); }}\n\
                 assert_true(true);\n\
                 }}\n\
                 #[Test] function b_loads(): void {{ require dirname(__DIR__) . '/src/b.php'; assert_eq(3, \\bee()); }}\n"
            ),
        );
    project
        .run(&["--coverage", "--workers", "1"], &[])
        .assert_passed(2);
    project.raise_flag();

    let run = project.run(&["--coverage", "--workers", "1"], &[]);

    assert_eq!(stopped(&run)["kind"], "internal", "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\a_deletes", &[("src/lines.php", 8)]),
            ("T\\A\\b_loads", &[("src/b.php", 4)]),
        ])
    );
}

/// `tests/A.php` に、`first` と、`flag` があれば異常終了する `second` を書く。
fn renamed_project() -> Project {
    Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test] function first(): void {{ assert_eq(1, \\one()); }}\n\
             #[Test] function second(): void {{ \\two(); if ({FLAG}) {{ exit(1); }} assert_true(true); }}\n"
        ),
    )
}

#[test]
fn coverage_saved_under_the_old_name_of_a_renamed_test_file_is_removed() {
    let project = renamed_project();
    project.coverage().assert_passed(2);
    fs::rename(
        project.root().join("tests/A.php"),
        project.root().join("tests/B.php"),
    )
    .expect("名前を替えられる");
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(run.summary()["failed"], 1, "{}", run.stdout);
    let saved = ptest_runner::store::read_all(project.root());
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(saved[0].test_file, Path::new("tests/B.php"));
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\first", &[("src/lines.php", 4)])])
    );
}

#[test]
fn coverage_of_a_deleted_test_file_is_removed() {
    let project = renamed_project().tests(
        "B",
        "#[Test] function other(): void { assert_true(true); }\n",
    );
    project.coverage().assert_passed(3);
    fs::remove_file(project.root().join("tests/B.php")).expect("消せる");

    project.coverage().assert_passed(2);

    assert_eq!(
        project.saved().keys().collect::<Vec<_>>(),
        ["T\\A\\first", "T\\A\\second"]
    );
}

#[test]
fn runs_narrowed_by_a_path_or_a_filter_keep_the_coverage_of_test_files_that_still_exist() {
    let project = renamed_project().tests(
        "B",
        "#[Test] function other(): void { assert_true(true); }\n",
    );
    project.coverage().assert_passed(3);
    let all = project.saved();

    project
        .run(&["--coverage", "--filter", "first"], &[])
        .assert_passed(1);
    project
        .run(&["--coverage", "tests/B.php"], &[])
        .assert_passed(1);

    assert_eq!(project.saved(), all);
}

#[test]
fn coverage_saved_by_one_run_survives_the_instrumented_code_made_again_by_the_next() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n\
         #[Test] function first(): void { assert_eq(1, \\one()); }\n\
         #[Test] function second(): void { assert_eq(2, \\two()); }\n",
    );

    project
        .run(&["--coverage", "--filter", "first"], &[])
        .assert_passed(1);
    project
        .run(&["--coverage", "--filter", "second"], &[])
        .assert_passed(1);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\first", &[("src/lines.php", 4)]),
            ("T\\A\\second", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn coverage_refuses_a_link_in_place_of_the_ptest_directory() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "#[Test] function first(): void { assert_true(true); }\n",
    );
    let outside = tempfile::tempdir().unwrap();
    let kept = outside.path().join("instrumented/keep");
    fs::create_dir(outside.path().join("instrumented")).unwrap();
    fs::write(&kept, "keep").unwrap();
    std::os::unix::fs::symlink(outside.path(), project.root().join(".ptest")).unwrap();
    let run = project.coverage();
    assert!(kept.is_file());
    assert_eq!(stopped(&run)["kind"], "internal");
}

#[test]
fn files_behind_links_in_the_place_of_the_instrumented_code_are_not_deleted() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n#[Test] function first(): void { assert_eq(1, \\one()); }\n",
    );
    // 計装済みコードのディレクトリ(`code`)と、その親(`instrumented`)が、プロジェクトの外へのリンクの場合
    let outside = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let kept = [
        outside.path().join("code/0.php"),
        outside.path().join("instrumented/code/0.php"),
    ];
    for file in &kept {
        fs::create_dir_all(file.parent().expect("親がある")).expect("作れる");
        fs::write(file, "残す").expect("書ける");
    }
    let instrumented = project.root().join(".ptest/instrumented");
    fs::create_dir_all(&instrumented).expect("作れる");
    std::os::unix::fs::symlink(outside.path().join("code"), instrumented.join("code"))
        .expect("リンクを作れる");

    project.coverage().assert_passed(1);
    fs::remove_dir_all(&instrumented).expect("消せる");
    std::os::unix::fs::symlink(outside.path().join("instrumented"), &instrumented)
        .expect("リンクを作れる");
    project.coverage().assert_passed(1);

    for file in &kept {
        assert!(file.is_file(), "{} が消えた", file.display());
    }
}

#[test]
fn run_that_cannot_write_the_coverage_before_or_during_the_tests_stops_with_exit_code_2() {
    let before = Project::new()
        .file("src/lines.php", LINES)
        .file(".ptest/coverage", "ディレクトリでない")
        .tests(
            "A",
            "#[Test] function first(): void { assert_true(true); }\n",
        );
    // 前からある、書き込めないディレクトリ
    let read_only = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "#[Test] function first(): void { assert_true(true); }\n",
    );
    let locked = read_only.root().join(".ptest/coverage");
    fs::create_dir_all(&locked).expect("作れる");
    fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o555))
        .expect("権限を変えられる");
    // 最初のテストファイルの結果が出た後に、置き場所をファイルに替える
    let during = Project::new()
        .file("src/lines.php", LINES)
        .tests(
            "A",
            "#[Test] function replaces(): void {\n\
             $dir = dirname(__DIR__) . '/.ptest/coverage';\n\
             foreach (glob($dir . '/*') as $f) { unlink($f); }\n\
             rmdir($dir);\n\
             file_put_contents($dir, 'ディレクトリでない');\n\
             assert_true(true);\n\
             }\n",
        )
        .tests(
            "B",
            "#[Test] function later(): void { assert_true(true); }\n",
        );

    for (project, named) in [
        (&before, "カバレッジの置き場所"),
        (&read_only, "カバレッジの置き場所"),
        (&during, "tests/A.php"),
    ] {
        let run = project.run(&["--coverage", "--workers", "1"], &[]);

        let error = stopped(&run);
        assert_eq!(error["kind"], "internal", "{error}");
        let message = error["message"].as_str().expect("文字列");
        assert!(message.contains("カバレッジ"), "{message}");
        assert!(message.contains(named), "{message}");
        if named == "カバレッジの置き場所" {
            // テストを始める前に止まる
            assert!(
                !run.lines.iter().any(|l| l["type"] == "test"),
                "{}",
                run.stdout
            );
        }
    }
}

// ---- 集計 ----

/// 関数 `name` の本体に、通過記録を置く文を `count` 行書いたソース。
fn statements(name: &str, count: usize) -> String {
    let body: String = (0..count).map(|i| format!("    $x{i} = {i};\n")).collect();
    format!("function {name}(): void\n{{\n{body}}}\n")
}

/// `summary` の `coverage`。
fn coverage_of(run: &Run) -> &Value {
    &run.summary()["coverage"]
}

#[test]
fn coverage_in_the_summary_is_the_lines_tests_passed_out_of_the_recorded_lines_of_the_sources() {
    let project = Project::new()
        .file(
            "src/work.php",
            &format!(
                "<?php\n{}{}",
                statements("forty", 40),
                statements("sixty", 60)
            ),
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/work.php';\n\
             #[Test] function works(): void { \\forty(); assert_true(true); }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(
        coverage_of(&run),
        &serde_json::json!({"lines_total": 100, "lines_covered": 40, "percent": 40.0})
    );
}

#[test]
fn lines_of_a_source_file_that_no_test_loads_are_in_the_total() {
    let project = Project::new()
        .file("src/used.php", &format!("<?php\n{}", statements("used", 1)))
        .file("src/unused.php", &format!("<?php\n{}", statements("unused", 3)))
        .tests(
            "A",
            "#[Test] function uses(): void { require __DIR__ . '/../src/used.php'; \\used(); assert_true(true); }\n",
        );

    let run = project.coverage();

    assert_eq!(coverage_of(&run)["lines_total"], 4, "{}", run.stdout);
    assert_eq!(coverage_of(&run)["lines_covered"], 1, "{}", run.stdout);
}

#[test]
fn percent_is_null_when_the_sources_have_no_recorded_line() {
    let project = Project::new()
        .file("src/top.php", "<?php\n$x = 1;\n")
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");

    let run = project.coverage();

    assert_eq!(
        coverage_of(&run),
        &serde_json::json!({"lines_total": 0, "lines_covered": 0, "percent": null})
    );
}

#[test]
fn percent_is_rounded_half_up_to_one_decimal_place() {
    for (calls, percent) in [("\\a();", 33.3), ("\\a(); \\b();", 66.7)] {
        let project = Project::new()
            .file(
                "src/three.php",
                &format!(
                    "<?php\n{}{}{}",
                    statements("a", 1),
                    statements("b", 1),
                    statements("c", 1)
                ),
            )
            .tests(
                "A",
                &format!(
                    "require __DIR__ . '/../src/three.php';\n\
                     #[Test] function calls(): void {{ {calls} assert_true(true); }}\n"
                ),
            );

        let run = project.coverage();

        assert_eq!(coverage_of(&run)["percent"], percent, "{}", run.stdout);
    }
}

#[test]
fn lines_passed_only_in_the_cases_from_function_or_while_making_case_values_are_not_covered() {
    let project = Project::new()
        .file(
            "src/stages.php",
            "<?php\nnamespace App;\nfunction inProvider(): array\n{\n    return [[1]];\n}\nfinal class Made\n{\n    public function __construct()\n    {\n        $this->x = 1;\n    }\n    public int $x = 0;\n}\nfunction inTest(): int\n{\n    return 1;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/stages.php';\n\
             function rows(): array { return \\App\\inProvider(); }\n\
             #[Test, CasesFrom('rows')] function from(int $n): void { assert_eq(1, \\App\\inTest()); }\n\
             #[Test, Cases([[new \\App\\Made()]])] function made(\\App\\Made $m): void { assert_eq(1, \\App\\inTest()); }\n",
        );

    let run = project.coverage();

    run.assert_passed(2);
    assert_eq!(coverage_of(&run)["lines_total"], 3, "{}", run.stdout);
    assert_eq!(coverage_of(&run)["lines_covered"], 1, "{}", run.stdout);
}

#[test]
fn lines_passed_only_while_loading_the_bootstrap_or_the_test_file_are_not_covered() {
    let project = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "src/stages.php",
            "<?php\nnamespace App;\nfunction atBoot(): void\n{\n    $x = 1;\n}\nfunction atLoad(): void\n{\n    $x = 1;\n}\nfunction inTest(): int\n{\n    return 1;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/stages.php';\n\\App\\atBoot();\n",
        )
        .tests(
            "A",
            "\\App\\atLoad();\n\
             #[Test] function a(): void { assert_eq(1, \\App\\inTest()); }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(coverage_of(&run)["lines_total"], 3, "{}", run.stdout);
    assert_eq!(coverage_of(&run)["lines_covered"], 1, "{}", run.stdout);
}

#[test]
fn source_file_reached_by_two_paths_is_counted_once() {
    let project = Project::new()
        .file("src/real.php", &format!("<?php\n{}", statements("real", 2)))
        .tests(
            "A",
            "#[Test] function a(): void { require __DIR__ . '/../src/alias.php'; \\real(); assert_true(true); }\n",
        );
    std::os::unix::fs::symlink("real.php", project.root().join("src/alias.php"))
        .expect("リンクを作れる");

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(
        coverage_of(&run),
        &serde_json::json!({"lines_total": 2, "lines_covered": 2, "percent": 100.0})
    );
}

#[test]
fn lines_of_files_with_a_ticks_declaration_or_halt_compiler_are_not_in_the_total() {
    let project = Project::new()
        .file(
            "src/ticks.php",
            &format!("<?php\ndeclare(ticks=1);\n{}", statements("ticked", 2)),
        )
        .file(
            "src/halt.php",
            &format!("<?php\n{}__halt_compiler();data", statements("halted", 2)),
        )
        .file("src/plain.php", &format!("<?php\n{}", statements("plain", 1)))
        .tests(
            "A",
            "require __DIR__ . '/../src/ticks.php';\n\
             require __DIR__ . '/../src/halt.php';\n\
             require __DIR__ . '/../src/plain.php';\n\
             #[Test] function a(): void { \\ticked(); \\halted(); \\plain(); assert_true(true); }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(
        coverage_of(&run),
        &serde_json::json!({"lines_total": 1, "lines_covered": 1, "percent": 100.0})
    );
}

#[test]
fn coverage_is_in_the_summary_even_when_every_test_is_skipped() {
    let project = Project::new()
        .file("src/work.php", &format!("<?php\n{}", statements("work", 2)))
        .tests(
            "A",
            "#[Test, Skip('後で')] function later(): void { assert_true(true); }\n",
        );

    let run = project.coverage();

    assert_eq!(
        coverage_of(&run),
        &serde_json::json!({"lines_total": 2, "lines_covered": 0, "percent": 0.0})
    );
}

#[test]
fn text_summary_has_a_line_of_coverage_after_the_counts() {
    let counted = Project::new()
        .file(
            "src/three.php",
            &format!("<?php\n{}{}", statements("a", 1), statements("b", 2)),
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/three.php';\n\
             #[Test] function a(): void { \\a(); assert_true(true); }\n",
        );
    let nothing = Project::new()
        .file("src/top.php", "<?php\n$x = 1;\n")
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    let text = |project: &Project, args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.arg("run").args(args);
        project.execute(command, &[]).1
    };

    for (project, line) in [
        (&counted, "カバレッジ: 33.3% (1/3 行)"),
        (&nothing, "カバレッジ: 対象の行なし"),
    ] {
        let stdout = text(project, &["--coverage"]);
        let lines: Vec<&str> = stdout.lines().collect();
        let counts = lines
            .iter()
            .position(|l| l.contains(" 件  ") && l.contains(" 成功"))
            .unwrap_or_else(|| panic!("{stdout}"));
        assert_eq!(
            lines.get(counts + 1).map(|l| l.trim()),
            Some(line),
            "{stdout}"
        );
        assert!(
            !text(project, &[]).contains("カバレッジ"),
            "--coverage なしには出ない"
        );
    }
}

// ---- 他の仕組みとの組み合わせ ----

#[test]
fn lines_that_each_case_of_an_isolated_test_passed_are_saved_under_its_key() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        "require __DIR__ . '/../src/lines.php';\n\
         #[Test, Isolated, Cases(['x' => [1], 'y' => [2]])] function each(int $n): void { assert_true($n === 1 ? \\one() === 1 : \\two() === 2); }\n",
    );

    project.coverage().assert_passed(2);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\each[x]", &[("src/lines.php", 4)]),
            ("T\\A\\each[y]", &[("src/lines.php", 8)]),
        ])
    );
}

#[test]
fn coverage_of_an_isolated_test_whose_process_calls_exit_is_deleted() {
    let project = Project::new().file("src/lines.php", LINES).tests(
        "A",
        &format!(
            "require __DIR__ . '/../src/lines.php';\n\
             #[Test, Isolated] function exits(): void {{ \\two(); if ({FLAG}) {{ exit(1); }} assert_true(true); }}\n\
             #[Test] function stays(): void {{ assert_eq(1, \\one()); }}\n"
        ),
    );
    project.coverage().assert_passed(2);
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(
        run.failures()["T\\A\\exits"]["failures"][0]["kind"],
        "crash",
        "{}",
        run.stdout
    );
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\stays", &[("src/lines.php", 4)])])
    );
}

/// `destructed()` は 4 行目を通る。
const DESTRUCTED: &str = "<?php\nfunction destructed(): void\n{\n    $x = 1;\n}\n";

/// 自分自身を指し、デストラクタで `destructed()` を呼んでから `$then` を実行するクラス `Loop`。
fn destructed_loop(then: &str) -> String {
    format!(
        "require_once __DIR__ . '/../src/destructed.php';\n\
         final class Loop {{ public ?Loop $self = null; public function __construct() {{ $this->self = $this; }} public function __destruct() {{ \\destructed(); {then} }} }}\n"
    )
}

#[test]
fn lines_of_a_destructor_that_php_collects_inside_a_later_test_go_to_that_test() {
    // `next` は PHP の自動の回収が動く数の循環参照を作る。回収を省いた `leaves` のデストラクタは、その中で動く
    let project = Project::new()
        .file("src/destructed.php", DESTRUCTED)
        .tests(
            "A",
            &format!(
                "{}\
                 #[Test] function warm(): void {{ assert_true(true); }}\n\
                 #[Test] function leaves(): void {{ new Loop(); assert_true(true); }}\n\
                 #[Test] function next(): void {{ for ($i = 0; $i < 30000; $i++) {{ $o = new \\stdClass(); $o->self = $o; }} assert_true(true); }}\n\
                 #[Test] function last(): void {{ assert_true(true); }}\n",
                destructed_loop("")
            ),
        );

    let run = project.run(
        &["--coverage", "--workers", "1"],
        &[("PTEST_COLLECT_LIMITS", "0:0:1")],
    );

    run.assert_passed(4);
    assert_eq!(run.summary()["collections_skipped"], true, "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\last", &[]),
            ("T\\A\\leaves", &[]),
            ("T\\A\\next", &[("src/destructed.php", 4)]),
            ("T\\A\\warm", &[]),
        ])
    );
}

#[test]
fn lines_of_a_destructor_collected_in_a_cases_from_function_are_in_no_test() {
    let project = Project::new()
        .file("src/destructed.php", DESTRUCTED)
        .file("src/lines.php", LINES)
        .tests(
            "A",
            &format!(
                "{}require __DIR__ . '/../src/lines.php';\n\
                 #[Test] function warm(): void {{ assert_true(true); }}\n\
                 #[Test] function leaves(): void {{ new Loop(); assert_true(true); }}\n\
                 function rows(): array {{ gc_collect_cycles(); return ['x' => [1]]; }}\n\
                 #[Test, CasesFrom('rows')] function each(int $n): void {{ assert_eq($n, \\one()); }}\n",
                destructed_loop("")
            ),
        );

    let run = project.run(
        &["--coverage", "--workers", "1"],
        &[("PTEST_COLLECT_LIMITS", "0:0:1")],
    );

    run.assert_passed(3);
    assert_eq!(run.summary()["collections_skipped"], true, "{}", run.stdout);
    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\A\\each[x]", &[("src/lines.php", 4)]),
            ("T\\A\\leaves", &[]),
            ("T\\A\\warm", &[]),
        ])
    );
    assert_eq!(coverage_of(&run)["lines_covered"], 1, "{}", run.stdout);
}

#[test]
fn coverage_of_a_test_whose_carried_over_collection_exceeds_the_time_limit_is_deleted() {
    let project = Project::new()
        .file("ptest.toml", "timeout = 1\n")
        .file("src/destructed.php", DESTRUCTED)
        .file("src/lines.php", LINES)
        .tests(
            "A",
            &format!(
                "{}require __DIR__ . '/../src/lines.php';\n\
                 #[Test] function warm(): void {{ assert_true(true); }}\n\
                 #[Test] function leaves(): void {{ new Loop(); assert_true(true); }}\n\
                 #[Test] function last(): void {{ assert_eq(1, \\one()); }}\n",
                destructed_loop(&format!("while ({FLAG}) {{}}"))
            ),
        );
    let skip = [("PTEST_COLLECT_LIMITS", "0:0:1")];
    project
        .run(&["--coverage", "--workers", "1"], &skip)
        .assert_passed(3);
    assert_eq!(
        project.saved()["T\\A\\last"],
        vec![place("src/destructed.php", 4), place("src/lines.php", 4)]
    );
    project.raise_flag();

    let run = project.run(&["--coverage", "--workers", "1"], &skip);

    assert_eq!(
        run.failures()["T\\A\\last"]["failures"][0]["kind"],
        "timeout",
        "{}",
        run.stdout
    );
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\leaves", &[]), ("T\\A\\warm", &[])])
    );
}

#[test]
fn covered_lines_of_a_run_without_destructors_are_the_same_for_one_worker_and_several() {
    // `f*` の行は、テストファイルごとに重なる。`g*` の行は、1つのテストだけが通る。どのファイルも、他の
    // ワーカーが起動するまで1つのワーカーを占める
    let source: String = (0..4)
        .map(|i| statements(&format!("f{i}"), 2) + &statements(&format!("g{i}"), 2))
        .collect();
    let mut project = Project::new().file(
        "src/calc.php",
        &format!("<?php\n{source}{}", statements("unused", 2)),
    );
    for file in 0..4 {
        project = project.tests(
            &format!("F{file}"),
            &format!(
                "require_once __DIR__ . '/../src/calc.php';\n\
                 #[Test] function first(): void {{ \\f{file}(); \\g{file}(); usleep(200000); assert_true(true); }}\n\
                 #[Test] function second(): void {{ \\f{}(); assert_true(true); }}\n",
                (file + 1) % 4
            ),
        );
    }

    let one = project.run(&["--coverage", "--workers", "1"], &[]);
    let one_saved = project.saved();
    let several = project.run(&["--coverage", "--workers", "4"], &[]);

    one.assert_passed(8);
    several.assert_passed(8);
    let workers: std::collections::BTreeSet<String> = several
        .lines
        .iter()
        .filter(|l| l["type"] == "test")
        .map(|l| l["worker"].to_string())
        .collect();
    assert!(workers.len() > 1, "{}", several.stdout);
    assert_eq!(coverage_of(&several), coverage_of(&one));
    assert_eq!(
        coverage_of(&one),
        &serde_json::json!({"lines_total": 18, "lines_covered": 16, "percent": 88.9})
    );
    assert_eq!(several.covered, one_saved);
}

/// 4 行目の文の途中で止まり、再開すると 5 行目を通る、ジェネレータの関数とファイバーの関数。
const SUSPENDS: &str = "<?php\nfunction paused(): \\Generator\n{\n    $x = yield 1;\n    return $x;\n}\nfunction fibered(): int\n{\n    $x = \\Fiber::suspend(1);\n    return $x;\n}\n";

#[test]
fn statement_suspended_in_one_test_and_resumed_in_the_next_is_recorded_only_for_the_test_that_started_it()
 {
    let project = Project::new()
        .file("src/suspends.php", SUSPENDS)
        .tests(
            "Generator",
            "require_once __DIR__ . '/../src/suspends.php';\n\
             final class Held { public static ?\\Generator $g = null; }\n\
             #[Test] function a_starts(): void { Held::$g = \\paused(); assert_eq(1, Held::$g->current()); }\n\
             #[Test] function b_resumes(): void { Held::$g->send(2); assert_eq(2, Held::$g->getReturn()); }\n",
        )
        .tests(
            "Fiber",
            "require_once __DIR__ . '/../src/suspends.php';\n\
             final class Held { public static ?\\Fiber $f = null; }\n\
             #[Test] function a_starts(): void { Held::$f = new \\Fiber('fibered'); assert_eq(1, Held::$f->start()); }\n\
             #[Test] function b_resumes(): void { Held::$f->resume(2); assert_eq(2, Held::$f->getReturn()); }\n",
        );

    project.coverage().assert_passed(4);

    assert_eq!(
        project.saved(),
        saved_of(&[
            ("T\\Fiber\\a_starts", &[("src/suspends.php", 9)]),
            ("T\\Fiber\\b_resumes", &[("src/suspends.php", 10)]),
            ("T\\Generator\\a_starts", &[("src/suspends.php", 4)]),
            ("T\\Generator\\b_resumes", &[("src/suspends.php", 5)]),
        ])
    );
}

/// 最初のワーカー、作り直したワーカー、`#[Isolated]` のプロセスのそれぞれで `body_of_each` を実行するテスト。
fn in_every_kind_of_worker(body_of_each: &str) -> String {
    format!(
        "#[Test] function a_first(): void {{ {body_of_each} }}\n\
         #[Test] function b_crashes(): void {{ exit(3); }}\n\
         #[Test] function c_respawned(): void {{ {body_of_each} }}\n\
         #[Test, Isolated] function d_alone(): void {{ {body_of_each} }}\n"
    )
}

/// ptest の拡張を読み込んでいない php(設定の `php` が `php`)で、`extension` に `path` を書いたプロジェクト。
fn project_with_extension_file(path: &str, tests: &str) -> Project {
    Project::new()
        .file(
            "ptest.toml",
            &format!("php = \"php\"\nextension = '{path}'\n"),
        )
        .file("src/twice.php", TWICE)
        .tests("A", tests)
}

#[test]
fn extension_file_of_the_config_is_loaded_into_every_kind_of_worker_of_a_coverage_run() {
    let absolute = support::extension().display().to_string();
    for path in [absolute.as_str(), ".ptest/ext/ptest.so"] {
        let project = project_with_extension_file(
            path,
            &in_every_kind_of_worker(
                "require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2));",
            ),
        );
        let placed = project.root().join(".ptest/ext");
        fs::create_dir_all(&placed).expect("作れる");
        fs::copy(support::extension(), placed.join("ptest.so")).expect("写せる");

        let run = project.coverage();

        assert_eq!(
            run.summary()["passed"],
            3,
            "{path}: {}{}",
            run.stdout,
            run.stderr
        );
        for id in ["T\\A\\a_first", "T\\A\\c_respawned", "T\\A\\d_alone"] {
            assert_eq!(
                run.covered(id),
                vec![place("src/twice.php", 4)],
                "{path}: {id}"
            );
        }
    }
}

#[test]
fn extension_file_of_the_config_is_not_loaded_into_any_worker_of_a_run_without_coverage() {
    let project = project_with_extension_file(
        &support::extension().display().to_string(),
        &in_every_kind_of_worker("assert_false(extension_loaded('ptest'));"),
    );

    let run = project.plain();

    assert_eq!(run.summary()["passed"], 3, "{}{}", run.stdout, run.stderr);
}

#[test]
fn missing_extension_file_stops_a_coverage_run_before_it_naming_the_path_but_not_a_run_without_coverage()
 {
    let project = project_with_extension_file(
        "missing/ptest.so",
        "#[Test] function a(): void { assert_true(true); }\n",
    );

    let covered = project.coverage();
    let plain = project.plain();

    assert_eq!(
        covered.code,
        Some(2),
        "{}{}",
        covered.stdout,
        covered.stderr
    );
    assert!(
        covered.lines.iter().all(|l| l["type"] == "error"),
        "{}",
        covered.stdout
    );
    assert!(
        covered.lines.iter().any(|l| l["message"]
            .as_str()
            .is_some_and(|m| m.contains("missing/ptest.so"))),
        "{}",
        covered.stdout
    );
    plain.assert_passed(1);
}

#[test]
fn extension_file_of_the_config_is_not_loaded_again_when_the_php_settings_load_the_extension() {
    let project = Project::new()
        .file(
            "ptest.toml",
            &format!(
                "php = \"{}\"\nextension = '{}'\n",
                fixture("php-with-ptest").display(),
                support::extension().display()
            ),
        )
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(run.stderr, "");
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
}
