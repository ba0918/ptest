//! `ptest mutate --since <コミット>` の差分: 渡したコミットと作業ツリーの間で変わった行。
//!
//! 利用者の git の設定で出力の形が変わらないよう、外部の diff、textconv、色、相対パスを使わない引数で
//! 呼ぶ。パスは、リポジトリのルート(`git rev-parse --show-toplevel`)を基準にして絶対パスにする。

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::problem::{Problem, ProblemKind};

/// ファイル1つの変わったところ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    /// ファイル全体(git が追跡していないファイル)。
    All,
    /// 今のファイルの行番号。行を削除しただけの位置は、その直後の行(ファイルの終わりなら直前の行)。
    Lines(Vec<u32>),
}

fn problem(message: String) -> Problem {
    Problem::new(ProblemKind::Git, message, Vec::new())
}

/// `root` で git を実行し、成功したら標準出力を返す。失敗したら、標準エラー出力を添えた問題を返す。
fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>, Problem> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|error| {
            problem(format!(
                "Cannot run git to compute the --since diff ({error}). Install git and add it to PATH."
            ))
        })?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(problem(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }
}

/// コミット `commit` と作業ツリー(コミットしていない変更を含む)の間で変わった、`root` の下のファイル。
/// キーは絶対パス(正規化したもの)。
pub fn changes(root: &Path, commit: &str) -> Result<HashMap<PathBuf, Changed>, Problem> {
    let top = git(root, &["rev-parse", "--show-toplevel"]).map_err(|p| {
        problem(format!(
            "Cannot compute the --since diff because the project root is outside a git repository ({}). Run inside a repository or omit --since.",
            p.message
        ))
    })?;
    let top = PathBuf::from(OsStr::from_bytes(top.strip_suffix(b"\n").unwrap_or(&top)));
    let spec = format!("{commit}^{{commit}}");
    let hash = git(
        root,
        &["rev-parse", "--verify", "--quiet", "--end-of-options", &spec],
    )
    .map_err(|_| {
        problem(format!(
            "Cannot find --since commit {commit}. Specify a commit hash, branch or tag. For a shallow clone, fetch the missing history."
        ))
    })?;
    let hash = String::from_utf8_lossy(&hash).trim().to_owned();
    let diff = git(
        &top,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-relative",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--unified=0",
            "--inter-hunk-context=0",
            "-M",
            &hash,
            "--",
        ],
    )?;
    let mut changes: HashMap<PathBuf, Changed> = HashMap::new();
    for (path, positions) in parse_diff(&diff) {
        let absolute = top.join(&path);
        let length = std::fs::read(&absolute)
            .map(|bytes| crate::instrument::line_count(&bytes))
            .unwrap_or(0);
        let mut lines: Vec<u32> = positions
            .into_iter()
            .flat_map(|position| match position {
                Position::Lines(start, count) => (start..start + count).collect::<Vec<_>>(),
                // 削除した位置の直後の行(ファイルの終わりなら直前の行)
                Position::Deleted(after) if u64::from(after) < length => vec![after + 1],
                Position::Deleted(after) => vec![after.max(1)],
            })
            .collect();
        lines.sort_unstable();
        lines.dedup();
        let key = std::fs::canonicalize(&absolute).unwrap_or(absolute);
        changes.insert(key, Changed::Lines(lines));
    }
    let untracked = git(&top, &["ls-files", "-z", "--others", "--exclude-standard"])?;
    for path in untracked.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let absolute = top.join(OsStr::from_bytes(path));
        let key = std::fs::canonicalize(&absolute).unwrap_or(absolute);
        changes.insert(key, Changed::All);
    }
    Ok(changes)
}

/// 差分の `@@` の行が示す、今のファイルの位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    /// `start` 行目から `count` 行。
    Lines(u32, u32),
    /// `after` 行目の後ろで削除した。
    Deleted(u32),
}

/// `git diff --unified=0` の出力から、ファイル(リポジトリのルートからの相対パス)ごとの位置を読む。
/// 消したファイル(`+++ /dev/null`)は含めない。`@@` の行の後ろの、消した行と足した行は、その行が示す行数だけ
/// 読み飛ばす(`++` や `--` で始まる行を足すか消すと、ファイルの見出しと同じ形になるため)。
fn parse_diff(diff: &[u8]) -> Vec<(PathBuf, Vec<Position>)> {
    let mut files: Vec<(PathBuf, Vec<Position>)> = Vec::new();
    let mut current: Option<usize> = None;
    // 読み残している、消した行と足した行の数
    let (mut old_left, mut new_left) = (0u32, 0u32);
    for line in diff.split(|&b| b == b'\n') {
        if old_left > 0 || new_left > 0 {
            match line.first() {
                Some(b'-') => old_left = old_left.saturating_sub(1),
                Some(b'+') => new_left = new_left.saturating_sub(1),
                Some(b' ') => {
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                }
                _ => {}
            }
            continue;
        }
        if let Some(path) = line.strip_prefix(b"+++ ") {
            current = if path == b"/dev/null" {
                None
            } else {
                // 空白を含むパスの後ろには git が区切りのタブを付ける。
                let path = unquote(path.strip_suffix(b"\t").unwrap_or(path));
                let path = OsStr::from_bytes(path.strip_prefix(b"b/").unwrap_or(&path));
                files.push((PathBuf::from(path), Vec::new()));
                Some(files.len() - 1)
            };
            continue;
        }
        let Some(rest) = line.strip_prefix(b"@@ ") else {
            continue;
        };
        let text = String::from_utf8_lossy(rest);
        let range = |sign: char| {
            let part = text.split(' ').find_map(|part| part.strip_prefix(sign))?;
            let mut numbers = part.split(',');
            let start: u32 = numbers.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            let count: u32 = numbers.next().and_then(|n| n.parse().ok()).unwrap_or(1);
            Some((start, count))
        };
        let (Some((_, old_count)), Some((start, count))) = (range('-'), range('+')) else {
            continue;
        };
        (old_left, new_left) = (old_count, count);
        let Some(index) = current else {
            continue;
        };
        files[index].1.push(if count == 0 {
            Position::Deleted(start)
        } else {
            Position::Lines(start, count)
        });
    }
    files
}

