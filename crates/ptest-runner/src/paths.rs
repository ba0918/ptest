//! php が報告したパスを、出力に使う形にする。

use std::path::{Path, PathBuf};

use ptest_core::problem::Location;

use crate::protocol::Place;

/// php が報告したパスを、出力に使う形にする。
pub(crate) struct Paths {
    root: PathBuf,
    /// リンクを解決したルート。php はリンクを解決したパスを報告する。
    real_root: Option<PathBuf>,
}

impl Paths {
    pub(crate) fn new(root: &Path) -> Paths {
        Paths {
            root: root.to_path_buf(),
            real_root: std::fs::canonicalize(root).ok(),
        }
    }

    pub(crate) fn display(&self, bytes: &[u8]) -> PathBuf {
        let path = PathBuf::from(bytes_to_os(bytes));
        for root in std::iter::once(&self.root).chain(&self.real_root) {
            if let Ok(relative) = path.strip_prefix(root) {
                return relative.to_path_buf();
            }
        }
        path
    }

    pub(crate) fn location(&self, place: &Place) -> Location {
        Location {
            file: self.display(&place.file),
            line: place.line,
        }
    }
}

fn bytes_to_os(bytes: &[u8]) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(bytes).to_owned()
}
