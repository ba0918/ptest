//! 本体に埋め込んだ PHP 側のライブラリを、プロジェクトの `.ptest/` の下に書き出す。
//!
//! 書き出す先のディレクトリの名前は、本体のバージョンとライブラリの内容から決める。同じ名前の
//! ディレクトリがあれば、埋め込んだ内容と照合する。別の名前で書いてから名前を変えるので、
//! 同時に動いた2つの `ptest` が、書きかけのファイルを読むことはない。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ptest_core::problem::{Problem, ProblemKind, path_text};

/// ptest が作るファイルを置くディレクトリ。プロジェクトのルートからの相対パス。
pub const PTEST_DIR: &str = ".ptest";

pub(crate) fn reject_link(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => Err(io::Error::other(format!(
            "{} is a symlink",
            path_text(path)
        ))),
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// ライブラリの入口のファイル。書き出したディレクトリからの相対パス。
pub const ENTRY: &str = "ptest.php";

/// php ワーカーとして起動するファイル。書き出したディレクトリからの相対パス。
pub const WORKER: &str = "worker.php";

// 書き出すパスと埋め込むファイルのパスを同じリテラルから作る。
macro_rules! php_files {
    ($($path:literal),+ $(,)?) => {
        &[$(($path, include_str!(concat!("../../../php/", $path)))),+]
    };
}

/// 埋め込んだファイル。`php/` からの相対パスと内容。
const FILES: &[(&str, &str)] = php_files![
    "ptest.php",
    "src/attributes.php",
    "src/runtime.php",
    "src/equality.php",
    "src/export.php",
    "src/difference.php",
    "src/difference_view.php",
    "src/functions.php",
    "src/draw.php",
    "src/choices.php",
    "src/shrink.php",
    "src/processes.php",
    "src/browser.php",
    "src/passthrough.php",
    "src/channel.php",
    "src/errors.php",
    "src/cycles.php",
    "src/cleanup.php",
    "src/case_provider.php",
    "src/property_run.php",
    "src/test_function.php",
    "src/output.php",
    "src/worker.php",
    "worker.php",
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
                "Cannot write the PHP library to {} ({}). Check write permissions on {PTEST_DIR}/.",
                path_text(&self.path),
                self.source
            ),
            Vec::new(),
        )
    }
}

/// 書き出したライブラリのディレクトリを指すリンク。`.ptest/lib/` の下の名前。利用者が PHPStan や IDE の設定に書く、
/// 本体のバージョンで変わらないパスである。
pub const CURRENT: &str = "current";

/// ライブラリを `root` の `.ptest/` の下に書き出し、そのディレクトリのパスを返す。書き出した(既にあった)
/// ディレクトリを、`.ptest/lib/current` に指させる。
pub fn export(root: &Path) -> Result<PathBuf, ExportError> {
    let target = write_library(root)?;
    point_current(&target);
    Ok(target)
}

/// `.ptest/lib/current` を、`target` の名前だけを指す(相対パスの)リンクにする。`current` がリンクでないもの
/// (利用者が置いたファイルやディレクトリ)なら触らない。リンクを作れなくても、何もせずに続ける(PHPStan などの
/// ためのリンクで、テストの実行には使わない)。向け直すときは、別の名前でリンクを作ってから名前を変える。同時に
/// 動いた別の ptest が、リンクの無い瞬間を見ないためである。
fn point_current(target: &Path) {
    let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
        return;
    };
    let current = parent.join(CURRENT);
    match fs::symlink_metadata(&current) {
        Ok(meta) if !meta.is_symlink() => return,
        Ok(_) if fs::read_link(&current).is_ok_and(|link| link == Path::new(name)) => return,
        _ => {}
    }
    let staging = parent.join(format!(
        ".{CURRENT}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(name, &staging);
    #[cfg(not(unix))]
    let linked: io::Result<()> = Err(io::Error::from(io::ErrorKind::Unsupported));
    if linked.is_ok() && fs::rename(&staging, &current).is_err() {
        let _ignored = fs::remove_file(&staging);
    }
}

fn write_library(root: &Path) -> Result<PathBuf, ExportError> {
    let parent = root.join(PTEST_DIR).join("lib");
    let target = parent.join(format!(
        "{}-{:016x}",
        env!("CARGO_PKG_VERSION"),
        content_hash()
    ));
    for path in [
        root.join(PTEST_DIR),
        parent.clone(),
        target.clone(),
        target.join("src"),
    ] {
        reject_link(&path).map_err(|source| ExportError { path, source })?;
    }
    if target.is_dir() {
        for &(relative, content) in FILES {
            let path = target.join(relative);
            if !matches_content(&path, content) {
                repair(&path, content).map_err(|source| ExportError { path, source })?;
            }
        }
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
        Err(_)
            if FILES
                .iter()
                .all(|(name, content)| matches_content(&target.join(name), content)) =>
        {
            Ok(())
        }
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

fn matches_content(path: &Path, content: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == content.len() as u64)
        && fs::read(path).is_ok_and(|bytes| bytes == content.as_bytes())
}

fn repair(path: &Path, content: &str) -> io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut file = fs::File::create_new(&temporary)?;
    let result = file
        .write_all(content.as_bytes())
        .and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ignored = fs::remove_file(temporary);
    }
    result
}

fn write_files(dir: &Path) -> Result<(), ExportError> {
    for (relative, content) in FILES {
        let path = dir.join(relative);
        let parent = path
            .parent()
            .expect("a file under a directory has a parent");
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
