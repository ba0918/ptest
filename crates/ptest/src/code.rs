//! 出力に添える、ソースの前後の行。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ptest_core::problem::bytes_text;

/// 前後に添える行の数。
pub const AROUND: u32 = 2;

/// 読んだソースのファイル。同じファイルを何度も読まない。読めなかったファイルも覚える。
#[derive(Default)]
pub struct Sources {
    files: HashMap<PathBuf, Option<File>>,
}

/// 読んだファイル1つ。
struct File {
    bytes: Vec<u8>,
    lines: Vec<String>,
}

impl Sources {
    fn file(&mut self, path: &Path) -> Option<&File> {
        self.files
            .entry(path.to_path_buf())
            .or_insert_with(|| read(path))
            .as_ref()
    }

    /// `path`(プロジェクトのルートからの相対パスか、絶対パス)の全ての行([`shown_line`] にしたもの)。
    /// 読めなければ `None`。
    pub fn lines(&mut self, path: &Path) -> Option<&[String]> {
        self.file(path).map(|file| file.lines.as_slice())
    }

    /// `path` の中身(読んだとおりのバイト)。読めなければ `None`。
    pub fn bytes(&mut self, path: &Path) -> Option<&[u8]> {
        self.file(path).map(|file| file.bytes.as_slice())
    }

    /// `path` の `first` 行目から `last` 行目までに、前後 [`AROUND`] 行を足した範囲の行(行番号と中身)。
    /// ファイルを読めないか、`first` がファイルに無ければ `None`。
    pub fn around(&mut self, path: &Path, first: u32, last: u32) -> Option<Vec<(u32, String)>> {
        let lines = self.lines(path)?;
        let count = u32::try_from(lines.len()).ok()?;
        if first == 0 || first > count {
            return None;
        }
        let start = first.saturating_sub(AROUND).max(1);
        let end = last.saturating_add(AROUND).min(count);
        Some(
            (start..=end)
                .map(|n| (n, lines[(n - 1) as usize].clone()))
                .collect(),
        )
    }
}

/// ソースの1行(改行を除いたバイト)の、出力に出す形。行末の CR を除き、タブを空白にする。
pub fn shown_line(line: &[u8]) -> String {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    bytes_text(line).replace('\t', "    ")
}

fn read(path: &Path) -> Option<File> {
    let bytes = std::fs::read(path).ok()?;
    let mut lines: Vec<String> = bytes.split(|&b| b == b'\n').map(shown_line).collect();
    // 最後の改行の後の、空の行は数えない
    if bytes.ends_with(b"\n") {
        lines.pop();
    }
    Some(File { bytes, lines })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(text: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let path = dir.path().join("a.php");
        std::fs::write(&path, text).expect("書ける");
        (dir, path)
    }

    #[test]
    fn around_adds_two_lines_on_each_side_within_the_file() {
        let (_dir, path) = source("1\n2\n3\n4\n5\n6\n");
        let mut sources = Sources::default();
        let numbers = |v: Option<Vec<(u32, String)>>| -> Vec<u32> {
            v.expect("読める").into_iter().map(|(n, _)| n).collect()
        };
        assert_eq!(numbers(sources.around(&path, 1, 1)), [1, 2, 3]);
        assert_eq!(numbers(sources.around(&path, 4, 4)), [2, 3, 4, 5, 6]);
        assert_eq!(numbers(sources.around(&path, 3, 4)), [1, 2, 3, 4, 5, 6]);
        assert_eq!(sources.around(&path, 7, 7), None);
    }

    #[test]
    fn a_missing_file_has_no_lines() {
        let mut sources = Sources::default();
        assert_eq!(sources.around(Path::new("no/such/file.php"), 1, 1), None);
    }

    #[test]
    fn bytes_that_are_not_utf8_are_written_as_hex_and_tabs_as_spaces() {
        let (_dir, path) = source("a\u{9}b\r\n");
        let mut sources = Sources::default();
        assert_eq!(sources.lines(&path), Some(&["a    b".to_owned()][..]));
        std::fs::write(&path, b"x\xE9\n").expect("書ける");
        let mut sources = Sources::default();
        assert_eq!(sources.lines(&path), Some(&["x\\xE9".to_owned()][..]));
    }
}
