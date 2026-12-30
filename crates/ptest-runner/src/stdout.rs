//! ワーカーの標準出力を、区切りで、テストの出力とテストの外の出力に分ける。
//!
//! ワーカーは、テスト1件(組1つ)を始める直前に開始の区切りを、終えた直後に終わりの区切りを、
//! 標準出力に書く。テスト関数の指示を受け取ってから、テストの外の処理(組の値を作る、
//! `#[CasesFrom]` の関数を呼ぶ)を始める前には、受け取りの区切りを書く。PBT のテストで、結果に
//! 使わないと決まった試行や縮小の候補の出力の後には、捨てる区切りを、縮小で反例を採った候補の出力の
//! 後には、それより前の出力を捨てる区切りを書く。区切りは
//! `\0ptest:<乱数>:<種類>\n` の形で、乱数はワーカーごとに本体が決める。

use std::collections::VecDeque;

/// テスト1件の出力の上限(バイト)。
pub const OUTPUT_LIMIT: usize = 1024 * 1024;

/// 区切りの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Start,
    End,
    Received,
    Drop,
    DropEarlier,
}

/// 区切りの、乱数の後の部分。
const MARKS: [(Mark, &[u8]); 5] = [
    (Mark::Start, b"start\n"),
    (Mark::End, b"end\n"),
    (Mark::Received, b"received\n"),
    (Mark::Drop, b"drop\n"),
    (Mark::DropEarlier, b"drop-earlier\n"),
];

/// ワーカーの標準出力を読んだ順に受け取り、テストの出力を取り出す。
pub struct Splitter {
    /// 区切りの種類ごとの、区切りのバイト列。
    separators: Vec<(Mark, Vec<u8>)>,
    /// 区切りの途中かもしれないので、まだ渡していない末尾。
    pending: Vec<u8>,
    /// 開始の区切りの後、終わりの区切りがまだ届いていないテストの出力。
    current: Option<Limited>,
    /// 終わりの区切りまで届いて、まだ取り出されていないテストの出力。届いた順。
    finished: VecDeque<Vec<u8>>,
    /// 最後に `instructed` を呼んだ後に、区切りが届いたか。
    received: bool,
    /// これから終わりの区切りまで届くテストの出力のうち、取っておかずに捨てる数。
    skipping: usize,
    /// 最後に終わりの区切りまで届いたテストの出力を、`finished` の末尾に置いたか。
    last_kept: bool,
}

impl Splitter {
    /// 乱数 `nonce` の区切りで分ける。
    pub fn new(nonce: &str) -> Splitter {
        let separators = MARKS
            .iter()
            .map(|(mark, tail)| {
                let mut separator = format!("\0ptest:{nonce}:").into_bytes();
                separator.extend_from_slice(tail);
                (*mark, separator)
            })
            .collect();
        Splitter {
            separators,
            pending: Vec::new(),
            current: None,
            finished: VecDeque::new(),
            received: false,
            skipping: 0,
            last_kept: false,
        }
    }

    /// 読んだ `bytes` を受け取る。テストの外の出力は `outside` に渡す。
    pub fn feed(&mut self, bytes: &[u8], outside: &mut dyn FnMut(&[u8])) {
        let joined;
        let data = if self.pending.is_empty() {
            bytes
        } else {
            let mut held = std::mem::take(&mut self.pending);
            held.extend_from_slice(bytes);
            joined = held;
            &joined[..]
        };
        // `from` から先は、まだ渡していない
        let mut from = 0;
        let mut at = 0;
        while let Some(offset) = data[at..].iter().position(|&b| b == 0) {
            let candidate = at + offset;
            match self.separator_at(&data[candidate..]) {
                Found::Separator(mark, length) => {
                    self.emit(&data[from..candidate], outside);
                    self.mark(mark);
                    at = candidate + length;
                    from = at;
                }
                Found::Partial => {
                    self.emit(&data[from..candidate], outside);
                    self.pending = data[candidate..].to_vec();
                    return;
                }
                // 0 が続くときは、区切りが始まりうるのは続きの最後の 0 だけなので、そこまで飛ばす
                Found::Nothing => {
                    at = candidate
                        + data[candidate + 1..]
                            .iter()
                            .take_while(|&&b| b == 0)
                            .count()
                            .max(1);
                }
            }
        }
        self.emit(&data[from..], outside);
    }

