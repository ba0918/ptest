//! ptest の拡張(`ext/`)を php に直接読み込ませ、手で書いた対応表を渡して、差し替えの動きと、拡張を
//! 読み込まない実行と見分けられないことを確かめる。`ptest run` は通さない。
//!
//! 対応表は、1 つのファイルにつき 6 つの欄(元のファイルの実体のパス、計装済みコードのパス、元の内容の
//! 長さ、元の内容の XXH64、計装済みコードの長さ、計装済みコードの XXH64)を、それぞれ NUL で終えて並べた
//! ものである。ハッシュは php の `hash('xxh64', ...)` と同じ 16 桁の 16 進数で書く。

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 検査の php は、環境の `XDEBUG_MODE` に左右されないように、Xdebug を止めて起動する
/// (Xdebug を読み込んだ場合の検査を除く)。
const XDEBUG_OFF: (&str, &str) = ("XDEBUG_MODE", "off");

/// 1 つの検査のファイルの置き場。
struct Fixture {
    dir: tempfile::TempDir,
}

/// php の 1 回の実行の結果。
#[derive(Debug, PartialEq, Eq)]
struct Out {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// 拡張の読み込み方。
#[derive(Clone, Copy)]
enum Ext<'a> {
    /// 拡張を読み込まない。
    Without,
    /// 拡張を読み込み、対応表を渡さない。
    Loaded,
    /// 拡張を読み込み、対応表と通過記録の置き場の長さを渡す。
    Map(&'a Path, u64),
}

impl Fixture {
    fn new() -> Self {
        Fixture {
            dir: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        }
    }

    /// 置き場の実体のパス。
    fn root(&self) -> PathBuf {
        fs::canonicalize(self.dir.path()).expect("一時ディレクトリの実体のパスが分かる")
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root().join(relative)
    }

    fn file(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(&path, text).expect("ファイルを書ける");
        path
    }

    /// `pairs`(元のファイル、計装済みコード。どちらも置き場からの相対パス)の対応表を `map` に書く。
    /// 長さとハッシュは、今のファイルの内容から求める。
    fn map(&self, pairs: &[(&str, &str)]) -> PathBuf {
        let mut text = Vec::new();
        for (original, instrumented) in pairs {
            let original = fs::canonicalize(self.path(original)).expect("元のファイルがある");
            let instrumented = self.path(instrumented);
            for field in [
                original.to_str().expect("パスは UTF-8").to_owned(),
                instrumented.to_str().expect("パスは UTF-8").to_owned(),
            ]
            .into_iter()
            .chain(size_and_hash(&original))
            .chain(size_and_hash(&instrumented))
            {
                text.extend_from_slice(field.as_bytes());
                text.push(0);
            }
        }
        let map = self.path("map");
        fs::write(&map, text).expect("対応表を書ける");
        map
    }

    /// 置き場で `script` を php で実行する。
    fn php(&self, ext: Ext, script: &str) -> Out {
        self.php_with(ext, &[], &[XDEBUG_OFF], script)
    }

