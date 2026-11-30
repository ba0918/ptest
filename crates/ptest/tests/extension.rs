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
