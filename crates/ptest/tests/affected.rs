//! 一時的なプロジェクトで `ptest run --affected` を実行して、保存したカバレッジと今の内容を比べて選んだテスト
//! だけが実行されること、全件に戻る条件、カバレッジの取り直し、出力を確かめる。
//!
//! 選ばれたテストは、`--format jsonl --verbose` の `test` の行の ID と、summary の `affected` で見る。
//!
//! php には、検査の初めにビルドした ptest の拡張を読み込ませる(`tests/fixtures/php-with-ptest`)。

#[path = "affected_cases/always.rs"]
mod always;
#[path = "affected_cases/inside.rs"]
mod inside;
#[path = "affected_cases/names.rs"]
mod names;
#[path = "affected_cases/options.rs"]
mod options;
#[path = "affected_cases/outside.rs"]
mod outside;
#[path = "affected_cases/unreached.rs"]
mod unreached;
#[path = "affected_cases/watch.rs"]
mod watch;

#[path = "support/execution.rs"]
mod execution;
mod support;
use execution::{HEADER, fixture};

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

struct Project {
    /// 一時ディレクトリ。消えないように持つ。
    _dir: tempfile::TempDir,
    /// プロジェクトのルート。
    root: PathBuf,
    /// ptest の出力を受けるファイルの置き場。プロジェクトの外に置く。
    logs: tempfile::TempDir,
}

/// 1回の実行の結果。
struct Run {
    lines: Vec<Value>,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Project {
    fn new() -> Self {
        Project::at(tempfile::tempdir().expect("一時ディレクトリを作れる"), "")
    }

    /// 一時ディレクトリ `dir` の下の `name` をルートにしたプロジェクト(`name` が空なら `dir` がルート)。
    fn at(dir: tempfile::TempDir, name: &str) -> Self {
        let root = dir.path().join(name);
        fs::create_dir_all(root.join("tests")).expect("tests を作れる");
        fs::create_dir_all(root.join("src")).expect("src を作れる");
        let project = Project {
            _dir: dir,
            root,
            logs: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        };
        project.file("ptest.toml", "");
        project
    }

    fn root(&self) -> &Path {
        &self.root
    }

    /// `relative` に `text` を書く。`ptest.toml` に `php` の設定が無ければ、拡張を読み込ませる php を足す。
    fn file(&self, relative: &str, text: &str) -> &Self {
        let text = if relative == "ptest.toml" && !text.contains("php = ") {
            format!("php = \"{}\"\n{text}", fixture("php-with-ptest").display())
        } else {
            text.to_owned()
        };
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
        self
    }

    /// `relative` の内容の `from` を `to` に置き換える。
    fn edit(&self, relative: &str, from: &str, to: &str) -> &Self {
        let path = self.root().join(relative);
        let text = fs::read_to_string(&path).expect("読める");
        assert!(text.contains(from), "{relative} に {from} が無い");
        fs::write(path, text.replacen(from, to, 1)).expect("書ける");
        self
    }

    fn remove(&self, relative: &str) -> &Self {
        fs::remove_file(self.root().join(relative)).expect("消せる");
        self
    }

    /// `tests/{name}.php` に、名前空間 `T\{name}` のテストを書く。
    fn tests(&self, name: &str, body: &str) -> &Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(&format!("tests/{name}.php"), &format!("{header}{body}"))
    }

    /// `ptest run --format jsonl --verbose` に `args` を付けて実行する。
    fn run(&self, args: &[&str]) -> Run {
        self.run_by(Command::new(env!("CARGO_BIN_EXE_ptest")), args)
    }

    /// [`Project::run`]。ptest を `command` で起動する。
    fn run_by(&self, mut command: Command, args: &[&str]) -> Run {
        command
            .args(["run", "--format", "jsonl", "--verbose"])
            .args(args);
        let (code, stdout, stderr) = self.execute(command);
        let lines = stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect();
        Run {
            lines,
            code,
            stdout,
            stderr,
        }
    }

    /// `ptest run`(text 形式)に `args` を付けて実行し、終了コードと標準出力を返す。
    fn run_text(&self, args: &[&str]) -> (Option<i32>, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.arg("run").args(args);
        let (code, stdout, stderr) = self.execute(command);
        (code, format!("{stdout}{stderr}"))
    }

    fn execute(&self, mut command: Command) -> (Option<i32>, String, String) {
        command
            .env("PTEST_TEST_EXTENSION", support::extension())
            .current_dir(self.root());
        execution::capture(&mut command, self.logs.path())
    }

    /// `--coverage` で全てのテストのカバレッジを取る。全てのテストが成功すること。
    fn coverage(&self) -> Run {
        let run = self.run(&["--coverage"]);
        assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
        run
    }

    fn affected(&self) -> Run {
        self.run(&["--affected"])
    }
}

impl Run {
    fn summary(&self) -> &Value {
        let summary = self.lines.last().expect("行がある");
        assert_eq!(summary["type"], "summary", "{}{}", self.stdout, self.stderr);
        summary
    }

    /// summary の `affected`。
    fn affected(&self) -> &Value {
        let affected = &self.summary()["affected"];
        assert!(affected.is_object(), "{}{}", self.stdout, self.stderr);
        affected
    }

    /// 結果の出たテストの ID。
    fn ran(&self) -> BTreeSet<String> {
        self.lines
            .iter()
            .filter(|l| l["type"] == "test")
            .map(|l| l["id"].as_str().expect("ID").to_owned())
            .collect()
    }

    /// 全件に戻らずに選び、結果の出たテストが `ids` だけだったこと。
    fn assert_selected(&self, ids: &[&str]) {
        self.assert_selection(ids.len(), ids);
    }

    /// `#[CasesFrom]` は実行した組が複数でも、選択した件数には1件と数える。
    fn assert_selection(&self, selected: usize, ids: &[&str]) {
        assert_eq!(self.code, Some(0), "{}{}", self.stdout, self.stderr);
        assert_eq!(
            self.affected()["full_reason"],
            Value::Null,
            "{}{}",
            self.stdout,
            self.stderr
        );
        let expected: BTreeSet<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        assert_eq!(self.ran(), expected, "{}{}", self.stdout, self.stderr);
        assert_eq!(self.affected()["selected"], selected, "{}", self.stdout);
    }

    /// 全件に戻ったこと(`full_reason` が null でない)。
    fn assert_full(&self) {
        let reason = &self.affected()["full_reason"];
        assert!(reason.is_string(), "{}{}", self.stdout, self.stderr);
    }

    /// 実行前のエラー(終了コード 2)の `kind`。
    fn error_kind(&self) -> String {
        assert_eq!(self.code, Some(2), "{}{}", self.stdout, self.stderr);
        let error = self.lines.first().expect("行がある");
        assert_eq!(error["type"], "error", "{}", self.stdout);
        error["kind"].as_str().expect("文字列").to_owned()
    }
}

const TWICE: &str = "<?php\nfunction twice(int $n): int\n{\n    return $n * 2;\n}\n";

const USES_TWICE: &str = "#[Test] function a(): void { require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n";
