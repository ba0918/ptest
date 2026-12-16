//! `ptest coverage`: 保存したカバレッジを読んで、通っていない行と分岐の側を出す。テストは実行せず、何も書かない。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use ptest_core::ReportPlan;
use ptest_core::affected::select::same_minor;
use ptest_core::affected::shape::Shape;
use ptest_core::affected::version::{PTEST_VERSION, SourceEntry, Version, stored_path};
use ptest_core::coverage::{Fingerprint, KnownCases, Target};
use ptest_core::instrument::{Branch, BranchKind};
use ptest_core::problem::{Problem, ProblemKind, bytes_text};
use ptest_runner::run::FileCoverage;
use ptest_runner::store::{self, StoredFile, StoredTest};

use crate::args::{CoverageArgs, Format};
use crate::{CommandResult, cpu_count, output, project_root, write_all};

/// 片側だけ通っていない分岐に添える、テストの ID の数の上限。
const LISTED_TESTS: usize = 10;

/// ファイル1つの出力。
pub struct FileReport {
    pub coverage: FileCoverage,
    /// そのファイルの、通っていない行と側。行と桁の順。
    pub items: Vec<Item>,
}

/// 通っていない所1つ。
pub enum Item {
    /// 通っていない行。
    Line(u32),
    /// 通っていない分岐の側。
    Side {
        branch: Branch,
        /// `kind` の `sides()` の位置(0 か 1)。
        side: usize,
        /// 片側だけ通っていないときの、判定に来たテストの ID(バイト列の昇順で先頭から [`LISTED_TESTS`] 件)と件数。
        tests: Option<(Vec<String>, usize)>,
        /// 分岐を決めるソース([`branch_code`])。
        code: String,
    },
    /// 記録の後に中身が変わった関数。
    Stale {
        /// 今の宣言の先頭の行。
        line: u32,
        /// 名前(`ptest mutate` と同じ)。
        function: String,
    },
}

impl Item {
    fn position(&self) -> (u32, u32) {
        match self {
            Item::Line(line) | Item::Stale { line, .. } => (*line, 0),
            Item::Side { branch, .. } => (branch.line, branch.column),
        }
    }
}

impl FileReport {
    /// 記録の後に中身が変わった関数があるか(あれば割合の1行を出さない)。
    pub fn stale(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, Item::Stale { .. }))
    }
}

/// 使える記録を、対象のファイルごとに今の位置に移して合わせたもの。
struct Records {
    /// 使える記録の件数。
    used: usize,
    /// 使える記録の無いテストの件数(`#[Skip]` のテストを除く)。
    missing: usize,
    /// 対象のファイル(`compilable` の順)ごとの、今の位置に移した記録。
    moved: Vec<Moved>,
}

pub fn run(args: &CoverageArgs) -> CommandResult {
    let root = project_root().map_err(|p| vec![p])?;
    let plan = ptest_core::plan_report(&root, cpu_count(), &args.paths)?;
    tell_short_tag_files(&root, &plan, &args.paths);
    let selected = compilable(&root, &plan, &args.paths)?;
    let records = records(&root, &plan, &selected);
    if records.used == 0 {
        return Err(vec![Problem::new(
            ProblemKind::NoCoverage,
            "No usable saved coverage for the discovered tests. Run ptest run --coverage to collect it."
                .to_owned(),
            Vec::new(),
        )]);
    }
    let reports = reports(&plan, &selected, &records.moved);
    let text = match args.format {
        Format::Jsonl => {
            let mut text: String = reports.iter().map(output::report_lines).collect();
            if records.missing > 0 {
                text.push_str(&output::coverage_notice_line(records.missing));
                text.push('\n');
            }
            text
        }
        Format::Text => {
            let mut text: String = reports.iter().map(output::report_text).collect();
            if records.missing > 0 {
                text.push_str(&output::coverage_notice_text(records.missing));
            }
            text
        }
    };
    write_all(&mut std::io::stdout().lock(), &text);
    Ok(ExitCode::SUCCESS)
}

