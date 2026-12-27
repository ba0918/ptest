//! 設定の `affected_watch` と `sources_exclude` に書いたパスに当たるファイルを探す。どちらも [`find`] を使うので、
//! 同じ書き方は、同じファイルに当たる。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::discovery::files::{real_path, resolve};

/// 書いたパスに当たるもの。
#[derive(Default)]
pub struct Found {
    pub files: Vec<FoundFile>,
    /// 下の全てのファイルに名前によらず当たるディレクトリの、実体のパス(読めないものを含む)。
    pub dirs: Vec<PathBuf>,
    /// 探した全てのディレクトリ。[`tops`] と、この中の項目の名前と、見つけたリンクの先が変わらなければ、もう1度
    /// 探しても同じものが見つかる。
    pub walked: Vec<PathBuf>,
}

impl Found {
    /// 見つけたファイルとディレクトリの、実体のパス。
    pub fn into_reals(self) -> HashSet<PathBuf> {
        let files = self.files.into_iter().map(|file| file.real);
        files.chain(self.dirs).collect()
    }
}

/// `patterns` ごとの、探し始める場所。
pub fn tops(root: &Path, patterns: &[String]) -> Vec<PathBuf> {
    patterns
        .iter()
        .map(|pattern| Pattern::new(root, pattern).top)
        .collect()
}

pub struct FoundFile {
    /// 見つけたパス(途中のリンクも、このファイルがリンクでも、解決しない)。
    pub path: PathBuf,
    /// [`real_path`]。
    pub real: PathBuf,
    /// リンク切れなどで調べられないものでないか。
    pub exists: bool,
    /// リンクかもしれないか。偽なら、実体は、見つけたディレクトリの中にある。
    pub link: bool,
}

/// `patterns`(設定に書いたまま)に当たるものを探す。ディレクトリへのリンクはたどらない。ただし、`sources` の
/// ディレクトリへ通るリンクだけは、その `sources` から先を探す(`sources` のファイルには、出力に使うパスでも
/// 当たるようにする。ほかのリンクもたどると、リンクの循環やプロジェクトの外に入る)。
pub fn find(root: &Path, sources: &[PathBuf], patterns: &[String]) -> Found {
    let mut by_top: BTreeMap<PathBuf, Vec<Pattern>> = BTreeMap::new();
    for pattern in patterns {
        let pattern = Pattern::new(root, pattern);
        by_top.entry(pattern.top.clone()).or_default().push(pattern);
    }
    let mut found = Found::default();
    for (top, patterns) in &by_top {
        let mut visit = |item: Item<'_>| match item {
            Item::Dir { path, real } => {
                found.walked.push(path.to_path_buf());
                if patterns.iter().any(|p| p.covers(path)) {
                    found
                        .dirs
                        .push(real.map_or_else(|| real_path(path), Path::to_path_buf));
                }
            }
            Item::File { path, real, exists } => {
                if patterns.iter().any(|p| p.matches(path)) {
                    found.files.push(FoundFile {
                        path: path.to_path_buf(),
                        link: real.is_none(),
                        real: real.unwrap_or_else(|| real_path(path)),
                        exists,
                    });
                }
            }
        };
        match fs::metadata(top) {
            Ok(metadata) if !metadata.is_dir() => visit(Item::File {
                path: top,
                real: None,
                exists: true,
            }),
            Err(_) if top.is_symlink() => visit(Item::File {
                path: top,
                real: None,
                exists: false,
            }),
            _ => {
                walk(top, fs::canonicalize(top).ok().as_deref(), &mut visit);
                for dir in sources {
                    let dir = resolve(&root.join(dir));
                    if through_link(top, &dir) {
                        walk(&dir, fs::canonicalize(&dir).ok().as_deref(), &mut visit);
                    }
                }
            }
        }
    }
    found
}

/// `top` の下の `dir` までの途中(`dir` 自身を含む)に、リンクがあるか。
fn through_link(top: &Path, dir: &Path) -> bool {
    dir.ancestors()
        .take_while(|path| path.starts_with(top) && *path != top)
        .any(Path::is_symlink)
}

