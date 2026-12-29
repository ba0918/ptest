//! 結果を出力の形式に合わせて文字列にする。

mod jsonl;
mod mutation;
mod report;
pub(crate) use jsonl::{
    deprecation_line, diagnosed_line, error_line, file_line, file_lines, run_test_line, setup_line,
    summary_line, test_line,
};
pub(crate) use jsonl::{fuzz_line, fuzz_summary};
pub(crate) use mutation::*;
pub(crate) use report::{
    coverage_notice_line, coverage_notice_text, notice_message, report_lines, report_text,
    side_text,
};

use ptest_core::check::SelectedTest;
use ptest_core::problem::{Location, Notice, Problem, path_text};
use ptest_runner::property::seed_text;
use ptest_runner::protocol::Differences;
use ptest_runner::run::{self, Deprecation, FailureOutcome, Status, Summary, TestOutcome};

use crate::code::Sources;
use crate::line_diff::{self, Op};
use crate::style::{self, Paint};

pub fn network_text(network: &[serde_json::Value]) -> String {
    let mut counts = std::collections::HashMap::new();
    let mut order = vec![];
    let mut server_error = false;
    for row in network {
        let (Some(method), Some(path), Some(status @ 400..=599)) =
            (row[0].as_str(), row[1].as_str(), row[2].as_u64())
        else {
            continue;
        };
        server_error |= status >= 500;
        let key = (method, path, status);
        let count = counts.entry(key).or_insert_with(|| {
            order.push(key);
            0usize
        });
        *count += 1;
    }
    let mut text = String::new();
    for key @ (method, path, status) in order {
        text.push_str(&format!("   HTTP {method} {path} {status}"));
        let count = counts[&key];
        if count > 1 {
            text.push_str(&format!(" (x{count})"));
        }
        text.push('\n');
    }
    if server_error {
        text.push_str("   Check the application logs for server errors.\n");
    }
    text
}

/// 実行前のエラー1件を、text 形式にする(末尾に改行を含む)。
pub fn error_text(problem: &Problem) -> String {
    format!(
        "error[{}]: {}\n{}",
        problem.kind.as_str(),
        problem.message,
        locations_text(&problem.locations)
    )
}

/// 実行前の警告1件を、text 形式にする(末尾に改行を含む)。
pub fn warning_text(notice: &Notice) -> String {
    format!(
        "warning[{}]: {}\n{}",
        notice.kind,
        notice.message,
        locations_text(&notice.locations)
    )
}

/// 場所を1行に1つずつ並べたもの。
fn locations_text(locations: &[Location]) -> String {
    locations
        .iter()
        .map(|l| format!("  --> {}:{}\n", path_text(&l.file), l.line))
        .collect()
}

/// 対象のテスト1件を、`ptest list` の text 形式にする(末尾に改行を含む)。
pub fn test_text(test: &SelectedTest) -> String {
    let mut text = format!("{}  ({}:{})\n", test.id, path_text(&test.file), test.line);
    if test.name != test.id {
        text.push_str(&format!("    Display name: {}\n", test.name));
    }
    if !test.before_each.is_empty() {
        text.push_str(&format!(
            "    Before each: {}\n",
            test.before_each.join(", ")
        ));
    }
    if test.isolated {
        text.push_str("    #[Isolated]: run in a separate process\n");
    }
    if let Some(reason) = &test.skip_reason {
        text.push_str(&format!("    Skipped: {reason}\n"));
    }
    if let Some(function) = &test.cases_from {
        text.push_str(&format!(
            "    #[CasesFrom]: {function} (cases determined at runtime)\n"
        ));
    }
    text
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
            paint.gray(&test_count(file.tests))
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
        let other = if shown.is_empty() { "" } else { "other " };
        let files = if rest == 1 { "file" } else { "files" };
        let line = format!("All tests passed in {rest} {other}{files}");
        text.push_str(&format!(" {}\n", paint.gray(&line)));
    }
    text
}