    /// 標準出力が閉じた。区切りの途中かもしれずに取っておいた分も渡す。
    pub fn close(&mut self, outside: &mut dyn FnMut(&[u8])) {
        let held = std::mem::take(&mut self.pending);
        self.emit(&held, outside);
    }

    /// テスト関数の実行を指示した。
    pub fn instructed(&mut self) {
        self.received = false;
    }

    /// 最後に `instructed` を呼んだ後に、区切りが届いたか(ワーカーが指示を受け取ったか)。
    pub fn received(&self) -> bool {
        self.received
    }

    /// 終わりの区切りまで届いた(まだ届いていなければ、これから届く)テストの出力を、古いものから `count` 個
    /// 捨てる。PBT のテストの、結果に使わない試行の出力。
    pub fn skip(&mut self, count: usize) {
        // 数は形の崩れたワーカーの返事からも来るので、溢れさせない
        self.skipping = self.skipping.saturating_add(count);
        while self.skipping > 0 && self.finished.pop_front().is_some() {
            self.skipping -= 1;
        }
    }

    /// 捨てると言われたテストの出力が、全て終わりの区切りまで届いて捨て終わったか。
    pub fn skipped_all(&self) -> bool {
        self.skipping == 0
    }

    /// 終わりの区切りまで届いたテストの出力のうち、最も古いもの。
    pub fn take_finished(&mut self) -> Option<Vec<u8>> {
        self.finished.pop_front()
    }

    /// 結果の届かなかったテストの出力: 終わりの区切りまで届いたものがあればそれ、無ければ、開始の
    /// 区切りの後に届いた分。まだ捨てていない数は、次のテストに持ち越さない。
    pub fn take_unfinished(&mut self) -> Vec<u8> {
        self.skipping = 0;
        match self.finished.pop_front() {
            Some(output) => output,
            None => {
                let Some(mut current) = self.current.take() else {
                    return Vec::new();
                };
                // fork した子が終了しても親のパイプは閉じない。区切りにならなかった末尾もこの子の出力。
                current.push(&self.pending);
                self.pending.clear();
                current.finish()
            }
        }
    }

    /// `rest`(0 のバイトで始まる)の先頭が区切りか。
    fn separator_at(&self, rest: &[u8]) -> Found {
        // 区切りは `\0p` で始まる。0 のバイトが続く出力(`/dev/zero` など)では、0 のたびに全ての区切りと
        // 比べると、1 バイトごとに比べることになり遅い
        if rest.get(1).is_some_and(|&next| next != b'p') {
            return Found::Nothing;
        }
        let mut partial = false;
        for (mark, separator) in &self.separators {
            if rest.starts_with(separator) {
                return Found::Separator(*mark, separator.len());
            }
            partial |= rest.len() < separator.len() && separator.starts_with(rest);
        }
        if partial {
            Found::Partial
        } else {
            Found::Nothing
        }
    }

    fn emit(&mut self, bytes: &[u8], outside: &mut dyn FnMut(&[u8])) {
        if bytes.is_empty() {
            return;
        }
        match &mut self.current {
            Some(current) => current.push(bytes),
            None => outside(bytes),
        }
    }

    fn mark(&mut self, mark: Mark) {
        self.received = true;
        match mark {
            // 終わりの区切りの無いテストがあれば、その出力は捨てる(区切りを偽るテストは防がない)
            Mark::Start => self.current = Some(Limited::new()),
            Mark::End => {
                if let Some(current) = self.current.take() {
                    self.last_kept = self.skipping == 0;
                    if self.skipping > 0 {
                        self.skipping -= 1;
                    } else {
                        self.finished.push_back(current.finish());
                    }
                }
            }
            // 結果に使わないと決まった出力を手放す。ワーカーが知らせる出力の数には入っているので、数えられる
            // ように空にして残す(縮小の候補が多いと、本体が知らせを読むまでに出力が溜まる)。捨てるのは、
            // 最後に終わったテストの出力か、それより前の全て
            Mark::Drop => {
                if self.last_kept
                    && let Some(last) = self.finished.back_mut()
                {
                    *last = Vec::new();
                }
                self.last_kept = false;
            }
            Mark::DropEarlier => {
                // 最後の出力を取り出し済みなら、それより前も取り出し済みで、`finished` は空
                let earlier = self
                    .finished
                    .len()
                    .saturating_sub(usize::from(self.last_kept));
                for output in self.finished.iter_mut().take(earlier) {
                    *output = Vec::new();
                }
            }
            Mark::Received => {}
        }
    }
}

