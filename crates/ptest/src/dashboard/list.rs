//! 一覧の画面。

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fmt::Write;

use super::model::{Entry, Model, MutantCounts, STATUSES};
use super::page::{
    Page, ancestors, counted, encode, escape, file_url, list_url, missing, number, percent, ratio,
    segment, shell, split,
};
use super::server::Query;

/// 直下の表と、絞った結果の、1ページの件数。
const PAGE: usize = 200;

/// 通っていない行の多いファイルの件数。
const WORST: usize = 50;

/// いつも件数を出す状態の数([`STATUSES`] の先頭から)。残りは、1件でもあるときだけ出す。
const ALWAYS: usize = 2;

/// いくつかのファイルを合わせたもの。
#[derive(Default)]
struct Total {
    files: u64,
    /// 記録の後に変わった関数のあるファイルの数。行と分岐の数には入れない。
    stale: u64,
    lines: (u64, u64),
    sides: (u64, u64),
    mutants: MutantCounts,
}

impl Total {
    fn add(&mut self, entry: &Entry) {
        self.files += 1;
        for (sum, count) in self.mutants.iter_mut().zip(entry.mutants) {
            *sum += count;
        }
        if entry.counts.stale > 0 {
            self.stale += 1;
            return;
        }
        for (sum, pair) in [
            (&mut self.lines, entry.counts.lines),
            (&mut self.sides, entry.counts.sides),
        ] {
            sum.0 += pair.0;
            sum.1 += pair.1;
        }
    }
}

/// 開いている一覧の、URL で決まるもの。
struct View<'a> {
    dir: &'a str,
    filter: &'a str,
    page: usize,
    matches_page: usize,
}

impl View<'_> {
    fn url(&self) -> String {
        let mut url = list_url(self.dir);
        if !self.filter.is_empty() {
            let _ = write!(url, "&filter={}", encode(self.filter));
        }
        for (name, page) in [("page", self.page), ("matches", self.matches_page)] {
            if page > 1 {
                let _ = write!(url, "&{name}={page}");
            }
        }
        url
    }

    /// パス `path` の、開いているディレクトリからの部分。
    fn relative<'p>(&self, path: &'p str) -> &'p str {
        if self.dir.is_empty() {
            path
        } else {
            &path[self.dir.len() + 1..]
        }
    }

    /// 開いているディレクトリの呼び方。
    fn place(&self) -> String {
        if self.dir.is_empty() {
            "the project root".to_owned()
        } else {
            format!("{}/", self.dir)
        }
    }
}

pub fn page(model: &Model, query: &Query) -> Page {
    let all = model.under("");
    let dir = match query.get("dir") {
        Some(dir) => dir.strip_suffix('/').unwrap_or(dir),
        None => only_directory(&all),
    };
    let entries = if dir.is_empty() {
        all.clone()
    } else {
        model.under(dir)
    };
    if entries.is_empty() && !dir.is_empty() {
        return missing();
    }
    let view = View {
        dir,
        filter: query.get("filter").unwrap_or(""),
        page: query.number("page").unwrap_or(1).max(1),
        matches_page: query.number("matches").unwrap_or(1).max(1),
    };
    let mut total = Total::default();
    for entry in &entries {
        total.add(entry);
    }
    let judged = model.judged_at.is_some();
    let statuses: Vec<usize> = (0..STATUSES.len())
        .filter(|&at| judged && (at < ALWAYS || total.mutants[at] > 0))
        .collect();
    let body = format!(
        "{}<main class=\"panes\">{}{}</main>",
        header(&view, &total, &statuses),
        children(&view, &entries, judged),
        ranking(&view, &entries, &statuses)
    );
    let title = if dir.is_empty() {
        "Files".to_owned()
    } else {
        format!("{dir}/")
    };
    Page::Found(shell(&title, Some(model), &body))
}

/// 全てのファイルが1つのディレクトリの下にだけあるなら、その名前。無ければ空(プロジェクトのルート)。
fn only_directory<'m>(files: &[&'m Entry]) -> &'m str {
    let mut tops = files.iter().map(|f| segment(&f.path));
    let Some(first) = tops.next() else { return "" };
    let is_dir = files[0].path.len() > first.len();
    if is_dir && tops.all(|top| top == first) {
        first
    } else {
        ""
    }
}

