//! 別のプロセスの検査のための、一時的なプロジェクトと実行の結果。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::execution::{self, HEADER};
use crate::support;

pub struct Project {
    /// 一時ディレクトリ。消えないように持つ。
    _dir: tempfile::TempDir,
    root: PathBuf,
    /// ptest の出力を受けるファイルの置き場。プロジェクトの外に置く。
    logs: tempfile::TempDir,
}

/// 1回の実行の結果。
pub struct Run {
    pub lines: Vec<Value>,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Project {
    /// `src/` と `tests/` があり、設定の `extension` に検査でビルドした拡張を書いたプロジェクト。
    /// `config` は `ptest.toml` に足す行。
    pub fn new(config: &str) -> Self {
        Self::named("project", config)
    }

    /// [`Project::new`] の、ルートのディレクトリの名前を `name` にしたもの。
    pub fn named(name: &str, config: &str) -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        Self::placed(dir, name, config)
    }

    /// [`Project::new`] を、`above` の下の一時ディレクトリに作ったもの。
    pub fn under(above: &Path, config: &str) -> Self {
        let dir = tempfile::tempdir_in(above).expect("一時ディレクトリを作れる");
        Self::placed(dir, "project", config)
    }

    fn placed(dir: tempfile::TempDir, name: &str, config: &str) -> Self {
        let root = dir.path().join(name);
        fs::create_dir_all(root.join("tests")).expect("tests を作れる");
        fs::create_dir(root.join("src")).expect("src を作れる");
        let project = Project {
            _dir: dir,
            root,
            logs: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        };
        let toml = format!(
            "extension = \"{}\"\n{config}",
            support::extension().display()
        );
        project.file("ptest.toml", &toml)
    }

    /// `relative` に `text` を書く。
    pub fn file(self, relative: &str, text: &str) -> Self {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
        self
    }

    /// `relative` の終わりに `text` を足す。
    pub fn append(self, relative: &str, text: &str) -> Self {
        let path = self.root.join(relative);
        let mut whole = fs::read_to_string(&path).unwrap_or_default();
        whole.push_str(text);
        fs::write(path, whole).expect("ファイルを書ける");
        self
    }

    /// `tests/{name}.php` に、名前空間 `T\{name}` のテストを書く。
    pub fn tests(self, name: &str, body: &str) -> Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(&format!("tests/{name}.php"), &format!("{header}{body}"))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command
            .args(args)
            .args(["--format", "jsonl"])
            .current_dir(&self.root)
            .env("XDEBUG_MODE", "off");
        command
    }

    /// `ptest <args> --format jsonl` を実行する。
    pub fn ptest(&self, args: &[&str]) -> Run {
        let mut command = self.command(args);
        let (code, stdout, stderr) = execution::capture(&mut command, self.logs.path());
        let lines = stdout
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        Run {
            lines,
            code,
            stdout,
            stderr,
        }
    }
}

