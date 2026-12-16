//! ptest の拡張が標準エラー出力に書く通知の読み取り。
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// ptest の拡張が計装済みのコードに差し替えなかったことの、実行全体の知らせ。全てのワーカーで共有する。
///
/// どちらも、拡張が標準エラー出力に書く行で届く。ワーカーの標準エラー出力を読むスレッドが、その行を取り除いて
/// 覚える。テストが fork した子の行も、同じ標準エラー出力に届く。
///
/// - 利用者の stream wrapper かフィルタを通して読まれ、計装されないまま実行されたファイル(`wrapper_found`)。
///   拡張は、プロセスごとに最初のファイルを書く。カバレッジが足りないことの知らせで、テストの結果には関わらない。
/// - 計装済みのコードを使えなかったこと(`unavailable_found`)。拡張は、行を書いてから、その場で php を止める。
/// - テストが php のスレッドを作ったこと(`thread_found`)。拡張は、最初のスレッドでないスレッドでリクエストが
///   始まると、プロセスごとに1回書く。そのスレッドで実行されたコードは記録に入らないことの知らせで、テストの
///   結果には関わらない。
///
/// 実行がエラーで終わるときは、止めたワーカーの標準エラー出力を読むスレッドが、知らせの行をまだ読んでいない
/// ことがある。知らせを読む前に [`Reports::settle`] で、読み終えるのを少し待つ。
#[derive(Debug, Clone, Default)]
pub struct Reports(Arc<FirstReports>);

#[derive(Debug, Default)]
struct FirstReports {
    wrapper: OnceLock<Vec<u8>>,
    unavailable: OnceLock<Vec<u8>>,
    thread: OnceLock<()>,
    /// 標準エラー出力を読み終えていないスレッドの数。
    readers: AtomicUsize,
}

/// 標準エラー出力を読むスレッドが、読み終えるまで持つもの。手放すと、読み終えたことになる。
#[derive(Debug)]
pub(crate) struct Reading(Reports);

impl Drop for Reading {
    fn drop(&mut self) {
        (self.0).0.readers.fetch_sub(1, Ordering::SeqCst);
    }
}

/// [`Reports::settle`] が待つ上限。ワーカーが終わった後に出力を読み終えるのを待つのと同じく、テストが残した
/// プロセスがパイプを持っていて読み終わらなくても、過ぎたら待たずに進む。
const SETTLE_WAIT: Duration = Duration::from_millis(200);
/// 読み終えたかを確かめる間隔。
const SETTLE_PAUSE: Duration = Duration::from_millis(5);

impl PartialEq for Reports {
    fn eq(&self, other: &Reports) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Reports {}

impl Reports {
    /// wrapper かフィルタを通して読まれたファイル(元の実体のパス)を覚える(最初のものだけ)。
    pub fn wrapper_found(&self, path: Vec<u8>) {
        let _ = self.0.wrapper.set(path);
    }

    /// 計装済みのコードを使えなかったことの説明を覚える(最初のものだけ)。
    pub fn unavailable_found(&self, message: Vec<u8>) {
        let _ = self.0.unavailable.set(message);
    }

    /// テストが php のスレッドを作ったことを覚える。
    pub fn thread_found(&self) {
        let _ = self.0.thread.set(());
    }

    /// ワーカーの標準エラー出力を読み始める。読み終えたら、返したものを手放す。
    pub(crate) fn reading(&self) -> Reading {
        self.0.readers.fetch_add(1, Ordering::SeqCst);
        Reading(self.clone())
    }

    /// 標準エラー出力を読むスレッドが全て読み終えるのを、少しだけ待つ。
    pub fn settle(&self) {
        self.settle_within(SETTLE_WAIT);
    }

    /// 標準エラー出力を読むスレッドが全て読み終えるのを、`limit` の間まで待つ。
    fn settle_within(&self, limit: Duration) {
        let started = std::time::Instant::now();
        while self.0.readers.load(Ordering::SeqCst) != 0 {
            if started.elapsed() >= limit {
                return;
            }
            std::thread::sleep(SETTLE_PAUSE);
        }
    }

    /// テストが php のスレッドを作ったか。
    pub fn thread(&self) -> bool {
        self.0.thread.get().is_some()
    }

    /// 計装済みのコードを使えなかったことが分かっていれば、その説明。
    pub fn unavailable(&self) -> Option<Vec<u8>> {
        self.0.unavailable.get().cloned()
    }

