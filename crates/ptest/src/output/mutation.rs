use super::jsonl::{LocationLine, location_line};
use super::{Mark, code_line, value_lines};
use crate::code::{Sources, shown_line};
use crate::style::{self, Paint};
use ptest_core::problem::{Notice, path_text};
use serde::Serialize;
use std::path::Path;

/// `ptest mutate` の集計。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MutateSummary {
    /// 対象の mutant の件数。
    pub mutants: usize,
    pub killed: usize,
    pub survived: usize,
    pub no_record: usize,
    pub accepted: usize,
    pub excluded_tests: usize,
    pub load_only: usize,
    pub no_tests: usize,
    /// 通過記録を取る実行で失敗したテストの件数。
    pub tests_failed: usize,
    /// 2回目に失敗するテストの件数。
    pub tests_fail_when_repeated: usize,
    /// 実行しなかったブラウザテストの件数。
    pub browser_tests_not_run: usize,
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
    serde_json::to_string(&line).expect("counts always serialize to JSON")
}

/// `ptest mutate` の集計の text の行(前に空行、末尾に改行を含む)。
pub fn mutate_summary_text(paint: Paint, summary: &MutateSummary) -> String {
    let duration = std::time::Duration::from_millis(summary.duration_ms);
    let browser = if summary.browser_tests_not_run > 0 {
        let line = format!(
            "browser tests not run: {} (ptest mutate does not run tests in browser.directory)",
            summary.browser_tests_not_run
        );
        format!(" {}\n", paint.gray(&line))
    } else {
        String::new()
    };
    let no_record = if summary.no_record > 0 {
        let line = "no_record: the tests passed, but another process returned no data within record_wait, so ptest cannot tell whether the mutant was found. Work after the response may have been cut off by the time limit of the mutant. Raising record_wait in ptest.toml may let ptest judge it.";
        format!(" {}\n", paint.yellow(line))
    } else {
        String::new()
    };
    format!(
        "\n {}  {}  {}  {}  {}  {}\n {}\n{no_record}{browser}",
        paint.bold(&format!("mutants: {}", summary.mutants)),
        paint.green(&format!("{} killed", summary.killed)),
        paint.red_bold(&format!("{} survived", summary.survived)),
        paint.yellow(&format!("{} no_record", summary.no_record)),
        paint.gray(&format!(
            "{} accepted  {} excluded_tests  {} load_only",
            summary.accepted, summary.excluded_tests, summary.load_only
        )),
        paint.yellow(&format!("{} no_tests", summary.no_tests)),
        paint.gray(&format!(
            "failed tests: {}  failed on repeat: {}   {}  workers {}",
            summary.tests_failed,
            summary.tests_fail_when_repeated,
            style::duration_text(duration),
            summary.workers
        ))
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
    /// text 形式で前後のコードを添えるための、ソースの中の場所。JSONL には出さない。
    #[serde(skip)]
    pub place: MutantPlace,
}

/// mutant の、ソースの中の場所(バイトの位置)と演算子。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutantPlace {
    /// 元の演算子の範囲。
    pub operator: (u32, u32),
    /// 元の演算子(ソースに書かれたとおり)。
    pub original: String,
    /// 置き換え後の演算子。
    pub replacement: String,
    /// 置き換え後に括弧で包む被演算子の範囲。
    pub wrapped: Vec<(u32, u32)>,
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
    serde_json::to_string(&line).expect("strings and numbers always serialize to JSON")
}

/// mutant 1件の text の行(末尾に空行を含む)。`with_code` なら、mutant のある行の前後のコードを `source`
/// (mutant のあるファイル)から読んで添え、元の行と置き換え後の行を並べる。読めなければ、元のコードと置き換え後の
/// コードだけを出す。
pub fn mutant_text(
    paint: Paint,
    sources: &mut Sources,
    mutant: &MutantLine,
    source: &Path,
    with_code: bool,
) -> String {
    let (mark, status) = match mutant.status {
        "killed" => (paint.green("✓"), paint.green(mutant.status)),
        "accepted" => (paint.gray("✓"), paint.gray(mutant.status)),
        "survived" => (paint.red_bold("✗"), paint.red_bold(mutant.status)),
        _ => (paint.yellow_bold("✗"), paint.yellow_bold(mutant.status)),
    };
    let mut text = format!(
        " {mark} {status}  {}  {}\n",
        paint.bold(&format!("{}:{}", mutant.file, mutant.line)),
        paint.gray(&mutant.function)
    );
    let code = if with_code {
        mutant_code(paint, sources, source, mutant)
    } else {
        None
    };
    match code {
        Some(code) => text.push_str(&code),
        None => {
            text.push_str(&value_lines(paint, "- ", &mutant.original, true));
            text.push_str(&value_lines(paint, "+ ", &mutant.replacement, false));
        }
    }
    let mut notes = vec![if mutant.tests_total == 0 {
        "no covering tests".to_owned()
    } else {
        format!(
            "tests ({}): {}",
            mutant.tests_total,
            listed(&mutant.tests, mutant.tests_total)
        )
    }];
    if mutant.also_in_load {
        notes.push("also executed during loading".to_owned());
    }
    if mutant.unexecuted {
        notes.push("no usable test results".to_owned());
    }
    if let (Some(tests), Some(total)) =
        (&mutant.tests_not_reaching, mutant.tests_not_reaching_total)
    {
        notes.push(format!(
            "tests that did not execute the operator in the child ({total}): {}",
            listed(tests, total)
        ));
    }
    if let (Some(by), Some(kind)) = (&mutant.killed_by, mutant.killed_kind) {
        notes.push(format!("killed: {by} ({kind})"));
    }
    notes.push(format!("ID {}", mutant.id));
    for note in notes {
        text.push_str(&format!("   {}\n", paint.gray(&note)));
    }
    text.push('\n');
    text
}

