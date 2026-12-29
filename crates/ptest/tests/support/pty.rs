//! 擬似端末で ptest を実行し、端末に書かれたバイト列を読む補助と、それを再生する小さな端末。

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};

const RUN_LIMIT: Duration = Duration::from_secs(120);

/// 擬似端末で実行した結果。
pub struct Ran {
    /// 端末に書かれたバイト列(標準出力と標準エラー出力)。
    pub bytes: Vec<u8>,
    pub status: ExitStatus,
}

impl Ran {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    /// 実行の最後の画面の行(端末の高さを超えて流れた行も含む)。
    pub fn screen(&self) -> Vec<String> {
        replay(&self.text())
    }

    /// 書き換えのために、カーソルを一度に上へ戻した行の数の最大。
    pub fn most_rewritten(&self) -> usize {
        let text = self.text();
        let mut most = 0;
        let mut rest = text.as_str();
        while let Some(at) = rest.find("\u{1b}[") {
            rest = &rest[at + 2..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if rest[digits.len()..].starts_with('A') {
                most = most.max(digits.parse().unwrap_or(1));
            }
        }
        most
    }
}

/// 高さ `rows`、幅 `cols` の擬似端末を標準出力と標準エラー出力にして `command` を実行する。標準入力は空。
pub fn run(command: Command, rows: u16, cols: u16) -> Ran {
    run_watched(command, rows, cols, |_, _| {})
}

/// [`run`]。終わるまで繰り返し、それまでに端末に書かれたものとプロセスの番号を `watch` に渡す。
pub fn run_watched(
    mut command: Command,
    rows: u16,
    cols: u16,
    mut watch: impl FnMut(&str, u32),
) -> Ran {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)
        .expect("擬似端末を開ける");
    grantpt(&master).expect("擬似端末を使える");
    unlockpt(&master).expect("擬似端末を使える");
    tcsetwinsize(
        &master,
        Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )
    .expect("端末の大きさを決められる");
    let name = ptsname(&master, Vec::new()).expect("擬似端末の名前を得られる");
    let slave = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(rustix::fs::OFlags::NOCTTY.bits() as i32)
        .open(OsStr::from_bytes(name.as_bytes()))
        .expect("擬似端末の子の側を開ける");
    command
        .stdin(Stdio::null())
        .stdout(slave.try_clone().expect("複製できる"))
        .stderr(slave);
    let mut child = command.spawn().expect("ptest を起動できる");
    // 子の側を閉じておかないと、子が終わっても読み終わらない
    drop(command);
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let reader = {
        let bytes = Arc::clone(&bytes);
        let mut master = File::from(master);
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            // 子の側が全て閉じると、Linux では EIO になる
            while let Ok(n @ 1..) = master.read(&mut buffer) {
                bytes
                    .lock()
                    .expect("読んだバイト列を足せる")
                    .extend_from_slice(&buffer[..n]);
            }
        })
    };
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("終了の状態を読める") {
            break status;
        }
        if started.elapsed() > RUN_LIMIT {
            let _ignored = child.kill();
            panic!("ptest が {RUN_LIMIT:?} で終わらない");
        }
        let written = bytes.lock().expect("読んだバイト列を取れる").clone();
        watch(&String::from_utf8_lossy(&written), child.id());
        std::thread::sleep(Duration::from_millis(10));
    };
    // php のワーカーが少し遅れて端末を閉じることがあるので、読み終わるのを少し待つ
    let waited = Instant::now();
    while !reader.is_finished() && waited.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let bytes = bytes.lock().expect("読んだバイト列を取れる").clone();
    Ran { bytes, status }
}

/// 端末に書かれた `text` を再生した、最後の画面の行。幅で折り返さず、流れた行も残す。扱う制御文字は、
/// CR、LF、カーソルを上へ(`CSI n A`)、画面とその行の右を消す(`CSI J`、`CSI K`)だけで、他の CSI は無視する。
pub fn replay(text: &str) -> Vec<String> {
    let mut lines: Vec<Vec<char>> = vec![Vec::new()];
    let (mut row, mut col) = (0usize, 0usize);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => col = 0,
            '\n' => {
                row += 1;
                col = 0;
                if lines.len() <= row {
                    lines.push(Vec::new());
                }
            }
            '\u{1b}' if chars.peek() == Some(&'[') => {
                chars.next();
                let mut params = String::new();
                let mut fin = ' ';
                for p in chars.by_ref() {
                    if p.is_ascii_digit() || p == ';' || p == '?' {
                        params.push(p);
                    } else {
                        fin = p;
                        break;
                    }
                }
                let n = params.parse::<usize>().unwrap_or(1).max(1);
                match fin {
                    'A' => row = row.saturating_sub(n),
                    'J' => {
                        lines[row].truncate(col);
                        lines.truncate(row + 1);
                    }
                    'K' => lines[row].truncate(col),
                    _ => {}
                }
            }
            c => {
                let line = &mut lines[row];
                if line.len() <= col {
                    line.resize(col, ' ');
                    line.push(c);
                } else {
                    line[col] = c;
                }
                col += 1;
            }
        }
    }
    let mut lines: Vec<String> = lines
        .into_iter()
        .map(|l| l.into_iter().collect::<String>().trim_end().to_owned())
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}
