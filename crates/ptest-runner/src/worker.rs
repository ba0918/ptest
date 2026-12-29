//! php ワーカーのプロセス1つ: 起動、接続、指示と返事のやり取り、終了。
//!
//! やり取りには、ループバックの TCP を使う。ワーカーの標準入力は空にする。標準出力は、区切りで
//! テストの出力とテストの外の出力に分け(`stdout`)、テストの出力は結果に添え、テストの外の出力は
//! 呼び出し側の `OutputSink` に渡す。標準エラー出力は、出た時点で `OutputSink` に渡す(ptest は
//! `OutputSink` に渡したものを標準エラー出力に流す)。

mod fork;
mod listener;
pub use fork::{ChildEnd, ForkError, ForkRun};
use listener::Expected;
pub use listener::Listener;

use std::collections::hash_map::RandomState;
use std::ffi::OsString;
use std::fs::File;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufReader, BufWriter, Read};
use std::net::TcpStream;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command as ProcessCommand, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::coverage::{Found, MarkFilter, Reports, unavailable_in_fatal};
use crate::library::WORKER;
use crate::protocol::{Command, ProtocolError, RecordWait, Reply, asks_to_read_stdout};
use crate::share::WaitingDeadline;
use crate::stdout::Splitter;
use crate::wire::{read_message, write_message};

/// ワーカーの標準出力と標準エラー出力に出たものの渡し先。
pub trait OutputSink: Send + Sync {
    /// `worker` 番のワーカーが出したバイト列。
    fn write(&self, worker: usize, bytes: &[u8]);
}

/// ワーカーを起動するための値。
#[derive(Clone)]
pub struct WorkerConfig {
    /// php のコマンド。
    pub php: String,
    /// プロジェクトのルート。ワーカーのカレントディレクトリにする。
    pub root: PathBuf,
    /// 書き出したライブラリのディレクトリ。
    pub library: PathBuf,
    pub output: Arc<dyn OutputSink>,
    /// ワーカーの環境変数 `XDEBUG_MODE` にする値。`None` なら、利用者の環境のままにする。
    pub xdebug_mode: Option<String>,
    /// 返事を待つ間に、ワーカーの標準出力を読むスレッド。1回の実行で1つ作り、全てのワーカーで共有する。
    pub ticker: Arc<Ticker>,
    /// 返事を待つとき、眠る前に `SPIN_LIMIT` の間スピン待ちするか。本体とワーカーの両方で
    /// スピン待ちする(ワーカーには `PTEST_SPIN` で伝える)。
    pub spin: bool,
    /// `--coverage` の実行で、php に足すもの。`--coverage` でなければ `None`。
    pub coverage: Option<CoverageProcess>,
    /// 別のプロセスのための設定(初期化の指示で渡す)。
    pub processes: Arc<crate::share::ProcessSettings>,
    /// 実行を中止した後に、新しいワーカーのプロセスを起動しないか(起動する前にも `abandon` を確かめる)。`false`
    /// なら、起動してから、接続を待つ間に確かめる。
    pub refuse_after_abort: bool,
}

/// `--coverage` の実行で、ワーカーを起動するときに足すもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageProcess {
    /// ptest の拡張の読み込みの指定と、拡張の設定(`-d` に続ける `名前=値`)。php の他の設定は足さない。
    pub settings: Vec<OsString>,
    /// 通過記録の置き場の長さ(拡張に `ptest.records` で渡したもの)。
    pub records: u32,
    /// 通過記録の置き場をファイルに置かせるときの、そのファイルを作るディレクトリ(プロジェクトのルートからの
    /// 相対パス)。ワーカーが返事をせずに終わった後も、本体が通過記録を読めるようにする(`ptest mutate`)。
    /// ワーカーを起動するたびに、そのワーカーだけのファイルを、拡張に `ptest.hits_file` で渡す。
    pub hits_dir: Option<String>,
    /// 拡張が差し替えなかったことの、実行全体の知らせ。
    pub reports: Reports,
}

/// ワーカーとのやり取りが続けられなくなった。
#[derive(Debug)]
pub enum WorkerError {
    /// php を起動できなかった。
    Spawn(io::Error),
    /// ワーカーを動かすのに使うスレッドを、OS が作らせなかった(プロセスの数の制限など)。ワーカーの
    /// 不具合ではないので、作り直しても続けられない。
    Thread(io::Error),
    /// ワーカーが返事をしないまま終わった。`output` は、最後に出した標準出力と標準エラー出力。
    Exited {
        status: Option<ExitStatus>,
        output: Vec<u8>,
    },
    /// ワーカーと通信できなかった。
    Io(io::Error),
    /// ワーカーの返事が読めなかった。
    Protocol(ProtocolError),
    /// 返事が、`set_deadline` で決めた時刻までに届かなかった。ワーカーは止めた。
    TimedOut,
    /// ワーカーから届いたものを、返事として読めなかった(テストがワーカーの接続に書いたなど)。ワーカーは
    /// すぐに止めた。`output` は、最後に出した標準出力と標準エラー出力。
    Unreadable { output: Vec<u8> },
}

/// 終わったワーカーの出力のうち、メッセージに含める末尾の長さ(バイト)。
const TAIL_BYTES: usize = 4096;

/// 接続が切れたワーカー、終了を指示したワーカーが終わるのを待つ上限。過ぎたら止める。
const EXIT_WAIT: Duration = Duration::from_secs(1);

/// ワーカーが終わったかを確かめる間隔の、最初と最大。ワーカーは終了の指示の後すぐに終わることが多いので、
/// 最初は短く確かめ、倍にしていく(`#[Isolated]` のテストごとにプロセスを終わらせるので、最初から最大の
/// 間隔で待つと、1件ごとにその分だけ遅れる)。
const EXIT_POLL_FIRST: Duration = Duration::from_micros(100);
const EXIT_POLL_MAX: Duration = Duration::from_millis(5);

/// ワーカーが終わるのを待つ間の、確かめる合間に眠る時間。合計は `limit` を少し超える。
fn exit_wait_pauses(limit: Duration) -> impl Iterator<Item = Duration> {
    let mut total = Duration::ZERO;
    std::iter::successors(Some(EXIT_POLL_FIRST), |p| Some((*p * 2).min(EXIT_POLL_MAX))).take_while(
        move |pause| {
            let more = total < limit;
            total += *pause;
            more
        },
    )
}

