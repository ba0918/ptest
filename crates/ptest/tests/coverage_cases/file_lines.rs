//! `ptest run --coverage` の、通っていない所が残るファイルごとの割合。

use super::*;

/// 行 4、5、7 に通過記録を置き、`if` を1つ持つ関数 `{name}(bool $x)`。
fn holed(name: &str) -> String {
    format!(
        "<?php\nfunction {name}(bool $x): int\n{{\n    if ($x) {{\n        return 1;\n    }}\n    return 0;\n}}\n"
    )
}

/// 全てを通るファイル1つと、`true` だけで呼ぶ穴のあるファイル2つのプロジェクト。
fn project() -> Project {
    Project::new()
        .file("src/full.php", "<?php\nfunction full(): int\n{\n    return 1;\n}\n")
        .file("src/b_hole.php", &holed("b_hole"))
        .file("src/a_hole.php", &holed("a_hole"))
        .tests(
            "A",
            "require __DIR__ . '/../src/full.php';\n\
             require __DIR__ . '/../src/a_hole.php';\n\
             require __DIR__ . '/../src/b_hole.php';\n\
             #[Test] function calls(): void { assert_eq(3, \\full() + \\a_hole(true) + \\b_hole(true)); }\n",
        )
}

fn file_lines(run: &Run) -> Vec<&Value> {
    run.lines.iter().filter(|l| l["type"] == "file").collect()
}

#[test]
fn only_files_with_holes_get_a_file_line_before_the_summary() {
    let run = project().coverage();

    run.assert_passed(1);
    let expected = |path: &str| {
        serde_json::json!({
            "type": "file",
            "path": path,
            "lines_total": 3,
            "lines_covered": 2,
            "lines_percent": 66.7,
            "branches_total": 2,
            "branches_covered": 1,
            "branches_percent": 50.0
        })
    };
    let count = run.lines.len();
    assert_eq!(
        run.lines[count - 3..count - 1],
        [expected("src/a_hole.php"), expected("src/b_hole.php")],
        "{}",
        run.stdout
    );
    assert_eq!(file_lines(&run).len(), 2, "{}", run.stdout);
}

/// `ptest run --coverage` の text 形式の出力。
fn coverage_text(project: &Project) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command.args(["run", "--coverage"]);
    let (code, stdout, stderr) = project.execute(command, &[]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    stdout
}

/// `ptest run` の text 形式の出力の、件数の行より後ろ。
fn plain_after_counts(project: &Project) -> Vec<String> {
    let mut plain = Command::new(env!("CARGO_BIN_EXE_ptest"));
    plain.arg("run");
    let (_, plain, _) = project.execute(plain, &[]);
    plain
        .lines()
        .skip_while(|l| !(l.contains(" passed  ") && l.contains(" failed  ")))
        .skip(1)
        .map(str::to_owned)
        .collect()
}

#[test]
fn text_shows_the_file_lines_the_count_of_files_without_holes_and_the_command_to_see_the_holes() {
    let project = project();

    let stdout = coverage_text(&project);

    let lines: Vec<&str> = stdout.lines().collect();
    let first = lines
        .iter()
        .position(|l| l.contains("src/a_hole.php"))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(lines.len() > first + 4, "{stdout}");
    // 増える行は、--coverage を付けない実行の件数の行の後ろに入る
    assert_eq!(
        lines[first + 5..],
        plain_after_counts(&project)[..],
        "{stdout}"
    );
    for (line, parts) in [
        (
            lines[first],
            &["src/a_hole.php", "66.7", "2/3", "50.0", "1/2"][..],
        ),
        (
            lines[first + 1],
            &["src/b_hole.php", "66.7", "2/3", "50.0", "1/2"][..],
        ),
        // 穴の無いファイル(src/full.php)の数
        (lines[first + 2], &["1"][..]),
        // カバレッジの割合の行(行 5/7、分岐 2/4)
        (lines[first + 3], &["71.4", "5/7", "50.0", "2/4"][..]),
        // 通っていない位置を見るコマンド(sources の既定は src)
        (lines[first + 4], &["ptest coverage src"][..]),
    ] {
        for part in parts {
            assert!(line.contains(part), "{part}: {stdout}");
        }
    }
    assert!(!lines[first + 2].contains("src/"), "{stdout}");
    assert!(
        !lines[first + 4].contains("ptest coverage src "),
        "{stdout}"
    );
}

#[test]
fn text_without_holes_shows_the_count_of_files_but_no_command() {
    let project = Project::new()
        .file(
            "src/one.php",
            "<?php\nfunction one(): int\n{\n    return 1;\n}\n",
        )
        .file(
            "src/two.php",
            "<?php\nfunction two(): int\n{\n    return 2;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/one.php';\n\
             require __DIR__ . '/../src/two.php';\n\
             #[Test] function calls(): void { assert_eq(3, \\one() + \\two()); }\n",
        );

    let stdout = coverage_text(&project);

    assert!(!stdout.contains("ptest coverage"), "{stdout}");
    let lines: Vec<&str> = stdout.lines().collect();
    let counts = lines
        .iter()
        .position(|l| l.contains(" passed  ") && l.contains(" failed  "))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(lines.len() > counts + 2, "{stdout}");
    // 件数の行の後は、穴の無いファイル 2 個の行、カバレッジの割合の行の順
    assert!(lines[counts + 1].contains('2'), "{stdout}");
    assert!(!lines[counts + 1].contains("src/"), "{stdout}");
    assert!(lines[counts + 2].contains("2/2"), "{stdout}");
    assert_eq!(
        lines[counts + 3..],
        plain_after_counts(&project)[..],
        "{stdout}"
    );
}

