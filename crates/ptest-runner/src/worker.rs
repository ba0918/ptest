//! php ワーカーのプロセス1つ: 起動、接続、指示と返事のやり取り、終了。
//!
//! やり取りには、ループバックの TCP を使う。ワーカーの標準入力は空にし、標準出力と標準エラー出力に
//! 出たものは、出た時点で呼び出し側の `OutputSink` に渡す(ptest はそれを標準エラー出力に流す)。

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufReader, BufWriter, Read};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdout, Command as ProcessCommand, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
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
        let listener = listen().map_err(WorkerError::Io)?;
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

/// `::1` で待つソケットに自分で接続して確かめるときの、接続と受け付けを待つ上限。
const PROBE_TIMEOUT: Duration = Duration::from_millis(250);

/// このプロセスで、IPv6 のループバックに接続できるか。まだ確かめていない。
const IPV6_UNKNOWN: u8 = 0;
/// どれかのスレッドが確かめている。
const IPV6_CHECKING: u8 = 1;
/// 確かめて、接続できた。
const IPV6_USABLE: u8 = 2;
/// 確かめて、接続できなかった。
const IPV6_UNUSABLE: u8 = 3;

/// 確かめている間に `::1` で作ったソケットについて、結果を待つ上限。確かめるのにかかる時間
/// (接続と受け付けで、長くても `PROBE_TIMEOUT` の 2 倍)より長くする。
const CHECK_WAIT: Duration = Duration::from_secs(1);

/// ワーカーの接続を待つソケットを作る。IPv6 のループバックに接続できれば `::1` で、できなければ
/// `127.0.0.1` で待つ。環境によっては、127.0.0.1 の往復が ::1 より数倍遅いため。接続できるかは、
/// 最初に作るソケット1つで確かめ、結果をこのプロセスの間覚えておく(確かめるたびに、確かめた接続が
/// TIME_WAIT で残るため)。
fn listen() -> io::Result<TcpListener> {
    static IPV6: AtomicU8 = AtomicU8::new(IPV6_UNKNOWN);
    listen_on(
        &IPV6,
        CHECK_WAIT,
        listen_on_ipv6_loopback,
        || TcpListener::bind((Ipv6Addr::LOCALHOST, 0)),
        || TcpListener::bind((Ipv4Addr::LOCALHOST, 0)),
    )
}

/// `ipv6` の状態に従って待つ。
///
/// - まだ確かめていなければ、このスレッドが `checked`(`::1` で待ち、接続できることを確かめる)で
///   待ち、結果を `ipv6` に記録する。失敗したら `ipv4` で待つ。
/// - ほかのスレッドが確かめている間なら(ワーカーは並んで起動する)、`plain`(`::1` で待つだけ)で
///   待ってから、結果を `wait` まで待つ。接続できなければ、または結果が出なければ、`ipv4` で待ち直す。
///   ソケットを作るのに時間がかかる環境があるので、作るのは結果を待たずに始める。
/// - 接続できたなら、`plain` で待つ。失敗したら、このソケットだけ `ipv4` で待つ(待てないことは
///   接続できないことと違うので、記録は変えない)。
/// - 接続できなかったなら、`ipv4` で待つ。
///
/// `ipv4` も失敗したら、そのエラーを返す。
fn listen_on<T>(
    ipv6: &AtomicU8,
    wait: Duration,
    checked: impl FnOnce() -> io::Result<T>,
    plain: impl FnOnce() -> io::Result<T>,
    ipv4: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let state = ipv6.compare_exchange(
        IPV6_UNKNOWN,
        IPV6_CHECKING,
        Ordering::Relaxed,
        Ordering::Relaxed,
    );
    match state {
        Ok(_) => match checked() {
            Ok(listener) => {
                ipv6.store(IPV6_USABLE, Ordering::Relaxed);
                Ok(listener)
            }
            Err(_) => {
                ipv6.store(IPV6_UNUSABLE, Ordering::Relaxed);
                ipv4()
            }
        },
        Err(IPV6_CHECKING) => match plain() {
            Ok(listener) if checked_by_another(ipv6, wait) == IPV6_USABLE => Ok(listener),
            Ok(_) | Err(_) => ipv4(),
        },
        Err(IPV6_USABLE) => plain().or_else(|_| ipv4()),
        Err(_) => ipv4(),
    }
}