/// ワーカーが終わってから、標準出力と標準エラー出力のパイプを読み終えるのを待つ回数(5 ミリ秒ごと)。
/// テストが残したプロセスがパイプを持っていると読み終わらないので、過ぎたら待たずに進む。
const FORWARD_WAIT_STEPS: usize = 40;

/// 返事を待つ間に、ワーカーのプロセスが終わったかを確かめる間隔(接続の読み取りの上限時間)。テストが
/// 残したプロセスが接続を持っていると、ワーカーが終わっても接続が切れないため。
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// 結果を受け取った後、終わりの区切りが届くのを待つ間に、標準出力を読む間隔。
const END_POLL: Duration = Duration::from_millis(1);

/// 結果を受け取った後、終わりの区切りが標準出力に届くのを待つ上限。ワーカーは区切りを書いてから結果を
/// 送るので、ふつうは待たずに届いている。
const END_WAIT: Duration = Duration::from_secs(1);

/// 起動中の php ワーカー1つ。
pub struct Worker {
    process: Process,
    reader: BufReader<TcpStream>,
    writer: BufWriter<TcpStream>,
    /// 結果を受け取った後に、終わりの区切りが届かなかったことがあるか。
    incomplete: bool,
    /// ワーカーが、テストの境界で ptest の仕組みを元どおりにできず、作り直しを求めたか。
    restart: bool,
    /// 最後に受け取った結果で、ワーカーが、循環参照の回収を省いたまま、まだ回収していなかったか。
    deferred: bool,
    /// 省いた回収の指示を送った。その返事の結果には、失敗が無くても出力を添える(最後のテストの結果に足す)。
    collecting: bool,
    /// ワーカーが標準出力を読むよう頼んできた回数。
    read_requests: usize,
    /// `WorkerConfig::spin`。
    spin: bool,
    /// 別のプロセスの記録を、ワーカーが待つ時間の上限。
    record_wait: Duration,
    /// 返事を待つ上限の時刻。過ぎたらワーカーを止める。
    deadline: Option<Instant>,
    /// 次の返事を待つ前に、上限の時刻を過ぎていないかを確かめるか。返事でないメッセージ(`notice` と
    /// `read_stdout`)が続くと、接続の読み取りが待たずに戻り続け、待つ間に確かめる所を通らないため。
    check_deadline: bool,
    /// PBT のテストの縮小で、最後に届いた反例の出力。そのテストの結果の出力にする。
    counterexample_output: Option<Vec<u8>>,
    /// `--coverage` の実行で、wrapper かフィルタを通して読まれたファイルの知らせを受けるもの。
    reports: Option<Reports>,
}

/// ワーカーのプロセスと、その出力。
struct Process {
    /// `PTEST_WORKER` の値。
    number: usize,
    /// 拡張が通過記録の置き場を置くファイル(`CoverageProcess::hits_dir`)。プロセスと一緒に消す。
    hits_file: Option<PathBuf>,
    child: Child,
    tail: Arc<Mutex<Vec<u8>>>,
    /// 標準エラー出力を読むスレッド。
    forwarders: Vec<JoinHandle<()>>,
    stdout: Arc<SharedStdout>,
    /// `ticker` に読ませている間の登録。手放すと、`ticker` は標準出力を持たなくなる。
    _registration: Registration,
}

impl Worker {
    /// ワーカーを起動し、接続されるまで待つ。待つ間に `abandon` が true を返したら(実行を中止するとき)、
    /// 接続した後のワーカーと同じく、少し待ってから止める。接続は、このワーカーだけのソケットで待つ。
    pub fn start_unless(
        config: &WorkerConfig,
        number: usize,
        abandon: &dyn Fn() -> bool,
    ) -> Result<Worker, WorkerError> {
        let listener = Listener::new().map_err(WorkerError::Io)?;
        Worker::start_on(&listener, config, number, abandon)
    }

    /// `start_unless` と同じく起動する。接続は、ほかのワーカーと共有する `listener` で待つ。
    pub fn start_on(
        listener: &Listener,
        config: &WorkerConfig,
        number: usize,
        abandon: &dyn Fn() -> bool,
    ) -> Result<Worker, WorkerError> {
        Worker::start_spawning(listener, config, number, abandon, &|| true)
    }

