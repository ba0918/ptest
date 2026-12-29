//! 設定の `affected_watch` と `sources_exclude` に書いたパスに当たるファイルを探す。どちらも [`find`] を使うので、
//! 同じ書き方は、同じファイルに当たる。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

use crate::discovery::files::{real_path, resolve};
use crate::parallel;
use crate::unchanged::Look;

/// 書いたパスに当たるもの。
#[derive(Default)]
pub struct Found {
    pub files: Vec<FoundFile>,
    /// 下の全てのファイルに名前によらず当たるディレクトリの、実体のパス(読めないものを含む)。
    pub dirs: Vec<PathBuf>,
}

impl Found {
    /// 見つけたファイルとディレクトリの、実体のパス。
    pub fn into_reals(self) -> HashSet<PathBuf> {
        let files = self.files.into_iter().map(|file| file.real);
        files.chain(self.dirs).collect()
    }
}

pub struct FoundFile {
    /// 見つけたパス(途中のリンクも、このファイルがリンクでも、解決しない)。
    pub path: PathBuf,
    /// [`real_path`]。
    pub real: PathBuf,
    /// リンク切れなどで調べられないものでないか。
    pub exists: bool,
}

/// `patterns`(設定に書いたまま)に当たるものを探す。ディレクトリへのリンクはたどらない。ただし、`sources` の
/// ディレクトリへ通るリンクだけは、その `sources` から先を探す(`sources` のファイルには、出力に使うパスでも
/// 当たるようにする。ほかのリンクもたどると、リンクの循環やプロジェクトの外に入る)。
pub fn find(root: &Path, sources: &[PathBuf], patterns: &[String]) -> Found {
    let mut search = Search::new(root, sources, patterns);
    search.refresh();
    search.found()
}

/// [`find`] で見つかるものを、変わったディレクトリだけを読み直して、今のものにし続ける。
pub struct Search {
    root: PathBuf,
    sources: Vec<PathBuf>,
    patterns: Vec<String>,
    /// 探し始める場所が同じパターンの組。
    groups: Vec<(PathBuf, Vec<Pattern>)>,
    starts: Vec<Start>,
    dirs: Vec<Dir>,
}

/// 探し始める場所。
#[derive(PartialEq, Eq)]
struct Start {
    /// [`Search::groups`] の中の位置。
    group: usize,
    path: PathBuf,
    target: Target,
}

/// パスの、リンクを解決した先。
#[derive(Clone, PartialEq, Eq)]
struct Target {
    /// 解決できなければ `None`。
    real: Option<PathBuf>,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dir,
    /// ディレクトリでないもの。
    File,
    /// リンク切れなどで調べられないもの。
    Unknown,
}

impl Target {
    fn of(path: &Path) -> Target {
        Target {
            kind: match fs::metadata(path) {
                Ok(metadata) if metadata.is_dir() => Kind::Dir,
                Ok(_) => Kind::File,
                Err(_) => Kind::Unknown,
            },
            real: fs::canonicalize(path).ok(),
        }
    }
}

/// 探したディレクトリ1つ。
struct Dir {
    /// [`Search::starts`] の中の位置。
    start: usize,
    path: PathBuf,
    /// 読む前に見たもの。
    look: Look,
    /// 開けるファイルの数などが足りずに読めなければ `None`(中に何も無いものとして扱い、次にまた読む)。
    names: Option<Names>,
}

/// ディレクトリの直下の、探した結果に関わる項目。
#[derive(Default, PartialEq, Eq)]
struct Names {
    below: Vec<OsString>,
    /// パターンに当たる、リンクでもディレクトリでもないもの。
    files: Vec<OsString>,
    /// パターンに当たるリンク。ディレクトリへのリンクも持つ。リンクの先は、このディレクトリを変えずに、ファイルに
    /// 変わることがある。
    links: Vec<(OsString, Target)>,
}

/// 探すディレクトリを開いている間、読み取りのロックを取る。書き込みのロックを取れば、ほかのスレッドは1つも開いて
/// いない。
static OPEN: RwLock<()> = RwLock::new(());

