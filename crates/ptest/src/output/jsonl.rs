//! エラー、テスト一覧、実行結果の JSONL への変換。
use crate::affected::Affected;
use ptest_core::check::SelectedTest;
use ptest_core::problem::{Location, Problem, path_text};
use ptest_runner::property::seed_text;
use ptest_runner::run::{
    self, Deprecation, FailureOutcome, FileCoverage, PropertyOutcome, Status, Summary, TestOutcome,
};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct LocationLine {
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

pub(super) fn location_line(location: &Location) -> LocationLine {
    LocationLine {
        file: path_text(&location.file),
        line: location.line,
    }
}

#[derive(Serialize)]
struct SetupLine {
    #[serde(rename = "type")]
    line_type: &'static str,
    extension: SetupItem,
    #[serde(skip_serializing_if = "Option::is_none")]
    config: Option<SetupItem>,
}

#[derive(Serialize)]
struct SetupItem {
    path: Option<String>,
    action: &'static str,
}

/// `ptest setup` の結果を、JSONL の `setup` の行にする(改行なし)。
pub fn setup_line(done: &ptest_core::setup::Setup) -> String {
    let line = SetupLine {
        line_type: "setup",
        extension: SetupItem {
            path: done.extension.path.as_deref().map(path_text),
            action: match done.extension.action {
                ptest_core::setup::Action::Built => "built",
                ptest_core::setup::Action::Unchanged => "unchanged",
            },
        },
        config: done.config_file.map(|action| SetupItem {
            path: Some(ptest_core::config::CONFIG_FILE.to_owned()),
            action: match action {
                ptest_core::setup::ConfigAction::Created => "created",
                ptest_core::setup::ConfigAction::Unchanged => "unchanged",
            },
        }),
    };
    serde_json::to_string(&line).expect("strings always serialize to JSON")
}

/// 実行前のエラー1件を、JSONL の `error` の行にする(改行なし)。
pub fn error_line(problem: &Problem) -> String {
    // 標準出力だけを読む利用者には、止まったプロセスが出していた内容が、ここにしか届かない
    let combined;
    let message = if problem.output.is_empty() {
        &problem.message
    } else {
        combined = format!(
            "{}\nLast worker output:\n{}",
            problem.message, problem.output
        );
        &combined
    };
    let line = ErrorLine {
        line_type: "error",
        kind: problem.kind.as_str(),
        message,
        locations: problem.locations.iter().map(location_line).collect(),
    };
    serde_json::to_string(&line).expect("strings and integers always serialize to JSON")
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
    serde_json::to_string(&line).expect("strings, integers and booleans always serialize to JSON")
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
    property: Option<PropertyLine<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skip_reason: Option<&'a str>,
}

#[derive(Serialize)]
struct PropertyLine<'a> {
    seed: String,
    runs: u64,
    shrinks: u64,
    counterexample: Vec<DrawnLine<'a>>,
}

#[derive(Serialize)]
struct DrawnLine<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
    value: &'a str,
}

fn property_line(property: &PropertyOutcome) -> PropertyLine<'_> {
    PropertyLine {
        seed: seed_text(property.seed),
        runs: property.runs,
        shrinks: property.shrinks,
        counterexample: property
            .counterexample
            .iter()
            .map(|drawn| DrawnLine {
                label: drawn.label.as_deref(),
                file: drawn.location.as_ref().map(|l| path_text(&l.file)),
                line: drawn.location.as_ref().map(|l| l.line),
                value: &drawn.value,
            })
            .collect(),
    }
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
    differences: Option<Vec<DifferenceLine<'a>>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    differences_stopped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace: Option<Vec<TraceLine<'a>>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    previous: Vec<PreviousLine<'a>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    previous_stopped: bool,
}

#[derive(Serialize)]
struct PreviousLine<'a> {
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
}

#[derive(Serialize)]
struct DifferenceLine<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actual: Option<&'a str>,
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
        differences: failure.differences.as_ref().map(|d| {
            d.entries
                .iter()
                .map(|entry| DifferenceLine {
                    path: entry.path.as_deref(),
                    line: entry.line,
                    expected: entry.expected.as_deref(),
                    actual: entry.actual.as_deref(),
                })
                .collect()
        }),
        differences_stopped: failure.differences.as_ref().is_some_and(|d| d.stopped),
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
        previous: failure
            .previous
            .iter()
            .map(|cause| PreviousLine {
                message: &cause.message,
                file: cause.location.as_ref().map(|l| path_text(&l.file)),
                line: cause.location.as_ref().map(|l| l.line),
            })
            .collect(),
        previous_stopped: failure.previous_stopped,
    }
}

/// `ptest run` のテスト1件の結果を、JSONL の `test` の行にする(改行なし)。
pub fn run_test_line(outcome: &TestOutcome) -> String {
    serde_json::to_string(&test_result(outcome)).expect("test results serialize to JSON")
}