    /// [`Worker::start_on`]。`may_spawn` が偽を返したら、標準エラー出力を読むスレッドを作れなかった
    /// ものとして扱う(検査のため)。
    fn start_spawning(
        listener: &Listener,
        config: &WorkerConfig,
        number: usize,
        abandon: &dyn Fn() -> bool,
        may_spawn: &dyn Fn() -> bool,
    ) -> Result<Worker, WorkerError> {
        if config.refuse_after_abort && abandon() {
            return Err(WorkerError::Exited {
                status: None,
                output: Vec::new(),
            });
        }
        let token = new_token();
        let nonce = new_token();
        // php を起動する前に待ち始める。ほかのワーカーを待つスレッドが、先にこの接続を受け付けても渡せるよう
        let expected = listener.expect(token.clone().into_bytes());
        let hits_file = config
            .coverage
            .as_ref()
            .and_then(|c| c.hits_dir.as_deref())
            .map(|dir| format!("{dir}/{}", new_token()));
        let mut command = Process::command(config, hits_file.as_deref());
        command
            .env_remove("PTEST_BROWSER_ID")
            .env_remove("PTEST_BROWSER_SOCKET");
        if let Some(endpoint) = &config.processes.browser {
            command
                .env("PTEST_BROWSER_ID", endpoint.id(number))
                .env("PTEST_BROWSER_SOCKET", endpoint.socket());
        }
        let mut child = command
            .env("PTEST_WORKER", number.to_string())
            .env("PTEST_CONNECT", listener.address().to_string())
            .env("PTEST_TOKEN", &token)
            .env("PTEST_SEPARATOR", &nonce)
            // 利用者の環境に同じ名前の変数があっても、設定のとおりにする
            .env("PTEST_SPIN", if config.spin { "1" } else { "0" })
            .spawn()
            .map_err(WorkerError::Spawn)?;
        let tail = Arc::new(Mutex::new(Vec::new()));
        let mut forwarders = Vec::new();
        if let Some(stderr) = child.stderr.take() {
            match forward(stderr, number, config, &tail, may_spawn) {
                Ok(forwarder) => forwarders.push(forwarder),
                // 読まれない標準エラー出力のパイプが満ちると php が止まるので、読まずに続けない
                Err(error) => {
                    let _ignored = child.kill();
                    let _ignored = child.wait();
                    return Err(WorkerError::Thread(error));
                }
            }
        }
        let pipe = match child.stdout.take().map(nonblocking).transpose() {
            Ok(pipe) => pipe.map(|p| Box::new(p) as Box<dyn Read + Send>),
            Err(error) => {
                let _ignored = child.kill();
                let _ignored = child.wait();
                return Err(WorkerError::Io(error));
            }
        };
        let stdout = Arc::new(SharedStdout {
            stdout: Mutex::new(Stdout {
                pipe,
                splitter: Splitter::new(&nonce),
                number,
                output: Arc::clone(&config.output),
                tail: Arc::clone(&tail),
                buffer: vec![0; PIPE_READ_BYTES],
                discard: false,
            }),
            activity: AtomicU64::new(0),
        });
        let mut process = Process {
            number,
            hits_file: hits_file.map(|file| config.root.join(file)),
            child,
            tail,
            forwarders,
            _registration: Ticker::register(&config.ticker, &stdout),
            stdout,
        };
        let stream = process.accept(&expected, abandon)?;
        let reader = BufReader::new(stream.try_clone().map_err(WorkerError::Io)?);
        Ok(Worker {
            process,
            reader,
            writer: BufWriter::new(stream),
            incomplete: false,
            restart: false,
            deferred: false,
            collecting: false,
            read_requests: 0,
            spin: config.spin,
            record_wait: config.processes.record_wait(),
            deadline: None,
            check_deadline: false,
            counterexample_output: None,
            reports: config.coverage.as_ref().map(|c| c.reports.clone()),
        })
    }

    /// 返事を待つ上限の時刻を決める(`None` なら上限なし)。次に決めるまで、全ての返事に使う。
    pub fn set_deadline(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }

    /// 上限の時刻を過ぎたか。
    fn past_deadline(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// 上限の時刻を過ぎたワーカーを止める。テストが SIGTERM を無視できるので、SIGKILL で止める。テストが
    /// 起動したプロセスは止めない。標準出力は、届いている分だけを読む(そのプロセスがパイプを開いたまま
    /// でも、閉じるのを待たない)。
    fn time_out(&mut self) -> WorkerError {
        self.process.kill();
        self.process.read_rest();
        WorkerError::TimedOut
    }

    pub fn number(&self) -> usize {
        self.process.number
    }

    pub fn send(&mut self, command: &Command) -> Result<(), WorkerError> {
        if let Command::Run(_) | Command::Fuzz(_) | Command::Fork { .. } = command {
            self.process.stdout.lock().splitter.instructed();
        }
        self.collecting = matches!(command, Command::Collect);
        self.process.stdout.active();
        match write_message(&mut self.writer, &command.to_value()) {
            Ok(()) => Ok(()),
            // 書けないのは、ワーカーが終わって接続が閉じたとき
            Err(_) => Err(self.process.exited()),
        }
    }

    /// 次の返事を待つ。ワーカーが返事をしないまま終わったら、そのことを返す。テスト1件の結果には、
    /// 失敗したテストなら、標準出力から読んだそのテストの出力を添える。`--coverage` の実行で、このプロセスが
    /// 計装済みのコードを読めなかったか、内容が違ったと拡張が報告していたら、受け取ったもの(終わったことや、
    /// 上限時間で止めたことを含む)の代わりに `CoverageUnavailable` を返す。そのテストの結果は渡さない。
    pub fn receive(&mut self) -> Result<Reply, WorkerError> {
        let received = self.receive_message();
        if self.reports.is_none() {
            return received;
        }
        // 読み込みの途中で拡張が php を止めたなら、ワーカーの shutdown 関数が、その fatal error を読み込みの
        // 失敗として送ってくる
        if let Ok(Reply::LoadFailed {
            failure,
            fatal: true,
            ..
        }) = &received
            && let Some(message) = unavailable_in_fatal(&failure.message)
        {
            return Ok(Reply::CoverageUnavailable { message });
        }
        // 拡張が php を止める前に標準エラー出力に書いた行(このプロセスか、テストが fork した子のもの)
        match self.coverage_unavailable() {
            Some(message) => Ok(Reply::CoverageUnavailable { message }),
            None => received,
        }
    }

    /// `--coverage` の実行で、どれかのワーカー(か、テストが fork した子)の php を、計装済みのコードを使えなかった
    /// ので拡張が止めていたら、その説明。標準エラー出力を読むスレッドが見つけたものなので、終わったワーカーの
    /// 分は、全て読み終えてから見る。
    pub fn coverage_unavailable(&self) -> Option<Vec<u8>> {
        self.reports.as_ref().and_then(Reports::unavailable)
    }

    fn receive_message(&mut self) -> Result<Reply, WorkerError> {
        if self.check_deadline && self.past_deadline() {
            return Err(self.time_out());
        }
        let mut waiting = WaitingDeadline::default();
        let value = loop {
            // 読み込み済みのメッセージがあれば、待たずに読める
            if self.spin && self.reader.buffer().is_empty() {
                spin_until_readable(self.reader.get_ref()).map_err(WorkerError::Io)?;
            }
            let mut watched = Watched {
                reader: &mut self.reader,
                process: &mut self.process,
                exited: false,
                deadline: self.deadline,
                timed_out: false,
            };
            let read = read_message(&mut watched);
            if watched.timed_out {
                return Err(self.time_out());
            }
            let value = match read {
                Ok(Some(value)) => value,
                // 届いたものを読めないワーカーとは、続けてやり取りできない。終わるのを待たずに止める
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    return Err(self.process.unreadable());
                }
                Ok(None) | Err(_) => return Err(self.process.exited()),
            };
            self.process.stdout.active();
            if let Some(message) = RecordWait::from_value(&value) {
                self.deadline = self.deadline.map(|deadline| {
                    waiting.after(message, deadline, Instant::now(), self.record_wait)
                });
                continue;
            }
            if !asks_to_read_stdout(&value) {
                break value;
            }
            self.read_requests += 1;
            self.process.stdout.lock().read_available();
            if self.past_deadline() {
                return Err(self.time_out());
            }
        };
        let mut reply = Reply::from_value(&value).map_err(WorkerError::Protocol)?;
        self.check_deadline = matches!(
            reply,
            Reply::Notice(_) | Reply::Trial { .. } | Reply::Counterexample(_)
        );
        if let Reply::Trial { outputs, .. } = reply {
            self.process.stdout.lock().splitter.skip(outputs);
        }
        if let Reply::Counterexample(result) = &mut reply {
            self.process
                .stdout
                .lock()
                .splitter
                .skip(result.outputs.unwrap_or(1).saturating_sub(1));
            result.output = match self.process.stdout.result_output() {
                Some(output) => output,
                None => {
                    // 届かなかった出力が後のテストの出力と取り違えられないよう、ワーカーを作り直す
                    self.incomplete = true;
                    Vec::new()
                }
            };
            self.counterexample_output = Some(result.output.clone());
        }
        if let Reply::Result(result) = &mut reply {
            self.restart |= result.restart;
            self.deferred = result.deferred;
            // 縮小した PBT のテストの出力は、最小反例を送ったときに読んだもの。その後の候補の出力は捨てる
            let kept = self.counterexample_output.take();
            if let Some(outputs) = result.outputs {
                let skipped = if kept.is_some() {
                    outputs
                } else {
                    outputs.saturating_sub(1)
                };
                self.process.stdout.lock().splitter.skip(skipped);
            }
            // 捨てると言われた出力がまだ届いていなければ待つ。届かなければ、残った数を次のテストに持ち越さない
            // よう、ワーカーを作り直す(最小反例の出力を持つときは、ここまでで出力を待たないため)
            if kept.is_some() && !self.process.stdout.skipped_all() {
                self.incomplete = true;
            }
            let output = match kept {
                Some(output) => output,
                None if result.outputs == Some(0) => Vec::new(),
                None => match self.process.stdout.result_output() {
                    Some(output) => output,
                    None => {
                        self.incomplete = true;
                        self.process.stdout.lock().splitter.take_unfinished()
                    }
                },
            };
            // 回収を省いたままの結果は、後の回収で失敗が足されることがあるので、出力も持っておく
            if !result.failures.is_empty() || result.deferred || self.collecting {
                result.output = output;
            }
        }
        Ok(reply)
    }

