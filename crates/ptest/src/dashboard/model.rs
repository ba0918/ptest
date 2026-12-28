//! 画面に出すプロジェクトの内容。保存した結果とソースから作り、それらが変わるまで使い回す。

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime};

use ptest_core::config::CONFIG_FILE;
use ptest_core::coverage::Fingerprint;
use ptest_core::discovery::reads::Reads;
use ptest_core::instrument::{InstrumentError, Outline, with_instrumenter};
use ptest_core::mutation::{MutantKind, Mutations};
use ptest_core::php_version::PhpFacts;
use ptest_core::problem::{Problem, ProblemKind, path_text};
use ptest_core::{ReportPlan, ReportTest};
use ptest_runner::judged::{self, FunctionKey, JudgedFunction, JudgedMutant, Saved};

use super::stamp::{self, Results, SeenFile, Stamp, Watched};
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
    judged: HashMap<FunctionKey, JudgedFunction<'static>>,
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
    /// 結果は今も使えるが、判定した後に設定で対象にした条件の mutant の結果が無い。
    Partial,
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
        let mut conditions = vec![false; mutations.functions.len()];
        for mutant in &mutations.mutants {
            conditions[mutant.unit] |= mutant.kind == MutantKind::Condition;
        }
        self.judged_functions(path, mutations)
            .into_iter()
            .zip(&mutations.functions)
            .zip(conditions)
            .map(|((judged, function), conditions)| match judged {
                Some(judged) if judged.hash == function.hash => {
                    if conditions && !judged.conditions {
                        Judgement::Partial
                    } else {
                        Judgement::Fresh
                    }
                }
                Some(_) => Judgement::Stale,
                None => Judgement::Absent,
            })
            .collect()
    }

    /// `mutations` の関数ごとの、保存した結果。
    fn judged_functions(
        &self,
        path: &str,
        mutations: &Mutations,
    ) -> Vec<Option<&JudgedFunction<'static>>> {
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
    pub fn shown(&self, path: &str, mutations: &Mutations) -> Vec<(usize, &JudgedMutant<'static>)> {
        let by_id: Vec<Option<HashMap<&str, &JudgedMutant<'static>>>> = self
            .judged_functions(path, mutations)
            .into_iter()
            .zip(&mutations.functions)
            .map(|(judged, function)| {
                let judged = judged.filter(|j| j.hash == function.hash)?;
                Some(judged.mutants.iter().map(|m| (&*m.id, m)).collect())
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

    /// `ptest mutate` の結果の mutant を数えて、ファイルに入れる。読んだソースが、どれも解析したときの内容なら真。
    fn count_mutants(&mut self) -> io::Result<bool> {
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
        let mut same = true;
        for (index, (read, counts)) in indexes.into_iter().zip(found) {
            same &= read == Some(self.files[index].original);
            self.files[index].mutants = counts.unwrap_or_default();
        }
        Ok(same)
    }
}

/// 状態ごとの件数。
pub fn count<'m>(shown: impl Iterator<Item = (usize, &'m JudgedMutant<'static>)>) -> MutantCounts {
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
    /// 最後に作ったもの。取り出すか入れる間だけロックする。
    built: Mutex<Option<Arc<Built>>>,
    /// 確かめている間と作っている間、ロックする。
    refreshing: Mutex<Refreshing>,
}

/// 作った内容か、作れない理由。
struct Built {
    stamp: Stamp,
    watched: Watched,
    content: Result<Arc<Model>, Vec<Problem>>,
}

#[derive(Default)]
struct Refreshing {
    /// 最後に作ったものが今の内容だと、最後に確かめ始めた時刻。
    checked: Option<Instant>,
    compiles: Compiles,
}

/// `php -l` で確かめた結果。
#[derive(Default)]
struct Compiles {
    php: Option<Interpreter>,
    /// 実体のパスごとの、確かめた内容と、コンパイルできるか。
    files: HashMap<PathBuf, (Fingerprint, bool)>,
}

/// 確かめるのに使った php。
struct Interpreter {
    command: String,
    version: String,
    /// コマンドのファイル。
    file: SeenFile,
}

impl Interpreter {
    /// `self` の後に見た `now` と同じものか。
    fn still(&self, now: &Interpreter) -> bool {
        (&self.command, &self.version) == (&now.command, &now.version) && self.file.still(&now.file)
    }
}

impl Models {
    pub fn new(root: PathBuf) -> Models {
        Models {
            root,
            built: Mutex::default(),
            refreshing: Mutex::default(),
        }
    }

    /// 今の内容。
    pub fn current(&self) -> Result<Arc<Model>, Vec<Problem>> {
        let arrived = Instant::now();
        let mut refreshing = locked(&self.refreshing);
        if let Some(built) = self.built() {
            // 待っている間に、他のリクエストが確かめ始めて終えていれば、その結果は、届いたときより新しい
            if refreshing.checked.is_some_and(|at| at >= arrived) {
                return built.content.clone();
            }
            let started = Instant::now();
            if built.stamp.settled() && built.stamp.still(&Stamp::take(&self.root, &built.watched))
            {
                refreshing.checked = Some(started);
                return built.content.clone();
            }
        }
        // 古いものと新しいものを同時に持たないように、使えないものは作り直す前に手放す
        *locked(&self.built) = None;
        let started = Instant::now();
        let built = self.build(&mut refreshing.compiles)?;
        let content = built.content.clone();
        *locked(&self.built) = Some(Arc::new(built));
        refreshing.checked = Some(started);
        content
    }

    /// 最後に作った内容。設定、保存した結果、除外するファイルが変わっていなければ、ソースとテストのファイルが
    /// 変わったかは確かめない。
    pub fn last(&self) -> Result<Arc<Model>, Vec<Problem>> {
        if let Some(built) = self.built()
            && let Ok(model) = &built.content
            && built
                .stamp
                .results_still(&Results::take(&self.root, &built.watched))
        {
            return Ok(Arc::clone(model));
        }
        self.current()
    }

    fn built(&self) -> Option<Arc<Built>> {
        locked(&self.built).clone()
    }

    fn build(&self, compiles: &mut Compiles) -> Result<Built, Vec<Problem>> {
        let config_file = self.root.join(CONFIG_FILE);
        let config_seen = SeenFile::at(&config_file);
        let stores = Stores::at(&self.root);
        let mut same = true;
        let config = ptest_core::config::load_for(
            &self.root,
            cpu_count(),
            ptest_core::config::Purpose::Instrument,
        )?;
        let watched = Watched::of(&self.root, &config);
        // 作る前に取る。作っている間の変更は、次に取ったものとの違いになる
        let mut stamp = Stamp::take(&self.root, &watched);
        let mut reads = Reads::kept();
        let mut linted = None;
        let content = ptest_core::plan_dashboard(&self.root, cpu_count(), &mut reads)
            .and_then(|plan| {
                let linted = linted.insert(lint(&self.root, &plan, compiles)?);
                build(&self.root, plan, linted, &stores, &mut same)
            })
            .map(Arc::new);
        let repeats = match &content {
            Ok(_) => true,
            Err(problems) => problems.iter().all(|problem| only_from_files(problem.kind)),
        };
        // 作っている間だけ違っていて元に戻ったものがあると、`stamp` は次も同じなのに、作ったものは今の内容でない。
        // だから、読んだものが、前と後のどちらとも同じときだけ残す
        let made_from_stamp = same
            && config_seen.still(&SeenFile::at(&config_file))
            && stamp.read_by(&reads, &self.root, &watched);
        if let Some(linted) = linted.filter(|_| made_from_stamp) {
            *compiles = linted;
        }
        if !repeats || !made_from_stamp {
            stamp.unsettle();
        }
        Ok(Built {
            stamp,
            watched,
            content,
        })
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// [`Stamp`] で見ているファイルが変わらなければ、必ずまた同じになるエラーか。php の起動の失敗などは、他のものを
/// 直しても無くなる。
fn only_from_files(kind: ProblemKind) -> bool {
    matches!(
        kind,
        ProblemKind::Syntax
            | ProblemKind::DuplicateName
            | ProblemKind::Attribute
            | ProblemKind::Accepted
            | ProblemKind::NoCoverage
    )
}

/// 保存した結果のディレクトリ。
struct Stores([SeenFile; 2]);

impl Stores {
    fn at(root: &Path) -> Stores {
        let dirs = [ptest_runner::store::dir(root), judged::dir(root)];
        Stores(dirs.map(|dir| SeenFile::at(&dir)))
    }

    fn same(&self, other: &Stores) -> bool {
        self.0.iter().zip(&other.0).all(|(a, b)| a.same(b))
    }
}

/// 読んだ保存した結果とソースが、`stores` と `plan` のときと違えば、`same` を偽にする。
fn build(
    root: &Path,
    plan: ReportPlan,
    compiles: &Compiles,
    stores: &Stores,
    same: &mut bool,
) -> Result<Model, Vec<Problem>> {
    let selected: Vec<_> = plan
        .selected
        .iter()
        .map(|&(index, direct)| (&plan.coverage.targets[index], direct))
        .filter(|(target, _)| compiles.files.get(&target.real).is_some_and(|(_, ok)| *ok))
        .collect();
    let shapes = now_shapes(&plan, &selected);
    let wanted = Wanted {
        side_tests: 0,
        line: None,
    };
    *same &= stores.same(&Stores::at(root));
    let Records {
        used,
        missing,
        moved,
    } = records(root, &plan.php, &plan.tests, &shapes, wanted);
    *same &= stores.same(&Stores::at(root));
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
    } = judged::load(root, |path| {
        files
            .binary_search_by(|f| f.path.as_str().cmp(path))
            .is_ok()
    });
    let mut model = Model {
        root: root.to_path_buf(),
        php: plan.php,
        conditions: plan.config.mutate_conditions,
        tests: plan.tests,
        files,
        short_tag_files: plan.coverage.short_tag_files,
        missing,
        covered_at: last_covered(root),
        judged_at: saved_at,
        judged,
        accepted,
    };
    *same &= stores.same(&Stores::at(root));
    *same &= model.count_mutants().map_err(|error| {
        vec![Problem::new(
            ProblemKind::Internal,
            format!("Cannot create a parsing thread ({error}). Check memory and process limits (e.g. ulimit)."),
            Vec::new(),
        )]
    })?;
    Ok(model)
}

/// 今の対象のファイルごとの、php がコンパイルできるか。php が `last` のときと同じなら、内容の変わったファイルだけを
/// 確かめる。
fn lint(root: &Path, plan: &ReportPlan, last: &Compiles) -> Result<Compiles, Vec<Problem>> {
    let targets: Vec<_> = plan
        .selected
        .iter()
        .map(|&(index, _)| &plan.coverage.targets[index])
        .collect();
    let php = Interpreter {
        command: plan.config.php.clone(),
        version: plan.php.version.clone(),
        file: SeenFile::at(&stamp::command(root, &plan.config.php)),
    };
    let same_php = (last.php.as_ref()).is_some_and(|last| last.still(&php));
    let mut files = HashMap::new();
    let mut unknown = Vec::new();
    for target in targets {
        match last.files.get(&target.real) {
            Some(result) if same_php && result.0 == target.original => {
                files.insert(target.real.clone(), *result);
            }
            _ => unknown.push(target),
        }
    }
    let paths: Vec<&Path> = unknown.iter().map(|t| t.real.as_path()).collect();
    let failed = ptest_runner::coverage::lint_sources(
        &plan.config.php,
        root,
        plan.config.workers.get(),
        &paths,
    )
    .map_err(|p| vec![p])?;
    for (index, target) in unknown.into_iter().enumerate() {
        let ok = failed.binary_search(&index).is_err();
        files.insert(target.real.clone(), (target.original, ok));
    }
    Ok(Compiles {
        php: Some(php),
        files,
    })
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