fn header(view: &View<'_>, total: &Total, statuses: &[usize]) -> String {
    let (parent, name) = split(view.dir);
    let path = if view.dir.is_empty() {
        "<b>Project root</b>".to_owned()
    } else {
        format!("{}<b>{}/</b>", ancestors(parent), escape(name))
    };
    let mut out = format!(
        "<div class=\"fhead\"><h1>{path}</h1><p><b>{}</b> {}</p>\n{}{}",
        number(total.files),
        if total.files == 1 { "file" } else { "files" },
        ratio("lines", total.lines),
        ratio("branches", total.sides)
    );
    if total.stale > 0 {
        let _ = write!(
            out,
            "<p class=\"stt\"><i class=\"g stl\"></i>{} not in the percentages</p>",
            counted(total.stale, "changed file", "changed files")
        );
    }
    for &at in statuses {
        let _ = write!(
            out,
            "<p>{} <b>{}</b></p>",
            STATUSES[at],
            number(total.mutants[at])
        );
    }
    out.push_str("</div>\n");
    out
}

/// 直下のもの1つ。
enum Child<'m> {
    Dir(&'m str, Total),
    File(&'m Entry),
}

/// 開いているディレクトリの直下の、サブディレクトリとファイルの表。
fn children(view: &View<'_>, entries: &[&Entry], judged: bool) -> String {
    let mut dirs: BTreeMap<&str, Total> = BTreeMap::new();
    let mut files = Vec::new();
    for &entry in entries {
        let relative = view.relative(&entry.path);
        let first = segment(relative);
        if first.len() == relative.len() {
            files.push(entry);
        } else {
            dirs.entry(first).or_default().add(entry);
        }
    }
    let mut bits = Vec::new();
    if !dirs.is_empty() {
        bits.push(counted(dirs.len() as u64, "directory", "directories"));
    }
    if !files.is_empty() || dirs.is_empty() {
        bits.push(counted(files.len() as u64, "file", "files"));
    }
    let with_dirs = !dirs.is_empty();
    let all: Vec<Child<'_>> = dirs
        .into_iter()
        .map(|(name, total)| Child::Dir(name, total))
        .chain(files.into_iter().map(Child::File))
        .collect();
    let (shown, pager) = paged(&all, view.page, |page| View { page, ..*view });
    let mut rows = String::new();
    for child in shown {
        let (class, link, label, note, count, stale, lines, sides, mutants) = match child {
            Child::Dir(name, total) => (
                " class=d",
                list_url(&if view.dir.is_empty() {
                    (*name).to_owned()
                } else {
                    format!("{}/{name}", view.dir)
                }),
                format!("{}/", escape(name)),
                if total.stale > 0 {
                    format!(
                        "<span class=\"chg\" title=\"Changed files are not in the percentages\"><i class=\"g stl\"></i>{} changed</span>",
                        number(total.stale)
                    )
                } else {
                    String::new()
                },
                number(total.files),
                false,
                total.lines,
                total.sides,
                total.mutants,
            ),
            Child::File(entry) => (
                "",
                file_url(&entry.path),
                escape(split(&entry.path).1),
                String::new(),
                String::new(),
                entry.counts.stale > 0,
                entry.counts.lines,
                entry.counts.sides,
                entry.mutants,
            ),
        };
        let _ = write!(
            rows,
            "<tr{class}><td class=\"nm\">{note}<a href=\"{}\">{label}</a></td>",
            escape(&link)
        );
        if with_dirs {
            let _ = write!(rows, "<td class=\"r mute\">{count}</td>");
        }
        if stale {
            rows.push_str("<td colspan=\"3\" class=\"stt\"><i class=\"g stl\"></i>changed</td>");
        } else {
            let _ = write!(
                rows,
                "{}<td class=\"r\">{}</td>",
                bar(lines),
                percent(sides)
            );
        }
        if judged {
            let _ = write!(
                rows,
                "<td class=\"r m\">{}</td>",
                blank_zero(mutants.iter().sum())
            );
        }
        rows.push_str("</tr>");
    }
    let name = split(view.dir).1;
    format!(
        "<section class=\"pane kids\"><div class=\"ph\"><h2>In {}</h2><p>{}</p></div>\n\
         <table><thead><tr><th class=\"sorted\">Name <span aria-hidden=\"true\">▴</span></th>{}<th colspan=\"2\" class=\"pl\">Lines covered</th><th class=\"r\">Branches</th>{}</tr></thead>\n\
         <tbody>{rows}</tbody></table>{pager}</section>\n",
        if name.is_empty() {
            "the project root".to_owned()
        } else {
            format!("{}/", escape(name))
        },
        bits.join(", "),
        if with_dirs {
            "<th class=\"r\">Files</th>"
        } else {
            ""
        },
        if judged {
            "<th class=\"r\"><i class=\"g mut\"></i>Mutants</th>"
        } else {
            ""
        }
    )
}

/// 通っていない行の多いファイルの表。絞っているときは、パスの順の、絞った結果の表。
fn ranking(view: &View<'_>, entries: &[&Entry], statuses: &[usize]) -> String {
    let place = escape(&view.place());
    let filtering = !view.filter.is_empty();
    let wanted = folded(view.filter);
    let mut found: Vec<&Entry> = entries
        .iter()
        .copied()
        .filter(|entry| {
            if filtering {
                folded(&entry.path)
                    .windows(wanted.len())
                    .any(|w| same(w, &wanted))
            } else {
                entry.counts.stale == 0 && uncovered(entry.counts.lines) > 0
            }
        })
        .collect();
    let (heading, controls, shown, pager);
    if filtering {
        heading = format!(
            "<h2>Files matching “{}”</h2><p>{} under {place}</p>",
            escape(view.filter),
            counted(found.len() as u64, "file", "files")
        );
        controls = format!(
            "<a class=\"clear\" href=\"{}\">Clear filter</a><input type=\"search\" name=\"filter\" value=\"{}\" aria-label=\"Filter by path\">",
            escape(&list_url(view.dir)),
            escape(view.filter)
        );
        (shown, pager) = paged(&found, view.matches_page, |matches_page| View {
            matches_page,
            ..*view
        });
    } else {
        found.sort_by_key(|entry| Reverse(uncovered(entry.counts.lines)));
        let of = counted(entries.len() as u64, "file", "files");
        heading = format!(
            "<h2>Most uncovered files</h2><p>{}{} of {of} under {place}</p>",
            if found.len() > WORST { "top " } else { "" },
            found.len().min(WORST)
        );
        found.truncate(WORST);
        controls = format!(
            "<input type=\"search\" name=\"filter\" placeholder=\"Filter files under {place}\" aria-label=\"Filter by path\">"
        );
        (shown, pager) = (&found[..], String::new());
    }
    let mut rows = String::new();
    for entry in shown {
        rows.push_str(&ranked(view, entry, &wanted, statuses));
    }
    let empty = match (shown.is_empty(), filtering) {
        (false, _) => "",
        (true, true) => "<p class=\"empty\">No file path contains this text.</p>",
        (true, false) => "<p class=\"empty\">No file has uncovered lines.</p>",
    };
    let sorted = |on: bool| if on { "sorted " } else { "" };
    let mut mutants = String::new();
    for &at in statuses {
        let _ = write!(
            mutants,
            "<th class=\"r\"><i class=\"g mut\"></i>{}</th>",
            STATUSES[at]
        );
    }
    format!(
        "<section class=\"pane worst\"><div class=\"ph\">{heading}<form class=\"end\" action=\"/\"><input type=\"hidden\" name=\"dir\" value=\"{}\">{controls}</form></div>\n\
         <table><thead><tr><th class=\"{}\">File{}</th><th colspan=\"2\" class=\"{}ul\">Uncovered lines{}</th><th colspan=\"2\" class=\"pl\">Lines covered</th><th colspan=\"2\" class=\"ul\">Uncovered sides</th>\n\
         {mutants}</tr></thead><tbody>{rows}</tbody></table>{empty}{pager}</section>",
        escape(view.dir),
        sorted(filtering),
        if filtering {
            " <span aria-hidden=\"true\">▴</span>"
        } else {
            ""
        },
        sorted(!filtering),
        if filtering {
            ""
        } else {
            " <span aria-hidden=\"true\">▾</span>"
        },
    )
}

fn ranked(view: &View<'_>, entry: &Entry, wanted: &[(char, usize)], statuses: &[usize]) -> String {
    let relative = view.relative(&entry.path);
    // 一致は、開いているディレクトリの名前から続いていることがあるので、パス全体で探す
    let marks = marks(&entry.path, wanted);
    let offset = entry.path.len() - relative.len();
    let cut = relative.rfind('/').map_or(0, |at| at + 1);
    let mut row = format!(
        "<tr><td class=\"path\"><a href=\"{}\" title=\"{}\"><span>{}</span><i>{}</i></a></td>",
        escape(&file_url(&entry.path)),
        escape(&entry.path),
        marked(&entry.path, offset..offset + cut, &marks),
        marked(&entry.path, offset + cut..entry.path.len(), &marks)
    );
    if entry.counts.stale > 0 {
        row.push_str("<td colspan=\"6\" class=\"stt\"><i class=\"g stl\"></i>changed</td>");
    } else {
        row.push_str(&remaining(entry.counts.lines, " unl"));
        row.push_str(&bar(entry.counts.lines));
        row.push_str(&remaining(entry.counts.sides, ""));
    }
    for &at in statuses {
        let _ = write!(
            row,
            "<td class=\"r m\">{}</td>",
            blank_zero(entry.mutants[at])
        );
    }
    row + "</tr>"
}

fn uncovered((covered, total): (u64, u64)) -> u64 {
    total - covered
}

fn blank_zero(count: u64) -> String {
    if count == 0 {
        String::new()
    } else {
        number(count)
    }
}

/// 割合のバーと数字のセル。
fn bar(pair: (u64, u64)) -> String {
    let shown = percent(pair);
    if pair.1 == 0 {
        format!("<td class=\"bar\"></td><td class=\"r\">{shown}</td>")
    } else {
        format!("<td class=\"bar\"><i style=--p:{shown}></i></td><td class=\"r\">{shown}</td>")
    }
}

/// 通っていない数と、分母のセル。
fn remaining(pair: (u64, u64), class: &str) -> String {
    if pair.1 == 0 {
        return "<td class=\"r mute\">–</td><td></td>".to_owned();
    }
    let count = uncovered(pair);
    format!(
        "<td class=\"r{}\">{}</td><td class=\"mute of\">of {}</td>",
        if count > 0 { class } else { "" },
        number(count),
        number(pair.1)
    )
}

/// `all` の `page` ページ目と、ページを送る所。`at` は、そのページの一覧。
fn paged<'a, T>(all: &'a [T], page: usize, at: impl Fn(usize) -> View<'a>) -> (&'a [T], String) {
    if all.len() <= PAGE {
        return (all, String::new());
    }
    let last = all.len().div_ceil(PAGE);
    let page = page.min(last);
    let start = (page - 1) * PAGE;
    let shown = &all[start..all.len().min(start + PAGE)];
    let link = |label: &str, to: Option<usize>| match to {
        Some(to) => format!("<a href=\"{}\">{label}</a>", escape(&at(to).url())),
        None => format!("<span class=\"off\">{label}</span>"),
    };
    let pager = format!(
        "<div class=\"pager\"><span>{}–{} of {}</span>{}{}</div>",
        number(start as u64 + 1),
        number((start + shown.len()) as u64),
        number(all.len() as u64),
        link("Previous", (page > 1).then(|| page - 1)),
        link("Next", (page < last).then_some(page + 1))
    );
    (shown, pager)
}

