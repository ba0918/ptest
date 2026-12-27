//! 画面に出すプロジェクトの内容。保存した結果とソースから作り、それらが変わるまで使い回す。

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use ptest_core::config::{CONFIG_FILE, Config};
use ptest_core::coverage::Fingerprint;
use ptest_core::instrument::{InstrumentError, Outline, with_instrumenter};
use ptest_core::mutation::Mutations;
use ptest_core::php_version::PhpFacts;
use ptest_core::problem::{Problem, ProblemKind, path_text};
use ptest_core::xxh64::xxh64;
use ptest_core::{ReportPlan, ReportTest};
use ptest_runner::judged::{self, FunctionKey, JudgedFunction, JudgedMutant, Saved};

use crate::cpu_count;
use crate::report::{Moved, Records, Wanted, no_coverage, now_shapes, records, uncovered};

/// `killed` でない mutant の状態。画面に出す順。
pub const STATUSES: [&str; 5] = [
    "survived",
    "no_tests",
    "no_record",
    "excluded_tests",
    "load_only",
];

/// [`STATUSES`] の順の件数。
pub type MutantCounts = [u64; STATUSES.len()];

/// 計装の対象のファイル1つ。
pub struct Entry {
    /// 出力に使う形のパス。
    pub path: String,
    display: PathBuf,
    real: PathBuf,
    /// 解析したときの内容。
    original: Fingerprint,
    /// 通った行の数と分母。
    pub lines: (u64, u64),
    /// 通った側の数と分母。
    pub sides: (u64, u64),
    /// 記録の後に変わった関数の数。
    pub stale: usize,
    pub mutants: MutantCounts,
    /// 今の位置に移した記録(テストの ID は持たない)。
    pub moved: Moved,
}

/// 画面に出すプロジェクトの内容。
pub struct Model {
    root: PathBuf,
    php: PhpFacts,
    conditions: bool,
    tests: Vec<(PathBuf, Vec<ReportTest>)>,
    /// パスのバイト列の昇順。
    pub files: Vec<Entry>,
    pub short_tag_files: Vec<PathBuf>,
    /// 使える記録の無いテストの件数。
    pub missing: usize,
    /// カバレッジを最後に保存した日時。
    pub covered_at: Option<SystemTime>,
    /// `ptest mutate` の結果を最後に保存した日時。使える結果が1件も無ければ `None`。
    pub judged_at: Option<SystemTime>,
    judged: HashMap<FunctionKey, JudgedFunction>,
    /// 確認済みの記録の、mutant の ID ごとの関数の中身のハッシュ。
    accepted: HashMap<String, String>,
}

/// ファイル1つの今の内容と解析。
pub struct Source {
    pub bytes: Vec<u8>,
    pub outline: Outline,
    pub mutations: Mutations,
}

/// 関数の mutant の結果の新しさ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Judgement {
    Fresh,
    /// 判定した後に、関数の中身が変わった。
    Stale,
    Absent,
}

impl Model {
    /// ディレクトリ `dir`(空なら全体)の下のファイル。
    pub fn under(&self, dir: &str) -> &[Entry] {
        if dir.is_empty() {
            return &self.files;
        }
        let prefix = format!("{dir}/");
        let start = self.files.partition_point(|f| f.path < prefix);
        let count = self.files[start..].partition_point(|f| f.path.starts_with(&prefix));
        &self.files[start..start + count]
    }

    pub fn file(&self, path: &str) -> Option<&Entry> {
        self.files
            .binary_search_by(|f| f.path.as_str().cmp(path))
            .ok()
            .map(|index| &self.files[index])
    }

    /// `entry` の今の内容。このモデルを作った後に変わっていれば `None`。
    pub fn source(&self, entry: &Entry) -> Option<Source> {
        let bytes = fs::read(&entry.real).ok()?;
        if Fingerprint::of(&bytes) != entry.original {
            return None;
        }
        let (outline, mutations) = with_instrumenter(|instrumenter| {
            let path = entry.display.to_string_lossy();
            let outline = instrumenter.outline(&bytes, self.php.syntax)?;
            let mutations = instrumenter
                .mutations(&bytes, self.php.syntax, &path, self.conditions)
                .map_err(InstrumentError::Syntax)?;
            Ok::<_, InstrumentError>((outline, mutations))
        })
        .ok()?
        .ok()?;
        Some(Source {
            bytes,
            outline,
            mutations,
        })
    }