/// 渡したパスの下に、短い開始タグ `<?` があるので計装しなかったファイルがあれば、`ptest run` と同じ1行を
/// 標準エラー出力に出す。
fn tell_short_tag_files(root: &Path, plan: &ReportPlan, paths: &[PathBuf]) {
    let given: Vec<PathBuf> = paths
        .iter()
        .filter_map(|path| std::fs::canonicalize(root.join(path)).ok())
        .collect();
    let under: Vec<PathBuf> = plan
        .coverage
        .short_tag_files
        .iter()
        .filter(|file| {
            std::fs::canonicalize(root.join(file))
                .is_ok_and(|real| given.iter().any(|path| real.starts_with(path)))
        })
        .cloned()
        .collect();
    crate::tell_short_tag_files(&under);
}

/// 出す対象のうち、php がコンパイルできるもの(`ptest run --coverage` と同じく、できないファイルは分母にも
/// 出力にも入れない)。直接渡したファイルがコンパイルできなければ、絞り込みの誤り。
fn compilable<'p>(
    root: &Path,
    plan: &'p ReportPlan,
    paths: &[PathBuf],
) -> Result<Vec<(&'p Target, bool)>, Vec<Problem>> {
    let targets: Vec<(&Target, bool)> = plan
        .selected
        .iter()
        .map(|&(index, direct)| (&plan.coverage.targets[index], direct))
        .collect();
    let files: Vec<&Path> = targets.iter().map(|(t, _)| t.real.as_path()).collect();
    let processes = plan.config.workers.get();
    let failed = ptest_runner::coverage::lint_sources(&plan.config.php, root, processes, &files)
        .map_err(|p| vec![p])?;
    let mut problems = Vec::new();
    for &index in &failed {
        let (target, direct) = targets[index];
        if direct {
            let given = paths
                .iter()
                .find(|path| {
                    std::fs::canonicalize(root.join(path)).is_ok_and(|real| real == target.real)
                })
                .unwrap_or(&target.path);
            problems.push(ptest_core::not_a_target(given));
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(targets
        .into_iter()
        .enumerate()
        .filter(|(index, _)| failed.binary_search(index).is_err())
        .map(|(_, target)| target)
        .collect())
}

/// 今見つかるテストの、保存した記録のうち使えるもの(読める形式で、ptest の版と PHP の minor 版が今と同じ)を
/// 対象のファイル `selected` ごとに今の位置に移して合わせたものと、使える記録の無いテストの件数。記録は1件ずつ
/// 読んで足し、全てを一度にメモリに置かない。
fn records(root: &Path, plan: &ReportPlan, selected: &[(&Target, bool)]) -> Records {
    let mut usable_versions: HashMap<String, Option<Arc<Version>>> = HashMap::new();
    let mut usable = |name: &str| {
        usable_versions
            .entry(name.to_owned())
            .or_insert_with(|| {
                store::read_version(root, name)
                    .filter(|version| {
                        version.ptest == PTEST_VERSION
                            && same_minor(&version.php, &plan.php.version)
                    })
                    .map(Arc::new)
            })
            .clone()
    };
    let mut collect = Collect::new(root, plan, selected);
    let mut missing_total = 0;
    for (test_file, tests) in &plan.tests {
        let mut stored: StoredFile = store::read_stored(root, &stored_path(root, test_file));
        for test in tests {
            let id = &test.known.id;
            let mut found = Vec::new();
            let mut missing = 0;
            match &test.known.cases {
                KnownCases::None => match stored
                    .tests
                    .remove(id)
                    .and_then(|record| Some((usable(&record.version)?, record)))
                {
                    Some((version, record)) => found.push((id.clone(), record, version)),
                    None => missing += 1,
                },
                KnownCases::Listed(labels) => {
                    for label in labels {
                        let case = format!("{id}[{label}]");
                        match stored
                            .tests
                            .remove(&case)
                            .and_then(|record| Some((usable(&record.version)?, record)))
                        {
                            Some((version, record)) => found.push((case, record, version)),
                            None => missing += 1,
                        }
                    }
                }
                KnownCases::From => {
                    let prefix = format!("{id}[");
                    let cases: Vec<String> = stored
                        .tests
                        .keys()
                        .filter(|key| key.starts_with(&prefix) && key.ends_with(']'))
                        .cloned()
                        .collect();
                    for case in cases {
                        if let Some(record) = stored.tests.remove(&case)
                            && let Some(version) = usable(&record.version)
                        {
                            found.push((case, record, version));
                        }
                    }
                    // 組は実行するまで分からないので、最後に実行したときの組の一覧があればその組ごとに、
                    // 無ければ関数1つを1件と数える
                    missing = match stored.labels.get(id) {
                        Some(labels) => labels
                            .iter()
                            .filter(|label| {
                                let case = format!("{id}[{label}]");
                                !found.iter().any(|(id, _, _)| *id == case)
                            })
                            .count(),
                        None => usize::from(found.is_empty()),
                    };
                }
            }
            if !test.skipped {
                missing_total += missing;
            }
            for (id, record, version) in found {
                collect.add(&id, &record, &version);
            }
        }
    }
    Records {
        used: collect.used,
        missing: missing_total,
        moved: collect.moved,
    }
}

/// 記録を1件ずつ、対象のファイルごとに今の位置に移して足すもの。
struct Collect<'a> {
    /// 対象のファイルの保存する形のパス(`selected` の順)。
    stored: Vec<PathBuf>,
    /// 対象のファイルの保存する形のパスから、`selected` の位置へ。
    index: HashMap<PathBuf, usize>,
    /// 対象のファイルの、今の形。
    shapes: Vec<&'a Shape>,
    /// 版の名前と対象のファイルの位置の組ごとの、位置の移し方(その版にファイルが無ければ `None`)。
    relocations: HashMap<(String, usize), Option<Relocation>>,
    /// 足した記録の件数。
    used: usize,
    moved: Vec<Moved>,
}

impl<'a> Collect<'a> {
    fn new(root: &Path, plan: &'a ReportPlan, selected: &[(&Target, bool)]) -> Self {
        let shapes = now_shapes(plan);
        let stored: Vec<PathBuf> = selected
            .iter()
            .map(|(target, _)| stored_path(root, &target.path))
            .collect();
        Collect {
            index: stored
                .iter()
                .enumerate()
                .map(|(i, path)| (path.clone(), i))
                .collect(),
            stored,
            shapes: selected
                .iter()
                .map(|(target, _)| shapes.get(target.path.as_path()).copied().unwrap_or(&EMPTY))
                .collect(),
            relocations: HashMap::new(),
            used: 0,
            moved: selected.iter().map(|_| Moved::default()).collect(),
        }
    }

    /// テスト `id` の記録 `record`(記録を取ったときの版 `version`)を足す。
    fn add(&mut self, id: &str, record: &StoredTest, version: &Version) {
        let test = (self.used, id);
        self.used += 1;
        let places = record.places();
        for (path, lines) in &places.lines {
            if let Some((relocation, moved)) = self.relocation(path, &record.version, version) {
                relocation.add_lines(moved, lines);
            }
        }
        for (path, sides) in &places.sides {
            if let Some((relocation, moved)) = self.relocation(path, &record.version, version) {
                relocation.add_sides(moved, test, sides);
            }
        }
    }

    /// 版 `version`(名前 `name`)で記録したファイル `path` の位置の移し方と、そのファイルの今の位置に移した
    /// 記録。対象のファイルでないか、その版にファイルが無ければ `None`。
    fn relocation(
        &mut self,
        path: &Path,
        name: &str,
        version: &Version,
    ) -> Option<(&Relocation, &mut Moved)> {
        let file = *self.index.get(path)?;
        let relocation = self
            .relocations
            .entry((name.to_owned(), file))
            .or_insert_with(|| {
                let before = version.sources.get(&self.stored[file])?;
                Some(Relocation::new(before, self.shapes[file]))
            })
            .as_ref()?;
        Some((relocation, &mut self.moved[file]))
    }
}

/// 形の無いファイルの形。
static EMPTY: std::sync::LazyLock<Shape> = std::sync::LazyLock::new(Shape::default);

/// 今のファイルの形。
fn now_shapes(plan: &ReportPlan) -> HashMap<&Path, &Shape> {
    plan.coverage
        .sources
        .iter()
        .map(|source| (source.path.as_path(), &source.shape))
        .collect()
}

/// 分岐の側1つに進んだテスト。
#[derive(Default)]
struct SideTests {
    /// テストの件数。
    count: usize,
    /// テストの ID の、バイト列の昇順で先頭から [`LISTED_TESTS`] 件。
    first: BTreeSet<String>,
    /// 最後に足した記録の、何件目か(同じ記録を2度数えないため)。
    last: Option<usize>,
}

impl SideTests {
    /// `ordinal` 件目の記録のテスト `id` を足す。
    fn add(&mut self, ordinal: usize, id: &str) {
        if self.last == Some(ordinal) {
            return;
        }
        self.last = Some(ordinal);
        self.count += 1;
        let listed = self.first.len() < LISTED_TESTS
            || self.first.last().is_some_and(|last| id < last.as_str());
        if listed && self.first.insert(id.to_owned()) && self.first.len() > LISTED_TESTS {
            self.first.pop_last();
        }
    }
}

/// ファイル1つについて、テストの記録を今の位置に移したもの。
#[derive(Default)]
struct Moved {
    /// 通った行(今の行)。
    lines: BTreeSet<u32>,
    /// 側(今のファイルの中の側の番号)ごとの、通ったテスト。
    sides: BTreeMap<u32, SideTests>,
    /// 記録の後に中身が変わった、名前のある関数(今の形の `functions` の位置)。
    stale: BTreeSet<usize>,
    /// 名前のある関数の外の所が、記録の後に変わったか。
    stale_outside: bool,
}

/// 記録のときと今の、関数1つか名前のある関数の外の所の、通過記録を置ける文の行と分岐。
struct Part<'s> {
    /// 行の基準(関数なら宣言の先頭の行、関数の外なら 0)。
    first: u32,
    statements: &'s [u32],
    branches: &'s [u32],
}

