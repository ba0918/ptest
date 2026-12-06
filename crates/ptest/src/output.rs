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
    // 標準出力だけを読む利用者には、止まったプロセスが出していた内容が、ここにしか届かない
    let message = if problem.output.is_empty() {
        problem.message.clone()
    } else {
        format!(
            "{}\nワーカーが最後に出した内容:\n{}",
            problem.message, problem.output
        )
    };
    let line = ErrorLine {
        line_type: "error",
        kind: problem.kind.as_str(),
        message: &message,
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
    let failed = matches!(outcome.status, Status::Failed | Status::FailsWhenRepeated);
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
    collections_skipped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    coverage: Option<CoverageLine>,
}

#[derive(Serialize)]
struct CoverageLine {
    lines_total: u64,
    lines_covered: u64,
    /// 小数第1位までの割合。分母が 0 なら null。
    percent: Option<f64>,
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
        collections_skipped: summary.collections_skipped,
        coverage: summary.coverage.map(|coverage| CoverageLine {
            lines_total: coverage.lines_total,
            lines_covered: coverage.lines_covered,
            // 10 倍の整数から作るので、JSON の数は小数第1位までの短い形になる
            percent: coverage.percent_tenths().map(|t| t as f64 / 10.0),
        }),
    };
    serde_json::to_string(&line).expect("数と真偽値だけを持つ値は、常に JSON にできる")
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

/// `ptest mutate` の2回目に失敗するテスト1件を、text 形式にする(末尾に改行を含む)。mutant が無くても子の中で
/// 失敗したことを書き、原因は断定しない。`isolated` なら `#[Isolated]` のテスト(子の中での実行は2回目ではない)。
pub fn repeated_test_text(outcome: &TestOutcome, isolated: bool) -> String {
    let what = if isolated {
        "mutant が無くても、子の中で失敗しました"
    } else {
        "mutant が無くても、親が1回実行した後の子の中で失敗しました"
    };
    format!("2回目に失敗: {}\n  {what}\n", outcome.id) + &failure_details(outcome)
}

/// 失敗したテスト1件を、text 形式にする(末尾に改行を含む)。
pub fn failed_test_text(outcome: &TestOutcome) -> String {
    format!("失敗: {}\n", outcome.id) + &failure_details(outcome)
}

/// 失敗したテスト1件の、見出しの行の後ろ(表示名、場所、失敗の内容、出力)。
fn failure_details(outcome: &TestOutcome) -> String {
    let mut text = String::new();
    if outcome.name != outcome.id && !outcome.id.ends_with(&format!("\\{}", outcome.name)) {
        text.push_str(&format!("  表示名: {}\n", outcome.name));
    }
    text.push_str(&format!(
        "  場所: {}:{}\n",
        path_text(&outcome.file),
        outcome.line
    ));
    for failure in &outcome.failures {
        text.push_str(&format!("  [{}] {}\n", failure.kind, failure.message));
        if let Some(location) = &failure.location {
            text.push_str(&format!(
                "    --> {}:{}\n",
                path_text(&location.file),
                location.line
            ));
        }
        if let Some(expected) = &failure.expected {
            text.push_str(&format!("    期待した値: {expected}\n"));
        }
        if let Some(actual) = &failure.actual {
            text.push_str(&format!("    実際の値:   {actual}\n"));
        }
        if let Some(trace) = failure.trace.as_ref().filter(|t| !t.is_empty()) {
            text.push_str("    呼び出しの履歴:\n");
            for frame in trace {
                text.push_str(&format!(
                    "      {}:{} {}\n",
                    path_text(&frame.location.file),
                    frame.location.line,
                    frame.function
                ));
            }
        }
    }
    if let Some(output) = &outcome.output {
        text.push_str("  テストの標準出力:\n");
        for line in output.lines() {
            text.push_str(&format!("    | {line}\n"));
        }
    }
    text
}

/// `--verbose` のときの、テスト1件の結果の行(末尾に改行を含む)。
pub fn test_status_text(outcome: &TestOutcome) -> String {
    let label = match outcome.status {
        Status::Passed => "成功",
        Status::Failed => "失敗",
        Status::Skipped => "スキップ",
        Status::FailsWhenRepeated => "2回目に失敗",
    };
    match &outcome.skip_reason {
        Some(reason) => format!("{label}  {} ({reason})\n", outcome.id),
        None => format!("{label}  {}\n", outcome.id),
    }
}

/// `--verbose` のときの、deprecation 1件の行(末尾に改行を含む)。
pub fn deprecation_text(deprecation: &Deprecation) -> String {
    let place = deprecation
        .location
        .as_ref()
        .map(|l| format!(" ({}:{})", path_text(&l.file), l.line))
        .unwrap_or_default();
    let test = deprecation
        .id
        .as_ref()
        .map(|id| format!(" [{id}]"))
        .unwrap_or_default();
    format!("deprecation: {}{place}{test}\n", deprecation.message)
}

/// 集計を text 形式にする(末尾に改行を含む)。
pub fn summary_text(summary: &Summary) -> String {
    let coverage = match summary.coverage {
        None => String::new(),
        Some(coverage) => match coverage.percent_tenths() {
            None => "カバレッジ: 対象の行なし\n".to_owned(),
            Some(tenths) => format!(
                "カバレッジ: {}.{}% ({}/{} 行)\n",
                tenths / 10,
                tenths % 10,
                coverage.lines_covered,
                coverage.lines_total
            ),
        },
    };
    format!(
        "対象 {} 件: 成功 {}、失敗 {}、スキップ {}、未実行 {}\n\
         {coverage}\
         deprecation {} 件、失敗にしなかった warning と notice {} 件\n\
         時間 {:.1} ms、ワーカー {}\n",
        summary.total,
        summary.passed,
        summary.failed,
        summary.skipped,
        summary.not_run,
        summary.deprecations,
        summary.warnings,
        summary.duration_ms,
        summary.workers
    )
}

