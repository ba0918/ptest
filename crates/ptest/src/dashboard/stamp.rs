//! 画面の内容を決めるファイルが変わったかを、内容を読まずに確かめる。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Instant, SystemTime};

use ptest_core::affected::watch::Search;
use ptest_core::config::{CONFIG_FILE, Config, DEFAULT_BOOTSTRAP};
use ptest_core::discovery::files::{is_php, resolve, top};
use ptest_core::parallel;
use ptest_core::unchanged::{Look, Paths, Trust};
use ptest_core::xxh64::xxh64;
use ptest_runner::judged;

use crate::cpu_count;

/// 画面の内容を決めるファイルのうち、設定で決まるもの。
pub struct Watched {
    /// テストとソースのディレクトリ(設定に書いたまま)。
    dirs: Vec<PathBuf>,
    /// 準備ファイル。無ければ、できると使う既定のもの。
    bootstrap: PathBuf,
    /// ブラウザテストのディレクトリ。
    browser: Option<PathBuf>,
    php: String,
    excluded: Mutex<Excluded>,
}

/// `sources_exclude` に当たるもの。
struct Excluded {
    search: Search,
    /// 当たるものの、実体のパス。
    reals: Paths,
    /// 最後に確かめ始めた時刻。
    checked: Option<Instant>,
}

impl Watched {
    pub fn of(root: &Path, config: &Config) -> Watched {
        Watched {
            dirs: config
                .tests
                .iter()
                .chain(&config.sources)
                .cloned()
                .collect(),
            bootstrap: (config.bootstrap.clone()).unwrap_or_else(|| DEFAULT_BOOTSTRAP.into()),
            browser: (config.browser.as_ref()).map(|browser| browser.directory.clone()),
            php: config.php.clone(),
            excluded: Mutex::new(Excluded {
                search: Search::new(root, &config.sources, &config.sources_exclude),
                reals: Paths::default(),
                checked: None,
            }),
        }
    }

    /// `sources_exclude` に今当たるもの。
    fn excluded(&self) -> Paths {
        let arrived = Instant::now();
        let mut last = self.excluded.lock().unwrap_or_else(PoisonError::into_inner);
        // 待っている間に、他のリクエストが確かめ始めて終えていれば、その結果は、届いたときより新しい
        if last.checked.is_none_or(|at| at < arrived) {
            let started = Instant::now();
            if last.search.refresh() {
                last.reals = last.search.found().into_reals().iter().collect();
            }
            last.checked = Some(started);
        }
        last.reals
    }
}

/// ソースとテストのファイルを1つずつ見ずに分かるもの。
pub struct Results {
    /// 設定、準備ファイル、ブラウザテストのディレクトリの場所、php のコマンドのファイル。
    settings: Seen,
    /// 保存した結果のディレクトリと、確認済みの記録のファイル。
    stores: Seen,
    /// `sources_exclude` に当たるもの。
    pub excluded: Paths,
}

impl Results {
    pub fn take(root: &Path, watched: &Watched) -> Results {
        let mut settings = Seen::default();
        settings.path(&root.join(CONFIG_FILE));
        settings.path(&root.join(&watched.bootstrap));
        if let Some(browser) = &watched.browser {
            settings.dir(&root.join(browser));
        }
        settings.path(&command(root, &watched.php));
        let mut stores = Seen::default();
        stores.path(&root.join(ptest_core::accepted::FILE));
        // 保存は名前を替えて書くので、中のファイルが変わると、ディレクトリの変更の時刻が変わる
        for dir in [ptest_runner::store::dir(root), judged::dir(root)] {
            stores.path(&dir);
        }
        Results {
            settings,
            stores,
            excluded: watched.excluded(),
        }
    }

    /// `self` の後に取った `now` まで、何も変わっていないか。
    pub fn still(&self, now: &Results) -> bool {
        self.settings_still(now) && self.stores.still(&now.stores)
    }