    /// `mutations`([`Entry`] のファイル `path` のもの)の、関数ごとの結果の新しさ。
    pub fn judgements(&self, path: &str, mutations: &Mutations) -> Vec<Judgement> {
        self.judged_functions(path, mutations)
            .into_iter()
            .zip(&mutations.functions)
            .map(|(judged, function)| match judged {
                Some(judged) if judged.hash == function.hash => Judgement::Fresh,
                Some(_) => Judgement::Stale,
                None => Judgement::Absent,
            })
            .collect()
    }

    /// `mutations` の関数ごとの、保存した結果。
    fn judged_functions(&self, path: &str, mutations: &Mutations) -> Vec<Option<&JudgedFunction>> {
        mutations
            .functions
            .iter()
            .zip(mutations.ordinals())
            .map(|(function, ordinal)| {
                self.judged.get(&FunctionKey {
                    file: path.to_owned(),
                    name: function.name.clone(),
                    ordinal,
                })
            })
            .collect()
    }

    /// `mutations` のうち画面に出す mutant の、位置と保存した結果。保存した後に中身が変わった関数のものと、
    /// 確認済みのものは出さない。
    pub fn shown(&self, path: &str, mutations: &Mutations) -> Vec<(usize, &JudgedMutant)> {
        let by_id: Vec<Option<HashMap<&str, &JudgedMutant>>> = self
            .judged_functions(path, mutations)
            .into_iter()
            .zip(&mutations.functions)
            .map(|(judged, function)| {
                let judged = judged.filter(|j| j.hash == function.hash)?;
                Some(judged.mutants.iter().map(|m| (m.id.as_str(), m)).collect())
            })
            .collect();
        mutations
            .mutants
            .iter()
            .enumerate()
            .filter_map(|(index, mutant)| {
                let judged = *by_id[mutant.unit].as_ref()?.get(mutant.id.as_str())?;
                // 確認済みにできるのは survived だけで、他の状態の記録は `ptest mutate` でも効かない
                let accepted = judged.status == "survived"
                    && self.accepted.get(&mutant.id)
                        == Some(&mutations.functions[mutant.unit].hash);
                (!accepted).then_some((index, judged))
            })
            .collect()
    }

    /// `entry` の、テストの ID を持つ記録。
    pub fn tests_of(&self, entry: &Entry, source: &Source, wanted: Wanted) -> Moved {
        let files = [(entry.display.as_path(), &source.outline.shape)];
        records(&self.root, &self.php, &self.tests, &files, wanted)
            .moved
            .pop()
            .unwrap_or_default()
    }

    /// `ptest mutate` の結果の mutant を数えて、ファイルに入れる。
    fn count_mutants(&mut self) -> io::Result<()> {
        let mut with_mutants: Vec<&str> = self
            .judged
            .values()
            .filter(|f| !f.mutants.is_empty())
            .map(|f| f.key.file.as_str())
            .collect();
        with_mutants.sort_unstable();
        with_mutants.dedup();
        let indexes: Vec<usize> = with_mutants
            .into_iter()
            .filter_map(|path| {
                self.files
                    .binary_search_by(|f| f.path.as_str().cmp(path))
                    .ok()
            })
            .collect();
        let files: Vec<(&Path, &Path)> = indexes
            .iter()
            .map(|&i| {
                (
                    self.files[i].display.as_path(),
                    self.files[i].real.as_path(),
                )
            })
            .collect();
        let found = ptest_core::mutation::over_mutations(
            &files,
            self.php.syntax,
            self.conditions,
            cpu_count(),
            |at, mutations| {
                let path = &self.files[indexes[at]].path;
                count(self.shown(path, mutations).into_iter())
            },
        )?;
        for (index, counts) in indexes.into_iter().zip(found) {
            self.files[index].mutants = counts.unwrap_or_default();
        }
        Ok(())
    }
}

/// 状態ごとの件数。
pub fn count<'m>(shown: impl Iterator<Item = (usize, &'m JudgedMutant)>) -> MutantCounts {
    let mut counts = MutantCounts::default();
    for (_, mutant) in shown {
        if let Some(at) = STATUSES.iter().position(|status| *status == mutant.status) {
            counts[at] += 1;
        }
    }
    counts
}

/// 今の [`Model`] を作るもの。元のファイルが変わるまで、作ったものを使い回す。
pub struct Models {
    root: PathBuf,
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    built: Option<(Stamp, Watched, Arc<Model>)>,
    /// 実体のパスごとの、`php -l` で確かめた内容と、コンパイルできるか。
    compiles: HashMap<PathBuf, (Fingerprint, bool)>,
}

