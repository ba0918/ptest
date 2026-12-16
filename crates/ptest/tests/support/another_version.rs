//! 本体と違うバージョンを名乗る拡張を、検査のために 1 回ビルドする補助。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 本体と違うバージョン [`OTHER_VERSION`] を名乗る拡張のパス。ヘッダのバージョンだけを書き換えた `ext/` の写しから
/// ビルドする。
pub fn extension_of_another_version() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let ext = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ext");
        let copy = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("ptest-ext-other-source-{}", std::process::id()));
        fs::create_dir_all(&copy).expect("写しの置き場を作れる");
        fs::copy(ext.join("ptest.c"), copy.join("ptest.c")).expect("ソースを写せる");
        let header = fs::read_to_string(ext.join("php_ptest.h")).expect("ヘッダを読める");
        let header: String = header
            .lines()
            .map(|line| {
                if line.starts_with("#define PHP_PTEST_VERSION ") {
                    format!("#define PHP_PTEST_VERSION \"{OTHER_VERSION}\"\n")
                } else {
                    format!("{line}\n")
                }
            })
            .collect();
        fs::write(copy.join("php_ptest.h"), header).expect("ヘッダを書ける");
        let built = crate::support::build(&copy, "ptest-ext-other");
        let _ignored = fs::remove_dir_all(&copy);
        built
    })
}

/// [`extension_of_another_version`] が名乗るバージョン。
pub const OTHER_VERSION: &str = "9.9.9";
