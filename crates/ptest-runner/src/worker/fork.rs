//! 親への fork・回収の指示と、子の接続からの期限付きの読み取り。
use super::{Listener, Worker, WorkerError, new_token};
use crate::protocol::{ChildRequest, Command, RecordWait, Reply, asks_to_read_stdout};
use crate::share::WaitingDeadline;
use crate::wire::read_message;
use std::io::{self, BufReader, Read};
use std::net::TcpStream;
use std::time::{Duration, Instant};

impl Worker {
    /// `ptest mutate` の親に、`child` のテストを実行する子を fork させ、mutant `mutant`(0 なら無し)を有効に
    /// して実行させる。子の返事は、子が `listener` に開く自分の接続で受け取る。`limits` は、テスト1件ごとの
    /// 上限時間(`child` のテストの順)。指示を送ってから `limits[0]` を過ぎても最初の結果が届かなければ、本体が
    /// 子を止める。結果が届くたびに、次のテストの上限を数え始める(最後のテストの結果の後は、最後のテストの
    /// 上限で終わりを待つ)。子が終わった後に、親に回収させる
    /// (回収するまで子の pid は手放されないので、止めるシグナルが別のプロセスに届かない)。親が fork と回収の
    /// 返事をそれぞれ `answer` までに返さなければ、親を止め、親とのやり取りが続けられないものとして扱う。
    ///
    /// 子が接続したら、その接続を `connected` に渡す(子に終わりを指示できるように)。
    pub fn fork_run(
        &mut self,
        listener: &Listener,
        mutant: u64,
        child: &ChildRequest,
        limits: &[Duration],
        answer: Duration,
        connected: &dyn Fn(&TcpStream),
    ) -> Result<ForkRun, ForkError> {
        let token = new_token();
        let expected = listener.expect(token.clone().into_bytes());
        let started = Instant::now();
        let first = limits.first().copied().unwrap_or_default();
        let deadline = started + first;
        self.send(&Command::Fork {
            token,
            mutant,
            child: child.clone(),
        })
        .map_err(ForkError::Worker)?;
        let pid = match self.answer_within(answer).map_err(ForkError::Worker)? {
            Reply::Forked { pid } => pid,
            Reply::ForkFailed { errno } => return Err(ForkError::ForkFailed(errno)),
            other => return Err(ForkError::Unexpected(Box::new(other))),
        };
        let mut replies = Vec::new();
        let mut arrivals = Vec::new();
        // 子が接続する前に終わったら、接続は届かない。上限まで待ったら、上限を過ぎたものとして扱う
        let talk = match expected.wait(&mut || Ok(Instant::now() >= deadline)) {
            Ok(Some(stream)) => {
                connected(&stream);
                let mut received = Received {
                    started,
                    replies: &mut replies,
                    arrivals: &mut arrivals,
                };
                self.talk_to_child(stream, deadline, limits, &mut received)
            }
            Ok(None) => ChildTalk::TimedOut,
            Err(error) => {
                kill_process(pid);
                return Err(ForkError::Listener(error));
            }
        };
        let elapsed = started.elapsed();
        // 接続を閉じた子も、動き続けていることがある。親が回収を待ち続けないよう、終わりを返さなかった子は
        // 全て止める(既に終わっていた子の終わり方は、止めても変わらない)
        if talk != ChildTalk::Done {
            kill_process(pid);
        }
        let status = self
            .send(&Command::Reap)
            .and_then(|()| self.answer_within(answer));
        let (exited, signal) = match status {
            Ok(Reply::Reaped { exited, signal }) => (exited, signal),
            Ok(Reply::WaitFailed { errno }) => return Err(ForkError::WaitFailed(errno)),
            Ok(other) => return Err(ForkError::Unexpected(Box::new(other))),
            Err(error) => return Err(ForkError::Worker(error)),
        };
        let end = match talk {
            ChildTalk::Done => ChildEnd::Done,
            // 上限を過ぎたと決めた後、止めるまでの間に子が自分で終わっても、上限を過ぎたことは変わらない
            ChildTalk::TimedOut => ChildEnd::TimedOut {
                output: self.crash_output(),
            },
            ChildTalk::Closed | ChildTalk::Unreadable => ChildEnd::Crashed {
                exited,
                signal,
                output: self.crash_output(),
            },
        };
        Ok(ForkRun {
            replies,
            arrivals,
            end,
            elapsed,
        })
    }

    /// 親の次の返事を、今から `bound` の間だけ待つ。過ぎたら親を止める。
    fn answer_within(&mut self, bound: Duration) -> Result<Reply, WorkerError> {
        self.set_deadline(Instant::now().checked_add(bound));
        let reply = self.receive_message();
        self.set_deadline(None);
        reply
    }