/// テストの ID の並び。`total` が並びより多ければ、残りの数を足す。
fn listed(tests: &[String], total: usize) -> String {
    let mut text = tests.join(", ");
    if total > tests.len() {
        text.push_str(&format!(" and {} more", total - tests.len()));
    }
    text
}

/// mutant のある行の前後のコードと、元の行と置き換え後の行。元の行は、演算子(と、置き換えで括弧を足す
/// 被演算子)のある行である。ファイルを読めないか、その場所に元の演算子が無ければ(実行の間にファイルが
/// 変わったなど)`None`。
fn mutant_code(
    paint: Paint,
    sources: &mut Sources,
    source: &Path,
    mutant: &MutantLine,
) -> Option<String> {
    let place = &mutant.place;
    let file = sources.file(source)?;
    let bytes = file.bytes();
    let at = |(from, to): (u32, u32)| (from as usize, to as usize);
    let (from, to) = at(place.operator);
    // 元の演算子(条件)は、UTF-8 として正しくないバイトを置き換えた、解析したテキストから取ったもの
    if ptest_core::instrument::parsable(bytes.get(from..to)?) != place.original {
        return None;
    }
    // 書き換え(範囲と、そこに置くテキスト)を、位置の順に並べる
    let mut edits = vec![(from, to, place.replacement.as_str())];
    for &span in &place.wrapped {
        let (start, end) = at(span);
        edits.push((start, start, "("));
        edits.push((end, end, ")"));
    }
    edits.sort_by_key(|&(start, end, _)| (start, end));
    let begin = edits.first()?.0;
    let finish = edits.iter().map(|&(_, end, _)| end).max()?;
    let (first, lines) = file.line_range(begin, finish)?;
    let (line_start, line_end) = (lines.start, lines.end);
    let original = &bytes[line_start..line_end];
    let mut replaced = Vec::with_capacity(original.len());
    let mut copied = line_start;
    for (start, end, text) in edits {
        replaced.extend_from_slice(&bytes[copied..start]);
        // `return$a && $b` の `$a` を `true` にすると、前後の語とつながって別のコード(`returntrue`)になる
        if replaced.last().copied().is_some_and(is_name_byte)
            && text.bytes().next().is_some_and(is_name_byte)
        {
            replaced.push(b' ');
        }
        replaced.extend_from_slice(text.as_bytes());
        if text.bytes().last().is_some_and(is_name_byte)
            && bytes.get(end).copied().is_some_and(is_name_byte)
        {
            replaced.push(b' ');
        }
        copied = end;
    }
    replaced.extend_from_slice(&bytes[copied..line_end]);
    let lines =
        |code: &[u8]| -> Vec<String> { code.split(|&b| b == b'\n').map(shown_line).collect() };
    let (original, replaced) = (lines(original), lines(&replaced));
    let last = first + u32::try_from(original.len()).ok()? - 1;
    let around = sources.around(source, first, last)?;
    let digits = around
        .iter()
        .map(|(n, _)| n.to_string().len())
        .max()
        .unwrap_or(1);
    let mut text = String::new();
    for (number, code) in &around {
        if (first..=last).contains(number) {
            if *number == first {
                for (n, line) in (first..).zip(&original) {
                    text.push_str(&code_line(paint, digits, n, line, Some(Mark::Original)));
                }
                for (n, line) in (first..).zip(&replaced) {
                    text.push_str(&code_line(paint, digits, n, line, Some(Mark::Replaced)));
                }
            }
        } else {
            text.push_str(&code_line(paint, digits, *number, code, None));
        }
    }
    Some(text)
}

/// PHP の名前に使われるバイトか。
fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// 確認済みの記録1件の text の行(末尾に改行を含む)。
pub fn record_text(paint: Paint, id: &str, reason: &str, state: &str) -> String {
    format!(
        " {}  {id}\n   {}\n",
        paint.yellow(&format!("○ Accepted mutant record: {state}")),
        paint.gray(&format!("Reason: {reason}"))
    )
}

