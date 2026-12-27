//! 標準出力が端末のときの text 形式: 実行中の表示と、終わった後の画面。擬似端末で実行して確かめる。

#[path = "support/pty.rs"]
mod pty;
mod support;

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
        "Running",
        "/7",
        " passed",
        " failed",
        "ETA",
        "workers 2",
        "T\\F0\\t",
    ] {
        assert!(text.contains(expected), "{expected}: {text:?}");
    }
    // 経過時間(`1.2s` の形)の後に、残り時間の目安
    assert!(text.contains("s  ETA "), "{text:?}");
    let screen = ran.screen();
    assert!(
        !screen
            .iter()
            .any(|l| l.contains("Running") || l.contains("T\\F0\\t")),
        "{screen:#?}"
    );
    assert!(screen.iter().any(|l| l.contains("7 tests")), "{screen:#?}");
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
    assert!(text.contains("5 more running"), "{text:?}");
}

#[test]
fn verbose_lines_on_a_terminal_are_kept_above_the_rewritten_lines() {
    let project = slow_project(2, 3, 200);

    let ran = project.on_terminal(&["run", "--workers", "2", "--verbose"], 24);

    let screen = ran.screen();
    let passed = screen.iter().filter(|l| l.contains("passed  T\\F")).count();
    assert_eq!(passed, 6, "{screen:#?}");
    assert!(!screen.iter().any(|l| l.contains("Running")), "{screen:#?}");
}

const MUTATED: &str = "<?php\n// 2\nfunction add($a, $b) {\n    return $a + $b;\n}\n// 6\nfunction big($a) {\n    return $a > 10;\n}\n// 10\n// 11\n";

/// `src/lib.php` を mutant の対象にし、`+` を殺すテストと、`>` を `>=` にしても成功するテストを、別の
/// ファイルに書いたプロジェクト。テストは1件 `millis` ミリ秒かかる。
fn mutated_project(millis: u32) -> Project {
    let php = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/php-with-ptest");
    let sleep = millis * 1000;
    Project::new()
        .file(
            "ptest.toml",
            &format!(
                "php = \"{}\"\nsources = [\"src\"]\nbootstrap = \"tests/bootstrap.php\"\n",
                php.display()
            ),
        )
        .file("src/lib.php", MUTATED)
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/lib.php';\n",
        )
        .tests(
            "Add",
            &format!("#[Test] function adds(): void {{ usleep({sleep}); assert_eq(5, \\add(2, 3)); }}\n"),
        )
        .tests(
            "Big",
            &format!("#[Test] function big_is_big(): void {{ usleep({sleep}); assert_true(\\big(20)); }}\n"),
        )
}

impl Project {
    fn mutate_command(&self, args: &[&str]) -> Command {
        let mut command = self.command(&[&["mutate"], args].concat());
        command.env("PTEST_TEST_EXTENSION", support::extension());
        command
    }
}

#[test]
fn mutate_on_a_terminal_shows_the_counts_and_each_workers_mutant_and_then_the_code_around_it() {
    let project = mutated_project(400);

    let ran = pty::run(project.mutate_command(&["--workers", "2"]), 24, 120);

    let text = ran.text();
    for expected in [
        "Running",
        "/3",
        " killed",
        " survived",
        "workers 2",
        "src/lib.php:4  + → -",
    ] {
        assert!(text.contains(expected), "{expected}: {text:?}");
    }
    let screen = ran.screen();
    assert!(!screen.iter().any(|l| l.contains("Running")), "{screen:#?}");
    let head = screen
        .iter()
        .position(|l| l.contains("✗ survived") && l.contains("src/lib.php:8"))
        .unwrap_or_else(|| panic!("{screen:#?}"));
    let code: Vec<String> = screen[head + 1..head + 7]
        .iter()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        code,
        [
            "6 │ // 6",
            "7 │ function big($a) {",
            "- 8 │ return $a > 10;",
            "+ 8 │ return $a >= 10;",
            "9 │ }",
            "10 │ // 10",
        ],
        "{screen:#?}"
    );
    assert_eq!(ran.status.code(), Some(1));
}

