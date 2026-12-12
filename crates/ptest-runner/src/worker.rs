//! php ワーカーのプロセス1つ: 起動、接続、指示と返事のやり取り、終了。
//!
//! やり取りには、ループバックの TCP を使う。ワーカーの標準入力は空にする。標準出力は、区切りで
//! テストの出力とテストの外の出力に分け(`stdout`)、テストの出力は結果に添え、テストの外の出力は
//! 呼び出し側の `OutputSink` に渡す。標準エラー出力は、出た時点で `OutputSink` に渡す(ptest は
//! `OutputSink` に渡したものを標準エラー出力に流す)。

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::ffi::OsString;
use std::fs::File;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufReader, BufWriter, Read};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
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
use crate::protocol::{ChildRequest, Command, ProtocolError, Reply, asks_to_read_stdout};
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

/// 受け付けた接続が合言葉を送り終えるのを待つ上限。過ぎたら閉じる。
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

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
    /// 返事を待つ上限の時刻。過ぎたらワーカーを止める。
    deadline: Option<Instant>,
    /// 次の返事を待つ前に、上限の時刻を過ぎていないかを確かめるか。返事でないメッセージ(`notice` と
    /// `read_stdout`)が続くと、接続の読み取りが待たずに戻り続け、待つ間に確かめる所を通らないため。
    check_deadline: bool,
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
            deadline: None,
            check_deadline: false,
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
        if let Command::Run(_) | Command::Fork { .. } = command {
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
        self.check_deadline = matches!(reply, Reply::Notice(_));
        if let Reply::Result(result) = &mut reply {
            self.restart |= result.restart;
            self.deferred = result.deferred;
            let output = match self.process.stdout.result_output() {
                Some(output) => output,
                None => {
                    self.incomplete = true;
                    self.process.stdout.lock().splitter.take_unfinished()
                }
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
            .ok_or_else(|| io::Error::other("通過記録のファイルがありません"))?;
        let bytes = std::fs::read(file)?;
        if bytes.len() as u64 != u64::from(records) + 1 {
            return Err(io::Error::other("通過記録の長さが一致しません"));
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
                Reply::Result(result) | Reply::Collected(result) => {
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

    /// 別のスレッドから止めるためのもの。
    pub fn stopper(&self) -> Result<Stopper, WorkerError> {
        Ok(Stopper {
            stream: self.writer.get_ref().try_clone().map_err(WorkerError::Io)?,
        })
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
        let started = Instant::now();
        loop {
            {
                let mut stdout = self.lock();
                if let Some(output) = stdout.splitter.take_finished() {
                    return Some(output);
                }
                if started.elapsed() > END_WAIT {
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

/// ワーカーの接続を待つソケット。1回の実行で1つ作り、並んで起動するワーカーで共有する(待ち始める
/// 処理は、環境によっては1回 10 ミリ秒ほどかかり、ワーカーごとに作ると、その数だけ直列にかかるため)。
/// ワーカーごとに合言葉を決め、どのワーカーを待つスレッドが受け付けた接続も、`hello` の合言葉の
/// ワーカーに渡す。手放すと閉じて、そのアドレスには接続できなくなる。
pub struct Listener {
    socket: TcpListener,
    address: SocketAddr,
    arrivals: Arrivals<TcpStream>,
    /// 受け付けて、合言葉をまだ読み終えていない接続。待たずに読める分だけ読み進める(何も送らない接続や、
    /// 少しずつ送る接続が、待っている側を止めないように)。
    pending: Mutex<Vec<Pending>>,
}

/// 合言葉を読み終えていない接続と、読んだ分。
struct Pending {
    stream: TcpStream,
    read: Vec<u8>,
    since: Instant,
}

/// 合言葉のメッセージ(長さの 4 バイトを含む)の大きさの上限。php の `hello` は 100 バイトほど。
const HELLO_BYTES: usize = 1024;

/// 合言葉を読み終えていない接続を持つ数の上限。超えたら、最も古いものを閉じる。
const PENDING_LIMIT: usize = 256;

/// 読んだ分 `read` から分かる、合言葉のメッセージの状態。
#[derive(Debug, PartialEq, Eq)]
enum Greeting {
    /// まだ足りない。全部で何バイト要るか。
    Incomplete(usize),
    Token(Vec<u8>),
    /// 合言葉のメッセージではないか、上限より長い。
    Rejected,
}

fn greeting(read: &[u8]) -> Greeting {
    let Some(length) = read.first_chunk::<4>() else {
        return Greeting::Incomplete(4);
    };
    let total = usize::try_from(u32::from_be_bytes(*length))
        .ok()
        .and_then(|length| length.checked_add(4))
        .filter(|total| *total <= HELLO_BYTES);
    let Some(total) = total else {
        return Greeting::Rejected;
    };
    if read.len() < total {
        return Greeting::Incomplete(total);
    }
    let reply = crate::wire::Value::decode(&read[4..])
        .ok()
        .and_then(|value| Reply::from_value(&value).ok());
    match reply {
        Some(Reply::Hello { token }) if read.len() == total => Greeting::Token(token),
        _ => Greeting::Rejected,
    }
}

impl Listener {
    /// IPv6 のループバックに接続できれば `::1` で、できなければ `127.0.0.1` で待つ。環境によっては、
    /// 127.0.0.1 の往復が ::1 より数倍遅いため。
    pub fn new() -> io::Result<Listener> {
        let socket = listen_where_connectable(listen_on_ipv6_loopback, || {
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        })?;
        // 受け付ける接続が無ければ待たずに戻り、自分の接続が届いたか、php が終わったかを確かめる
        socket.set_nonblocking(true)?;
        let address = socket.local_addr()?;
        Ok(Listener {
            socket,
            address,
            arrivals: Arrivals::default(),
            pending: Mutex::new(Vec::new()),
        })
    }

    /// 届いている接続を待たずに受け付け、合言葉を待たずに読める分だけ読む。読み終えたら、その合言葉の
    /// ワーカーに渡す。合わないもの、上限より長いもの、`HELLO_TIMEOUT` を過ぎても読み終えないものは閉じる。
    /// 合言葉を読み終えていない接続が上限まであるときは、読める分を読んだ後で、最も古いものを閉じて新しい
    /// 接続を入れる(合言葉を送らない接続が溜まっても、後から届くワーカーの接続を閉じないように)。
    /// 読みかけの接続が残っていれば true を返す。
    fn greet(&self) -> io::Result<bool> {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            match self.socket.accept() {
                Ok((stream, _)) => {
                    if stream.set_nonblocking(true).is_err() {
                        continue;
                    }
                    if pending.len() >= PENDING_LIMIT {
                        self.read_greetings(&mut pending);
                    }
                    if pending.len() >= PENDING_LIMIT {
                        pending.remove(0);
                    }
                    pending.push(Pending {
                        stream,
                        read: Vec::new(),
                        since: Instant::now(),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        self.read_greetings(&mut pending);
        Ok(!pending.is_empty())
    }

    /// 合言葉を読み終えていない接続から、読める分を読む。読み終えた接続はその合言葉のワーカーに渡し、
    /// 合わないもの、閉じたもの、`HELLO_TIMEOUT` を過ぎたものは閉じる。
    fn read_greetings(&self, pending: &mut Vec<Pending>) {
        pending.retain_mut(|connection| match read_greeting(connection) {
            Some(Greeting::Token(token)) => {
                if let Ok(stream) = connection.stream.try_clone()
                    && let Some(stream) = connected(stream)
                {
                    self.arrivals.deliver(&token, stream);
                }
                false
            }
            Some(Greeting::Rejected) | None => false,
            Some(Greeting::Incomplete(_)) => connection.since.elapsed() < HELLO_TIMEOUT,
        });
    }

    /// ワーカーが接続するアドレス(`PTEST_CONNECT`)。
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// 合言葉 `token` の接続を受け取ることにする。
    fn expect(&self, token: Vec<u8>) -> Expected<'_> {
        self.arrivals.expect(&token);
        Expected {
            listener: self,
            token,
        }
    }
}

/// 合言葉1つの接続を待つもの。手放すと、その合言葉の接続を受け取らなくなる(後から届いたら閉じる)。
struct Expected<'a> {
    listener: &'a Listener,
    token: Vec<u8>,
}

impl Expected<'_> {
    /// 自分の合言葉の接続が届くまで待つ。待つ間は、届いた接続を受け付けて合言葉を待たずに読み、その
    /// 合言葉のワーカーに渡す(`Listener::greet`)。合言葉を送らない接続は、誰も待たせない。自分の接続が
    /// まだ無いときに `give_up` が true を返したら、`None` を返す。
    fn wait(&self, give_up: &mut dyn FnMut() -> io::Result<bool>) -> io::Result<Option<TcpStream>> {
        use rustix::event::{Nsecs, PollFd, PollFlags, Timespec, poll};
        const MAX_WAIT: Nsecs = 2_000_000;
        const FIRST_RETRY: Nsecs = 50_000;
        let mut retry = FIRST_RETRY;
        loop {
            if let Some(stream) = self.listener.arrivals.take(&self.token) {
                return Ok(Some(stream));
            }
            let pending = self.listener.greet()?;
            if let Some(stream) = self.listener.arrivals.take(&self.token) {
                return Ok(Some(stream));
            }
            if give_up()? {
                return Ok(None);
            }
            // 同じソケットを複数のスレッドで poll すると、接続のたびに全員が起きる。
            if self.listener.arrivals.has_multiple_waiters() {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            // 新しい接続があればすぐに受け付ける。接続済みで合言葉がまだなら短い間隔から
            // 読み直す。別スレッドが受け付けた場合や子の終了も確認するため、最長でも 2 ms。
            let timeout = Timespec {
                tv_sec: 0,
                tv_nsec: if pending { retry } else { MAX_WAIT },
            };
            let mut sockets = [PollFd::new(&self.listener.socket, PollFlags::IN)];
            match poll(&mut sockets, Some(&timeout)) {
                Ok(0) if pending => retry = (retry * 2).min(MAX_WAIT),
                Ok(_) | Err(rustix::io::Errno::INTR) => retry = FIRST_RETRY,
                Err(error) => return Err(error.into()),
            }
        }
    }
}

impl Drop for Expected<'_> {
    fn drop(&mut self) {
        self.listener.arrivals.forget(&self.token);
    }
}

/// 合言葉ごとの、届いた接続。待っている合言葉の接続だけを、1回だけ受け取る。
struct Arrivals<S> {
    /// 待っている合言葉と、届いてまだ取られていない接続。
    slots: Mutex<HashMap<Vec<u8>, Option<S>>>,
}

impl<S> Default for Arrivals<S> {
    fn default() -> Self {
        Arrivals {
            slots: Mutex::new(HashMap::new()),
        }
    }
}

impl<S> Arrivals<S> {
    fn has_multiple_waiters(&self) -> bool {
        self.lock().len() > 1
    }

    fn expect(&self, token: &[u8]) {
        self.lock().insert(token.to_vec(), None);
    }

    /// `token` を待っていて、その接続がまだ届いていなければ取っておき、true を返す。それ以外の接続は
    /// 閉じる(手放す)。
    fn deliver(&self, token: &[u8], stream: S) -> bool {
        match self.lock().get_mut(token) {
            Some(slot @ None) => {
                *slot = Some(stream);
                true
            }
            Some(Some(_)) | None => false,
        }
    }

    /// 届いた接続を取る。取った後は、同じ合言葉の接続を受け取らない。
    fn take(&self, token: &[u8]) -> Option<S> {
        let mut slots = self.lock();
        match slots.get(token) {
            Some(Some(_)) => slots.remove(token).flatten(),
            Some(None) | None => None,
        }
    }

    /// 待つのをやめる。届いていた接続は閉じる。
    fn forget(&self, token: &[u8]) {
        self.lock().remove(token);
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Vec<u8>, Option<S>>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `::1` で待つソケットに自分で接続して確かめるときの、接続と受け付けを待つ上限。
const PROBE_TIMEOUT: Duration = Duration::from_millis(250);

/// `ipv6`(`::1` で待ち、接続できることを確かめる)で待つ。失敗したら `ipv4` で待つ。`ipv4` も
/// 失敗したら、そのエラーを返す。
fn listen_where_connectable<T>(
    ipv6: impl FnOnce() -> io::Result<T>,
    ipv4: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    ipv6().or_else(|_| ipv4())
}

/// `::1` で待つソケットを作り、自分で接続して受け付けられることを確かめてから返す。`::1` で待てても、
/// パケットフィルタが接続を拒むか捨てる環境では、php が接続できない(拒まれて終わるか、接続を待ち
/// 続ける)ため。確かめるための接続は受け付けて閉じるので、返すソケットに待っている接続は無い。
fn listen_on_ipv6_loopback() -> io::Result<TcpListener> {
    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0))?;
    let probe = TcpStream::connect_timeout(&listener.local_addr()?, PROBE_TIMEOUT)?;
    let expected = probe.local_addr()?;
    listener.set_nonblocking(true)?;
    let started = std::time::Instant::now();
    loop {
        match listener.accept() {
            Ok((_, peer)) if peer == expected => break,
            // php を起動する前なので、ほかから接続されることはないはず
            Ok((_, peer)) => {
                return Err(io::Error::other(format!(
                    "確かめるための接続ではない接続を受け付けた({peer})"
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if started.elapsed() > PROBE_TIMEOUT {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(error) => return Err(error),
        }
    }
    listener.set_nonblocking(false)?;
    Ok(listener)
}

/// 合言葉のメッセージの、待たずに読める分を読む。読み終えたか、足りないか、合わないかを返す。接続が
/// 閉じたか読めなければ `None`。必要な分より先は読まない。
fn read_greeting(connection: &mut Pending) -> Option<Greeting> {
    loop {
        let needed = match greeting(&connection.read) {
            Greeting::Incomplete(total) => total - connection.read.len(),
            done => return Some(done),
        };
        let mut buffer = [0; HELLO_BYTES];
        match connection.stream.read(&mut buffer[..needed]) {
            Ok(0) => return None,
            Ok(count) => connection.read.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Some(Greeting::Incomplete(connection.read.len() + needed));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// 合言葉を読み終えた接続を、やり取りに使う形にする。
fn connected(stream: TcpStream) -> Option<TcpStream> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(POLL_INTERVAL)).ok()?;
    // 小さいメッセージを送るたびに、Nagle のアルゴリズムで相手の ACK を待たないようにする
    stream.set_nodelay(true).ok()?;
    Some(stream)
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
fn new_token() -> String {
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

/// スレッドを作る。`std::thread::spawn` は作れないと異常終了するので使わない。`may_spawn` が偽を
/// 返したら、OS がスレッドを作らせなかったものとして扱う(検査のため)。
fn spawn_thread<T: Send + 'static>(
    may_spawn: &dyn Fn() -> bool,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<JoinHandle<T>> {
    if !may_spawn() {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    std::thread::Builder::new().spawn(work)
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
mod tests {
    use super::*;

    /// 上限(`pipe-max-size`)が `PIPE_BYTES` 以上の環境で、ワーカーの標準出力のパイプが広がっていること。
    #[cfg(target_os = "linux")]
    #[test]
    fn stdout_pipe_of_a_worker_is_widened_to_one_mebibyte() {
        let limit: usize = std::fs::read_to_string("/proc/sys/fs/pipe-max-size")
            .expect("read pipe-max-size")
            .trim()
            .parse()
            .expect("pipe-max-size is a number");
        if limit < PIPE_BYTES {
            return;
        }
        let mut child = ProcessCommand::new("true")
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn true");
        let stdout = child.stdout.take().expect("piped stdout");
        let pipe = nonblocking(stdout).expect("set non-blocking");
        child.wait().expect("wait for true");

        assert_eq!(
            rustix::pipe::fcntl_getpipe_size(&pipe).expect("read the pipe size"),
            PIPE_BYTES
        );
    }

    /// 読むたびに、渡された領域を全て埋める(書き続けるプロセスがパイプを満たし続ける場合)。
    struct AlwaysFull;

    impl Read for AlwaysFull {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            buf.fill(b'z');
            Ok(buf.len())
        }
    }

    /// 渡されたものを捨てる。
    struct Discard;

    impl OutputSink for Discard {
        fn write(&self, _worker: usize, _bytes: &[u8]) {}
    }

    fn stdout_of(pipe: impl Read + Send + 'static) -> Stdout {
        Stdout {
            pipe: Some(Box::new(pipe)),
            splitter: Splitter::new("n"),
            number: 1,
            output: Arc::new(Discard),
            tail: Arc::new(Mutex::new(Vec::new())),
            buffer: vec![0; PIPE_READ_BYTES],
            discard: false,
        }
    }

    /// 読まれた回数を数え、読むものは無い(待たずに戻る)パイプ。
    struct Counted(Arc<AtomicU64>);

    impl Read for Counted {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(io::ErrorKind::WouldBlock.into())
        }
    }

    /// `Ticker` のスレッドを使わずに目を覚まさせる登録と、そのパイプが読まれた回数。
    fn watched_once() -> (Registry, Arc<SharedStdout>, Arc<AtomicU64>) {
        let reads = Arc::new(AtomicU64::new(0));
        let stdout = Arc::new(SharedStdout {
            stdout: Mutex::new(stdout_of(Counted(Arc::clone(&reads)))),
            activity: AtomicU64::new(0),
        });
        let registry = Registry::default();
        registry.lock().push(Watch {
            id: 0,
            stdout: Arc::clone(&stdout),
            seen: 0,
        });
        (registry, stdout, reads)
    }

    #[test]
    fn waiting_for_a_worker_to_end_checks_soon_at_first_and_gives_up_after_the_limit() {
        let pauses: Vec<Duration> = exit_wait_pauses(EXIT_WAIT).collect();

        assert!(pauses[0] <= Duration::from_micros(200), "{pauses:?}");
        assert!(pauses.iter().all(|p| *p <= Duration::from_millis(5)));
        let total: Duration = pauses.iter().sum();
        assert!(
            (EXIT_WAIT..EXIT_WAIT + Duration::from_millis(10)).contains(&total),
            "{total:?}"
        );
    }

    /// `path` に pid が書かれるまで(長くても 10 秒)待ち、その pid を返す。
    fn pid_written_in(path: &Path) -> String {
        for _ in 0..1000 {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Some(pid) = text.lines().next()
            {
                return pid.to_owned();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{} に pid が書かれない", path.display());
    }

    #[test]
    fn worker_whose_stderr_thread_the_system_refuses_is_ended_and_the_error_says_so() {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let pid_file = dir.path().join("pid");
        // php の代わりに、自分の pid を書いてから接続せずに待ち続けるプロセス
        let php = dir.path().join("php.sh");
        std::fs::write(
            &php,
            format!(
                "#!/bin/sh\necho $$ > '{}.tmp'\nmv '{}.tmp' '{}'\nexec sleep 30\n",
                pid_file.display(),
                pid_file.display(),
                pid_file.display()
            ),
        )
        .expect("ファイルを書ける");
        let mut permissions = std::fs::metadata(&php)
            .expect("ファイルがある")
            .permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&php, permissions).expect("実行できるようにできる");
        let config = WorkerConfig {
            php: php.to_str().expect("UTF-8").to_owned(),
            root: dir.path().to_path_buf(),
            library: dir.path().to_path_buf(),
            output: Arc::new(Discard),
            xdebug_mode: None,
            ticker: Arc::new(Ticker::start().expect("スレッドを作れる")),
            spin: false,
            coverage: None,
        };
        let listener = Listener::new().expect("待てる");

        let started = std::time::Instant::now();
        // プロセスが pid を書いてから、スレッドを作れなかったことにする
        let refused = Worker::start_spawning(&listener, &config, 1, &|| false, &|| {
            pid_written_in(&pid_file);
            false
        });

        assert!(
            matches!(refused, Err(WorkerError::Thread(_))),
            "{:?}",
            refused.as_ref().err()
        );
        assert!(started.elapsed() < Duration::from_secs(20));
        let pid = pid_written_in(&pid_file);
        assert!(
            !PathBuf::from(format!("/proc/{pid}")).exists(),
            "プロセス {pid} が残っている"
        );
    }

    #[test]
    fn ticker_whose_thread_the_system_refuses_is_an_error() {
        assert!(Ticker::start_spawning(&|| false).is_err());
    }

    #[test]
    fn ticker_reads_the_pipe_of_a_worker_only_after_a_tick_without_exchanges() {
        let (registry, stdout, reads) = watched_once();

        stdout.active();
        registry.tick();
        let after_exchange = reads.load(Ordering::Relaxed);
        registry.tick();
        let after_quiet_tick = reads.load(Ordering::Relaxed);

        assert_eq!((after_exchange, after_quiet_tick), (0, 1));
    }

    #[test]
    fn ticker_skips_a_pipe_that_the_worker_thread_is_reading() {
        let (registry, stdout, reads) = watched_once();

        let held = stdout.lock();
        registry.tick();
        drop(held);

        assert_eq!(reads.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn reading_a_pipe_that_stays_full_returns() {
        let mut stdout = stdout_of(AlwaysFull);

        assert_eq!(stdout.read_available(), Drained::Some);
    }

    #[test]
    fn output_of_a_result_whose_end_does_not_arrive_in_a_pipe_that_stays_full_is_given_up() {
        let stdout = SharedStdout {
            stdout: Mutex::new(stdout_of(AlwaysFull)),
            activity: AtomicU64::new(0),
        };
        let started = Instant::now();

        let output = stdout.result_output();

        assert_eq!(output, None);
        assert!(started.elapsed() < END_WAIT * 2, "{:?}", started.elapsed());
    }

    fn refused(what: &str) -> io::Result<&'static str> {
        Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            what.to_owned(),
        ))
    }

    #[test]
    fn ipv6_loopback_is_used_when_listening_on_it_and_connecting_to_it_succeed() {
        let chosen = listen_where_connectable(|| Ok("ipv6"), || panic!("ipv4 で待とうとした"));

        assert_eq!(chosen.ok(), Some("ipv6"));
    }

    #[test]
    fn ipv4_loopback_is_used_when_the_ipv6_loopback_fails() {
        let chosen = listen_where_connectable(|| refused("ipv6"), || Ok("ipv4"));

        assert_eq!(chosen.ok(), Some("ipv4"));
    }

    #[test]
    fn error_of_ipv4_is_returned_when_both_fail() {
        let chosen = listen_where_connectable(|| refused("ipv6"), || refused("ipv4"));

        assert_eq!(chosen.map_err(|e| e.to_string()), Err("ipv4".to_owned()));
    }

    #[test]
    fn connection_accepted_by_another_worker_is_taken_by_the_worker_of_its_token() {
        let arrivals = Arrivals::default();
        arrivals.expect(b"a");
        arrivals.expect(b"b");

        // a を待つスレッドが、b の接続を受け付けた
        let kept = arrivals.deliver(b"b", "b の接続");

        assert!(kept);
        assert_eq!(arrivals.take(b"a"), None);
        assert_eq!(arrivals.take(b"b"), Some("b の接続"));
    }

    #[test]
    fn second_connection_with_a_token_is_dropped_before_and_after_the_first_is_taken() {
        let arrivals = Arrivals::default();
        arrivals.expect(b"a");
        assert!(arrivals.deliver(b"a", "1つ目"));

        let before = arrivals.deliver(b"a", "取られる前の2つ目");
        let taken = arrivals.take(b"a");
        let after = arrivals.deliver(b"a", "取られた後の2つ目");

        assert_eq!((before, taken, after), (false, Some("1つ目"), false));
        assert_eq!(arrivals.take(b"a"), None);
    }

    #[test]
    fn connection_with_an_unknown_token_is_dropped() {
        let arrivals = Arrivals::default();
        arrivals.expect(b"a");

        let kept = arrivals.deliver(b"x", "知らない合言葉");

        assert!(!kept);
        assert_eq!(arrivals.take(b"x"), None);
        assert_eq!(arrivals.take(b"a"), None);
    }

    #[test]
    fn connection_for_a_worker_that_stopped_waiting_is_dropped() {
        let arrivals = Arrivals::default();
        arrivals.expect(b"a");
        assert!(arrivals.deliver(b"a", "届いていた接続"));

        arrivals.forget(b"a");
        let kept = arrivals.deliver(b"a", "後から来た接続");

        assert!(!kept);
        assert_eq!(arrivals.take(b"a"), None);
    }

    /// `listener` に接続して、合言葉 `token` の `hello` を送る。
    fn hello_from(listener: &Listener, token: &str) -> TcpStream {
        hello_from_address(listener.address(), token)
    }

    fn hello_from_address(address: SocketAddr, token: &str) -> TcpStream {
        let mut client = TcpStream::connect(address).expect("接続できる");
        let hello = crate::wire::Value::map(vec![
            ("type", crate::wire::Value::str("hello")),
            ("token", crate::wire::Value::str(token)),
        ]);
        write_message(&mut client, &hello).expect("送れる");
        client
    }

    /// 待ち始めてから `limit` を過ぎたら、待つのをやめる。
    fn within(limit: Duration) -> impl FnMut() -> io::Result<bool> {
        let started = std::time::Instant::now();
        move || Ok(started.elapsed() > limit)
    }

    const LIMIT: Duration = Duration::from_secs(5);

    fn is_from(stream: Option<&TcpStream>, client: &TcpStream) -> bool {
        stream.and_then(|s| s.peer_addr().ok()) == client.local_addr().ok()
    }

    /// 本体の側が `client` の接続を閉じたか。
    fn closed(client: &mut TcpStream) -> bool {
        client
            .set_read_timeout(Some(LIMIT))
            .expect("待つ上限を決められる");
        match client.read(&mut [0; 1]) {
            Ok(count) => count == 0,
            Err(error) => error.kind() == io::ErrorKind::ConnectionReset,
        }
    }

    #[test]
    fn connection_accepted_while_another_worker_waits_reaches_the_worker_of_its_token() {
        let listener = Listener::new().expect("待てる");
        let a = listener.expect(b"a".to_vec());
        let b = listener.expect(b"b".to_vec());
        // 受け付ける順は接続した順なので、a を待つ側が、先に b の接続を受け付ける
        let client_b = hello_from(&listener, "b");
        let client_a = hello_from(&listener, "a");

        let of_a = a.wait(&mut within(LIMIT)).expect("待てる");
        // b を待つ側は、受け付けずに、届いている接続を取る
        let of_b = b.wait(&mut || Ok(true)).expect("待てる");

        assert!(is_from(of_a.as_ref(), &client_a));
        assert!(is_from(of_b.as_ref(), &client_b));
    }

    #[test]
    fn connection_with_a_wrong_token_is_closed_and_the_worker_still_connects() {
        let listener = Listener::new().expect("待てる");
        let a = listener.expect(b"a".to_vec());
        let mut wrong = hello_from(&listener, "x");
        let client = hello_from(&listener, "a");

        let stream = a.wait(&mut within(LIMIT)).expect("待てる");

        assert!(is_from(stream.as_ref(), &client));
        assert!(closed(&mut wrong));
    }

    #[test]
    fn second_connection_with_a_used_token_is_closed_and_does_not_disturb_another_worker() {
        let listener = Listener::new().expect("待てる");
        let a = listener.expect(b"a".to_vec());
        let first = hello_from(&listener, "a");
        let of_a = a.wait(&mut within(LIMIT)).expect("待てる");
        let b = listener.expect(b"b".to_vec());
        let mut again = hello_from(&listener, "a");
        let client_b = hello_from(&listener, "b");

        let of_b = b.wait(&mut within(LIMIT)).expect("待てる");

        assert!(is_from(of_a.as_ref(), &first));
        assert!(is_from(of_b.as_ref(), &client_b));
        assert!(closed(&mut again));
    }

    #[test]
    fn worker_that_gives_up_stops_waiting_and_its_late_connection_is_closed() {
        let listener = Listener::new().expect("待てる");
        let a = listener.expect(b"a".to_vec());

        let stream = a.wait(&mut || Ok(true)).expect("待てる");
        drop(a);
        let mut late = hello_from(&listener, "a");
        let b = listener.expect(b"b".to_vec());
        let client_b = hello_from(&listener, "b");
        let of_b = b.wait(&mut within(LIMIT)).expect("待てる");

        assert!(stream.is_none());
        assert!(is_from(of_b.as_ref(), &client_b));
        assert!(closed(&mut late));
    }

    #[test]
    fn greeting_longer_than_the_bound_is_rejected_from_its_length_alone() {
        let mut long = u32::try_from(HELLO_BYTES).unwrap().to_be_bytes().to_vec();
        long.push(b'a');

        assert_eq!(greeting(&long), Greeting::Rejected);
        assert_eq!(greeting(&[0xff, 0xff, 0xff, 0xff]), Greeting::Rejected);
        assert_eq!(greeting(&[0, 0]), Greeting::Incomplete(4));
        assert_eq!(greeting(&[0, 0, 0, 3, b'x']), Greeting::Incomplete(7));
        assert_eq!(greeting(&[0, 0, 0, 1, b'x']), Greeting::Rejected);
    }

    #[test]
    fn greeting_with_a_token_is_read_when_it_is_complete() {
        let hello = crate::wire::Value::map(vec![
            ("type", crate::wire::Value::str("hello")),
            ("token", crate::wire::Value::str("a")),
        ]);
        let mut frame = Vec::new();
        write_message(&mut frame, &hello).expect("書ける");

        assert_eq!(greeting(&frame), Greeting::Token(b"a".to_vec()));
    }

    /// 合言葉を送らない(何も送らない、合わないものを送る、少しずつ送り続ける)接続が先に届いても、
    /// 1つだけ待っている側は、自分の接続をすぐに受け取る。
    #[test]
    fn strangers_that_connect_first_do_not_delay_the_only_waiter() {
        use std::io::Write as _;
        let listener = Listener::new().expect("待てる");
        let a = listener.expect(b"a".to_vec());
        let _silent = TcpStream::connect(listener.address()).expect("接続できる");
        let mut garbage = TcpStream::connect(listener.address()).expect("接続できる");
        garbage.write_all(&[0xff; 4096]).expect("書ける");
        let mut drip = TcpStream::connect(listener.address()).expect("接続できる");
        drip.write_all(&[0, 0, 0, 100]).expect("書ける");
        std::thread::sleep(Duration::from_millis(20));
        let client = hello_from(&listener, "a");

        let started = Instant::now();
        let stream = a.wait(&mut within(LIMIT)).expect("待てる");

        assert!(is_from(stream.as_ref(), &client));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    /// 合言葉を待つ接続の上限より多く、何も送らない接続が先に届いても、待っている側の接続は閉じられない。
    #[test]
    fn more_silent_connections_than_the_pending_limit_do_not_crowd_out_the_waiter() {
        let listener = Listener::new().expect("待てる");
        let a = listener.expect(b"a".to_vec());
        let address = listener.address();
        let (stream, started) = std::thread::scope(|scope| {
            let connecting = scope.spawn(move || {
                let silent: Vec<TcpStream> = (0..PENDING_LIMIT + 50)
                    .map(|_| TcpStream::connect(address).expect("接続できる"))
                    .collect();
                let client = hello_from_address(address, "a");
                (silent, client, Instant::now())
            });
            let stream = a.wait(&mut within(LIMIT)).expect("待てる");
            let (_silent, client, started) = connecting.join().expect("スレッドが終わる");
            assert!(is_from(stream.as_ref(), &client));
            (stream, started)
        });

        assert!(stream.is_some());
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn silent_connection_does_not_delay_the_worker_that_did_not_accept_it() {
        let listener = Listener::new().expect("待てる");
        let a = listener.expect(b"a".to_vec());
        let b = listener.expect(b"b".to_vec());
        // 何も送らない接続が先に届いても、どちらの側も待たされない
        let silent = TcpStream::connect(listener.address()).expect("接続できる");
        let client_a = hello_from(&listener, "a");
        let client_b = hello_from(&listener, "b");
        let (done, finished) = std::sync::mpsc::channel();

        let (of_a, of_b, first) = std::thread::scope(|scope| {
            let threads = [(&a, "a"), (&b, "b")].map(|(expected, name)| {
                let done = done.clone();
                scope.spawn(move || {
                    let stream = expected.wait(&mut within(HELLO_TIMEOUT * 2));
                    let _ignored = done.send(name);
                    stream.expect("待てる")
                })
            });
            // どちらも、何も送らない接続を閉じる前に、自分の接続を受け取って終わる
            let first = finished.recv_timeout(Duration::from_secs(2));
            // 何も送らない接続を閉じる
            drop(silent);
            let [of_a, of_b] = threads.map(|t| t.join().expect("スレッドが終わる"));
            (of_a, of_b, first)
        });

        assert!(first.is_ok(), "どちらも 2 秒以内に接続できなかった");
        assert!(is_from(of_a.as_ref(), &client_a));
        assert!(is_from(of_b.as_ref(), &client_b));
    }

    /// 確かめる側とは別に、`::1` で待ち、待っている間に接続できるか。
    fn ipv6_loopback_accepts_connections() -> bool {
        let Ok(listener) = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)) else {
            return false;
        };
        let Ok(address) = listener.local_addr() else {
            return false;
        };
        TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok()
    }

    #[test]
    fn listening_on_the_ipv6_loopback_succeeds_exactly_when_a_connection_to_it_succeeds() {
        assert_eq!(
            listen_on_ipv6_loopback().is_ok(),
            ipv6_loopback_accepts_connections()
        );
    }

    #[test]
    fn listener_on_the_ipv6_loopback_has_no_pending_connection() {
        // IPv6 のループバックに接続できない環境では、確かめるものが無い
        let Ok(listener) = listen_on_ipv6_loopback() else {
            return;
        };
        listener
            .set_nonblocking(true)
            .expect("待たないようにできる");

        let accepted = listener.accept();

        assert_eq!(
            accepted.map(|(_, peer)| peer).map_err(|e| e.kind()),
            Err(io::ErrorKind::WouldBlock)
        );
    }

    #[test]
    fn listener_on_the_ipv6_loopback_accepts_a_new_connection() {
        let Ok(listener) = listen_on_ipv6_loopback() else {
            return;
        };
        let client =
            TcpStream::connect(listener.local_addr().expect("アドレスがある")).expect("接続できる");

        let (_, peer) = listener.accept().expect("受け付けられる");

        assert_eq!(peer, client.local_addr().expect("アドレスがある"));
    }

    /// ループバックの TCP でつないだ組。`POLL_INTERVAL` の読み取りの上限時間を、本体と同じく受け取る側に付ける。
    fn connected_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let sender = TcpStream::connect(listener.local_addr().expect("address")).expect("connect");
        let (receiver, _) = listener.accept().expect("accept");
        receiver
            .set_read_timeout(Some(POLL_INTERVAL))
            .expect("set timeout");
        (sender, receiver)
    }

    #[test]
    fn spin_finds_bytes_that_are_already_there() {
        use std::io::Write as _;
        let (mut sender, receiver) = connected_pair();
        sender.write_all(b"x").expect("write");
        std::thread::sleep(Duration::from_millis(10));

        assert!(spin_until_readable(&receiver).expect("spin"));
    }

    #[test]
    fn spin_gives_up_after_the_limit_when_nothing_arrives() {
        let (_sender, receiver) = connected_pair();

        let started = Instant::now();
        let readable = spin_until_readable(&receiver).expect("spin");

        assert!(!readable);
        assert!(started.elapsed() >= SPIN_LIMIT, "{:?}", started.elapsed());
    }

    #[test]
    fn socket_waits_with_its_timeout_again_after_a_spin() {
        let (_sender, receiver) = connected_pair();
        // カーネルの時計の刻みに丸められた値
        let timeout = receiver.read_timeout().expect("timeout");
        spin_until_readable(&receiver).expect("spin");

        let started = Instant::now();
        let error = (&receiver).read(&mut [0; 1]).expect_err("nothing to read");

        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ),
            "{error:?}"
        );
        // 待たずに戻るままなら、すぐに戻る
        assert!(
            started.elapsed() >= POLL_INTERVAL / 2,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(receiver.read_timeout().expect("timeout"), timeout);
    }
}