pub fn diagnosed_line(outcome: &TestOutcome, data: serde_json::Value) -> String {
    let mut line = serde_json::json!(test_result(outcome));
    line["diagnostics"] = data;
    format!("{line}\n")
}

fn test_result(outcome: &TestOutcome) -> RunTestLine<'_> {
    let failed = matches!(outcome.status, Status::Failed | Status::FailsWhenRepeated);
    RunTestLine {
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
        property: failed
            .then(|| outcome.property.as_ref().map(property_line))
            .flatten(),
        skip_reason: outcome.skip_reason.as_deref(),
    }
}

pub fn fuzz_line(outcome: &TestOutcome, stats: ptest_runner::fuzz::Stats) -> String {
    let mut line = serde_json::json!(test_result(outcome));
    line["trials"] = stats.trials.into();
    line["discarded"] = stats.discarded.into();
    line["corpus"] = stats.corpus.into();
    if outcome.status == Status::Failed {
        if let Some(property) = line["property"].as_object_mut() {
            property.remove("seed");
        }
        line["property"]["saved"] = stats.saved.into();
        line["property"]["rerun"] = super::fuzz_command(outcome).into();
    }
    line.to_string()
}

pub fn fuzz_summary(
    summary: &Summary,
    seconds: u64,
    stats: ptest_runner::fuzz::Stats,
    browser_tests_not_run: usize,
) -> String {
    let mut line = serde_json::json!(counts(summary, None));
    line["duration_secs"] = seconds.into();
    line["trials"] = stats.trials.into();
    line["discarded"] = stats.discarded.into();
    line["corpus"] = stats.corpus.into();
    line["browser_tests_not_run"] = browser_tests_not_run.into();
    line.to_string()
}

#[derive(Serialize)]
struct SummaryLine<'a> {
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
    collections_skipped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    coverage: Option<CoverageLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    affected: Option<AffectedLine<'a>>,
}

#[derive(Serialize)]
struct AffectedLine<'a> {
    candidates: usize,
    selected: usize,
    full_reason: Option<&'a str>,
    unreached: &'a [String],
}

#[derive(Serialize)]
struct CoverageLine {
    lines_total: u64,
    lines_covered: u64,
    /// 小数第1位までの割合。分母が 0 なら null。
    percent: Option<f64>,
    branches_total: u64,
    branches_covered: u64,
    branches_percent: Option<f64>,
}

#[derive(Serialize)]
struct FileLine<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    path: &'a str,
    lines_total: u64,
    lines_covered: u64,
    lines_percent: Option<f64>,
    branches_total: u64,
    branches_covered: u64,
    branches_percent: Option<f64>,
}

/// ファイル1つの割合を、JSONL の `file` の行にする(改行なし)。
pub fn file_line(file: &FileCoverage) -> String {
    let path = path_text(&file.path);
    let tenths = |covered, total| run::percent_tenths(covered, total).map(|t| t as f64 / 10.0);
    let line = FileLine {
        line_type: "file",
        path: &path,
        lines_total: file.lines_total,
        lines_covered: file.lines_covered,
        lines_percent: tenths(file.lines_covered, file.lines_total),
        branches_total: file.branches_total,
        branches_covered: file.branches_covered,
        branches_percent: tenths(file.branches_covered, file.branches_total),
    };
    serde_json::to_string(&line).expect("file coverage ratios serialize to JSON")
}

/// `--coverage` の実行の、通っていない所が残るファイルの `file` の行(1行ずつ改行を付ける)。
pub fn file_lines(summary: &Summary) -> String {
    summary
        .coverage
        .iter()
        .flat_map(|coverage| &coverage.files)
        .map(|file| file_line(file) + "\n")
        .collect()
}

/// 集計を、JSONL の `summary` の行にする(改行なし)。
/// `--affected` のときは、`affected` に選んだ結果を足す。
pub fn summary_line(summary: &Summary, affected: Option<&Affected>) -> String {
    serde_json::to_string(&counts(summary, affected)).expect("summaries serialize to JSON")
}

fn counts<'a>(summary: &Summary, affected: Option<&'a Affected>) -> SummaryLine<'a> {
    SummaryLine {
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
        collections_skipped: summary.collections_skipped,
        coverage: summary.coverage.as_ref().map(|coverage| CoverageLine {
            lines_total: coverage.lines_total,
            lines_covered: coverage.lines_covered,
            // 10 倍の整数から作るので、JSON の数は小数第1位までの短い形になる
            percent: coverage.percent_tenths().map(|t| t as f64 / 10.0),
            branches_total: coverage.branches_total,
            branches_covered: coverage.branches_covered,
            branches_percent: coverage.branches_percent_tenths().map(|t| t as f64 / 10.0),
        }),
        affected: affected.map(|affected| AffectedLine {
            candidates: affected.candidates,
            selected: affected.selected,
            full_reason: affected.full_reason.as_deref(),
            unreached: &affected.unreached,
        }),
    }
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
    serde_json::to_string(&line).expect("strings and integers always serialize to JSON")
}
