//! PBT のテストのカバレッジ。

use super::*;

/// `digit($x)` は `$x`(0〜9)ごとに違う行を通る。`mark()` は1行だけ。
const DIGITS: &str = "<?php\nfunction digit(int $x): int\n{\n    if ($x === 0) {\n        return 0;\n    }\n    if ($x === 1) {\n        return 1;\n    }\n    if ($x === 2) {\n        return 2;\n    }\n    if ($x === 3) {\n        return 3;\n    }\n    if ($x === 4) {\n        return 4;\n    }\n    if ($x === 5) {\n        return 5;\n    }\n    if ($x === 6) {\n        return 6;\n    }\n    if ($x === 7) {\n        return 7;\n    }\n    if ($x === 8) {\n        return 8;\n    }\n    if ($x === 9) {\n        return 9;\n    }\n    return -1;\n}\nfunction mark(): int\n{\n    return 1;\n}\n";

/// `digit()` の、`$x` ごとの `return` の行。
const RETURNS: [u32; 10] = [5, 8, 11, 14, 17, 20, 23, 26, 29, 32];

/// `mark()` の `return` の行。
const MARK: u32 = 38;

/// 1度失敗した後(縮小の候補の実行)だけ `then` を行い、`x`(0〜10000)が 500 以上なら失敗する PBT のテスト。
fn after_a_failure(then: &str) -> String {
    format!(
        "require_once __DIR__ . '/../src/digits.php';\n\
         final class Seen {{ public static bool $failed = false; }}\n\
         #[Test] function t(\\Ptest\\Draw $d): void {{\n\
           $x = $d->int(0, 10000);\n\
           if (Seen::$failed) {{ {then} }}\n\
           if ($x >= 500 && {FLAG}) {{ Seen::$failed = true; }}\n\
           assert_true($x < 500 || !{FLAG});\n\
         }}\n\
         #[Test] function stays(): void {{ assert_eq(1, \\mark()); }}\n"
    )
}

#[test]
fn every_line_passed_in_any_trial_is_saved_as_the_coverage_of_the_test() {
    let project = Project::new().file("src/digits.php", DIGITS).tests(
        "A",
        "require_once __DIR__ . '/../src/digits.php';\n\
         #[Test] function each(\\Ptest\\Draw $d): void { $x = $d->int(0, 9); assert_eq($x, \\digit($x)); }\n",
    );

    project.coverage().assert_passed(1);

    let saved = project.saved();
    let covered = &saved["T\\A\\each"];
    for line in RETURNS {
        assert!(
            covered.contains(&place("src/digits.php", line)),
            "{line}: {covered:?}"
        );
    }
}

#[test]
fn a_line_passed_only_while_shrinking_is_saved() {
    let project = Project::new()
        .file("src/digits.php", DIGITS)
        .tests("A", &after_a_failure("if ($x >= 1000) { \\mark(); }"));
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(run.code, Some(1), "{}", run.stdout);
    assert!(
        project.saved()["T\\A\\t"].contains(&place("src/digits.php", MARK)),
        "{:?}",
        project.saved()
    );
}

#[test]
fn coverage_of_a_test_whose_shrinking_candidate_exits_is_deleted() {
    let project = Project::new()
        .file("src/digits.php", DIGITS)
        .tests("A", &after_a_failure("if ($x < 400) { exit(3); }"));
    project.coverage().assert_passed(2);
    project.raise_flag();

    let run = project.coverage();

    assert_eq!(
        run.failures()["T\\A\\t"]["failures"][0]["kind"],
        "assertion",
        "{}",
        run.stdout
    );
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\stays", &[("src/digits.php", MARK)])])
    );
}

#[test]
fn coverage_of_a_test_that_discarded_too_many_trials_is_saved() {
    let project = Project::new().file("src/digits.php", DIGITS).tests(
        "A",
        "require_once __DIR__ . '/../src/digits.php';\n\
         #[Test] function t(\\Ptest\\Draw $d): void { $d->int(); \\mark(); $d->assume(false); }\n",
    );

    let run = project.coverage();

    assert_eq!(
        run.failures()["T\\A\\t"]["failures"][0]["kind"],
        "data",
        "{}",
        run.stdout
    );
    assert_eq!(
        project.saved(),
        saved_of(&[("T\\A\\t", &[("src/digits.php", MARK)])])
    );
}