/// `ptest mutate` の通知1件の text の行(末尾に改行を含む)。
pub fn notice_text(paint: Paint, notice: &Notice) -> String {
    let mut text = format!(" {} {}\n", paint.yellow("!"), notice.message);
    for location in &notice.locations {
        text.push_str(&format!(
            "   {}\n",
            paint.gray(&format!("{}:{}", path_text(&location.file), location.line))
        ));
    }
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
    serde_json::to_string(&line).expect("strings always serialize to JSON")
}

#[derive(Serialize)]
struct NoticeLine<'a> {
    #[serde(rename = "type")]
    line_type: &'static str,
    kind: &'static str,
    message: &'a str,
    locations: Vec<LocationLine>,
}

/// 通知1件の JSONL の行(改行なし)。
pub fn notice_line(notice: &Notice) -> String {
    let line = NoticeLine {
        line_type: "notice",
        kind: notice.kind,
        message: &notice.message,
        locations: notice.locations.iter().map(location_line).collect(),
    };
    serde_json::to_string(&line).expect("strings and numbers always serialize to JSON")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_mutant_whose_operator_was_edited_away_shows_the_original_and_the_replacement() {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let path = dir.path().join("a.php");
        // mutant を作った後に、`$a + 1` が `$a * 1` に書き換えられたファイル
        std::fs::write(&path, "<?php\nfunction f($a) {\n    return $a * 1;\n}\n").expect("書ける");
        let mutant = MutantLine {
            id: "m".to_owned(),
            status: "survived",
            file: "src/a.php".to_owned(),
            line: 3,
            function: "f".to_owned(),
            original: "$a + 1".to_owned(),
            replacement: "$a - 1".to_owned(),
            tests: vec![],
            tests_total: 0,
            also_in_load: false,
            unexecuted: false,
            tests_not_reaching: None,
            tests_not_reaching_total: None,
            killed_by: None,
            killed_kind: None,
            place: MutantPlace {
                operator: (37, 38),
                original: "+".to_owned(),
                replacement: "-".to_owned(),
                wrapped: vec![],
            },
        };
        let mut sources = Sources::default();
        let text = mutant_text(Paint { color: false }, &mut sources, &mutant, &path, true);
        assert!(
            text.contains("- $a + 1\n") && text.contains("+ $a - 1\n"),
            "{text}"
        );
        assert!(!text.contains('│'), "{text}");
    }

    /// `source` を `a.php` に書いて、そのソースから作った条件の mutant それぞれの text の行。
    fn condition_texts(source: &[u8]) -> Vec<String> {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let path = dir.path().join("a.php");
        std::fs::write(&path, source).expect("書ける");
        let mutations = ptest_core::mutation::mutations(
            source,
            ptest_core::php_version::SyntaxVersion::Php85,
            "src/a.php",
            true,
        )
        .expect("解析できる");
        let mut sources = Sources::default();
        mutations
            .mutants
            .iter()
            .filter(|m| m.kind == ptest_core::mutation::MutantKind::Condition)
            .map(|m| {
                let mutant = MutantLine {
                    id: m.id.clone(),
                    status: "survived",
                    file: "src/a.php".to_owned(),
                    line: m.line,
                    function: m.function.clone(),
                    original: m.original.clone(),
                    replacement: m.replacement.clone(),
                    tests: vec![],
                    tests_total: 0,
                    also_in_load: false,
                    unexecuted: false,
                    tests_not_reaching: None,
                    tests_not_reaching_total: None,
                    killed_by: None,
                    killed_kind: None,
                    place: MutantPlace {
                        operator: m.place.operator,
                        original: m.operator.clone(),
                        replacement: m.replacement_operator.clone(),
                        wrapped: m.place.wrapped.clone(),
                    },
                };
                mutant_text(Paint { color: false }, &mut sources, &mutant, &path, true)
            })
            .collect()
    }

    #[test]
    fn a_condition_replaced_next_to_a_name_is_shown_apart_from_it() {
        let texts = condition_texts(b"<?php\nfunction f($a, $b) {\n    return$a&&$b and$b;\n}\n");
        assert_eq!(texts.len(), 6, "{texts:?}");
        assert!(
            texts[0]
                .lines()
                .any(|line| line.ends_with("    return true&&$b and$b;")),
            "{}",
            texts[0]
        );
        assert!(
            texts[5]
                .lines()
                .any(|line| line.ends_with("    return$a&&$b and false;")),
            "{}",
            texts[5]
        );
    }

    #[test]
    fn a_condition_holding_bytes_that_are_not_utf8_is_shown_with_its_lines() {
        let texts =
            condition_texts(b"<?php\nfunction f($a, $b) {\n    return $a === \"\xff\" && $b;\n}\n");
        assert_eq!(texts.len(), 4, "{texts:?}");
        assert!(
            texts[0]
                .lines()
                .any(|line| line.ends_with("    return true && $b;")),
            "{}",
            texts[0]
        );
    }
}
