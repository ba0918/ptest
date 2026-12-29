//! `ptest dashboard`: 起動と終わり方、応える範囲、一覧とファイルの画面、`ptest mutate` の結果の出し方。
//! ページは HTTP で取得して読む。ブラウザーの中で動くものは `scripts/browser-tests.py` で確かめる。

mod command;
mod file;
mod list;
mod memory;
mod mutants;
mod progress;
mod reload;

#[path = "../support/execution.rs"]
mod execution;
#[expect(dead_code, reason = "書き換えた行の数は ptest run の検査で使う")]
#[path = "../support/pty.rs"]
mod pty;
#[path = "../support/mod.rs"]
mod support;
use execution::{HEADER, fixture};

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
    logs: tempfile::TempDir,
}

struct Run {
    lines: Vec<Value>,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let root = dir.path().to_path_buf();
        fs::create_dir_all(root.join("tests")).expect("tests を作れる");
        fs::create_dir(root.join("src")).expect("src を作れる");
        Project {
            _dir: dir,
            root,
            logs: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        }
        .file("ptest.toml", "")
    }

    fn file(self, relative: &str, text: impl AsRef<[u8]>) -> Self {
        self.write(relative, text);
        self
    }

    fn write(&self, relative: &str, text: impl AsRef<[u8]>) {
        let mut bytes = text.as_ref().to_vec();
        if relative == "ptest.toml" && !bytes.windows(4).any(|w| w == b"php ") {
            let php = format!("php = \"{}\"\n", fixture("php-with-ptest").display());
            bytes = [php.into_bytes(), bytes].concat();
        }
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(path, bytes).expect("ファイルを書ける");
    }

    /// 今の内容の `from`(1か所だけにある)を `to` にする。
    fn replace(&self, relative: &str, from: &str, to: &str) {
        let text = fs::read_to_string(self.root.join(relative)).expect("読める");
        assert_eq!(text.matches(from).count(), 1, "{from}");
        self.write(relative, text.replace(from, to));
    }

    fn tests(self, name: &str, body: &str) -> Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(&format!("tests/{name}.php"), format!("{header}{body}"))
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command
            .args(args)
            .env("PTEST_TEST_EXTENSION", support::extension())
            .current_dir(&self.root);
        command
    }

    fn run(&self, args: &[&str]) -> Run {
        let (code, stdout, stderr) = execution::capture(&mut self.command(args), self.logs.path());
        Run {
            lines: stdout
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect(),
            code,
            stdout,
            stderr,
        }
    }

    fn cover(&self) -> &Self {
        let run = self.run(&["run", "--coverage"]);
        assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
        self
    }

    fn mutate(&self, args: &[&str]) -> &Self {
        let run = self.run(&[&["mutate"], args].concat());
        assert!(
            matches!(run.code, Some(0 | 1)),
            "{}{}",
            run.stdout,
            run.stderr
        );
        self
    }

    /// `ptest coverage --format jsonl` にファイル `path` を渡した出力。
    fn coverage(&self, path: &str) -> Vec<Value> {
        let run = self.run(&["coverage", "--format", "jsonl", path]);
        assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
        run.lines
    }

    fn dashboard(&self) -> Dashboard {
        self.dashboard_with(&[])
    }

    fn dashboard_with(&self, args: &[&str]) -> Dashboard {
        let mut child = self
            .command(&[&["dashboard"], args].concat())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("ptest を起動できる");
        let mut stdout = BufReader::new(child.stdout.take().expect("標準出力がある"));
        let mut lines = [String::new(), String::new()];
        for line in &mut lines {
            stdout.read_line(line).expect("標準出力を読める");
        }
        let port = lines[0]
            .trim_end()
            .strip_prefix("Dashboard: http://127.0.0.1:")
            .and_then(|rest| rest.strip_suffix('/'))
            .and_then(|port| port.parse().ok())
            .unwrap_or_else(|| panic!("URL の行が無い: {lines:?}"));
        Dashboard {
            child,
            port,
            stop_line: lines[1].clone(),
            rest: stdout,
        }
    }

    /// 全てのファイルのパスと内容。
    fn contents(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).expect("読める") {
                let path = entry.expect("読める").path();
                if path.is_symlink() {
                    let target = fs::read_link(&path).expect("読める");
                    found.insert(path, target.into_os_string().into_encoded_bytes());
                } else if path.is_dir() {
                    found.insert(path.clone(), Vec::new());
                    walk(&path, found);
                } else {
                    let bytes = fs::read(&path).expect("読める");
                    found.insert(path, bytes);
                }
            }
        }
        let mut found = BTreeMap::new();
        walk(&self.root, &mut found);
        found
    }
}

/// 起動した `ptest dashboard`。
struct Dashboard {
    child: Child,
    port: u16,
    stop_line: String,
    rest: BufReader<std::process::ChildStdout>,
}

struct Response {
    status: u16,
    head: String,
    body: String,
}

impl Dashboard {
    /// まだ URL を出していない `child`。
    fn of(mut child: Child) -> Self {
        let rest = BufReader::new(child.stdout.take().expect("標準出力がある"));
        Dashboard {
            child,
            port: 0,
            stop_line: String::new(),
            rest,
        }
    }

    fn get(&self, target: &str) -> Response {
        self.request(&format!(
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            self.port
        ))
    }

    fn page(&self, target: &str) -> Page {
        let response = self.get(target);
        assert_eq!(response.status, 200, "{target}\n{}", response.body);
        Page(response.body)
    }

