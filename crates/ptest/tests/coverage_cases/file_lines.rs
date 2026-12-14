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

#[test]
fn text_shows_the_file_line_just_before_the_coverage_line() {
    let project = project();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command.args(["run", "--coverage"]);

    let (code, stdout, _) = project.execute(command, &[]);

    assert_eq!(code, Some(0), "{stdout}");
    let lines: Vec<&str> = stdout.lines().collect();
    let first = lines
        .iter()
        .position(|l| l.contains("src/a_hole.php"))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(lines.len() > first + 2, "{stdout}");
    // ファイルの行とカバレッジの行は、--coverage を付けない実行の件数の行の後ろに入る
    let mut plain = Command::new(env!("CARGO_BIN_EXE_ptest"));
    plain.arg("run");
    let (_, plain, _) = project.execute(plain, &[]);
    let plain: Vec<&str> = plain.lines().collect();
    assert_eq!(lines[first + 3..], plain[first..], "{stdout}");
    for (line, parts) in [
        (
            lines[first],
            &["src/a_hole.php", "66.7", "2/3", "50.0", "1/2"][..],
        ),
        (
            lines[first + 1],
            &["src/b_hole.php", "66.7", "2/3", "50.0", "1/2"][..],
        ),
        // カバレッジの割合の行(行 5/7、分岐 2/4)
        (lines[first + 2], &["71.4", "5/7", "50.0", "2/4"][..]),
    ] {
        for part in parts {
            assert!(line.contains(part), "{part}: {stdout}");
        }
    }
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
