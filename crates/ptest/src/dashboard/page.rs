//! どの画面にも共通の部分と、HTML を作る補助。

use std::fmt::Write;
use std::time::SystemTime;

use ptest_core::problem::Problem;

use super::model::Model;
use super::models::Models;
use crate::output;

pub const STYLE: &str = include_str!("style.css");
pub const SCRIPT: &str = include_str!("app.js");

/// 応答にする HTML。
pub enum Page {
    Found(String),
    Missing(String),
    /// 起動のときなら実行前のエラーになる状態。
    Failed(String),
}

/// 今の内容で `render` した画面。内容を作れなければ、そのエラーの文面の画面。
pub fn with_model(models: &Models, render: impl FnOnce(&Model) -> Page) -> Page {
    models.with(|current| match current {
        Ok(model) => render(model),
        Err(problems) => Page::Failed(shell(
            "Error",
            None,
            &format!(
                "<main class=\"message\"><h1>ptest cannot show the results now</h1><pre>{}</pre><p>Fix the problem, then reload the page.</p></main>",
                escape(&error_text(problems))
            ),
        )),
    })
}

/// [`with_model`] の、前に出した画面の一部だけを返すもの。最後に作った内容を使う。ソースが変わっていれば、
/// `render` が、読んだ内容との違いで気付く。
pub fn fragment_with_model(models: &Models, render: impl FnOnce(&Model) -> Page) -> Page {
    models.with_last(|last| match last {
        Ok(model) => render(model),
        Err(problems) => Page::Failed(format!("<pre>{}</pre>", escape(&error_text(problems)))),
    })
}

fn error_text(problems: &[Problem]) -> String {
    problems.iter().map(output::error_text).collect()
}

/// 見つからないときの画面。
pub fn missing() -> Page {
    Page::Missing(shell(
        "Not found",
        None,
        "<main class=\"message\"><h1>Not found</h1><p>ptest shows only the files that it instruments now. <a href=\"/\">Open the file list</a></p></main>",
    ))
}

const THEME: &str = r#"<button class="theme" type="button" title="Switch between light and dark">
<svg class="is-light" viewBox="0 0 12 12" aria-hidden="true"><circle cx="6" cy="6" r="2.2"/><path d="M6 .5v1.4M6 10.1v1.4M.5 6h1.4M10.1 6h1.4M2.1 2.1l1 1M8.9 8.9l1 1M2.1 9.9l1-1M8.9 3.1l1-1"/></svg><span class="is-light">Light</span>
<svg class="is-dark" viewBox="0 0 12 12" aria-hidden="true"><path stroke="none" d="M4.6 1A5.2 5.2 0 1 0 11 7.4 4.6 4.6 0 0 1 4.6 1z"/></svg><span class="is-dark">Dark</span></button>"#;

/// 画面全体の HTML。`model` があれば、記録した日時と案内を上に出す。
pub fn shell(title: &str, model: Option<&Model>, body: &str) -> String {
    let mut recorded = String::new();
    let mut notice = String::new();
    if let Some(model) = model {
        if let Some(at) = model.coverage.covered_at {
            let _ = write!(recorded, "<p>Coverage recorded {}</p>", time(at));
        }
        recorded.push_str(&match model.judged_at {
            Some(at) => format!("<p>Mutants recorded {}</p>", time(at)),
            None => "<p>No mutation results. Run <kbd>ptest mutate</kbd></p>".to_owned(),
        });
        let missing = model.coverage.missing();
        if missing > 0 {
            notice = format!(
                "<p class=\"notice\">{}</p>",
                escape(&output::notice_message(missing))
            );
        }
    }
    format!(
        "<!DOCTYPE html><html lang=\"en\"><meta charset=\"utf-8\"><title>{}</title>\
         <script src=\"/app.js\"></script><link rel=\"stylesheet\" href=\"/style.css\"><body>\n\
         <header class=\"top\"><b>ptest</b><nav><a href=\"/\" aria-current=page>Files</a></nav>\n\
         {recorded}{THEME}</header>\n{notice}{body}</body></html>",
        escape(title)
    )
}

