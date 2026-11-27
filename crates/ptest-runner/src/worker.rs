//! php ワーカーのプロセス1つ: 起動、接続、指示と返事のやり取り、終了。
//!
//! やり取りには、ループバックの TCP を使う。ワーカーの標準入力は空にし、標準出力と標準エラー出力に
//! 出たものは、出た時点で呼び出し側の `OutputSink` に渡す(ptest はそれを標準エラー出力に流す)。

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufReader, BufWriter, Read};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdout, Command as ProcessCommand, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::library::WORKER;
use crate::protocol::{Command, ProtocolError, Reply};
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
}

/// ワーカーとのやり取りが続けられなくなった。
#[derive(Debug)]
pub enum WorkerError {
    /// php を起動できなかった。
    Spawn(io::Error),
    /// ワーカーが返事をしないまま終わった。`output` は、最後に出した標準出力と標準エラー出力。
    Exited {
        status: Option<ExitStatus>,
        output: Vec<u8>,
    },
    /// ワーカーと通信できなかった。
    Io(io::Error),
    /// ワーカーの返事が読めなかった。
    Protocol(ProtocolError),
}

/// 終わったワーカーの出力のうち、メッセージに含める末尾の長さ(バイト)。
const TAIL_BYTES: usize = 4096;

/// 接続が切れたワーカー、終了を指示したワーカーが終わるのを待つ回数(5 ミリ秒ごと)。過ぎたら止める。
const EXIT_WAIT_STEPS: usize = 200;

/// ワーカーが終わってから、出力を流すスレッドが読み終えるのを待つ回数(5 ミリ秒ごと)。テストが残した
/// プロセスが出力のパイプを持っていると読み終わらないので、過ぎたら待たずに進む。
const FORWARD_WAIT_STEPS: usize = 40;

/// 返事を待つ間に、ワーカーのプロセスが終わったかを確かめる間隔。テストが残したプロセスが接続を
/// 持っていると、ワーカーが終わっても接続が切れないため。
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// 合言葉を送ってこない接続を待つ上限。
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// 起動中の php ワーカー1つ。
pub struct Worker {
    process: Process,
    reader: BufReader<TcpStream>,
    writer: BufWriter<TcpStream>,
}

/// ワーカーのプロセスと、その出力を読むスレッド。
struct Process {
    /// `PTEST_WORKER` の値。
    number: usize,
    child: Child,
    tail: Arc<Mutex<Vec<u8>>>,
    forwarders: Vec<JoinHandle<()>>,
}

impl Worker {
    /// ワーカーを起動し、接続されるまで待つ。
    pub fn start(config: &WorkerConfig, number: usize) -> Result<Worker, WorkerError> {
        Worker::start_unless(config, number, &|| false)
    }

    /// ワーカーを起動し、接続されるまで待つ。待つ間に `abandon` が true を返したら(実行を中止するとき)、
    /// 接続した後のワーカーと同じく、少し待ってから止める。
    pub fn start_unless(
        config: &WorkerConfig,
        number: usize,
        abandon: &dyn Fn() -> bool,
    ) -> Result<Worker, WorkerError> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(WorkerError::Io)?;
        let address = listener.local_addr().map_err(WorkerError::Io)?;
        let token = new_token();
        let mut child = Process::command(config)
            .env("PTEST_WORKER", number.to_string())
            .env("PTEST_CONNECT", address.to_string())
            .env("PTEST_TOKEN", &token)
            .spawn()
            .map_err(WorkerError::Spawn)?;
        let tail = Arc::new(Mutex::new(Vec::new()));
        let mut forwarders = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            forwarders.push(forward(Pipe::Out(stdout), number, config, &tail));
        }
        if let Some(stderr) = child.stderr.take() {
            forwarders.push(forward(Pipe::Err(stderr), number, config, &tail));
        }
        let mut process = Process {
            number,
            child,
            tail,
            forwarders,
        };
        let stream = process.accept(&listener, token.as_bytes(), abandon)?;
        let reader = BufReader::new(stream.try_clone().map_err(WorkerError::Io)?);
        Ok(Worker {
            process,
            reader,
            writer: BufWriter::new(stream),
        })
    }

    pub fn number(&self) -> usize {
        self.process.number
    }

    pub fn send(&mut self, command: &Command) -> Result<(), WorkerError> {
        match write_message(&mut self.writer, &command.to_value()) {
            Ok(()) => Ok(()),
            // 書けないのは、ワーカーが終わって接続が閉じたとき
            Err(_) => Err(self.process.exited()),
        }
    }

    /// 次の返事を待つ。ワーカーが返事をしないまま終わったら、そのことを返す。
    pub fn receive(&mut self) -> Result<Reply, WorkerError> {
        let mut watched = Watched {
            reader: &mut self.reader,
            child: &mut self.process.child,
            exited: false,
        };
        match read_message(&mut watched) {
            Ok(Some(value)) => Reply::from_value(&value).map_err(WorkerError::Protocol),
            Ok(None) | Err(_) => Err(self.process.exited()),
        }
    }

    /// 終了を指示して、終わるのを待つ。
    pub fn quit(self) -> Result<(), WorkerError> {
        self.quit_unless(&|| false)
    }

    /// 終了を指示して、終わるのを待つ。一定時間で終わらないか、待つ間に `abandon` が true を返したら
    /// (実行を中止するとき)、止める。終了を指示するのは全ての結果を受け取った後なので、終わり方
    /// (止めたか、終了の状態が 0 以外か)にかかわらず成功として扱う。
    pub fn quit_unless(mut self, abandon: &dyn Fn() -> bool) -> Result<(), WorkerError> {
        self.send(&Command::Quit)?;
        if self.process.wait_exit(abandon).is_none() {
            self.process.kill();
        }
        self.process.join_forwarders();
        Ok(())
    }

    /// ワーカーを止める。止まるまで待つ。
    pub fn kill(&mut self) {
        self.process.kill();
    }

    /// ワーカーが最後に標準出力と標準エラー出力に出した内容。
    pub fn last_output(&self) -> Vec<u8> {
        self.process.tail()
    }

    /// 別のスレッドから止めるためのもの。
    pub fn stopper(&self) -> Result<Stopper, WorkerError> {
        Ok(Stopper {
            stream: self.writer.get_ref().try_clone().map_err(WorkerError::Io)?,
        })
    }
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

