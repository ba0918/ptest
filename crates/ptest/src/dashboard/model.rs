//! 画面に出すプロジェクトの内容。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use ptest_core::coverage::Fingerprint;
use ptest_core::discovery::files::SourceFile;
use ptest_core::instrument::{InstrumentError, Outline, with_instrumenter};
use ptest_core::mutation::{MutantKind, Mutations};
use ptest_core::php_version::PhpFacts;
use ptest_core::problem::Problem;
use ptest_core::survey::{Size, Tested};
use ptest_runner::judged::{JudgedFunction, JudgedMutant, Saved};

use super::coverage::{Counts, Coverage, Shapes};
use crate::report::{Moved, Wanted};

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

/// 調べたファイル1つ。計装の対象でないものは、画面に出さない。
pub struct Entry {
    /// 出力に使う形のパス。
    pub path: String,
    /// `path` から分かるものと違えば、見つけたもの。
    pub place: Option<Box<SourceFile>>,
    /// [`super::stamp::key`]。
    pub key: u64,
    /// 保存する形のパスの XXH64。
    pub file: u64,
    /// 解析したときの内容。
    pub original: Option<Fingerprint>,
    /// [`ptest_core::survey::Examined::names`]。
    pub names: Box<[u64]>,
    pub test: Option<Box<Tested>>,
    pub source: Source,
    pub counts: Counts,
    pub mutants: MutantCounts,
}

/// [`ptest_core::survey::Sourced`] の、持ち続けるもの。
pub enum Source {
    Unused,
    ShortTag,
    Failed(Box<Problem>),
    Target(Target),
}

pub struct Target {
    /// 通過記録を置いた行。昇順。
    pub lines: Box<[u32]>,
    pub branches: u32,
    /// 名前のある関数の外の無名の関数の数。
    pub anonymous: u32,
    /// [`ptest_runner::store::pack_shape`]。
    pub shape: Arc<[u8]>,
    pub size: Size,
    /// php がコンパイルできるか。まだ確かめていなければ `None`。
    pub compiles: Option<bool>,
}

impl Entry {
    pub fn target(&self) -> Option<&Target> {
        match &self.source {
            Source::Target(target) => Some(target),
            _ => None,
        }
    }

    /// 画面に出すか。php がコンパイルできないファイルは、`ptest run --coverage` と同じく出さない。
    pub fn is_shown(&self) -> bool {
        self.target()
            .is_some_and(|target| target.compiles == Some(true))
    }

    /// 計装の対象としての形。
    pub fn shape(&self) -> Option<&Arc<[u8]>> {
        self.target().map(|target| &target.shape)
    }
}

/// 画面に出すプロジェクトの内容。
pub struct Model {
    pub root: PathBuf,
    /// リンクを解決したルート。
    pub real_root: PathBuf,
    pub php: PhpFacts,
    pub conditions: bool,
    pub entries: Entries,
    pub coverage: Coverage,
    pub judged: Saved,
    /// 確認済みの記録の、mutant の ID ごとの関数の中身のハッシュ。
    pub accepted: HashMap<String, String>,
    /// `ptest mutate` の結果を最後に保存した日時。使える結果が1件も無ければ `None`。
    pub judged_at: Option<SystemTime>,
}

/// 調べた全てのファイル。
#[derive(Default)]
pub struct Entries {
    /// パスのバイト列の昇順。
    all: Vec<Entry>,
    /// [`Entry::file`] から、`all` の位置へ。
    at: HashMap<u64, u32>,
}

impl Entries {
    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.all.iter()
    }

    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.position(path).ok().map(|at| &self.all[at])
    }

    pub fn get_mut(&mut self, path: &str) -> Option<&mut Entry> {
        self.position(path).ok().map(|at| &mut self.all[at])
    }

    pub fn of(&self, file: u64) -> Option<&Entry> {
        self.at.get(&file).map(|&at| &self.all[at as usize])
    }

    pub fn of_mut(&mut self, file: u64) -> Option<&mut Entry> {
        self.at.get(&file).map(|&at| &mut self.all[at as usize])
    }

    fn position(&self, path: &str) -> Result<usize, usize> {
        self.all
            .binary_search_by(|entry| entry.path.as_str().cmp(path))
    }

    /// `gone` のファイルを除いて、`new` を足すか、同じパスのものと替える。
    pub fn change(&mut self, gone: impl Fn(&Entry) -> bool, new: Vec<Entry>) {
        let before = self.all.len();
        self.all.retain(|entry| !gone(entry));
        let mut moved = self.all.len() != before;
        let mut added = Vec::new();
        for entry in new {
            match self.position(&entry.path) {
                Ok(at) => self.all[at] = entry,
                Err(_) => added.push(entry),
            }
        }
        if !added.is_empty() {
            moved = true;
            self.all.append(&mut added);
            // 並んだ列を2つつないだものなので、速い
            self.all.sort_by(|a, b| a.path.cmp(&b.path));
        }
        if moved {
            let at = self.all.iter().zip(0..);
            self.at = at.map(|(entry, at)| (entry.file, at)).collect();
        }
    }
}

