//! `ptest coverage`: 保存したカバレッジを読んで、通っていない行と分岐の側を出す。テストは実行せず、何も書かない。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
mod records;
pub(crate) use records::{now_shapes, records};

use ptest_core::ReportPlan;
use ptest_core::affected::shape::Shape;
use ptest_core::affected::version::SourceEntry;
use ptest_core::coverage::{Fingerprint, Target};
use ptest_core::instrument::{Branch, BranchKind};
use ptest_core::problem::{Problem, ProblemKind, bytes_text};
use ptest_runner::run::FileCoverage;

use crate::args::{CoverageArgs, Format};
use crate::{CommandResult, cpu_count, output, project_root, write_all};

/// 片側だけ通っていない分岐に添える、テストの ID の数の上限。
pub(crate) const LISTED_TESTS: usize = 10;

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
pub(crate) struct Records {
    /// 使える記録の件数。
    pub used: usize,
    /// 使える記録の無いテストの件数(`#[Skip]` のテストを除く)。
    pub missing: usize,
    /// 対象のファイル(`compilable` の順)ごとの、今の位置に移した記録。
    pub moved: Vec<Moved>,
}

pub fn run(args: &CoverageArgs) -> CommandResult {
    let root = project_root().map_err(|p| vec![p])?;
    let plan = ptest_core::plan_report(&root, cpu_count(), &args.paths)?;
    tell_short_tag_files(&root, &plan, &args.paths);
    let selected = compilable(&root, &plan, &args.paths)?;
    let wanted = Wanted {
        side_tests: LISTED_TESTS,
        line: None,
    };
    let shapes = now_shapes(&plan, &selected);
    let records = records(&root, &plan.php, &plan.tests, &shapes, wanted);
    if records.used == 0 {
        return Err(vec![no_coverage()]);
    }
    let reports = reports(&selected, &shapes, &records.moved);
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

/// 今見つかるテストに、使える保存したカバレッジが1件も無い。
pub(crate) fn no_coverage() -> Problem {
    Problem::new(
        ProblemKind::NoCoverage,
        "No usable saved coverage for the discovered tests. Run ptest run --coverage to collect it."
            .to_owned(),
        Vec::new(),
    )
}

/// 渡したパスの下に、短い開始タグ `<?` があるので計装しなかったファイルがあれば、`ptest run` と同じ1行を
/// 標準エラー出力に出す。
pub(crate) fn tell_short_tag_files(root: &Path, plan: &ReportPlan, paths: &[PathBuf]) {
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

/// 行か分岐の側1つを通ったテスト。
#[derive(Default)]
pub(crate) struct Passed {
    /// テストの件数。
    pub count: usize,
    /// テストの ID の、バイト列の昇順で先頭から、足すときに渡した上限まで。
    pub first: BTreeSet<String>,
    /// 最後に足した記録の、何件目か(同じ記録を2度数えないため)。
    pub last: Option<usize>,
}

impl Passed {
    /// `ordinal` 件目の記録のテスト `id` を足す。ID は先頭から `limit` 件だけ持つ。
    fn add(&mut self, ordinal: usize, id: &str, limit: usize) {
        if self.last == Some(ordinal) {
            return;
        }
        self.last = Some(ordinal);
        self.count += 1;
        let listed =
            self.first.len() < limit || self.first.last().is_some_and(|last| id < last.as_str());
        if listed && self.first.insert(id.to_owned()) && self.first.len() > limit {
            self.first.pop_last();
        }
    }
}

/// 記録を合わせるときに、テストの ID を残すもの。
#[derive(Clone, Copy)]
pub(crate) struct Wanted {
    /// 側ごとに残す件数の上限。
    pub side_tests: usize,
    /// 通ったテストを残す行(今の行)と、その件数の上限。
    pub line: Option<(u32, usize)>,
}

/// ファイル1つについて、テストの記録を今の位置に移したもの。
#[derive(Default)]
pub(crate) struct Moved {
    /// 通った行(今の行)。
    pub lines: BTreeSet<u32>,
    /// 側(今のファイルの中の側の番号)ごとの、通ったテスト。
    pub sides: BTreeMap<u32, Passed>,
    /// [`Wanted::line`] の行を通ったテスト。
    pub line_tests: Passed,
    /// 記録の後に中身が変わった、名前のある関数(今の形の `functions` の位置)。
    pub stale: BTreeSet<usize>,
    /// 名前のある関数の外の所が、記録の後に変わったか。
    pub stale_outside: bool,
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
pub(crate) struct Relocation {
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
    pub(crate) fn new(before: &SourceEntry, now: &Shape) -> Self {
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

    /// テスト `test`(何件目の記録かと ID)が記録のときに通った行 `lines` を、`moved` に足す。
    pub(crate) fn add_lines(
        &self,
        moved: &mut Moved,
        (ordinal, id): (usize, &str),
        lines: &[u32],
        wanted: Wanted,
    ) {
        for line in lines {
            if let Some(news) = self.lines.get(line) {
                moved.lines.extend(news);
                if let Some((line, limit)) = wanted.line
                    && news.contains(&line)
                {
                    moved.line_tests.add(ordinal, id, limit);
                }
            }
            for &changed in self.changed_lines.get(line).into_iter().flatten() {
                moved.mark(changed);
            }
        }
    }

    /// テスト `test`(何件目の記録かと ID)が記録のときに進んだ側 `sides` を、`moved` に足す。
    pub(crate) fn add_sides(
        &self,
        moved: &mut Moved,
        (ordinal, id): (usize, &str),
        sides: &[u32],
        wanted: Wanted,
    ) {
        for side in sides {
            let (branch, which) = (side / 2, side % 2);
            for new in self.branches.get(&branch).into_iter().flatten() {
                moved
                    .sides
                    .entry(new * 2 + which)
                    .or_default()
                    .add(ordinal, id, wanted.side_tests);
            }
            for &changed in self.changed_branches.get(&branch).into_iter().flatten() {
                moved.mark(changed);
            }
        }
    }
}

impl Relocation {
    /// いくつものテストが記録のときに通った行 `lines` と、進んだ側ごとのテストの数 `sides` を、`moved` に足す。同じ
    /// テストを、2度足さないこと。
    pub(crate) fn add_counted(&self, moved: &mut Moved, lines: &[u32], sides: &[(u32, u32)]) {
        let nameless = Wanted {
            side_tests: 0,
            line: None,
        };
        self.add_lines(moved, (0, ""), lines, nameless);
        for &(side, tests) in sides {
            let (branch, which) = (side / 2, side % 2);
            let news = self.branches.get(&branch).map_or(&[][..], Vec::as_slice);
            for (at, new) in news.iter().enumerate() {
                if !news[..at].contains(new) {
                    let passed = moved.sides.entry(new * 2 + which).or_default();
                    passed.count += tests as usize;
                }
            }
            for &changed in self.changed_branches.get(&branch).into_iter().flatten() {
                moved.mark(changed);
            }
        }
    }
}

/// 対象のファイルごとの出力。パスのバイト列の昇順。ディレクトリの下だけで見つけたファイルは、通っていない所か
/// 記録の後に変わった関数があるときだけ出す。
fn reports(
    selected: &[(&Target, bool)],
    shapes: &[(&Path, &Shape)],
    moved: &[Moved],
) -> Vec<FileReport> {
    let mut reports: Vec<FileReport> = selected
        .iter()
        .zip(shapes)
        .zip(moved)
        .filter_map(|(((target, direct), (_, now)), moved)| {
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

/// ファイル1つの、通っていない所の位置。記録の後に変わった関数の中の位置は入れない。
pub(crate) struct Uncovered {
    /// 通っていない行。昇順。
    pub lines: Vec<u32>,
    /// 通っていない分岐の側: 分岐の番号と、`kind` の `sides()` の位置(0 か 1)。
    pub sides: Vec<(u32, usize)>,
    /// 記録の後に変わった関数の、今の宣言の先頭の行と名前。
    pub stale: Vec<(u32, String)>,
    /// 記録の後に変わった関数の中の、通過記録を置く行。
    pub hidden: BTreeSet<u32>,
    /// 通った行の数と分母。
    pub line_ratio: (u64, u64),
    /// 通った側の数と分母。
    pub side_ratio: (u64, u64),
}

/// 通過記録を置く行 `lines` と分岐の数 `branches` と今の形 `shape` を持つファイルの、通っていない所。`moved` は
/// 今の位置に移した記録。
pub(crate) fn uncovered(lines: &[u32], branches: usize, shape: &Shape, moved: &Moved) -> Uncovered {
    let mut hidden: BTreeSet<u32> = BTreeSet::new();
    let mut hidden_branches: BTreeSet<u32> = BTreeSet::new();
    let mut stale = Vec::new();
    for &index in &moved.stale {
        let function = &shape.functions[index];
        hidden.extend(function.statements.iter().map(|line| function.first + line));
        hidden_branches.extend(&function.branches);
        stale.push((function.first, function.name.clone()));
    }
    if moved.stale_outside {
        hidden.extend(&shape.outside_statements);
        hidden_branches.extend(&shape.outside_branches);
        stale.extend(
            shape
                .anonymous
                .iter()
                .map(|(name, line)| (*line, name.clone())),
        );
    }
    let covered = &moved.lines;
    let mut sides = Vec::new();
    let mut sides_covered = 0;
    for number in 0..branches as u32 {
        let reached = [0, 1].map(|side| moved.sides.contains_key(&(number * 2 + side)));
        sides_covered += reached.iter().filter(|reached| **reached).count() as u64;
        if !hidden_branches.contains(&number) {
            sides.extend(
                (0..2)
                    .filter(|&side| !reached[side])
                    .map(|side| (number, side)),
            );
        }
    }
    Uncovered {
        lines: lines
            .iter()
            .copied()
            .filter(|line| !covered.contains(line) && !hidden.contains(line))
            .collect(),
        sides,
        stale,
        line_ratio: (
            lines.iter().filter(|l| covered.contains(l)).count() as u64,
            lines.len() as u64,
        ),
        side_ratio: (sides_covered, branches as u64 * 2),
        hidden,
    }
}

/// ファイル `target`(今の形 `shape`)の出力。`moved` は今の位置に移した記録。記録の後に変わった関数の中の位置は
/// 出さず、関数ごとに [`Item::Stale`] を出す。
fn file_report(target: &Target, shape: &Shape, moved: &Moved) -> FileReport {
    let found = uncovered(&target.lines, target.branches.len(), shape, moved);
    let mut items: Vec<Item> = found
        .stale
        .into_iter()
        .map(|(line, function)| Item::Stale { line, function })
        .collect();
    items.extend(found.lines.into_iter().map(Item::Line));
    // 分岐を決めるソースを切り出すための、分岐の位置を求めた時と同じファイルの内容。読めないか、その後に
    // 書き換わっていれば切り出さない(位置が別の内容を指すため)
    let source = std::fs::read(&target.real)
        .ok()
        .filter(|bytes| Fingerprint::of(bytes) == target.original)
        .unwrap_or_default();
    for (number, side) in found.sides {
        let branch = target.branches[number as usize];
        // 判定に来たテストは、どちらかの側に進んだテストなので、通っていない側の反対の側に進んだテスト
        // (`String` の順はバイト列の順)
        let tests = moved
            .sides
            .get(&(number * 2 + 1 - side as u32))
            .map(|came| (came.first.iter().cloned().collect(), came.count));
        items.push(Item::Side {
            branch,
            side,
            tests,
            code: branch_code(&source, &branch),
        });
    }
    items.sort_by_key(Item::position);
    FileReport {
        coverage: FileCoverage {
            path: target.path.clone(),
            lines_total: found.line_ratio.1,
            lines_covered: found.line_ratio.0,
            branches_total: found.side_ratio.1,
            branches_covered: found.side_ratio.0,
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