impl Models {
    pub fn new(root: PathBuf) -> Models {
        Models {
            root,
            cache: Mutex::new(Cache::default()),
        }
    }

    pub fn current(&self) -> Result<Arc<Model>, Vec<Problem>> {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        // 古いものと新しいものを同時に持たないように、使えないものは作り直す前に手放す
        if let Some((stamp, watched, model)) = cache.built.take()
            && stamp.settled
            && Stamp::take(&self.root, &watched).same(&stamp)
        {
            cache.built = Some((stamp, watched, Arc::clone(&model)));
            return Ok(model);
        }
        let config = ptest_core::config::load_for(
            &self.root,
            cpu_count(),
            ptest_core::config::Purpose::Instrument,
        )?;
        let watched = Watched::of(&config);
        // 作る前に取る。作っている間の変更は、次に取ったものとの違いになる
        let mut stamp = Stamp::take(&self.root, &watched);
        let plan = ptest_core::plan_dashboard(&self.root, cpu_count())?;
        stamp.settled &= Watched::of(&plan.config) == watched;
        let model = Arc::new(build(&self.root, plan, &mut cache.compiles)?);
        cache.built = Some((stamp, watched, Arc::clone(&model)));
        Ok(model)
    }
}

fn build(
    root: &Path,
    plan: ReportPlan,
    compiles: &mut HashMap<PathBuf, (Fingerprint, bool)>,
) -> Result<Model, Vec<Problem>> {
    lint(root, &plan, compiles)?;
    let selected: Vec<_> = plan
        .selected
        .iter()
        .map(|&(index, direct)| (&plan.coverage.targets[index], direct))
        .filter(|(target, _)| compiles.get(&target.real).is_some_and(|(_, ok)| *ok))
        .collect();
    let shapes = now_shapes(&plan, &selected);
    let wanted = Wanted {
        side_tests: 0,
        line: None,
    };
    let Records {
        used,
        missing,
        moved,
    } = records(root, &plan.php, &plan.tests, &shapes, wanted);
    if used == 0 {
        return Err(vec![no_coverage()]);
    }
    let mut files: Vec<Entry> = selected
        .iter()
        .zip(&shapes)
        .zip(moved)
        .map(|(((target, _), (_, shape)), moved)| {
            let found = uncovered(&target.lines, target.branches.len(), shape, &moved);
            Entry {
                path: path_text(&target.path),
                display: target.path.clone(),
                real: target.real.clone(),
                original: target.original,
                lines: found.line_ratio,
                sides: found.side_ratio,
                stale: found.stale.len(),
                mutants: MutantCounts::default(),
                moved,
            }
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let accepted = ptest_core::accepted::load(root)
        .map_err(|p| vec![p])?
        .into_iter()
        .map(|record| (record.id, record.function_hash))
        .collect();
    let Saved {
        saved_at,
        functions: judged,
    } = judged::load(root);
    let mut model = Model {
        root: root.to_path_buf(),
        php: plan.php,
        conditions: plan.config.mutate_conditions,
        tests: plan.tests,
        files,
        short_tag_files: plan.coverage.short_tag_files,
        missing,
        covered_at: last_covered(root),
        judged_at: None,
        judged,
        accepted,
    };
    // mutant の無いプロジェクトの実行は、判定した関数を持たない
    let used = model.judged.is_empty()
        || model
            .judged
            .keys()
            .any(|key| model.file(&key.file).is_some());
    model.judged_at = saved_at.filter(|_| used);
    model.count_mutants().map_err(|error| {
        vec![Problem::new(
            ProblemKind::Internal,
            format!("Cannot create a parsing thread ({error}). Check memory and process limits (e.g. ulimit)."),
            Vec::new(),
        )]
    })?;
    Ok(model)
}

/// `compiles` を、今の対象のファイルごとの、php がコンパイルできるかにする。内容の変わったファイルだけを確かめる。
fn lint(
    root: &Path,
    plan: &ReportPlan,
    compiles: &mut HashMap<PathBuf, (Fingerprint, bool)>,
) -> Result<(), Vec<Problem>> {
    let targets: Vec<_> = plan
        .selected
        .iter()
        .map(|&(index, _)| &plan.coverage.targets[index])
        .collect();
    let mut known = std::mem::take(compiles);
    let mut unknown = Vec::new();
    for target in targets {
        match known.remove(&target.real) {
            Some(result) if result.0 == target.original => {
                compiles.insert(target.real.clone(), result);
            }
            _ => unknown.push(target),
        }
    }
    let files: Vec<&Path> = unknown.iter().map(|t| t.real.as_path()).collect();
    let failed = ptest_runner::coverage::lint_sources(
        &plan.config.php,
        root,
        plan.config.workers.get(),
        &files,
    )
    .map_err(|p| vec![p])?;
    for (index, target) in unknown.into_iter().enumerate() {
        let ok = failed.binary_search(&index).is_err();
        compiles.insert(target.real.clone(), (target.original, ok));
    }
    Ok(())
}

/// カバレッジを最後に保存した日時。
fn last_covered(root: &Path) -> Option<SystemTime> {
    fs::read_dir(ptest_runner::store::dir(root))
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "cov"))
        .filter_map(|entry| entry.metadata().ok()?.modified().ok())
        .max()
}