    /// `self` の後に取った `now` まで、設定と除外するファイルが変わっていないか。
    pub fn settings_still(&self, now: &Results) -> bool {
        self.settings.still(&now.settings) && self.excluded == now.excluded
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

    /// 同じ状態か。間に変わっていないとは言えない。
    pub fn same(&self, other: &SeenFile) -> bool {
        self.0.same(&other.0)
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
pub struct Seen {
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
    /// `self` の後に見た `now` まで、変わっていないと言えるか。
    pub fn still(&self, now: &Seen) -> bool {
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

    /// ディレクトリ `path` があるかと、その場所。中が変わっても、変わったことにしない。
    fn dir(&mut self, path: &Path) {
        self.dir_at(path, &real_dir(path));
    }

    /// [`Seen::dir`] の、[`real_dir`] が `real` のもの。
    fn dir_at(&mut self, path: &Path, real: &Path) {
        let name = path.as_os_str().as_encoded_bytes();
        self.add(&[name, b"\0", real.as_os_str().as_encoded_bytes()]);
    }

    /// `path` の状態。リンクは、リンクの先と、その場所を見る。先を調べられないリンクは、何も無いのとは違うものに
    /// する(設定のファイルなら、エラーになる)。
    fn path(&mut self, path: &Path) {
        let name = path.as_os_str().as_encoded_bytes();
        let real = fs::canonicalize(path).unwrap_or_default();
        let look = Look::at(path);
        self.trust = self.trust.min(look.trust);
        let state = look.bytes();
        let state = match &state {
            Some(state) => state.as_flattened(),
            None if fs::symlink_metadata(path).is_ok() => &[2],
            None => &[1],
        };
        self.add(&[
            name,
            b"\0",
            real.as_os_str().as_encoded_bytes(),
            &[0],
            state,
        ]);
    }
}

/// ディレクトリ `path` の実体のパス。ディレクトリでなければ空。
fn real_dir(path: &Path) -> PathBuf {
    let real = fs::canonicalize(path).ok();
    real.filter(|real| real.is_dir()).unwrap_or_default()
}

/// テストかソースのファイル1つを見たときの状態。数万のファイルの分を持つので、[`Look`] の状態はハッシュにする。
#[derive(Clone, Copy)]
pub struct State {
    hash: u64,
    trust: Trust,
}

impl State {
    pub fn of(look: &Look) -> State {
        State {
            hash: look.of_entry(0, "".as_ref()),
            trust: look.trust,
        }
    }

    /// `self` の後に見た `now` まで、変わっていないと言えるか。
    pub fn still(&self, now: &State) -> bool {
        self.hash == now.hash && self.trust.holds()
    }

    /// 同じ状態か。間に変わっていないとは言えない。
    pub fn is_same(&self, other: &State) -> bool {
        self.hash == other.hash
    }

    /// 次に何を見ても、変わったとみなすもの。
    pub fn doubted(self) -> State {
        State {
            trust: Trust::Never,
            ..self
        }
    }
}

/// [`key`] ごとの、見たときの状態。
pub type Known = HashMap<u64, State>;

/// テストかソースのファイル `path` の見分け方。
pub fn key(path: &Path) -> u64 {
    let dir = path.parent().unwrap_or(path);
    key_in(
        Paths::place(dir),
        path.file_name().unwrap_or_default().as_encoded_bytes(),
    )
}

fn key_in(place: u64, name: &[u8]) -> u64 {
    xxh64(&[&place.to_le_bytes(), name].concat())
}

/// テストとソースのディレクトリの下で見たもの。
#[derive(Default)]
pub struct Tree {
    /// ファイルごとに見ないもの: 探し始める場所、リンクなどの通常でないファイル、読めないディレクトリ。
    pub fixed: Seen,
    /// 通常のファイルの [`key`]。
    pub keys: Vec<u64>,
    /// `known` と同じだと言えない通常のファイルの、パスと、今の状態。
    pub changed: Vec<(PathBuf, State)>,
}

/// 1つのスレッドに少なくとも任せるディレクトリの数。少ないと、見る時間より、スレッドを作る時間の方が長い。
const DIRS_PER_THREAD: usize = 32;

/// テストとソースのディレクトリの下の、`.php` ファイル。ルートの `.ptest/` の中と、ディレクトリへのリンクの先は見ない。
/// 数万のファイルを1つずつ見るので、同じ深さのディレクトリを分け合って同時に進める。
pub fn tree(root: &Path, watched: &Watched, known: &Known) -> Tree {
    let resolved = resolve(root);
    let skipped = resolved.join(ptest_runner::library::PTEST_DIR);
    let mut all = Tree::default();
    // 計画が探すのと同じパスにする
    let mut tops: Vec<(PathBuf, PathBuf)> = (watched.dirs.iter())
        .map(|dir| {
            let dir = top(&resolved, dir);
            let real = real_dir(&dir);
            (dir, real)
        })
        .collect();
    for (dir, real) in &tops {
        all.fixed.dir_at(dir, real);
    }
    tops.sort();
    let mut level: Vec<PathBuf> = Vec::new();
    for (at, (dir, real)) in tops.iter().enumerate() {
        // 上のディレクトリから見つかるものは、2度見ない。間にリンクがあれば、上のディレクトリからは見つからない
        let found = tops[..at].iter().any(|(above, real_above)| {
            (dir.strip_prefix(above)).is_ok_and(|below| *real == real_above.join(below))
        });
        if !found {
            level.push(dir.clone());
        }
    }
    while !level.is_empty() {
        level.retain(|dir| !dir.starts_with(&skipped));
        let threads = cpu_count().get().min(level.len().div_ceil(DIRS_PER_THREAD));
        let found = parallel::each(threads, level.len(), |index| list(&level[index], known));
        level = Vec::new();
        for (seen, below) in found {
            all.fixed.merge(&seen.fixed);
            all.keys.extend(seen.keys);
            all.changed.extend(seen.changed);
            level.extend(below);
        }
    }
    all
}

/// `dir` の直下の、`.php` ファイルと、ディレクトリ。
fn list(dir: &Path, known: &Known) -> (Tree, Vec<PathBuf>) {
    let mut seen = Tree::default();
    let mut below = Vec::new();
    let looked = SystemTime::now();
    let Ok(entries) = fs::read_dir(dir) else {
        (seen.fixed).add(&[dir.as_os_str().as_encoded_bytes(), &[0, 0]]);
        return (seen, below);
    };
    let place = Paths::place(dir);
    for entry in entries.filter_map(Result::ok) {
        let kind = entry.file_type().ok();
        if kind.is_some_and(|kind| kind.is_dir()) {
            below.push(entry.path());
            continue;
        }
        let name = entry.file_name();
        if !is_php(Path::new(&name)) {
            continue;
        }
        if !kind.is_some_and(|kind| kind.is_file()) {
            seen.fixed.path(&entry.path());
            continue;
        }
        // 開いてあるディレクトリから調べるので、パスを初めから辿るより速い
        let look = Look::of(entry.metadata().ok().as_ref(), looked);
        let key = key_in(place, name.as_encoded_bytes());
        let state = State::of(&look);
        seen.keys.push(key);
        if !known.get(&key).is_some_and(|known| known.still(&state)) {
            seen.changed.push((entry.path(), state));
        }
    }
    (seen, below)
}
