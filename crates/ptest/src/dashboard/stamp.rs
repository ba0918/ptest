//! 画面の内容を決めるファイルが変わったかを、内容を読まずに確かめる。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Instant, SystemTime};

use ptest_core::affected::watch::Search;
use ptest_core::config::{CONFIG_FILE, Config};
use ptest_core::parallel;
use ptest_core::unchanged::{Look, Trust};
use ptest_core::xxh64::xxh64;
use ptest_runner::judged;

use crate::cpu_count;

/// 画面の内容を決めるファイルのうち、設定で決まるもの。
pub struct Watched {
    tests: Vec<PathBuf>,
    sources: Vec<PathBuf>,
    bootstrap: Option<PathBuf>,
    php: String,
    excluded: Mutex<Excluded>,
}

/// `sources_exclude` に当たるもの。
struct Excluded {
    search: Search,
    /// 当たるものの、実体のパス。
    reals: Seen,
    /// 最後に確かめ始めた時刻。
    checked: Option<Instant>,
}

impl Watched {
    pub fn of(root: &Path, config: &Config) -> Watched {
        Watched {
            tests: config.tests.clone(),
            sources: config.sources.clone(),
            bootstrap: config.bootstrap.clone(),
            php: config.php.clone(),
            excluded: Mutex::new(Excluded {
                search: Search::new(root, &config.sources, &config.sources_exclude),
                reals: Seen::default(),
                checked: None,
            }),
        }
    }

    /// `sources_exclude` に今当たるもの。
    fn excluded(&self) -> Seen {
        let arrived = Instant::now();
        let mut last = self.excluded.lock().unwrap_or_else(PoisonError::into_inner);
        // 待っている間に、他のリクエストが確かめ始めて終えていれば、その結果は、届いたときより新しい
        if last.checked.is_none_or(|at| at < arrived) {
            let started = Instant::now();
            if last.search.refresh() {
                last.reals = Seen::paths(&last.search.found().into_reals());
            }
            last.checked = Some(started);
        }
        last.reals
    }
}

/// 画面の内容を決める全てのファイルの、場所と状態をまとめたもの。
pub struct Stamp {
    results: Results,
    files: Seen,
    /// ファイルのあるディレクトリ。
    dirs: Seen,
}

impl Stamp {
    pub fn take(root: &Path, watched: &Watched) -> Stamp {
        let mut dirs = Seen::default();
        // 設定などのファイルと、多くはテストとソースのディレクトリがある所
        dirs.path(root);
        let results = Results::take(root, watched);
        let skipped = root.join(ptest_runner::library::PTEST_DIR);
        let php = |name: &[u8]| name.ends_with(b".php");
        let tops = watched.tests.iter().chain(&watched.sources);
        let mut found = tree(tops.map(|dir| root.join(dir)).collect(), &skipped, php);
        let stores = vec![ptest_runner::store::dir(root), judged::dir(root)];
        found.merge(&tree(stores, &skipped, |_| true));
        dirs.merge(&found.dirs);
        Stamp {
            results,
            files: found.files,
            dirs,
        }
    }

    /// 次に同じものを取れたら、間に何も変わっていないと言えるか。
    pub fn settled(&self) -> bool {
        self.files.trust.holds() && self.results.seen.trust.holds()
    }

    /// 次に何を取っても、変わったとみなす。
    pub fn unsettle(&mut self) {
        self.files.trust = Trust::Never;
        self.results.seen.trust = Trust::Never;
    }

    /// `self` の後に取った `now` まで、何も変わっていないか。
    pub fn still(&self, now: &Stamp) -> bool {
        self.results.still(&now.results) && self.files.still(&now.files)
    }

    /// `self` の後に取った `now` までの間に、変わって元に戻ったものも無いか。ディレクトリの項目を足すか消すか移すと、
    /// 元に戻しても、そのディレクトリの状態は変わる。画面に関わらない項目でも変わるので、使い回すかは [`Stamp::still`]
    /// で決める。
    pub fn untouched(&self, now: &Stamp) -> bool {
        self.still(now) && self.dirs.still(&now.dirs)
    }

    /// 取ったときに `sources_exclude` に当たっていたものの、実体のパスが `reals` か。
    pub fn excludes(&self, reals: &HashSet<PathBuf>) -> bool {
        self.results.excluded.same(&Seen::paths(reals))
    }

    /// `self` の後に取った `now` まで、設定、保存した結果、除外するファイルが変わっていないか。
    pub fn results_still(&self, now: &Results) -> bool {
        self.results.still(now)
    }
}

/// [`Stamp`] のうち、ソースとテストのファイルを1つずつ見ずに分かるもの。
pub struct Results {
    seen: Seen,
    /// `sources_exclude` に当たるもの。
    excluded: Seen,
}

impl Results {
    pub fn take(root: &Path, watched: &Watched) -> Results {
        let mut seen = Seen::default();
        for file in [CONFIG_FILE, ptest_core::accepted::FILE] {
            seen.path(&root.join(file));
        }
        if let Some(bootstrap) = &watched.bootstrap {
            seen.path(&root.join(bootstrap));
        }
        seen.path(&command(root, &watched.php));
        // 保存は名前を替えて書くので、中のファイルが変わると、ディレクトリの変更の時刻が変わる
        for dir in [ptest_runner::store::dir(root), judged::dir(root)] {
            seen.path(&dir);
        }
        Results {
            seen,
            excluded: watched.excluded(),
        }
    }