impl Process {
    fn command(config: &WorkerConfig) -> ProcessCommand {
        let mut command = ProcessCommand::new(&config.php);
        command
            .arg(config.library.join(WORKER))
            .current_dir(&config.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// 合言葉を送ってきた接続を受け付ける。その前に php が終わるか、`abandon` が true を返したら、
    /// 終わるのを少し待ち(終わらなければ止めて)、終わったことを返す。
    fn accept(
        &mut self,
        listener: &TcpListener,
        token: &[u8],
        abandon: &dyn Fn() -> bool,
    ) -> Result<TcpStream, WorkerError> {
        listener.set_nonblocking(true).map_err(WorkerError::Io)?;
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Some(stream) = hello(stream, token) {
                        return Ok(stream);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if abandon() || self.child.try_wait().map_err(WorkerError::Io)?.is_some() {
                        return Err(self.exited());
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => return Err(WorkerError::Io(error)),
            }
        }
    }

    fn kill(&mut self) {
        let _ignored = self.child.kill();
        let _ignored = self.child.wait();
    }

    /// ワーカーが終わったときのエラー。プロセスが終わり、出力を読み終えるまで待つ。
    fn exited(&mut self) -> WorkerError {
        // 接続が切れても、終わる途中かもしれないので少し待つ。それでも残っていれば止める
        let status = self.wait_exit(&|| false);
        if status.is_none() {
            self.kill();
        }
        self.join_forwarders();
        WorkerError::Exited {
            status,
            output: self.tail(),
        }
    }

    /// プロセスが終わるのを、一定時間か、`abandon` が true を返すまで待つ。
    fn wait_exit(&mut self, abandon: &dyn Fn() -> bool) -> Option<ExitStatus> {
        for step in 0..=EXIT_WAIT_STEPS {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Some(status);
            }
            if step == EXIT_WAIT_STEPS || abandon() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    /// 出力を流すスレッドが読み終えるのを、少しだけ待つ。読み終えないスレッドは待たずに手放す
    /// (テストが残したプロセスがパイプを閉じたときに終わる)。
    fn join_forwarders(&mut self) {
        for _ in 0..FORWARD_WAIT_STEPS {
            if self.forwarders.iter().all(JoinHandle::is_finished) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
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

impl Drop for Process {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.kill();
        }
    }
}

/// 接続の最初のメッセージが、正しい合言葉の `hello` か確かめる。
fn hello(stream: TcpStream, token: &[u8]) -> Option<TcpStream> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(HELLO_TIMEOUT)).ok()?;
    let mut reader = &stream;
    let value = read_message(&mut reader).ok()??;
    match Reply::from_value(&value) {
        Ok(Reply::Hello { token: sent }) if sent == token => {
            stream.set_read_timeout(Some(POLL_INTERVAL)).ok()?;
            // 小さいメッセージを送るたびに、Nagle のアルゴリズムで相手の ACK を待たないようにする
            stream.set_nodelay(true).ok()?;
            Some(stream)
        }
        Ok(
            Reply::Hello { .. }
            | Reply::Ready
            | Reply::Loaded
            | Reply::LoadFailed { .. }
            | Reply::Cases { .. }
            | Reply::Result(_)
            | Reply::Done
            | Reply::Mismatch { .. }
            | Reply::Notice(_),
        )
        | Err(_) => None,
    }
}

/// ワーカーの返事を読む。返事が来ない間は、ワーカーのプロセスが終わったかを確かめ、終わっていて
/// 読めるものが残っていなければ、接続が切れたものとして扱う。待つ間の時間切れでは、読みかけの
/// メッセージを捨てずに読み続ける。
struct Watched<'a> {
    reader: &'a mut BufReader<TcpStream>,
    child: &'a mut Child,
    /// プロセスが終わったのを見たか。見た後にもう一度読んで、終わる前に書かれたものを読み残さない。
    exited: bool,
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
                    self.exited = matches!(self.child.try_wait(), Ok(Some(_)));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                result => return result,
            }
        }
    }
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

enum Pipe {
    Out(ChildStdout),
    Err(ChildStderr),
}

/// ワーカーの出力を読み続け、出た時点で渡し先に渡す。末尾は、終わったときのメッセージのために残す。
fn forward(
    pipe: Pipe,
    number: usize,
    config: &WorkerConfig,
    tail: &Arc<Mutex<Vec<u8>>>,
) -> JoinHandle<()> {
    let output = Arc::clone(&config.output);
    let tail = Arc::clone(tail);
    std::thread::spawn(move || {
        let mut reader: Box<dyn Read + Send> = match pipe {
            Pipe::Out(out) => Box::new(out),
            Pipe::Err(err) => Box::new(err),
        };
        let mut buffer = [0; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    let bytes = &buffer[..count];
                    output.write(number, bytes);
                    if let Ok(mut tail) = tail.lock() {
                        tail.extend_from_slice(bytes);
                        let excess = tail.len().saturating_sub(TAIL_BYTES);
                        tail.drain(..excess);
                    }
                }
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
