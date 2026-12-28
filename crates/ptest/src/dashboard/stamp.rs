//! 画面の内容を決めるファイルが変わったかを、内容を読まずに確かめる。

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use ptest_core::affected::watch::{self, Search};
use ptest_core::config::{CONFIG_FILE, Config};
use ptest_core::parallel;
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
                let mut reals = Seen::default();
                for real in last.search.found().into_reals() {
                    reals.add(&[real.as_os_str().as_encoded_bytes()]);
                }
                last.reals = reals;
            }
            last.checked = Some(started);
        }
        last.reals
    }
}

/// 画面の内容を決める全てのファイルの、場所と大きさと変更の時刻をまとめたもの。
pub struct Stamp {
    results: Results,
    files: Seen,
    /// 取ったときに、最後の変更から時間が経っていたか。
    settled: bool,
}

impl Stamp {
    pub fn take(root: &Path, watched: &Watched) -> Stamp {
        let results = Results::take(root, watched);
        let skipped = root.join(ptest_runner::library::PTEST_DIR);
        let php = |name: &[u8]| name.ends_with(b".php");
        let dirs = watched.tests.iter().chain(&watched.sources);
        let mut files = tree(dirs.map(|dir| root.join(dir)).collect(), &skipped, php);
        let stores = vec![ptest_runner::store::dir(root), judged::dir(root)];
        files.merge(&tree(stores, &skipped, |_| true));
        let now = SystemTime::now();
        Stamp {
            settled: files.older_than(now) && results.0.older_than(now),
            results,
            files,
        }
    }

    /// 次に同じものを取れたら、間に何も変わっていないと言えるか。
    pub fn settled(&self) -> bool {
        self.settled
    }

    /// 次に何を取っても、変わったとみなす。
    pub fn unsettle(&mut self) {
        self.settled = false;
    }

    /// `self` の後に取った `now` まで、何も変わっていないか。
    pub fn still(&self, now: &Stamp) -> bool {
        self.settled && self.results.same(&now.results) && self.files.same(&now.files)
    }

    /// `self` の後に取った `now` まで、設定、保存した結果、除外するファイルが変わっていないか。
    pub fn results_still(&self, now: &Results) -> bool {
        self.settled && self.results.same(now)
    }
}

/// [`Stamp`] のうち、ソースとテストのファイルを1つずつ見ずに分かるもの。
pub struct Results(Seen);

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
        seen.merge(&watched.excluded());
        Results(seen)
    }

    fn same(&self, other: &Results) -> bool {
        self.0.same(&other.0)
    }
}

/// `path` のファイル1つの状態をまとめた値。
pub fn state_of(path: &Path) -> u64 {
    let mut seen = Seen::default();
    seen.path(path);
    seen.sum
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
    /// 最後の変更の時刻。
    newest: SystemTime,
}

impl Default for Seen {
    fn default() -> Seen {
        Seen {
            sum: 0,
            count: 0,
            newest: SystemTime::UNIX_EPOCH,
        }
    }
}

impl Seen {
    /// 最後の変更から `now` までに、[`watch::settled`] といえるだけの時間が経っているか。
    fn older_than(&self, now: SystemTime) -> bool {
        watch::settled(self.newest, now)
    }

    fn same(&self, other: &Seen) -> bool {
        (self.sum, self.count) == (other.sum, other.count)
    }

    fn merge(&mut self, other: &Seen) {
        self.sum = self.sum.wrapping_add(other.sum);
        self.count += other.count;
        self.newest = self.newest.max(other.newest);
    }

    fn add(&mut self, parts: &[&[u8]]) {
        self.sum = self.sum.wrapping_add(xxh64(&parts.concat()));
        self.count += 1;
    }

    /// `path` の状態。リンクは、リンクの先と、その場所を見る。
    fn path(&mut self, path: &Path) {
        let name = path.as_os_str().as_encoded_bytes();
        let real = fs::canonicalize(path).unwrap_or_default();
        self.file(
            &[name, b"\0", real.as_os_str().as_encoded_bytes()].concat(),
            fs::metadata(path).ok(),
        );
    }

    fn file(&mut self, name: &[u8], meta: Option<fs::Metadata>) {
        let Some(meta) = meta else {
            self.add(&[name, &[0, 1]]);
            return;
        };
        let state = [
            meta.len(),
            meta.ino(),
            meta.dev(),
            meta.mtime().cast_unsigned(),
            meta.mtime_nsec().cast_unsigned(),
            meta.ctime().cast_unsigned(),
            meta.ctime_nsec().cast_unsigned(),
        ]
        .map(u64::to_le_bytes);
        let changed = SystemTime::UNIX_EPOCH
            + Duration::new(
                u64::try_from(meta.ctime()).unwrap_or(0),
                u32::try_from(meta.ctime_nsec()).unwrap_or(0),
            );
        self.newest = self.newest.max(changed);
        self.add(&[name, &[0], state.as_flattened()]);
    }
}

/// `dirs` の下の、名前が `wanted` に当たる全てのファイル。`skipped` の中と、ディレクトリへのリンクの先は見ない。
/// 数万のファイルを1つずつ見るので、同じ深さのディレクトリを分け合って同時に進める。
fn tree(dirs: Vec<PathBuf>, skipped: &Path, wanted: impl Fn(&[u8]) -> bool + Sync) -> Seen {
    let mut all = Seen::default();
    for dir in &dirs {
        let real = fs::canonicalize(dir).unwrap_or_default();
        all.add(&[real.as_os_str().as_encoded_bytes()]);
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
fn list(dir: &Path, skipped: &Path, wanted: impl Fn(&[u8]) -> bool) -> (Seen, Vec<PathBuf>) {
    let mut seen = Seen::default();
    let mut below = Vec::new();
    let place = dir.as_os_str().as_encoded_bytes();
    let Ok(entries) = fs::read_dir(dir) else {
        seen.add(&[place, &[0, 0]]);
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
            seen.file(&[&place, name].concat(), entry.metadata().ok());
        } else {
            seen.path(&entry.path());
        }
    }
    (seen, below)
}