    /// wrapper かフィルタを通して読まれたファイルがあれば、最初に届いたもの(元の実体のパス)。
    pub fn wrapper(&self) -> Option<Vec<u8>> {
        self.0.wrapper.get().cloned()
    }
}

/// 計装済みのコードを使えなかったときに、拡張が php を止める前に標準エラー出力に書く行の始まり。行は
/// `<始まり><理由> <パスのバイト数>:<パス>\n` である。
const MARK: &[u8] = b"ptest-extension: ";

/// 拡張が標準エラー出力に書いた行の知らせ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// 計装済みのコードを使えなかったので、拡張が php を止めた。説明。
    Unavailable(Vec<u8>),
    /// 利用者の stream wrapper かフィルタを通して読まれた(そのプロセスで初めての)ファイルの元の実体のパス。
    Wrapper(Vec<u8>),
    /// 最初のスレッドでないスレッドで、php のリクエストが始まった(そのプロセスで初めて)。行は `thread 0:\n`。
    Thread,
}

/// テストが php のスレッドを作ったときに、実行ごとに1回、標準エラー出力に出す行。
pub const THREAD_LINE: &str = "ptest: a test created a PHP thread. Code executed outside the initial thread is excluded from coverage and mutant evaluation.\n";

/// 拡張が php を止めたときの fatal error の説明の始まり(`<始まり><パス> cannot be used (<理由>)...`)。
const FATAL: &[u8] = b"ptest: the instrumented code of ";

/// ワーカーの標準エラー出力から、拡張が書いた行を取り除き、その内容を取り出すもの。行は読み取りの区切りを
/// またいで届くことがあるので、行の初めから始まって、拡張の行の始まりに合う終わりの部分だけは、次の読み取り
/// まで持っておく(行の途中のものは、すぐに渡す)。
#[derive(Debug)]
pub struct MarkFilter {
    pending: Vec<u8>,
    /// これまでに渡したものが、行の終わりで終わっているか(`pending` の前の位置が、行の初めか)。
    line_start: bool,
}

impl Default for MarkFilter {
    fn default() -> MarkFilter {
        MarkFilter {
            pending: Vec::new(),
            line_start: true,
        }
    }
}

impl MarkFilter {
    /// `bytes` を足し、渡してよい部分と、見つけた行の説明を返す。
    pub fn feed(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<Found>) {
        let mut data = std::mem::take(&mut self.pending);
        data.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut found = Vec::new();
        let mut at = 0;
        loop {
            let Some(start) = data[at..]
                .windows(MARK.len())
                .position(|w| w == MARK)
                .map(|p| at + p)
            else {
                // 行の初めから始まる終わりの部分が、拡張の行の始まりに合えば持っておく
                let line_start = |p: usize| {
                    if p == 0 {
                        self.line_start
                    } else {
                        data[p - 1] == b'\n'
                    }
                };
                let keep = (1..MARK.len())
                    .rev()
                    .find(|&n| {
                        data.len() - at >= n
                            && data[data.len() - n..] == MARK[..n]
                            && line_start(data.len() - n)
                    })
                    .unwrap_or(0);
                out.extend_from_slice(&data[at..data.len() - keep]);
                self.pending = data[data.len() - keep..].to_vec();
                self.note_line_start(&data, data.len() - keep);
                return (out, found);
            };
            out.extend_from_slice(&data[at..start]);
            match parse_mark(&data[start + MARK.len()..]) {
                Mark::Complete { found: one, length } => {
                    found.push(one);
                    at = start + MARK.len() + length;
                }
                Mark::Incomplete if data.len() - start <= MAX_MARK => {
                    self.pending = data[start..].to_vec();
                    self.note_line_start(&data, start);
                    return (out, found);
                }
                Mark::Incomplete | Mark::Invalid => {
                    out.extend_from_slice(MARK);
                    at = start + MARK.len();
                }
            }
        }
    }

    /// 持っておいた部分の前の位置(`data` の `held`)が、行の初めかを覚える。
    fn note_line_start(&mut self, data: &[u8], held: usize) {
        self.line_start = if held == 0 {
            self.line_start
        } else {
            data[held - 1] == b'\n'
        };
    }

    /// 持っておいた残りを返す(出力が終わったとき)。
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }
}

/// 拡張が書く行の長さの上限(パスの長さの上限と、理由と長さの分)。
const MAX_MARK: usize = 4096 + 128;

enum Mark {
    /// 行が全て届いた。`length` は始まりの後の行の長さ。
    Complete {
        found: Found,
        length: usize,
    },
    Incomplete,
    Invalid,
}

