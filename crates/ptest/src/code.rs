//! 出力に添える、ソースの前後の行。

use std::collections::HashMap;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};

use ptest_core::problem::bytes_text;
use rustix::fs::{Mode, OFlags, open};

/// 前後に添える行の数。
pub const AROUND: u32 = 2;

/// 読んだソースのファイル。同じファイルを何度も読まない。読めなかったファイルも覚える。
#[derive(Default)]
pub struct Sources {
    files: HashMap<PathBuf, Option<File>>,
}

/// 読んだファイル1つ。
pub struct File {
    bytes: Vec<u8>,
    /// 各行の始まりのバイト位置(0 と、改行の次の位置)。位置から行を二分探索で引く。
    starts: Vec<usize>,
}

impl File {
    fn shown_line(&self, index: usize) -> String {
        let end = self
            .starts
            .get(index + 1)
            .map_or(self.bytes.len(), |next| next - 1);
        shown_line(&self.bytes[self.starts[index]..end])
    }

    /// 中身(読んだとおりのバイト)。
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// バイト位置 `from` のある行から `to` のある行までの、最初の行の番号(1 から)と、範囲(最初の行の
    /// 始まりから、最後の行の改行の前まで)。`from` が `to` より後か、`to` がファイルの長さより後なら `None`。
    pub fn line_range(&self, from: usize, to: usize) -> Option<(u32, Range<usize>)> {
        if from > to || to > self.bytes.len() {
            return None;
        }
        let first = self.starts.partition_point(|&start| start <= from);
        let start = self.starts[first - 1];
        let end = self.starts[self.starts.partition_point(|&start| start <= to)..]
            .first()
            .map_or(self.bytes.len(), |&next| next - 1);
        Some((u32::try_from(first).ok()?, start..end))
    }
}

impl Sources {
    /// `path`(プロジェクトのルートからの相対パスか、絶対パス)を読んだもの。読めなければ `None`。
    pub fn file(&mut self, path: &Path) -> Option<&File> {
        self.files
            .entry(path.to_path_buf())
            .or_insert_with(|| read(path))
            .as_ref()
    }

    /// `path` の `first` 行目から `last` 行目までに、前後 [`AROUND`] 行を足した範囲の行(行番号と中身)。
    /// ファイルを読めないか、`first` がファイルに無ければ `None`。
    pub fn around(&mut self, path: &Path, first: u32, last: u32) -> Option<Vec<(u32, String)>> {
        let file = self.file(path)?;
        // 末尾の改行の次の位置は line_range で使うが、表示する行には数えない。
        let count = file.starts.len() - usize::from(file.bytes.ends_with(b"\n"));
        let count = u32::try_from(count).ok()?;
        if first == 0 || first > count {
            return None;
        }
        let start = first.saturating_sub(AROUND).max(1);
        let end = last.saturating_add(AROUND).min(count);
        Some(
            (start..=end)
                .map(|n| (n, file.shown_line((n - 1) as usize)))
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
    // 失敗の後にソースが FIFO に置き換わっていても、書き手を待たない。
    if !path.is_file() {
        return None;
    }
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let mut file = std::fs::File::from(fd);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let starts = std::iter::once(0)
        .chain(
            bytes
                .iter()
                .enumerate()
                .filter(|&(_, &b)| b == b'\n')
                .map(|(at, _)| at + 1),
        )
        .collect();
    Some(File { bytes, starts })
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
    fn line_range_covers_the_lines_from_the_first_position_to_the_last() {
        let (_dir, path) = source("ab\ncd\nef");
        let mut sources = Sources::default();
        let file = sources.file(&path).expect("読める");
        assert_eq!(file.line_range(0, 0), Some((1, 0..2)));
        assert_eq!(file.line_range(2, 2), Some((1, 0..2)));
        assert_eq!(file.line_range(3, 4), Some((2, 3..5)));
        assert_eq!(file.line_range(4, 7), Some((2, 3..8)));
        assert_eq!(file.line_range(8, 8), Some((3, 6..8)));
        assert_eq!(file.line_range(0, 9), None);
        assert_eq!(file.line_range(4, 3), None);
    }

    #[test]
    fn a_source_replaced_by_a_fifo_is_skipped_without_a_writer() {
        let (_dir, path) = source("old");
        std::fs::remove_file(&path).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, &path, Mode::RUSR | Mode::WUSR).unwrap();
        assert_eq!(Sources::default().around(&path, 1, 1), None);
    }

    #[test]
    fn a_device_at_the_failure_location_is_not_source_code() {
        let mut sources = Sources::default();
        assert_eq!(sources.around(Path::new("/dev/null"), 1, 1), None);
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
        assert_eq!(
            sources.around(&path, 1, 1),
            Some(vec![(1, "a    b".to_owned())])
        );
        std::fs::write(&path, b"x\xE9").expect("書ける");
        let mut sources = Sources::default();
        assert_eq!(
            sources.around(&path, 1, 1),
            Some(vec![(1, "x\\xE9".to_owned())])
        );
    }
}