impl Part<'_> {
    fn lines(&self) -> impl Iterator<Item = u32> + '_ {
        self.statements.iter().map(|line| self.first + line)
    }

    /// 中身のハッシュが同じ記録のときの部分 `before` と、文と分岐が1つずつ対応するか。
    fn corresponds(&self, before: &Part) -> bool {
        self.statements.len() == before.statements.len()
            && self.branches.len() == before.branches.len()
    }
}

/// 中身の変わった部分。
#[derive(Clone, Copy)]
enum Changed {
    /// 名前のある関数(今の形の `functions` の位置)。
    Function(usize),
    /// 名前のある関数の外の所。
    Outside,
}

impl Moved {
    fn mark(&mut self, changed: Changed) {
        match changed {
            Changed::Function(index) => {
                self.stale.insert(index);
            }
            Changed::Outside => self.stale_outside = true,
        }
    }
}

/// 版1つで記録したファイル1つの位置を、今の位置に移すもの。版とファイルの組ごとに1度だけ作る。
///
/// 関数は名前で対応させ、本体のハッシュが同じで文と分岐が対応すれば位置を移す。文は何番目かで対応させ、
/// 記録のときにその文の行を通っていれば、今のその文の行を通ったとする。そうでなければ、記録のときの関数を
/// 通っていたときだけ、記録の後に変わったものとする。記録の後に足した関数には、何も足さない。
#[derive(Default)]
struct Relocation {
    /// 中身が同じ部分の、記録のときの行から今の行へ(行1つに文がいくつもあれば、今の行もいくつもある)。
    lines: HashMap<u32, Vec<u32>>,
    /// 中身が同じ部分の、記録のときの分岐の番号から今の分岐の番号へ。
    branches: HashMap<u32, Vec<u32>>,
    /// 中身の変わった部分の、記録のときの行から、その部分へ。
    changed_lines: HashMap<u32, Vec<Changed>>,
    /// 中身の変わった部分の、記録のときの分岐の番号から、その部分へ。
    changed_branches: HashMap<u32, Vec<Changed>>,
}

