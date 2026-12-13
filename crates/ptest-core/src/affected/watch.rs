//! 見張るファイル: 設定の `affected_watch` の書き方の照合。

/// `affected_watch` に書いたパス `pattern` が、プロジェクトのルートからの相対パス `path`(`/` 区切り)の
/// ファイルに当たるか。
///
/// ワイルドカード(`*`、`?`)を含まないパスは、そのファイルか、そのディレクトリの下の全てのファイルに当たる。
/// `*` は `/` を含まない0文字以上、`?` は `/` 以外の1文字、部分全体の `**` は0個以上の部分に当たる。それ以外の
/// 文字(`[`、`]`、`!` を含む)は、その文字そのものに当たる。`.` と `..` の部分は、字句の上で取り除く。
pub fn matches(pattern: &str, path: &str) -> bool {
    let parts = normalize(pattern);
    let path: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if !has_wildcard(pattern) {
        return path.len() >= parts.len() && path[..parts.len()] == parts[..];
    }
    parts_match(&parts, &path)
}

/// `pattern` にワイルドカードがあるか。
pub fn has_wildcard(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

/// `/` で区切った部分。空の部分と `.` を除き、`..` はその前の部分と打ち消す(前が無ければ残す)。
pub fn normalize(pattern: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = Vec::new();
    for part in pattern.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts
}

fn parts_match(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| parts_match(rest, &path[skip..])),
        Some((first, rest)) => path.split_first().is_some_and(|(name, below)| {
            let pattern: Vec<char> = first.chars().collect();
            let name: Vec<char> = name.chars().collect();
            part_matches(&pattern, &name) && parts_match(rest, below)
        }),
    }
}

/// 部分1つの照合(`/` は含まない)。文字の単位で比べる(`?` は、バイトでなく1文字に当たる)。
fn part_matches(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|skip| part_matches(rest, &name[skip..])),
        Some(('?', rest)) => name
            .split_first()
            .is_some_and(|(_, after)| part_matches(rest, after)),
        Some((c, rest)) => name
            .split_first()
            .is_some_and(|(n, after)| n == c && part_matches(rest, after)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn star_does_not_cross_a_slash() {
        assert!(matches("config/*.php", "config/a.php"));
        assert!(!matches("config/*.php", "config/sub/a.php"));
    }

    #[test]
    fn double_star_as_a_whole_part_matches_any_depth() {
        assert!(matches("config/**/a.php", "config/a.php"));
        assert!(matches("config/**/a.php", "config/x/y/a.php"));
        assert!(matches("**/a.php", "a.php"));
        assert!(matches("config/**", "config/x/y/a.php"));
        // 部分の一部の `**` は `*` と同じ
        assert!(matches("config/a**b.php", "config/axyb.php"));
        assert!(!matches("config/a**b.php", "config/ax/yb.php"));
    }

    #[test]
    fn question_mark_matches_one_character_other_than_a_slash() {
        assert!(matches("config/?.php", "config/a.php"));
        assert!(!matches("config/?.php", "config/ab.php"));
        assert!(!matches("config?a.php", "config/a.php"));
        assert!(matches("config/?.txt", "config/あ.txt"));
        assert!(!matches("config/??.txt", "config/あ.txt"));
    }

    #[test]
    fn directory_without_wildcards_matches_every_file_below_it() {
        assert!(matches("config", "config/a.php"));
        assert!(matches("config/", "config/x/y/z.json"));
        assert!(matches("./config/../config", "config/x.json"));
        assert!(matches("config/a.php", "config/a.php"));
    }

    #[test]
    fn paths_elsewhere_are_not_matched() {
        assert!(!matches("config", "configs/a.php"));
        assert!(!matches("config/a.php", "config/b.php"));
        assert!(!matches("config/*.php", "other/a.php"));
        assert!(!matches("config/a.php", "config/a.php.bak"));
        assert!(!matches("config/[ab].php", "config/a.php"));
        assert!(matches("config/[ab].php", "config/[ab].php"));
    }
}
