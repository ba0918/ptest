//! 結果を出力の形式に合わせて文字列にする。

use ptest_core::check::SelectedTest;
use ptest_core::problem::{Location, Problem};
use serde::Serialize;

#[derive(Serialize)]
struct LocationLine<'a> {
    file: std::borrow::Cow<'a, str>,
    line: u32,
}

#[derive(Serialize)]
struct ErrorLine<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    kind: &'static str,
    message: &'a str,
    locations: Vec<LocationLine<'a>>,
}

fn location_line(location: &Location) -> LocationLine<'_> {
    LocationLine {
        file: location.file.to_string_lossy(),
        line: location.line,
    }
}

/// 実行前のエラー1件を、JSONL の `error` の行にする(改行なし)。
pub fn error_line(problem: &Problem) -> String {
    let line = ErrorLine {
        line_type: "error",
        kind: problem.kind.as_str(),
        message: &problem.message,
        locations: problem.locations.iter().map(location_line).collect(),
    };
    serde_json::to_string(&line).expect("文字列と整数だけを持つ値は、常に JSON にできる")
}

/// 実行前のエラー1件を、text 形式にする(末尾に改行を含む)。
pub fn error_text(problem: &Problem) -> String {
    let mut text = format!("エラー[{}]: {}\n", problem.kind.as_str(), problem.message);
    for location in &problem.locations {
        text.push_str(&format!(
            "  --> {}:{}\n",
            location.file.to_string_lossy(),
            location.line
        ));
    }
    text
}

#[derive(Serialize)]
struct TestLine<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    id: &'a str,
    name: &'a str,
    file: std::borrow::Cow<'a, str>,
    line: u32,
    before_each: &'a [String],
    isolated: bool,
    skip_reason: Option<&'a str>,
    cases_from: Option<&'a str>,
}

/// 対象のテスト1件を、`ptest list` の JSONL の `test` の行にする(改行なし)。
pub fn test_line(test: &SelectedTest) -> String {
    let line = TestLine {
        line_type: "test",
        id: &test.id,
        name: &test.name,
        file: test.file.to_string_lossy(),
        line: test.line,
        before_each: &test.before_each,
        isolated: test.isolated,
        skip_reason: test.skip_reason.as_deref(),
        cases_from: test.cases_from.as_deref(),
    };
    serde_json::to_string(&line).expect("文字列と整数と真偽値だけを持つ値は、常に JSON にできる")
}

/// 対象のテスト1件を、`ptest list` の text 形式にする(末尾に改行を含む)。
pub fn test_text(test: &SelectedTest) -> String {
    let mut text = format!(
        "{}  ({}:{})\n",
        test.id,
        test.file.to_string_lossy(),
        test.line
    );
    if test.name != test.id {
        text.push_str(&format!("    表示名: {}\n", test.name));
    }
    if !test.before_each.is_empty() {
        text.push_str(&format!("    前準備: {}\n", test.before_each.join(", ")));
    }
    if test.isolated {
        text.push_str("    #[Isolated]: 別プロセスで実行する\n");
    }
    if let Some(reason) = &test.skip_reason {
        text.push_str(&format!("    スキップ: {reason}\n"));
    }
    if let Some(function) = &test.cases_from {
        text.push_str(&format!(
            "    #[CasesFrom]: {function}(組は実行時に決まる)\n"
        ));
    }
    text
}
