//! 結果を出力の形式に合わせて文字列にする。

mod mutation;
pub(crate) use mutation::*;

use ptest_core::check::SelectedTest;
use ptest_core::problem::{Location, Problem, path_text};
use ptest_runner::protocol::{Differences, seed_text};
use ptest_runner::run::{
    Deprecation, FailureOutcome, PropertyOutcome, Status, Summary, TestOutcome,
};
use serde::Serialize;

use crate::code::Sources;
use crate::line_diff::{self, Op};
use crate::style::{self, Paint};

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
        property: failed
            .then(|| outcome.property.as_ref().map(property_line))
            .flatten(),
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

/// 失敗の詳細の区切りの行の長さ(列)。
const RULE_COLUMNS: usize = 57;

/// ファイルの行で、パスに使う列の最小の幅。
const PATH_COLUMNS: usize = 44;

/// テストファイル1つの、結果ごとの件数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCount {
    /// 出力に使う形のパス。
    pub path: String,
    pub tests: usize,
    pub failed: usize,
    pub skipped: usize,
}

/// 終わった後のファイルの行(末尾に改行を含む)。失敗かスキップがあるファイルだけを1行ずつ出し(失敗の
/// あるファイルが先)、残りのファイルは数だけを示す。
pub fn files_text(paint: Paint, files: &[FileCount]) -> String {
    let mut shown: Vec<&FileCount> = files
        .iter()
        .filter(|f| f.failed > 0 || f.skipped > 0)
        .collect();
    shown.sort_by(|a, b| {
        (b.failed > 0)
            .cmp(&(a.failed > 0))
            .then(a.path.cmp(&b.path))
    });
    let columns = shown
        .iter()
        .map(|f| style::width(&f.path) + 2)
        .max()
        .unwrap_or(0)
        .max(PATH_COLUMNS);
    let mut text = String::new();
    for file in &shown {
        let mark = if file.failed > 0 {
            paint.red("✗")
        } else {
            paint.green("✓")
        };
        text.push_str(&format!(
            " {mark} {}{}",
            style::pad(&file.path, columns),
            paint.gray(&format!("{} 件", file.tests))
        ));
        if file.failed > 0 {
            text.push_str(&format!("  {}", paint.red(&format!("✗ {}", file.failed))));
        }
        if file.skipped > 0 {
            text.push_str(&format!(
                "  {}",
                paint.yellow(&format!("○ {}", file.skipped))
            ));
        }
        text.push('\n');
    }
    let rest = files.len() - shown.len();
    if rest > 0 {
        let line = if shown.is_empty() {
            format!("{rest} ファイルは全て成功")
        } else {
            format!("他の {rest} ファイルは全て成功")
        };
        text.push_str(&format!(" {}\n", paint.gray(&line)));
    }
    text
}

/// 失敗の詳細の前に置く区切り(前後の空行を含む)。
pub fn failures_rule(paint: Paint) -> String {
    let head = "── 失敗 ";
    let rule = "─".repeat(RULE_COLUMNS.saturating_sub(style::width(head)));
    format!("\n{}\n", paint.red_bold(&format!("{head}{rule}")))
}

/// `ptest mutate` の2回目に失敗するテスト1件を、text 形式にする(末尾に改行を含む)。mutant が無くても子の中で
/// 失敗したことを書き、原因は断定しない。`isolated` なら `#[Isolated]` のテスト(子の中での実行は2回目ではない)。
pub fn repeated_test_text(
    paint: Paint,
    sources: &mut Sources,
    outcome: &TestOutcome,
    isolated: bool,
) -> String {
    let what = if isolated {
        "mutant が無くても、子の中で失敗しました"
    } else {
        "mutant が無くても、親が1回実行した後の子の中で失敗しました"
    };
    let mut text = failed_heading(paint, outcome, Some("2回目に失敗"));
    text.push_str(&format!("   {}\n", paint.gray(what)));
    text.push_str(&failure_details(paint, sources, outcome));
    text
}

/// 失敗したテスト1件を、text 形式にする(前に空行、末尾に改行を含む)。
pub fn failed_test_text(paint: Paint, sources: &mut Sources, outcome: &TestOutcome) -> String {
    failed_heading(paint, outcome, None) + &failure_details(paint, sources, outcome)
}