/// 終わるのを待たずに起動した ptest。
pub struct Started {
    child: Child,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Project {
    /// `ptest <args> --format jsonl` を起動し、終わるのを待たない。
    pub fn start(&self, args: &[&str]) -> Started {
        let stdout = self.logs.path().join("started.stdout");
        let stderr = self.logs.path().join("started.stderr");
        let child = self
            .command(args)
            .stdin(Stdio::null())
            .stdout(fs::File::create(&stdout).expect("ファイルを作れる"))
            .stderr(fs::File::create(&stderr).expect("ファイルを作れる"))
            .spawn()
            .expect("ptest を起動できる");
        Started {
            child,
            stdout,
            stderr,
        }
    }

    /// プロジェクトのルートに `name` のファイルが現れるまで待つ。
    pub fn wait_for(&self, name: &str) {
        let started = Instant::now();
        while !self.root.join(name).exists() {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "{name} が現れない"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// `.ptest/share/` の下の全てのファイルの、相対パスと内容。
    pub fn shared(&self) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, base: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries {
                let path = entry.expect("読める").path();
                if path.is_dir() {
                    walk(&path, base, found);
                } else {
                    let relative = path.strip_prefix(base).expect("下にある");
                    found.insert(
                        relative.to_string_lossy().into_owned(),
                        fs::read(&path).unwrap_or_default(),
                    );
                }
            }
        }
        let base = self.root.join(".ptest/share");
        let mut found = BTreeMap::new();
        walk(&base, &base, &mut found);
        found
    }
}

impl Started {
    /// 終わるのを待って、結果を返す。
    pub fn finish(mut self) -> Run {
        let status = self.child.wait().expect("待てる");
        let stdout = fs::read_to_string(&self.stdout).expect("読める");
        let stderr = fs::read_to_string(&self.stderr).expect("読める");
        Run {
            lines: stdout
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect(),
            code: status.code(),
            stdout,
            stderr,
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        // 検査が途中で失敗しても、起動した ptest を残さない
        let _ignored = self.child.kill();
        let _ignored = self.child.wait();
    }
}

impl Project {
    /// `old` を `new` に書き換える。
    pub fn edit(&self, relative: &str, old: &str, new: &str) {
        let path = self.root.join(relative);
        let text = fs::read_to_string(&path).expect("読める");
        assert!(text.contains(old), "{relative} に {old} が無い");
        fs::write(path, text.replacen(old, new, 1)).expect("書ける");
    }

    /// 保存してあるカバレッジ: テストの ID ごとの、通ったファイルと行。
    pub fn saved(&self) -> BTreeMap<String, Vec<(String, u32)>> {
        ptest_runner::store::read_all(&self.root)
            .into_iter()
            .flat_map(|file| file.tests)
            .map(|(id, places)| {
                let places = places
                    .into_iter()
                    .map(|p| (p.file.to_string_lossy().into_owned(), p.line))
                    .collect();
                (id, places)
            })
            .collect()
    }

    /// テスト `id` の、保存してある `file` の通った行。
    pub fn saved_lines(&self, id: &str, file: &str) -> Vec<u32> {
        self.saved()
            .get(id)
            .unwrap_or_else(|| panic!("{id} のカバレッジが保存されていない: {:?}", self.saved()))
            .iter()
            .filter(|(f, _)| f == file)
            .map(|(_, line)| *line)
            .collect()
    }
}

impl Run {
    /// 結果の出たテストの ID。
    pub fn ran(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .lines
            .iter()
            .filter(|l| l["type"] == "test")
            .map(|l| l["id"].as_str().unwrap_or_default().to_owned())
            .collect();
        ids.sort();
        ids
    }

    /// `error` の行の `kind` の並び。
    pub fn error_kinds(&self) -> Vec<String> {
        self.lines
            .iter()
            .filter(|l| l["type"] == "error")
            .map(|l| l["kind"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    pub fn assert_stopped(&self, kind: &str) {
        assert_eq!(self.code, Some(2), "{}{}", self.stdout, self.stderr);
        assert_eq!(
            self.error_kinds(),
            vec![kind.to_owned()],
            "{}{}",
            self.stdout,
            self.stderr
        );
    }

    pub fn summary(&self) -> &Value {
        let summary = self.lines.last().expect("行がある");
        assert_eq!(summary["type"], "summary", "{}{}", self.stdout, self.stderr);
        summary
    }

    pub fn assert_passed(&self, passed: u64) {
        assert_eq!(self.code, Some(0), "{}{}", self.stdout, self.stderr);
        assert_eq!(self.summary()["passed"], passed, "{}", self.stdout);
    }
}

/// `dir` の下の全てのファイルの中身を、パスの順につなげたもの。
pub fn read_tree(dir: &Path) -> Vec<u8> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    files
        .iter()
        .flat_map(|path| fs::read(path).unwrap_or_default())
        .collect()
}