    /// 最後に受け取った結果で、ワーカーが、テストの後の循環参照の回収を省いたまま、まだ回収して
    /// いなかったか。
    pub fn deferred(&self) -> bool {
        self.deferred
    }

    /// ワーカーが、標準出力のパイプを読むよう頼んできた回数(`read_stdout`)。頼むのは、本体が読まないまま
    /// 一定の量を書いたときだけなので、書く量の少ないテストでは増えない。
    pub fn read_requests(&self) -> usize {
        self.read_requests
    }

    /// 最後にテスト関数の実行を指示した後に、ワーカーが指示を受け取ったことが、標準出力の区切りで
    /// 分かったか。
    pub fn received(&self) -> bool {
        self.process.stdout.lock().splitter.received()
    }

    /// ワーカーが終わった後に、結果の届かなかったテストの出力。
    pub fn crash_output(&mut self) -> Vec<u8> {
        self.process.stdout.lock().splitter.take_unfinished()
    }

    /// このワーカーで続けられないか: 結果を受け取った後に、終わりの区切りが届かなかったことがある(この
    /// ワーカーで続けると、出力が別のテストのものになる)か、ワーカーが作り直しを求めた。
    pub fn needs_restart(&self) -> bool {
        self.incomplete || self.restart
    }

    /// 作り直すために終わらせる。終了を指示して、一定時間で終わらなければ止める。最後の区切りの後に
    /// ワーカーが書いた内容(終わる途中の出力で、どのテストのものでもない)は、渡し先に渡さずに捨てる。
    pub fn retire(mut self) {
        self.process.stdout.lock().discard = true;
        if self.send(&Command::Quit).is_ok() && self.process.wait_exit(&|| false).is_some() {
            return;
        }
        self.process.kill();
    }

    /// 終了を指示して、終わるのを待つ。
    pub fn quit(self) -> Result<(), WorkerError> {
        self.quit_unless(&|| false)
    }

    /// 終了を指示して、終わるのを待つ。一定時間で終わらないか、待つ間に `abandon` が true を返したら
    /// (実行を中止するとき)、止める。終了を指示するのは全ての結果を受け取った後なので、終わり方
    /// (止めたか、終了の状態が 0 以外か)にかかわらず成功として扱う。
    pub fn quit_unless(self, abandon: &dyn Fn() -> bool) -> Result<(), WorkerError> {
        self.quit_within(EXIT_WAIT, abandon, &|| false).map(|_| ())
    }

