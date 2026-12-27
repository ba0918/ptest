//! 実行中の表示: 標準出力が端末のとき、出力の最後の数行を書き換えながら、件数とワーカーごとの実行中のものを
//! 出す。
//!
//! 書き換える行は、件数の行と、ワーカーごとに1行(端末の高さに収まらない分は数だけ)である。テストの数では
//! 増えない。表示は一定の間隔で描き直す(スピナーと時間を進めるため)。その間に出す行(`--verbose` の行、
//! 標準エラー出力に出すワーカーの出力)は、次に描き直すときまで溜めておき、表示を消してから書いて、その下に
//! 描き直す。行ごとに描き直すと、行の多い出力で描き直しが行の数だけ増えるためである。端末への書き込みは全て
//! 1つのロックの中で行うので、書き換えの途中に他の行が混ざらない。

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ptest_runner::watching::{Doing, Watching};

use crate::style::{self, Paint};

/// 描き直す間隔。
const TICK: Duration = Duration::from_millis(100);

/// スピナーの文字。
const SPINNER: [char; 4] = ['◐', '◓', '◑', '◒'];

/// バーの長さ(列)。
const BAR: usize = 30;

/// 端末が狭いときに縮めるバーの、出す長さの最小(列)。
const BAR_MIN: usize = 10;

/// ワーカーごとに、改行が来るまで待たせる標準エラー出力の内容の上限(バイト)。超えたら、改行が無くても出す。
const PARTIAL_LIMIT: usize = 8 * 1024;

/// 端末の大きさが分からないときに使う高さと幅。
const DEFAULT_ROWS: usize = 24;
const DEFAULT_COLS: usize = 80;

/// 1回分の表示に使う値。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame<'a> {
    /// 何回目の描画か(スピナーを回すため)。
    pub tick: usize,
    pub done: usize,
    pub total: usize,
    /// `done` と `total` が数えるものの名前(テストや mutant そのものなら空)。
    pub unit: &'a str,
    /// 良い結果の件数とその名前(成功、killed)。
    pub good: (usize, &'a str),
    /// 悪い結果の件数とその名前(失敗、survived)。まだ決まらないので出さないなら `None`。
    pub bad: Option<(usize, &'a str)>,
    pub elapsed: Duration,
    pub workers: usize,
    /// ワーカーの番号の順に、実行中のものの経過時間と中身。
    pub running: Vec<(Duration, &'a str)>,
}

/// `frame` を、高さ `rows`、幅 `cols` の端末に出す行にする。行の数は `rows - 1` を超えない(最後の行にはカーソルを置く)。
pub fn frame_lines(paint: Paint, frame: &Frame<'_>, (rows, cols): (usize, usize)) -> Vec<String> {
    let mut tail = style::short_duration(frame.elapsed);
    if frame.done > 0 && frame.done < frame.total {
        let left = frame
            .elapsed
            .mul_f64((frame.total - frame.done) as f64 / frame.done as f64);
        tail.push_str(&format!("  {}", style::remaining_text(left)));
    }
    tail.push_str(&format!("  workers {}", frame.workers));
    let spinner = SPINNER[frame.tick % SPINNER.len()].to_string();
    let good = format!("{} {}", frame.good.0, frame.good.1);
    let bad = frame.bad.map(|(count, name)| format!("{count} {name}"));
    // 色は文字だけに付け、後ろの空白には付けない
    let after = |bad: Option<String>| bad.map_or_else(String::new, |bad| format!("{bad}  "));
    let done = format!("{}/{}{}", frame.done, frame.total, frame.unit);
    let rest = format!(" {done}  {good}  {}{tail}", after(bad.clone()));
    // 端末の幅に収まるよう、バーを縮める。短すぎるバーは出さない
    // バーの後ろの空白と、最後の列(書くと折り返す端末がある)の分を空ける
    let room = cols.saturating_sub(style::width(&format!(" {spinner} Running {rest}")) + 2);
    let width = if room < BAR_MIN { 0 } else { room.min(BAR) };
    let full = (frame.done.min(frame.total) * width)
        .checked_div(frame.total)
        .unwrap_or(0);
    let bar = if width == 0 {
        String::new()
    } else {
        format!(
            "{}{} ",
            paint.green(&"━".repeat(full)),
            paint.gray(&"━".repeat(width - full))
        )
    };
    let header = format!(
        " {} Running {bar}{done}  {}  {}{}",
        paint.cyan(&spinner),
        paint.green(&good),
        after(bad.map(|bad| paint.red(&bad))),
        paint.gray(&tail)
    );
    let header = style::clip(&header, cols.saturating_sub(1));
    let room = rows.saturating_sub(1).max(1);
    let shown = if frame.running.len() < room {
        frame.running.len()
    } else {
        room.saturating_sub(2)
    };
    let mut lines = vec![header];
    for (elapsed, what) in &frame.running[..shown] {
        let line = format!(
            "     {} {}",
            paint.gray(&style::short_duration(*elapsed)),
            visible(what)
        );
        lines.push(style::clip(&line, cols.saturating_sub(1)));
    }
    let hidden = frame.running.len() - shown;
    if hidden > 0 && room >= 2 {
        lines.push(format!(
            "     {}",
            paint.gray(&format!("{hidden} more running"))
        ));
    }
    lines
}

/// ワーカーの行に出す `text`。制御文字(`#[Cases]` のキーの改行など)は、行を増やしたり端末を操作したり
/// しないよう、`\n` や `\x1B` の形で書く。
fn visible(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => shown.push_str("\\n"),
            '\r' => shown.push_str("\\r"),
            '\t' => shown.push_str("\\t"),
            c if c.is_control() => shown.push_str(&format!("\\x{:02X}", u32::from(c))),
            c => shown.push(c),
        }
    }
    shown
}

