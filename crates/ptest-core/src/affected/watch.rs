//! 見張るファイル: 設定の `affected_watch` の書き方の照合。

/// `affected_watch` に書いたパス `pattern` が、プロジェクトのルートからの相対パス `path`(`/` 区切り)の
/// ファイルに当たるか。リンクと `..` を解決しない、字句の上での照合。
///
/// ワイルドカード(`*`、`?`)を含まないパスは、そのファイルか、そのディレクトリの下の全てのファイルに当たる。
/// `*` は `/` を含まない0文字以上、`?` は `/` 以外の1文字、部分全体の `**` は0個以上の部分に当たる。それ以外の
/// 文字(`[`、`]`、`!` を含む)は、その文字そのものに当たる。
pub fn matches(pattern: &str, path: &str) -> bool {
    let (fixed, rest) = split(pattern);
    let path: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if path.len() < fixed.len() || path[..fixed.len()] != fixed[..] {
        return false;
    }
    !has_wildcard(pattern) || below_matches(&rest, &path[fixed.len()..])
}

/// `pattern` にワイルドカードがあるか。
pub fn has_wildcard(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

/// `/` で区切った部分(空の部分と `.` を除く)を、ワイルドカードを含まない先頭の部分と、残りに分ける。
/// 先頭の部分は、ルートにつないで、`..` を OS と同じ規則で解決するためのもの(字句の上で打ち消さない)。
pub fn split(pattern: &str) -> (Vec<&str>, Vec<&str>) {
    let parts: Vec<&str> = pattern
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let fixed = parts.iter().take_while(|part| !has_wildcard(part)).count();
    let rest = parts[fixed..].to_vec();
    let mut fixed_parts = parts;
    fixed_parts.truncate(fixed);
    (fixed_parts, rest)
}

/// [`split`] の残りの部分 `rest` が、先頭の部分が指すディレクトリからの相対パスの部分 `below` に当たるか。
pub fn below_matches(rest: &[&str], below: &[&str]) -> bool {
    parts_match(rest, below)
}

/// 部分の並びの照合。`**` の部分は0個以上の部分に当たる。
fn parts_match(pattern: &[&str], path: &[&str]) -> bool {
    let pattern: Vec<Vec<char>> = pattern.iter().map(|part| part.chars().collect()).collect();
    let path: Vec<Vec<char>> = path.iter().map(|part| part.chars().collect()).collect();
    let double = ['*', '*'];
    star_match(
        &pattern,
        &path,
        |part| part[..] == double,
        |part, name| part_matches(part, name),
    )
}

/// 部分1つの照合(`/` は含まない)。文字の単位で比べる(`?` は、バイトでなく1文字に当たる)。
fn part_matches(pattern: &[char], name: &[char]) -> bool {
    star_match(
        pattern,
        name,
        |c| *c == '*',
        |c, n| *c == '?' || c == n,
    )
}

/// `pattern` が `items` の全体に当たるか。`is_star` の要素は0個以上の要素に、それ以外は `one` が当たると
/// いう1個の要素に当たる。最後に見た星の位置からだけやり直すので、星が多くても長さの積の手間で終わる
/// (星は0個以上の何にでも当たるので、前の星でやり直しても当たる範囲は広がらない)。
fn star_match<P, I>(
    pattern: &[P],
    items: &[I],
    is_star: impl Fn(&P) -> bool,
    one: impl Fn(&P, &I) -> bool,
) -> bool {
    let (mut p, mut i) = (0, 0);
    // 最後に見た星の次の位置と、その星に当て始めた要素の位置
    let mut retry: Option<(usize, usize)> = None;
    while i < items.len() {
        if p < pattern.len() && is_star(&pattern[p]) {
            p += 1;
            retry = Some((p, i));
        } else if p < pattern.len() && one(&pattern[p], &items[i]) {
            p += 1;
            i += 1;
        } else if let Some((after, from)) = retry {
            // 星に1つ多く当てて、やり直す
            p = after;
            i = from + 1;
            retry = Some((after, from + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(is_star)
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
        assert!(matches("./config/", "config/x.json"));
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