fn test_count(count: usize) -> String {
    if count == 1 {
        "1 test".to_owned()
    } else {
        format!("{count} tests")
    }
}

/// 失敗の詳細の前に置く区切り(前後の空行を含む)。
pub fn failures_rule(paint: Paint) -> String {
    let head = "── Failure ";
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
        "failed in the child even without a mutant"
    } else {
        "failed in the child even without a mutant after one run in the parent"
    };
    let mut text = failed_heading(paint, outcome, Some("failed on repeat"));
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
            paint.gray(&format!("Display name: {}", outcome.name))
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
            text.push_str(&value_lines(paint, "- Expected ", expected, true));
        }
        if let Some(actual) = &failure.actual {
            text.push_str(&value_lines(paint, "+ Actual ", actual, false));
        }
        for cause in &failure.previous {
            text.push_str(&format!(
                "   {} {}\n",
                paint.yellow("caused by:"),
                cause.message
            ));
            if let Some(location) = &cause.location {
                text.push_str(&format!(
                    "     {}\n",
                    paint.gray(&format!(
                        "at {}:{}",
                        path_text(&location.file),
                        location.line
                    ))
                ));
            }
        }
        if failure.previous_stopped {
            text.push_str(&format!(
                "   {} ... (remaining previous exceptions omitted)\n",
                paint.yellow("caused by:")
            ));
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
            text.push_str(&format!("\n   {}\n", paint.gray("Stack trace")));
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
        text.push_str(&format!("\n   {}\n", paint.gray("Test stdout")));
        for line in output.lines() {
            text.push_str(&format!("   {} {line}\n", paint.gray("│")));
        }
    }
    if let Some(seed) = outcome.seed {
        text.push_str(&property_text(paint, outcome, Some(seed)));
    } else if outcome.property.is_some() {
        text.push_str(&property_text(paint, outcome, None));
    }
    text
}

/// 失敗した PBT のテストの、最小反例と再現のコマンド。最小反例を持たない失敗では、seed と再現のコマンドだけ。
fn property_text(paint: Paint, outcome: &TestOutcome, seed: Option<u64>) -> String {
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
                    "Minimal counterexample (trial {}, shrinks: {})",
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
            let Some(seed) = seed else { return text };
            let runs = outcome
                .property
                .as_ref()
                .map(|p| format!(" (trial {})", p.runs))
                .unwrap_or_default();
            text.push_str(&format!(
                "\n   {}\n",
                paint.gray(&format!("seed: {}{runs}", seed_text(seed)))
            ));
        }
    }
    let Some(seed) = seed else { return text };
    text.push_str(&format!(
        "   {} ptest run {} --filter {} --seed {}\n",
        paint.gray("Reproduce:"),
        shell_word(&path_argument(&path_text(&outcome.file))),
        shell_word(&outcome.id),
        seed_text(seed)
    ));
    text
}

