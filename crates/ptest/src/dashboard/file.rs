//! ファイルの画面。

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt::Write;
use std::ops::RangeInclusive;

use ptest_core::instrument::Branch;
use ptest_core::xxh64::{hex, xxh64};
use ptest_runner::judged::JudgedMutant;

use super::highlight;
use super::model::{Entry, Judgement, Model, STATUSES, Source, count};
use super::page::{Page, ancestors, counted, encode, escape, missing, number, ratio, shell, split};
use super::server::Query;
use crate::output::side_text;
use crate::report::{Uncovered, branch_code, side_name, uncovered};

/// 行の状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Covered,
    Uncovered,
    /// 通過記録を置かない行。
    NotExecutable,
    /// 記録の後に変わった関数の行。
    Stale,
}

/// 関数1つか、関数の外のコード。
struct Row {
    name: String,
    lines: RangeInclusive<u32>,
    /// カバレッジを取った後に変わった。
    stale: bool,
    /// mutant の結果の新しさ。mutant が1件も無いか、プロジェクトに結果が1件も無ければ `None`。
    judgement: Option<Judgement>,
    uncovered_lines: u64,
    uncovered_sides: u64,
    mutants: u64,
}

/// ファイル1つの、画面に出す内容。
pub struct View<'m> {
    pub source: Source,
    found: Uncovered,
    states: Vec<State>,
    rows: Vec<Row>,
    /// 画面に出す mutant の、位置と結果。
    pub mutants: Vec<(usize, &'m JudgedMutant<'static>)>,
}

/// 内容の版。選んだものの問い合わせが、ページを作ったときと同じ内容を指すか確かめるのに使う。
pub fn version(source: &Source) -> String {
    hex(xxh64(&source.bytes))
}

impl<'m> View<'m> {
    pub fn new(model: &'m Model, entry: &'m Entry, source: Source) -> View<'m> {
        let shape = &source.outline.shape;
        let found = uncovered(
            &source.outline.lines,
            source.outline.branches.len(),
            shape,
            &entry.moved,
        );
        let mutants = model.shown(&entry.path, &source.mutations);
        let rows = rows(model, entry, &source, &found, &mutants);
        let count = source.bytes.split(|&b| b == b'\n').count()
            - usize::from(source.bytes.last().is_none_or(|&b| b == b'\n'));
        let mut states = vec![State::NotExecutable; count];
        let mut set = |line: u32, state| {
            if let Some(at) = states.get_mut(line as usize - 1) {
                *at = state;
            }
        };
        for &line in &source.outline.lines {
            set(line, State::Covered);
        }
        for &line in &found.lines {
            set(line, State::Uncovered);
        }
        for line in rows
            .iter()
            .filter(|row| row.stale)
            .flat_map(|row| row.lines.clone())
            .chain(found.hidden.iter().copied())
        {
            set(line, State::Stale);
        }
        View {
            source,
            found,
            states,
            rows,
            mutants,
        }
    }

    pub fn state(&self, line: u32) -> Option<State> {
        self.states.get((line as usize).checked_sub(1)?).copied()
    }

    /// 通っていない側のある分岐の、番号と、その側。行と桁の順。
    pub fn branches(&self) -> Vec<(u32, &Branch, Vec<usize>)> {
        let mut sides: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for &(number, side) in &self.found.sides {
            sides.entry(number).or_default().push(side);
        }
        let mut branches: Vec<_> = sides
            .into_iter()
            .map(|(number, sides)| {
                (
                    number,
                    &self.source.outline.branches[number as usize],
                    sides,
                )
            })
            .collect();
        branches.sort_by_key(|(_, branch, _)| (branch.line, branch.column));
        branches
    }
}

/// 分岐の種類と、通っていない側の文言。
pub fn branch_text(branch: &Branch, sides: &[usize]) -> (String, String) {
    let sides: Vec<&str> = sides
        .iter()
        .map(|&side| side_text(side_name(branch.kind, side)))
        .collect();
    (
        format!("{} branch not covered: ", branch.kind.name()),
        sides.join(", "),
    )
}

pub fn page(model: &Model, query: &Query) -> Page {
    let Some(entry) = query.get("path").and_then(|path| model.file(path)) else {
        return missing();
    };
    let Some(source) = model.source(entry) else {
        return missing();
    };
    let view = View::new(model, entry, source);
    let judged = model.judged_at.is_some();
    let body = format!(
        "{}<main class=\"file\" data-path=\"{}\" data-version=\"{}\"><div class=\"code\">{}</div>\n{}\n<aside class=\"side\">{}{}{}</aside></main>",
        header(entry, &view, judged),
        escape(&entry.path),
        version(&view.source),
        code(entry, &view),
        strip(&view),
        unselected(judged),
        outline(&view, judged),
        legend(judged)
    );
    Page::Found(shell(&entry.path, Some(model), &body))
}