    /// `php` と同じく実行する。php に `args` を、環境に `env` を足す。
    fn php_with(&self, ext: Ext, args: &[&str], env: &[(&str, &str)], script: &str) -> Out {
        let mut command = Command::new("php");
        match ext {
            Ext::Without => {}
            Ext::Loaded => {
                command.arg("-d").arg(extension_setting());
            }
            Ext::Map(map, records) => {
                command
                    .arg("-d")
                    .arg(extension_setting())
                    .arg("-d")
                    .arg(format!("ptest.map={}", map.display()))
                    .arg("-d")
                    .arg(format!("ptest.records={records}"));
            }
        }
        let output = command
            .args(args)
            .arg(script)
            .envs(env.iter().copied())
            .current_dir(self.root())
            .output()
            .expect("php を起動できる");
        Out {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

impl Fixture {
    /// `php` と同じく実行する。ただし php を `sh -c '{prefix} php …'` で起動する(`ulimit` と `timeout` のため)。
    fn php_in_shell(&self, prefix: &str, ext: Ext, script: &str) -> Out {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(format!("{prefix} php \"$@\""))
            .arg("php");
        if let Ext::Map(map, records) = ext {
            command
                .arg("-d")
                .arg(extension_setting())
                .arg("-d")
                .arg(format!("ptest.map={}", map.display()))
                .arg("-d")
                .arg(format!("ptest.records={records}"));
        }
        let output = command
            .arg(script)
            .env(XDEBUG_OFF.0, XDEBUG_OFF.1)
            .current_dir(self.root())
            .output()
            .expect("php を起動できる");
        Out {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

fn extension_setting() -> String {
    format!("extension={}", support::extension().display())
}

/// ファイルの長さと XXH64(php の `hash('xxh64', ...)` で求める)。
fn size_and_hash(path: &Path) -> [String; 2] {
    let bytes = fs::read(path).map(|b| b.len()).unwrap_or(0);
    let output = Command::new("php")
        .args([
            "-n",
            "-r",
            "echo is_file($argv[1]) ? hash('xxh64', file_get_contents($argv[1])) : '0000000000000000';",
        ])
        .arg(path)
        .output()
        .expect("php を起動できる");
    assert!(output.status.success(), "ハッシュを求められる");
    [
        bytes.to_string(),
        String::from_utf8(output.stdout).expect("ハッシュは ASCII"),
    ]
}

#[test]
fn without_a_map_nothing_is_substituted_and_the_coverage_class_is_absent() {
    let fixture = Fixture::new();
    fixture.file("src/A.php", "<?php\nfunction a() { return 'original'; }\n");
    fixture.file("run.php", "<?php\nrequire __DIR__ . '/src/A.php';\necho a(), ' ', class_exists('Ptest\\Internal\\Coverage') ? 'class' : 'no class', ' ', extension_loaded('ptest') ? 'loaded' : 'not loaded', \"\\n\";\n");

    let out = fixture.php(Ext::Loaded, "run.php");

    assert_eq!(out.stdout, "original no class loaded\n", "{out:?}");
    assert_eq!(out.code, Some(0));
}

/// 通過記録を見せる PHP のコード。スクリプトの終わりに、`$hits` の中で `"1"` になっている位置を標準エラー
/// 出力に書く。クラスが無ければ何も書かない(標準出力は、拡張の有無で比べるので汚さない)。
const SHOW_HITS: &str = "register_shutdown_function(function () { if (class_exists('Ptest\\Internal\\Coverage', false)) { fwrite(STDERR, 'hits ' . implode(',', array_keys(str_split(\\Ptest\\Internal\\Coverage::$hits), '1')) . \"\\n\"); } });\n";

/// 計装の対象のクラス。計装済みコード(`A_INSTRUMENTED`)では、5 行目と 9 行目に通過記録がある。
const A_ORIGINAL: &str = "<?php
namespace S;
class A {
    public function where(): array {
        return [__FILE__, __DIR__, __LINE__];
    }
    public function fail(): void {
        $x = 1;
        throw new \\RuntimeException('failed');
    }
}
";

const A_INSTRUMENTED: &str = "<?php
namespace S;
class A {
    public function where(): array {
        \\Ptest\\Internal\\Coverage::$hits[5]=1;return [__FILE__, __DIR__, __LINE__];
    }
    public function fail(): void {
        \\Ptest\\Internal\\Coverage::$hits[8]=1;$x = 1;
        \\Ptest\\Internal\\Coverage::$hits[9]=1;throw new \\RuntimeException('failed');
    }
}
";

/// `src/A.php` と、その計装済みコード `inst/A.php` と、対応表を置く。
fn fixture_with_a() -> (Fixture, PathBuf) {
    let fixture = Fixture::new();
    fixture.file("src/A.php", A_ORIGINAL);
    fixture.file("inst/A.php", A_INSTRUMENTED);
    let map = fixture.map(&[("src/A.php", "inst/A.php")]);
    (fixture, map)
}

#[test]
fn instrumented_code_run_in_the_auto_prepend_file_of_the_user_records_into_hits() {
    let (fixture, map) = fixture_with_a();
    fixture.file(
        "prepend.php",
        "<?php\nrequire __DIR__ . '/src/A.php';\n(new S\\A)->where();\n",
    );
    fixture.file(
        "run.php",
        "<?php\necho ini_get('auto_prepend_file'), ' ', bin2hex(Ptest\\Internal\\Coverage::$hits), \"\\n\";\n",
    );
    let prepend = format!(
        "auto_prepend_file={}",
        fixture.path("prepend.php").display()
    );

    let out = fixture.php_with(
        Ext::Map(&map, 10),
        &["-d", &prepend],
        &[XDEBUG_OFF],
        "run.php",
    );

    assert_eq!(
        out.stdout,
        format!(
            "{} 00000000003100000000\n",
            fixture.path("prepend.php").display()
        ),
        "{out:?}"
    );
}

#[test]
fn substituted_file_runs_the_instrumented_code_and_php_sees_only_the_original_path() {
    let (fixture, map) = fixture_with_a();
    fixture.file(
        "run.php",
        &format!(
            "<?php\n{SHOW_HITS}require __DIR__ . '/src/A.php';
$a = new S\\A;
var_dump($a->where());
try {{ $a->fail(); }} catch (RuntimeException $e) {{ var_dump($e->getFile(), $e->getLine(), $e->getTrace()[0]['file'], $e->getTrace()[0]['line']); }}
var_dump((new ReflectionClass(S\\A::class))->getFileName(), (new ReflectionMethod(S\\A::class, 'fail'))->getStartLine());
var_dump(get_included_files());
"
        ),
    );

    let without = fixture.php(Ext::Without, "run.php");
    let with = fixture.php(Ext::Map(&map, 10), "run.php");

    assert!(
        without
            .stdout
            .contains(&fixture.path("src/A.php").display().to_string()),
        "{without:?}"
    );
    assert_eq!(with.stdout, without.stdout);
    assert_eq!(with.stderr, "hits 5,8,9\n");
}

#[test]
fn files_reached_through_an_unnormalized_path_or_a_symlink_are_substituted_and_taken_as_the_same() {
    let (fixture, map) = fixture_with_a();
    std::os::unix::fs::symlink(fixture.path("src"), fixture.path("link")).expect("リンクを作れる");
    fixture.file(
        "run.php",
        &format!(
            "<?php\n{SHOW_HITS}require_once __DIR__ . '/src/../src/./A.php';
require_once __DIR__ . '/link/A.php';
require_once 'link/../src/A.php';
var_dump(include_once __DIR__ . '/link/A.php');
var_dump((new S\\A)->where(), get_included_files());
"
        ),
    );
    fixture.file(
        "plain.php",
        &format!(
            "<?php\n{SHOW_HITS}include __DIR__ . '/link/A.php';\nvar_dump((new S\\A)->where());\n"
        ),
    );

    for script in ["run.php", "plain.php"] {
        let without = fixture.php(Ext::Without, script);
        let with = fixture.php(Ext::Map(&map, 10), script);

        assert_eq!(without.code, Some(0), "{without:?}");
        assert_eq!(with.stdout, without.stdout, "{script}");
        assert_eq!(with.stderr, "hits 5\n", "{script}");
    }
}

/// 拡張の数(`Coverage::status()`)を見せる PHP のコード。スクリプトの終わりに、`status ` に続けて JSON で
/// 標準エラー出力に書く。クラスが無ければ何も書かない。
const SHOW_STATUS: &str = "register_shutdown_function(function () { if (class_exists('Ptest\\Internal\\Coverage', false)) { fwrite(STDERR, 'status ' . json_encode(\\Ptest\\Internal\\Coverage::status(), JSON_UNESCAPED_SLASHES) . \"\\n\"); } });\n";

const B_ORIGINAL: &str = "<?php\nfunction b() {\n    return 'original';\n}\n";
const B_INSTRUMENTED: &str =
    "<?php\nfunction b() {\n    \\Ptest\\Internal\\Coverage::$hits[3]=1;return 'original';\n}\n";

/// `file` の stream wrapper を差し替える利用者のクラス。`Wrap::$from` を `Wrap::$to` に書き換えて返す
/// (`$from` が null なら、そのまま返す)。開いた回数と stat の回数を `Wrap::$calls` に数える。
const WRAP: &str = "<?php
final class Wrap {
    public static int $calls = 0;
    public static ?string $from = null;
    public static string $to = '';
    public $context;
    private string $data = '';
    private int $at = 0;
    private static function plain(callable $f) {
        stream_wrapper_restore('file');
        try { return $f(); } finally { self::on(); }
    }
    public static function on(): void { stream_wrapper_unregister('file'); stream_wrapper_register('file', self::class); }
    public static function off(): void { stream_wrapper_restore('file'); }
    public function stream_open(string $path, string $mode, int $options, ?string &$opened): bool {
        self::$calls++;
        $data = self::plain(fn () => @file_get_contents($path));
        if ($data === false) { return false; }
        $this->data = self::$from === null ? $data : str_replace(self::$from, self::$to, $data);
        return true;
    }
    public function stream_read(int $n): string { $r = substr($this->data, $this->at, $n); $this->at += strlen($r); return $r; }
    public function stream_eof(): bool { return $this->at >= strlen($this->data); }
    public function stream_stat(): array { return ['size' => strlen($this->data)]; }
    public function stream_set_option(int $o, int $a, ?int $b): bool { return false; }
    public function stream_close(): void {}
    public function url_stat(string $p, int $f): array|false { self::$calls++; return self::plain(fn () => @stat($p)); }
}
";

/// `src/B.php` と、その計装済みコード `inst/B.php` と、対応表と、`wrap.php` を置く。
fn fixture_with_b() -> (Fixture, PathBuf) {
    let fixture = Fixture::new();
    fixture.file("src/B.php", B_ORIGINAL);
    fixture.file("inst/B.php", B_INSTRUMENTED);
    fixture.file("wrap.php", WRAP);
    let map = fixture.map(&[("src/B.php", "inst/B.php")]);
    (fixture, map)
}

/// 置き場に `run.php` として `body` を書く。前に、通過記録と拡張の数を見せるコードを置く。
fn script(fixture: &Fixture, body: &str) {
    fixture.file("run.php", &format!("<?php\n{SHOW_HITS}{SHOW_STATUS}{body}"));
}

/// 標準エラー出力の `status ` の行の JSON。
fn status(out: &Out) -> serde_json::Value {
    let line = out
        .stderr
        .lines()
        .find_map(|line| line.strip_prefix("status "))
        .unwrap_or_else(|| panic!("status の行がある: {out:?}"));
    serde_json::from_str(line).expect("status は JSON")
}

/// 理由 `reason` で差し替えなかった回数と、最初のファイルのパス。
fn skipped(out: &Out, reason: &str) -> (u64, Option<String>) {
    let status = status(out);
    let entry = &status["skipped"][reason];
    (
        entry["count"].as_u64().expect("count は数"),
        entry["first"].as_str().map(str::to_owned),
    )
}

#[test]
fn substitution_is_counted_and_nothing_is_counted_as_skipped() {
    let (fixture, map) = fixture_with_b();
    script(
        &fixture,
        "require __DIR__ . '/src/B.php';\necho b(), \"\\n\";\n",
    );

    let out = fixture.php(Ext::Map(&map, 4), "run.php");

    assert_eq!(out.stdout, "original\n", "{out:?}");
    assert!(out.stderr.starts_with("hits 3\n"), "{out:?}");
    assert_eq!(status(&out)["substituted"], 1);
    for reason in ["wrapper", "changed", "unreadable", "mismatch"] {
        assert_eq!(skipped(&out, reason), (0, None), "{reason}");
    }
}

#[test]
fn original_changed_to_another_length_after_instrumenting_runs_as_it_is_now_and_is_counted() {
    let (fixture, map) = fixture_with_b();
    fixture.file("src/B.php", &B_ORIGINAL.replace("original", "changed"));
    script(
        &fixture,
        "require __DIR__ . '/src/B.php';\necho b(), \"\\n\";\n",
    );

    let out = fixture.php(Ext::Map(&map, 4), "run.php");

    assert_eq!(out.stdout, "changed\n", "{out:?}");
    assert!(out.stderr.starts_with("hits \n"), "{out:?}");
    assert_eq!(
        skipped(&out, "changed"),
        (1, Some(fixture.path("src/B.php").display().to_string()))
    );
}

#[test]
fn original_changed_after_instrumenting_runs_as_it_is_now_and_is_counted_even_with_the_same_size_and_time()
 {
    let (fixture, map) = fixture_with_b();
    let original = fixture.path("src/B.php");
    let modified = fs::metadata(&original)
        .expect("ある")
        .modified()
        .expect("時刻がある");
    fixture.file("src/B.php", &B_ORIGINAL.replace("original", "modified"));
    fs::File::options()
        .write(true)
        .open(&original)
        .and_then(|file| file.set_modified(modified))
        .expect("更新時刻を戻せる");
    script(
        &fixture,
        "require __DIR__ . '/src/B.php';\necho b(), \"\\n\";\n",
    );

    let out = fixture.php(Ext::Map(&map, 4), "run.php");

    assert_eq!(out.stdout, "modified\n", "{out:?}");
    assert!(out.stderr.starts_with("hits \n"), "{out:?}");
    assert_eq!(
        skipped(&out, "changed"),
        (1, Some(original.display().to_string()))
    );
}

#[test]
fn source_read_through_a_stream_wrapper_or_filter_of_the_user_runs_what_it_returned_and_is_counted()
{
    let cases = [
        (
            "passing wrapper",
            "Wrap::on();\nrequire __DIR__ . '/src/B.php';\nWrap::off();\n",
            "original",
        ),
        (
            "rewriting wrapper",
            "Wrap::$from = 'original';\nWrap::$to = 'rewritten';\nWrap::on();\nrequire __DIR__ . '/src/B.php';\nWrap::off();\n",
            "rewritten",
        ),
        (
            "filter",
            "require 'php://filter/read=string.toupper/resource=' . __DIR__ . '/src/B.php';\n",
            "ORIGINAL",
        ),
        (
            "compression wrapper",
            "require 'compress.zlib://' . __DIR__ . '/src/B.php';\n",
            "original",
        ),
        (
            "filters that keep the source",
            "include_once 'php://filter/read=string.rot13|string.rot13/resource=src/B.php';\n",
            "original",
        ),
    ];
    for (name, load, expected) in cases {
        let (fixture, map) = fixture_with_b();
        script(
            &fixture,
            &format!(
                "require __DIR__ . '/wrap.php';\n{load}echo b(), ' ', Wrap::$calls, \"\\n\";\n"
            ),
        );

        let without = fixture.php(Ext::Without, "run.php");
        let with = fixture.php(Ext::Map(&map, 4), "run.php");

        assert!(without.stdout.starts_with(expected), "{name}: {without:?}");
        assert_eq!(with.stdout, without.stdout, "{name}");
        let told = format!(
            "ptest-extension: wrapper {}:{}\n",
            fixture.path("src/B.php").display().to_string().len(),
            fixture.path("src/B.php").display()
        );
        assert!(
            with.stderr.starts_with(&format!("{told}hits \n")),
            "{name}: {with:?}"
        );
        assert_eq!(
            skipped(&with, "wrapper"),
            (1, Some(fixture.path("src/B.php").display().to_string())),
            "{name}"
        );
    }
}

#[test]
fn stream_wrapper_of_the_user_in_the_include_path_is_called_as_often_as_without_the_extension() {
    let (fixture, map) = fixture_with_b();
    fixture.file(
        "count.php",
        "<?php
final class Count {
    public static int $calls = 0;
    public $context;
    public function url_stat(string $p, int $f): array|false { self::$calls++; return false; }
    public function stream_open(string $path, string $mode, int $options, ?string &$opened): bool { self::$calls++; return false; }
}
stream_wrapper_register('count', Count::class);
",
    );
    script(
        &fixture,
        "require __DIR__ . '/count.php';
set_include_path('count://somewhere' . PATH_SEPARATOR . __DIR__ . '/src');
include 'B.php';
echo b(), ' ', Count::$calls, \"\\n\";
",
    );

    let without = fixture.php(Ext::Without, "run.php");
    let with = fixture.php(Ext::Map(&map, 4), "run.php");

    assert!(without.stdout.starts_with("original "), "{without:?}");
    assert_eq!(with.stdout, without.stdout);
    assert!(with.stderr.starts_with("hits 3\n"), "{with:?}");
}

#[test]
fn map_that_keeps_the_contents_leaves_resources_open_files_realpath_cache_and_memory_as_without_the_extension()
 {
    let fixture = Fixture::new();
    fixture.file("src/A.php", A_ORIGINAL);
    fixture.file("inst/A.php", A_ORIGINAL);
    fixture.file("src/B.php", B_ORIGINAL);
    fixture.file("inst/B.php", B_ORIGINAL);
    let map = fixture.map(&[("src/A.php", "inst/A.php"), ("src/B.php", "inst/B.php")]);
    script(
        &fixture,
        "function show(string $label): void {
    $cache = realpath_cache_get();
    ksort($cache);
    $paths = array_map(fn ($entry) => [$entry['realpath'], $entry['is_dir']], $cache);
    echo $label, ' resource ', get_resource_id(fopen('php://memory', 'r')), ' resources ', count(get_resources()),
        ' descriptors ', count(scandir('/proc/self/fd')), ' cache ', json_encode($paths, JSON_UNESCAPED_SLASHES), \"\\n\";
}
show('before');
$before = memory_get_usage();
require __DIR__ . '/src/A.php';
$a = memory_get_usage();
require_once 'src/../src/B.php';
$b = memory_get_usage();
echo 'memory ', $a - $before, ' ', $b - $a, \"\\n\";
show('after');
",
    );

    let without = fixture.php(Ext::Without, "run.php");
    let with = fixture.php(Ext::Map(&map, 10), "run.php");

    assert_eq!(without.code, Some(0), "{without:?}");
    assert_eq!(
        (without_pids(&with.stdout), with.code),
        (without_pids(&without.stdout), without.code)
    );
    assert_eq!(status(&with)["substituted"], 2, "{with:?}");
}

/// `/proc/<pid>` の pid を揃える。スレッド対応版の php では、realpath のキャッシュに、`/proc/self` を辿った
/// `/proc/<pid>` が入り、拡張の有無で別のプロセスになる。
fn without_pids(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("/proc/") {
        let (before, after) = rest.split_at(at + "/proc/".len());
        out.push_str(before);
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            out.push_str("<pid>");
        }
        rest = &after[digits..];
    }
    out.push_str(rest);
    out
}

/// 開けないファイルの読み込みの検査で使う、利用者の `file` の stream wrapper。`Failing::$how` が
/// `'open'` なら開くのに失敗し、`'throw'` なら開くときに、`'read'` なら読むときに例外を投げる。
const FAILING: &str = "<?php
final class Failing {
    public static string $how = 'open';
    public $context;
    public static function on(): void { stream_wrapper_unregister('file'); stream_wrapper_register('file', self::class); }
    public function stream_open(string $path, string $mode, int $options, ?string &$opened): bool {
        if (self::$how === 'throw') { throw new RuntimeException('open ' . basename($path)); }
        return self::$how !== 'open';
    }
    public function stream_read(int $n): string { throw new RuntimeException('read'); }
    public function stream_eof(): bool { return false; }
    public function stream_stat(): array { return []; }
    public function stream_set_option(int $o, int $a, ?int $b): bool { return false; }
    public function url_stat(string $p, int $f): array|false { stream_wrapper_restore('file'); $r = @stat($p); self::on(); return $r; }
}
";

/// 拡張はファイルを開かない(php が開いた後のハンドルを見るだけ)ので、ここに並べた開けない場合は、どれも
/// php 自身の処理で warning と error になる。対応表にあるディレクトリ、読めないファイル、利用者の wrapper が
/// 開くのに失敗する場合を含めて、それが拡張なしと同じであることを示す。
#[test]
fn files_that_cannot_be_opened_give_the_same_warnings_and_last_error_as_without_the_extension() {
    let fixture = Fixture::new();
    fixture.file("src/B.php", B_ORIGINAL);
    fixture.file("inst/B.php", B_INSTRUMENTED);
    fixture.file("src/U.php", B_ORIGINAL);
    fixture.file("inst/U.php", B_INSTRUMENTED);
    fs::create_dir_all(fixture.path("src/dir")).expect("ディレクトリを作れる");
    fixture.file("failing.php", FAILING);
    let map = fixture.map(&[
        ("src/B.php", "inst/B.php"),
        ("src/U.php", "inst/U.php"),
        ("src/dir", "inst/B.php"),
    ]);
    fs::set_permissions(
        fixture.path("src/U.php"),
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .expect("読めなくできる");
    let missing = "__DIR__ . '/src/missing.php'";
    let dir = "__DIR__ . '/src/dir'";
    let unreadable = "__DIR__ . '/src/U.php'";
    let mapped = "__DIR__ . '/src/B.php'";
    let cases = [
        format!("var_dump(include {missing});"),
        format!("var_dump(@include {missing});"),
        format!("var_dump(include_once {missing}, include_once {missing});"),
        format!("require {missing};"),
        format!("require_once {missing};"),
        format!("@require {missing};"),
        format!("var_dump(include {dir});"),
        format!("var_dump(include_once {dir});"),
        format!("require {dir};"),
        format!("var_dump(include {unreadable});"),
        format!("var_dump(@include_once {unreadable});"),
        format!("require_once {unreadable};"),
        "var_dump(include '');".to_owned(),
        "var_dump(include \"src/B.php\\0x\");".to_owned(),
        "var_dump(include str_repeat('long/', 1000) . 'B.php');".to_owned(),
        "var_dump(include 'http://localhost.invalid/B.php');".to_owned(),
        format!("set_error_handler(fn () => true);\nvar_dump(include {dir});"),
        format!(
            "set_error_handler(function ($n, $m) {{ throw new ErrorException($m); }});\ntry {{ include {dir}; }} catch (ErrorException $e) {{ echo get_class($e), ': ', $e->getMessage(), ' ', $e->getLine(), \"\\n\"; }}"
        ),
        format!(
            "set_error_handler(function ($n, $m, $f, $l) {{ echo $m, ' ', $l, ' ', json_encode(array_map(fn ($frame) => [$frame['function'], $frame['line'] ?? null], debug_backtrace())), \"\\n\"; return true; }});\nfunction load() {{ return include {unreadable}; }}\nvar_dump(load());"
        ),
        format!("error_reporting(0);\nvar_dump(include {dir}, include {unreadable});"),
        format!(
            "spl_autoload_register(function ($class) {{ include {dir}; }});\nvar_dump(class_exists('Missing'));"
        ),
        format!("require __DIR__ . '/failing.php';\nFailing::on();\nvar_dump(include {mapped});"),
        format!(
            "require __DIR__ . '/failing.php';\nFailing::$how = 'throw';\nFailing::on();\ntry {{ include {mapped}; }} catch (RuntimeException $e) {{ echo $e->getMessage(), \"\\n\"; }}"
        ),
        format!(
            "require __DIR__ . '/failing.php';\nFailing::$how = 'read';\nFailing::on();\ntry {{ include {mapped}; }} catch (RuntimeException $e) {{ echo $e->getMessage(), \"\\n\"; }}"
        ),
    ];
    for (number, case) in cases.iter().enumerate() {
        fixture.file(
            "run.php",
            &format!(
                "<?php\nregister_shutdown_function(function () {{ $last = error_get_last(); set_error_handler(null); @stream_wrapper_restore('file'); echo 'last ', json_encode($last, JSON_UNESCAPED_SLASHES), ' resources ', count(get_resources()), ' descriptors ', count(scandir('/proc/self/fd')), \"\\n\"; }});\n{case}\n"
            ),
        );

        let without = fixture.php(Ext::Without, "run.php");
        let with = without_wrapper_lines(fixture.php(Ext::Map(&map, 4), "run.php"));

        assert_eq!(with, without, "{number}: {case}");
    }
}

#[test]
fn eval_and_functions_that_read_the_source_see_the_original() {
    let (fixture, map) = fixture_with_b();
    script(
        &fixture,
        "$file = __DIR__ . '/src/B.php';
require $file;
echo b(), \"\\n\";
echo json_encode([file_get_contents($file), highlight_file($file, true), php_strip_whitespace($file), show_source($file, true)]), \"\\n\";
eval('function e() { return __FILE__ . \" \" . __LINE__; }');
echo e(), \"\\n\";
",
    );

    let without = fixture.php(Ext::Without, "run.php");
    let with = fixture.php(Ext::Map(&map, 4), "run.php");

    assert!(without.stdout.contains("return 'original';"), "{without:?}");
    assert_eq!(with.stdout, without.stdout);
    assert!(with.stderr.starts_with("hits 3\n"), "{with:?}");
}

/// 対応表に無い phar を 3 種類(圧縮なし、zip、gz 圧縮)作るスクリプト。読み込むと、中の `lib.php` が返す値を返す。
const MAKE_PHARS: &str = r#"<?php
// 対応表に無い phar を 3 種類作る: 圧縮なし、zip、gz 圧縮。読み込むと、中の lib.php が返す値を返す。
foreach (['plain', 'zip', 'gz'] as $name) {
    $base = __DIR__ . "/build-$name";
    $phar = new Phar("$base.phar");
    $phar['lib.php'] = "<?php return '$name ' . basename(__FILE__);\n";
    $built = "$base.phar";
    if ($name === 'zip') {
        $phar = $phar->convertToExecutable(Phar::ZIP, Phar::NONE, '.zip.phar');
        $built = "$base.zip.phar";
    }
    if ($name === 'gz') {
        $phar = $phar->compress(Phar::GZ);
        $built = "$base.phar.gz";
    }
    $phar->setStub("<?php Phar::mapPhar('$name.phar'); return include 'phar://$name.phar/lib.php'; __HALT_COMPILER();");
    unset($phar);
    rename($built, __DIR__ . "/$name.phar");
    @unlink("$base.phar");
}
"#;

#[test]
fn phars_not_in_the_map_load_as_without_the_extension_and_a_zip_phar_loaded_repeatedly_does_not_grow_memory()
 {
    let (fixture, map) = fixture_with_b();
    fixture.file("make.php", MAKE_PHARS);
    let made = fixture.php_with(
        Ext::Without,
        &["-d", "phar.readonly=0"],
        &[XDEBUG_OFF],
        "make.php",
    );
    assert_eq!(made.code, Some(0), "{made:?}");
    script(
        &fixture,
        "require __DIR__ . '/src/B.php';
foreach (['plain', 'zip', 'gz'] as $name) {
    var_dump(include __DIR__ . \"/$name.phar\");
}
$before = memory_get_usage();
for ($i = 0; $i < 300; $i++) {
    include __DIR__ . '/zip.phar';
}
echo 'grown ', memory_get_usage() - $before, ' resources ', count(get_resources()), \"\\n\";
",
    );

    let without = fixture.php(Ext::Without, "run.php");
    let with = fixture.php(Ext::Map(&map, 4), "run.php");

    assert!(
        without.stdout.contains("string(10) \"gz lib.php\""),
        "{without:?}"
    );
    assert!(without.stdout.contains("grown 0 "), "{without:?}");
    assert_eq!(with.stdout, without.stdout);
    assert!(with.stderr.starts_with("hits \n"), "{with:?}");
}

#[test]
fn a_mutation_worker_never_truncates_an_existing_record_store() {
    let (fixture, map) = fixture_with_b();
    let existing = fixture.file("hits", "previous records");
    script(&fixture, "echo 'ran';\n");
    let out = fixture.php_with(
        Ext::Map(&map, 4),
        &["-d", "ptest.mutate=1", "-d", "ptest.hits_file=hits"],
        &[XDEBUG_OFF],
        "run.php",
    );
    assert_eq!(fs::read(existing).unwrap(), b"previous records");
    assert!(!out.stdout.contains("ran"), "{out:?}");
    assert_ne!(out.code, Some(0), "{out:?}");
}

#[test]
fn an_unavailable_mutation_record_store_stops_before_the_script() {
    let (fixture, map) = fixture_with_b();
    script(&fixture, "echo 'ran';\n");
    let out = fixture.php_with(
        Ext::Map(&map, 4),
        &["-d", "ptest.mutate=1", "-d", "ptest.hits_file=."],
        &[XDEBUG_OFF],
        "run.php",
    );
    assert!(!out.stdout.contains("ran"), "{out:?}");
    assert_ne!(out.code, Some(0), "{out:?}");
}

#[test]
fn php_that_enables_opcache_on_the_cli_or_a_map_that_cannot_be_read_stops_before_the_script() {
    let (fixture, map) = fixture_with_b();
    fixture.file("broken", "not a map");
    script(&fixture, "echo 'ran', \"\\n\";\n");
    let missing = fixture.path("missing");
    let broken = fixture.path("broken");
    let cases: [(&str, Ext, &[&str]); 4] = [
        (
            "opcache",
            Ext::Map(&map, 4),
            &["-d", "opcache.enable_cli=1"],
        ),
        ("missing map", Ext::Map(&missing, 4), &[]),
        ("broken map", Ext::Map(&broken, 4), &[]),
        ("records", Ext::Map(&map, 4), &["-d", "ptest.records=-1"]),
    ];
    for (name, ext, args) in cases {
        let out = fixture.php_with(ext, args, &[XDEBUG_OFF], "run.php");

        assert!(!out.stdout.contains("ran"), "{name}: {out:?}");
        assert_ne!(out.code, Some(0), "{name}: {out:?}");
        assert!(
            format!("{}{}", out.stdout, out.stderr).contains("Unable to start ptest module"),
            "{name}: {out:?}"
        );
    }
}

#[test]
fn php_other_than_the_cli_stops_before_the_script() {
    let (fixture, map) = fixture_with_b();
    script(&fixture, "echo 'ran', \"\\n\";\n");
    let output = Command::new("php-cgi")
        .arg("-d")
        .arg(extension_setting())
        .arg("-d")
        .arg(format!("ptest.map={}", map.display()))
        .arg(fixture.path("run.php"))
        .env("XDEBUG_MODE", "off")
        .output();
    let Ok(output) = output else {
        eprintln!("php-cgi を起動できないので、この検査を飛ばした");
        return;
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("ran"), "{output:?}");
    assert_ne!(output.status.code(), Some(0), "{output:?}");
}

/// 何度も読み込める計装の対象 `src/R.php`。元は 1 を、計装済みコード(の代わりに置いた別の内容)は 2 を返す。
/// 関数を含めない: php は、関数を含むファイルをコンパイルするたびに、拡張の有無に関わらずメモリを増やす。
const R_ORIGINAL: &str = "<?php\nreturn 1;\n";
const R_INSTRUMENTED: &str = "<?php\nreturn 2;\n";

/// `src/R.php` と、その計装済みコードと、対応表を置く。
fn fixture_with_r() -> (Fixture, PathBuf) {
    let fixture = Fixture::new();
    fixture.file("src/R.php", R_ORIGINAL);
    fixture.file("inst/R.php", R_INSTRUMENTED);
    let map = fixture.map(&[("src/R.php", "inst/R.php")]);
    (fixture, map)
}

#[test]
fn including_a_substituted_file_a_hundred_thousand_times_does_not_grow_memory() {
    let (fixture, map) = fixture_with_r();
    script(
        &fixture,
        "function rss(): int { preg_match('/VmRSS:\\s+(\\d+)/', file_get_contents('/proc/self/status'), $m); return (int) $m[1]; }
$sum = 0;
for ($i = 0; $i < 1000; $i++) { $sum += include __DIR__ . '/src/R.php'; }
$memory = memory_get_usage();
$rss = rss();
for ($i = 0; $i < 99000; $i++) { $sum += include __DIR__ . '/src/R.php'; }
echo $sum, ' ', memory_get_usage() - $memory, ' ', rss() - $rss, \"\\n\";
",
    );
    let no_pcov = ["-d", "pcov.enabled=0"];

    let without = fixture.php_with(Ext::Without, &no_pcov, &[XDEBUG_OFF], "run.php");
    let with = fixture.php_with(Ext::Map(&map, 4), &no_pcov, &[XDEBUG_OFF], "run.php");

    // 合計、php のメモリの増分(バイト)、RSS の増分(KB)。malloc で確保したものは RSS で見る。
    let numbers = |out: &Out| -> Vec<i64> {
        out.stdout
            .split_whitespace()
            .map(|n| n.parse().unwrap_or_else(|_| panic!("{out:?}")))
            .collect()
    };
    let without_numbers = numbers(&without);
    let with_numbers = numbers(&with);
    assert_eq!((without_numbers[0], with_numbers[0]), (100_000, 200_000));
    assert!(without_numbers[1] < 1024, "{without:?}");
    assert_eq!(with_numbers[1], without_numbers[1], "{with:?}");
    assert!(with_numbers[2] < 1024, "{with:?} {without:?}");
    assert_eq!(status(&with)["substituted"], 100_000);
}

#[test]
fn substituting_a_thousand_times_with_the_system_allocator_does_not_crash() {
    let (fixture, map) = fixture_with_r();
    script(
        &fixture,
        "$sum = 0;
for ($i = 0; $i < 1000; $i++) { $sum += include __DIR__ . '/src/R.php'; }
echo $sum, \"\\n\";
",
    );

    let out = fixture.php_with(
        Ext::Map(&map, 4),
        &[],
        &[XDEBUG_OFF, ("USE_ZEND_ALLOC", "0")],
        "run.php",
    );

    assert_eq!(out.code, Some(0), "{out:?}");
    assert_eq!(out.stdout, "2000\n");
    assert_eq!(status(&out)["substituted"], 1000);
}

#[test]
fn with_xdebug_loaded_the_substituted_run_prints_what_xdebug_alone_prints() {
    let loaded = Command::new("php")
        .env("XDEBUG_MODE", "develop")
        .args(["-r", "echo extension_loaded('xdebug') ? 'yes' : 'no';"])
        .output()
        .expect("php を起動できる");
    if loaded.stdout != b"yes" {
        eprintln!("php に Xdebug が入っていないので、この検査を飛ばした");
        return;
    }
    let (fixture, map) = fixture_with_a();
    fixture.file(
        "run.php",
        &format!(
            "<?php\n{SHOW_HITS}require __DIR__ . '/src/A.php';
$a = new S\\A;
var_dump($a->where(), xdebug_info('mode'));
try {{ $a->fail(); }} catch (RuntimeException $e) {{ echo $e->getFile(), ':', $e->getLine(), \"\\n\", $e->getTraceAsString(), \"\\n\"; }}
include __DIR__ . '/src/missing.php';
$a->fail();
"
        ),
    );
    let output_dir = format!("xdebug.output_dir={}", fixture.root().display());

    for mode in ["off", "develop", "coverage", "debug", "trace", "profile"] {
        let env = [("XDEBUG_MODE", mode)];
        let alone = fixture.php_with(Ext::Without, &["-d", &output_dir], &env, "run.php");
        let with = fixture.php_with(Ext::Map(&map, 10), &["-d", &output_dir], &env, "run.php");

        assert!(
            alone.stdout.contains("Uncaught RuntimeException"),
            "{mode}: {alone:?}"
        );
        assert_eq!(
            without_times(&with.stdout),
            without_times(&alone.stdout),
            "{mode}"
        );
        assert_eq!(with.code, alone.code, "{mode}");
        assert!(with.stderr.starts_with("hits 5,8,9\n"), "{mode}: {with:?}");
    }
}

/// Xdebug の呼び出しの履歴(`Call Stack:`)の行から、時刻とメモリの使用量の欄を除く。時刻は実行ごとに
/// 変わり、メモリの使用量は、通過記録の置き場とクラスの分だけ拡張の有無で違う(仕様のテストから見える違い)。
fn without_times(text: &str) -> String {
    text.lines()
        .map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let is_frame = fields.len() > 3
                && fields[0].contains('.')
                && fields[0].parse::<f64>().is_ok()
                && fields[1].parse::<u64>().is_ok();
            if is_frame {
                fields[2..].join(" ")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn extension_reports_the_version_written_in_its_header() {
    let header =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ext/php_ptest.h"))
            .expect("ヘッダを読める");
    let version = header
        .lines()
        .find_map(|line| line.strip_prefix("#define PHP_PTEST_VERSION "))
        .expect("バージョンの行がある")
        .trim_matches('"');
    let fixture = Fixture::new();
    fixture.file("run.php", "<?php\necho phpversion('ptest');\n");

    let out = fixture.php(Ext::Loaded, "run.php");

    assert_eq!(out.stdout, version);
}

#[test]
fn calls_into_instrumented_code_do_not_grow_memory() {
    let (fixture, map) = fixture_with_a();
    script(
        &fixture,
        "require __DIR__ . '/src/A.php';
$a = new S\\A;
$before = memory_get_usage();
$a->where();
$a->where();
echo memory_get_usage() - $before, \"\\n\";
",
    );

    let without = fixture.php(Ext::Without, "run.php");
    let with = fixture.php(Ext::Map(&map, 10), "run.php");

    assert_eq!(with.stdout, without.stdout);
    assert!(with.stderr.starts_with("hits 5\n"), "{with:?}");
}

#[test]
fn file_of_the_map_loaded_by_a_name_relative_to_the_working_directory_is_substituted() {
    for load in ["include", "require", "include_once", "require_once"] {
        let (fixture, map) = fixture_with_b();
        script(
            &fixture,
            &format!(
                "chdir(__DIR__);\nset_include_path('/nonexistent');\n{load} 'src/B.php';\necho b(), \"\\n\";\n"
            ),
        );
        fixture.file(
            "other/run.php",
            &fs::read_to_string(fixture.path("run.php"))
                .expect("読める")
                .replace("chdir(__DIR__)", "chdir(dirname(__DIR__))"),
        );

        let out = fixture.php(Ext::Map(&map, 4), "other/run.php");

        assert_eq!(out.stdout, "original\n", "{load}: {out:?}");
        assert!(out.stderr.starts_with("hits 3\n"), "{load}: {out:?}");
        assert_eq!(status(&out)["substituted"], 1, "{load}");
    }
}

/// 名前が `vfs://root/` の下にある 2 つのファイルを返す利用者の stream wrapper。呼ばれた順に記録する。
const VFS: &str = "<?php
final class Vfs {
    public static array $log = [];
    public $context;
    private int $at = 0;
    private string $code = '';
    const FILES = ['vfs://root/a.php' => \"<?php include 'b.php'; return 'a';\\n\", 'vfs://root/b.php' => \"<?php return 'b';\\n\"];
    public function url_stat(string $p, int $f): array|false { self::$log[] = \"stat $p\"; return isset(self::FILES[$p]) ? ['size' => strlen(self::FILES[$p]), 'mode' => 0100644] : false; }
    public function stream_open($path, $mode, $options, &$opened): bool { self::$log[] = \"open $path\"; if (!isset(self::FILES[$path])) { return false; } $this->code = self::FILES[$path]; return true; }
    public function stream_read(int $n): string { $r = substr($this->code, $this->at, $n); $this->at += strlen($r); return $r; }
    public function stream_eof(): bool { return $this->at >= strlen($this->code); }
    public function stream_stat(): array { return ['size' => strlen($this->code)]; }
    public function stream_set_option($o, $a, $b): bool { return false; }
}
stream_wrapper_register('vfs', Vfs::class);
";

#[test]
fn script_loaded_through_a_stream_wrapper_of_the_user_that_includes_a_relative_name_calls_the_wrapper_as_without_the_extension()
 {
    let (fixture, map) = fixture_with_b();
    fixture.file("vfs.php", VFS);
    script(
        &fixture,
        "require __DIR__ . '/vfs.php';\nvar_dump(include 'vfs://root/a.php');\necho json_encode(Vfs::$log, JSON_UNESCAPED_SLASHES), \"\\n\";\n",
    );

    let without = fixture.php(Ext::Without, "run.php");
    let with = fixture.php(Ext::Map(&map, 4), "run.php");

    assert!(
        without.stdout.contains("stat vfs://root/b.php"),
        "{without:?}"
    );
    assert_eq!(with.stdout, without.stdout);
}

#[test]
fn file_that_a_stream_wrapper_in_the_include_path_has_wins_over_a_file_of_the_map_as_without_the_extension()
 {
    let (fixture, map) = fixture_with_b();
    script(
        &fixture,
        "final class Mem {
    public static int $calls = 0;
    public $context;
    private int $at = 0;
    const CODE = \"<?php function b() { return 'from wrapper'; }\\n\";
    public function url_stat(string $p, int $f): array|false { self::$calls++; return str_ends_with($p, 'B.php') ? ['size' => strlen(self::CODE), 'mode' => 0100644] : false; }
    public function stream_open($path, $mode, $options, &$opened): bool { self::$calls++; return true; }
    public function stream_read(int $n): string { $r = substr(self::CODE, $this->at, $n); $this->at += strlen($r); return $r; }
    public function stream_eof(): bool { return $this->at >= strlen(self::CODE); }
    public function stream_stat(): array { return ['size' => strlen(self::CODE)]; }
    public function stream_set_option($o, $a, $b): bool { return false; }
}
stream_wrapper_register('mem', Mem::class);
set_include_path('mem://x' . PATH_SEPARATOR . __DIR__ . '/src');
include 'B.php';
$cache = array_keys(realpath_cache_get());
sort($cache);
echo b(), ' ', Mem::$calls, ' ', json_encode($cache, JSON_UNESCAPED_SLASHES), \"\\n\";
",
    );

    let without = fixture.php(Ext::Without, "run.php");
    let with = fixture.php(Ext::Map(&map, 4), "run.php");

    assert!(without.stdout.starts_with("from wrapper "), "{without:?}");
    assert_eq!(with.stdout, without.stdout);
    for reason in ["wrapper", "changed", "unreadable", "mismatch"] {
        assert_eq!(skipped(&with, reason), (0, None), "{reason}: {with:?}");
    }
}

#[test]
fn file_of_the_map_run_as_the_script_itself_is_substituted() {
    let fixture = Fixture::new();
    fixture.file(
        "src/B.php",
        &format!("<?php\n{SHOW_HITS}{SHOW_STATUS}function b() {{\n    return 'original';\n}}\necho b(), \"\\n\";\n"),
    );
    fixture.file(
        "inst/B.php",
        &format!("<?php\n{SHOW_HITS}{SHOW_STATUS}function b() {{\n    \\Ptest\\Internal\\Coverage::$hits[5]=1;return 'original';\n}}\necho b(), \"\\n\";\n"),
    );
    let map = fixture.map(&[("src/B.php", "inst/B.php")]);

    let out = fixture.php(Ext::Map(&map, 8), "src/B.php");

    assert_eq!(out.stdout, "original\n", "{out:?}");
    assert!(out.stderr.starts_with("hits 5\n"), "{out:?}");
    assert_eq!(status(&out)["substituted"], 1);
}

#[test]
fn record_store_longer_than_the_extension_accepts_stops_with_its_own_message() {
    let (fixture, map) = fixture_with_b();
    script(&fixture, "echo 'ran', \"\\n\";\n");

    let out = fixture.php(Ext::Map(&map, 1 << 31), "run.php");

    assert!(!out.stdout.contains("ran"), "{out:?}");
    assert!(
        format!("{}{}", out.stdout, out.stderr).contains("ptest: ptest.records"),
        "{out:?}"
    );
}

#[test]
fn substituting_a_large_file_many_times_does_not_grow_the_memory_of_the_process() {
    let fixture = Fixture::new();
    let padding = "x".repeat(64 * 1024);
    fixture.file("src/L.php", &format!("<?php\n/* {padding} */\nreturn 1;\n"));
    fixture.file(
        "inst/L.php",
        &format!("<?php\n/* {padding} */\nreturn 2;\n"),
    );
    let map = fixture.map(&[("src/L.php", "inst/L.php")]);
    script(
        &fixture,
        "function rss(): int { preg_match('/VmRSS:\\s+(\\d+)/', file_get_contents('/proc/self/status'), $m); return (int) $m[1]; }
$sum = 0;
for ($i = 0; $i < 100; $i++) { $sum += include __DIR__ . '/src/L.php'; }
$rss = rss();
for ($i = 0; $i < 4900; $i++) { $sum += include __DIR__ . '/src/L.php'; }
echo $sum, ' ', rss() - $rss, \"\\n\";
",
    );

    let out = fixture.php_with(
        Ext::Map(&map, 4),
        &["-d", "pcov.enabled=0"],
        &[XDEBUG_OFF],
        "run.php",
    );

    let numbers: Vec<i64> = out
        .stdout
        .split_whitespace()
        .map(|n| n.parse().unwrap_or_else(|_| panic!("{out:?}")))
        .collect();
    assert_eq!(numbers[0], 10_000, "{out:?}");
    assert!(numbers[1] < 1024, "RSS の増分(KB): {out:?}");
}

/// `src/B.php`(対応表にある)と同じ名前の、対応表に無い `other/B.php` を置き、include_path を `other`、
/// 作業ディレクトリを `src` にして `B.php` を読み込む。php が開くのは `other/B.php` である。
fn other_b_found_through_the_include_path(load: &str) -> (Out, Out) {
    let (fixture, map) = fixture_with_b();
    fixture.file(
        "other/B.php",
        "<?php\nfunction b() {\n    return 'other';\n}\n",
    );
    script(
        &fixture,
        &format!(
            "require __DIR__ . '/wrap.php';\nset_include_path(__DIR__ . '/other');\nchdir(__DIR__ . '/src');\n{load}\necho b(), ' ', Wrap::$calls, \"\\n\";\n"
        ),
    );
    (
        fixture.php(Ext::Without, "run.php"),
        fixture.php(Ext::Map(&map, 4), "run.php"),
    )
}

#[test]
fn file_outside_the_map_read_through_a_wrapper_of_the_user_is_not_counted_against_a_file_of_the_map_with_the_same_relative_name()
 {
    let (without, with) =
        other_b_found_through_the_include_path("Wrap::on();\ninclude 'B.php';\nWrap::off();");

    assert!(without.stdout.starts_with("other "), "{without:?}");
    assert_eq!(with.stdout, without.stdout);
    for reason in ["wrapper", "changed", "unreadable", "mismatch"] {
        assert_eq!(skipped(&with, reason), (0, None), "{reason}: {with:?}");
    }
}

#[test]
fn file_outside_the_map_read_through_a_filter_with_a_relative_resource_is_not_counted_against_a_file_of_the_map()
 {
    let (without, with) = other_b_found_through_the_include_path(
        "include 'php://filter/read=string.tolower/resource=B.php';",
    );

    assert!(without.stdout.starts_with("other "), "{without:?}");
    assert_eq!(with.stdout, without.stdout);
    for reason in ["wrapper", "changed", "unreadable", "mismatch"] {
        assert_eq!(skipped(&with, reason), (0, None), "{reason}: {with:?}");
    }
}

#[test]
fn file_of_the_map_read_through_a_wrapper_of_the_user_is_counted_however_it_is_named() {
    let cases = [
        (
            "include path",
            "set_include_path(__DIR__ . '/src');\nchdir('/');\nWrap::on();\ninclude 'B.php';",
        ),
        ("symlink", "Wrap::on();\ninclude __DIR__ . '/link/B.php';"),
        (
            "working directory",
            "chdir(__DIR__);\nset_include_path('/nonexistent');\nWrap::on();\ninclude 'src/B.php';",
        ),
    ];
    for (name, load) in cases {
        let (fixture, map) = fixture_with_b();
        std::os::unix::fs::symlink(fixture.path("src"), fixture.path("link"))
            .expect("リンクを作れる");
        script(
            &fixture,
            &format!("require __DIR__ . '/wrap.php';\n{load}\nWrap::off();\necho b(), \"\\n\";\n"),
        );

        let out = fixture.php(Ext::Map(&map, 4), "run.php");

        assert_eq!(out.stdout, "original\n", "{name}: {out:?}");
        assert_eq!(
            skipped(&out, "wrapper"),
            (1, Some(fixture.path("src/B.php").display().to_string())),
            "{name}"
        );
    }
}

#[test]
fn file_of_the_map_set_as_the_auto_append_file_is_substituted() {
    let fixture = Fixture::new();
    fixture.file(
        "run.php",
        &format!("<?php\n{SHOW_HITS}echo 'run', \"\\n\";\n"),
    );
    fixture.file(
        "src/A.php",
        &A_ORIGINAL.replace(
            "}\n}\n",
            "}\n}\nvar_dump((new A)->where(), get_included_files());\n",
        ),
    );
    fixture.file(
        "inst/A.php",
        &A_INSTRUMENTED.replace(
            "}\n}\n",
            "}\n}\nvar_dump((new A)->where(), get_included_files());\n",
        ),
    );
    let map = fixture.map(&[("src/A.php", "inst/A.php")]);
    let append = format!("auto_append_file={}", fixture.path("src/A.php").display());

    let without = fixture.php_with(Ext::Without, &["-d", &append], &[XDEBUG_OFF], "run.php");
    let with = fixture.php_with(
        Ext::Map(&map, 10),
        &["-d", &append],
        &[XDEBUG_OFF],
        "run.php",
    );

    assert!(without.stdout.contains("src/A.php"), "{without:?}");
    assert_eq!(with.stdout, without.stdout);
    assert!(with.stderr.starts_with("hits 5\n"), "{with:?}");
}

/// 計装済みのコードを使えなかったときに、拡張が標準エラー出力に書く行。
fn unavailable_line(reason: &str, original: &Path) -> String {
    let original = original.display().to_string();
    format!(
        "ptest-extension: unavailable {reason} {}:{original}\n",
        original.len()
    )
}

/// 拡張が php を止めたこと: 終了コード 255、fatal error の説明に元のファイル、標準エラー出力に1行。
fn assert_stopped_by_the_extension(out: &Out, reason: &str, original: &Path, name: &str) {
    assert_eq!(out.code, Some(255), "{name}: {out:?}");
    let all = format!("{}{}", out.stdout, out.stderr);
    assert!(
        all.contains(&format!(
            "ptest: the instrumented code of {} cannot be used",
            original.display()
        )),
        "{name}: {out:?}"
    );
    assert!(
        out.stderr.contains(&unavailable_line(reason, original)),
        "{name}: {out:?}"
    );
}

#[test]
fn instrumented_code_missing_or_not_as_written_stops_php_before_any_of_the_file_runs() {
    /// 計装済みコードの置き換え方。
    enum Damage {
        Remove,
        Directory,
        Write(String),
    }
    let cases = [
        ("missing", Damage::Remove, "unreadable"),
        ("directory", Damage::Directory, "unreadable"),
        ("empty", Damage::Write(String::new()), "mismatch"),
        (
            "truncated",
            Damage::Write(B_INSTRUMENTED[..30].to_owned()),
            "mismatch",
        ),
        (
            "different",
            Damage::Write(B_INSTRUMENTED.replace("[3]", "[2]")),
            "mismatch",
        ),
    ];
    for (name, damage, reason) in cases {
        let (fixture, map) = fixture_with_b();
        let instrumented = fixture.path("inst/B.php");
        match damage {
            Damage::Remove => fs::remove_file(&instrumented).expect("消せる"),
            Damage::Directory => {
                fs::remove_file(&instrumented).expect("消せる");
                fs::create_dir(&instrumented).expect("ディレクトリを作れる");
            }
            Damage::Write(text) => fs::write(&instrumented, text).expect("書ける"),
        }
        fixture.file(
            "run.php",
            "<?php\necho \"before\\n\";\nrequire __DIR__ . '/src/B.php';\necho b(), \"\\n\";\n",
        );

        let out = fixture.php(Ext::Map(&map, 4), "run.php");

        assert_stopped_by_the_extension(&out, reason, &fixture.path("src/B.php"), name);
        assert!(out.stdout.starts_with("before\n"), "{name}: {out:?}");
        assert!(!out.stdout.contains("original"), "{name}: {out:?}");
    }
}

#[test]
fn instrumented_code_that_cannot_be_opened_for_lack_of_descriptors_stops_php() {
    let (fixture, map) = fixture_with_b();
    fixture.file(
        "run.php",
        "<?php\n$handles = [];\nwhile (($handle = @fopen('/dev/null', 'r')) !== false) { $handles[] = $handle; }\narray_pop($handles);\ninclude __DIR__ . '/src/B.php';\necho b(), \"\\n\";\n",
    );

    let out = fixture.php_in_shell("ulimit -n 40 &&", Ext::Map(&map, 4), "run.php");

    assert_stopped_by_the_extension(
        &out,
        "unreadable",
        &fixture.path("src/B.php"),
        "descriptors",
    );
    assert!(!out.stdout.contains("original"), "{out:?}");
}

#[test]
fn instrumented_path_that_is_a_fifo_stops_php_without_waiting() {
    let (fixture, map) = fixture_with_b();
    let instrumented = fixture.path("inst/B.php");
    fs::remove_file(&instrumented).expect("消せる");
    let made = Command::new("mkfifo")
        .arg(&instrumented)
        .status()
        .expect("mkfifo を起動できる");
    assert!(made.success());
    fixture.file(
        "run.php",
        "<?php\nrequire __DIR__ . '/src/B.php';\necho b(), \"\\n\";\n",
    );

    let out = fixture.php_in_shell("timeout 20", Ext::Map(&map, 4), "run.php");

    assert_stopped_by_the_extension(&out, "unreadable", &fixture.path("src/B.php"), "fifo");
}

#[test]
fn stop_for_unusable_instrumented_code_cannot_be_caught_hidden_or_turned_into_success() {
    let (fixture, map) = fixture_with_b();
    fs::remove_file(fixture.path("inst/B.php")).expect("消せる");
    fixture.file("src/outer.php", "<?php\ninclude_once __DIR__ . '/B.php';\n");
    fixture.file(
        "run.php",
        "<?php\n\
         set_error_handler(function () { echo \"handler\\n\"; return true; });\n\
         register_shutdown_function(function () { echo 'shutdown ', json_encode(error_get_last()['type'] ?? null), \"\\n\"; });\n\
         try {\n\
             require __DIR__ . '/src/outer.php';\n\
         } catch (\\Throwable $e) {\n\
             echo \"caught\\n\";\n\
         }\n\
         echo \"after\\n\";\n",
    );

    let out = fixture.php_with(
        Ext::Map(&map, 4),
        &["-d", "display_errors=0", "-d", "log_errors=0"],
        &[XDEBUG_OFF],
        "run.php",
    );

    assert_eq!(out.code, Some(255), "{out:?}");
    // shutdown 関数は動く。error_get_last() は E_ERROR(1)
    assert_eq!(out.stdout, "shutdown 1\n", "{out:?}");
    assert_eq!(
        out.stderr,
        unavailable_line("unreadable", &fixture.path("src/B.php"))
    );
}

#[test]
fn script_of_the_map_and_a_forked_child_stop_where_the_instrumented_code_cannot_be_used() {
    let (fixture, map) = fixture_with_b();
    fs::remove_file(fixture.path("inst/B.php")).expect("消せる");
    fixture.file(
        "run.php",
        "<?php\n$pid = pcntl_fork();\nif ($pid === 0) { require __DIR__ . '/src/B.php'; echo \"child ran\\n\"; exit(0); }\npcntl_waitpid($pid, $status);\necho 'child ', pcntl_wexitstatus($status), \"\\n\";\n",
    );

    let forked = fixture.php(Ext::Map(&map, 4), "run.php");
    let script = fixture.php(Ext::Map(&map, 4), "src/B.php");

    assert_eq!(forked.code, Some(0), "{forked:?}");
    assert!(forked.stdout.ends_with("child 255\n"), "{forked:?}");
    assert!(!forked.stdout.contains("child ran"), "{forked:?}");
    assert!(
        forked
            .stderr
            .contains(&unavailable_line("unreadable", &fixture.path("src/B.php"))),
        "{forked:?}"
    );
    assert_stopped_by_the_extension(&script, "unreadable", &fixture.path("src/B.php"), "script");
}

#[test]
fn line_on_stderr_is_written_only_while_stderr_is_still_a_pipe() {
    let (fixture, map) = fixture_with_b();
    fs::remove_file(fixture.path("inst/B.php")).expect("消せる");
    fixture.file("run.php", "<?php\nrequire __DIR__ . '/src/B.php';\n");

    let out = fixture.php_in_shell("exec 2>stderr.txt;", Ext::Map(&map, 4), "run.php");

    assert_eq!(out.code, Some(255), "{out:?}");
    let written = fs::read_to_string(fixture.path("stderr.txt")).expect("読める");
    assert!(!written.contains("ptest-extension:"), "{written}");
}

#[test]
fn stop_for_unusable_instrumented_code_ends_php_cleanly_with_the_system_allocator() {
    let (fixture, map) = fixture_with_b();
    fs::remove_file(fixture.path("inst/B.php")).expect("消せる");
    fixture.file("src/outer.php", "<?php\nrequire_once __DIR__ . '/B.php';\n");
    fixture.file(
        "run.php",
        "<?php\nfor ($i = 0; $i < 3; $i++) { echo $i; }\ninclude __DIR__ . '/src/outer.php';\n",
    );

    let out = fixture.php_with(
        Ext::Map(&map, 4),
        &[],
        &[XDEBUG_OFF, ("USE_ZEND_ALLOC", "0")],
        "run.php",
    );

    assert_stopped_by_the_extension(
        &out,
        "unreadable",
        &fixture.path("src/B.php"),
        "USE_ZEND_ALLOC=0",
    );
}

#[test]
fn first_read_through_a_wrapper_or_filter_in_a_process_is_told_on_stderr_once() {
    let fixture = Fixture::new();
    let text = "<?php\nreturn 'W';\n";
    for name in ["W", "V"] {
        fixture.file(&format!("src/{name}.php"), text);
        fixture.file(&format!("inst/{name}.php"), text);
    }
    let map = fixture.map(&[("src/W.php", "inst/W.php"), ("src/V.php", "inst/V.php")]);
    fixture.file(
        "run.php",
        "<?php\n\
         echo include __DIR__ . '/src/W.php';\n\
         echo include 'php://filter/read=string.tolower/resource=' . __DIR__ . '/src/W.php';\n\
         echo include 'php://filter/read=string.tolower/resource=' . __DIR__ . '/src/V.php', \"\\n\";\n",
    );
    let quiet = fixture.php(Ext::Map(&map, 4), "run.php");
    let w = fixture.path("src/W.php").display().to_string();

    let out = fixture.php(Ext::Map(&map, 4), "run.php");
    let redirected = fixture.php_in_shell("exec 2>stderr.txt;", Ext::Map(&map, 4), "run.php");

    assert_eq!(out.stdout, "Www\n", "{out:?}");
    assert_eq!(
        out.stderr,
        format!("ptest-extension: wrapper {}:{w}\n", w.len()),
        "{quiet:?}"
    );
    assert_eq!(redirected.stdout, out.stdout);
    let written = fs::read_to_string(fixture.path("stderr.txt")).expect("読める");
    assert!(!written.contains("ptest-extension:"), "{written}");
}

/// 拡張が標準エラー出力に書いた、wrapper かフィルタを通した読み込みの行を除いたもの(ptest は、その行を取り除いて
/// 読む)。
fn without_wrapper_lines(out: Out) -> Out {
    Out {
        stderr: out
            .stderr
            .split_inclusive('\n')
            .filter(|line| !line.starts_with("ptest-extension: wrapper "))
            .collect(),
        ..out
    }
}

/// 内容をそのまま渡す、利用者の `file` の stream wrapper(`Pass::on()` で差し替える)。開いたパスを返さない。
const PASS: &str = "final class Pass {
    public $context; private $h;
    public static function on(): void { stream_wrapper_unregister('file'); stream_wrapper_register('file', self::class); }
    public static function off(): void { stream_wrapper_restore('file'); }
    public function stream_open($p, $m, $o, &$op): bool { self::off(); $this->h = @fopen($p, $m); self::on(); return (bool) $this->h; }
    public function stream_read(int $n) { return fread($this->h, $n); }
    public function stream_eof(): bool { return feof($this->h); }
    public function stream_stat() { return fstat($this->h); }
    public function stream_set_option($o, $a, $b): bool { return false; }
    public function stream_close(): void { fclose($this->h); }
    public function url_stat($p, $f) { self::off(); $r = @stat($p); self::on(); return $r; }
}
";

#[test]
fn relative_names_are_told_as_wrapper_reads_only_when_php_left_them_to_the_working_directory() {
    let fixture = Fixture::new();
    fixture.file("src/B.php", "<?php\nreturn 'mapped';\n");
    fixture.file("inst/B.php", "<?php\nreturn 'mapped';\n");
    fixture.file("other/B.php", "<?php\nreturn 'other';\n");
    let map = fixture.map(&[("src/B.php", "inst/B.php")]);
    let root = fixture.root().display().to_string();
    let original = fixture.path("src/B.php");
    let told = format!(
        "ptest-extension: wrapper {}:{}\n",
        original.display().to_string().len(),
        original.display()
    );
    let cases = [
        // php は名前を解決できず、wrapper は作業ディレクトリからの相対パスで対応表のファイルを開く
        (
            "working directory",
            format!(
                "chdir('{root}'); set_include_path('/nonexistent'); Pass::on(); $v = include 'src/B.php'; Pass::off();"
            ),
            "mapped",
            1,
        ),
        // include_path の別のファイルが開かれる(作業ディレクトリの同じ名前は対応表にある)
        (
            "include_path elsewhere",
            format!(
                "set_include_path('{root}/other'); chdir('{root}/src'); Pass::on(); $v = include 'B.php'; Pass::off();"
            ),
            "other",
            0,
        ),
        (
            "relative resource of a filter",
            format!(
                "set_include_path('{root}/other'); chdir('{root}/src'); $v = include 'php://filter/read=string.tolower/resource=B.php';"
            ),
            "other",
            0,
        ),
        (
            "absolute resource of a filter",
            format!("$v = include 'php://filter/read=string.tolower/resource={root}/src/B.php';"),
            "mapped",
            1,
        ),
    ];
    for (name, load, value, count) in cases {
        // スクリプトは別のディレクトリに置く(php は、スクリプトのディレクトリからの相対パスとしても探すため)
        fixture.file(
            "probe/run.php",
            &format!(
                "<?php\n{PASS}{load}\necho $v, ' ', \\Ptest\\Internal\\Coverage::status()['skipped']['wrapper']['count'], \"\\n\";\n"
            ),
        );

        let out = fixture.php(Ext::Map(&map, 4), "probe/run.php");

        assert_eq!(out.stdout, format!("{value} {count}\n"), "{name}: {out:?}");
        let expected = if count == 1 {
            told.clone()
        } else {
            String::new()
        };
        assert_eq!(out.stderr, expected, "{name}: {out:?}");
    }
}

#[test]
fn read_through_a_wrapper_is_told_later_in_the_process_when_stderr_could_not_take_the_line_at_first()
 {
    let fixture = Fixture::new();
    fixture.file("src/W.php", "<?php\nreturn 'W';\n");
    fixture.file("inst/W.php", "<?php\nreturn 'W';\n");
    let map = fixture.map(&[("src/W.php", "inst/W.php")]);
    let filtered = format!(
        "'php://filter/read=string.tolower/resource={}'",
        fixture.path("src/W.php").display()
    );
    // 最初の読み込みのときは、標準エラー出力(fd 2)がパイプでない。その後、fd 2 を FIFO にして読み込み直す
    fixture.file(
        "run.php",
        &format!(
            "<?php\n\
             fclose(STDERR);\n\
             $null = fopen('/dev/null', 'w');\n\
             include {filtered};\n\
             fclose($null);\n\
             posix_mkfifo(__DIR__ . '/fifo', 0600);\n\
             $fifo = fopen(__DIR__ . '/fifo', 'r+');\n\
             include {filtered};\n\
             stream_set_blocking($fifo, false);\n\
             echo fread($fifo, 4096);\n"
        ),
    );

    let out = fixture.php(Ext::Map(&map, 4), "run.php");

    let w = fixture.path("src/W.php").display().to_string();
    assert_eq!(
        out.stdout,
        format!("ptest-extension: wrapper {}:{w}\n", w.len()),
        "{out:?}"
    );
}