/// 大文字と小文字をそろえた文字と、元の文字の位置。
fn folded(text: &str) -> Vec<(char, usize)> {
    text.char_indices()
        .flat_map(|(at, c)| c.to_lowercase().map(move |lower| (lower, at)))
        .collect()
}

fn same(a: &[(char, usize)], b: &[(char, usize)]) -> bool {
    a.iter().map(|(c, _)| c).eq(b.iter().map(|(c, _)| c))
}

/// `path` の中の、`wanted` と一致する範囲(重ならないもの。前から順)。
fn marks(path: &str, wanted: &[(char, usize)]) -> Vec<std::ops::Range<usize>> {
    let mut found = Vec::new();
    if wanted.is_empty() {
        return found;
    }
    let text = folded(path);
    let mut at = 0;
    while at + wanted.len() <= text.len() {
        if same(&text[at..at + wanted.len()], wanted) {
            let end = text[at + wanted.len()..]
                .iter()
                .map(|(_, start)| *start)
                .find(|start| *start > text[at + wanted.len() - 1].1)
                .unwrap_or(path.len());
            found.push(text[at].1..end);
            at += wanted.len();
        } else {
            at += 1;
        }
    }
    found
}

/// `path` の `range` の部分の HTML。`marks` の範囲に印を付ける。
fn marked(path: &str, range: std::ops::Range<usize>, marks: &[std::ops::Range<usize>]) -> String {
    let mut out = String::new();
    let mut at = range.start;
    for mark in marks {
        let (start, end) = (mark.start.max(range.start), mark.end.min(range.end));
        if start < end {
            let _ = write!(
                out,
                "{}<mark>{}</mark>",
                escape(&path[at..start]),
                escape(&path[start..end])
            );
            at = end;
        }
    }
    out + &escape(&path[at..range.end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_are_marked_even_when_folding_changes_the_length() {
        let path = "src/İA/iab.php";
        let shown = |wanted: &str| marked(path, 0..path.len(), &marks(path, &folded(wanted)));

        assert_eq!(shown("A/I"), "src/İ<mark>A/i</mark>ab.php");
        assert_eq!(shown("ab"), "src/İA/i<mark>ab</mark>.php");
        assert_eq!(shown("p"), "src/İA/iab.<mark>p</mark>h<mark>p</mark>");
        assert_eq!(shown("none"), path);
    }
}
