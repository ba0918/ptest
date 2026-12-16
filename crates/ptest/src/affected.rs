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
    /// 変わった関数のうち、保存したどのテストも通っていない関数の名前(バイト列の昇順)。
    pub unreached: Vec<String>,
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

fn unit_count(test: &RunTest) -> usize {
    match &test.cases {
        RunCases::Listed { selected, .. } => selected.len(),
        RunCases::None | RunCases::From(_) => 1,
    }
}

/// `plan` の絞った後のテストから選んだものだけの、実行の一覧。`always` は影響が無くても選ぶテスト。
pub fn choose(root: &Path, plan: &RunPlan, always: &Always) -> (Vec<RunFile>, Affected) {
    let current = plan
        .current
        .as_ref()
        .expect("an --affected plan includes current content");
    let mut candidates = Vec::new();
    let mut counted = 0;
    for file in &plan.files {
        let test_file = stored_path(root, &file.path);
        for test in &file.tests {
            counted += unit_count(test);
            // `#[Skip]` のテストは数えるが、選ばない
            if test.skip_reason.is_some() {
                continue;
            }
            let candidate = |case| Candidate {
                test_file: test_file.clone(),
                function: test.id.clone(),
                case,
                cases_from: matches!(test.cases, RunCases::From(_)),
            };
            match &test.cases {
                RunCases::Listed { labels, selected } => {
                    candidates.extend(
                        selected
                            .iter()
                            .map(|&at| candidate(Some(format!("{}[{}]", test.id, labels[at])))),
                    );
                }
                RunCases::None | RunCases::From(_) => candidates.push(candidate(None)),
            }
        }
    }
    // パスで絞った実行でも、どのテストも通っていない関数を、絞る前の全てのテストの記録で決める
    let test_files: std::collections::BTreeSet<&Path> = candidates
        .iter()
        .map(|c| c.test_file.as_path())
        .chain(
            current
                .version
                .tests
                .iter()
                .filter(|(_, entry)| entry.test_file)
                .map(|(path, _)| path.as_path()),
        )
        .collect();
    let saved = ptest_runner::store::load_saved(root, test_files);
    let selection = select(
        current,
        &saved,
        &candidates,
        &plan.test_ids,
        always,
        plan.config.bootstrap.is_some(),
    );
    let files = narrowed(&plan.files, &selection.selected);
    let affected = Affected {
        candidates: counted,
        selected: selection.selected.iter().filter(|s| **s).count(),
        full_reason: selection.full_reason,
        changed_functions: selection.changed_functions,
        changed_files: selection.changed_files,
        unreached: selection.unreached,
    };
    (files, affected)
}

/// `files` から、選んだ単位のテスト(`#[Cases]` は選んだ組)だけを残す。
fn narrowed(files: &[RunFile], mut selected: &[bool]) -> Vec<RunFile> {
    let result = files
        .iter()
        .filter_map(|file| {
            let tests: Vec<RunTest> = file
                .tests
                .iter()
                .filter(|test| test.skip_reason.is_none())
                .filter_map(|test| {
                    let (choices, rest) = selected.split_at(unit_count(test));
                    selected = rest;
                    if !choices.contains(&true) {
                        return None;
                    }
                    let mut test = test.clone();
                    if let RunCases::Listed { selected, .. } = &mut test.cases {
                        let mut choices = choices.iter();
                        selected
                            .retain(|_| *choices.next().expect("each case has a selection result"));
                    }
                    Some(test)
                })
                .collect();
            (!tests.is_empty()).then(|| RunFile {
                path: file.path.clone(),
                absolute: file.absolute.clone(),
                tests,
            })
        })
        .collect();
    debug_assert!(selected.is_empty());
    result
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
        Some(reason) => format!("running all tests: {reason}"),
        None => format!(
            "changed functions: {}; files with changes outside functions: {}",
            affected.changed_functions, affected.changed_files
        ),
    };
    let mut text = format!(
        " Affected tests: running {1} of {0} ({detail})\n",
        grouped(affected.candidates),
        grouped(affected.selected)
    );
    if !affected.unreached.is_empty() {
        let shown = &affected.unreached[..affected.unreached.len().min(SHOWN_UNREACHED)];
        let rest = affected.unreached.len() - shown.len();
        let more = if rest > 0 {
            format!(" and {rest} more")
        } else {
            String::new()
        };
        text.push_str(&format!(
            " Warning: changed functions not covered by any test ({}): {}{more}\n       Run all tests to check changes in processes without php_args() or process_headers(), long-running CLI workers, and untested code.\n",
            affected.unreached.len(),
            shown.join(", ")
        ));
    }
    text
}

/// text 形式の注意に出す、どのテストも通っていない関数の名前の数の上限。
const SHOWN_UNREACHED: usize = 10;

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

    #[test]
    fn the_notice_names_what_the_selection_cannot_follow() {
        let affected = Affected {
            candidates: 7,
            selected: 0,
            full_reason: None,
            changed_functions: 1,
            changed_files: 0,
            unreached: vec!["Shop\\Invoice::tax".to_owned()],
        };

        let text = text_line(&affected);

        for name in [
            "Shop\\Invoice::tax",
            "php_args()",
            "process_headers()",
            "long-running CLI workers",
        ] {
            assert!(text.contains(name), "{name}: {text}");
        }
    }
}
