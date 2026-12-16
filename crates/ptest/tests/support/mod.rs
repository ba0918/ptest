//! 検査のために、ptest の拡張(リポジトリの `ext/`)を `cc` で 1 回ビルドする補助。
//!
//! php のヘッダの場所は `php-config --includes` で得る。`php-config` のコマンドは環境変数
//! `PTEST_PHP_CONFIG` で指定でき、無ければ `PATH` の `php-config` を使う。`cc` か `php-config` が
//! 使えなければ、足りないものを示して検査を失敗させる(黙って飛ばさない)。

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// ビルドした拡張のパス。検査のプロセスの中で最初に呼んだときにビルドする。
pub fn extension() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        build(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ext"),
            "ptest-ext",
        )
    })
}

/// `ext` のソースをビルドして、`CARGO_TARGET_TMPDIR` の下の `name` のディレクトリに置く。
pub fn build(ext: &Path, name: &str) -> PathBuf {
    let php_config =
        std::env::var_os("PTEST_PHP_CONFIG").unwrap_or_else(|| OsString::from("php-config"));
    let output = Command::new(&php_config)
        .arg("--includes")
        .output()
        .unwrap_or_else(|e| {
            panic!(
                "php のヘッダの場所を調べる {} を実行できない({e})。環境変数 PTEST_PHP_CONFIG に php-config のパスを指定する",
                php_config.to_string_lossy()
            )
        });
    assert!(
        output.status.success(),
        "{} --includes が失敗した: {}",
        php_config.to_string_lossy(),
        String::from_utf8_lossy(&output.stderr)
    );
    let includes = String::from_utf8(output.stdout).expect("php-config の出力は UTF-8");

    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::create_dir_all(&dir).expect("ビルドの置き場を作れる");
    // 他の検査のプロセスが同時にビルドしても、読み込み中のものを壊さないように、別の名前で作ってから置き換える。
    let partial = dir.join(format!("ptest.so.{}", std::process::id()));
    let built = dir.join("ptest.so");
    let output = Command::new("cc")
        .args([
            "-shared",
            "-fPIC",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-DCOMPILE_DL_PTEST=1",
            "-DZEND_COMPILE_DL_EXT=1",
        ])
        .args(includes.split_whitespace())
        .arg("-o")
        .arg(&partial)
        .arg(ext.join("ptest.c"))
        .output()
        .unwrap_or_else(|e| panic!("拡張をビルドする cc を実行できない: {e}"));
    assert!(
        output.status.success(),
        "拡張のビルドが失敗した:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::rename(&partial, &built).expect("ビルドしたものを置ける");
    built
}
