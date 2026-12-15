//! 別のプロセスの検査のための、一時的なプロジェクトと実行の結果。

use std::fs;
use std::path::PathBuf;
use std::process::Command;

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
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let root = dir.path().join("project");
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

    /// `tests/{name}.php` に、名前空間 `T\{name}` のテストを書く。
    pub fn tests(self, name: &str, body: &str) -> Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(&format!("tests/{name}.php"), &format!("{header}{body}"))
    }

    /// `ptest <args> --format jsonl` を実行する。
    pub fn ptest(&self, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command
            .args(args)
            .args(["--format", "jsonl"])
            .current_dir(&self.root)
            .env("XDEBUG_MODE", "off");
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

impl Run {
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
