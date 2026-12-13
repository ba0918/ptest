use super::POLL_INTERVAL;
use crate::protocol::Reply;
use std::collections::HashMap;
use std::io::{self, Read};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// 受け付けた接続が合言葉を送り終えるのを待つ上限。過ぎたら閉じる。
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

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
    pub(super) fn expect(&self, token: Vec<u8>) -> Expected<'_> {
        self.arrivals.expect(&token);
        Expected {
            listener: self,
            token,
        }
    }
}

/// 合言葉1つの接続を待つもの。手放すと、その合言葉の接続を受け取らなくなる(後から届いたら閉じる)。
pub(super) struct Expected<'a> {
    listener: &'a Listener,
    token: Vec<u8>,
}

impl Expected<'_> {
    /// 自分の合言葉の接続が届くまで待つ。待つ間は、届いた接続を受け付けて合言葉を待たずに読み、その
    /// 合言葉のワーカーに渡す(`Listener::greet`)。合言葉を送らない接続は、誰も待たせない。自分の接続が
    /// まだ無いときに `give_up` が true を返したら、`None` を返す。
    pub(super) fn wait(
        &self,
        give_up: &mut dyn FnMut() -> io::Result<bool>,
    ) -> io::Result<Option<TcpStream>> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::write_message;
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
}