    /// 終了を指示して、`limit` の間、終わるのを待つ。待つ間に `hurry` が true を返したら、待つのはそこから
    /// 長くても `EXIT_WAIT` にする。終わらないか、`abandon` が true を返したら止める。どう終わったかを返す。
    pub fn quit_within(
        mut self,
        limit: Duration,
        abandon: &dyn Fn() -> bool,
        hurry: &dyn Fn() -> bool,
    ) -> Result<Quit, WorkerError> {
        self.send(&Command::Quit)?;
        let started = Instant::now();
        let mut limit = limit;
        let mut hurried = false;
        let mut pause = EXIT_POLL_FIRST;
        let quit = loop {
            if let Ok(Some(_)) = self.process.child.try_wait() {
                break Quit::Ended;
            }
            if abandon() {
                break Quit::Abandoned;
            }
            if !hurried && hurry() {
                hurried = true;
                limit = limit.min(started.elapsed() + EXIT_WAIT);
            }
            if started.elapsed() >= limit {
                break if hurried { Quit::Hurried } else { Quit::Limit };
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(EXIT_POLL_MAX);
        };
        if quit != Quit::Ended {
            self.process.kill();
        }
        self.process.read_rest();
        Ok(quit)
    }

    /// ワーカーが終わるのを待ち(`retire` と同じく、一定時間で終わらなければ止め、その間の出力は渡さない)、
    /// 置き場のファイルに残った通過記録のキーを返す。ワーカーが
    /// 返事をせずに終わった後に、それまでに通った行を取るのに使う。
    pub(crate) fn left_hits(&mut self, records: u32) -> io::Result<Vec<u32>> {
        self.process.stdout.lock().discard = true;
        if self.process.wait_exit(&|| false).is_none() {
            self.process.kill();
        }
        let file = self
            .process
            .hits_file
            .as_ref()
            .ok_or_else(|| io::Error::other("coverage file missing"))?;
        let bytes = std::fs::read(file)?;
        if bytes.len() as u64 != u64::from(records) + 1 {
            return Err(io::Error::other("coverage length mismatch"));
        }
        Ok(bytes
            .iter()
            .enumerate()
            .filter(|(_, byte)| **byte != 0)
            .filter_map(|(key, _)| u32::try_from(key).ok())
            .collect())
    }

    /// ワーカーを止める。止まるまで待つ。
    pub fn kill(&mut self) {
        self.process.kill();
    }

    /// ワーカーが最後に標準出力と標準エラー出力に出した内容。標準出力は、その前に今読めるものを読む
    /// (本体が最後に読んだ後に書かれたものが、パイプに残っていることがあるため)。
    pub fn last_output(&mut self) -> Vec<u8> {
        self.read_outside();
        self.process.tail()
    }

    /// 標準出力の今読めるものを読み、テストの外の出力を渡し先に渡す。ワーカーを手放す前に呼ぶ。
    pub fn read_outside(&mut self) {
        self.process.stdout.lock().read_available();
    }

    /// 別のスレッドから止めるためのもの。
    pub fn stopper(&self) -> Result<Stopper, WorkerError> {
        Ok(Stopper {
            stream: self.writer.get_ref().try_clone().map_err(WorkerError::Io)?,
        })
    }
}

/// 終了を指示したワーカーが、どう終わったか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quit {
    /// 自分で終わった。
    Ended,
    /// 上限まで待っても終わらなかったので止めた。
    Limit,
    /// 急ぐことになった後、`EXIT_WAIT` 待っても終わらなかったので止めた。
    Hurried,
    /// 待つのをやめて止めた(実行を中止するとき)。
    Abandoned,
}

/// ワーカーを別のスレッドから止めるためのもの。接続を切ると、返事を待っている側が、ワーカーが
/// 終わったものとして扱い、プロセスを止める。
#[derive(Debug)]
pub struct Stopper {
    stream: TcpStream,
}

