//! PBT のテスト: `Ptest\Draw` を受け取るテスト関数の発見、実行前のエラー、試行、縮小、seed。

use super::*;

/// PBT のテストの書き方に使う名前を取り込んだヘッダ。
const PBT_HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Draw, Isolated, Runs, Skip, Test, Throws};\nuse function Ptest\\{assert_eq, assert_false, assert_true, cleanup, context, fail};\n";

/// `body` のテストを `tests/p.php` に置いたプロジェクト。
fn pbt_project(body: &str) -> Project {
    Project::new().file("tests/p.php", &format!("{PBT_HEADER}{body}"))
}

/// 実行前のエラーの行。ちょうど1つで、種類が `kind` であること。
fn only_error<'a>(lines: &'a [Value], kind: &str) -> &'a Value {
    let errors = of_type(lines, "error");
    assert_eq!(errors.len(), 1, "{lines:?}");
    assert_eq!(errors[0]["kind"], kind, "{lines:?}");
    errors[0]
}

#[test]
fn mistakes_in_writing_a_pbt_test_are_attribute_errors_before_running() {
    let cases = [
        (
            "Cases",
            "#[Test, Cases([[1]])] function t(Draw $d): void {}\n",
        ),
        (
            "CasesFrom",
            "function rows(): array { return [[1]]; }\n#[Test, CasesFrom('rows')] function t(Draw $d): void {}\n",
        ),
        (
            "Draw と他の引数に Cases",
            "#[Test, Cases([[1, 2]])] function t(Draw $d, int $x): void {}\n",
        ),
        (
            "Draw と他の引数",
            "#[Test] function t(Draw $d, int $x): void {}\n",
        ),
        ("Runs(0)", "#[Test, Runs(0)] function t(Draw $d): void {}\n"),
        (
            "Runs(-1)",
            "#[Test, Runs(-1)] function t(Draw $d): void {}\n",
        ),
        (
            "引数の無い Runs",
            "#[Test, Runs] function t(Draw $d): void {}\n",
        ),
        (
            "文字列の Runs",
            "#[Test, Runs('5')] function t(Draw $d): void {}\n",
        ),
        (
            "Draw の無いテストの Runs",
            "#[Test, Runs(5)] function t(): void {}\n",
        ),
        (
            "Test の無い関数の Runs",
            "#[Runs(5)] function t(Draw $d): void {}\n",
        ),
    ];
    for (name, body) in cases {
        let (lines, code) = pbt_project(body).jsonl(&[]);

        assert_eq!(code, Some(2), "{name}: {lines:?}");
        only_error(&lines, "attribute");
    }
}

#[test]
fn runs_written_without_use_is_an_attribute_error() {
    let project = Project::new().file(
        "tests/p.php",
        "<?php\nnamespace T;\nuse Ptest\\{Draw, Test};\n#[Test, runs(5)] function t(Draw $d): void {}\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(2), "{lines:?}");
    let error = only_error(&lines, "attribute");
    assert!(
        error["message"].as_str().unwrap().contains("Runs"),
        "{error}"
    );
}

#[test]
fn draw_imported_by_a_group_use_or_written_fully_qualified_makes_a_pbt_test() {
    let project = pbt_project(
        "#[Test, Runs(500)] function grouped(Draw $d): void { assert_true(true); }\n\
         #[Test] function qualified(\\Ptest\\Draw $d): void { assert_true(true); }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    assert!(of_type(&lines, "error").is_empty(), "{lines:?}");
}

#[test]
fn a_draw_parameter_of_another_shape_is_a_test_with_arguments_and_no_cases() {
    let shapes = [
        "?Draw $d",
        "Draw $d = null",
        "Draw ...$d",
        "Draw &$d",
        "\\T\\Draw $d",
    ];
    for shape in shapes {
        let (lines, code) =
            pbt_project(&format!("#[Test] function t({shape}): void {{}}\n")).jsonl(&[]);

        assert_eq!(code, Some(2), "{shape}: {lines:?}");
        let error = only_error(&lines, "attribute");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("#[Cases] も #[CasesFrom] も"),
            "{shape}: {error}"
        );
    }
    // `use` の無い `Draw` は、ファイルの名前空間の `Draw` に解決される
    let project = Project::new().file(
        "tests/p.php",
        "<?php\nnamespace T;\nuse Ptest\\Test;\n#[Test] function t(Draw $d): void {}\n",
    );
    let (lines, code) = project.jsonl(&[]);
    assert_eq!(code, Some(2), "{lines:?}");
    only_error(&lines, "attribute");
}

#[test]
fn pbt_runs_below_one_is_a_config_error() {
    let project = pbt_project("#[Test] function t(Draw $d): void { assert_true(true); }\n")
        .file("ptest.toml", "pbt_runs = 0\n");

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(2), "{lines:?}");
    only_error(&lines, "config");
}

#[test]
fn a_seed_that_is_not_sixteen_hex_digits_or_seed_with_random_seed_is_a_usage_error() {
    let project = pbt_project("#[Test] function t(Draw $d): void { assert_true(true); }\n");
    let wrong = [
        vec!["--seed", "0123456789abcde"],
        vec!["--seed", "0123456789abcdef0"],
        vec!["--seed", "0123456789abcdeg"],
        vec!["--seed", "0x23456789abcdef"],
        vec!["--seed", ""],
        vec!["--seed", "0123456789abcdef", "--random-seed"],
    ];
    for subcommand in ["run", "mutate"] {
        for args in &wrong {
            let output = bounded(
                Command::new(env!("CARGO_BIN_EXE_ptest"))
                    .arg(subcommand)
                    .args(["--format", "jsonl"])
                    .args(args)
                    .current_dir(project.dir.path()),
            );
            let stdout = String::from_utf8_lossy(&output.stdout);

            assert_eq!(
                output.status.code(),
                Some(2),
                "{subcommand} {args:?}: {stdout}"
            );
            assert!(
                stdout.contains("\"usage\""),
                "{subcommand} {args:?}: {stdout}"
            );
        }
    }
    for args in [vec!["--seed", "0123456789ABCDEF"], vec!["--random-seed"]] {
        let (lines, _) = project.jsonl(&args);
        assert!(of_type(&lines, "error").is_empty(), "{args:?}: {lines:?}");
    }
}
