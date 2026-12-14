//! 一時的なプロジェクトで `ptest run --coverage` を実行して、計装済みのコードが実行されること、テスト単位の
//! カバレッジが保存され、集計に出ること、結果が `--coverage` の有無で変わらないことを確かめる。
//!
//! 保存したカバレッジは、`ptest_runner::store` で読む。
//!
//! php には、検査の初めにビルドした ptest の拡張を読み込ませる。設定の `php` を、`-d extension=<ビルドした
//! もの>` を足して php を起動するスクリプトにする(利用者の設定で拡張を読み込んでいる場合に当たる)。

#[path = "coverage_cases/branches.rs"]
mod branches;
#[path = "coverage_cases/compilation.rs"]
mod compilation;
#[path = "coverage_cases/configuration.rs"]
mod configuration;
#[path = "coverage_cases/extension.rs"]
mod extension;
#[path = "coverage_cases/file_lines.rs"]
mod file_lines;
#[path = "coverage_cases/fuzz.rs"]
mod fuzz;
#[path = "coverage_cases/instrumentation.rs"]
mod instrumentation;
#[path = "coverage_cases/line_records.rs"]
mod line_records;
#[path = "coverage_cases/missing_code.rs"]
mod missing_code;
#[path = "coverage_cases/opcache.rs"]
mod opcache;
#[path = "coverage_cases/pbt.rs"]
mod pbt;
#[path = "coverage_cases/prepend.rs"]
mod prepend;
#[path = "coverage_cases/report.rs"]
mod report;
#[path = "coverage_cases/resources.rs"]
mod resources;
#[path = "coverage_cases/source_changes.rs"]
mod source_changes;
#[path = "coverage_cases/storage.rs"]
mod storage;
#[path = "coverage_cases/summary.rs"]
mod summary;
#[path = "coverage_cases/wrappers.rs"]
mod wrappers;

#[path = "support/execution.rs"]
mod execution;
mod support;
use execution::{HEADER, fixture};

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

struct Project {
    /// 一時ディレクトリ。消えないように持つ。
    _dir: tempfile::TempDir,
    /// プロジェクトのルート(一時ディレクトリか、その下のディレクトリ)。
    root: std::path::PathBuf,
    /// 検査用の出力と、ptest の出力を受けるファイルの置き場。プロジェクトの外に置く。
    logs: tempfile::TempDir,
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
        command
            .env("PTEST_TEST_EXTENSION", support::extension())
            .current_dir(self.root());
        command.envs(env.iter().copied());
        execution::capture(&mut command, self.logs.path())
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

const PROBE: &str = "<?php\nnamespace App;\n\nfinal class Probe\n{\n    public static function where(): array\n    {\n        return [__FILE__, __DIR__, __LINE__];\n    }\n\n    public static function boom(): void\n    {\n        throw new \\RuntimeException('boom');\n    }\n}\n";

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

/// `ini` の内容を、利用者の php の設定(`PHP_INI_SCAN_DIR` で読ませる追加の ini)にして実行する。
fn run_with_user_ini(project: &Project, args: &[&str], ini: &str) -> Run {
    let dir = project.logs.path().join("ini");
    fs::create_dir_all(&dir).expect("作れる");
    fs::write(dir.join("zz-user.ini"), ini).expect("書ける");
    let scan = format!(":{}", dir.display());
    project.run(args, &[("PHP_INI_SCAN_DIR", &scan)])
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

const CONF: &str = "<?php\nreturn function (): int {\n    return 1;\n};\n";

const DUP_A: &str = "<?php\nfunction dup(): int\n{\n    return 1;\n}\n";
const DUP_B: &str = "<?php\nfunction dup(): int\n{\n    return 2;\n}\n";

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

/// `.ptest/instrumented` を丸ごと消すテストのコード(拡張は、報告のファイルを書けなくなる)。
const REMOVES_INSTRUMENTED: &str = "$rm = function (string $d) use (&$rm): void { foreach (scandir($d) as $e) { if ($e === '.' || $e === '..') { continue; } $p = \"$d/$e\"; is_dir($p) ? $rm($p) : unlink($p); } rmdir($d); }; $rm(dirname(__DIR__) . '/.ptest/instrumented');";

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

// ---- 他の仕組みとの組み合わせ ----

/// `destructed()` は 4 行目を通る。
const DESTRUCTED: &str = "<?php\nfunction destructed(): void\n{\n    $x = 1;\n}\n";

/// 4 行目の文の途中で止まり、再開すると 5 行目を通る、ジェネレータの関数とファイバーの関数。
const SUSPENDS: &str = "<?php\nfunction paused(): \\Generator\n{\n    $x = yield 1;\n    return $x;\n}\nfunction fibered(): int\n{\n    $x = \\Fiber::suspend(1);\n    return $x;\n}\n";