/// [`walk`] が見つけたもの。`real` は、リンクを解決し直さずに分かる実体のパス(分からなければ `None`)。
pub enum Item<'a> {
    Dir {
        path: &'a Path,
        real: Option<&'a Path>,
    },
    File {
        path: &'a Path,
        real: Option<PathBuf>,
        /// リンク切れなどで調べられないものでないか。
        exists: bool,
    },
}

/// `dir` 自身と、その下の全てのディレクトリとファイルを `visit` に渡す。ディレクトリへのリンクはたどらず、
/// ファイルへのリンクは渡す。`real_dir` は `dir` のリンクを解決した実体のパス(分からなければ `None`)。
pub fn walk(dir: &Path, real_dir: Option<&Path>, visit: &mut impl FnMut(Item<'_>)) {
    visit(Item::Dir {
        path: dir,
        real: real_dir,
    });
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = &entry.path();
        let real = || real_dir.map(|real| real.join(entry.file_name()));
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => walk(path, real().as_deref(), visit),
            Ok(kind) if !kind.is_symlink() => visit(Item::File {
                path,
                real: real(),
                exists: true,
            }),
            _ => match fs::metadata(path) {
                Ok(metadata) if metadata.is_dir() => {}
                target => visit(Item::File {
                    path,
                    real: None,
                    exists: target.is_ok(),
                }),
            },
        }
    }
}

/// 設定に書いたパス1つ。ワイルドカードを含まない先頭の部分を、ルートにつないで、`..` を OS と同じ規則で解決した
/// もの(リンクをたどってから親へ移る)。
struct Pattern {
    /// 先頭の部分が指すファイルかディレクトリ。
    top: PathBuf,
    /// ワイルドカードを含む残りの部分。ワイルドカードが無ければ `None`。
    rest: Option<Vec<String>>,
}

impl Pattern {
    fn new(root: &Path, pattern: &str) -> Pattern {
        let (fixed, rest) = split(pattern);
        Pattern {
            top: resolve(
                &fixed
                    .iter()
                    .fold(root.to_path_buf(), |path, part| path.join(part)),
            ),
            rest: has_wildcard(pattern)
                .then(|| rest.iter().map(|part| (*part).to_owned()).collect()),
        }
    }

    /// `file`([`resolve`] した絶対パス)に当たるか。
    fn matches(&self, file: &Path) -> bool {
        self.below(file).is_some_and(|below| match &self.rest {
            None => true,
            // 先頭の部分が指すファイルそのものは、その下のファイルではない(`a.php/**` は `a.php` に当たらない)
            Some(rest) => !below.is_empty() && below_matches(&strs(rest), &strs(&below)),
        })
    }

    /// `dir`([`resolve`] した絶対パス)の下の全てのファイルに、名前によらず当たるか。
    fn covers(&self, dir: &Path) -> bool {
        match &self.rest {
            None => dir.starts_with(&self.top),
            // 最後の `**` は0個以上の部分に当たるので、ディレクトリに当たれば、その下の全てに当たる
            Some(rest) => {
                rest.last().is_some_and(|part| part == "**")
                    && self
                        .below(dir)
                        .is_some_and(|below| below_matches(&strs(rest), &strs(&below)))
            }
        }
    }

    /// 先頭の部分が指すディレクトリからの、`file` の相対パスの部分。UTF-8 として不正なバイトは U+FFFD に
    /// 置き換える(`*` と `?` には当たる)。
    fn below(&self, file: &Path) -> Option<Vec<String>> {
        let relative = file.strip_prefix(&self.top).ok()?;
        Some(
            relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect(),
        )
    }
}

fn strs(parts: &[String]) -> Vec<&str> {
    parts.iter().map(String::as_str).collect()
}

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
fn has_wildcard(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

/// `/` で区切った部分(空の部分と `.` を除く)を、ワイルドカードを含まない先頭の部分と、残りに分ける。
/// 先頭の部分は、ルートにつないで、`..` を OS と同じ規則で解決するためのもの(字句の上で打ち消さない)。
fn split(pattern: &str) -> (Vec<&str>, Vec<&str>) {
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
fn below_matches(rest: &[&str], below: &[&str]) -> bool {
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
    star_match(pattern, name, |c| *c == '*', |c, n| *c == '?' || c == n)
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