/// ほかのスレッドが確かめ終わるのを、`wait` まで待つ。確かめ終えた後の状態を返す。
fn checked_by_another(ipv6: &AtomicU8, wait: Duration) -> u8 {
    let started = std::time::Instant::now();
    loop {
        let state = ipv6.load(Ordering::Relaxed);
        if state != IPV6_CHECKING || started.elapsed() >= wait {
            return state;
        }
        std::thread::sleep(Duration::from_micros(100));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(what: &str) -> io::Result<&'static str> {
        Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            what.to_owned(),
        ))
    }

    fn not_called(what: &str) -> impl FnOnce() -> io::Result<&'static str> {
        let what = what.to_owned();
        move || panic!("{what} で待とうとした")
    }

    /// 確かめている間に作ったソケットについて、結果を待つ上限。テストでは結果が既に出ているので、
    /// 待つことはない。
    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn listener_whose_check_succeeds_is_used_and_marks_ipv6_usable() {
        let ipv6 = AtomicU8::new(IPV6_UNKNOWN);

        let chosen = listen_on(
            &ipv6,
            WAIT,
            || Ok("checked"),
            not_called("plain"),
            not_called("ipv4"),
        );

        assert_eq!(chosen.ok(), Some("checked"));
        assert_eq!(ipv6.load(Ordering::Relaxed), IPV6_USABLE);
    }

    #[test]
    fn ipv6_is_not_checked_again_after_a_check_succeeds() {
        let ipv6 = AtomicU8::new(IPV6_UNKNOWN);
        let first = listen_on(
            &ipv6,
            WAIT,
            || Ok("checked"),
            not_called("plain"),
            not_called("ipv4"),
        );

        let second = listen_on(
            &ipv6,
            WAIT,
            not_called("checked"),
            || Ok("plain"),
            not_called("ipv4"),
        );

        assert_eq!((first.ok(), second.ok()), (Some("checked"), Some("plain")));
    }

    #[test]
    fn failed_check_listens_on_ipv4_and_marks_ipv6_unusable() {
        let ipv6 = AtomicU8::new(IPV6_UNKNOWN);

        let chosen = listen_on(
            &ipv6,
            WAIT,
            || refused("checked"),
            not_called("plain"),
            || Ok("ipv4"),
        );

        assert_eq!(chosen.ok(), Some("ipv4"));
        assert_eq!(ipv6.load(Ordering::Relaxed), IPV6_UNUSABLE);
    }

    #[test]
    fn ipv6_is_not_tried_once_marked_unusable() {
        let ipv6 = AtomicU8::new(IPV6_UNUSABLE);

        let chosen = listen_on(
            &ipv6,
            WAIT,
            not_called("checked"),
            not_called("plain"),
            || Ok("ipv4"),
        );

        assert_eq!(chosen.ok(), Some("ipv4"));
    }

    #[test]
    fn failed_plain_listen_on_usable_ipv6_listens_on_ipv4_and_keeps_ipv6_usable() {
        let ipv6 = AtomicU8::new(IPV6_USABLE);

        let chosen = listen_on(
            &ipv6,
            WAIT,
            not_called("checked"),
            || refused("plain"),
            || Ok("ipv4"),
        );

        assert_eq!(chosen.ok(), Some("ipv4"));
        assert_eq!(ipv6.load(Ordering::Relaxed), IPV6_USABLE);
    }

    #[test]
    fn listener_made_during_a_check_is_kept_when_the_check_succeeds() {
        let ipv6 = AtomicU8::new(IPV6_CHECKING);

        // 別のスレッドの確認が、このソケットを作る間に成功した
        let chosen = listen_on(
            &ipv6,
            WAIT,
            not_called("checked"),
            || {
                ipv6.store(IPV6_USABLE, Ordering::Relaxed);
                Ok("plain")
            },
            not_called("ipv4"),
        );

        assert_eq!(chosen.ok(), Some("plain"));
    }

    #[test]
    fn listener_made_during_a_check_is_replaced_by_ipv4_when_the_check_fails() {
        let ipv6 = AtomicU8::new(IPV6_CHECKING);

        // 別のスレッドの確認が、このソケットを作る間に失敗した
        let chosen = listen_on(
            &ipv6,
            WAIT,
            not_called("checked"),
            || {
                ipv6.store(IPV6_UNUSABLE, Ordering::Relaxed);
                Ok("plain")
            },
            || Ok("ipv4"),
        );

        assert_eq!(chosen.ok(), Some("ipv4"));
    }

    #[test]
    fn listener_made_during_a_check_is_replaced_by_ipv4_when_no_result_comes_in_time() {
        let ipv6 = AtomicU8::new(IPV6_CHECKING);

        let chosen = listen_on(
            &ipv6,
            Duration::ZERO,
            not_called("checked"),
            || Ok("plain"),
            || Ok("ipv4"),
        );

        assert_eq!(chosen.ok(), Some("ipv4"));
        assert_eq!(ipv6.load(Ordering::Relaxed), IPV6_CHECKING);
    }

    #[test]
    fn error_of_ipv4_is_returned_when_both_fail() {
        let ipv6 = AtomicU8::new(IPV6_UNKNOWN);

        let chosen = listen_on(
            &ipv6,
            WAIT,
            || refused("checked"),
            not_called("plain"),
            || refused("ipv4"),
        );

        assert_eq!(chosen.map_err(|e| e.to_string()), Err("ipv4".to_owned()));
    }

    #[test]
    fn only_one_of_the_listeners_made_at_the_same_time_checks_ipv6() {
        let ipv6 = AtomicU8::new(IPV6_UNKNOWN);
        let checks = std::sync::atomic::AtomicUsize::new(0);

        let chosen: Vec<_> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        listen_on(
                            &ipv6,
                            WAIT,
                            || {
                                checks.fetch_add(1, Ordering::Relaxed);
                                std::thread::sleep(Duration::from_millis(50));
                                Ok("checked")
                            },
                            || Ok("plain"),
                            not_called("ipv4"),
                        )
                        .ok()
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|t| t.join().expect("スレッドが終わる"))
                .collect()
        });

        assert_eq!(checks.load(Ordering::Relaxed), 1);
        assert!(chosen.iter().all(Option::is_some), "{chosen:?}");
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
}