/// 失敗したテストの見出し: ID、ファイルと行。表示名が ID の末尾と違えば、次の行に出す。
fn failed_heading(paint: Paint, outcome: &TestOutcome, label: Option<&str>) -> String {
    let label = label
        .map(|l| format!("{} ", paint.red_bold(l)))
        .unwrap_or_default();
    let mut text = format!(
        "\n {} {label}{}  {}\n",
        paint.red_bold("✗"),
        paint.bold(&outcome.id),
        paint.gray(&format!("{}:{}", path_text(&outcome.file), outcome.line))
    );
    if outcome.name != outcome.id && !outcome.id.ends_with(&format!("\\{}", outcome.name)) {
        text.push_str(&format!(
            "   {}\n",
            paint.gray(&format!("表示名: {}", outcome.name))
        ));
    }
    text
}

/// 失敗したテスト1件の、見出しの行の後ろ(失敗の内容、前後のコード、呼び出しの履歴、出力)。
fn failure_details(paint: Paint, sources: &mut Sources, outcome: &TestOutcome) -> String {
    let mut text = String::new();
    for failure in &outcome.failures {
        text.push_str(&format!("   {}\n", failure_message(paint, failure)));
        if let Some(differences) = &failure.differences {
            text.push_str(&diff_lines(paint, differences));
        }
        if let Some(expected) = &failure.expected {
            text.push_str(&value_lines(paint, "- 期待 ", expected, true));
        }
        if let Some(actual) = &failure.actual {
            text.push_str(&value_lines(paint, "+ 実際 ", actual, false));
        }
        if let Some(location) = &failure.location {
            text.push_str(&format!(
                "\n   {} {}:{}\n",
                paint.gray("at"),
                path_text(&location.file),
                location.line
            ));
            if let Some(lines) = sources.around(&location.file, location.line, location.line) {
                text.push_str(&code_lines(paint, &lines, |n| {
                    (n == location.line).then_some(Mark::Here)
                }));
            }
        }
        if let Some(trace) = failure.trace.as_ref().filter(|t| !t.is_empty()) {
            text.push_str(&format!("\n   {}\n", paint.gray("呼び出しの履歴")));
            for frame in trace {
                text.push_str(&format!(
                    "   {}\n",
                    paint.gray(&format!(
                        "{}:{} {}",
                        path_text(&frame.location.file),
                        frame.location.line,
                        frame.function
                    ))
                ));
            }
        }
    }
    if let Some(output) = &outcome.output {
        text.push_str(&format!("\n   {}\n", paint.gray("テストの標準出力")));
        for line in output.lines() {
            text.push_str(&format!("   {} {line}\n", paint.gray("│")));
        }
    }
    if let Some(seed) = outcome.seed {
        text.push_str(&property_text(paint, outcome, seed));
    }
    text
}

/// 失敗した PBT のテストの、最小反例と再現のコマンド。最小反例を持たない失敗では、seed と再現のコマンドだけ。
fn property_text(paint: Paint, outcome: &TestOutcome, seed: u64) -> String {
    let mut text = String::new();
    match outcome
        .property
        .as_ref()
        .filter(|p| !p.counterexample.is_empty())
    {
        Some(property) => {
            text.push_str(&format!(
                "\n   {}\n",
                paint.gray(&format!(
                    "最小反例({} 件目の試行、縮小 {} 回)",
                    property.runs, property.shrinks
                ))
            ));
            for drawn in &property.counterexample {
                let name = match (&drawn.label, &drawn.location) {
                    (Some(label), _) => label.clone(),
                    (None, Some(location)) => {
                        format!("{}:{}", path_text(&location.file), location.line)
                    }
                    (None, None) => "?".to_owned(),
                };
                text.push_str(&value_lines(
                    paint,
                    &format!("{name} = "),
                    &drawn.value,
                    false,
                ));
            }
        }
        None => {
            let runs = outcome
                .property
                .as_ref()
                .map(|p| format!("({} 件目の試行)", p.runs))
                .unwrap_or_default();
            text.push_str(&format!(
                "\n   {}\n",
                paint.gray(&format!("seed: {}{runs}", seed_text(seed)))
            ));
        }
    }
    text.push_str(&format!(
        "   {} ptest run {} --filter {} --seed {}\n",
        paint.gray("再現:"),
        shell_word(&path_argument(&path_text(&outcome.file))),
        shell_word(&outcome.id),
        seed_text(seed)
    ));
    text
}