impl Names {
    /// `dir` を読む。同時に開いたために足りなくなったなら、ほかのスレッドが閉じるのを待って、1つだけで読み直す。
    /// それでも足りなければ `None`。ほかの理由で読めなければ空。
    fn read(dir: &Path, patterns: &[Pattern]) -> Option<Names> {
        let read = || match fs::read_dir(dir) {
            Ok(opened) => Some(Names::of(opened, patterns)),
            Err(error) if is_shortage(&error) => None,
            Err(_) => Some(Names::default()),
        };
        let together = {
            let _open = OPEN.read().unwrap_or_else(PoisonError::into_inner);
            read()
        };
        together.or_else(|| {
            let _alone = OPEN.write().unwrap_or_else(PoisonError::into_inner);
            read()
        })
    }

    fn of(opened: fs::ReadDir, patterns: &[Pattern]) -> Names {
        let mut names = Names::default();
        for (entry, kind) in with_kinds(opened) {
            if kind == EntryKind::Dir {
                names.below.push(entry.file_name());
                continue;
            }
            let file = entry.path();
            if patterns.iter().any(|p| p.matches(&file)) {
                match kind {
                    EntryKind::Link => names.links.push((entry.file_name(), Target::of(&file))),
                    _ => names.files.push(entry.file_name()),
                }
            }
        }
        names
    }
}

/// 開けるファイルの数かメモリが足りないという、後では起きないかもしれないエラーか。
fn is_shortage(error: &io::Error) -> bool {
    // Linux と macOS で同じ番号
    const ENOMEM: i32 = 12;
    const ENFILE: i32 = 23;
    const EMFILE: i32 = 24;
    matches!(error.raw_os_error(), Some(ENOMEM | ENFILE | EMFILE))
}

impl Dir {
    fn read(start: usize, path: PathBuf, patterns: &[Pattern]) -> Dir {
        let look = Look::at(&path);
        // 見たときに無かったものは、その後にできていても、無いものとする(また無くなると、違いが分からない)
        let names = if look.exists() {
            Names::read(&path, patterns)
        } else {
            Some(Names::default())
        };
        Dir {
            start,
            path,
            look,
            names,
        }
    }

    /// もう1度読んでも、同じものが見つかるか。
    fn is_current(&self) -> bool {
        self.names.as_ref().is_some_and(|names| {
            self.look.still(&self.path)
                && (names.links.iter())
                    .all(|(name, target)| Target::of(&self.path.join(name)) == *target)
        })
    }
}

impl Search {
    pub fn new(root: &Path, sources: &[PathBuf], patterns: &[String]) -> Search {
        Search {
            root: root.to_path_buf(),
            sources: sources.to_vec(),
            patterns: patterns.to_vec(),
            groups: Vec::new(),
            starts: Vec::new(),
            dirs: Vec::new(),
        }
    }

    /// 前に呼んだときから変わったディレクトリを読み直す。[`Search::found`] が変わったかもしれなければ真。
    pub fn refresh(&mut self) -> bool {
        // 途中で止まったら、次に全てを読み直すように、終わるまで空にしておく
        let last = std::mem::take(&mut self.starts);
        let dirs = std::mem::take(&mut self.dirs);
        self.groups = groups(&self.root, &self.patterns);
        let starts = self.now_starts();
        let mut changed = starts != last;
        let mut known: HashMap<(usize, PathBuf), (Dir, bool)> = HashMap::new();
        if !changed {
            let current = each(&dirs, Dir::is_current);
            if current.iter().all(|current| *current) {
                self.starts = starts;
                self.dirs = dirs;
                return false;
            }
            known = dirs
                .into_iter()
                .zip(current)
                .map(|(dir, current)| ((dir.start, dir.path.clone()), (dir, current)))
                .collect();
        }
        let mut found = Vec::new();
        let mut level: Vec<(usize, PathBuf)> = starts
            .iter()
            .enumerate()
            .filter(|(_, start)| start.target.kind == Kind::Dir)
            .map(|(index, start)| (index, start.path.clone()))
            .collect();
        while !level.is_empty() {
            let read = each(&level, |place| match known.get(place) {
                Some((_, true)) => None,
                _ => {
                    let (start, path) = place;
                    let patterns = &self.groups[starts[*start].group].1;
                    Some(Dir::read(*start, path.clone(), patterns))
                }
            });
            let mut below = Vec::new();
            for (place, read) in level.iter().zip(read) {
                let before = known.remove(place).map(|(dir, _)| dir);
                changed |= (read.as_ref())
                    .is_some_and(|read| before.as_ref().is_none_or(|b| b.names != read.names));
                let Some(dir) = read.or(before) else { continue };
                let names = dir.names.iter().flat_map(|names| &names.below);
                below.extend(names.map(|name| (dir.start, dir.path.join(name))));
                found.push(dir);
            }
            level = below;
        }
        self.starts = starts;
        self.dirs = found;
        changed
    }