    fn still(&self, now: &Results) -> bool {
        self.seen.still(&now.seen) && self.excluded.still(&now.excluded)
    }
}

/// 見たファイル1つ。
pub struct SeenFile(Seen);

impl SeenFile {
    pub fn at(path: &Path) -> SeenFile {
        let mut seen = Seen::default();
        seen.path(path);
        SeenFile(seen)
    }

    /// `self` の後に見た `now` まで、変わっていないか。
    pub fn still(&self, now: &SeenFile) -> bool {
        self.0.still(&now.0)
    }
}

/// 設定の `php` のコマンド `name` のファイル。見つからなければ `name` のまま。
pub fn command(root: &Path, name: &str) -> PathBuf {
    if name.contains('/') {
        return root.join(name);
    }
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .map(|dir| root.join(dir).join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// 見つけたもののまとめ。見つけた順番で変わらない。
#[derive(Clone, Copy)]
struct Seen {
    /// 1つずつのハッシュの和。
    sum: u64,
    count: u64,
    /// 全てについて言えるもの。
    trust: Trust,
}

impl Default for Seen {
    fn default() -> Seen {
        Seen {
            sum: 0,
            count: 0,
            trust: Trust::Always,
        }
    }
}

impl Seen {
    /// パスそのもの(状態は見ない)。
    fn paths(paths: &HashSet<PathBuf>) -> Seen {
        let mut seen = Seen::default();
        for path in paths {
            seen.add(&[path.as_os_str().as_encoded_bytes()]);
        }
        seen
    }

    /// `self` の後に見た `now` まで、変わっていないと言えるか。
    fn still(&self, now: &Seen) -> bool {
        self.same(now) && self.trust.holds()
    }

    fn same(&self, other: &Seen) -> bool {
        (self.sum, self.count) == (other.sum, other.count)
    }

    fn merge(&mut self, other: &Seen) {
        self.sum = self.sum.wrapping_add(other.sum);
        self.count += other.count;
        self.trust = self.trust.min(other.trust);
    }

    fn add(&mut self, parts: &[&[u8]]) {
        self.sum = self.sum.wrapping_add(xxh64(&parts.concat()));
        self.count += 1;
    }

    /// `path` の状態。リンクは、リンクの先と、その場所を見る。
    fn path(&mut self, path: &Path) {
        let name = path.as_os_str().as_encoded_bytes();
        let real = fs::canonicalize(path).unwrap_or_default();
        self.look(
            &[name, b"\0", real.as_os_str().as_encoded_bytes()].concat(),
            &Look::at(path),
        );
    }

    fn look(&mut self, name: &[u8], look: &Look) {
        self.trust = self.trust.min(look.trust);
        match look.bytes() {
            Some(state) => self.add(&[name, &[0], state.as_flattened()]),
            None => self.add(&[name, &[0, 1]]),
        }
    }
}

/// ディレクトリの下で見たもの。
#[derive(Default)]
struct Tree {
    files: Seen,
    dirs: Seen,
}

impl Tree {
    fn merge(&mut self, other: &Tree) {
        self.files.merge(&other.files);
        self.dirs.merge(&other.dirs);
    }
}

/// `dirs` の下の、名前が `wanted` に当たる全てのファイル。`skipped` の中と、ディレクトリへのリンクの先は見ない。
/// 数万のファイルを1つずつ見るので、同じ深さのディレクトリを分け合って同時に進める。
fn tree(dirs: Vec<PathBuf>, skipped: &Path, wanted: impl Fn(&[u8]) -> bool + Sync) -> Tree {
    let mut all = Tree::default();
    for dir in &dirs {
        let real = fs::canonicalize(dir).unwrap_or_default();
        all.files.add(&[real.as_os_str().as_encoded_bytes()]);
    }
    let mut level = dirs;
    while !level.is_empty() {
        let found = parallel::each(cpu_count().get(), level.len(), |index| {
            list(&level[index], skipped, &wanted)
        });
        level = Vec::new();
        for (seen, below) in found {
            all.merge(&seen);
            level.extend(below);
        }
    }
    all
}

/// `dir` の直下の、`wanted` に当たるファイルと、ディレクトリ。
fn list(dir: &Path, skipped: &Path, wanted: impl Fn(&[u8]) -> bool) -> (Tree, Vec<PathBuf>) {
    let mut seen = Tree::default();
    let mut below = Vec::new();
    let place = dir.as_os_str().as_encoded_bytes();
    let looked = SystemTime::now();
    seen.dirs.look(place, &Look::at(dir));
    let Ok(entries) = fs::read_dir(dir) else {
        seen.files.add(&[place, &[0, 0]]);
        return (seen, below);
    };
    let place = xxh64(place).to_le_bytes();
    for entry in entries.filter_map(Result::ok) {
        let kind = entry.file_type().ok();
        if kind.is_some_and(|kind| kind.is_dir()) {
            let path = entry.path();
            if path != skipped {
                below.push(path);
            }
            continue;
        }
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        if !wanted(name) {
            continue;
        }
        if kind.is_some_and(|kind| kind.is_file()) {
            // 開いてあるディレクトリから調べるので、パスを初めから辿るより速い
            let look = Look::of(entry.metadata().ok().as_ref(), looked);
            seen.files.look(&[&place, name].concat(), &look);
        } else {
            seen.files.path(&entry.path());
        }
    }
    (seen, below)
}
