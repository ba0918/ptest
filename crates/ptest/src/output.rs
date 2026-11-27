//! 結果を出力の形式に合わせて文字列にする。

use ptest_core::check::SelectedTest;
use ptest_core::problem::{Location, Problem, path_text};
use ptest_runner::run::{Deprecation, FailureOutcome, Status, Summary, TestOutcome};
use serde::Serialize;

#[derive(Serialize)]
struct LocationLine {
    file: String,
    line: u32,
}

#[derive(Serialize)]
struct ErrorLine<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    kind: &'static str,
    message: &'a str,
    locations: Vec<LocationLine>,
}

fn location_line(location: &Location) -> LocationLine {
    LocationLine {
        file: path_text(&location.file),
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
            path_text(&location.file),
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
    file: String,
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
        file: path_text(&test.file),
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
    let mut text = format!("{}  ({}:{})\n", test.id, path_text(&test.file), test.line);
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

#[derive(Serialize)]
struct RunTestLine<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    id: &'a str,
    name: &'a str,
    file: String,
    line: u32,
    status: &'static str,
    duration_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    worker: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failures: Option<Vec<FailureLine<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skip_reason: Option<&'a str>,
}

#[derive(Serialize)]
struct FailureLine<'a> {
    kind: &'static str,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actual: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace: Option<Vec<TraceLine<'a>>>,
}

#[derive(Serialize)]
struct TraceLine<'a> {
    file: String,
    line: u32,
    function: &'a str,
}

fn failure_line(failure: &FailureOutcome) -> FailureLine<'_> {
    FailureLine {
        kind: failure.kind,
        message: &failure.message,
        file: failure.location.as_ref().map(|l| path_text(&l.file)),
        line: failure.location.as_ref().map(|l| l.line),
        expected: failure.expected.as_deref(),
        actual: failure.actual.as_deref(),
        trace: failure.trace.as_ref().map(|frames| {
            frames
                .iter()
                .map(|frame| TraceLine {
                    file: path_text(&frame.location.file),
                    line: frame.location.line,
                    function: &frame.function,
                })
                .collect()
        }),
    }
}

/// `ptest run` のテスト1件の結果を、JSONL の `test` の行にする(改行なし)。
pub fn run_test_line(outcome: &TestOutcome) -> String {
    let failed = outcome.status == Status::Failed;
    let line = RunTestLine {
        line_type: "test",
        id: &outcome.id,
        name: &outcome.name,
        file: path_text(&outcome.file),
        line: outcome.line,
        status: outcome.status.as_str(),
        duration_ms: outcome.duration_ms,
        worker: outcome.worker,
        failures: failed.then(|| outcome.failures.iter().map(failure_line).collect()),
        output: outcome.output.as_deref(),
        skip_reason: outcome.skip_reason.as_deref(),
    };
    serde_json::to_string(&line).expect("文字列と数と配列だけを持つ値は、常に JSON にできる")
}

#[derive(Serialize)]
struct SummaryLine {
    #[serde(rename = "type")]
    line_type: &'static str,
    total: usize,
    passed: usize,
    failed: usize,
    skipped: usize,
    not_run: usize,
    deprecations: usize,
    warnings: usize,
    duration_ms: f64,
    workers: usize,
}

/// 集計を、JSONL の `summary` の行にする(改行なし)。
pub fn summary_line(summary: &Summary) -> String {
    let line = SummaryLine {
        line_type: "summary",
        total: summary.total,
        passed: summary.passed,
        failed: summary.failed,
        skipped: summary.skipped,
        not_run: summary.not_run,
        deprecations: summary.deprecations,
        warnings: summary.warnings,
        duration_ms: summary.duration_ms,
        workers: summary.workers,
    };
    serde_json::to_string(&line).expect("整数と数だけを持つ値は、常に JSON にできる")
}

#[derive(Serialize)]
struct DeprecationLine<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
}

/// deprecation 1件を、JSONL の `deprecation` の行にする(改行なし)。
pub fn deprecation_line(deprecation: &Deprecation) -> String {
    let line = DeprecationLine {
        line_type: "deprecation",
        message: &deprecation.message,
        file: deprecation.location.as_ref().map(|l| path_text(&l.file)),
        line: deprecation.location.as_ref().map(|l| l.line),
        id: deprecation.id.as_deref(),
    };
    serde_json::to_string(&line).expect("文字列と整数だけを持つ値は、常に JSON にできる")
}
