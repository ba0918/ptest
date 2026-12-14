//! `ptest run --affected`: 絞った後のテストから、保存したカバレッジと今の内容を比べて選んだものだけの実行の
//! 一覧を作る。

use std::path::Path;

use ptest_core::RunPlan;
use ptest_core::affected::select::{Always, Candidate, select};
use ptest_core::affected::version::stored_path;
use ptest_core::check::{RunCases, RunFile, RunTest};

/// 選んだ結果の、出力に出すもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Affected {
    /// 絞った後のテストの件数(`#[Skip]` のテストを含む)。
    pub candidates: usize,
    /// 選んだテストの件数。
    pub selected: usize,
    /// 全件に戻ったときの理由。
    pub full_reason: Option<String>,
    /// 変わったと判定した関数の数。
    pub changed_functions: usize,
    /// 関数の本体の外が変わったと判定したファイルの数。
    pub changed_files: usize,
}

/// 影響が無くても選ぶテスト: 前回の `ptest run` で失敗したテストと、seed を保存した PBT のテスト。
pub fn always(root: &Path) -> Always {
    Always {
        failed: ptest_runner::failed::Failed::load(root)
            .ids()
            .map(str::to_owned)
            .collect(),
        seeded: ptest_runner::seeds::Seeds::load(root)
            .ids()
            .map(str::to_owned)
            .collect(),
    }
}

/// 選ぶ単位1つと、それが一覧のどこのものか。
struct Unit {
    file: usize,
    test: usize,
    /// `#[Cases]` の組なら、対象の組の中での位置。
    case: Option<usize>,
}

/// `plan` の絞った後のテストから選んだものだけの、実行の一覧。`always` は影響が無くても選ぶテスト。
pub fn choose(root: &Path, plan: &RunPlan, always: &Always) -> (Vec<RunFile>, Affected) {
    let current = plan
        .current
        .as_ref()
        .expect("--affected の計画には今の内容がある");
    let mut candidates = Vec::new();
    let mut units = Vec::new();
    let mut counted = 0;
    for (file_index, file) in plan.files.iter().enumerate() {
        let test_file = stored_path(root, &file.path);
        for (test_index, test) in file.tests.iter().enumerate() {
            let cases_from = matches!(test.cases, RunCases::From(_));
            let cases: Vec<Option<(usize, String)>> = match &test.cases {
                RunCases::Listed { labels, selected } => selected
                    .iter()
                    .map(|&at| Some((at, format!("{}[{}]", test.id, labels[at]))))
                    .collect(),
                _ => vec![None],
            };
            counted += cases.len();
            // `#[Skip]` のテストは数えるが、選ばない
            if test.skip_reason.is_some() {
                continue;
            }
            for case in cases {
                units.push(Unit {
                    file: file_index,
                    test: test_index,
                    case: case.as_ref().map(|(at, _)| *at),
                });
                candidates.push(Candidate {
                    test_file: test_file.clone(),
                    function: test.id.clone(),
                    case: case.map(|(_, id)| id),
                    cases_from,
                });
            }
        }
    }
    let test_files: std::collections::BTreeSet<&Path> =
        candidates.iter().map(|c| c.test_file.as_path()).collect();
    let saved = ptest_runner::store::load_saved(root, test_files);
    let selection = select(
        current,
        &saved,
        &candidates,
        always,
        plan.config.bootstrap.is_some(),
    );
    let files = narrowed(&plan.files, &units, &selection.selected);
    let affected = Affected {
        candidates: counted,
        selected: selection.selected.iter().filter(|s| **s).count(),
        full_reason: selection.full_reason,
        changed_functions: selection.changed_functions,
        changed_files: selection.changed_files,
    };
    (files, affected)
}

/// `files` から、選んだ単位のテスト(`#[Cases]` は選んだ組)だけを残す。
fn narrowed(files: &[RunFile], units: &[Unit], selected: &[bool]) -> Vec<RunFile> {
    let mut kept: Vec<Vec<(usize, Option<usize>)>> = vec![Vec::new(); files.len()];
    for (unit, chosen) in units.iter().zip(selected) {
        if *chosen {
            kept[unit.file].push((unit.test, unit.case));
        }
    }
    files
        .iter()
        .zip(kept)
        .filter(|(_, kept)| !kept.is_empty())
        .map(|(file, kept)| {
            let tests: Vec<RunTest> = file
                .tests
                .iter()
                .enumerate()
                .filter_map(|(index, test)| {
                    let cases: Vec<usize> = kept
                        .iter()
                        .filter(|(at, _)| *at == index)
                        .filter_map(|(_, case)| *case)
                        .collect();
                    if !kept.iter().any(|(at, _)| *at == index) {
                        return None;
                    }
                    let mut test = test.clone();
                    if let RunCases::Listed { selected, .. } = &mut test.cases {
                        *selected = cases;
                    }
                    Some(test)
                })
                .collect();
            RunFile {
                path: file.path.clone(),
                absolute: file.absolute.clone(),
                tests,
            }
        })
        .collect()
}

/// 数を3桁ごとに `,` で区切る。
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// text 形式で、テストの結果より前に出す1行(改行付き)。
pub fn text_line(affected: &Affected) -> String {
    let detail = match &affected.full_reason {
        Some(reason) => format!("全件を実行: {reason}"),
        None => format!(
            "変わった関数 {} 個、関数の外が変わったファイル {} 個",
            affected.changed_functions, affected.changed_files
        ),
    };
    format!(
        " 影響のあるテスト: {} 件のうち {} 件を実行({detail})\n",
        grouped(affected.candidates),
        grouped(affected.selected)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_grouped_by_three_digits() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1204), "1,204");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }
}