/// 日時。UTC で書き、ブラウザーが手元の時刻に書き換える。
fn time(at: SystemTime) -> String {
    let seconds = at
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (year, month, day) = date(seconds / 86400);
    let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    format!(
        "<time datetime=\"{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z\">{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC</time>"
    )
}

/// 1970-01-01 から `days` 日後の、年月日。3月始まりの年で数えて、うるう日を年の最後に置く。
fn date(days: u64) -> (u64, u64, u64) {
    let days = days + 719_468;
    let era = days / 146_097;
    let of_era = days % 146_097;
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    (
        year + era * 400 + u64::from(month <= 2),
        month,
        of_year - (153 * shifted + 2) / 5 + 1,
    )
}

/// HTML の文字と属性の値にする文字列。
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// URL の `?` の後の値にする文字列。
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

pub fn list_url(dir: &str) -> String {
    format!("/?dir={}", encode(dir))
}

pub fn file_url(path: &str) -> String {
    format!("/file?path={}", encode(path))
}

/// 3桁ごとに `,` を入れた数。
pub fn number(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// 件数と、それに合わせた語。
pub fn counted(count: u64, one: &str, many: &str) -> String {
    format!("{} {}", number(count), if count == 1 { one } else { many })
}

/// 割合(分母が 0 なら `–`)。
pub fn percent((covered, total): (u64, u64)) -> String {
    match ptest_runner::run::percent_tenths(covered, total) {
        Some(tenths) => format!("{}.{}%", tenths / 10, tenths % 10),
        None => "–".to_owned(),
    }
}

/// 見出しの割合1つ。
pub fn ratio(label: &str, pair: (u64, u64)) -> String {
    format!(
        "<p>{label} <b>{}</b> ({}/{})</p>",
        percent(pair),
        number(pair.0),
        number(pair.1)
    )
}

/// パスのディレクトリの部分の、一覧へのリンク。`dir` は空か、`/` で終わらないパス。
pub fn ancestors(dir: &str) -> String {
    let mut out = String::new();
    let mut start = 0;
    while start < dir.len() {
        let end = start + segment(&dir[start..]).len();
        let _ = write!(
            out,
            "<a href=\"{}\">{}/</a>",
            escape(&list_url(&dir[..end])),
            escape(&dir[start..end])
        );
        start = end + 1;
    }
    out
}

/// `path` の最初の `/` までの名前。プロジェクトの外のファイルの絶対パスは、先頭の `/` を最初の名前に含める。
pub fn segment(path: &str) -> &str {
    let from = usize::from(path.starts_with('/'));
    path[from..].find('/').map_or(path, |at| &path[..from + at])
}

/// `path` を、ディレクトリ(空か、`/` で終わらないパス)と、ファイルの名前に分ける。
pub fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_become_calendar_dates() {
        for (days, expected) in [
            (0, (1970, 1, 1)),
            (59, (1970, 3, 1)),
            (789, (1972, 2, 29)),
            (11_016, (2000, 2, 29)),
            (20_815, (2026, 12, 28)),
            (20_819, (2027, 1, 1)),
        ] {
            assert_eq!(date(days), expected, "{days}");
        }
    }

    #[test]
    fn numbers_are_grouped_by_three_digits() {
        let shown: Vec<String> = [0, 999, 1000, 60_000, 1_234_567].map(number).into();
        assert_eq!(shown, ["0", "999", "1,000", "60,000", "1,234,567"]);
    }

    #[test]
    fn directories_of_a_path_link_to_their_lists() {
        assert_eq!(
            ancestors("a b/c"),
            "<a href=\"/?dir=a%20b\">a b/</a><a href=\"/?dir=a%20b/c\">c/</a>"
        );
        assert_eq!(segment("/opt/lib/a.php"), "/opt");
        assert_eq!(segment("a.php"), "a.php");
    }
}