/// コマンドの引数に書くパス。`-` で始まるパスは、オプションと読まれないよう `./` を付ける。
fn path_argument(path: &str) -> String {
    if path.starts_with('-') {
        format!("./{path}")
    } else {
        path.to_owned()
    }
}

/// POSIX のシェルにそのまま貼れる形。英数字と `/._-` 以外を含むときだけ単一引用符で囲む。
fn shell_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// 失敗の種別と説明の行。検証の関数の名前で始まる説明は、その名前を種別の代わりに示す。
fn failure_message(paint: Paint, failure: &FailureOutcome) -> String {
    if failure.kind == "assertion"
        && let Some((function, rest)) = failure.message.split_once(": ")
        && function.starts_with("assert_")
        && !function.contains(char::is_whitespace)
    {
        return format!("{}: {rest}", paint.yellow(function));
    }
    format!("{}: {}", paint.yellow(failure.kind), failure.message)
}

/// 複数行の値の、2行目からの字下げの幅の上限。長い名前の反例で、字下げが行の数だけ繰り返されて出力が
/// 膨らまないようにする。
const VALUE_INDENT_LIMIT: usize = 40;

/// 期待した値か実際の値の行。複数行の値は、2行目から字下げを揃える(`VALUE_INDENT_LIMIT` まで)。
fn value_lines(paint: Paint, head: &str, value: &str, expected: bool) -> String {
    let indent = " ".repeat(style::width(head).min(VALUE_INDENT_LIMIT));
    let mut text = String::new();
    for (index, line) in value.split('\n').enumerate() {
        let line = if index == 0 {
            format!("{head}{line}")
        } else {
            format!("{indent}{line}")
        };
        let line = if expected {
            paint.green(&line)
        } else {
            paint.red(&line)
        };
        text.push_str(&format!("   {line}\n"));
    }
    text
}

/// 値の違いの、行の差分の行の数の上限(先頭の2行と最後の行を含む)。
const DIFF_LINES: usize = 1000;

/// 値の違いの、行の差分。先頭に、どちらの印がどちらの値かを示す行を置く。違いを探すのを途中でやめたときは、
/// 最後にそれを示す行を置く。
fn diff_lines(paint: Paint, differences: &Differences<String>) -> String {
    let expected = &differences.expected_lines;
    let actual = &differences.actual_lines;
    let mut rows = vec![paint.green("- 期待"), paint.red("+ 実際")];
    let room = DIFF_LINES - rows.len() - usize::from(differences.stopped);
    let ops = line_diff::diff(expected, actual);
    for (index, op) in ops.iter().enumerate() {
        if index + 1 == room && ops.len() > room {
            rows.push(paint.gray("... (以降の行は省略)"));
            break;
        }
        rows.push(match *op {
            Op::Same(i) => format!("  {}", expected[i]),
            Op::Removed(i) => paint.green(&format!("- {}", expected[i])),
            Op::Added(i) => paint.red(&format!("+ {}", actual[i])),
        });
    }
    if differences.stopped {
        rows.push(paint.gray(&format!(
            "{} 件以上の違い。ここから後は比べていません",
            differences.entries.len()
        )));
    }
    rows.iter().map(|row| format!("   {row}\n")).collect()
}

/// コードの行の左に付ける印。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// 失敗した行(`➜`)。
    Here,
    /// mutant の元の行(`-`)。
    Original,
    /// mutant の置き換え後の行(`+`)。
    Replaced,
}

/// 行番号を付けたコードの行(末尾に改行を含む)。`mark` が印を付ける行を決める。
pub fn code_lines(
    paint: Paint,
    lines: &[(u32, String)],
    mark: impl Fn(u32) -> Option<Mark>,
) -> String {
    let digits = lines
        .iter()
        .map(|(n, _)| n.to_string().len())
        .max()
        .unwrap_or(1);
    let mut text = String::new();
    for (number, code) in lines {
        text.push_str(&code_line(paint, digits, *number, code, mark(*number)));
    }
    text
}

