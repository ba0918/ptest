//! 結果を出力の形式に合わせて文字列にする。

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