impl Relocation {
    /// 記録のときの形 `before` を、今の形 `now` に移すもの。
    fn new(before: &SourceEntry, now: &Shape) -> Self {
        let mut relocation = Relocation::default();
        let by_name: HashMap<&str, usize> = before
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.as_str(), i))
            .collect();
        for (index, function) in now.functions.iter().enumerate() {
            let Some(&old) = by_name.get(function.name.as_str()) else {
                continue;
            };
            let old = &before.functions[old];
            let old_part = Part {
                first: old.first,
                statements: &old.statements,
                branches: &old.branches,
            };
            let new_part = Part {
                first: function.first,
                statements: &function.statements,
                branches: &function.branches,
            };
            if old.body == function.body && new_part.corresponds(&old_part) {
                relocation.keep(&old_part, &new_part);
            } else {
                relocation.watch(&old_part, Changed::Function(index));
            }
        }
        let old_part = Part {
            first: 0,
            statements: &before.outside_statements,
            branches: &before.outside_branches,
        };
        let new_part = Part {
            first: 0,
            statements: &now.outside_statements,
            branches: &now.outside_branches,
        };
        if before.outside == now.outside && new_part.corresponds(&old_part) {
            relocation.keep(&old_part, &new_part);
        } else {
            relocation.watch(&old_part, Changed::Outside);
        }
        relocation
    }

    /// 中身が同じ部分の、記録のときの `before` の行と分岐を、今の `now` の行と分岐に移す。
    fn keep(&mut self, before: &Part, now: &Part) {
        for (old, new) in before.lines().zip(now.lines()) {
            self.lines.entry(old).or_default().push(new);
        }
        for (old, new) in before.branches.iter().zip(now.branches) {
            self.branches.entry(*old).or_default().push(*new);
        }
    }

    /// 中身の変わった部分 `changed` の、記録のときの `before` の行と分岐を通ったら、変わったものとする。
    fn watch(&mut self, before: &Part, changed: Changed) {
        for old in before.lines() {
            self.changed_lines.entry(old).or_default().push(changed);
        }
        for old in before.branches {
            self.changed_branches.entry(*old).or_default().push(changed);
        }
    }

    /// 記録のときに通った行 `lines` を、`moved` に足す。
    fn add_lines(&self, moved: &mut Moved, lines: &[u32]) {
        for line in lines {
            if let Some(news) = self.lines.get(line) {
                moved.lines.extend(news);
            }
            for &changed in self.changed_lines.get(line).into_iter().flatten() {
                moved.mark(changed);
            }
        }
    }

    /// テスト `test`(何件目の記録かと ID)が記録のときに進んだ側 `sides` を、`moved` に足す。
    fn add_sides(&self, moved: &mut Moved, (ordinal, id): (usize, &str), sides: &[u32]) {
        for side in sides {
            let (branch, which) = (side / 2, side % 2);
            for new in self.branches.get(&branch).into_iter().flatten() {
                moved
                    .sides
                    .entry(new * 2 + which)
                    .or_default()
                    .add(ordinal, id);
            }
            for &changed in self.changed_branches.get(&branch).into_iter().flatten() {
                moved.mark(changed);
            }
        }
    }
}

