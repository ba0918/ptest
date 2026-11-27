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

/// 接続が切れたワーカーが終わるのを待つ回数(5 ミリ秒ごと)。
const EXIT_WAIT_STEPS: usize = 200;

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
        let stream = process.accept(&listener, token.as_bytes())?;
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
        match read_message(&mut self.reader) {
            Ok(Some(value)) => Reply::from_value(&value).map_err(WorkerError::Protocol),
            Ok(None) | Err(_) => Err(self.process.exited()),
        }
    }

    /// 終了を指示して、終わるのを待つ。
    pub fn quit(mut self) -> Result<(), WorkerError> {
        self.send(&Command::Quit)?;
        let status = self.process.child.wait().map_err(WorkerError::Io)?;
        self.process.join_forwarders();
        if status.success() {
            Ok(())
        } else {
            Err(WorkerError::Exited {
                status: Some(status),
                output: self.process.tail(),
            })
        }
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

    /// 合言葉を送ってきた接続を受け付ける。その前に php が終わったら、そのことを返す。
    fn accept(&mut self, listener: &TcpListener, token: &[u8]) -> Result<TcpStream, WorkerError> {
        listener.set_nonblocking(true).map_err(WorkerError::Io)?;
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Some(stream) = hello(stream, token) {
                        return Ok(stream);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if self.child.try_wait().map_err(WorkerError::Io)?.is_some() {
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
        let status = match self.child.try_wait() {
            Ok(Some(status)) => Some(status),
            // 接続が切れても、終わる途中かもしれないので少し待つ。それでも残っていれば止める
            Ok(None) | Err(_) => {
                let mut status = None;
                for _ in 0..EXIT_WAIT_STEPS {
                    std::thread::sleep(Duration::from_millis(5));
                    if let Ok(Some(exited)) = self.child.try_wait() {
                        status = Some(exited);
                        break;
                    }
                }
                if status.is_none() {
                    self.kill();
                }
                status
            }
        };
        self.join_forwarders();
        WorkerError::Exited {
            status,
            output: self.tail(),
        }
    }

    fn join_forwarders(&mut self) {
        for forwarder in self.forwarders.drain(..) {
            let _ignored = forwarder.join();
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
            stream.set_read_timeout(None).ok()?;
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