impl Stopper {
    pub fn stop(&self) {
        let _ignored = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// php のプロセスを起動するコマンド。ワーカー、`#[Isolated]` のテストのプロセス、`--coverage` の実行の前に
/// 計装済みコードを確かめるプロセスで共通にする。`settings` は `-d` で渡す php の設定。
pub(crate) fn php_command(
    php: &str,
    root: &Path,
    xdebug_mode: Option<&str>,
    settings: &[OsString],
) -> ProcessCommand {
    let mut command = ProcessCommand::new(php);
    for setting in settings {
        command.arg("-d").arg(setting);
    }
    command.current_dir(root);
    if let Some(mode) = xdebug_mode {
        command.env("XDEBUG_MODE", mode);
    }
    command
}

impl Process {
    fn command(config: &WorkerConfig, hits_file: Option<&str>) -> ProcessCommand {
        let mut settings = config
            .coverage
            .as_ref()
            .map_or_else(Vec::new, |c| c.settings.clone());
        // 値はトークンだけを名前にした、ルートからの相対パスで、ini として読まれても形が変わらない
        if let Some(file) = hits_file {
            settings.push(OsString::from(format!("ptest.hits_file={file}")));
        }
        let mut command = php_command(
            &config.php,
            &config.root,
            config.xdebug_mode.as_deref(),
            &settings,
        );
        command
            .arg(config.library.join(WORKER))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// 合言葉を送ってきた接続を受け取る。その前に php が終わるか、`abandon` が true を返したら、
    /// 終わるのを少し待ち(終わらなければ止めて)、終わったことを返す。
    fn accept(
        &mut self,
        expected: &Expected<'_>,
        abandon: &dyn Fn() -> bool,
    ) -> Result<TcpStream, WorkerError> {
        let child = &mut self.child;
        let connected = expected.wait(&mut || Ok(abandon() || child.try_wait()?.is_some()));
        match connected.map_err(WorkerError::Io)? {
            Some(stream) => Ok(stream),
            None => Err(self.exited()),
        }
    }

    fn kill(&mut self) {
        let _ignored = self.child.kill();
        let _ignored = self.child.wait();
    }

    /// ワーカーが終わったときのエラー。プロセスが終わり、出力を読み終えるまで待つ。
    fn unreadable(&mut self) -> WorkerError {
        self.kill();
        self.read_rest();
        WorkerError::Unreadable {
            output: self.tail(),
        }
    }

    fn exited(&mut self) -> WorkerError {
        // 接続が切れても、終わる途中かもしれないので少し待つ。それでも残っていれば止める
        let status = self.wait_exit(&|| false);
        if status.is_none() {
            self.kill();
        }
        self.read_rest();
        WorkerError::Exited {
            status,
            output: self.tail(),
        }
    }

    /// プロセスが終わるのを、一定時間か、`abandon` が true を返すまで待つ。
    fn wait_exit(&mut self, abandon: &dyn Fn() -> bool) -> Option<ExitStatus> {
        self.wait_exit_within(EXIT_WAIT, abandon)
    }

    /// プロセスが終わるのを、`limit` の間か、`abandon` が true を返すまで待つ。
    fn wait_exit_within(
        &mut self,
        limit: Duration,
        abandon: &dyn Fn() -> bool,
    ) -> Option<ExitStatus> {
        for pause in exit_wait_pauses(limit) {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Some(status);
            }
            if abandon() {
                return None;
            }
            std::thread::sleep(pause);
        }
        self.child.try_wait().ok().flatten()
    }

    /// 終わったワーカーの標準出力と標準エラー出力を、閉じるまで、少しだけ待って読む。読み終えない
    /// 標準エラー出力のスレッドは待たずに手放す(テストが残したプロセスがパイプを閉じたときに終わる)。
    fn read_rest(&mut self) {
        for step in 0..=FORWARD_WAIT_STEPS {
            let (drained, closed) = {
                let mut stdout = self.stdout.lock();
                (stdout.read_available(), stdout.pipe.is_none())
            };
            if closed && self.forwarders.iter().all(JoinHandle::is_finished) {
                break;
            }
            if step < FORWARD_WAIT_STEPS && drained == Drained::Nothing {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        for forwarder in self.forwarders.drain(..) {
            if forwarder.is_finished() {
                let _ignored = forwarder.join();
            }
        }
    }

    fn tail(&self) -> Vec<u8> {
        self.tail.lock().map(|t| t.clone()).unwrap_or_default()
    }
}

/// 1回の読み取りで読むバイト数の上限。パイプの既定の容量と同じにする。
const PIPE_READ_BYTES: usize = 64 * 1024;

/// 標準出力を続けて読む回数の上限(1 MiB)。
const READS_AT_ONCE: usize = 16;

/// ワーカーの標準出力。読むのは、結果を受け取ったとき、ワーカーが読むよう頼んできたとき(`read_stdout`。
/// 中継が、本体が読まないまま一定の量を書くたびに頼む)、返事を待つ間に `Ticker` が読むとき、ワーカーが
/// 終わったときで、読むために眠って待たない(眠っている読み手を起こす書き込みは、書く側に時間が
/// かかり、ワーカーはテストごとに区切りを書くため)。パイプに書かれた内容は、読むまでカーネルの中に
/// あるので、ワーカーが終わっても失われない。
struct Stdout {
    /// 読むものが無ければ待たずに戻るパイプ。閉じたら `None`。
    pipe: Option<Box<dyn Read + Send>>,
    splitter: Splitter,
    number: usize,
    output: Arc<dyn OutputSink>,
    tail: Arc<Mutex<Vec<u8>>>,
    buffer: Vec<u8>,
    /// テストの外の出力を、渡し先に渡さずに捨てるか。作り直すために終わらせるワーカーで立てる。
    discard: bool,
}

/// 標準出力を読んで、読むものがあったか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drained {
    Some,
    Nothing,
}

impl Stdout {
    /// 今読めるものを読む。1回の読み取りでパイプの容量より少なく読めたら、それで読み終えたとみなす
    /// (読むものが無いことを確かめる読み取りを省く)。テストが残したプロセスが書き続けても戻るよう、
    /// 1回に読む回数には上限がある。
    fn read_available(&mut self) -> Drained {
        let mut drained = Drained::Nothing;
        let Stdout {
            pipe: slot,
            splitter,
            number,
            output,
            tail,
            buffer,
            discard,
        } = self;
        let discard = *discard;
        let mut outside = |bytes: &[u8]| {
            if !discard {
                pass_outside(*number, output, tail, bytes);
            }
        };
        for _ in 0..READS_AT_ONCE {
            let Some(pipe) = slot else {
                break;
            };
            match pipe.read(buffer) {
                Ok(0) => {
                    *slot = None;
                    splitter.close(&mut outside);
                }
                Ok(count) => {
                    drained = Drained::Some;
                    splitter.feed(&buffer[..count], &mut outside);
                    if count < buffer.len() {
                        break;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    *slot = None;
                    splitter.close(&mut outside);
                }
            }
        }
        drained
    }
}

/// ワーカーの標準出力と、ワーカーとのやり取りの回数。ワーカーを動かすスレッドと `Ticker` が共有する。
struct SharedStdout {
    stdout: Mutex<Stdout>,
    /// 指示を送るたび、メッセージを受け取るたびに増える。`Ticker` は、これが1回の間隔の間に変わらなかった
    /// ワーカーの標準出力だけを読む(テストを次々に実行しているワーカーのパイプは読まない)。
    activity: AtomicU64,
}

impl SharedStdout {
    fn lock(&self) -> MutexGuard<'_, Stdout> {
        self.stdout.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// ワーカーと指示か返事をやり取りした。
    fn active(&self) {
        self.activity.fetch_add(1, Ordering::Relaxed);
    }

    /// 受け取った結果のテストの出力。終わりの区切りがまだ届いていなければ、`END_WAIT` まで待つ。
    /// 届かなければ `None`。待つ間は、標準出力を手放して眠る。
    fn result_output(&self) -> Option<Vec<u8>> {
        self.wait_for_end(|splitter| splitter.take_finished())
    }

    /// 捨てると言われたテストの出力を、全て捨て終わったか。終わりの区切りがまだ届いていなければ、
    /// `END_WAIT` まで待つ。
    fn skipped_all(&self) -> bool {
        self.wait_for_end(|splitter| splitter.skipped_all().then_some(()))
            .is_some()
    }

    /// `ready` が値を返すまで、標準出力を読みながら `END_WAIT` まで待つ。待つ間は、標準出力を手放して
    /// 眠る。
    fn wait_for_end<T>(&self, ready: impl FnMut(&mut Splitter) -> Option<T>) -> Option<T> {
        let started = Instant::now();
        self.drain_until(ready, || started.elapsed() > END_WAIT)
    }

    fn drain_until<T>(
        &self,
        mut ready: impl FnMut(&mut Splitter) -> Option<T>,
        mut expired: impl FnMut() -> bool,
    ) -> Option<T> {
        loop {
            {
                let mut stdout = self.lock();
                if let Some(value) = ready(&mut stdout.splitter) {
                    return Some(value);
                }
                if expired() {
                    return None;
                }
                if stdout.read_available() == Drained::Some {
                    continue;
                }
                // 閉じたパイプには、もう届かない
                stdout.pipe.as_ref()?;
            }
            std::thread::sleep(END_POLL);
        }
    }
}

/// `Ticker` が目を覚ます間隔。パイプの容量を超えて書くテストは、長くてもこの間隔の2回分ほどで続けられる。
/// 眠る時間は `thread::sleep` で決める。接続の読み取りの上限時間は、カーネルの時計の刻みに丸められて
/// 粗く(CONFIG_HZ=250 の WSL2 で、1 ミリ秒にすると約 8 ミリ秒)、この用途に使えない。
const TICK: Duration = Duration::from_millis(1);

/// 返事を待つ間に、ワーカーの標準出力を読むスレッド。`TICK` ごとに眠りから覚め、最後のやり取りから
/// 1回の間隔より長く経ったワーカーのパイプを、待たずに読む(パイプを読むために眠って待たない)。
/// 中継を通らない書き込み(`fwrite(STDOUT)`、標準出力を受け継いだ子プロセス)が、パイプの容量を超えても
/// 止まり続けないようにする。手放すと、スレッドを止めて終わるのを待つ。
pub struct Ticker {
    registry: Arc<Registry>,
    thread: Option<JoinHandle<()>>,
}

/// `Ticker` が読むワーカーの標準出力。
#[derive(Default)]
struct Registry {
    watched: Mutex<Vec<Watch>>,
    next: AtomicU64,
    stop: AtomicBool,
}

struct Watch {
    id: u64,
    stdout: Arc<SharedStdout>,
    /// 前回目を覚ましたときの `activity`。
    seen: u64,
}

impl Ticker {
    /// スレッドを作って始める。OS がスレッドを作らせなければ(プロセスの数の制限など)、そのエラーを返す。
    pub fn start() -> io::Result<Ticker> {
        Ticker::start_spawning(&|| true)
    }

    /// [`Ticker::start`]。`may_spawn` が偽を返したら、スレッドを作れなかったものとして扱う(検査のため)。
    fn start_spawning(may_spawn: &dyn Fn() -> bool) -> io::Result<Ticker> {
        let registry = Arc::new(Registry::default());
        let shared = Arc::clone(&registry);
        let thread = spawn_thread(may_spawn, move || {
            while !shared.stop.load(Ordering::Relaxed) {
                std::thread::sleep(TICK);
                shared.tick();
            }
        })?;
        Ok(Ticker {
            registry,
            thread: Some(thread),
        })
    }

    /// `stdout` を読むようにする。返した登録を手放すと、読まなくなる。登録は `ticker` を持つので、
    /// ワーカーの設定を手放しても、ワーカーがある間はスレッドが続く。
    fn register(ticker: &Arc<Ticker>, stdout: &Arc<SharedStdout>) -> Registration {
        let id = ticker.registry.next.fetch_add(1, Ordering::Relaxed);
        ticker.registry.lock().push(Watch {
            id,
            stdout: Arc::clone(stdout),
            seen: stdout.activity.load(Ordering::Relaxed),
        });
        Registration {
            ticker: Arc::clone(ticker),
            id,
        }
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.registry.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ignored = thread.join();
        }
    }
}

impl Registry {
    fn lock(&self) -> MutexGuard<'_, Vec<Watch>> {
        self.watched.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 前回からやり取りの無いワーカーの標準出力を読む。ワーカーを動かすスレッドが読んでいる間は、
    /// 待たずに次へ進む。
    fn tick(&self) {
        for watch in self.lock().iter_mut() {
            let now = watch.stdout.activity.load(Ordering::Relaxed);
            if now != watch.seen {
                watch.seen = now;
                continue;
            }
            match watch.stdout.stdout.try_lock() {
                Ok(mut stdout) => {
                    stdout.read_available();
                }
                Err(TryLockError::Poisoned(poisoned)) => {
                    poisoned.into_inner().read_available();
                }
                Err(TryLockError::WouldBlock) => {}
            }
        }
    }
}

/// `Ticker` に標準出力を読ませている間の登録。手放すと登録を消す。`Ticker` が読んでいる途中なら、
/// 読み終えるのを待つので、手放した後には、`Ticker` は標準出力を持たない(パイプは、ワーカーを
/// 手放したときに閉じる)。
struct Registration {
    ticker: Arc<Ticker>,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.ticker
            .registry
            .lock()
            .retain(|watch| watch.id != self.id);
    }
}

/// テストの外の出力を、渡し先と、終わったときのメッセージのための末尾に渡す。
fn pass_outside(number: usize, output: &Arc<dyn OutputSink>, tail: &Mutex<Vec<u8>>, bytes: &[u8]) {
    output.write(number, bytes);
    if let Ok(mut tail) = tail.lock() {
        tail.extend_from_slice(bytes);
        let excess = tail.len().saturating_sub(TAIL_BYTES);
        tail.drain(..excess);
    }
}

/// パイプの読む側を、読めるものが無ければ待たずに戻るようにする。標準ライブラリには、パイプに
/// この設定をする関数が無いので、ソケットとして包んで設定する(設定に使う ioctl の FIONBIO は、
/// パイプにも同じく働く)。
fn nonblocking(stdout: ChildStdout) -> io::Result<File> {
    widen(&stdout);
    let socket = UnixStream::from(OwnedFd::from(stdout));
    socket.set_nonblocking(true)?;
    Ok(File::from(OwnedFd::from(socket)))
}

/// ワーカーの標準出力のパイプに頼む容量。Linux の既定の上限(`/proc/sys/fs/pipe-max-size`)と同じにする。
#[cfg(target_os = "linux")]
const PIPE_BYTES: usize = 1024 * 1024;

/// パイプの容量を、既定の 64 KiB から `PIPE_BYTES` に広げる。`fwrite(STDOUT, ...)` や、標準出力を引き継いだ
/// プロセスの書き込みは、ワーカーが量を数えられず、容量を超えると `Ticker` が読むまで止まる。広げて
/// おくと、`PIPE_BYTES` までの出力は止まらない。上限を下げてある環境や、ユーザーごとのパイプの上限に
/// 達している環境では広がらないが、容量が元のままでも動きは正しいので、失敗は無視する。
#[cfg(target_os = "linux")]
fn widen(stdout: &ChildStdout) {
    let _ = rustix::pipe::fcntl_setpipe_size(stdout, PIPE_BYTES);
}

/// パイプの容量を変える方法が無い環境では、何もしない。
#[cfg(not(target_os = "linux"))]
fn widen(_stdout: &ChildStdout) {}

impl Drop for Process {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.kill();
        }
        if let Some(file) = &self.hits_file {
            let _ignored = std::fs::remove_file(file);
        }
    }
}

