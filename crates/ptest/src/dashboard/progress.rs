//! 起動の間の進み具合。標準エラー出力が端末のときだけ、1行を書き換えながら出し、終わったら消す。

use std::io::{IsTerminal, Write};
use std::time::Duration;

use rustix::termios::tcgetwinsize;

use super::models::{Models, Progress};
use super::page::number;

/// 書き換える間隔。
const EVERY: Duration = Duration::from_millis(100);

/// 行の頭に戻って、行を消す。
const ERASE: &str = "\r\x1b[K";

/// `models` の最初の内容を作る。
pub fn while_starting(models: &Models) {
    if !std::io::stderr().is_terminal() {
        models.start(Duration::MAX, |_| {});
        return;
    }
    let width = tcgetwinsize(std::io::stderr()).map_or(0, |size| usize::from(size.ws_col));
    let mut shown = String::new();
    let progress = models.start(EVERY, |progress| draw(progress, width, &mut shown));
    // 前に書いた後、書き換える間隔より短い間に終わっていても、総数を1度は出す
    draw(&progress, width, &mut shown);
    write(ERASE);
}

/// 前に書いた `shown` から変わっていれば、行を書き換える。
fn draw(progress: &Progress, width: usize, shown: &mut String) {
    let mut line = match progress.files() {
        Some((done, total)) => format!(
            "Building the dashboard: {} / {} files",
            number(done as u64),
            number(total as u64)
        ),
        None => "Building the dashboard...".to_owned(),
    };
    // 折り返した行は、消しても前の行に残る
    if width > 0 {
        line.truncate(width - 1);
    }
    if line != *shown {
        write(&format!("{ERASE}{line}"));
        *shown = line;
    }
}

/// 書けなくても、起動は続ける。
fn write(text: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ignored = stderr
        .write_all(text.as_bytes())
        .and_then(|()| stderr.flush());
}
