//! 同名の宣言や、計装したくないコードがあるプロジェクト: `sources_exclude`、`sources` の中の同名の宣言の警告、
//! `isolate_files`。
//!
//! php には、検査の初めにビルドした ptest の拡張を読み込ませる(`tests/fixtures/php-with-ptest`)。

#[path = "legacy_cases/by_file.rs"]
mod by_file;
#[path = "legacy_cases/duplicates.rs"]
mod duplicates;
#[path = "legacy_cases/exclude.rs"]
mod exclude;
#[path = "legacy_cases/isolate.rs"]
mod isolate;

#[path = "support/execution.rs"]
mod execution;
mod support;
use execution::{HEADER, fixture};

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

struct Project {
    dir: tempfile::TempDir,
    /// プロジェクトの外の、目印のファイルと ptest の出力の置き場。
    logs: tempfile::TempDir,
}

/// 1回の実行の結果。`lines` は、JSONL 形式の標準出力の全ての行。
struct Run {
    lines: Vec<Value>,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Project {
    fn new(config: &str) -> Self {
        let project = Project {
            dir: tempfile::tempdir().expect("一時ディレクトリを作れる"),
            logs: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        };
        project.config(config);
        project
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    /// `ptest.toml` を、拡張を読み込ませる php と `config` にする。
    fn config(&self, config: &str) -> &Self {
        self.file(
            "ptest.toml",
            &format!(
                "php = \"{}\"\n{config}",
                fixture("php-with-ptest").display()
            ),
        )
    }

    fn file(&self, relative: &str, text: &str) -> &Self {
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
        self
    }

    /// `relative` の内容の `from` を `to` に置き換える。
    fn edit(&self, relative: &str, from: &str, to: &str) -> &Self {
        let text = fs::read_to_string(self.root().join(relative)).expect("読める");
        assert!(text.contains(from), "{relative} に {from} が無い");
        self.file(relative, &text.replacen(from, to, 1))
    }

    /// `tests/{name}.php` に、名前空間 `T\{name}` のテストを書く。`load` は、ファイルの先頭で実行する PHP の文。
    fn tests(&self, name: &str, load: &str, body: &str) -> &Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(
            &format!("tests/{name}.php"),
            &format!("{header}{load}\n{body}"),
        )
    }

    /// 出力の形式を指定せずに実行する(text 形式)。
    fn text(&self, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command
            .args(args)
            .env("PTEST_TEST_EXTENSION", support::extension())
            .env("PTEST_TEST_MARKS", self.logs.path())
            .current_dir(self.root());
        let (code, stdout, stderr) = execution::capture(&mut command, self.logs.path());
        Run {
            lines: Vec::new(),
            code,
            stdout,
            stderr,
        }
    }

    /// `--format jsonl`(使えるコマンドでは `--verbose` も)を付けて実行する。標準出力の全ての行が JSON であることも確かめる。
    fn jsonl(&self, args: &[&str]) -> Run {
        let mut all = args.to_vec();
        all.extend(["--format", "jsonl"]);
        if ["run", "mutate"].contains(&args[0]) {
            all.push("--verbose");
        }
        let mut run = self.text(&all);
        run.lines = run
            .stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect();
        run
    }
}

impl Run {
    fn assert_code(&self, code: i32) -> &Self {
        assert_eq!(self.code, Some(code), "{}{}", self.stdout, self.stderr);
        self
    }

    fn of_type(&self, name: &str) -> Vec<&Value> {
        self.lines.iter().filter(|l| l["type"] == name).collect()
    }

    fn summary(&self) -> &Value {
        let summary = self.lines.last().expect("行がある");
        assert_eq!(summary["type"], "summary", "{}{}", self.stdout, self.stderr);
        summary
    }

    /// 結果の出たテストの ID。
    fn ran(&self) -> BTreeSet<String> {
        texts(&self.of_type("test"), "id")
    }

    /// 実行前のエラーの `kind`。
    fn error_kinds(&self) -> BTreeSet<String> {
        texts(&self.of_type("error"), "kind")
    }
}

/// `lines` の項目 `key` の値。
fn texts(lines: &[&Value], key: &str) -> BTreeSet<String> {
    lines
        .iter()
        .map(|line| line[key].as_str().expect("文字列").to_owned())
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}