    fn file(&self, path: &str) -> Page {
        self.page(&format!("/file?path={path}"))
    }

    /// ファイル `path` のページで `query` のものを選んだときの応答。
    fn detail(&self, path: &str, query: &str) -> Page {
        self.page(&format!("/detail?path={path}&{query}"))
    }

    fn request(&self, text: &str) -> Response {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).expect("つながる");
        stream
            .set_read_timeout(Some(Duration::from_secs(60)))
            .expect("設定できる");
        stream.write_all(text.as_bytes()).expect("書ける");
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).expect("応答を読める");
        let text = String::from_utf8(bytes).expect("応答は UTF-8");
        let (head, body) = text.split_once("\r\n\r\n").expect("ヘッダーの終わりがある");
        Response {
            status: head
                .split(' ')
                .nth(1)
                .and_then(|s| s.parse().ok())
                .expect("状態がある"),
            head: head.to_owned(),
            body: body.to_owned(),
        }
    }

    /// シグナル `name` を送って、終了コードと、残りの標準出力を返す。
    fn stop(mut self, name: &str) -> (Option<i32>, String) {
        let sent = Command::new("kill")
            .args(["-s", name, &self.child.id().to_string()])
            .status()
            .expect("kill を実行できる");
        assert!(sent.success());
        let started = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("終了の状態を読める") {
                break status;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{name} で終わらない"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut rest = String::new();
        self.rest.read_to_string(&mut rest).expect("読める");
        (status.code(), rest)
    }
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        let _ignored = self.child.kill();
        let _ignored = self.child.wait();
    }
}

/// HTML の応答。
struct Page(String);

impl Page {
    /// タグを除いて、文字参照を戻した文字列。空白の並びは空白1つにする。
    fn text(&self) -> String {
        text(&self.0)
    }

    /// 開始タグが `start` で始まる要素の、`end` までの中身。
    fn all(&self, start: &str, end: &str) -> Vec<Page> {
        self.0
            .split(start)
            .skip(1)
            .map(|rest| Page(format!("{start}{}", rest.split(end).next().unwrap_or(""))))
            .collect()
    }

    fn one(&self, start: &str, end: &str) -> Page {
        let mut all = self.all(start, end);
        assert_eq!(all.len(), 1, "{start} が1つではない\n{}", self.0);
        all.remove(0)
    }

    /// 表の行ごとの、セルの文字列。
    fn rows(&self) -> Vec<Vec<String>> {
        self.one("<tbody", "</tbody>")
            .all("<tr", "</tr>")
            .iter()
            .map(|row| row.all("<td", "</td>").iter().map(Page::text).collect())
            .collect()
    }

    /// ソースの行ごとの、番号と状態。
    fn states(&self) -> Vec<(u32, String)> {
        self.0
            .split("<div class=\"ln ")
            .skip(1)
            .map(|rest| {
                let (state, rest) = rest.split_once("\" id=\"L").expect("番号がある");
                let number = rest.split('"').next().and_then(|n| n.parse().ok());
                (number.expect("番号"), state.to_owned())
            })
            .collect()
    }

    /// `state` の行の番号。
    fn lines(&self, state: &str) -> Vec<u32> {
        self.states()
            .into_iter()
            .filter(|(_, s)| s == state)
            .map(|(n, _)| n)
            .collect()
    }

    /// 種類 `kind` の注記の、付いている行と文字列。
    fn notes(&self, kind: &str) -> Vec<(u32, String)> {
        let mut found = Vec::new();
        let mut line = 0;
        for part in self.0.split("<div class=\"").skip(1) {
            if let Some(rest) = part.strip_prefix("ln ") {
                line = rest
                    .split("id=\"L")
                    .nth(1)
                    .and_then(|r| r.split('"').next())
                    .and_then(|n| n.parse().ok())
                    .expect("番号");
            } else if part.starts_with(&format!("note {kind}")) {
                let body = part.split("</div>").next().unwrap_or("");
                found.push((line, text(&format!("<div class=\"{body}"))));
            }
        }
        found
    }

    /// 注記の属性 `name` の値。
    fn attributes(&self, name: &str) -> Vec<String> {
        self.0
            .split(&format!(" {name}=\""))
            .skip(1)
            .map(|rest| unescape(rest.split('"').next().unwrap_or("")))
            .collect()
    }

    fn assert_has(&self, wanted: &str) {
        assert!(
            self.text().contains(wanted),
            "{wanted} が無い\n{}",
            self.text()
        );
    }

    fn assert_lacks(&self, unwanted: &str) {
        assert!(
            !self.text().contains(unwanted),
            "{unwanted} がある\n{}",
            self.text()
        );
    }
}

fn text(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some((before, after)) = rest.split_once('<') {
        out.push_str(before);
        out.push(' ');
        rest = after.split_once('>').map_or("", |(_, rest)| rest);
    }
    out.push_str(rest);
    unescape(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// `src/gate.php` の `gate` と `other`。`gate(1)` で、`else` の側と 4〜5 行目が通らない。
const GATE: &str = "<?php
function gate($a) {
    if ($a > 0) {
        return 'pos';
    }
    return 'neg';
}
function other($a) {
    return $a;
}
";

/// 3行目の `if` の片側と 6 行目が通らず、`other` が通らないプロジェクト。
fn gate() -> Project {
    Project::new().file("src/gate.php", GATE).tests(
        "Gate",
        "require_once __DIR__ . '/../src/gate.php';\n\
         #[Test]\nfunction positive(): void { assert_eq('pos', \\gate(1)); }\n",
    )
}