/// 拡張が書いた行の、始まりの後(`unavailable <理由> <長さ>:<パス>\n`、`wrapper <長さ>:<パス>\n`、
/// `thread 0:\n`)を読む。
fn parse_mark(rest: &[u8]) -> Mark {
    let mut at = 0;
    let mut word = || -> Option<Option<Vec<u8>>> {
        let Some(space) = rest[at..].iter().take(16).position(|&b| b == b' ') else {
            return if rest.len() - at < 16 {
                Some(None)
            } else {
                None
            };
        };
        let word = rest[at..at + space].to_vec();
        if word.is_empty() || !word.iter().all(u8::is_ascii_lowercase) {
            return None;
        }
        at += space + 1;
        Some(Some(word))
    };
    let kind = match word() {
        None => return Mark::Invalid,
        Some(None) => return Mark::Incomplete,
        Some(Some(kind)) => kind,
    };
    let reason = match kind.as_slice() {
        b"wrapper" | b"thread" => None,
        b"unavailable" => match word() {
            None => return Mark::Invalid,
            Some(None) => return Mark::Incomplete,
            Some(Some(reason)) => Some(reason),
        },
        _ => return Mark::Invalid,
    };
    let after = &rest[at..];
    let Some(colon) = after.iter().take(12).position(|&b| b == b':') else {
        return if after.iter().all(u8::is_ascii_digit) && after.len() < 12 {
            Mark::Incomplete
        } else {
            Mark::Invalid
        };
    };
    let Some(length) = std::str::from_utf8(&after[..colon])
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
    else {
        return Mark::Invalid;
    };
    let path_start = at + colon + 1;
    let Some(path) = rest.get(path_start..path_start + length) else {
        return Mark::Incomplete;
    };
    match rest.get(path_start + length) {
        None => Mark::Incomplete,
        Some(b'\n') => {
            let found = match reason {
                None if kind == b"thread" => Found::Thread,
                None => Found::Wrapper(path.to_vec()),
                Some(reason) => {
                    let mut report = reason;
                    report.push(0);
                    report.extend_from_slice(path);
                    Found::Unavailable(unavailable_message(&report))
                }
            };
            Mark::Complete {
                found,
                length: path_start + length + 1,
            }
        }
        Some(_) => Mark::Invalid,
    }
}

/// php が読み込みの fatal error として出した説明 `message` が、拡張が php を止めたときのものなら、その説明。
pub fn unavailable_in_fatal(message: &[u8]) -> Option<Vec<u8>> {
    let at = message.windows(FATAL.len()).position(|w| w == FATAL)?;
    let rest = &message[at + FATAL.len()..];
    let end = rest.windows(17).position(|w| w == b" cannot be used (")?;
    let reason_start = end + 17;
    let reason_end = reason_start + rest[reason_start..].iter().position(|&b| b == b')')?;
    let mut report = rest[reason_start..reason_end].to_vec();
    report.push(0);
    report.extend_from_slice(&rest[..end]);
    Some(unavailable_message(&report))
}

/// 理由と NUL の後に元のファイルのパスを並べたもののうち、パス。
fn path_of(report: &[u8]) -> &[u8] {
    report
        .iter()
        .position(|&b| b == 0)
        .map_or(report, |at| &report[at + 1..])
}