/// 件数。結果を受け取るスレッドが書き、描くスレッドが読む。
struct Counts {
    done: usize,
    total: usize,
    /// `done` と `total` は、結果でなくテストファイルを数えるか([`Live::count_files`])。
    files: bool,
    good: (usize, &'static str),
    bad: (usize, &'static str),
    workers: usize,
}

/// 端末に出している表示。端末への書き込みは、全てこのロックの中で行う。
struct Screen {
    tick: usize,
    /// 今、端末に出ている表示の行の数。
    drawn: usize,
    /// 標準エラー出力に出す、まだ改行の来ていない内容(ワーカーごと。終えるときにワーカーの順に出す)。
    partial: BTreeMap<usize, Vec<u8>>,
    /// 次に描き直すときに、表示の上に出す内容(出す先と中身。出た順)。
    held: Vec<(Stream, Vec<u8>)>,
    /// 描き終えたか。
    finished: bool,
}

/// 出す先。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stream {
    Stdout,
    /// 標準エラー出力(ワーカーの番号)。
    Stderr(usize),
}

/// スレッドの間で共有するもの。
struct Shared {
    paint: Paint,
    started: Instant,
    counts: Mutex<Counts>,
    screen: Mutex<Screen>,
    /// ワーカーごとの、実行しているもの。
    watching: Arc<Watching>,
    /// [`Doing::Mutant`] の位置ごとの、ワーカーの行に出す中身。
    mutants: Vec<String>,
}

impl Shared {
    /// 表示を消す制御文字。
    fn clear(screen: &mut Screen) -> String {
        let text = if screen.drawn > 0 {
            format!("\u{1b}[{}A\r\u{1b}[J", screen.drawn)
        } else {
            String::new()
        };
        screen.drawn = 0;
        text
    }