/// 対象のファイルごとの出力。パスのバイト列の昇順。ディレクトリの下だけで見つけたファイルは、通っていない所か
/// 記録の後に変わった関数があるときだけ出す。
fn reports(plan: &ReportPlan, selected: &[(&Target, bool)], moved: &[Moved]) -> Vec<FileReport> {
    let shapes = now_shapes(plan);
    let mut reports: Vec<FileReport> = selected
        .iter()
        .zip(moved)
        .filter_map(|((target, direct), moved)| {
            let now = shapes.get(target.path.as_path()).copied().unwrap_or(&EMPTY);
            let report = file_report(target, now, moved);
            let holed = report.coverage.lines_covered < report.coverage.lines_total
                || report.coverage.branches_covered < report.coverage.branches_total;
            (*direct || holed || report.stale()).then_some(report)
        })
        .collect();
    reports.sort_by(|a, b| {
        a.coverage
            .path
            .as_os_str()
            .as_encoded_bytes()
            .cmp(b.coverage.path.as_os_str().as_encoded_bytes())
    });
    reports
}

/// ファイル `target`(今の形 `shape`)の出力。`moved` は今の位置に移した記録。記録の後に変わった関数の中の位置は
/// 出さず、関数ごとに [`Item::Stale`] を出す。
fn file_report(target: &Target, shape: &Shape, moved: &Moved) -> FileReport {
    let mut hidden_lines: BTreeSet<u32> = BTreeSet::new();
    let mut hidden_branches: BTreeSet<u32> = BTreeSet::new();
    let mut items = Vec::new();
    for &index in &moved.stale {
        let function = &shape.functions[index];
        hidden_lines.extend(function.statements.iter().map(|line| function.first + line));
        hidden_branches.extend(&function.branches);
        items.push(Item::Stale {
            line: function.first,
            function: function.name.clone(),
        });
    }
    if moved.stale_outside {
        hidden_lines.extend(&shape.outside_statements);
        hidden_branches.extend(&shape.outside_branches);
        items.extend(shape.anonymous.iter().map(|(name, line)| Item::Stale {
            line: *line,
            function: name.clone(),
        }));
    }
    let covered = &moved.lines;
    items.extend(
        target
            .lines
            .iter()
            .filter(|line| !covered.contains(line) && !hidden_lines.contains(line))
            .map(|&line| Item::Line(line)),
    );
    let mut sides_covered = 0;
    // 分岐を決めるソースを切り出すための、分岐の位置を求めた時と同じファイルの内容。読めないか、その後に
    // 書き換わっていれば切り出さない(位置が別の内容を指すため)
    let source = std::fs::read(&target.real)
        .ok()
        .filter(|bytes| Fingerprint::of(bytes) == target.original)
        .unwrap_or_default();
    for (number, branch) in target.branches.iter().enumerate() {
        let number = number as u32;
        let side_tests = |side: u32| moved.sides.get(&(number * 2 + side));
        let tests = [side_tests(0), side_tests(1)];
        sides_covered += tests.iter().filter(|t| t.is_some()).count() as u64;
        if hidden_branches.contains(&number) {
            continue;
        }
        for (side, tests_of_side) in tests.iter().enumerate() {
            if tests_of_side.is_some() {
                continue;
            }
            // 判定に来たテストは、どちらかの側に進んだテストなので、通っていない側の反対の側に進んだテスト
            // (`String` の順はバイト列の順)
            let listed =
                tests[1 - side].map(|came| (came.first.iter().cloned().collect(), came.count));
            items.push(Item::Side {
                branch: *branch,
                side,
                tests: listed,
                code: branch_code(&source, branch),
            });
        }
    }
    items.sort_by_key(Item::position);
    FileReport {
        coverage: FileCoverage {
            path: target.path.clone(),
            lines_total: target.lines.len() as u64,
            lines_covered: target.lines.iter().filter(|l| covered.contains(l)).count() as u64,
            branches_total: target.branches.len() as u64 * 2,
            branches_covered: sides_covered,
        },
        items,
    }
}

/// `code` に出す文字数の上限。超えた分は切って `…` を付ける。
const CODE_CHARACTERS: usize = 60;

/// ファイルの内容 `source` から切り出した、分岐 `branch` を決めるソース。UTF-8 として正しくないバイトは
/// `\xHH` で表し、空白と改行の並びは空白1つにまとめ、残る制御文字(ESC など)は端末を操作しないよう
/// `\x1B` の形で表す。[`CODE_CHARACTERS`] 文字を超えたら切って `…` を付ける。
pub fn branch_code(source: &[u8], branch: &Branch) -> String {
    let (start, end) = branch.code;
    let bytes = source.get(start as usize..end as usize).unwrap_or_default();
    let text = bytes_text(bytes);
    let joined: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .map(|c| {
            if c.is_control() {
                format!("\\x{:02X}", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect();
    match joined.char_indices().nth(CODE_CHARACTERS) {
        Some((cut, _)) => format!("{}…", &joined[..cut]),
        None => joined,
    }
}

/// 側の名前(JSONL の `side`)。
pub fn side_name(kind: BranchKind, side: usize) -> &'static str {
    kind.sides()[side]
}
