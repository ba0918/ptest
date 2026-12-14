//! `ptest coverage` の出力。

use ptest_core::problem::path_text;
use serde_json::{Value, json};

use super::{file_line, ratios_text};
use crate::report::{FileReport, Item, side_name};

/// ファイル1つの JSONL の行(`file` の行と、通っていない所の `line` と `branch` の行。1行ずつ改行を付ける)。
pub fn report_lines(report: &FileReport) -> String {
    let path = path_text(&report.coverage.path);
    let mut text = if report.stale() {
        String::new()
    } else {
        file_line(&report.coverage) + "\n"
    };
    for item in &report.items {
        let line = match item {
            Item::Stale { line, function } => json!({
                "type": "stale",
                "path": path,
                "line": line,
                "function": function,
                "message": stale_message(function),
            }),
            Item::Line(line) => json!({"type": "line", "path": path, "line": line}),
            Item::Side {
                branch,
                side,
                tests,
                code,
            } => {
                let mut line = json!({
                    "type": "branch",
                    "path": path,
                    "line": branch.line,
                    "column": branch.column,
                    "kind": branch.kind.name(),
                    "side": side_name(branch.kind, *side),
                    "code": code,
                });
                if let Some((ids, total)) = tests {
                    line["tests"] = Value::from(ids.clone());
                    line["tests_total"] = Value::from(*total);
                }
                line
            }
        };
        text.push_str(&line.to_string());
        text.push('\n');
    }
    text
}

fn stale_message(function: &str) -> String {
    format!(
        "{function} は保存したカバレッジを取った後に変わったので、中の位置を出していません。ptest run --affected で記録を新しくしてください。"
    )
}

/// 使える記録の無いテストの件数 `missing` の `notice` の行(改行なし)。
pub fn coverage_notice_line(missing: usize) -> String {
    json!({"type": "notice", "missing": missing, "message": notice_message(missing)}).to_string()
}

fn notice_message(missing: usize) -> String {
    format!(
        "使える保存したカバレッジの無いテストが {missing} 件あります。そのテストの通った所は数えていません。ptest run --coverage で取り直してください。"
    )
}

/// ファイル1つの text 形式(末尾に改行を含む)。
pub fn report_text(report: &FileReport) -> String {
    let coverage = &report.coverage;
    let mut text = if report.stale() {
        format!("{}\n", path_text(&coverage.path))
    } else {
        format!(
            "{}  {}\n",
            path_text(&coverage.path),
            ratios_text(
                (coverage.lines_covered, coverage.lines_total),
                (coverage.branches_covered, coverage.branches_total)
            )
        )
    };
    for item in &report.items {
        match item {
            Item::Stale { line, function } => {
                text.push_str(&format!("  {line:>5}  {}\n", stale_message(function)));
            }
            Item::Line(line) => text.push_str(&format!("  {line:>5}  行を通っていない\n")),
            Item::Side {
                branch,
                side,
                tests,
                code,
            } => {
                let mut line = format!(
                    "  {:>5}  {} の{}側を通っていない(桁 {})  {code}",
                    branch.line,
                    branch.kind.name(),
                    side_text(side_name(branch.kind, *side)),
                    branch.column
                );
                if let Some((ids, total)) = tests {
                    line.push_str(&format!(
                        "  反対の側に進んだテスト {total} 件: {}",
                        ids.join(", ")
                    ));
                }
                text.push_str(&line);
                text.push('\n');
            }
        }
    }
    text
}

/// 使える記録の無いテストの件数 `missing` の text 形式(末尾に改行を含む)。
pub fn coverage_notice_text(missing: usize) -> String {
    format!("{}\n", notice_message(missing))
}

/// text 形式の側の言い方。
fn side_text(side: &str) -> &'static str {
    match side {
        "true" => "真の",
        "false" => "偽の",
        "entered" => "入った",
        "not_entered" => "入らなかった",
        "matched" => "一致した",
        "not_matched" => "一致しなかった",
        "not_null" => " null 以外の",
        "null" => " null の",
        "evaluated" => "右側を評価した",
        _ => "右側を評価しない",
    }
}