/// 0 のバイトの位置から始まるもの。
enum Found {
    /// 区切りと、その長さ。
    Separator(Mark, usize),
    /// 区切りの途中で、読んだ分が終わっている。
    Partial,
    Nothing,
}

/// 上限を超えたら、先頭と末尾を同じ量ずつ残し、間を省くテストの出力。上限を超えた分は持たない。
struct Limited {
    /// 先頭の `HALF + 1` バイトまで(最後の1バイトは、切れ目が文字の途中かを見るため)。
    head: Vec<u8>,
    /// `head` より後の、最後の `HALF` バイトまで。
    tail: VecDeque<u8>,
    /// 書かれたバイト数。
    total: usize,
}

/// 先頭と末尾に残す量。
const HALF: usize = OUTPUT_LIMIT / 2;

/// UTF-8 の文字の長さの上限。
const CHAR_MAX: usize = 4;

impl Limited {
    fn new() -> Limited {
        Limited {
            head: Vec::new(),
            tail: VecDeque::new(),
            total: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len();
        let room = (HALF + 1).saturating_sub(self.head.len()).min(bytes.len());
        self.head.extend_from_slice(&bytes[..room]);
        let rest = &bytes[room..];
        // 末尾に入らない分は、受け取るときに捨てる
        let rest = &rest[rest.len().saturating_sub(HALF)..];
        self.tail.extend(rest);
        let excess = self.tail.len().saturating_sub(HALF);
        self.tail.drain(..excess);
    }

    fn finish(self) -> Vec<u8> {
        let Limited {
            mut head,
            tail,
            total,
        } = self;
        if total <= OUTPUT_LIMIT {
            head.extend(tail);
            return head;
        }
        // 切れ目の次のバイトが文字の続きなら、その文字の初めまで戻る
        let mut cut = HALF;
        while cut > HALF - (CHAR_MAX - 1) && is_continuation(head[cut]) {
            cut -= 1;
        }
        head.truncate(cut);
        // 末尾は、文字の続きのバイトを飛ばして、次の文字から残す
        let mut tail: Vec<u8> = tail.into();
        let skip = tail
            .iter()
            .take(CHAR_MAX - 1)
            .take_while(|&&b| is_continuation(b))
            .count();
        tail.drain(..skip);
        let omitted = total - head.len() - tail.len();
        head.extend_from_slice(
            format!("\n…(ptest: test output exceeded 1 MiB; omitted {omitted} bytes here)…\n")
                .as_bytes(),
        );
        head.extend(tail);
        head
    }
}

fn is_continuation(byte: u8) -> bool {
    byte & 0b1100_0000 == 0b1000_0000
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: &str = "0123abcd";

    fn separator(kind: &str) -> Vec<u8> {
        format!("\0ptest:{NONCE}:{kind}\n").into_bytes()
    }

    /// `chunks` を順に読ませ、テストの外の出力をつないで返す。
    fn feed_all(splitter: &mut Splitter, chunks: &[&[u8]]) -> Vec<u8> {
        let mut outside = Vec::new();
        for chunk in chunks {
            splitter.feed(chunk, &mut |bytes| outside.extend_from_slice(bytes));
        }
        outside
    }

    fn concat(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    #[test]
    fn bytes_between_the_start_and_the_end_are_the_output_of_the_test_and_the_rest_is_outside() {
        let mut splitter = Splitter::new(NONCE);
        let stream = concat(&[
            b"before",
            &separator("start"),
            b"in test\n",
            &separator("end"),
            b"after",
        ]);

        let outside = feed_all(&mut splitter, &[&stream]);

        assert_eq!(outside, b"beforeafter");
        assert_eq!(splitter.take_finished(), Some(b"in test\n".to_vec()));
        assert_eq!(splitter.take_finished(), None);
    }

    #[test]
    fn runs_of_zero_bytes_are_output_and_a_separator_right_after_them_is_recognized() {
        let zeros = [0u8; 100];
        let stream = concat(&[
            &separator("start"),
            &zeros,
            b"\0p\0pt\0ptest",
            &zeros,
            &separator("end"),
            &zeros,
        ]);

        // 1回で読む場合と、1バイトずつ読む場合
        for size in [stream.len(), 1] {
            let mut splitter = Splitter::new(NONCE);
            let chunks: Vec<&[u8]> = stream.chunks(size).collect();

            let mut outside = feed_all(&mut splitter, &chunks);
            // 末尾の 0 は区切りの始まりかもしれないので、閉じるまで渡されない
            splitter.close(&mut |bytes| outside.extend_from_slice(bytes));

            assert_eq!(outside, zeros, "{size}");
            assert_eq!(
                splitter.take_finished(),
                Some(concat(&[&zeros, b"\0p\0pt\0ptest", &zeros])),
                "{size}"
            );
        }
    }

    #[test]
    fn separators_split_across_reads_are_recognized_and_held_back_bytes_are_not_lost() {
        let mut splitter = Splitter::new(NONCE);
        let stream = concat(&[
            b"out\0side",
            &separator("start"),
            b"no newline",
            &separator("end"),
            b"\0",
        ]);
        // 1バイトずつ読ませる
        let chunks: Vec<&[u8]> = stream.chunks(1).collect();

        let mut outside = feed_all(&mut splitter, &chunks);
        splitter.close(&mut |bytes| outside.extend_from_slice(bytes));

        assert_eq!(outside, b"out\0side\0");
        assert_eq!(splitter.take_finished(), Some(b"no newline".to_vec()));
    }

    #[test]
    fn several_tests_finished_in_one_read_are_taken_one_by_one_in_order() {
        let mut splitter = Splitter::new(NONCE);
        let stream = concat(&[
            &separator("start"),
            b"first",
            &separator("end"),
            &separator("start"),
            &separator("end"),
            &separator("start"),
            b"third",
            &separator("end"),
        ]);

        feed_all(&mut splitter, &[&stream]);

        assert_eq!(splitter.take_finished(), Some(b"first".to_vec()));
        assert_eq!(splitter.take_finished(), Some(Vec::new()));
        assert_eq!(splitter.take_finished(), Some(b"third".to_vec()));
        assert_eq!(splitter.take_finished(), None);
    }

    #[test]
    fn separator_of_another_nonce_and_a_broken_separator_are_ordinary_bytes() {
        let mut splitter = Splitter::new(NONCE);
        let stream = concat(&[
            &separator("start"),
            b"\0ptest:other:end\n",
            b"\0ptest:",
            &separator("end"),
        ]);

        feed_all(&mut splitter, &[&stream]);

        assert_eq!(
            splitter.take_finished(),
            Some(b"\0ptest:other:end\n\0ptest:".to_vec())
        );
    }

    #[test]
    fn end_without_a_start_is_ignored() {
        let mut splitter = Splitter::new(NONCE);
        let stream = concat(&[b"a", &separator("end"), b"b"]);

        let outside = feed_all(&mut splitter, &[&stream]);

        assert_eq!(outside, b"ab");
        assert_eq!(splitter.take_finished(), None);
    }

    #[test]
    fn any_separator_after_the_instruction_shows_that_the_worker_received_it() {
        let mut splitter = Splitter::new(NONCE);
        feed_all(
            &mut splitter,
            &[&concat(&[&separator("start"), &separator("end")])],
        );

        splitter.instructed();
        let before = splitter.received();
        feed_all(&mut splitter, &[b"outside only"]);
        let without_separator = splitter.received();
        feed_all(&mut splitter, &[&separator("received")]);
        let after_received = splitter.received();
        splitter.instructed();
        feed_all(&mut splitter, &[&separator("start")]);
        let after_start = splitter.received();

        assert_eq!(
            (before, without_separator, after_received, after_start),
            (false, false, true, true)
        );
    }

    #[test]
    fn output_of_a_test_without_a_result_is_the_finished_one_or_else_what_arrived_after_its_start()
    {
        let mut finished = Splitter::new(NONCE);
        feed_all(
            &mut finished,
            &[&concat(&[&separator("start"), b"all", &separator("end")])],
        );
        let mut started = Splitter::new(NONCE);
        feed_all(&mut started, &[&concat(&[&separator("start"), b"partial"])]);
        let mut outside = Splitter::new(NONCE);
        feed_all(&mut outside, &[b"no test"]);

        assert_eq!(finished.take_unfinished(), b"all");
        assert_eq!(started.take_unfinished(), b"partial");
        assert_eq!(outside.take_unfinished(), b"");
    }

    #[test]
    fn unfinished_output_keeps_a_partial_separator_without_waiting_for_pipe_close() {
        let mut splitter = Splitter::new(NONCE);
        feed_all(&mut splitter, &[&separator("start"), b"last\0pt"]);
        assert_eq!(splitter.take_unfinished(), b"last\0pt");
        let outside = feed_all(
            &mut splitter,
            &[&separator("start"), b"next", &separator("end")],
        );
        assert!(outside.is_empty());
        assert_eq!(splitter.take_finished().unwrap(), b"next");
    }

    #[test]
    fn output_up_to_the_limit_is_kept_whole() {
        let mut limited = Limited::new();
        let bytes = vec![b'x'; OUTPUT_LIMIT];

        for chunk in bytes.chunks(1000) {
            limited.push(chunk);
        }

        assert_eq!(limited.finish(), bytes);
    }

    #[test]
    fn output_over_the_limit_keeps_the_head_and_the_tail_and_says_how_many_bytes_were_left_out() {
        let mut limited = Limited::new();
        let half = OUTPUT_LIMIT / 2;
        let mut bytes = vec![b'h'; half];
        bytes.extend(vec![b'Z'; 100]);
        bytes.extend(vec![b't'; half]);

        for chunk in bytes.chunks(4096) {
            limited.push(chunk);
        }
        let output = limited.finish();

        assert!(output.starts_with(&vec![b'h'; half]), "先頭が残っていない");
        assert!(output.ends_with(&vec![b't'; half]), "末尾が残っていない");
        assert!(!output.contains(&b'Z'));
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("omitted 100 bytes"), "{}", output.len());
    }

    #[test]
    fn output_over_the_limit_is_not_cut_inside_a_utf8_character() {
        let mut limited = Limited::new();
        // 3バイトの文字を並べると、先頭と末尾の切れ目が文字の途中に来る
        let text = "あ".repeat(OUTPUT_LIMIT / 3 + 1000);

        for chunk in text.as_bytes().chunks(7) {
            limited.push(chunk);
        }
        let output = limited.finish();

        let decoded = String::from_utf8(output).expect("UTF-8 として正しい");
        assert!(decoded.starts_with('あ') && decoded.ends_with('あ'));
        assert!(decoded.len() <= OUTPUT_LIMIT + 200, "{}", decoded.len());
    }

    #[test]
    fn output_of_a_test_is_limited() {
        let mut splitter = Splitter::new(NONCE);
        feed_all(&mut splitter, &[&separator("start")]);
        let chunk = vec![b'x'; 65536];
        for _ in 0..64 {
            feed_all(&mut splitter, &[&chunk]);
        }
        feed_all(&mut splitter, &[&separator("end")]);

        let output = splitter.take_finished().expect("終わっている");

        assert!(output.len() < OUTPUT_LIMIT + 200, "{}", output.len());
        assert!(String::from_utf8_lossy(&output).contains("bytes here"));
    }

    #[test]
    fn counts_to_skip_from_a_malformed_worker_neither_overflow_nor_swallow_the_next_test() {
        let mut splitter = Splitter::new(NONCE);
        splitter.skip(usize::MAX);
        splitter.skip(usize::MAX);
        splitter.skip(2);

        let _unfinished = splitter.take_unfinished();
        feed_all(
            &mut splitter,
            &[&concat(&[&separator("start"), b"next", &separator("end")])],
        );

        assert_eq!(splitter.take_finished(), Some(b"next".to_vec()));
    }
}