/// ワーカーの返事を読む。返事が来ない間は、ワーカーのプロセスが終わったかを確かめ、終わっていて
/// 読めるものが残っていなければ、接続が切れたものとして扱う。待つ間の時間切れでは、読みかけの
/// メッセージを捨てずに読み続ける。
struct Watched<'a> {
    reader: &'a mut BufReader<TcpStream>,
    process: &'a mut Process,
    /// プロセスが終わったのを見たか。見た後にもう一度読んで、終わる前に書かれたものを読み残さない。
    exited: bool,
    /// 返事を待つ上限の時刻。
    deadline: Option<Instant>,
    /// 上限の時刻を過ぎたので、読むのをやめたか。
    timed_out: bool,
}

impl Read for Watched<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.reader.read(buf) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    if self.exited {
                        return Ok(0);
                    }
                    if self
                        .deadline
                        .is_some_and(|deadline| Instant::now() >= deadline)
                    {
                        self.timed_out = true;
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    self.exited = matches!(self.process.child.try_wait(), Ok(Some(_)));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                result => return result,
            }
        }
    }
}

/// 返事を待つとき、眠る前にスピン待ちする上限。テストに時間のかかるときに、CPU を使い続けないよう
/// 短くする。
const SPIN_LIMIT: Duration = Duration::from_micros(100);