impl Shapes for Entries {
    fn shape(&self, file: u64) -> Option<&Arc<[u8]>> {
        self.of(file)?.shape()
    }

    fn all(&self) -> impl Iterator<Item = u64> {
        let targets = self.all.iter().filter(|entry| entry.target().is_some());
        targets.map(|entry| entry.file)
    }
}

/// 関数を、名前と、同じ名前の中の順番で見分ける、保存した結果。
type ByFunction<'m> = HashMap<(&'m str, usize), &'m JudgedFunction<'static>>;

/// ファイル1つの今の内容と解析。
pub struct Content {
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
    /// ディレクトリ `dir`(空なら全体)の下の、画面に出すファイル。
    pub fn under(&self, dir: &str) -> Vec<&Entry> {
        let all = &self.entries.all;
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        let start = all.partition_point(|f| f.path < prefix);
        let below = all[start..]
            .iter()
            .take_while(|f| f.path.starts_with(&prefix));
        below.filter(|entry| entry.is_shown()).collect()
    }

    pub fn file(&self, path: &str) -> Option<&Entry> {
        self.entries.get(path).filter(|entry| entry.is_shown())
    }

    /// 出力に使う形のパス。
    pub fn display<'e>(&self, entry: &'e Entry) -> &'e Path {
        let place = entry.place.as_ref();
        place.map_or(Path::new(&entry.path), |place| &place.path)
    }

    /// リンクを解決した実体のパス。
    pub fn real(&self, entry: &Entry) -> PathBuf {
        let place = entry.place.as_ref();
        place.map_or_else(
            || self.real_root.join(&entry.path),
            |place| place.real.clone(),
        )
    }

    /// `entry` の今の内容。このモデルを作った後に変わっていれば `None`。
    pub fn source(&self, entry: &Entry) -> Option<Content> {
        let bytes = fs::read(self.real(entry)).ok()?;
        if Some(Fingerprint::of(&bytes)) != entry.original {
            return None;
        }
        let (outline, mutations) = with_instrumenter(|instrumenter| {
            let path = self.display(entry).to_string_lossy();
            let outline = instrumenter.outline(&bytes, self.php.syntax)?;
            let mutations = instrumenter
                .mutations(&bytes, self.php.syntax, &path, self.conditions)
                .map_err(InstrumentError::Syntax)?;
            Ok::<_, InstrumentError>((outline, mutations))
        })
        .ok()?
        .ok()?;
        Some(Content {
            bytes,
            outline,
            mutations,
        })
    }

    /// `entry` の記録を今の位置に移したもの。テストの ID は持たない。
    pub fn moved(&self, entry: &Entry, source: &Content) -> Moved {
        self.coverage.moved(entry.file, &source.outline.shape)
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
        judged_functions(&self.judged, path, mutations)
    }

    /// [`shown`]。
    pub fn shown(&self, path: &str, mutations: &Mutations) -> Vec<(usize, &JudgedMutant<'static>)> {
        shown(&self.judged, &self.accepted, path, mutations)
    }

    /// `entry` の、テストの ID を持つ記録。
    pub fn tests_of(&self, entry: &Entry, source: &Content, wanted: Wanted) -> Moved {
        let tests = |path: &Path| {
            let test = self
                .entries
                .get(&ptest_core::problem::path_text(path))?
                .test
                .as_ref()?;
            Some(&test.tests[..])
        };
        let shape = &source.outline.shape;
        self.coverage
            .tests_of(&self.root, entry.file, shape, tests, wanted)
    }
}

/// `mutations` の関数ごとの、`judged` にあるファイル `path` の結果。
fn judged_functions<'j>(
    judged: &'j Saved,
    path: &str,
    mutations: &Mutations,
) -> Vec<Option<&'j JudgedFunction<'static>>> {
    let by_function: ByFunction<'j> = judged
        .of(path)
        .map(|function| ((function.key.name.as_str(), function.key.ordinal), function))
        .collect();
    mutations
        .functions
        .iter()
        .zip(mutations.ordinals())
        .map(|(function, ordinal)| by_function.get(&(function.name.as_str(), ordinal)).copied())
        .collect()
}

/// `mutations` のうち画面に出す mutant の、位置と保存した結果。保存した後に中身が変わった関数のものと、
/// 確認済みのものは出さない。
pub fn shown<'j>(
    judged: &'j Saved,
    accepted: &HashMap<String, String>,
    path: &str,
    mutations: &Mutations,
) -> Vec<(usize, &'j JudgedMutant<'static>)> {
    let by_id: Vec<Option<HashMap<&str, &'j JudgedMutant<'static>>>> =
        judged_functions(judged, path, mutations)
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
            let is_accepted = judged.status == "survived"
                && accepted.get(&mutant.id) == Some(&mutations.functions[mutant.unit].hash);
            (!is_accepted).then_some((index, judged))
        })
        .collect()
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