pub fn fuzz_command(outcome: &TestOutcome) -> String {
    let path = match outcome.file.to_str() {
        Some(text) => shell_word(&path_argument(text)),
        None => {
            // 設定のディレクトリを解決した結果は UTF-8 とは限らない。表示用の \xHH と区別して
            // シェルで元のバイト列を渡す。テストファイルは .php で終わるので末尾の改行は失わない。
            let bytes = outcome.file.as_os_str().as_encoded_bytes();
            let prefix = if bytes.starts_with(b"-") { "./" } else { "" };
            let octal: String = bytes.iter().map(|b| format!("\\{b:03o}")).collect();
            format!("\"{prefix}$(printf '{octal}')\"")
        }
    };
    format!("ptest fuzz {path} --filter {}", shell_word(&outcome.id))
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
    let mut rows = vec![paint.green("- Expected"), paint.red("+ Actual")];
    let room = DIFF_LINES - rows.len() - usize::from(differences.stopped);
    let ops = line_diff::diff(expected, actual);
    for (index, op) in ops.iter().enumerate() {
        if index + 1 == room && ops.len() > room {
            rows.push(paint.gray("... (remaining lines omitted)"));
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
            "At least {} differences. Comparison stopped here.",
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
        Status::Skipped | Status::NotRun => paint.yellow("○"),
    };
    let label = match outcome.status {
        Status::Passed => "passed",
        Status::Failed => "failed",
        Status::Skipped => "skipped",
        Status::NotRun => "not run",
        Status::FailsWhenRepeated => "failed on repeat",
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

/// 行と分岐の割合(通った数と分母)を、`行 80.0% (4/5)  分岐 50.0% (2/4)` の形にする。分母が 0 なら「対象なし」。
pub fn ratios_text(lines: (u64, u64), branches: (u64, u64)) -> String {
    let ratio = |(covered, total): (u64, u64)| match run::percent_tenths(covered, total) {
        None => "no targets".to_owned(),
        Some(tenths) => format!("{}.{}% ({covered}/{total})", tenths / 10, tenths % 10),
    };
    format!("lines {}  branches {}", ratio(lines), ratio(branches))
}

/// 集計を text 形式にする(前に空行、末尾に改行を含む)。`sources` は、設定の `sources` のうち計装の対象のファイルが
/// あるもので、穴のあるファイルがあるときに、通っていない位置を見る `ptest coverage` のコマンドに並べる。
pub fn summary_text(paint: Paint, summary: &Summary, sources: &[std::path::PathBuf]) -> String {
    let duration = std::time::Duration::from_secs_f64(summary.duration_ms.max(0.0) / 1000.0);
    let mut text = format!(
        "\n {}  {}  {}  {}  {}   {}\n",
        paint.bold(&test_count(summary.total)),
        paint.green(&format!("{} passed", summary.passed)),
        paint.red_bold(&format!("{} failed", summary.failed)),
        paint.yellow(&format!("{} skipped", summary.skipped)),
        paint.gray(&format!("{} not run", summary.not_run)),
        paint.gray(&format!(
            "{}  workers {}",
            style::duration_text(duration),
            summary.workers
        ))
    );
    if let Some(coverage) = &summary.coverage {
        for file in &coverage.files {
            let line = format!(
                "{}  {}",
                path_text(&file.path),
                ratios_text(
                    (file.lines_covered, file.lines_total),
                    (file.branches_covered, file.branches_total)
                )
            );
            text.push_str(&format!(" {line}\n"));
        }
        if coverage.complete_files > 0 {
            text.push_str(&format!(
                " Fully covered files: {} (no uncovered lines or branches)\n",
                coverage.complete_files
            ));
        }
        let line = format!(
            "Coverage: {}",
            ratios_text(
                (coverage.lines_covered, coverage.lines_total),
                (coverage.branches_covered, coverage.branches_total)
            )
        );
        text.push_str(&format!(" {}\n", paint.bold(&line)));
        if !coverage.files.is_empty() {
            let mut command = String::from("ptest coverage");
            for source in sources {
                command.push(' ');
                command.push_str(&shell_word(&path_argument(&path_text(source))));
            }
            text.push_str(&format!(" Uncovered locations: {command}\n"));
        }
    }
    text.push_str(&format!(
        " {}\n",
        paint.gray(&format!(
            "deprecations: {}  non-fatal warnings and notices: {}",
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
            assert_eq!(&lines[..3], ["   - Expected", "   + Actual", "   - e0,"]);
            if stopped {
                assert_eq!(
                    lines[lines.len() - 1],
                    "   At least 0 differences. Comparison stopped here."
                );
            }
        }
    }

    #[test]
    fn diff_that_fits_is_not_cut() {
        let text = diff_lines(Paint { color: false }, &differences(10, 0, false));

        assert_eq!(text.lines().count(), 12);
        assert!(!text.contains("omitted"), "{text}");
    }
}
