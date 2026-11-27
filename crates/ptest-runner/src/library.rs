//! 本体に埋め込んだ PHP 側のライブラリを、プロジェクトの `.ptest/` の下に書き出す。
//!
//! 書き出す先のディレクトリの名前は、本体のバージョンとライブラリの内容から決める。同じ名前の
//! ディレクトリがあれば、今の本体と同じ内容なので書き直さない。別の名前で書いてから名前を変えるので、
//! 同時に動いた2つの `ptest` が、書きかけのファイルを読むことはない。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ptest_core::problem::{Problem, ProblemKind, path_text};

/// ptest が作るファイルを置くディレクトリ。プロジェクトのルートからの相対パス。
pub const PTEST_DIR: &str = ".ptest";

/// ライブラリの入口のファイル。書き出したディレクトリからの相対パス。
pub const ENTRY: &str = "ptest.php";

/// php ワーカーとして起動するファイル。書き出したディレクトリからの相対パス。
pub const WORKER: &str = "worker.php";

/// 埋め込んだファイル。`php/` からの相対パスと内容。
const FILES: &[(&str, &str)] = &[
    ("ptest.php", include_str!("../../../php/ptest.php")),
    (
        "src/attributes.php",
        include_str!("../../../php/src/attributes.php"),
    ),
    (
        "src/runtime.php",
        include_str!("../../../php/src/runtime.php"),
    ),
    (
        "src/equality.php",
        include_str!("../../../php/src/equality.php"),
    ),
    (
        "src/export.php",
        include_str!("../../../php/src/export.php"),
    ),
    (
        "src/functions.php",
        include_str!("../../../php/src/functions.php"),
    ),
    (
        "src/worker.php",
        include_str!("../../../php/src/worker.php"),
    ),
    ("worker.php", include_str!("../../../php/worker.php")),
];

/// ライブラリを書き出せなかった。
#[derive(Debug)]
pub struct ExportError {
    /// 書き出せなかった場所。
    pub path: PathBuf,
    pub source: io::Error,
}

impl ExportError {
    /// 本体が続けられなくなった問題として報告する形。
    pub fn problem(&self) -> Problem {
        Problem::new(
            ProblemKind::Internal,
            format!(
                "PHP 側のライブラリを {} に書き出せません({})。{PTEST_DIR}/ に書き込めるか確認してください。",
                path_text(&self.path),
                self.source
            ),
            Vec::new(),
        )
    }
}

/// ライブラリを `root` の `.ptest/` の下に書き出し、そのディレクトリのパスを返す。
pub fn export(root: &Path) -> Result<PathBuf, ExportError> {
    let parent = root.join(PTEST_DIR).join("lib");
    let target = parent.join(format!(
        "{}-{:016x}",
        env!("CARGO_PKG_VERSION"),
        content_hash()
    ));
    if target.join(ENTRY).is_file() {
        return Ok(target);
    }
    fs::create_dir_all(&parent).map_err(|source| ExportError {
        path: parent.clone(),
        source,
    })?;
    let staging = parent.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let written = write_files(&staging).and_then(|()| match fs::rename(&staging, &target) {
        Ok(()) => Ok(()),
        // 同時に動いた別の ptest が先に書き終えた
        Err(_) if target.join(ENTRY).is_file() => Ok(()),
        Err(source) => Err(ExportError {
            path: target.clone(),
            source,
        }),
    });
    if staging.exists() {
        let _ignored = fs::remove_dir_all(&staging);
    }
    written.map(|()| target)
}

fn write_files(dir: &Path) -> Result<(), ExportError> {
    for (relative, content) in FILES {
        let path = dir.join(relative);
        let parent = path
            .parent()
            .expect("ディレクトリの下のファイルには親がある");
        fs::create_dir_all(parent)
            .and_then(|()| fs::write(&path, content))
            .map_err(|source| ExportError {
                path: path.clone(),
                source,
            })?;
    }
    Ok(())
}

/// ライブラリの内容から決まる値(FNV-1a)。内容が変われば、書き出す先も変わる。
fn content_hash() -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET;
    for (relative, content) in FILES {
        for byte in relative
            .bytes()
            .chain([0])
            .chain(content.bytes())
            .chain([0])
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn php_files(dir: &Path, base: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                php_files(&path, base, found);
            } else {
                let relative = path.strip_prefix(base).unwrap();
                found.push(relative.to_str().unwrap().to_owned());
            }
        }
    }

    #[test]
    fn every_file_under_the_php_directory_is_embedded() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../php");
        let mut found = Vec::new();
        php_files(&base, &base, &mut found);
        found.sort();
        let mut embedded: Vec<String> = FILES.iter().map(|(p, _)| (*p).to_owned()).collect();
        embedded.sort();

        assert_eq!(embedded, found);
    }
}