/// 計装済みのコードを読めなかった(理由が `unreadable`)か、内容が違った(`mismatch`)ときの説明。
fn unavailable_message(report: &[u8]) -> Vec<u8> {
    let what = if report.starts_with(b"mismatch\0") {
        "differs from what ptest wrote (modified or corrupted during the run)"
    } else {
        "cannot be read (deleted or corrupted during the run)"
    };
    let mut message = "Instrumented code for ".as_bytes().to_vec();
    message.extend_from_slice(path_of(report));
    message.extend_from_slice(format!(" {what}").as_bytes());
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workers_share_the_first_report_of_each_kind_only_within_a_run() {
        let run = Reports::default();
        let worker = run.clone();
        worker.wrapper_found(b"a".to_vec());
        run.wrapper_found(b"b".to_vec());
        run.unavailable_found(b"first".to_vec());
        worker.unavailable_found(b"later".to_vec());

        assert_eq!(run.wrapper().as_deref(), Some(b"a".as_slice()));
        assert_eq!(worker.unavailable().as_deref(), Some(b"first".as_slice()));
        let next = Reports::default();
        assert_eq!(next.wrapper(), None);
        assert_eq!(next.unavailable(), None);
    }

    #[test]
    fn lines_of_the_extension_are_taken_out_of_stderr_whatever_the_path_contains_and_however_it_is_split()
     {
        let text: &[u8] = b"before\nptest-extension: unavailable mismatch 12:/a b\nc:d.php\nafter ptest-extension: x\n";
        let expected_message = "Instrumented code for /a b\nc:d.php differs from what ptest wrote (modified or corrupted during the run)";
        for split in 0..=text.len() {
            let mut filter = MarkFilter::default();
            let (mut out, mut found) = filter.feed(&text[..split]);
            let (more, more_found) = filter.feed(&text[split..]);
            out.extend(more);
            found.extend(more_found);
            out.extend(filter.finish());

            assert_eq!(
                String::from_utf8(out).unwrap(),
                "before\nafter ptest-extension: x\n",
                "{split}"
            );
            assert_eq!(found.len(), 1, "{split}");
            assert_eq!(
                found[0],
                Found::Unavailable(expected_message.as_bytes().to_vec())
            );
        }
    }

    #[test]
    fn line_of_the_extension_for_a_read_through_a_wrapper_gives_the_file() {
        let mut filter = MarkFilter::default();

        let (out, found) = filter.feed(b"a\nptest-extension: wrapper 6:/x.php\nb");

        assert_eq!(out, b"a\nb");
        assert_eq!(found, vec![Found::Wrapper(b"/x.php".to_vec())]);
    }

    #[test]
    fn line_of_the_extension_for_a_thread_is_recognised() {
        let mut filter = MarkFilter::default();

        let (out, found) = filter.feed(b"a\nptest-extension: thread 0:\nb");

        assert_eq!(out, b"a\nb");
        assert_eq!(found, vec![Found::Thread]);
    }

    #[test]
    fn thread_is_remembered_for_every_worker_of_the_run() {
        let run = Reports::default();
        let worker = run.clone();

        worker.thread_found();
        worker.thread_found();

        assert!(run.thread());
        assert!(!Reports::default().thread());
    }

    #[test]
    fn settling_waits_for_a_reader_that_is_still_reading() {
        let run = Reports::default();
        let worker = run.clone();
        let reading = worker.reading();

        let reader = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            worker.thread_found();
            drop(reading);
        });
        run.settle_within(std::time::Duration::from_secs(60));

        assert!(run.thread());
        reader.join().expect("読み手のスレッドが終わる");
    }

    #[test]
    fn settling_gives_up_on_a_reader_that_does_not_end() {
        let run = Reports::default();
        let _reading = run.reading();
        let started = std::time::Instant::now();

        run.settle();

        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(!run.thread());
    }

    #[test]
    fn output_that_only_ends_like_the_start_of_a_line_of_the_extension_mid_line_is_passed_at_once()
    {
        let mut filter = MarkFilter::default();

        let (out, found) = filter.feed(b"waiting to stop");

        assert_eq!(out, b"waiting to stop");
        assert!(found.is_empty());
        assert_eq!(filter.finish(), b"");
    }

    #[test]
    fn output_that_ends_with_the_start_of_a_line_of_the_extension_at_a_line_start_is_held() {
        let mut filter = MarkFilter::default();

        let (out, _) = filter.feed(b"one\nptest-ext");

        assert_eq!(out, b"one\n");
        assert_eq!(filter.finish(), b"ptest-ext");
    }

    #[test]
    fn start_of_a_line_of_the_extension_is_held_only_after_a_line_end_from_an_earlier_read() {
        let mut filter = MarkFilter::default();

        let (first, _) = filter.feed(b"partial");
        let (second, _) = filter.feed(b" ptest-ext");
        let (third, _) = filter.feed(b"\n");
        let (fourth, _) = filter.feed(b"ptest-ext");

        assert_eq!(first, b"partial");
        assert_eq!(second, b" ptest-ext");
        assert_eq!(third, b"\n");
        assert_eq!(fourth, b"");
        assert_eq!(filter.finish(), b"ptest-ext");
    }

    #[test]
    fn line_of_the_extension_split_across_three_reads_is_recognised() {
        let mut filter = MarkFilter::default();
        let (mut out, mut found) = filter.feed(b"a\nptest-ext");
        for part in [&b"ension: unavailable unread"[..], b"able 4:/a.p\nb\n"] {
            let (more, more_found) = filter.feed(part);
            out.extend(more);
            found.extend(more_found);
        }

        assert_eq!(out, b"a\nb\n");
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn line_that_only_resembles_a_line_of_the_extension_is_passed_unchanged() {
        let text: &[u8] =
            b"ptest-extension: unavailable Not a line\nptest-extension: unavailable x 99:/a\n";
        let mut filter = MarkFilter::default();

        let (mut out, found) = filter.feed(text);
        out.extend(filter.finish());

        assert_eq!(out, text);
        assert!(found.is_empty());
    }

    #[test]
    fn fatal_error_of_the_extension_is_told_from_other_fatal_errors() {
        let message = b"Fatal error: ptest: the instrumented code of /p/src/a.php cannot be used (unreadable); php is stopped";

        assert_eq!(
            String::from_utf8(unavailable_in_fatal(message).unwrap()).unwrap(),
            "Instrumented code for /p/src/a.php cannot be read (deleted or corrupted during the run)"
        );
        assert_eq!(
            unavailable_in_fatal(b"Fatal error: Cannot redeclare f()"),
            None
        );
    }
}