#[test]
fn mutate_by_file_on_a_terminal_counts_the_files_and_the_killed_mutants_so_far() {
    let project = mutated_project(400);
    let config = fs::read_to_string(project.dir.path().join("ptest.toml")).expect("読める");
    let project = project.file("ptest.toml", &format!("{config}isolate_files = true\n"));

    let ran = pty::run(project.mutate_command(&["--workers", "1"]), 24, 120);

    let text = ran.text();
    // 1回に描いた行に、終わったファイルの数と killed の数が並ぶ(間の空白と色は見ない)
    assert!(
        text.lines()
            .any(|l| l.contains("1/2 files") && l.contains("1 killed")),
        "{text:?}"
    );
    for expected in ["0/2 files", "workers 1", "src/lib.php:4  + → -"] {
        assert!(text.contains(expected), "{expected}: {text:?}");
    }
    // survived は、全てのファイルを終えるまで決まらない
    assert!(!text.contains("0 survived"), "{text:?}");
    let screen = ran.screen();
    assert!(!screen.iter().any(|l| l.contains("Running")), "{screen:#?}");
    assert!(
        screen
            .iter()
            .any(|l| l.contains("✗ survived") && l.contains("src/lib.php:8")),
        "{screen:#?}"
    );
    assert_eq!(ran.status.code(), Some(1));
}

#[test]
fn verbose_killed_mutants_are_shown_without_the_code_around_them() {
    let project = mutated_project(0);

    let output = project
        .mutate_command(&["--verbose"])
        .output()
        .expect("ptest を実行できる");

    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    let blocks: Vec<&str> = stdout.split("\n\n").collect();
    let killed = blocks
        .iter()
        .find(|b| b.contains("killed  src/lib.php:4"))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(!killed.contains('│'), "{stdout}");
    assert!(
        killed.contains("- $a + $b") && killed.contains("+ $a - $b"),
        "{stdout}"
    );
    let survived = blocks
        .iter()
        .find(|b| b.contains("survived  src/lib.php:8"))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(survived.contains('│'), "{stdout}");
}

#[test]
fn each_survived_mutant_shows_its_own_operator_or_condition_replaced_in_the_code() {
    let php = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/php-with-ptest");
    let project = Project::new()
        .file(
            "ptest.toml",
            &format!(
                "php = \"{}\"\nsources = [\"src\"]\nbootstrap = \"tests/bootstrap.php\"\n",
                php.display()
            ),
        )
        .file(
            "src/lib.php",
            "<?php\n\
             function tight($a) {\n    return $a+1;\n}\n\
             function spaced($a) {\n    return $a + 1;\n}\n\
             function pair($a) {\n    return [$a - 1, $a - 1];\n}\n\
             function split($a) {\n\treturn $a\n\t\t* 2;\n}\n\
             function either($a, $b, $c) {\n    return $a || $b && $c;\n}\n\
             function multi($a, $b) {\n    return $a\n        and $b;\n}\n",
        )
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/lib.php';\n",
        )
        .tests(
            "Calls",
            "#[Test] function calls(): void { \\tight(1); \\spaced(1); \\pair(1); \\split(1); \
             \\either(true, true, true); \\multi(true, true); assert_true(true); }\n",
        );

    let stdout = piped(project.mutate_command(&[]));

    // `head` の行で始まり、ID に `#{change}#` を含み、`#{ordinal}` で終わる mutant の、元の行と置き換え後の行
    let code_of = |head: &str, change: &str, ordinal: u32| -> Vec<String> {
        let block = stdout
            .split("\n\n")
            .find(|b| {
                b.contains(head)
                    && b.lines().any(|l| {
                        let l = l.trim_end();
                        l.contains(&format!("#{change}#")) && l.ends_with(&format!("#{ordinal}"))
                    })
            })
            .unwrap_or_else(|| panic!("{head} {change} {ordinal}: {stdout}"));
        block
            .lines()
            .filter(|l| l.starts_with("   -") || l.starts_with("   +"))
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect()
    };
    assert_eq!(
        code_of("survived  src/lib.php:3", "+>-", 1),
        ["- 3 │ return $a+1;", "+ 3 │ return $a-1;"],
        "{stdout}"
    );
    assert_eq!(
        code_of("survived  src/lib.php:6", "+>-", 1),
        ["- 6 │ return $a + 1;", "+ 6 │ return $a - 1;"],
        "{stdout}"
    );
    assert_eq!(
        code_of("survived  src/lib.php:9", "->+", 1),
        [
            "- 9 │ return [$a - 1, $a - 1];",
            "+ 9 │ return [$a + 1, $a - 1];"
        ],
        "{stdout}"
    );
    assert_eq!(
        code_of("survived  src/lib.php:9", "->+", 2),
        [
            "- 9 │ return [$a - 1, $a - 1];",
            "+ 9 │ return [$a - 1, $a + 1];"
        ],
        "{stdout}"
    );
    assert_eq!(
        code_of("survived  src/lib.php:12", "*>/", 1),
        ["- 13 │ * 2;", "+ 13 │ / 2;"],
        "{stdout}"
    );
    // 条件の mutant: `head` の行の、条件を置き換えた mutant ごとの、元の行と置き換え後の行
    let conditions_of = |head: &str| -> Vec<Vec<String>> {
        let mut found: Vec<Vec<String>> = stdout
            .split("\n\n")
            .filter(|b| b.contains(head) && b.contains("#condition>"))
            .map(|block| {
                block
                    .lines()
                    .filter(|l| l.starts_with("   -") || l.starts_with("   +"))
                    .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                    .collect()
            })
            .collect();
        found.sort();
        found
    };
    let either = |replaced: &str| {
        vec![
            "- 16 │ return $a || $b && $c;".to_owned(),
            format!("+ 16 │ return {replaced};"),
        ]
    };
    let mut expected = vec![
        either("true || $b && $c"),
        either("false || $b && $c"),
        either("$a || true && $c"),
        either("$a || false && $c"),
        either("$a || $b && true"),
        either("$a || $b && false"),
    ];
    expected.sort();
    assert_eq!(
        conditions_of("survived  src/lib.php:16"),
        expected,
        "{stdout}"
    );
    // 条件が mutant の行の次の行にあれば、その行を書き換えて見せる
    let mut expected = vec![
        vec![
            "- 19 │ return $a".to_owned(),
            "+ 19 │ return true".to_owned(),
        ],
        vec![
            "- 19 │ return $a".to_owned(),
            "+ 19 │ return false".to_owned(),
        ],
        vec!["- 20 │ and $b;".to_owned(), "+ 20 │ and true;".to_owned()],
        vec!["- 20 │ and $b;".to_owned(), "+ 20 │ and false;".to_owned()],
    ];
    expected.sort();
    assert_eq!(conditions_of("src/lib.php:19"), expected, "{stdout}");
}