    /// 表示を消し、溜めておいた内容を出して、描き直す。上限を超えて改行の無いまま出したワーカーの出力の後には、
    /// 他の内容と表示が同じ行に続かないよう、改行を足す。
    fn flush_and_redraw(&self, screen: &mut Screen) {
        let mut out = Self::clear(screen).into_bytes();
        // 改行で終わらずに出したワーカーの出力の出す先(標準出力に出す行は、改行で終わる)
        let mut open: Option<Stream> = None;
        for (stream, bytes) in std::mem::take(&mut screen.held) {
            if open.is_some_and(|o| o != stream) {
                write_err(b"\n");
            }
            match stream {
                Stream::Stdout => out.extend_from_slice(&bytes),
                Stream::Stderr(_) => {
                    write_out(&out);
                    out.clear();
                    write_err(&bytes);
                }
            }
            open =
                (matches!(stream, Stream::Stderr(_)) && !bytes.ends_with(b"\n")).then_some(stream);
        }
        if open.is_some() {
            write_err(b"\n");
        }
        out.extend_from_slice(self.redraw(screen).as_bytes());
        write_out(&out);
    }

    /// 描き直す行(表示は消してあること)。
    fn redraw(&self, screen: &mut Screen) -> String {
        let mut text = String::new();
        if screen.finished {
            return text;
        }
        let now = Instant::now();
        // 実行しているものを書くスレッドを待たせないよう、写してから組み立てる
        let doing = self.watching.snapshot();
        let running: Vec<(Duration, String)> = doing
            .into_iter()
            .map(|(doing, since)| {
                let what = match doing {
                    Doing::Test(id) => id,
                    Doing::Mutant(index) => self.mutants.get(index).cloned().unwrap_or_default(),
                };
                (now.duration_since(since), what)
            })
            .collect();
        let counts = lock(&self.counts);
        let frame = Frame {
            tick: screen.tick,
            done: counts.done,
            total: counts.total,
            unit: if counts.files { " files" } else { "" },
            good: counts.good,
            bad: (!counts.files || counts.bad.0 > 0).then_some(counts.bad),
            elapsed: now.duration_since(self.started),
            workers: counts.workers,
            running: running.iter().map(|(t, w)| (*t, w.as_str())).collect(),
        };
        drop(counts);
        let lines = frame_lines(self.paint, &frame, terminal_size());
        // 端末の幅を超える行を折り返させない(折り返すと、戻る行の数が合わなくなる)
        text.push_str("\u{1b}[?7l");
        for line in &lines {
            text.push_str(line);
            text.push('\n');
        }
        text.push_str("\u{1b}[?7h");
        screen.drawn = lines.len();
        text
    }
}

/// 端末の高さと幅。分からなければ 24 x 80 とする。
fn terminal_size() -> (usize, usize) {
    match rustix::termios::tcgetwinsize(std::io::stdout()) {
        Ok(size) if size.ws_row > 0 && size.ws_col > 0 => {
            (usize::from(size.ws_row), usize::from(size.ws_col))
        }
        _ => (DEFAULT_ROWS, DEFAULT_COLS),
    }
}

/// 実行中の表示。
pub struct Live {
    /// 出す内容を、次に描き直すときまで溜めるか(描き直すスレッドが動いているか)。
    holds: bool,
    shared: Arc<Shared>,
    ticker: Mutex<Option<(Sender<()>, JoinHandle<()>)>>,
}

impl Live {
    /// 表示を始める。`good` と `bad` は、件数の行に出す結果の名前。ワーカーの行には、`watching` に書かれた
    /// ものを出す(mutant は、`mutants` のその位置の中身)。
    pub fn start(
        paint: Paint,
        (good, bad): (&'static str, &'static str),
        watching: Arc<Watching>,
        mutants: Vec<String>,
    ) -> Live {
        let shared = Arc::new(Shared {
            paint,
            started: Instant::now(),
            counts: Mutex::new(Counts {
                done: 0,
                total: 0,
                files: false,
                good: (0, good),
                bad: (0, bad),
                workers: 0,
            }),
            screen: Mutex::new(Screen {
                tick: 0,
                drawn: 0,
                partial: BTreeMap::new(),
                held: Vec::new(),
                finished: false,
            }),
            watching,
            mutants,
        });
        let (stop, stopped) = mpsc::channel::<()>();
        let ticking = Arc::clone(&shared);
        // 描き直せなくても、実行は続けられる
        let ticker = std::thread::Builder::new()
            .name("ptest-live".to_owned())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(TICK) {
                    let mut screen = lock(&ticking.screen);
                    screen.tick += 1;
                    ticking.flush_and_redraw(&mut screen);
                }
            })
            .ok()
            .map(|handle| (stop, handle));
        Live {
            holds: ticker.is_some(),
            shared,
            ticker: Mutex::new(ticker),
        }
    }

    pub fn set_total(&self, total: usize) {
        lock(&self.shared.counts).total = total;
    }

    /// 終わった件数と対象の件数を、結果でなく、`total` 個のテストファイルで数える(`ptest mutate` を
    /// テストファイルごとに進めるとき)。悪い結果は、1件決まるまで出さない(survived は、全てのテストファイルを
    /// 終えるまで決まらない)。
    pub fn count_files(&self, total: usize) {
        let mut counts = lock(&self.shared.counts);
        counts.files = true;
        counts.total = total;
    }

    /// テストファイル1つを終えた([`Live::count_files`] のとき)。
    pub fn file_done(&self) {
        lock(&self.shared.counts).done += 1;
    }

    pub fn set_workers(&self, workers: usize) {
        lock(&self.shared.counts).workers = workers;
    }

    /// 1件終わった。`good` か `bad` なら、その件数も足す。
    pub fn finished(&self, good: bool, bad: bool) {
        let mut counts = lock(&self.shared.counts);
        counts.done += usize::from(!counts.files);
        counts.good.0 += usize::from(good);
        counts.bad.0 += usize::from(bad);
    }

    /// 表示の上に `text` を標準出力に出す(次に描き直すとき)。
    pub fn print(&self, text: &str) {
        self.hold(Stream::Stdout, text.as_bytes());
    }

    /// `bytes` を、次に描き直すときに `stream` に出す。描き直すスレッドが無ければ、すぐに出す。
    fn hold(&self, stream: Stream, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut screen = lock(&self.shared.screen);
        if self.holds && !screen.finished {
            screen.held.push((stream, bytes.to_vec()));
            return;
        }
        drop(screen);
        match stream {
            Stream::Stdout => write_out(bytes),
            Stream::Stderr(_) => write_err(bytes),
        }
    }

    /// 表示の上に、ワーカー `worker` の `bytes` を標準エラー出力に出す(次に描き直すとき)。改行の来ていない
    /// 内容は、改行が来るか、[`PARTIAL_LIMIT`] を超えるか、表示を終えるまで待たせる。
    pub fn print_stderr(&self, worker: usize, bytes: &[u8]) {
        let mut screen = lock(&self.shared.screen);
        let partial = screen.partial.entry(worker).or_default();
        // 待たせている内容には改行が無いので、届いた分だけを探す
        let ready = match bytes.iter().rposition(|&b| b == b'\n') {
            Some(end) => {
                partial.extend_from_slice(&bytes[..=end]);
                let lines = std::mem::take(partial);
                partial.extend_from_slice(&bytes[end + 1..]);
                lines
            }
            None => {
                partial.extend_from_slice(bytes);
                if partial.len() <= PARTIAL_LIMIT {
                    return;
                }
                std::mem::take(partial)
            }
        };
        drop(screen);
        self.hold(Stream::Stderr(worker), &ready);
    }

    /// 表示を消して終える。待たせていた標準エラー出力の内容を出す。
    pub fn finish(&self) {
        let ticker = self
            .ticker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((stop, handle)) = ticker {
            drop(stop);
            let _ignored = handle.join();
        }
        let mut screen = lock(&self.shared.screen);
        screen.finished = true;
        self.shared.flush_and_redraw(&mut screen);
        // 描き直す間と同じく、改行の来ていない内容の後には改行を足し、次のワーカーの内容と繋げない
        for bytes in std::mem::take(&mut screen.partial).into_values() {
            if !bytes.is_empty() {
                write_err(&bytes);
                write_err(b"\n");
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn write_out(bytes: impl AsRef<[u8]>) {
    let bytes = bytes.as_ref();
    if bytes.is_empty() {
        return;
    }
    let mut stdout = std::io::stdout().lock();
    let _ignored = stdout.write_all(bytes).and_then(|()| stdout.flush());
}

fn write_err(bytes: &[u8]) {
    let mut stderr = std::io::stderr().lock();
    let _ignored = stderr.write_all(bytes).and_then(|()| stderr.flush());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(running: Vec<(Duration, &str)>) -> Frame<'_> {
        Frame {
            tick: 0,
            done: 10,
            total: 40,
            unit: "",
            good: (9, "passed"),
            bad: Some((1, "failed")),
            elapsed: Duration::from_millis(2_000),
            workers: running.len(),
            running,
        }
    }

    #[test]
    fn the_header_has_the_counts_the_times_and_the_workers() {
        let lines = frame_lines(Paint { color: false }, &frame(vec![]), (24, 120));
        assert_eq!(
            lines,
            [format!(
                " ◐ Running {}{} 10/40  9 passed  1 failed  2.0s  ETA 6s  workers 0",
                "━".repeat(7),
                "━".repeat(23)
            )]
        );
    }

    #[test]
    fn the_header_counting_files_names_them_and_leaves_out_the_undecided_count() {
        let by_file = Frame {
            unit: " files",
            bad: None,
            ..frame(vec![])
        };
        let lines = frame_lines(Paint { color: false }, &by_file, (24, 62));
        assert_eq!(
            lines,
            [" ◐ Running 10/40 files  9 passed  2.0s  ETA 6s  workers 0"]
        );
    }

    #[test]
    fn each_worker_has_a_line_under_the_header() {
        let running = vec![
            (Duration::from_millis(300), "T\\a"),
            (Duration::from_millis(0), "T\\b"),
        ];
        let lines = frame_lines(Paint { color: false }, &frame(running), (24, 120));
        assert_eq!(lines[1..], ["     0.3s T\\a", "     0.0s T\\b"]);
    }

    #[test]
    fn the_bar_shrinks_to_fit_a_narrow_terminal_and_lines_wider_than_it_are_cut() {
        let plain = Paint { color: false };
        let header = |cols| frame_lines(plain, &frame(vec![]), (24, cols)).remove(0);
        let without_bar = " ◐ Running 10/40  9 passed  1 failed  2.0s  ETA 6s  workers 0";
        let fitted = header(80);
        let width = crate::style::width(&fitted);
        assert!(
            fitted.contains('━') && (75..80).contains(&width),
            "{fitted}"
        );
        assert_eq!(header(62), without_bar);
        let clipped = header(40);
        assert!(
            clipped.ends_with('…') && crate::style::width(&clipped) == 39,
            "{clipped}"
        );
    }

    #[test]
    fn a_worker_line_stays_one_line_without_control_characters() {
        let running = vec![(Duration::ZERO, "T\\f[a\nb\u{1b}[2Jc\td]")];
        let lines = frame_lines(Paint { color: false }, &frame(running), (24, 120));
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(!lines[1].chars().any(char::is_control), "{lines:?}");
        assert!(
            lines[1].contains("T\\f[a") && lines[1].ends_with("d]"),
            "{lines:?}"
        );
    }

    #[test]
    fn workers_beyond_the_terminal_height_are_counted() {
        let running = vec![(Duration::ZERO, "x"); 8];
        let lines = frame_lines(Paint { color: false }, &frame(running), (6, 120));
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[4], "     5 more running");
    }
}
