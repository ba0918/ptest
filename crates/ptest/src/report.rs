//! `ptest coverage`: 保存したカバレッジを読んで、通っていない行と分岐の側を出す。テストは実行せず、何も書かない。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use ptest_core::ReportPlan;
use ptest_core::affected::select::same_minor;
use ptest_core::affected::version::{PTEST_VERSION, stored_path};
use ptest_core::coverage::{KnownCases, Target};
use ptest_core::instrument::{Branch, BranchKind};
use ptest_core::problem::{Problem, ProblemKind};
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
    },
}

impl Item {
    fn position(&self) -> (u32, u32) {
        match self {
            Item::Line(line) => (*line, 0),
            Item::Side { branch, .. } => (branch.line, branch.column),
        }
    }
}

/// 使える記録を合わせたもの。
#[derive(Default)]
struct Records {
    /// 使える記録の、テストの ID と記録。
    used: Vec<(String, StoredTest)>,
    /// 使える記録の無いテストの件数(`#[Skip]` のテストを除く)。
    missing: usize,
}

pub fn run(args: &CoverageArgs) -> CommandResult {
    let root = project_root().map_err(|p| vec![p])?;
    let plan = ptest_core::plan_report(&root, cpu_count(), &args.paths)?;
    tell_short_tag_files(&root, &plan, &args.paths);
    let selected = compilable(&root, &plan, &args.paths)?;
    let records = records(&root, &plan);
    if records.used.is_empty() {
        return Err(vec![Problem::new(
            ProblemKind::NoCoverage,
            "今見つかるテストに、使える保存したカバレッジがありません。ptest run --coverage で取ってください。"
                .to_owned(),
            Vec::new(),
        )]);
    }
    let reports = reports(&root, &selected, &records);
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

/// 今見つかるテストの、保存した記録のうち使えるもの(読める形式で、ptest の版と PHP の minor 版が今と同じ)と、
/// 使える記録の無いテストの件数。
fn records(root: &Path, plan: &ReportPlan) -> Records {
    let mut usable_versions: HashMap<String, bool> = HashMap::new();
    let mut usable = |name: &str| {
        *usable_versions.entry(name.to_owned()).or_insert_with(|| {
            store::read_version(root, name).is_some_and(|version| {
                version.ptest == PTEST_VERSION && same_minor(&version.php, &plan.php.version)
            })
        })
    };
    let mut records = Records::default();
    for (test_file, tests) in &plan.tests {
        let mut stored: StoredFile = store::read_stored(root, &stored_path(root, test_file));
        for test in tests {
            let id = &test.known.id;
            let mut found = Vec::new();
            let mut missing = 0;
            match &test.known.cases {
                KnownCases::None => match stored.tests.remove(id) {
                    Some(record) if usable(&record.version) => found.push((id.clone(), record)),
                    _ => missing += 1,
                },
                KnownCases::Listed(labels) => {
                    for label in labels {
                        let case = format!("{id}[{label}]");
                        match stored.tests.remove(&case) {
                            Some(record) if usable(&record.version) => found.push((case, record)),
                            _ => missing += 1,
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
                            && usable(&record.version)
                        {
                            found.push((case, record));
                        }
                    }
                    // 組は実行するまで分からないので、最後に実行したときの組の一覧があればその組ごとに、
                    // 無ければ関数1つを1件と数える
                    missing = match stored.labels.get(id) {
                        Some(labels) => labels
                            .iter()
                            .filter(|label| {
                                let case = format!("{id}[{label}]");
                                !found.iter().any(|(id, _)| *id == case)
                            })
                            .count(),
                        None => usize::from(found.is_empty()),
                    };
                }
            }
            if !test.skipped {
                records.missing += missing;
            }
            records.used.extend(found);
        }
    }
    records
}

/// 対象のファイルごとの出力。パスのバイト列の昇順。ディレクトリの下だけで見つけたファイルは、通っていない所が
/// あるときだけ出す。
fn reports(root: &Path, selected: &[(&Target, bool)], records: &Records) -> Vec<FileReport> {
    let index: HashMap<PathBuf, usize> = selected
        .iter()
        .enumerate()
        .map(|(i, (target, _))| (stored_path(root, &target.path), i))
        .collect();
    let mut lines: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); selected.len()];
    // ファイルごとの、側ごとの通ったテストの ID
    let mut sides: Vec<BTreeMap<u32, BTreeSet<&str>>> = vec![BTreeMap::new(); selected.len()];
    let place = |path: &Arc<Path>| index.get(path.as_ref()).copied();
    for (id, record) in &records.used {
        for (path, line) in &record.lines {
            if let Some(file) = place(path) {
                lines[file].insert(*line);
            }
        }
        for (path, side) in &record.sides {
            if let Some(file) = place(path) {
                sides[file].entry(*side).or_default().insert(id.as_str());
            }
        }
    }
    let mut reports: Vec<FileReport> = selected
        .iter()
        .enumerate()
        .filter_map(|(file, (target, direct))| {
            let report = file_report(target, &lines[file], &sides[file]);
            let holed = report.coverage.lines_covered < report.coverage.lines_total
                || report.coverage.branches_covered < report.coverage.branches_total;
            (*direct || holed).then_some(report)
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

/// ファイル `target` の出力。`covered` は通った行、`taken` は側ごとの通ったテストの ID。
fn file_report(
    target: &Target,
    covered: &BTreeSet<u32>,
    taken: &BTreeMap<u32, BTreeSet<&str>>,
) -> FileReport {
    let mut items: Vec<Item> = target
        .lines
        .iter()
        .filter(|line| !covered.contains(line))
        .map(|&line| Item::Line(line))
        .collect();
    let mut sides_covered = 0;
    for (number, branch) in target.branches.iter().enumerate() {
        let side_tests = |side: u32| taken.get(&(number as u32 * 2 + side));
        let tests = [side_tests(0), side_tests(1)];
        sides_covered += tests.iter().filter(|t| t.is_some()).count() as u64;
        // 判定に来たテストは、どちらかの側に進んだテスト
        let came: BTreeSet<&str> = tests
            .iter()
            .flatten()
            .flat_map(|t| t.iter().copied())
            .collect();
        for (side, tests_of_side) in tests.iter().enumerate() {
            if tests_of_side.is_some() {
                continue;
            }
            let listed = (!came.is_empty()).then(|| {
                let mut ids: Vec<&str> = came.iter().copied().collect();
                ids.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                (
                    ids.iter()
                        .take(LISTED_TESTS)
                        .map(|id| (*id).to_owned())
                        .collect(),
                    ids.len(),
                )
            });
            items.push(Item::Side {
                branch: *branch,
                side,
                tests: listed,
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

/// 側の名前(JSONL の `side`)。
pub fn side_name(kind: BranchKind, side: usize) -> &'static str {
    kind.sides()[side]
}