/// 標準出力をパイプにして実行した、標準出力。
fn piped(mut command: Command) -> String {
    let output = command.output().expect("ptest を実行できる");
    String::from_utf8(output.stdout).expect("UTF-8")
}

/// 比べるための行: 右の空白と、実行ごとに変わる集計の時間を除く。
fn timeless<S: AsRef<str>>(lines: &[S]) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            let line = line.as_ref().trim_end();
            match line.split_once("workers ") {
                Some((before, workers)) => format!(
                    "{} workers {workers}",
                    before.rsplit_once("   ").map_or(before, |(head, _)| head)
                ),
                None => line.to_owned(),
            }
        })
        .collect()
}

#[test]
fn run_without_a_terminal_has_the_same_lines_in_the_same_order_without_colours_or_progress() {
    let project = Project::new()
        .tests(
            "A",
            "#[Test] function ok(): void { assert_true(true); }\n\
             #[Test] function ng(): void { echo 'out'; assert_eq(1, 2); }\n\
             #[Test, Skip('後で')] function later(): void {}\n",
        )
        .tests("B", "#[Test] function ok(): void { assert_true(true); }\n");

    let screen = project.on_terminal(&["run"], 40).screen();
    let stdout = piped(project.command(&["run"]));

    assert!(
        !stdout.contains('\u{1b}') && !stdout.contains('\r') && !stdout.contains("Running"),
        "{stdout:?}"
    );
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(timeless(&lines), timeless(&screen), "{stdout}");
    for expected in ["tests/A.php", "assert_eq", "➜", "out", "1 other file"] {
        assert!(stdout.contains(expected), "{expected}: {stdout}");
    }
}

#[test]
fn mutate_without_a_terminal_has_the_same_lines_in_the_same_order_without_colours_or_progress() {
    let project = mutated_project(0);

    let screen = pty::run(project.mutate_command(&[]), 40, 120).screen();
    let stdout = piped(project.mutate_command(&[]));

    assert!(
        !stdout.contains('\u{1b}') && !stdout.contains('\r') && !stdout.contains("Running"),
        "{stdout:?}"
    );
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(timeless(&lines), timeless(&screen), "{stdout}");
    for expected in [
        "survived  src/lib.php:8",
        "-   8 │     return $a > 10;",
        "+   8 │     return $a >= 10;",
        "mutants: 3",
    ] {
        assert!(stdout.contains(expected), "{expected}: {stdout}");
    }
}