/// 画面の内容を決めるファイルのうち、設定で決まる場所。
#[derive(PartialEq, Eq)]
struct Watched {
    dirs: Vec<PathBuf>,
    bootstrap: Option<PathBuf>,
}

impl Watched {
    fn of(config: &Config) -> Watched {
        Watched {
            dirs: config
                .tests
                .iter()
                .chain(&config.sources)
                .cloned()
                .collect(),
            bootstrap: config.bootstrap.clone(),
        }
    }
}

/// 画面の内容を決める全てのファイルの、場所と大きさと変更の時刻をまとめたもの。
struct Stamp {
    sum: u64,
    count: u64,
    /// 取ったときに、最後の変更から時間が経っていたか。時刻の刻みは数ミリ秒あるので、直前に変わったファイルは、
    /// この後に変わっても同じ時刻のことがある。
    settled: bool,
}

impl Stamp {
    const SETTLING: Duration = Duration::from_millis(100);

    fn take(root: &Path, watched: &Watched) -> Stamp {
        let mut walk = Walk {
            skipped: root.join(ptest_runner::library::PTEST_DIR),
            sum: 0,
            count: 0,
            newest: SystemTime::UNIX_EPOCH,
        };
        for file in [CONFIG_FILE, ptest_core::accepted::FILE] {
            walk.file(&root.join(file));
        }
        if let Some(bootstrap) = &watched.bootstrap {
            walk.file(&root.join(bootstrap));
        }
        for dir in &watched.dirs {
            walk.dir(&root.join(dir), &|name| name.ends_with(b".php"));
        }
        for dir in [ptest_runner::store::dir(root), judged::dir(root)] {
            walk.dir(&dir, &|_| true);
        }
        Stamp {
            sum: walk.sum,
            count: walk.count,
            settled: SystemTime::now()
                .duration_since(walk.newest)
                .is_ok_and(|age| age > Stamp::SETTLING),
        }
    }

    fn same(&self, other: &Stamp) -> bool {
        (self.sum, self.count) == (other.sum, other.count)
    }
}

struct Walk {
    /// 中を見ないディレクトリ。
    skipped: PathBuf,
    /// ファイルごとのハッシュの和(ディレクトリの中の順番で変わらない)。
    sum: u64,
    count: u64,
    newest: SystemTime,
}

impl Walk {
    fn dir(&mut self, dir: &Path, wanted: &dyn Fn(&[u8]) -> bool) {
        let Ok(entries) = fs::read_dir(dir) else {
            self.add(dir, &[0]);
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if path != self.skipped {
                    self.dir(&path, wanted);
                }
            } else if wanted(entry.file_name().as_encoded_bytes()) {
                self.file(&path);
            }
        }
    }

    fn file(&mut self, path: &Path) {
        // リンクは、リンクの先の変更を見る
        let Ok(meta) = fs::metadata(path) else {
            self.add(path, &[1]);
            return;
        };
        let mut state = Vec::with_capacity(48);
        for value in [meta.len(), meta.ino(), meta.dev()] {
            state.extend(value.to_le_bytes());
        }
        for value in [
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec(),
        ] {
            state.extend(value.to_le_bytes());
        }
        let changed = SystemTime::UNIX_EPOCH
            + Duration::new(
                u64::try_from(meta.ctime()).unwrap_or(0),
                u32::try_from(meta.ctime_nsec()).unwrap_or(0),
            );
        self.newest = self.newest.max(changed);
        self.add(path, &state);
    }

    fn add(&mut self, path: &Path, state: &[u8]) {
        let mut bytes = path.as_os_str().as_encoded_bytes().to_vec();
        bytes.push(0);
        bytes.extend_from_slice(state);
        self.sum = self.sum.wrapping_add(xxh64(&bytes));
        self.count += 1;
    }
}