    fn now_starts(&self) -> Vec<Start> {
        let mut starts = Vec::new();
        for (group, (top, _)) in self.groups.iter().enumerate() {
            let start = |path: &Path| Start {
                group,
                path: path.to_path_buf(),
                target: Target::of(path),
            };
            let mut first = start(top);
            if first.target.kind == Kind::Unknown && !top.is_symlink() {
                // 無いか、調べられないディレクトリ
                first.target.kind = Kind::Dir;
            }
            let is_dir = first.target.kind == Kind::Dir;
            starts.push(first);
            if !is_dir {
                continue;
            }
            for dir in &self.sources {
                let dir = resolve(&self.root.join(dir));
                if through_link(top, &dir) {
                    let mut start = start(&dir);
                    start.target.kind = Kind::Dir;
                    starts.push(start);
                }
            }
        }
        starts
    }

    /// 最後に [`Search::refresh`] を呼んだときに見つかったもの。
    pub fn found(&self) -> Found {
        let mut found = Found::default();
        for start in &self.starts {
            let patterns = &self.groups[start.group].1;
            if start.target.kind != Kind::Dir && patterns.iter().any(|p| p.matches(&start.path)) {
                found.files.push(FoundFile {
                    path: start.path.clone(),
                    real: (start.target.real.clone()).unwrap_or_else(|| real_path(&start.path)),
                    exists: start.target.kind == Kind::File,
                });
            }
        }
        for dir in &self.dirs {
            let start = &self.starts[dir.start];
            // 途中にリンクは無いので、解決し直さなくても分かる
            let real =
                (start.target.real.as_ref()).map(|real| match dir.path.strip_prefix(&start.path) {
                    Ok(below) if below.as_os_str().is_empty() => real.clone(),
                    Ok(below) => real.join(below),
                    Err(_) => real_path(&dir.path),
                });
            let real_of = |name: &OsString| match &real {
                Some(real) => real.join(name),
                None => real_path(&dir.path.join(name)),
            };
            for name in dir.names.iter().flat_map(|names| &names.files) {
                found.files.push(FoundFile {
                    path: dir.path.join(name),
                    real: real_of(name),
                    exists: true,
                });
            }
            for (name, target) in dir.names.iter().flat_map(|names| &names.links) {
                if target.kind != Kind::Dir {
                    found.files.push(FoundFile {
                        path: dir.path.join(name),
                        real: target.real.clone().unwrap_or_else(|| real_of(name)),
                        exists: target.kind == Kind::File,
                    });
                }
            }
            if (self.groups[start.group].1)
                .iter()
                .any(|p| p.covers(&dir.path))
            {
                found
                    .dirs
                    .push(real.unwrap_or_else(|| real_path(&dir.path)));
            }
        }
        found
    }
}

/// `items` のそれぞれに `work` を行う。数が多ければ、分け合って同時に進める。
fn each<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    const CHUNK: usize = 64;
    if items.len() <= CHUNK {
        return items.iter().map(work).collect();
    }
    let threads = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let chunks: Vec<&[T]> = items.chunks(CHUNK).collect();
    parallel::each(threads, chunks.len(), |index| {
        chunks[index].iter().map(&work).collect::<Vec<R>>()
    })
    .into_iter()
    .flatten()
    .collect()
}

/// 探し始める場所ごとの、`patterns`。
fn groups(root: &Path, patterns: &[String]) -> Vec<(PathBuf, Vec<Pattern>)> {
    let mut by_top: BTreeMap<PathBuf, Vec<Pattern>> = BTreeMap::new();
    for pattern in patterns {
        let pattern = Pattern::new(root, pattern);
        by_top.entry(pattern.top.clone()).or_default().push(pattern);
    }
    by_top.into_iter().collect()
}

/// `top` の下の `dir` までの途中(`dir` 自身を含む)に、リンクがあるか。
fn through_link(top: &Path, dir: &Path) -> bool {
    dir.ancestors()
        .take_while(|path| path.starts_with(top) && *path != top)
        .any(Path::is_symlink)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Dir,
    /// リンクか、種類の分からないもの。
    Link,
    Other,
}

/// `dir` の直下の項目。読めなければ空。
fn entries(dir: &Path) -> impl Iterator<Item = (fs::DirEntry, EntryKind)> {
    fs::read_dir(dir).into_iter().flat_map(with_kinds)
}