/// 行番号を付けたコードの1行(末尾に改行を含む)。
pub fn code_line(
    paint: Paint,
    digits: usize,
    number: u32,
    code: &str,
    mark: Option<Mark>,
) -> String {
    let bar = paint.gray("│");
    let code = if code.is_empty() {
        String::new()
    } else {
        format!(" {code}")
    };
    match mark {
        None => format!(
            "   {} {bar}{code}\n",
            paint.gray(&format!("   {number:>digits$}"))
        ),
        Some(Mark::Here) => format!(
            "   {} {bar}{code}\n",
            paint.red(&format!("➜  {number:>digits$}"))
        ),
        Some(Mark::Original) => format!(
            "   {} {bar}{}\n",
            paint.red(&format!("-  {number:>digits$}")),
            paint.green(&code)
        ),
        Some(Mark::Replaced) => format!(
            "   {} {bar}{}\n",
            paint.red(&format!("+  {number:>digits$}")),
            paint.red(&code)
        ),
    }
}

/// `--verbose` のときの、テスト1件の結果の行(末尾に改行を含む)。
pub fn test_status_text(paint: Paint, outcome: &TestOutcome) -> String {
    let mark = match outcome.status {
        Status::Passed => paint.green("✓"),
        Status::Failed | Status::FailsWhenRepeated => paint.red("✗"),
        Status::Skipped => paint.yellow("○"),
    };
    let label = match outcome.status {
        Status::Passed => "成功",
        Status::Failed => "失敗",
        Status::Skipped => "スキップ",
        Status::FailsWhenRepeated => "2回目に失敗",
    };
    match &outcome.skip_reason {
        Some(reason) => format!(
            " {mark} {label}  {} {}\n",
            outcome.id,
            paint.gray(&format!("({reason})"))
        ),
        None => format!(" {mark} {label}  {}\n", outcome.id),
    }
}

/// `--verbose` のときの、deprecation 1件の行(末尾に改行を含む)。
pub fn deprecation_text(paint: Paint, deprecation: &Deprecation) -> String {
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
    format!(
        " {} {}{}\n",
        paint.yellow("deprecation:"),
        deprecation.message,
        paint.gray(&format!("{place}{test}"))
    )
}

/// 集計を text 形式にする(前に空行、末尾に改行を含む)。
pub fn summary_text(paint: Paint, summary: &Summary) -> String {
    let duration = std::time::Duration::from_secs_f64(summary.duration_ms.max(0.0) / 1000.0);
    let mut text = format!(
        "\n {}  {}  {}  {}  {}   {}\n",
        paint.bold(&format!("{} 件", summary.total)),
        paint.green(&format!("{} 成功", summary.passed)),
        paint.red_bold(&format!("{} 失敗", summary.failed)),
        paint.yellow(&format!("{} スキップ", summary.skipped)),
        paint.gray(&format!("{} 未実行", summary.not_run)),
        paint.gray(&format!(
            "{}  ワーカー {}",
            style::duration_text(duration),
            summary.workers
        ))
    );
    if let Some(coverage) = summary.coverage {
        let line = match coverage.percent_tenths() {
            None => "カバレッジ: 対象の行なし".to_owned(),
            Some(tenths) => format!(
                "カバレッジ: {}.{}% ({}/{} 行)",
                tenths / 10,
                tenths % 10,
                coverage.lines_covered,
                coverage.lines_total
            ),
        };
        text.push_str(&format!(" {}\n", paint.bold(&line)));
    }
    text.push_str(&format!(
        " {}\n",
        paint.gray(&format!(
            "deprecation {}  失敗にしなかった warning と notice {}",
            summary.deprecations, summary.warnings
        ))
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn differences(expected: usize, actual: usize, stopped: bool) -> Differences<String> {
        Differences {
            entries: Vec::new(),
            stopped,
            expected_lines: (0..expected).map(|i| format!("e{i},")).collect(),
            actual_lines: (0..actual).map(|i| format!("a{i},")).collect(),
        }
    }

    #[test]
    fn diff_of_many_changed_lines_is_cut_at_1000_lines_including_the_heads_and_the_last_line() {
        for stopped in [false, true] {
            let text = diff_lines(Paint { color: false }, &differences(3000, 3000, stopped));

            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(lines.len(), DIFF_LINES, "{stopped}");
            assert_eq!(&lines[..3], ["   - 期待", "   + 実際", "   - e0,"]);
            if stopped {
                assert_eq!(
                    lines[lines.len() - 1],
                    "   0 件以上の違い。ここから後は比べていません"
                );
            }
        }
    }

    #[test]
    fn diff_that_fits_is_not_cut() {
        let text = diff_lines(Paint { color: false }, &differences(10, 0, false));

        assert_eq!(text.lines().count(), 12);
        assert!(!text.contains("省略"), "{text}");
    }
}
