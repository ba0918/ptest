//! 標準出力が端末のときの text 形式: 実行中の表示と、終わった後の画面。擬似端末で実行して確かめる。

#[path = "support/pty.rs"]
mod pty;

use std::fs;
use std::path::Path;
use std::process::Command;

const HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\{Skip, Test};\nuse function Ptest\\{assert_eq, assert_true, fail};\n";

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        fs::create_dir(dir.path().join("tests")).expect("tests を作れる");
        Project { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn file(self, relative: &str, text: &str) -> Self {
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
        self
    }

    /// `tests/{name}.php` に、名前空間 `T\{name}` のテストを書く。
    fn tests(self, name: &str, body: &str) -> Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(&format!("tests/{name}.php"), &format!("{header}{body}"))
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.args(args).current_dir(self.root());
        command
    }

    /// 擬似端末(高さ `rows`、幅 120)で ptest を実行する。
    fn on_terminal(&self, args: &[&str], rows: u16) -> pty::Ran {
        pty::run(self.command(args), rows, 120)
    }
}

/// `files` 個のテストファイルに、`each` 件ずつ、`millis` ミリ秒かかるテストを書いたプロジェクト。
fn slow_project(files: usize, each: usize, millis: u32) -> Project {
    let mut project = Project::new();
    for f in 0..files {
        let body: String = (0..each)
            .map(|t| {
                format!(
                    "#[Test] function t{t}(): void {{ usleep({}); assert_true(true); }}\n",
                    millis * 1000
                )
            })
            .collect();
        project = project.tests(&format!("F{f}"), &body);
    }
    project
}

#[test]
fn run_on_a_terminal_shows_the_counts_and_each_workers_test_and_then_removes_them() {
    let project = slow_project(2, 3, 300).tests(
        "Z",
        "#[Test] function ng(): void { usleep(300000); fail('x'); }\n",
    );

    let ran = project.on_terminal(&["run", "--workers", "2"], 24);

    let text = ran.text();
    for expected in [
        "実行中",
        "/7",
        " 成功",
        " 失敗",
        "残り約",
        "ワーカー 2",
        "T\\F0\\t",
    ] {
        assert!(text.contains(expected), "{expected}: {text:?}");
    }
    // 経過時間(`1.2s` の形)の後に、残り時間の目安
    assert!(text.contains("s  残り約 "), "{text:?}");
    let screen = ran.screen();
    assert!(
        !screen
            .iter()
            .any(|l| l.contains("実行中") || l.contains("T\\F0\\t")),
        "{screen:#?}"
    );
    assert!(screen.iter().any(|l| l.contains("7 件")), "{screen:#?}");
    assert_eq!(ran.status.code(), Some(1));
}

#[test]
fn the_rewritten_lines_do_not_grow_with_the_number_of_tests() {
    let few = slow_project(2, 2, 300).on_terminal(&["run", "--workers", "2"], 24);
    let many = slow_project(2, 30, 40).on_terminal(&["run", "--workers", "2"], 24);

    // 件数の行と、ワーカーごとの行
    assert_eq!(few.most_rewritten(), 3, "{:?}", few.text());
    assert_eq!(many.most_rewritten(), 3, "{:?}", many.text());
}

#[test]
fn worker_lines_that_do_not_fit_the_terminal_height_are_counted_instead() {
    let project = slow_project(8, 1, 1500);

    let ran = project.on_terminal(&["run", "--workers", "8"], 6);

    let text = ran.text();
    assert!(ran.most_rewritten() <= 5, "{text:?}");
    assert!(text.contains("他に 5 件を実行中"), "{text:?}");
}

#[test]
fn verbose_lines_on_a_terminal_are_kept_above_the_rewritten_lines() {
    let project = slow_project(2, 3, 200);

    let ran = project.on_terminal(&["run", "--workers", "2", "--verbose"], 24);

    let screen = ran.screen();
    let passed = screen.iter().filter(|l| l.contains("成功  T\\F")).count();
    assert_eq!(passed, 6, "{screen:#?}");
    assert!(!screen.iter().any(|l| l.contains("実行中")), "{screen:#?}");
}