#[test]
fn text_with_two_sources_names_both_in_the_command() {
    let project = Project::new()
        .file("ptest.toml", "sources = [\"src\", \"lib\"]\n")
        .file("src/hole.php", &holed("hole"))
        .file(
            "lib/full.php",
            "<?php\nfunction full(): int\n{\n    return 1;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/hole.php';\n\
             require __DIR__ . '/../lib/full.php';\n\
             #[Test] function calls(): void { assert_eq(2, \\hole(true) + \\full()); }\n",
        );

    let stdout = coverage_text(&project);

    let command = stdout
        .lines()
        .find(|l| l.contains("ptest coverage"))
        .unwrap_or_else(|| panic!("{stdout}"));
    let words: Vec<&str> = command
        .split_whitespace()
        .skip_while(|w| *w != "ptest")
        .collect();
    assert_eq!(words, ["ptest", "coverage", "src", "lib"], "{stdout}");
}

#[test]
fn command_to_see_the_holes_runs_in_a_shell_with_a_source_path_that_has_a_space() {
    let project = Project::new()
        .file("ptest.toml", "sources = [\"src\", \"my lib\"]\n")
        .file("my lib/hole.php", &holed("hole"))
        .tests(
            "A",
            "require __DIR__ . '/../my lib/hole.php';\n\
             #[Test] function calls(): void { assert_eq(1, \\hole(true)); }\n",
        );

    let stdout = coverage_text(&project);

    let command = stdout
        .lines()
        .find_map(|l| l.split_once("Uncovered locations: ").map(|(_, c)| c))
        .unwrap_or_else(|| panic!("{stdout}"));
    let arguments = command
        .strip_prefix("ptest ")
        .unwrap_or_else(|| panic!("{stdout}"));
    let mut shell = Command::new("sh");
    shell.arg("-c").arg(format!("\"$0\" {arguments}"));
    shell.arg(env!("CARGO_BIN_EXE_ptest"));
    let (code, holes, stderr) = project.execute(shell, &[]);
    assert_eq!(code, Some(0), "{command}\n{holes}{stderr}");
    assert!(holes.contains("my lib/hole.php"), "{command}\n{holes}");
}

#[test]
fn jsonl_has_no_line_for_files_without_holes_or_for_the_command() {
    let run = project().coverage();

    run.assert_passed(1);
    let types: Vec<&str> = run
        .lines
        .iter()
        .map(|l| l["type"].as_str().expect("type"))
        .collect();
    assert_eq!(types, ["test", "file", "file", "summary"], "{}", run.stdout);
    assert!(!run.stdout.contains("ptest coverage"), "{}", run.stdout);
    let keys: Vec<&String> = run.summary()["coverage"]
        .as_object()
        .expect("coverage")
        .keys()
        .collect();
    assert_eq!(
        keys,
        [
            "branches_covered",
            "branches_percent",
            "branches_total",
            "lines_covered",
            "lines_total",
            "percent"
        ],
        "{}",
        run.stdout
    );
}

#[test]
fn affected_run_shows_no_file_line() {
    let project = project();
    project.coverage().assert_passed(1);

    let affected = project.run(&["--affected"], &[]);

    assert_eq!(
        affected.code,
        Some(0),
        "{}{}",
        affected.stdout,
        affected.stderr
    );
    assert!(file_lines(&affected).is_empty(), "{}", affected.stdout);
}

#[test]
fn file_line_counts_only_this_run() {
    let project = Project::new().file("src/hole.php", &holed("hole")).tests(
        "A",
        "require __DIR__ . '/../src/hole.php';\n\
         #[Test] function opens(): void { assert_eq(1, \\hole(true)); }\n\
         #[Test] function closes(): void { assert_eq(0, \\hole(false)); }\n",
    );
    project.coverage().assert_passed(2);

    let run = project.run(&["--coverage", "--filter", "opens"], &[]);

    run.assert_passed(1);
    let lines = file_lines(&run);
    assert_eq!(lines.len(), 1, "{}", run.stdout);
    assert_eq!(lines[0]["lines_covered"], 2, "{}", run.stdout);
    assert_eq!(lines[0]["branches_covered"], 1, "{}", run.stdout);
}

#[test]
fn files_left_out_of_the_instrumentation_are_not_counted_as_files_without_holes() {
    let project = Project::new()
        .file(
            "src/full.php",
            "<?php\nfunction full(): int\n{\n    return 1;\n}\n",
        )
        .file(
            "src/ticks.php",
            "<?php\ndeclare(ticks=1);\nfunction ticked(): int\n{\n    return 1;\n}\n",
        )
        .file(
            "src/halt.php",
            "<?php\nfunction halted(): int\n{\n    return 1;\n}\n__halt_compiler();data",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/full.php';\n\
             #[Test] function calls(): void { assert_eq(1, \\full()); }\n",
        );

    let stdout = coverage_text(&project);

    let lines: Vec<&str> = stdout.lines().collect();
    let counts = lines
        .iter()
        .position(|l| l.contains(" passed  ") && l.contains(" failed  "))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(lines.len() > counts + 1, "{stdout}");
    // 穴の無いファイルは src/full.php の 1 個
    assert!(lines[counts + 1].contains('1'), "{stdout}");
    assert!(!lines[counts + 1].contains('3'), "{stdout}");
}
