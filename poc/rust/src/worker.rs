//! php ワーカーを子プロセスとして起動し、標準入出力の1行1件の JSON でやり取りする。

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

pub struct Worker {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
    pub pid: u32,
}

#[derive(Debug)]
pub enum RecvError {
    Timeout,
    /// 応答を返さずに標準出力が閉じた(プロセスが終わった)。
    Closed,
}

impl Worker {
    /// `cmd` は php のコマンドラインとワーカーの引数。
    pub fn spawn(cmd: &[String]) -> Worker {
        let mut child = Command::new(&cmd[0])
            .args(&cmd[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("php ワーカーを起動できない");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::with_capacity(1 << 20, stdout);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        let pid = child.id();
        Worker { child, stdin, rx, pid }
    }

    pub fn send(&mut self, v: &Value) -> bool {
        let mut s = serde_json::to_string(v).unwrap();
        s.push('\n');
        self.stdin.write_all(s.as_bytes()).is_ok() && self.stdin.flush().is_ok()
    }

    /// 1行を受け取る。JSON でない行は、やり取りが壊れたことを意味するので止める。
    pub fn recv(&self, timeout: Duration) -> Result<Value, RecvError> {
        match self.rx.recv_timeout(timeout) {
            Ok(line) => Ok(serde_json::from_str(&line)
                .unwrap_or_else(|_| panic!("ワーカーの標準出力に JSON でない行: {line:?}"))),
            Err(RecvTimeoutError::Timeout) => Err(RecvError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(RecvError::Closed),
        }
    }

    pub fn request(&mut self, v: &Value, timeout: Duration) -> Result<Value, RecvError> {
        if !self.send(v) {
            return Err(RecvError::Closed);
        }
        self.recv(timeout)
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// 終わったプロセスを待ち、終わらせたシグナルの番号を返す(シグナルで終わっていなければ None)。
    pub fn wait_signal(&mut self) -> Option<i32> {
        self.child.wait().ok().and_then(|s| s.signal())
    }

    pub fn quit(mut self) {
        let _ = self.send(&serde_json::json!({"cmd": "quit"}));
        let _ = self.child.wait();
    }
}

/// /proc/<pid>/status の VmRSS(kB)。
pub fn rss_kb(pid: &str) -> i64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1).and_then(|n| n.parse().ok()))
        })
        .unwrap_or(-1)
}
