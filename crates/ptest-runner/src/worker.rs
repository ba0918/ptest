//! php ワーカーのプロセス1つ: 起動、接続、指示と返事のやり取り、終了。
//!
//! やり取りには、ループバックの TCP を使う。ワーカーの標準入力は空にし、標準出力と標準エラー出力に
//! 出たものは、出た時点で呼び出し側の `OutputSink` に渡す(ptest はそれを標準エラー出力に流す)。

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufReader, BufWriter, Read};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdout, Command as ProcessCommand, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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
    /// ワーカーの環境変数 `XDEBUG_MODE` にする値。`None` なら、利用者の環境のままにする。
    pub xdebug_mode: Option<String>,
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
        let token = new_token();
        // php を起動する前に待ち始める。ほかのワーカーを待つスレッドが、先にこの接続を受け付けても渡せるよう
        let expected = listener.expect(token.clone().into_bytes());
        let mut child = Process::command(config)
            .env("PTEST_WORKER", number.to_string())
            .env("PTEST_CONNECT", listener.address().to_string())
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
        let stream = process.accept(&expected, abandon)?;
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
        if let Some(mode) = &config.xdebug_mode {
            command.env("XDEBUG_MODE", mode);
        }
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

/// ワーカーの接続を待つソケット。1回の実行で1つ作り、並んで起動するワーカーで共有する(待ち始める
/// 処理は、環境によっては1回 10 ミリ秒ほどかかり、ワーカーごとに作ると、その数だけ直列にかかるため)。
/// ワーカーごとに合言葉を決め、どのワーカーを待つスレッドが受け付けた接続も、`hello` の合言葉の
/// ワーカーに渡す。手放すと閉じて、そのアドレスには接続できなくなる。
pub struct Listener {
    socket: TcpListener,
    address: SocketAddr,
    arrivals: Arrivals<TcpStream>,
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
        })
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
    /// 自分の合言葉の接続が届くまで待つ。待つ間は、届いた接続を受け付けて合言葉を読み、その合言葉の
    /// ワーカーに渡す。合言葉を読む間は何も占有しないので、何も送らない接続は、それを受け付けた
    /// スレッドだけを(長くても `HELLO_TIMEOUT`)待たせる。受け付ける接続が無いときに `give_up` が
    /// true を返したら、`None` を返す。
    fn wait(&self, give_up: &mut dyn FnMut() -> io::Result<bool>) -> io::Result<Option<TcpStream>> {
        let Listener {
            socket, arrivals, ..
        } = self.listener;
        loop {
            if let Some(stream) = arrivals.take(&self.token) {
                return Ok(Some(stream));
            }
            match socket.accept() {
                Ok((stream, _)) => {
                    if let Some((stream, token)) = hello(stream) {
                        arrivals.deliver(&token, stream);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if give_up()? {
                        return Ok(None);
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => return Err(error),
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

/// 接続の最初のメッセージが `hello` なら、接続と、送ってきた合言葉を返す。
fn hello(stream: TcpStream) -> Option<(TcpStream, Vec<u8>)> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(HELLO_TIMEOUT)).ok()?;
    let mut reader = &stream;
    let value = read_message(&mut reader).ok()??;
    match Reply::from_value(&value) {
        Ok(Reply::Hello { token }) => {
            stream.set_read_timeout(Some(POLL_INTERVAL)).ok()?;
            // 小さいメッセージを送るたびに、Nagle のアルゴリズムで相手の ACK を待たないようにする
            stream.set_nodelay(true).ok()?;
            Some((stream, token))
        }
        Ok(
            Reply::Ready
            | Reply::Loaded
            | Reply::LoadFailed { .. }
            | Reply::Cases { .. }
            | Reply::Start { .. }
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
        let mut client = TcpStream::connect(listener.address()).expect("接続できる");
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
    fn silent_connection_does_not_delay_the_worker_that_did_not_accept_it() {
        let listener = Listener::new().expect("待てる");
        let a = listener.expect(b"a".to_vec());
        let b = listener.expect(b"b".to_vec());
        // 何も送らない接続を先に受け付けた側は、合言葉を待つ(最長 HELLO_TIMEOUT)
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
            // もう一方は、合言葉を待っている間に、自分の接続を受け取って終わる
            let first = finished.recv_timeout(Duration::from_secs(2));
            // 何も送らない接続を閉じて、合言葉を待っている側を先に進める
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
}