/// git が `"` で囲んで書いたパス(制御文字などを含むもの)を元に戻す。囲んでいなければそのまま。
fn unquote(path: &[u8]) -> Vec<u8> {
    let Some(inner) = path.strip_prefix(b"\"").and_then(|p| p.strip_suffix(b"\"")) else {
        return path.to_vec();
    };
    let mut out = Vec::new();
    let mut iter = inner.iter().copied().peekable();
    while let Some(byte) = iter.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        match iter.next() {
            Some(b'a') => out.push(7),
            Some(b'b') => out.push(8),
            Some(b'v') => out.push(11),
            Some(b'f') => out.push(12),
            Some(b'r') => out.push(b'\r'),
            Some(b'n') => out.push(b'\n'),
            Some(b't') => out.push(b'\t'),
            Some(b'"') => out.push(b'"'),
            Some(b'\\') => out.push(b'\\'),
            Some(digit @ b'0'..=b'7') => {
                let mut value = u32::from(digit - b'0');
                for _ in 0..2 {
                    if let Some(&next @ b'0'..=b'7') = iter.peek() {
                        value = value * 8 + u32::from(next - b'0');
                        iter.next();
                    }
                }
                out.push(u8::try_from(value).unwrap_or(b'?'));
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_preserve_path_bytes_for_tracked_and_untracked_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("repo\n");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q"]).unwrap();
        let tracked = root.join(OsStr::from_bytes(b"one\r\xfe.php"));
        let other = root.join(OsStr::from_bytes(b"two\xff.php"));
        git(
            &root,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.org",
                "commit",
                "--allow-empty",
                "--no-gpg-sign",
                "-qm",
                "base",
            ],
        )
        .unwrap();
        std::fs::write(&tracked, "new\n").unwrap();
        git(&root, &["add", "."]).unwrap();
        std::fs::write(&other, "new\n").unwrap();
        let files = changes(&root, "HEAD").unwrap();
        assert_eq!(files.get(&tracked), Some(&Changed::Lines(vec![1])));
        assert_eq!(files.get(&other), Some(&Changed::All));
    }

    #[test]
    fn git_control_character_escapes_keep_the_original_file_name() {
        assert_eq!(
            unquote(br#""b/\a\b\v\f\r.php""#),
            b"b/\x07\x08\x0b\x0c\r.php"
        );
    }

    #[test]
    fn hunks_give_the_lines_of_the_current_file_and_deletions_give_their_position() {
        let diff = b"diff --git a/src/a.php b/src/a.php\n--- a/src/a.php\n+++ b/src/a.php\n@@ -3 +3 @@\n-x\n+y\n@@ -8 +7,0 @@\n-z\n@@ -10,0 +10,2 @@\n+p\n+q\ndiff --git a/gone.php b/gone.php\n--- a/gone.php\n+++ /dev/null\n@@ -1 +0,0 @@\n-r\n";
        assert_eq!(
            parse_diff(diff),
            vec![(
                PathBuf::from("src/a.php"),
                vec![
                    Position::Lines(3, 1),
                    Position::Deleted(7),
                    Position::Lines(10, 2)
                ]
            )]
        );
    }

    #[test]
    fn added_or_removed_lines_that_look_like_file_headers_are_read_as_lines() {
        // 足した行 `++ $i;` と、消した行 `-- $j;`
        let diff = b"diff --git a/src/a.php b/src/a.php\n--- a/src/a.php\n+++ b/src/a.php\n@@ -3,0 +4 @@\n+++ $i;\n@@ -6 +7 @@\n--- $j;\n+$j = 1;\n@@ -20 +21 @@\n-x\n+y\n";
        assert_eq!(
            parse_diff(diff),
            vec![(
                PathBuf::from("src/a.php"),
                vec![
                    Position::Lines(4, 1),
                    Position::Lines(7, 1),
                    Position::Lines(21, 1)
                ]
            )]
        );
    }

    #[test]
    fn quoted_paths_are_read_back() {
        assert_eq!(
            unquote(b"\"b/a\\tb\\303\\251.php\""),
            "b/a\tbé.php".as_bytes()
        );
        assert_eq!(unquote(b"b/plain.php"), b"b/plain.php");
    }
}