fn with_kinds(opened: fs::ReadDir) -> impl Iterator<Item = (fs::DirEntry, EntryKind)> {
    opened.filter_map(Result::ok).map(|entry| {
        let kind = match entry.file_type() {
            Ok(kind) if kind.is_dir() => EntryKind::Dir,
            Ok(kind) if !kind.is_symlink() => EntryKind::Other,
            _ => EntryKind::Link,
        };
        (entry, kind)
    })
}

/// `dir` の下の全てのファイルを `visit` に渡す。ディレクトリへのリンクはたどらず、ファイルへのリンクは渡し、
/// リンク切れなどで調べられないものは渡さない。
pub fn walk(dir: &Path, visit: &mut impl FnMut(&Path)) {
    for (entry, kind) in entries(dir) {
        let path = &entry.path();
        match kind {
            EntryKind::Dir => walk(path, visit),
            EntryKind::Other => visit(path),
            EntryKind::Link => {
                if fs::metadata(path).is_ok_and(|metadata| !metadata.is_dir()) {
                    visit(path);
                }
            }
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
    use std::time::Duration;

    #[test]
    fn a_refreshed_search_finds_what_a_new_one_finds_after_every_kind_of_change() {
        use std::os::unix::fs::symlink;
        type Change = fn(&Path);
        let dir = tempfile::tempdir().unwrap();
        let root = &fs::canonicalize(dir.path()).unwrap();
        for sub in ["src/a/deep", "src/b", "far/src/in", "far/other", "out"] {
            fs::create_dir_all(root.join(sub)).unwrap();
        }
        for file in ["src/a/x.inc", "src/a/deep/y.inc", "far/src/in/z.inc", "f"] {
            fs::write(root.join(file), "").unwrap();
        }
        symlink("far", root.join("linked")).unwrap();
        symlink("../out", root.join("src/to_dir.inc")).unwrap();
        symlink("nowhere", root.join("src/broken.inc")).unwrap();
        let sources = [PathBuf::from("src"), PathBuf::from("linked/src")];
        let patterns = ["**/*.inc", "src/b/**", "later/*.inc", "src/a/x.inc"].map(str::to_owned);
        let found = |search: &Search| {
            let found = search.found();
            let mut files: Vec<_> = (found.files.into_iter())
                .map(|file| (file.path, file.real, file.exists))
                .collect();
            files.sort();
            let mut dirs = found.dirs;
            dirs.sort();
            (files, dirs)
        };
        let settle = || std::thread::sleep(Duration::from_millis(120));
        let mut search = Search::new(root, &sources, &patterns);
        assert!(search.refresh());
        settle();
        search.refresh();
        assert!(!search.refresh());

        let changes: [Change; 9] = [
            |root| fs::write(root.join("src/a/deep/new.inc"), "").unwrap(),
            |root| fs::remove_file(root.join("src/a/deep/y.inc")).unwrap(),
            |root| fs::rename(root.join("src/a/deep"), root.join("src/b/moved")).unwrap(),
            // リンクの先が、ディレクトリからファイルに替わる
            |root| {
                fs::remove_dir(root.join("out")).unwrap();
                fs::write(root.join("out"), "").unwrap();
            },
            |root| fs::write(root.join("src/nowhere"), "").unwrap(),
            |root| {
                fs::create_dir(root.join("later")).unwrap();
                fs::write(root.join("later/l.inc"), "").unwrap();
            },
            // `sources` に通るリンクの向きが変わる
            |root| {
                fs::remove_file(root.join("linked")).unwrap();
                symlink("far/other", root.join("linked")).unwrap();
            },
            |root| {
                fs::create_dir(root.join("far/other/src")).unwrap();
                fs::write(root.join("far/other/src/o.inc"), "").unwrap();
            },
            // ディレクトリが、同じ名前のリンクに替わる
            |root| {
                fs::rename(root.join("src/a"), root.join("src/c")).unwrap();
                symlink("c", root.join("src/a")).unwrap();
            },
        ];
        for (index, change) in changes.into_iter().enumerate() {
            settle();
            search.refresh();
            let before = found(&search);

            change(root);

            assert!(search.refresh(), "{index}");
            let mut new = Search::new(root, &sources, &patterns);
            new.refresh();
            assert_eq!(found(&search), found(&new), "{index}");
            assert_ne!(found(&search), before, "{index}");
        }
    }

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