/// 関数ごとの行と、関数の外に数えるものがあれば、その行。ソースに書いた順。
fn rows(
    model: &Model,
    entry: &Entry,
    source: &Source,
    found: &Uncovered,
    mutants: &[(usize, &JudgedMutant<'static>)],
) -> Vec<Row> {
    let shape = &source.outline.shape;
    let units = &source.mutations.functions;
    let mut with_mutants = vec![false; units.len()];
    for mutant in &source.mutations.mutants {
        with_mutants[mutant.unit] = true;
    }
    let judgements = model.judgements(&entry.path, &source.mutations);
    // 同じ行に同じ名前の宣言があっても、書いた順に対応を取る
    let mut by_place: HashMap<(u32, &str), VecDeque<usize>> = HashMap::new();
    for (index, unit) in units.iter().enumerate() {
        by_place
            .entry((unit.start_line, &unit.name))
            .or_default()
            .push_back(index);
    }
    let mut taken = vec![false; units.len()];
    let mut row = |name: &str, lines: RangeInclusive<u32>, unit: Option<usize>, stale| {
        if let Some(unit) = unit {
            taken[unit] = true;
        }
        Row {
            name: name.to_owned(),
            lines,
            stale,
            judgement: unit
                .filter(|&unit| with_mutants[unit] && model.judged_at.is_some())
                .map(|unit| judgements[unit]),
            uncovered_lines: 0,
            uncovered_sides: 0,
            mutants: mutants
                .iter()
                .filter(|(index, _)| Some(source.mutations.mutants[*index].unit) == unit)
                .count() as u64,
        }
    };
    let line_set: BTreeSet<u32> = found.lines.iter().copied().collect();
    let mut rows = Vec::new();
    for (index, function) in shape.functions.iter().enumerate() {
        // 同じ名前の2つ目からは、形の側の名前に `#2` が付いている
        let name = function.name.split('#').next().unwrap_or_default();
        let unit = by_place
            .get_mut(&(function.first, name))
            .and_then(VecDeque::pop_front);
        let mut row = row(
            &function.name,
            function.first..=function.last,
            unit,
            entry.moved.stale.contains(&index),
        );
        let statements: BTreeSet<u32> = function
            .statements
            .iter()
            .map(|line| function.first + line)
            .collect();
        row.uncovered_lines = statements.intersection(&line_set).count() as u64;
        let branches: BTreeSet<u32> = function.branches.iter().copied().collect();
        row.uncovered_sides = found
            .sides
            .iter()
            .filter(|(number, _)| branches.contains(number))
            .count() as u64;
        rows.push(row);
    }
    let named = rows.len();
    for (name, line) in &shape.anonymous {
        let unit = by_place
            .get_mut(&(*line, name.as_str()))
            .and_then(VecDeque::pop_front);
        let last = unit.map_or(*line, |unit| units[unit].end_line);
        rows.push(row(name, *line..=last, unit, entry.moved.stale_outside));
    }
    // 名前のある関数の外の行と分岐は、それを含む一番内側の無名の関数に数え、無ければ関数の外に数える
    let mut outside = Row {
        name: "outside functions".to_owned(),
        lines: 1..=1,
        stale: false,
        judgement: None,
        uncovered_lines: 0,
        uncovered_sides: 0,
        mutants: 0,
    };
    let anonymous = &mut rows[named..];
    let place = |line: u32| {
        anonymous
            .iter()
            .enumerate()
            .filter(|(_, row)| row.lines.contains(&line))
            .min_by_key(|(_, row)| row.lines.end() - row.lines.start())
            .map(|(index, _)| index)
    };
    let mut lines: Vec<(u32, Option<usize>)> = Vec::new();
    for line in shape.outside_statements.iter().collect::<BTreeSet<_>>() {
        if line_set.contains(line) {
            lines.push((*line, place(*line)));
        }
    }
    let outside_branches: BTreeSet<u32> = shape.outside_branches.iter().copied().collect();
    let sides: Vec<Option<usize>> = found
        .sides
        .iter()
        .filter(|(number, _)| outside_branches.contains(number))
        .map(|(number, _)| place(source.outline.branches[*number as usize].line))
        .collect();
    for (line, at) in lines {
        let row = at.map_or(&mut outside, |at| &mut anonymous[at]);
        if row.uncovered_lines == 0 && at.is_none() {
            row.lines = line..=line;
        }
        row.uncovered_lines += 1;
    }
    for at in sides {
        at.map_or(&mut outside, |at| &mut anonymous[at])
            .uncovered_sides += 1;
    }
    for (index, unit) in units.iter().enumerate() {
        if !taken[index] && with_mutants[index] {
            rows.push(Row {
                name: unit.name.clone(),
                lines: unit.start_line..=unit.end_line,
                stale: false,
                judgement: model.judged_at.map(|_| judgements[index]),
                uncovered_lines: 0,
                uncovered_sides: 0,
                mutants: mutants
                    .iter()
                    .filter(|(at, _)| source.mutations.mutants[*at].unit == index)
                    .count() as u64,
            });
        }
    }
    if outside.uncovered_lines + outside.uncovered_sides > 0 {
        rows.push(outside);
    }
    rows.sort_by_key(|row| *row.lines.start());
    rows
}

/// 名前空間とクラスを除いた名前。
fn short(name: &str) -> &str {
    if name.starts_with('{') {
        return name;
    }
    let name = name.rsplit("::").next().unwrap_or(name);
    name.rsplit('\\').next().unwrap_or(name)
}

fn header(entry: &Entry, view: &View<'_>, judged: bool) -> String {
    let (dir, name) = split(&entry.path);
    let mut out = format!(
        "<div class=\"fhead\"><h1>{}<b>{}</b></h1>",
        ancestors(dir),
        escape(name)
    );
    if entry.stale > 0 {
        let _ = write!(
            out,
            "<p class=\"stt\"><i class=\"g stl\"></i>No percentages: {} changed since {} recorded</p>",
            counted(entry.stale as u64, "function", "functions"),
            if entry.stale == 1 {
                "it was"
            } else {
                "they were"
            }
        );
    } else {
        out.push_str(&ratio("lines", entry.lines));
        out.push_str(&ratio("branches", entry.sides));
    }
    if judged {
        out.push_str("<div class=\"end\">");
        let counts = count(view.mutants.iter().copied());
        for (status, count) in STATUSES.iter().zip(counts).filter(|(_, count)| *count > 0) {
            let _ = write!(
                out,
                "<p class=\"if-on\">{status} <b>{}</b></p>",
                number(count)
            );
        }
        let _ = write!(
            out,
            "<p class=\"if-off\">{} hidden</p><a class=\"toggle\" role=\"switch\" aria-checked=\"true\" href=\"#\"><i class=\"sw\"></i>Mutants <b class=\"if-on\">on</b><b class=\"if-off\">off</b></a></div>",
            number(view.mutants.len() as u64)
        );
    }
    out + "</div>\n"
}

/// ソースの全ての行と、行に付ける注記。
fn code(entry: &Entry, view: &View<'_>) -> String {
    let coloured = highlight::lines(&view.source.bytes);
    let mut notes: BTreeMap<u32, String> = BTreeMap::new();
    for row in &view.rows {
        if let Some(text) = guidance(entry, row) {
            notes.entry(*row.lines.start()).or_default().push_str(&text);
        }
    }
    for (number, branch, sides) in view.branches() {
        notes.entry(branch.line).or_default().push_str(&branch_note(
            entry,
            &view.source,
            number,
            branch,
            &sides,
        ));
    }
    for (index, judged) in &view.mutants {
        let mutant = &view.source.mutations.mutants[*index];
        notes
            .entry(mutant.code_line)
            .or_default()
            .push_str(&mutant_note(judged));
    }
    let mut out = String::new();
    let mut raw = view.source.bytes.split(|&b| b == b'\n');
    for (index, &state) in view.states.iter().enumerate() {
        let number = index as u32 + 1;
        let bare = raw.next().unwrap_or_default();
        let (class, mark) = match state {
            State::Covered => ("cov", "✓"),
            State::Uncovered => ("unc", "×"),
            State::NotExecutable => ("none", ""),
            State::Stale => ("stale", ""),
        };
        let text = match coloured.get(index) {
            Some(text) if state != State::Stale => text.clone(),
            _ => highlight::plain(bare),
        };
        let _ = write!(
            out,
            "<div class=\"ln {class}\" id=\"L{number}\"><a href=\"#L{number}\">{number}</a><i>{mark}</i><code>{text}</code>"
        );
        if state == State::Uncovered && (index == 0 || view.states[index - 1] != state) {
            let run = view.states[index..]
                .iter()
                .take_while(|s| **s == state)
                .count();
            let _ = match run {
                1 => write!(out, "<b>uncovered line</b>"),
                _ => write!(out, "<b>{run} uncovered lines</b>"),
            };
        }
        out.push_str("</div>");
        if let Some(notes) = notes.get(&number) {
            out.push_str(notes);
        }
    }
    out
}

/// 関数の、出せないものの代わりの案内。
fn guidance(entry: &Entry, row: &Row) -> Option<String> {
    let hides = matches!(row.judgement, Some(Judgement::Stale | Judgement::Absent));
    let judge = hides || row.judgement == Some(Judgement::Partial);
    let name = escape(short(&row.name));
    let (class, what, hidden) = match (row.stale, row.judgement) {
        (true, _) => (
            "",
            format!("{name} changed since it was recorded."),
            if hides {
                "Its lines, branches and mutants are not shown."
            } else {
                "Its lines and branches are not shown."
            },
        ),
        (false, Some(Judgement::Stale)) => (
            " if-on",
            format!("{name} changed since its mutants were recorded."),
            "Its mutants are not shown.",
        ),
        (false, Some(Judgement::Absent)) => (
            " if-on",
            format!("The mutants of {name} have no recorded results."),
            "",
        ),
        (false, Some(Judgement::Partial)) => (
            " if-on",
            format!("The condition mutants of {name} have no recorded results."),
            "",
        ),
        (false, Some(Judgement::Fresh) | None) => return None,
    };
    let mut commands = Vec::new();
    if row.stale {
        commands.push("To refresh coverage, run <kbd>ptest run --affected</kbd>".to_owned());
    }
    if judge {
        commands.push(format!(
            "To {} mutants, run <kbd>ptest mutate {}</kbd>",
            match row.judgement {
                Some(Judgement::Partial) => "judge its condition",
                Some(Judgement::Absent) if !row.stale => "judge its",
                _ => "refresh",
            },
            escape(&shell_word(&entry.path))
        ));
    }
    Some(format!(
        "<div class=\"note st{class}\"><i class=\"g stl\"></i><p><b>{what}</b> {hidden}<br>{}</p></div>",
        commands.join(" ")
    ))
}

/// シェルのコマンドに書く引数。
fn shell_word(text: &str) -> String {
    let safe = |c: char| c.is_alphanumeric() || "/._-+@%=:,".contains(c);
    if text.chars().all(safe) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

fn branch_note(
    entry: &Entry,
    source: &Source,
    number: u32,
    branch: &Branch,
    sides: &[usize],
) -> String {
    let (what, names) = branch_text(branch, sides);
    let other = match sides {
        [side] => entry
            .moved
            .sides
            .get(&(number * 2 + 1 - *side as u32))
            .map(|came| came.count),
        _ => None,
    };
    let (focus, right) = match other {
        Some(count) => (
            "",
            format!(
                "<a href=\"#\">other side: {}</a>",
                counted(count as u64, "test", "tests")
            ),
        ),
        None => (" tabindex=\"0\"", "<span>never reached</span>".to_owned()),
    };
    format!(
        "<div class=\"note br\" data-select=\"branch={number}\"{focus}><i class=\"g {}\"></i><p>{}<b>{}</b></p><code>{}</code>{right}</div>",
        if sides.len() > 1 { "both" } else { "half" },
        escape(&what),
        escape(&names),
        escape(&branch_code(&source.bytes, branch))
    )
}

fn mutant_note(mutant: &JudgedMutant<'static>) -> String {
    let (focus, right) = if mutant.tests_total > 0 {
        (
            "",
            format!(
                "<a href=\"#\">{}</a>",
                counted(mutant.tests_total as u64, "test", "tests")
            ),
        )
    } else {
        (
            " tabindex=\"0\"",
            "<span>no covering tests</span>".to_owned(),
        )
    };
    format!(
        "<div class=\"note mu if-on\" data-select=\"mutant={}\"{focus}><i class=\"g mut\"></i><p><b>{}</b></p><code>{}<s>→</s>{}</code>{}{right}</div>",
        escape(&encode(&mutant.id)),
        escape(&mutant.status),
        escape(&mutant.original),
        escape(&mutant.replacement),
        if mutant.unexecuted {
            "<em>no usable test results</em>"
        } else {
            ""
        }
    )
}

/// ファイル全体に対する、続いた行の状態の位置。
fn strip(view: &View<'_>) -> String {
    let mut out = String::from(
        "<nav class=\"strip\" aria-label=\"Whole file: where uncovered lines are\"><u></u>",
    );
    let total = view.states.len() as f64;
    let mut first = 1;
    for run in view.states.chunk_by(|a, b| a == b) {
        let last = first + run.len() - 1;
        let shown = match run[0] {
            State::Covered => Some(("cov", "covered")),
            State::Uncovered => Some(("unc", "uncovered")),
            State::Stale => Some(("stale", "changed")),
            State::NotExecutable => None,
        };
        if let Some((class, word)) = shown {
            let place = if first == last {
                format!("Line {first}")
            } else {
                format!("Lines {first}–{last}")
            };
            let _ = write!(
                out,
                "<a class=\"{class}\" href=\"#L{first}\" title=\"{place} {word}\" style=\"top:{:.2}%;height:{:.2}%\"></a>",
                100.0 * (first - 1) as f64 / total,
                100.0 * run.len() as f64 / total
            );
        }
        first = last + 1;
    }
    out + "</nav>"
}

/// 何も選んでいないときの詳細。
fn unselected(judged: bool) -> String {
    let text = if judged {
        "<span class=\"if-on\">Select a line, branch or mutant to see its tests.</span><span class=\"if-off\">Select a line or branch to see its tests.</span>"
    } else {
        "Select a line or branch to see its tests."
    };
    format!(
        "<section class=\"detail\" aria-live=\"polite\"><p class=\"mute\">{text}</p></section>\n"
    )
}

fn outline(view: &View<'_>, judged: bool) -> String {
    let cell = |count: u64| {
        let shown = if count == 0 {
            String::new()
        } else {
            number(count)
        };
        format!("<td class=\"r\">{shown}</td>")
    };
    let mut rows = String::new();
    for row in &view.rows {
        let _ = write!(
            rows,
            "<tr><td><a href=\"#L{}\" title=\"{}\">{}</a></td>",
            row.lines.start(),
            escape(&row.name),
            escape(short(&row.name))
        );
        let fresh = match row.judgement {
            Some(Judgement::Stale | Judgement::Absent) => false,
            // 空の欄は、対応の要る mutant が無いという意味になる
            Some(Judgement::Partial) => row.mutants > 0,
            Some(Judgement::Fresh) | None => true,
        };
        if row.stale {
            let span = if judged && !(fresh && row.judgement.is_some()) {
                3
            } else {
                2
            };
            let _ = write!(
                rows,
                "<td colspan=\"{span}\" class=\"stt\"><i class=\"g stl\"></i>changed, not shown</td>"
            );
            if span == 2 && judged {
                rows.push_str(&cell(row.mutants).replacen("\"r\"", "\"r if-on\"", 1));
            }
        } else {
            rows.push_str(&cell(row.uncovered_lines));
            rows.push_str(&cell(row.uncovered_sides));
            if judged && fresh {
                rows.push_str(&cell(row.mutants).replacen("\"r\"", "\"r if-on\"", 1));
            } else if judged {
                rows.push_str("<td class=\"r mute if-on\" title=\"No current results\">–</td>");
            }
        }
        rows.push_str("</tr>");
    }
    format!(
        "<section><h2>Functions in this file</h2><table class=\"outline\"><thead><tr><th>Function</th><th class=\"r\">Uncovered<br>lines</th><th class=\"r\">Uncovered<br>sides</th>{}</tr></thead><tbody>{rows}</tbody></table></section>\n",
        if judged {
            "<th class=\"r if-on\">Mutants</th>"
        } else {
            ""
        }
    )
}

fn legend(judged: bool) -> String {
    format!(
        "<section class=\"legend\"><h2>Markers</h2><dl>\n\
         <dt><i class=\"k unc\">×</i></dt><dd>uncovered line</dd><dt><i class=\"k cov\">✓</i></dt><dd>covered line</dd>\n\
         <dt><i class=\"k\"></i></dt><dd>not executable</dd><dt><i class=\"g half\"></i></dt><dd>one side not covered</dd>\n\
         <dt><i class=\"g both\"></i></dt><dd>no side covered</dd>{}\n\
         <dt><i class=\"k stale\"></i></dt><dd>changed function</dd></dl></section>",
        if judged {
            "<dt class=\"if-on\"><i class=\"g mut\"></i></dt><dd class=\"if-on\">problem mutant</dd>"
        } else {
            ""
        }
    )
}
