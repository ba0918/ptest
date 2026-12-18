//! 保存したテスト結果の選択と、現在のソースへの対応付け。
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ptest_core::ReportPlan;
use ptest_core::affected::select::same_minor;
use ptest_core::affected::shape::Shape;
use ptest_core::affected::version::{PTEST_VERSION, Version, stored_path};
use ptest_core::coverage::{KnownCases, KnownTest, Target};
use ptest_runner::store::{self, StoredFile, StoredTest};

use super::{Moved, Records, Relocation};

/// 今見つかるテストの、保存した記録のうち使えるもの(読める形式で、ptest の版と PHP の minor 版が今と同じ)を
/// 対象のファイル `selected` ごとに今の位置に移して合わせたものと、使える記録の無いテストの件数。記録は1件ずつ
/// 読んで足し、全てを一度にメモリに置かない。
pub(super) fn records(root: &Path, plan: &ReportPlan, selected: &[(&Target, bool)]) -> Records {
    let mut versions = HashMap::new();
    let mut collect = Collect::new(root, plan, selected);
    let mut missing = 0;
    for (test_file, tests) in &plan.tests {
        let mut stored = store::read_stored(root, &stored_path(root, test_file));
        for test in tests {
            let absent = add_test(&test.known, &mut stored, |id, record| {
                let version = versions.entry(record.version.clone()).or_insert_with(|| {
                    store::read_version(root, &record.version)
                        .filter(|version| {
                            version.ptest == PTEST_VERSION
                                && same_minor(&version.php, &plan.php.version)
                        })
                        .map(|version| SourceVersion {
                            version,
                            relocations: HashMap::new(),
                        })
                });
                let Some(version) = version else { return false };
                collect.add(id, record, version);
                true
            });
            if !test.skipped {
                missing += absent;
            }
        }
    }
    Records {
        used: collect.used,
        missing,
        moved: collect.moved,
    }
}

/// 使える記録を組ごとに渡し、足りない件数を返す。取り出した記録は二重に数えない。
fn add_test(
    test: &KnownTest,
    stored: &mut StoredFile,
    mut add: impl FnMut(&str, &StoredTest) -> bool,
) -> usize {
    let id = &test.id;
    let mut take = |stored: &mut StoredFile, case: &str| {
        stored
            .tests
            .remove(case)
            .is_some_and(|record| add(case, &record))
    };
    match &test.cases {
        KnownCases::None => usize::from(!take(stored, id)),
        KnownCases::Listed(labels) => labels
            .iter()
            .filter(|label| !take(stored, &format!("{id}[{label}]")))
            .count(),
        KnownCases::From => {
            let prefix = format!("{id}[");
            // BTreeMap の範囲を絞って ID 順に取り出す。記録本体は1件ずつ解放する。
            let mut found: Vec<_> = stored
                .tests
                .range(prefix.clone()..)
                .take_while(|(key, _)| key.starts_with(&prefix))
                .filter(|(key, _)| key.ends_with(']'))
                .map(|(key, _)| key.clone())
                .collect();
            found.retain(|case| take(stored, case));
            // 最後に実行したときの組の一覧が無ければ関数1つを1件と数える。
            match stored.labels.get(id) {
                Some(labels) => labels
                    .iter()
                    .filter(|label| found.binary_search(&format!("{id}[{label}]")).is_err())
                    .count(),
                None => usize::from(found.is_empty()),
            }
        }
    }
}

struct SourceVersion {
    version: Version,
    /// 対象ファイルごとの位置の移し方。記録時の版にファイルが無ければ `None`。
    relocations: HashMap<usize, Option<Relocation>>,
}

/// 記録を1件ずつ、対象のファイルごとに今の位置に移して足すもの。
struct Collect<'a> {
    /// 対象のファイルの保存する形のパスから、`selected` の位置へ。
    index: HashMap<PathBuf, usize>,
    /// 対象のファイルの、今の形。
    shapes: Vec<&'a Shape>,
    /// 足した記録の件数。
    used: usize,
    moved: Vec<Moved>,
}

impl<'a> Collect<'a> {
    fn new(root: &Path, plan: &'a ReportPlan, selected: &[(&Target, bool)]) -> Self {
        let shapes = now_shapes(plan);
        let index = selected
            .iter()
            .enumerate()
            .map(|(i, (target, _))| (stored_path(root, &target.path), i))
            .collect();
        Collect {
            index,
            shapes: selected
                .iter()
                .map(|(target, _)| shapes.get(target.path.as_path()).copied().unwrap_or(&EMPTY))
                .collect(),
            used: 0,
            moved: selected.iter().map(|_| Moved::default()).collect(),
        }
    }

    /// テスト `id` の記録 `record`(記録を取ったときの版 `version`)を足す。
    fn add(&mut self, id: &str, record: &StoredTest, version: &mut SourceVersion) {
        let test = (self.used, id);
        self.used += 1;
        let places = record.places();
        for (path, lines) in &places.lines {
            if let Some((relocation, moved)) = self.relocation(path, version) {
                relocation.add_lines(moved, lines);
            }
        }
        for (path, sides) in &places.sides {
            if let Some((relocation, moved)) = self.relocation(path, version) {
                relocation.add_sides(moved, test, sides);
            }
        }
    }

    /// 版 `version` で記録したファイル `path` の位置の移し方と、そのファイルの今の位置に移した
    /// 記録。対象のファイルでないか、その版にファイルが無ければ `None`。
    fn relocation<'v>(
        &mut self,
        path: &Path,
        source: &'v mut SourceVersion,
    ) -> Option<(&'v Relocation, &mut Moved)> {
        let file = *self.index.get(path)?;
        let relocation = source
            .relocations
            .entry(file)
            .or_insert_with(|| {
                let before = source.version.sources.get(path)?;
                Some(Relocation::new(before, self.shapes[file]))
            })
            .as_ref()?;
        Some((relocation, &mut self.moved[file]))
    }
}

/// 形の無いファイルの形。
pub(super) static EMPTY: std::sync::LazyLock<Shape> = std::sync::LazyLock::new(Shape::default);

/// 今のファイルの形。
pub(super) fn now_shapes(plan: &ReportPlan) -> HashMap<&Path, &Shape> {
    plan.coverage
        .sources
        .iter()
        .map(|source| (source.path.as_path(), &source.shape))
        .collect()
}
