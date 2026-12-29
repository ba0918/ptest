//! 手元だけで待ち受ける HTTP サーバー。GET と HEAD に、1つの接続で1回だけ応える。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use super::models::Models;
use super::page::{self, Page};
use super::{detail, file, list};

/// リクエストのヘッダーの大きさの上限。
const HEAD_LIMIT: usize = 32 * 1024;

/// 上限を超えたヘッダーの残りを、読んで捨てる大きさの上限。
const DISCARD_LIMIT: u64 = 1024 * 1024;

/// ヘッダーを読み終えるまでと、応答を送り終えるまでの、それぞれの時間の上限。
const TIME_LIMIT: Duration = Duration::from_secs(10);

/// 同時に相手をする接続の数の上限。ブラウザーは、使わない接続を先にいくつか開くことがあるので、それより十分に
/// 多くする。超えた接続は、OS が待たせておく。
const CONNECTIONS: usize = 64;

const HTML: &str = "text/html; charset=utf-8";

/// 応答の全てに付けるヘッダー。外のものを読み込ませず、他のサイトのページに埋め込ませない。
const COMMON_HEADERS: &str = "Cache-Control: no-store\r\n\
X-Content-Type-Options: nosniff\r\n\
Referrer-Policy: no-referrer\r\n\
Cross-Origin-Resource-Policy: same-origin\r\n\
Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'\r\n\
Connection: close\r\n";

pub fn serve(listener: &TcpListener, port: u16, models: &Arc<Models>) -> ! {
    let (freed, free) = mpsc::channel();
    for _ in 0..CONNECTIONS {
        // 受け取る側は、この関数の終わりまである
        let _ignored = freed.send(());
    }
    loop {
        // 送る側の `freed` がここにあるので、失敗しない
        let _ignored = free.recv();
        let place = Place(freed.clone());
        let (stream, _) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(_) => {
                // 開けるファイルの数の上限などは、他の接続が終わると直る
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
        };
        let models = Arc::clone(models);
        // スレッドを作れなければ、その接続を閉じて次を待つ
        let _ignored = std::thread::Builder::new().spawn(move || {
            let _place = place;
            // 読み書きの失敗は、相手が閉じたか待たせすぎたもので、応える相手がいない
            let _ignored = answer(&stream, port, &models);
        });
    }
}

/// [`CONNECTIONS`] のうちの1つ。手放すと、次の接続が使う。
struct Place(mpsc::Sender<()>);

impl Drop for Place {
    fn drop(&mut self) {
        let _ignored = self.0.send(());
    }
}

/// `until` までに終わらない読み書きを失敗にする接続。1回ごとの上限だけでは、少しずつ送る相手に終わりが無い。
struct Timed<'s> {
    stream: &'s TcpStream,
    until: Instant,
}

impl Timed<'_> {
    fn new(stream: &TcpStream) -> Timed<'_> {
        Timed {
            stream,
            until: Instant::now() + TIME_LIMIT,
        }
    }

    fn left(&self) -> std::io::Result<Option<Duration>> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        Ok(Some(left))
    }
}

impl Read for Timed<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.stream.set_read_timeout(self.left()?)?;
        self.stream.read(buffer)
    }
}

impl Write for Timed<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.stream.set_write_timeout(self.left()?)?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

fn answer(stream: &TcpStream, port: u16, models: &Models) -> std::io::Result<()> {
    stream.set_nodelay(true)?;
    let head = read_head(&mut Timed::new(stream))?;
    let (response, with_body) = respond(&head, port, models);
    let unread = matches!(head, Head::TooLong(_));
    let mut bytes = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{COMMON_HEADERS}\r\n",
        response.status,
        response.content_type,
        response.body.len()
    )
    .into_bytes();
    if with_body {
        bytes.extend_from_slice(response.body.as_bytes());
    }
    let mut timed = Timed::new(stream);
    timed.write_all(&bytes)?;
    stream.shutdown(std::net::Shutdown::Write)?;
    if unread {
        // 読み残したまま閉じると、届いていない応答が相手の側で捨てられることがある
        std::io::copy(&mut timed.take(DISCARD_LIMIT), &mut std::io::sink())?;
    }
    Ok(())
}

/// 読んだ、リクエストの行とヘッダー。
enum Head {
    /// 空行までの全部。
    Complete(Vec<u8>),
    /// 空行の前に相手が送り終えた。
    Incomplete(Vec<u8>),
    /// [`HEAD_LIMIT`] までに空行が無い。
    TooLong(Vec<u8>),
}

fn read_head(stream: &mut impl Read) -> std::io::Result<Head> {
    const END: &[u8] = b"\r\n\r\n";
    let mut head = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let seen = head.len();
        let room = chunk.len().min(HEAD_LIMIT - seen);
        if room == 0 {
            return Ok(Head::TooLong(head));
        }
        match stream.read(&mut chunk[..room])? {
            0 => return Ok(Head::Incomplete(head)),
            count => head.extend_from_slice(&chunk[..count]),
        }
        // 空行は、前に読んだ分とまたがることがある
        let from = seen.saturating_sub(END.len() - 1);
        if let Some(at) = head[from..].windows(END.len()).position(|w| w == END) {
            head.truncate(from + at + END.len());
            return Ok(Head::Complete(head));
        }
    }
}

struct Response {
    status: &'static str,
    content_type: &'static str,
    body: String,
}

impl Response {
    fn empty(status: &'static str) -> Response {
        Response {
            status,
            content_type: "text/plain; charset=utf-8",
            body: String::new(),
        }
    }
}