/// 接続に読めるものが届くまで、`SPIN_LIMIT` の間スピン待ちする。届いたか(接続が切れたか、
/// 読めないことが分かったときも true)を返す。確かめる間だけ待たずに戻るようにし、戻る前に元に戻す
/// (`Watched` は、待たずに戻る読み取りを上限時間が過ぎたものとして扱うので、戻せないとエラーにする)。
fn spin_until_readable(stream: &TcpStream) -> io::Result<bool> {
    stream.set_nonblocking(true)?;
    let until = Instant::now() + SPIN_LIMIT;
    let mut byte = [0; 1];
    let readable = loop {
        match stream.peek(&mut byte) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= until {
                    break false;
                }
                std::hint::spin_loop();
            }
            _ => break true,
        }
    };
    stream.set_nonblocking(false)?;
    Ok(readable)
}

/// 推測されにくい合言葉。
pub(crate) fn new_token() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    (0..2)
        .map(|i| {
            let mut hasher = RandomState::new().build_hasher();
            hasher.write_u128(nanos);
            hasher.write_u32(std::process::id());
            hasher.write_u8(i);
            format!("{:016x}", hasher.finish())
        })
        .collect()
}

/// ワーカーを動かすスレッドのスタックの大きさ。デバッグビルドで、ptest のテストは 256 KiB でも全て通った。既定の
/// 2 MiB をワーカーの数だけ確保すると、アドレス空間の上限(`ulimit -v`)が小さいとき、本体のメモリが足りなくなる。
pub(crate) const DRIVER_STACK_BYTES: usize = 1024 * 1024;

/// 標準エラー出力を渡すスレッドと、定期的に目を覚ますスレッドのスタックの大きさ。どちらも 8 KiB のバッファのほかに
/// ほとんど使わない。既定の 2 MiB をワーカーの数だけ確保すると、アドレス空間の上限(`ulimit -v`)が小さいとき、
/// ワーカーを動かすスレッドのスタックが入らないことがある。
const HELPER_STACK_BYTES: usize = 512 * 1024;

/// 補助のスレッドを作る。`std::thread::spawn` は作れないと異常終了するので使わない。`may_spawn` が偽を
/// 返したら、OS がスレッドを作らせなかったものとして扱う(検査のため)。
fn spawn_thread<T: Send + 'static>(
    may_spawn: &dyn Fn() -> bool,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<JoinHandle<T>> {
    if !may_spawn() {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    std::thread::Builder::new()
        .stack_size(HELPER_STACK_BYTES)
        .spawn(work)
}

/// ワーカーの標準エラー出力を読み続け、出た時点で渡し先に渡す。末尾は、終わったときのメッセージの
/// ために残す。
fn forward(
    mut stderr: ChildStderr,
    number: usize,
    config: &WorkerConfig,
    tail: &Arc<Mutex<Vec<u8>>>,
    may_spawn: &dyn Fn() -> bool,
) -> io::Result<JoinHandle<()>> {
    let output = Arc::clone(&config.output);
    let tail = Arc::clone(tail);
    let reports = config.coverage.as_ref().map(|c| c.reports.clone());
    // `--coverage` の実行でだけ、拡張が書く行を取り除いて読む(そのままでは利用者に見せない)
    let mut filter = reports.as_ref().map(|_| MarkFilter::default());
    // 読み終えるまで持つ(エラーで終わる実行は、知らせを読む前に、読み終えるのを待つ)
    let reading = reports.as_ref().map(Reports::reading);
    spawn_thread(may_spawn, move || {
        let mut buffer = [0; 8192];
        loop {
            match stderr.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => match filter.as_mut() {
                    None => pass_outside(number, &output, &tail, &buffer[..count]),
                    Some(filter) => {
                        let (bytes, found) = filter.feed(&buffer[..count]);
                        if let Some(reports) = &reports {
                            for found in found {
                                match found {
                                    Found::Unavailable(message) => {
                                        reports.unavailable_found(message)
                                    }
                                    Found::Wrapper(path) => reports.wrapper_found(path),
                                    Found::Thread => reports.thread_found(),
                                }
                            }
                        }
                        if !bytes.is_empty() {
                            pass_outside(number, &output, &tail, &bytes);
                        }
                    }
                },
            }
        }
        if let Some(filter) = filter.as_mut() {
            let rest = filter.finish();
            if !rest.is_empty() {
                pass_outside(number, &output, &tail, &rest);
            }
        }
        drop(reading);
    })
}

/// テストで使う: 渡されたものを全て取っておく渡し先。
#[derive(Default)]
pub struct CollectedOutput {
    bytes: Mutex<Vec<(usize, Vec<u8>)>>,
}

impl CollectedOutput {
    /// ワーカーごとに、渡されたバイト列をつないだもの。
    pub fn of(&self, worker: usize) -> Vec<u8> {
        self.bytes
            .lock()
            .map(|chunks| {
                chunks
                    .iter()
                    .filter(|(w, _)| *w == worker)
                    .flat_map(|(_, b)| b.iter().copied())
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl OutputSink for CollectedOutput {
    fn write(&self, worker: usize, bytes: &[u8]) {
        if let Ok(mut chunks) = self.bytes.lock() {
            chunks.push((worker, bytes.to_vec()));
        }
    }
}

#[cfg(test)]
mod tests;
