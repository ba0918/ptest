//! 実行中の表示: 標準出力が端末のとき、出力の最後の数行を書き換えながら、件数とワーカーごとの実行中のものを
//! 出す。
//!
//! 書き換える行は、件数の行と、ワーカーごとに1行(端末の高さに収まらない分は数だけ)である。テストの数では
//! 増えない。表示は一定の間隔で描き直す(スピナーと時間を進めるため)。その間に出す行(`--verbose` の行、
//! 標準エラー出力に出すワーカーの出力)は、表示を消してから書き、その下に描き直す。端末への書き込みは全て
//! 1つのロックの中で行うので、書き換えの途中に他の行が混ざらない。

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::style::{self, Paint};

/// 描き直す間隔。
const TICK: Duration = Duration::from_millis(100);

/// スピナーの文字。
const SPINNER: [char; 4] = ['◐', '◓', '◑', '◒'];

/// バーの長さ(列)。
const BAR: usize = 30;

/// 端末の高さが分からないときに使う高さ。
const DEFAULT_ROWS: usize = 24;

/// 1回分の表示に使う値。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame<'a> {
    /// 何回目の描画か(スピナーを回すため)。
    pub tick: usize,
    pub done: usize,
    pub total: usize,
    /// 良い結果の件数とその名前(成功、killed)。
    pub good: (usize, &'a str),
    /// 悪い結果の件数とその名前(失敗、survived)。
    pub bad: (usize, &'a str),
    pub elapsed: Duration,
    pub workers: usize,
    /// ワーカーの番号の順に、実行中のものの経過時間と中身。
    pub running: Vec<(Duration, &'a str)>,
}

/// `frame` を、高さ `rows` の端末に出す行にする。行の数は `rows - 1` を超えない(最後の行にはカーソルを置く)。
pub fn frame_lines(paint: Paint, frame: &Frame<'_>, rows: usize) -> Vec<String> {
    let full = (frame.done.min(frame.total) * BAR)
        .checked_div(frame.total)
        .unwrap_or(0);
    let mut tail = style::short_duration(frame.elapsed);
    if frame.done > 0 && frame.done < frame.total {
        let left = frame
            .elapsed
            .mul_f64((frame.total - frame.done) as f64 / frame.done as f64);
        tail.push_str(&format!("  {}", style::remaining_text(left)));
    }
    tail.push_str(&format!("  ワーカー {}", frame.workers));
    let header = format!(
        " {} 実行中 {}{} {}/{}  {}  {}  {}",
        paint.cyan(&SPINNER[frame.tick % SPINNER.len()].to_string()),
        paint.green(&"━".repeat(full)),
        paint.gray(&"━".repeat(BAR - full)),
        frame.done,
        frame.total,
        paint.green(&format!("{} {}", frame.good.0, frame.good.1)),
        paint.red(&format!("{} {}", frame.bad.0, frame.bad.1)),
        paint.gray(&tail)
    );
    let room = rows.saturating_sub(1).max(1);
    let shown = if frame.running.len() < room {
        frame.running.len()
    } else {
        room.saturating_sub(2)
    };
    let mut lines = vec![header];
    for (elapsed, what) in &frame.running[..shown] {
        lines.push(format!(
            "     {} {what}",
            paint.gray(&style::short_duration(*elapsed))
        ));
    }
    let hidden = frame.running.len() - shown;
    if hidden > 0 && room >= 2 {
        lines.push(format!(
            "     {}",
            paint.gray(&format!("他に {hidden} 件を実行中"))
        ));
    }
    lines
}

/// 表示の状態。
struct Board {
    paint: Paint,
    started: Instant,
    tick: usize,
    done: usize,
    total: usize,
    good: (usize, &'static str),
    bad: (usize, &'static str),
    workers: usize,
    /// ワーカーの番号から、実行中のものと、それを始めた時。
    running: BTreeMap<usize, (String, Instant)>,
    /// 今、端末に出ている表示の行の数。
    drawn: usize,
    /// 標準エラー出力に出す、まだ改行の来ていない内容(ワーカーごと)。
    partial: HashMap<usize, Vec<u8>>,
    /// 描き終えたか。
    finished: bool,
}

impl Board {
    /// 表示を消す制御文字。
    fn clear(&mut self) -> String {
        let text = if self.drawn > 0 {
            format!("\u{1b}[{}A\r\u{1b}[J", self.drawn)
        } else {
            String::new()
        };
        self.drawn = 0;
        text
    }

    /// 表示を消して描き直す制御文字と行。
    fn redraw(&mut self) -> String {
        let mut text = self.clear();
        if self.finished {
            return text;
        }
        let now = Instant::now();
        let running: Vec<(Duration, &str)> = self
            .running
            .values()
            .map(|(what, since)| (now.duration_since(*since), what.as_str()))
            .collect();
        let frame = Frame {
            tick: self.tick,
            done: self.done,
            total: self.total,
            good: self.good,
            bad: self.bad,
            elapsed: now.duration_since(self.started),
            workers: self.workers,
            running,
        };
        let lines = frame_lines(self.paint, &frame, terminal_rows());
        // 端末の幅を超える行を折り返させない(折り返すと、戻る行の数が合わなくなる)
        text.push_str("\u{1b}[?7l");
        for line in &lines {
            text.push_str(line);
            text.push('\n');
        }
        text.push_str("\u{1b}[?7h");
        self.drawn = lines.len();
        text
    }
}

fn terminal_rows() -> usize {
    match rustix::termios::tcgetwinsize(std::io::stdout()) {
        Ok(size) if size.ws_row > 0 => usize::from(size.ws_row),
        _ => DEFAULT_ROWS,
    }
}

/// 実行中の表示。
pub struct Live {
    board: Arc<Mutex<Board>>,
    ticker: Mutex<Option<(Sender<()>, JoinHandle<()>)>>,
}

impl Live {
    /// 表示を始める。`good` と `bad` は、件数の行に出す結果の名前。
    pub fn start(paint: Paint, good: &'static str, bad: &'static str) -> Live {
        let board = Arc::new(Mutex::new(Board {
            paint,
            started: Instant::now(),
            tick: 0,
            done: 0,
            total: 0,
            good: (0, good),
            bad: (0, bad),
            workers: 0,
            running: BTreeMap::new(),
            drawn: 0,
            partial: HashMap::new(),
            finished: false,
        }));
        let (stop, stopped) = mpsc::channel::<()>();
        let ticking = Arc::clone(&board);
        // 描き直せなくても、実行は続けられる
        let ticker = std::thread::Builder::new()
            .name("ptest-live".to_owned())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(TICK) {
                    let mut board = lock(&ticking);
                    board.tick += 1;
                    let text = board.redraw();
                    write_out(&text);
                }
            })
            .ok()
            .map(|handle| (stop, handle));
        Live {
            board,
            ticker: Mutex::new(ticker),
        }
    }

    pub fn set_total(&self, total: usize) {
        lock(&self.board).total = total;
    }

    pub fn set_workers(&self, workers: usize) {
        lock(&self.board).workers = workers;
    }

    /// ワーカー `worker` が `what` を始めた。
    pub fn started(&self, worker: usize, what: String) {
        lock(&self.board)
            .running
            .insert(worker, (what, Instant::now()));
    }

    /// ワーカー `worker` が、実行していたものを終えた(件数は変えない)。
    pub fn idle(&self, worker: usize) {
        lock(&self.board).running.remove(&worker);
    }

    /// ワーカー `worker` の `what` が終わった(`None` なら、何であっても)。`good` か `bad` なら、その件数を足す。
    pub fn finished(&self, worker: Option<usize>, what: Option<&str>, good: bool, bad: bool) {
        let mut board = lock(&self.board);
        board.done += 1;
        board.good.0 += usize::from(good);
        board.bad.0 += usize::from(bad);
        if let Some(worker) = worker
            && board
                .running
                .get(&worker)
                .is_some_and(|(running, _)| what.is_none_or(|w| w == running))
        {
            board.running.remove(&worker);
        }
    }

    /// 表示の上に `text` を標準出力に出す。
    pub fn print(&self, text: &str) {
        let mut board = lock(&self.board);
        let mut out = board.clear();
        out.push_str(text);
        out.push_str(&board.redraw());
        write_out(&out);
    }

    /// 表示の上に、ワーカー `worker` の `bytes` を標準エラー出力に出す。改行の来ていない内容は、改行が来るか、
    /// 表示を終えるまで待たせる。
    pub fn print_stderr(&self, worker: usize, bytes: &[u8]) {
        let mut board = lock(&self.board);
        let partial = board.partial.entry(worker).or_default();
        partial.extend_from_slice(bytes);
        let Some(end) = partial.iter().rposition(|&b| b == b'\n') else {
            return;
        };
        let lines: Vec<u8> = partial.drain(..=end).collect();
        let clear = board.clear();
        write_out(&clear);
        let mut stderr = std::io::stderr().lock();
        let _ignored = stderr.write_all(&lines).and_then(|()| stderr.flush());
        drop(stderr);
        let text = board.redraw();
        write_out(&text);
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
        let mut board = lock(&self.board);
        board.finished = true;
        let text = board.clear();
        write_out(&text);
        let mut stderr = std::io::stderr().lock();
        for (_, bytes) in board.partial.drain() {
            let _ignored = stderr.write_all(&bytes);
        }
        let _ignored = stderr.flush();
    }
}

fn lock(board: &Mutex<Board>) -> MutexGuard<'_, Board> {
    board.lock().unwrap_or_else(PoisonError::into_inner)
}

fn write_out(text: &str) {
    if text.is_empty() {
        return;
    }
    let mut stdout = std::io::stdout().lock();
    let _ignored = stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(running: Vec<(Duration, &str)>) -> Frame<'_> {
        Frame {
            tick: 0,
            done: 10,
            total: 40,
            good: (9, "成功"),
            bad: (1, "失敗"),
            elapsed: Duration::from_millis(2_000),
            workers: running.len(),
            running,
        }
    }

    #[test]
    fn the_header_has_the_counts_the_times_and_the_workers() {
        let lines = frame_lines(Paint { color: false }, &frame(vec![]), 24);
        assert_eq!(
            lines,
            [format!(
                " ◐ 実行中 {}{} 10/40  9 成功  1 失敗  2.0s  残り約 6s  ワーカー 0",
                "━".repeat(7),
                "━".repeat(23)
            )]
        );
    }

    #[test]
    fn each_worker_has_a_line_under_the_header() {
        let running = vec![
            (Duration::from_millis(300), "T\\a"),
            (Duration::from_millis(0), "T\\b"),
        ];
        let lines = frame_lines(Paint { color: false }, &frame(running), 24);
        assert_eq!(lines[1..], ["     0.3s T\\a", "     0.0s T\\b"]);
    }

    #[test]
    fn workers_beyond_the_terminal_height_are_counted() {
        let running = vec![(Duration::ZERO, "x"); 8];
        let lines = frame_lines(Paint { color: false }, &frame(running), 6);
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[4], "     他に 5 件を実行中");
    }
}