/// `ptest mutate` の集計。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MutateSummary {
    /// 対象の mutant の件数。
    pub mutants: usize,
    pub killed: usize,
    pub survived: usize,
    pub accepted: usize,
    pub excluded_tests: usize,
    pub load_only: usize,
    pub no_tests: usize,
    /// 通過記録を取る実行で失敗したテストの件数。
    pub tests_failed: usize,
    /// 2回目に失敗するテストの件数。
    pub tests_fail_when_repeated: usize,
    pub duration_ms: u64,
    /// 同時に子を持っていた親の数の最大。
    pub workers: usize,
}

#[derive(Serialize)]
struct MutateSummaryLine<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    #[serde(flatten)]
    summary: &'a MutateSummary,
}

/// `ptest mutate` の集計の JSONL の行。
pub fn mutate_summary_line(summary: &MutateSummary) -> String {
    let line = MutateSummaryLine {
        line_type: "summary",
        summary,
    };
    serde_json::to_string(&line).expect("数だけを持つ値は、常に JSON にできる")
}

/// `ptest mutate` の集計の text の行。
pub fn mutate_summary_text(summary: &MutateSummary) -> String {
    format!(
        "mutants: {} (killed {}, survived {}, accepted {}, excluded_tests {}, load_only {}, no_tests {}), tests failed: {}, tests failing when repeated: {}, {} ms, workers: {}\n",
        summary.mutants,
        summary.killed,
        summary.survived,
        summary.accepted,
        summary.excluded_tests,
        summary.load_only,
        summary.no_tests,
        summary.tests_failed,
        summary.tests_fail_when_repeated,
        summary.duration_ms,
        summary.workers
    )
}

/// `ptest mutate` の mutant 1件(出力に使う形)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MutantLine {
    pub id: String,
    /// JSONL の `status` の値。
    pub status: &'static str,
    pub file: String,
    pub line: u32,
    pub function: String,
    pub original: String,
    pub replacement: String,
    /// その行を通るテストの ID の、先頭から10件まで。
    pub tests: Vec<String>,
    pub tests_total: usize,
    pub also_in_load: bool,
    /// 判定に使えるテストの結果が1件も無いまま survived にしたか。
    pub unexecuted: bool,
    /// 子の中で演算子を実行しなかったテストの ID の、先頭から10件まで(survived と accepted で、ある
    /// ときだけ)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tests_not_reaching: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tests_not_reaching_total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub killed_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub killed_kind: Option<&'static str>,
}

#[derive(Serialize)]
struct MutantJson<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    #[serde(flatten)]
    mutant: &'a MutantLine,
}

/// mutant 1件の JSONL の行(改行なし)。
pub fn mutant_line(mutant: &MutantLine) -> String {
    let line = MutantJson {
        line_type: "mutant",
        mutant,
    };
    serde_json::to_string(&line).expect("文字列と数だけを持つ値は、常に JSON にできる")
}

/// mutant 1件の text の行。
pub fn mutant_text(mutant: &MutantLine) -> String {
    let mut text = format!(
        "{} {} ({}:{} {})\n  {} -> {}\n  tests: {}",
        mutant.status,
        mutant.id,
        mutant.file,
        mutant.line,
        mutant.function,
        mutant.original,
        mutant.replacement,
        mutant.tests_total
    );
    if !mutant.tests.is_empty() {
        let more = if mutant.tests_total > mutant.tests.len() {
            ", ..."
        } else {
            ""
        };
        text.push_str(&format!(" ({}{more})", mutant.tests.join(", ")));
    }
    if mutant.also_in_load {
        text.push_str(", also run while loading");
    }
    if mutant.unexecuted {
        text.push_str(", no test result to judge it");
    }
    if let (Some(tests), Some(total)) =
        (&mutant.tests_not_reaching, mutant.tests_not_reaching_total)
    {
        let more = if total > tests.len() { ", ..." } else { "" };
        text.push_str(&format!(
            "\n  tests not reaching the operator in the child: {total} ({}{more})",
            tests.join(", ")
        ));
    }
    if let (Some(by), Some(kind)) = (&mutant.killed_by, mutant.killed_kind) {
        text.push_str(&format!(", killed by {by} ({kind})"));
    }
    text.push('\n');
    text
}

#[derive(Serialize)]
struct RecordLine<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    id: &'a str,
    reason: &'a str,
    state: &'a str,
}

/// 確認済みの記録1件の JSONL の行(改行なし)。
pub fn record_line(id: &str, reason: &str, state: &str) -> String {
    let line = RecordLine {
        line_type: "record",
        id,
        reason,
        state,
    };
    serde_json::to_string(&line).expect("文字列だけを持つ値は、常に JSON にできる")
}

#[derive(Serialize)]
struct NoticeLine<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    kind: &'static str,
    message: &'a str,
    locations: Vec<LocationLine>,
}

/// `ptest mutate` の通知1件の JSONL の行(改行なし)。
pub fn notice_line(notice: &ptest_runner::mutate::Notice) -> String {
    let line = NoticeLine {
        line_type: "notice",
        kind: notice.kind,
        message: &notice.message,
        locations: notice.locations.iter().map(location_line).collect(),
    };
    serde_json::to_string(&line).expect("文字列と数だけを持つ値は、常に JSON にできる")
}
