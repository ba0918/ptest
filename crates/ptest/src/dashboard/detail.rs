//! ファイルの画面で選んだものの詳細。テストの ID は、ここでだけ出す。

use ptest_runner::judged::JudgedMutant;

use super::file::{State, View, branch_text};
use super::highlight;
use super::model::{Entry, Model};
use super::page::{Page, escape, number};
use super::server::Query;
use crate::report::{LISTED_TESTS, Passed, Wanted, branch_code};

/// 行を通ったテストを出す件数。
const LINE_TESTS: usize = 100;

pub fn fragment(model: &Model, query: &Query) -> Page {
    let changed = || {
        Page::Missing(
            "<p>This file or its results changed. Reload the page to see them.</p>".to_owned(),
        )
    };
    let Some(entry) = query.get("path").and_then(|path| model.file(path)) else {
        return changed();
    };
    let Some(source) = model.source(entry) else {
        return changed();
    };
    let view = View::new(model, entry, source);
    if query
        .get("version")
        .is_some_and(|v| v != view.version(entry))
    {
        return changed();
    }
    let shown = if let Some(line) = query.number("line") {
        line_detail(model, entry, &view, line)
    } else if let Some(number) = query.number("branch") {
        branch_detail(model, entry, &view, number)
    } else if let Some(id) = query.get("mutant") {
        mutant_detail(&view, id)
    } else {
        None
    };
    shown.map_or_else(changed, Page::Found)
}

fn line_detail(model: &Model, entry: &Entry, view: &View<'_>, line: u32) -> Option<String> {
    let state = view.state(line)?;
    let (word, tests) = match state {
        State::Covered => {
            let wanted = Wanted {
                side_tests: 0,
                line: Some((line, LINE_TESTS)),
            };
            let came = model.tests_of(entry, &view.source, wanted).line_tests;
            ("covered", passed("Tests that covered this line", &came))
        }
        State::Uncovered => ("uncovered", String::new()),
        State::NotExecutable => ("not executable", String::new()),
        State::Stale => ("changed since it was recorded", String::new()),
    };
    let index = line as usize - 1;
    let code = if state == State::Stale {
        let bare = view.source.bytes.split(|&b| b == b'\n').nth(index)?;
        highlight::plain(bare)
    } else {
        highlight::lines(&view.source.bytes).swap_remove(index)
    };
    Some(format!(
        "<h2>Line {line}, {word}</h2>{}{tests}",
        block(code.trim())
    ))
}

fn branch_detail(model: &Model, entry: &Entry, view: &View<'_>, number: u32) -> Option<String> {
    let (_, branch, sides) = view
        .branches()
        .into_iter()
        .find(|(candidate, _, _)| *candidate == number)?;
    let (what, names) = branch_text(branch, &sides);
    let tests = match sides[..] {
        [side] => {
            let wanted = Wanted {
                side_tests: LISTED_TESTS,
                line: None,
            };
            let moved = model.tests_of(entry, &view.source, wanted);
            moved
                .sides
                .get(&(number * 2 + 1 - side as u32))
                .map(|came| passed("Tests covering the other branch", came))
        }
        _ => None,
    };
    Some(format!(
        "<h2>Line {}, {}{}</h2>{}{}",
        branch.line,
        escape(&what),
        escape(&names),
        block(&escape(&branch_code(&view.source.bytes, branch))),
        tests.unwrap_or_default()
    ))
}

fn mutant_detail(view: &View<'_>, id: &str) -> Option<String> {
    let (index, judged) = view.mutants.iter().find(|(_, judged)| judged.id == id)?;
    let JudgedMutant {
        status,
        original,
        replacement,
        tests,
        tests_total,
        also_in_load,
        unexecuted,
        tests_not_reaching,
        tests_not_reaching_total,
        ..
    } = judged;
    let mut out = format!(
        "<h2>Line {}, {} mutant</h2><pre class=\"diff\"><del>{}</del>\n<ins>{}</ins></pre>",
        view.source.mutations.mutants[*index].code_line,
        escape(status),
        signed('-', original),
        signed('+', replacement)
    );
    if *unexecuted {
        out.push_str("<p>No usable test results.</p>");
    }
    if *also_in_load {
        out.push_str("<p>Also executed during loading.</p>");
    }
    if *tests_total > 0 {
        out.push_str(&listed("Tests that reached it", *tests_total, tests));
    }
    if *tests_not_reaching_total > 0 {
        out.push_str(&listed(
            "Tests that did not reach it when judged",
            *tests_not_reaching_total,
            tests_not_reaching,
        ));
    }
    Some(out)
}

/// 差分の片側。複数の行のコードは、行ごとに印を付ける。
fn signed(sign: char, code: &str) -> String {
    let lines: Vec<String> = code
        .lines()
        .map(|line| format!("{sign} {}", escape(line)))
        .collect();
    lines.join("\n")
}

fn block(code: &str) -> String {
    if code.is_empty() {
        String::new()
    } else {
        format!("<pre>{code}</pre>")
    }
}

fn passed(title: &str, came: &Passed) -> String {
    let ids: Vec<String> = came.first.iter().cloned().collect();
    listed(title, came.count, &ids)
}

fn listed(title: &str, total: usize, ids: &[String]) -> String {
    let count = number(total as u64);
    let count = if ids.len() < total {
        format!("{count}, first {} shown", ids.len())
    } else {
        count
    };
    let items: String = ids
        .iter()
        .map(|id| {
            // 組のキーの中の `\` では分けない
            let name = &id[..id.find('[').unwrap_or(id.len())];
            let cut = name.rfind('\\').map_or(0, |at| at + 1);
            format!(
                "<li><span>{}</span>{}</li>",
                escape(&id[..cut]),
                escape(&id[cut..])
            )
        })
        .collect();
    format!("<h3>{title} ({count})</h3><ul class=\"tests\">{items}</ul>")
}