impl From<Page> for Response {
    fn from(page: Page) -> Response {
        let (status, body) = match page {
            Page::Found(body) => ("200 OK", body),
            Page::Missing(body) => ("404 Not Found", body),
            Page::Failed(body) => ("500 Internal Server Error", body),
        };
        Response {
            status,
            content_type: HTML,
            body,
        }
    }
}

/// `head` への応答と、本文を送るか。
fn respond(head: &Head, port: u16, models: &Models) -> (Response, bool) {
    let (Head::Complete(read) | Head::Incomplete(read) | Head::TooLong(read)) = head;
    // 他のサイトのページが、自分の名前を 127.0.0.1 に向けてソースを読むのを防ぐ。何を求めたかより先に確かめる
    if !names_this_server(read, port) {
        return (Response::empty("403 Forbidden"), true);
    }
    // 途中までのヘッダーでは、この後に別の `Host` が続いたかもしれない
    let head = match head {
        Head::Complete(head) => head,
        Head::Incomplete(_) => return (Response::empty("400 Bad Request"), true),
        Head::TooLong(_) => {
            return (Response::empty("431 Request Header Fields Too Large"), true);
        }
    };
    let line = head.split(|&b| b == b'\r').next().unwrap_or_default();
    let line = String::from_utf8_lossy(line);
    let mut words = line.split(' ');
    let (method, target) = (
        words.next().unwrap_or_default(),
        words.next().unwrap_or_default(),
    );
    if method != "GET" && method != "HEAD" {
        return (Response::empty("405 Method Not Allowed"), true);
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    (route(path, &Query::parse(query), models), method == "GET")
}

fn route(path: &str, query: &Query, models: &Models) -> Response {
    let asset = |content_type, body: &str| Response {
        status: "200 OK",
        content_type,
        body: body.to_owned(),
    };
    match path {
        "/" => page::with_model(models, |model| list::page(model, query)).into(),
        "/file" => page::with_model(models, |model| file::page(model, query)).into(),
        "/detail" => {
            page::fragment_with_model(models, |model| detail::fragment(model, query)).into()
        }
        "/style.css" => asset("text/css; charset=utf-8", page::STYLE),
        "/app.js" => asset("text/javascript; charset=utf-8", page::SCRIPT),
        _ => page::missing().into(),
    }
}

/// `Host` が1つだけあり、待ち受けているアドレスとポートか。
fn names_this_server(head: &[u8], port: u16) -> bool {
    let hosts: Vec<&[u8]> = head
        .split(|&b| b == b'\n')
        .skip(1)
        .take_while(|line| !line.trim_ascii().is_empty())
        .filter_map(|line| {
            let colon = line.iter().position(|&b| b == b':')?;
            line[..colon]
                .eq_ignore_ascii_case(b"host")
                .then(|| line[colon + 1..].trim_ascii())
        })
        .collect();
    let [host] = hosts[..] else { return false };
    ["127.0.0.1", "localhost"]
        .iter()
        .any(|name| host.eq_ignore_ascii_case(format!("{name}:{port}").as_bytes()))
}

/// URL の `?` の後の、名前と値。
pub struct Query(Vec<(String, String)>);

impl Query {
    fn parse(text: &str) -> Query {
        Query(
            text.split('&')
                .filter(|pair| !pair.is_empty())
                .map(|pair| {
                    let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                    (decode(name), decode(value))
                })
                .collect(),
        )
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.get(name)?.parse().ok()
    }
}

fn decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        let code = (first == b'%')
            .then(|| tail.get(..2))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        rest = match code {
            Some(byte) => {
                bytes.push(byte);
                &tail[2..]
            }
            None => {
                bytes.push(if first == b'+' { b' ' } else { first });
                tail
            }
        };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_that_keeps_arriving_is_given_up_at_the_time_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut sender = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        sender.write_all(b"GET / HTTP/1.1\r\n").unwrap();

        let read = read_head(&mut Timed {
            stream: &stream,
            until: Instant::now(),
        });

        assert_eq!(read.err().unwrap().kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn only_one_host_naming_the_listening_address_and_port_is_accepted() {
        let head = |hosts: &str| format!("GET / HTTP/1.1\r\n{hosts}Accept: */*\r\n\r\n");
        for good in [
            "Host: 127.0.0.1:80\r\n",
            "host:LocalHost:80\r\n",
            "HOST: \tlocalhost:80 \r\n",
        ] {
            assert!(names_this_server(head(good).as_bytes(), 80), "{good}");
        }
        for bad in [
            "",
            "Host:\r\n",
            "Host: 127.0.0.1\r\n",
            "Host: 127.0.0.1:81\r\n",
            "Host: 127.0.0.1:80.evil.test\r\n",
            "Host: evil.test:80\r\n",
            "Host: [::1]:80\r\n",
            "Host: 127.0.0.1:80\r\nHost: evil.test\r\n",
            "X: 1\r\n\r\nHost: 127.0.0.1:80\r\n",
        ] {
            assert!(!names_this_server(head(bad).as_bytes(), 80), "{bad}");
        }
    }

    #[test]
    fn query_values_are_percent_decoded_once() {
        let query = Query::parse("path=a%2Fb%20c+d&x=%252e&bad=%zz%4&empty");
        assert_eq!(query.get("path"), Some("a/b c d"));
        assert_eq!(query.get("x"), Some("%2e"));
        assert_eq!(query.get("bad"), Some("%zz%4"));
        assert_eq!(query.get("empty"), Some(""));
        assert_eq!(query.get("none"), None);
    }
}