    /// 子の接続から、`Done` か、接続が切れるか、`deadline` を過ぎるまで読む。返事は `received` に足す。
    /// `limits` が空でなければ、`Result` が届くたびに、`deadline` を、その時から次のテストの上限(`limits` の
    /// 次の要素。無ければ最後の要素)の後にする。`Cases` が届いたら、同じテストの上限を、その時から数え直す。
    fn talk_to_child(
        &mut self,
        stream: TcpStream,
        mut deadline: Instant,
        limits: &[Duration],
        received: &mut Received<'_>,
    ) -> ChildTalk {
        let mut reader = BufReader::new(stream);
        let mut results = 0;
        let mut waiting = WaitingDeadline::default();
        loop {
            let mut timed = Deadlined {
                reader: &mut reader,
                deadline,
                timed_out: false,
            };
            let value = match read_message(&mut timed) {
                Ok(Some(value)) => value,
                Ok(None) => return ChildTalk::Closed,
                Err(_) if timed.timed_out => return ChildTalk::TimedOut,
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    return ChildTalk::Unreadable;
                }
                Err(_) => return ChildTalk::Closed,
            };
            self.process.stdout.active();
            if let Some(message) = RecordWait::from_value(&value) {
                deadline = waiting.after(message, deadline, Instant::now(), self.record_wait);
                continue;
            }
            if asks_to_read_stdout(&value) {
                self.read_requests += 1;
                self.process.stdout.lock().read_available();
                continue;
            }
            let Ok(mut reply) = Reply::from_value(&value) else {
                return ChildTalk::Unreadable;
            };
            match &mut reply {
                Reply::Done => return ChildTalk::Done,
                Reply::Trial { outputs, .. } => {
                    self.process.stdout.lock().splitter.skip(*outputs);
                    continue;
                }
                // `ptest mutate` では縮小しないので届かない。届いても、その出力の数だけ捨てて続ける
                Reply::Counterexample(result) => {
                    let outputs = result.outputs.unwrap_or(0);
                    self.process.stdout.lock().splitter.skip(outputs);
                    continue;
                }
                Reply::Result(result) | Reply::Collected(result) => {
                    if let Some(outputs) = result.outputs {
                        self.process
                            .stdout
                            .lock()
                            .splitter
                            .skip(outputs.saturating_sub(1));
                    }
                    let output = match self.process.stdout.result_output() {
                        Some(output) => output,
                        None => self.process.stdout.lock().splitter.take_unfinished(),
                    };
                    if !result.failures.is_empty() {
                        result.output = output;
                    }
                }
                _ => {}
            }
            // 最後のテストの後の回収は、最後のテストの上限の中で行う。`#[CasesFrom]` の関数の後の組には、
            // 関数とは別に、同じテストの上限を数え始める(`ptest run` と同じ。組の一覧を返すのは、組の一覧を
            // まだ知らない子だけである)
            let restarts = match reply {
                Reply::Result(_) => {
                    results += 1;
                    true
                }
                Reply::Cases { .. } => true,
                _ => false,
            };
            if restarts && let Some(next) = limits.get(results).or(limits.last()) {
                deadline = Instant::now() + *next;
            }
            received.replies.push(reply);
            received.arrivals.push(received.started.elapsed());
        }
    }
}

/// 子から受け取っている返事と、それぞれが届いた時(fork を指示してからの時間)。
struct Received<'r> {
    started: Instant,
    replies: &'r mut Vec<Reply>,
    arrivals: &'r mut Vec<Duration>,
}

/// [`Worker::fork_run`] で、子1つが実行した結果。
#[derive(Debug)]
pub struct ForkRun {
    /// 子が返した組の一覧、テストの結果、通知(届いた順)。
    pub replies: Vec<Reply>,
    /// `replies` のそれぞれが届いた時(fork を指示してからの時間)。
    pub arrivals: Vec<Duration>,
    pub end: ChildEnd,
    /// fork を指示してから、子が終わりを返すか、本体が止めるまでの時間。
    pub elapsed: Duration,
}

/// 子の終わり方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildEnd {
    /// 全ての返事を返した。
    Done,
    /// 上限時間を過ぎたので、本体が止めた。`output` は、結果の届かなかったテストの出力。
    TimedOut { output: Vec<u8> },
    /// 全ての返事を返さずに終わった。`exited` は終了コード、`signal` は止めたシグナル。
    Crashed {
        exited: Option<i64>,
        signal: Option<i64>,
        output: Vec<u8>,
    },
}

/// 子の fork か回収が続けられなかった。
#[derive(Debug)]
pub enum ForkError {
    /// 親とのやり取りが続けられない(親が止まったなど)。
    Worker(WorkerError),
    /// 親が fork できなかった。値は errno。
    ForkFailed(i64),
    /// 親が子を回収できなかった。値は errno。
    WaitFailed(i64),
    /// 親が予期しない返事をした。
    Unexpected(Box<Reply>),
    /// 子の接続を待てなかった(本体の待ち受けの失敗)。子は止めた。
    Listener(io::Error),
}

/// 子の接続から読んで、どう終わったか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChildTalk {
    Done,
    Closed,
    TimedOut,
    Unreadable,
}

/// プロセス `pid` に SIGKILL を送る。届かなくても(既に終わっているなど)何もしない。
fn kill_process(pid: i64) {
    if let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ignored = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
}

/// 子の返事を、`deadline` まで読む。読むたびと、接続の読み取りの上限時間(`POLL_INTERVAL`)ごとに、過ぎたかを
/// 確かめる(出力を書き続ける子からは読むものが届き続け、読み取りが待たずに戻り続けるため)。
struct Deadlined<'a> {
    reader: &'a mut BufReader<TcpStream>,
    deadline: Instant,
    timed_out: bool,
}

impl Read for Deadlined<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if Instant::now() >= self.deadline {
                self.timed_out = true;
                return Err(io::ErrorKind::TimedOut.into());
            }
            match self.reader.read(buf) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                result => return result,
            }
        }
    }
}
