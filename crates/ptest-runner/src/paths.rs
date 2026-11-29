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

    /// php が書いた説明 `text` の中の、プロジェクトの中のファイルの絶対パスを、ルートからの相対パスにする
    /// (fatal error の「previously declared in ...」など)。ルートの後に `/` が続く所だけを置き換える。
    pub(crate) fn relative_in(&self, text: &[u8]) -> Vec<u8> {
        let mut text = text.to_vec();
        for root in std::iter::once(&self.root).chain(&self.real_root) {
            let mut prefix = root.as_os_str().as_encoded_bytes().to_vec();
            prefix.push(b'/');
            text = replace_all(&text, &prefix);
        }
        text
    }

    pub(crate) fn location(&self, place: &Place) -> Location {
        Location {
            file: self.display(&place.file),
            line: place.line,
        }
    }
}

/// `text` の中の `prefix` を全て取り除く。
fn replace_all(text: &[u8], prefix: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.windows(prefix.len()).position(|w| w == prefix) {
        out.extend_from_slice(&rest[..at]);
        rest = &rest[at + prefix.len()..];
    }
    out.extend_from_slice(rest);
    out
}

fn bytes_to_os(bytes: &[u8]) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(bytes).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_paths_inside_the_root_in_a_text_become_relative_and_others_stay() {
        let paths = Paths {
            root: PathBuf::from("/p/root"),
            real_root: Some(PathBuf::from("/real/root")),
        };

        let text =
            paths.relative_in(b"in /p/root/b.php:3 and /real/root/c.php, not /p/rootx/d.php");

        assert_eq!(text, b"in b.php:3 and c.php, not /p/rootx/d.php");
    }
}
