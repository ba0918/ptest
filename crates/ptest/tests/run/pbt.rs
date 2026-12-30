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
    only_error(&lines, "attribute");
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
        only_error(&lines, "attribute");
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

/// プロジェクトのルートのファイル `name` の行。無ければ空。
fn lines_of(project: &Project, name: &str) -> Vec<String> {
    fs::read_to_string(project.dir.path().join(name))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// 値を1つ取り、試行ごとに `log` に1行書いて成功するテスト `name`。
fn logging(attributes: &str, name: &str) -> String {
    format!(
        "#[Test{attributes}] function {name}(Draw $d): void {{ $x = $d->int(0, 9); file_put_contents('log', \"$x\\n\", FILE_APPEND); assert_true(true); }}\n"
    )
}

#[test]
fn a_pbt_test_runs_pbt_runs_trials_or_the_runs_of_its_attribute_and_counts_as_one_test() {
    for (attributes, config, expected) in [
        ("", "", 100),
        (", Runs(7)", "", 7),
        ("", "pbt_runs = 13\n", 13),
    ] {
        let project = pbt_project(&logging(attributes, "t")).file("ptest.toml", config);

        let (lines, code) = project.jsonl(&[]);

        assert_eq!(code, Some(0), "{lines:?}");
        assert_eq!(
            lines_of(&project, "log").len(),
            expected,
            "{attributes} {config}"
        );
        assert_counts(&lines, 1, 0, 0, 0);
        assert_eq!(summary(&lines)["total"], 1);
    }
}

#[test]
fn before_each_and_cleanup_run_for_every_trial() {
    let project = pbt_project(
        "#[BeforeEach] function setup(): void { file_put_contents('setup', \"s\\n\", FILE_APPEND); }\n\
         #[Test, Runs(5)] function t(Draw $d): void {\n\
           $d->bool();\n\
           cleanup(function (): void { file_put_contents('cleanup', \"c\\n\", FILE_APPEND); });\n\
           assert_true(true);\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
    assert_eq!(lines_of(&project, "setup").len(), 5);
    assert_eq!(lines_of(&project, "cleanup").len(), 5);
}

#[test]
fn what_a_trial_puts_in_a_context_is_not_left_for_the_next_trial() {
    let project = pbt_project(
        "final class Box { public array $items = []; }\n\
         #[Test, Runs(20)] function t(Draw $d): void {\n\
           $box = context(Box::class);\n\
           assert_eq([], $box->items);\n\
           $box->items[] = $d->int(0, 100);\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
}

#[test]
fn every_drawing_function_gives_values_in_the_range_given_by_its_arguments() {
    let project = pbt_project(
        "#[Test, Runs(2000)] function ranges(Draw $d): void {\n\
           $i = $d->int(-5, 7);\n\
           assert_true($i >= -5 && $i <= 7, \"int {$i}\");\n\
           $s = $d->string(2, 4);\n\
           assert_true(mb_check_encoding($s, 'UTF-8'), 'UTF-8');\n\
           $n = mb_strlen($s, 'UTF-8');\n\
           assert_true($n >= 2 && $n <= 4, \"string {$n}\");\n\
           $a = $d->ascii();\n\
           assert_true(preg_match('/^[\\x20-\\x7E]*$/', $a) === 1, 'ascii');\n\
           $b = $d->bytes(1, 3);\n\
           assert_true(strlen($b) >= 1 && strlen($b) <= 3, 'bytes');\n\
           $from = new \\DateTimeImmutable('2020-01-01T00:00:00Z');\n\
           $to = new \\DateTimeImmutable('2020-01-02T00:00:00+09:00');\n\
           $t = $d->dateTime($from, $to);\n\
           assert_true($t >= $from && $t <= $to, 'dateTime');\n\
           assert_eq('UTC', $t->getTimezone()->getName());\n\
           $l = $d->list(fn () => $d->bool(), 1, 3);\n\
           assert_true(count($l) >= 1 && count($l) <= 3 && array_is_list($l), 'list');\n\
           assert_true(in_array($d->choice(['a', 'b', 'c']), ['a', 'b', 'c'], true), 'choice');\n\
           $f = $d->float(-1.5, 2.5);\n\
           assert_true(is_finite($f) && $f >= -1.5 && $f <= 2.5, \"float {$f}\");\n\
           $g = $d->float();\n\
           assert_true(is_finite($g), 'finite');\n\
           assert_false($g === 0.0 && fdiv(1, $g) < 0, '-0.0');\n\
           assert_true(is_bool($d->bool()), 'bool');\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
}

#[test]
fn a_float_range_with_minus_zero_as_an_end_gives_values_in_the_range() {
    let project = pbt_project(
        "#[Test, Runs(200)] function zeros(Draw $d): void {\n\
           $a = $d->float(-1.0, -0.0);\n\
           assert_true($a >= -1.0 && $a <= 0.0, \"a {$a}\");\n\
           $b = $d->float(0.0, -0.0);\n\
           assert_true($b == 0.0, \"b {$b}\");\n\
           $c = $d->float(-0.0, 1.0);\n\
           assert_true($c >= 0.0 && $c <= 1.0, \"c {$c}\");\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
}

#[test]
fn text_draws_reach_control_characters_combining_marks_and_numeric_strings() {
    let project = pbt_project(
        r#"#[Test, Runs(500)] function text(Draw $d): void {
            $s = $d->string(2, 8);
            $a = $d->ascii(4, 8);
            $seen = '';
            if (str_contains($s, "\0")) { $seen .= 'nul '; }
            if (str_contains($s, "\n")) { $seen .= 'newline '; }
            if (str_contains($s, "e\u{301}")) { $seen .= 'combining '; }
            if (preg_match('/^[0-9]+$/D', $a)) { $seen .= 'number '; }
            if (trim($a) === '') { $seen .= 'spaces '; }
            file_put_contents('seen', $seen, FILE_APPEND);
            assert_true(true);
        }
        "#,
    );
    let (lines, code) = project.jsonl(&["--seed", "0000000000000000"]);
    assert_eq!(code, Some(0), "{lines:?}");
    let seen = fs::read_to_string(project.dir.path().join("seen")).unwrap();
    for kind in ["nul", "newline", "combining", "number", "spaces"] {
        assert!(seen.split_whitespace().any(|s| s == kind), "missing {kind}");
    }
}

#[test]
fn defaults_cover_the_whole_int_and_mix_in_the_ends_of_the_range() {
    let project = pbt_project(
        "#[Test, Runs(2000)] function ends(Draw $d): void {\n\
           file_put_contents('whole', $d->int() . \"\\n\", FILE_APPEND);\n\
           file_put_contents('ranged', $d->int(-5, 1000000) . \"\\n\", FILE_APPEND);\n\
           $s = mb_strlen($d->string(), 'UTF-8');\n\
           $l = count($d->list(fn () => $d->int(0, 1)));\n\
           assert_true($s <= 32 && $l <= 32, \"{$s} {$l}\");\n\
           $t = $d->dateTime()->getTimestamp();\n\
           assert_true($t >= 0 && $t <= 4133980799, \"{$t}\");\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
    let whole = lines_of(&project, "whole");
    for end in [i64::MIN.to_string(), i64::MAX.to_string(), "0".to_owned()] {
        assert!(whole.contains(&end), "{end}");
    }
    for value in ["-1", "1", "-128", "127", "256"] {
        assert!(whole.iter().any(|v| v == value), "missing {value}");
    }
    assert!(whole.iter().any(|v| {
        let n = v.parse::<i64>().unwrap();
        (1 << 40..i64::MAX - 1).contains(&n)
    }));
    let ranged = lines_of(&project, "ranged");
    for end in ["-5", "1000000", "0", "-4", "999999"] {
        assert!(ranged.iter().any(|v| v == end), "{end}");
    }
}

#[test]
fn ranges_ending_at_or_below_zero_give_both_ends_and_shrink_inside_the_range() {
    let project = pbt_project(
        "#[Test, Runs(500)] function ends(Draw $d): void {\n\
           file_put_contents('a', $d->int(-1, 0) . \"\\n\", FILE_APPEND);\n\
           file_put_contents('b', $d->int(-10, -1) . \"\\n\", FILE_APPEND);\n\
           $t = $d->dateTime(new \\DateTimeImmutable('@-100'), new \\DateTimeImmutable('@0'));\n\
           file_put_contents('c', $t->getTimestamp() . \"\\n\", FILE_APPEND);\n\
           assert_true(true);\n\
         }\n\
         #[Test] function to_zero(Draw $d): void { $d->int(-10, 0); assert_true(false); }\n\
         #[Test] function to_minus_one(Draw $d): void { $d->int(-10, -1); assert_true(false); }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    for (name, ends) in [
        ("a", ["-1", "0"]),
        ("b", ["-10", "-1"]),
        ("c", ["-100", "0"]),
    ] {
        let values = lines_of(&project, name);
        for end in ends {
            assert!(values.iter().any(|v| v == end), "{name} {end}");
        }
    }
    for (id, min, max) in [("T\\to_zero", -10, 0), ("T\\to_minus_one", -10, -1)] {
        let values = counterexample(test_line(&lines, id));
        assert_eq!(values.len(), 1, "{id} {values:?}");
        let value: i64 = values[0].parse().expect("整数");
        assert!((min..=max).contains(&value), "{id} {value}");
    }
}

#[test]
fn wrong_arguments_throw_invalid_argument_exception_as_an_exception_failure() {
    for call in [
        "$d->int(5, 1)",
        "$d->string(-1)",
        "$d->choice([])",
        "$d->float(NAN, 1.0)",
        "$d->dateTime(new \\DateTimeImmutable('2020-01-01T00:00:00.700Z'), new \\DateTimeImmutable('2020-01-01T00:00:00.200Z'))",
    ] {
        let project = pbt_project(&format!(
            "#[Test] function t(Draw $d): void {{ $d->bool(); {call}; assert_true(true); }}\n"
        ));

        let (lines, _) = project.jsonl(&[]);

        let line = test_line(&lines, "T\\t");
        assert_eq!(kinds(line), vec!["exception"], "{call}: {line}");
        assert!(
            line["failures"][0]["message"]
                .as_str()
                .unwrap()
                .contains("InvalidArgumentException"),
            "{call}: {line}"
        );
    }
}

#[test]
fn a_draw_kept_from_an_earlier_trial_throws_logic_exception() {
    let project = pbt_project(
        "final class Kept { public static ?Draw $draw = null; }\n\
         #[Test, Runs(3)] function t(Draw $d): void {\n\
           $d->bool();\n\
           if (Kept::$draw !== null) { Kept::$draw->bool(); }\n\
           Kept::$draw = $d;\n\
           assert_true(true);\n\
         }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    let line = test_line(&lines, "T\\t");
    assert_eq!(kinds(line), vec!["exception"], "{line}");
    assert!(
        line["failures"][0]["message"]
            .as_str()
            .unwrap()
            .contains("LogicException"),
        "{line}"
    );
}

#[test]
fn throws_is_required_of_every_trial() {
    let project = pbt_project(
        "#[Test, Runs(20), Throws(\\InvalidArgumentException::class)] function t(Draw $d): void {\n\
           if ($d->int(0, 3) !== 0) { throw new \\InvalidArgumentException('x'); }\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(1), "{lines:?}");
    assert_eq!(kinds(test_line(&lines, "T\\t")), vec!["exception"]);
}

/// 静的な数で1件目の試行だけが、自分自身を指し、デストラクタで `fail()` を呼ぶオブジェクトを残すテスト。
const FIRST_TRIAL_LEAVES_A_LOOP: &str = "\
    final class Loop { public ?Loop $self = null; public function __construct() { $this->self = $this; } public function __destruct() { fail('デストラクタ'); } }\n\
    final class Count { public static int $n = 0; }\n\
    #[Test, Runs(5)] function t(Draw $d): void {\n\
      $d->bool();\n\
      if (++Count::$n === 1) { new Loop(); }\n\
      assert_true(true);\n\
    }\n";

#[test]
fn the_boundary_after_each_trial_makes_a_destructor_failure_a_cleanup_failure() {
    let project = pbt_project(FIRST_TRIAL_LEAVES_A_LOOP);

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(kinds(test_line(&lines, "T\\t")), vec!["cleanup"]);
}

#[test]
fn output_is_that_of_the_last_trial_run() {
    let project = pbt_project(
        "final class Count { public static int $n = 0; }\n\
         #[Test, Runs(5)] function t(Draw $d): void {\n\
           $d->bool();\n\
           $n = ++Count::$n;\n\
           echo \"trial {$n};\";\n\
           assert_true($n !== 3);\n\
         }\n\
         #[Test] function after(): void { echo 'after;'; fail('次のテスト'); }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    let output = test_line(&lines, "T\\t")["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(output.contains("trial 3;"), "{output}");
    for other in ["trial 1;", "trial 2;", "trial 4;"] {
        assert!(!output.contains(other), "{output}");
    }
    assert_eq!(test_line(&lines, "T\\after")["output"], "after;");
}

#[test]
fn duration_includes_every_trial() {
    let project = pbt_project(
        "#[Test, Runs(10)] function t(Draw $d): void { $d->bool(); usleep(20000); assert_true(true); }\n",
    );

    let (lines, _) = project.jsonl(&["--verbose"]);

    let duration = test_line(&lines, "T\\t")["duration_ms"].as_f64().unwrap();
    assert!(duration >= 200.0, "{duration}");
}

/// 試行ごとに取った値を `values-{name}` に書くテスト `name`。
fn recording(name: &str) -> String {
    format!(
        "#[Test, Runs(20)] function {name}(Draw $d): void {{ file_put_contents('values-{name}', $d->int() . ' ' . bin2hex($d->string(0, 3)) . \"\\n\", FILE_APPEND); assert_true(true); }}\n"
    )
}

/// `args` で実行して、`name` のテストが取った値の並びを返す。
fn sequence(project: &Project, name: &str, args: &[&str]) -> Vec<String> {
    let path = project.dir.path().join(format!("values-{name}"));
    let _ignored = fs::remove_file(&path);
    let (lines, code) = project.jsonl(args);
    assert_eq!(code, Some(0), "{lines:?}");
    lines_of(project, &format!("values-{name}"))
}

#[test]
fn the_seed_decides_the_sequence_of_inputs() {
    let project = pbt_project(&recording("t"));

    let first = sequence(&project, "t", &[]);
    assert_eq!(first.len(), 20);
    assert_eq!(sequence(&project, "t", &[]), first);
    let fixed = sequence(&project, "t", &["--seed", "00000000deadbeef"]);
    assert_eq!(
        sequence(&project, "t", &["--seed", "00000000DEADBEEF"]),
        fixed
    );
    assert_ne!(
        sequence(&project, "t", &["--seed", "00000000deadbeee"]),
        fixed
    );
    let random = sequence(&project, "t", &["--random-seed"]);
    assert_ne!(sequence(&project, "t", &["--random-seed"]), random);
}

#[test]
fn a_test_selected_together_by_filter_gets_the_same_inputs_as_in_the_whole_run() {
    let project = pbt_project(&format!("{}{}", recording("a"), recording("ab")));

    let whole = sequence(&project, "ab", &[]);
    let filtered = sequence(&project, "ab", &["--filter", "T\\a"]);

    assert_eq!(filtered, whole);
}

#[test]
fn a_trial_discarded_by_assume_is_not_counted_and_is_not_a_test_without_assertions() {
    let project = pbt_project(
        "#[Test, Runs(20)] function t(Draw $d): void {\n\
           $x = $d->int(0, 1000);\n\
           $d->assume($x % 2 === 0);\n\
           file_put_contents('kept', \"$x\\n\", FILE_APPEND);\n\
           assert_true(true);\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
    let kept = lines_of(&project, "kept");
    assert_eq!(kept.len(), 20);
    assert!(
        kept.iter().all(|x| x.parse::<i64>().unwrap() % 2 == 0),
        "{kept:?}"
    );
}

#[test]
fn assume_is_not_stopped_by_a_catch_in_the_test() {
    let project = pbt_project(
        "#[Test, Runs(20)] function t(Draw $d): void {\n\
           $x = $d->int(0, 1000);\n\
           try { $d->assume($x % 2 === 0); } catch (\\Throwable) {}\n\
           assert_true($x % 2 === 0);\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
}

#[test]
fn releasing_an_exception_from_a_discarded_trial_can_fail_cleanup() {
    let project = pbt_project(
        "final class TrialError extends \\Exception {\n\
           public function __destruct() { throw new \\RuntimeException('release failed'); }\n\
         }\n\
         #[Test] function t(Draw $d): void {\n\
           cleanup(static function (): void { echo 'cleaned'; });\n\
           try { $d->assume(false); } catch (\\Throwable) { throw new TrialError(); }\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    let trial = test_line(&lines, "T\\t");
    assert_eq!(kinds(trial), vec!["cleanup"], "{trial}");
    assert_eq!(trial["output"], "cleaned");
    assert_eq!(code, Some(1));
}

#[test]
fn discarding_ten_times_the_runs_is_a_data_failure() {
    let project = pbt_project(
        "#[Test, Runs(7)] function t(Draw $d): void {\n\
           $d->int();\n\
           file_put_contents('ran', \"r\\n\", FILE_APPEND);\n\
           $d->assume(false);\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(1), "{lines:?}");
    assert_eq!(kinds(test_line(&lines, "T\\t")), vec!["data"]);
    assert_eq!(lines_of(&project, "ran").len(), 70);
}

#[test]
fn a_test_that_draws_nothing_in_its_first_trial_runs_once() {
    let project = pbt_project(
        "#[Test] function t(Draw $d): void { file_put_contents('ran', \"r\\n\", FILE_APPEND); assert_true(true); }\n\
         #[Test] function discarded(Draw $d): void { file_put_contents('discarded', \"r\\n\", FILE_APPEND); $d->assume(false); }\n",
    );

    let (lines, _) = project.jsonl(&["--verbose"]);

    assert_eq!(lines_of(&project, "ran").len(), 1);
    assert_eq!(test_line(&lines, "T\\t")["status"], "passed");
    assert_eq!(lines_of(&project, "discarded").len(), 1);
    assert_eq!(kinds(test_line(&lines, "T\\discarded")), vec!["data"]);
}

#[test]
fn a_passing_pbt_test_has_no_property() {
    let project = pbt_project(&logging("", "t"));

    let (lines, _) = project.jsonl(&["--verbose"]);

    assert!(test_line(&lines, "T\\t").get("property").is_none());
}

/// `int(0, 10000)` が 500 未満であることを確かめ、名前の無い値、`list()` の値、ヘルパー関数の中の値も取るテスト。
const BELOW_500: &str = "\
    function helper(Draw $d): int { return $d->int(0, 3); }\n\
    #[Test] function t(Draw $d): void {\n\
      $d->bool();\n\
      $d->list(fn () => $d->int(0, 2), 0, 2);\n\
      helper($d);\n\
      $x = $d->int(0, 10000, label: 'x');\n\
      assert_true($x < 500);\n\
    }\n";

#[test]
fn a_failed_trial_reports_seed_runs_shrinks_and_the_values_in_the_order_drawn() {
    let project = pbt_project(BELOW_500);

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(1), "{lines:?}");
    let property = &test_line(&lines, "T\\t")["property"];
    let seed = property["seed"].as_str().unwrap();
    assert_eq!(seed.len(), 16);
    assert!(
        seed.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "{seed}"
    );
    assert!(property["runs"].as_u64().unwrap() >= 1, "{property}");
    assert!(property["shrinks"].is_u64(), "{property}");
    let values = property["counterexample"].as_array().unwrap();
    assert_eq!(values.len(), 4, "{property}");
    for (value, line) in values.iter().zip([7, 8, 5, 10]) {
        assert_eq!(value["file"], "tests/p.php", "{value}");
        assert_eq!(value["line"], line, "{value}");
    }
    assert!(
        values[..3].iter().all(|v| v.get("label").is_none()),
        "{property}"
    );
    assert!(
        values[1]["value"].as_str().unwrap().starts_with('['),
        "{property}"
    );
    assert_eq!(values[3]["label"], "x");
    let x: i64 = values[3]["value"].as_str().unwrap().parse().unwrap();
    assert!(x >= 500, "{x}");

    let (again, _) = project.jsonl(&[]);
    assert_eq!(test_line(&again, "T\\t")["property"]["seed"], seed);
}

#[test]
fn the_failure_of_the_boundary_after_the_first_trial_is_reported_as_the_first_trial() {
    let project = pbt_project(FIRST_TRIAL_LEAVES_A_LOOP);

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(test_line(&lines, "T\\t")["property"]["runs"], 1);
}

/// 静的な数で `n` 件目の試行だけが `stop` を行い、次に普通のテストが続くファイル。
fn stopping_at(n: u32, stop: &str, attributes: &str) -> String {
    format!(
        "final class Count {{ public static int $n = 0; }}\n\
         #[Test, Runs(5){attributes}] function t(Draw $d): void {{\n\
           $d->bool();\n\
           if (++Count::$n === {n}) {{ {stop} }}\n\
           assert_true(true);\n\
         }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    )
}

/// `property` が、何件目の試行かと seed を持ち、最小反例を持たない。
fn assert_no_counterexample(line: &Value, runs: u64) {
    let property = &line["property"];
    assert_eq!(property["runs"], runs, "{line}");
    assert_eq!(property["counterexample"], serde_json::json!([]), "{line}");
    assert_eq!(property["seed"].as_str().map(str::len), Some(16), "{line}");
}

#[test]
fn a_trial_that_exits_is_a_crash_without_a_counterexample() {
    for attributes in ["", ", Isolated"] {
        let project = pbt_project(&stopping_at(3, "exit(3);", attributes));

        let (lines, _) = project.jsonl(&["--verbose"]);

        let line = test_line(&lines, "T\\t");
        assert_eq!(kinds(line), vec!["crash"], "{attributes}");
        assert_no_counterexample(line, 3);
        assert_eq!(test_line(&lines, "T\\next")["status"], "passed");
    }
}

#[test]
fn a_trial_that_does_not_end_is_a_timeout_without_a_counterexample() {
    let project =
        pbt_project(&stopping_at(2, "while (true) {}", "")).file("ptest.toml", "timeout = 1\n");

    let (lines, _) = project.jsonl(&["--verbose"]);

    let line = test_line(&lines, "T\\t");
    assert_eq!(kinds(line), vec!["timeout"]);
    assert_no_counterexample(line, 2);
    assert_eq!(test_line(&lines, "T\\next")["status"], "passed");
}

#[test]
fn a_trial_that_needs_a_new_worker_is_a_harness_failure_without_a_counterexample() {
    let project = pbt_project(&stopping_at(2, "ob_start(null, 0, 0);", ""));

    let (lines, _) = project.jsonl(&["--verbose"]);

    let line = test_line(&lines, "T\\t");
    assert_eq!(kinds(line), vec!["harness"], "{line}");
    assert_no_counterexample(line, 2);
    assert_eq!(test_line(&lines, "T\\next")["status"], "passed");
}

/// 最小反例の値の一覧。
fn counterexample(line: &Value) -> Vec<String> {
    line["property"]["counterexample"]
        .as_array()
        .unwrap_or_else(|| panic!("{line}"))
        .iter()
        .map(|v| v["value"].as_str().expect("value は文字列").to_owned())
        .collect()
}

/// 1度失敗した後(縮小の候補の実行)だけ `then` を行い、`x`(0〜10000)が 500 以上なら失敗するテスト。
fn after_a_failure(then: &str) -> String {
    format!(
        "final class Seen {{ public static bool $failed = false; }}\n\
         #[Test] function t(Draw $d): void {{\n\
           $x = $d->int(0, 10000, label: 'x');\n\
           if (Seen::$failed) {{ {then} }}\n\
           if ($x >= 500) {{ Seen::$failed = true; }}\n\
           assert_true($x < 500);\n\
         }}\n\
         #[Test] function next(): void {{ file_put_contents('pid-next', (string) getmypid()); assert_true(true); }}\n"
    )
}

#[test]
fn the_smallest_list_whose_sum_reaches_1000_sums_to_exactly_1000() {
    let project = pbt_project(
        "#[Test] function t(Draw $d): void {\n\
           $xs = $d->list(fn () => $d->int(0, 1000), 0, 10);\n\
           assert_true(array_sum($xs) < 1000);\n\
         }\n\
         #[Test] function sum_of(): void { assert_true(true); }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    let line = test_line(&lines, "T\\t");
    let list = &counterexample(line)[0];
    let sum: i64 = list
        .trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(|item| {
            item.split("=>")
                .last()
                .unwrap()
                .trim()
                .parse::<i64>()
                .unwrap()
        })
        .sum();
    assert_eq!(sum, 1000, "{list}");
    assert!(line["property"]["shrinks"].as_u64().unwrap() > 0, "{line}");
}

#[test]
fn shrinking_finds_a_small_failure_separated_from_a_failing_interval() {
    let project = pbt_project(
        "#[Test] function separated(Draw $d): void {\n\
           $x = $d->int(0, 10000);\n\
           assert_false($x === 1 || $x >= 1000);\n\
         }\n",
    );
    let (lines, _) = project.jsonl(&["--seed", "0000000000000000"]);
    let result = test_line(&lines, "T\\separated");
    assert_eq!(counterexample(result), vec!["1"]);
    assert!(result["property"]["shrinks"].as_u64().unwrap() > 0);
}

#[test]
fn the_smallest_integer_not_below_500_is_500() {
    let project = pbt_project(&after_a_failure(""));

    let (lines, _) = project.jsonl(&[]);

    assert_eq!(counterexample(test_line(&lines, "T\\t")), vec!["500"]);
}

#[test]
fn the_failures_are_those_of_the_run_with_the_smallest_counterexample() {
    let project = pbt_project(
        "#[Test] function t(Draw $d): void {\n\
           $x = $d->int(0, 10000, label: 'x');\n\
           assert_true($x < 500, \"x={$x}\");\n\
         }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    let line = test_line(&lines, "T\\t");
    assert_eq!(counterexample(line), vec!["500"]);
    assert!(
        line["failures"][0]["message"]
            .as_str()
            .unwrap()
            .contains("x=500"),
        "{line}"
    );
}

#[test]
fn running_again_with_the_seed_gives_the_same_counterexample_and_failure() {
    let project = pbt_project(
        "#[Test] function t(Draw $d): void {\n\
           $n = $d->int(0, 10);\n\
           $xs = [];\n\
           for ($i = 0; $i < $n; $i++) { $xs[] = $d->int(0, 100); }\n\
           assert_true(array_sum($xs) < 150);\n\
         }\n",
    );

    let (first, _) = project.jsonl(&["--random-seed"]);
    let line = test_line(&first, "T\\t");
    let seed = line["property"]["seed"].as_str().unwrap().to_owned();
    let (again, _) = project.jsonl(&["--seed", &seed]);
    let repeated = test_line(&again, "T\\t");

    assert_eq!(repeated["property"], line["property"]);
    assert_eq!(repeated["failures"][0]["line"], line["failures"][0]["line"]);
}

#[test]
fn shrinking_keeps_the_place_and_the_class_of_the_first_failure() {
    let lines_project = pbt_project(&after_a_failure(
        "if ($x < 50) { assert_true(false, 'other'); }",
    ));
    let (lines, _) = lines_project.jsonl(&[]);
    let line = test_line(&lines, "T\\t");
    assert_eq!(line["failures"][0]["line"], 10, "{line}");
    assert_eq!(counterexample(line), vec!["500"]);

    let classes = pbt_project(
        "final class Seen { public static bool $failed = false; }\n\
         #[Test] function t(Draw $d): void {\n\
           $x = $d->int(0, 10000, label: 'x');\n\
           if (Seen::$failed && $x < 50) { throw new \\LogicException('other'); }\n\
           if ($x >= 500) { Seen::$failed = true; throw new \\RuntimeException('big'); }\n\
           assert_true(true);\n\
         }\n",
    );
    let (lines, _) = classes.jsonl(&[]);
    let line = test_line(&lines, "T\\t");
    assert!(
        line["failures"][0]["message"]
            .as_str()
            .unwrap()
            .starts_with("RuntimeException"),
        "{line}"
    );
    assert_eq!(counterexample(line), vec!["500"]);
}

#[test]
fn shrinking_keeps_the_class_thrown_against_throws_and_ignores_the_message_of_a_cleanup_assertion()
{
    let throws = pbt_project(
        "final class Seen { public static bool $failed = false; }\n\
         #[Test, Throws(\\DomainException::class)] function t(Draw $d): void {\n\
           $x = $d->int(0, 10000, label: 'x');\n\
           $other = Seen::$failed && $x < 50;\n\
           if ($x >= 500 || $other) { Seen::$failed = true; throw $other ? new \\LogicException('other') : new \\RuntimeException('big'); }\n\
           throw new \\DomainException('expected');\n\
         }\n",
    );
    let (lines, _) = throws.jsonl(&[]);
    let line = test_line(&lines, "T\\t");
    assert!(
        line["failures"][0]["message"]
            .as_str()
            .unwrap()
            .contains("RuntimeException"),
        "{line}"
    );
    assert_eq!(counterexample(line), vec!["500"]);

    let cleanup = pbt_project(
        "#[Test] function t(Draw $d): void {\n\
           $x = $d->int(0, 10000, label: 'x');\n\
           cleanup(function () use ($x): void { if ($x >= 500) { fail(\"x={$x}\"); } });\n\
           assert_true(true);\n\
         }\n",
    );
    let (lines, _) = cleanup.jsonl(&[]);
    let line = test_line(&lines, "T\\t");
    assert_eq!(kinds(line), vec!["cleanup"], "{line}");
    assert_eq!(counterexample(line), vec!["500"]);
}

#[test]
fn a_warning_is_shrunk_too() {
    let project = pbt_project(
        "#[Test] function t(Draw $d): void {\n\
           $x = $d->int(0, 10000, label: 'x');\n\
           $a = [];\n\
           if ($x >= 500) { $a['missing']; }\n\
           assert_true(true);\n\
         }\n",
    );

    let (lines, _) = project.jsonl(&[]);

    let line = test_line(&lines, "T\\t");
    assert_eq!(kinds(line), vec!["warning"]);
    assert_eq!(counterexample(line), vec!["500"]);
}

#[test]
fn shrinking_stops_before_the_timeout_and_reports_the_smallest_so_far() {
    let project = pbt_project(&after_a_failure("usleep(300000);").replace(
        "if ($x >= 500) { Seen::$failed = true; }",
        "if ($x >= 500) { Seen::$failed = true; usleep(300000); file_put_contents('pid-t', (string) getmypid()); }",
    ))
    .file("ptest.toml", "timeout = 2\n");

    let (lines, _) = project.jsonl(&["--verbose"]);

    let line = test_line(&lines, "T\\t");
    assert_eq!(kinds(line), vec!["assertion"], "{line}");
    assert!(line["property"].is_object(), "{line}");
    assert_eq!(lines_of(&project, "pid-t"), lines_of(&project, "pid-next"));
}

#[test]
fn a_candidate_that_exits_reports_the_smallest_counterexample_so_far() {
    let project = pbt_project(&after_a_failure("if ($x >= 300 && $x < 400) { exit(3); }"));

    let (lines, _) = project.jsonl(&["--verbose"]);

    let line = test_line(&lines, "T\\t");
    assert_eq!(kinds(line), vec!["assertion"], "{line}");
    let x: i64 = counterexample(line)[0].parse().unwrap();
    assert!(x >= 500, "{line}");
    // 異常終了する前に、元の失敗より小さい反例を採っている
    assert!(line["property"]["shrinks"].as_u64().unwrap() >= 1, "{line}");
    assert_eq!(test_line(&lines, "T\\next")["status"], "passed");
}

#[test]
fn a_candidate_that_does_not_end_reports_the_smallest_counterexample_so_far() {
    let project = pbt_project(&after_a_failure(
        "if ($x >= 300 && $x < 400) { while (true) {} }",
    ))
    .file("ptest.toml", "timeout = 1\n");

    let (lines, _) = project.jsonl(&["--verbose"]);

    let line = test_line(&lines, "T\\t");
    assert_eq!(kinds(line), vec!["assertion"], "{line}");
    assert!(
        counterexample(line)[0].parse::<i64>().unwrap() >= 500,
        "{line}"
    );
    assert!(line["property"]["shrinks"].as_u64().unwrap() >= 1, "{line}");
    assert_eq!(test_line(&lines, "T\\next")["status"], "passed");
}

/// text 形式の出力から、`ptest run` で始まる再現のコマンドの行を取り出す。
fn reproduction(stdout: &str) -> String {
    let start = stdout
        .find("ptest run ")
        .unwrap_or_else(|| panic!("再現のコマンドがありません: {stdout}"));
    stdout[start..]
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn the_text_output_shows_the_counterexample_the_trial_the_shrinks_and_the_command() {
    let project = pbt_project(&after_a_failure("").replace(
        "$x = $d->int(0, 10000, label: 'x');",
        "$x = $d->int(0, 10000, label: 'x'); $d->bool();",
    ));
    let (lines, _) = project.jsonl(&[]);
    let property = test_line(&lines, "T\\t")["property"].clone();

    let (stdout, _, _) = text(&project, &[]);

    assert!(stdout.contains("x = 500"), "{stdout}");
    assert!(stdout.contains("tests/p.php:7 = false"), "{stdout}");
    assert!(
        stdout.contains(&format!("trial {}", property["runs"])),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("shrinks: {}", property["shrinks"])),
        "{stdout}"
    );
    assert!(
        reproduction(&stdout).contains(property["seed"].as_str().unwrap()),
        "{stdout}"
    );
}

#[test]
fn the_reproduction_command_runs_as_it_is_and_gives_the_same_counterexample() {
    // `-` で始まるテストのディレクトリのファイルも、オプションと読まれずにそのまま実行できる
    for dir in ["tests", "-tests"] {
        let project = Project::new()
            .file(
                &format!("{dir}/p.php"),
                &format!("{PBT_HEADER}{}", after_a_failure("")),
            )
            .file("ptest.toml", &format!("tests = [\"{dir}\"]\n"));
        let (lines, _) = project.jsonl(&["--random-seed"]);
        let line = test_line(&lines, "T\\t").clone();
        let (stdout, _, _) = text(
            &project,
            &["--seed", line["property"]["seed"].as_str().unwrap()],
        );
        // ptest のバイナリのパスは、空白などを含んでもよいように `$0` で渡す
        let command = reproduction(&stdout).replacen("ptest", "\"$0\"", 1) + " --format jsonl";
        let _ignored = fs::remove_dir_all(project.dir.path().join(".ptest"));

        let output = bounded(
            Command::new("sh")
                .arg("-c")
                .arg(&command)
                .arg(env!("CARGO_BIN_EXE_ptest"))
                .current_dir(project.dir.path()),
        );

        let stdout = String::from_utf8(output.stdout).unwrap();
        let again: Vec<Value> = stdout
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let repeated = test_line(&again, "T\\t");
        assert_eq!(
            repeated["property"]["counterexample"], line["property"]["counterexample"],
            "{command}"
        );
        assert_eq!(repeated["failures"][0]["line"], line["failures"][0]["line"]);
    }
}

#[test]
fn a_failure_without_a_counterexample_shows_the_seed_and_the_command_but_no_values() {
    for body in [
        stopping_at(3, "exit(3);", ""),
        "#[Test] function t(Draw $d): void { $d->int(label: 'x'); $d->assume(false); }\n"
            .to_owned(),
    ] {
        let project = pbt_project(&body);

        let (stdout, _, _) = text(&project, &[]);

        assert!(reproduction(&stdout).contains("--seed "), "{stdout}");
        assert!(!stdout.contains(" = "), "{stdout}");
    }
}

/// ほぼ全ての seed で 100 試行の中に失敗する PBT のテスト `t`。
const ALMOST_ALWAYS_FAILS: &str =
    "#[Test] function t(Draw $d): void { assert_true($d->int(0, 10000) < 9000); }\n";

/// 同じ名前で、常に成功する PBT のテスト `t`。
const ALWAYS_PASSES: &str =
    "#[Test] function t(Draw $d): void { $d->int(0, 10000); assert_true(true); }\n";

/// `args` で実行したときの、テスト `id` の `property.seed`。
fn seed_of(project: &Project, id: &str, args: &[&str]) -> String {
    let (lines, _) = project.jsonl(args);
    test_line(&lines, id)["property"]["seed"]
        .as_str()
        .unwrap_or_else(|| panic!("{lines:?}"))
        .to_owned()
}

/// 保存した seed の無い、何も付けない実行の seed。
fn default_seed() -> String {
    seed_of(&pbt_project(ALMOST_ALWAYS_FAILS), "T\\t", &[])
}

/// テストファイルを `body` に書き換える。
fn rewrite(project: &Project, body: &str) {
    fs::write(
        project.dir.path().join("tests/p.php"),
        format!("{PBT_HEADER}{body}"),
    )
    .expect("テストファイルを書ける");
}

#[test]
fn the_seed_of_a_failed_test_is_used_next_time_until_the_test_passes() {
    let default = default_seed();
    let project = pbt_project(ALMOST_ALWAYS_FAILS);
    let (lines, _) = project.jsonl(&["--random-seed"]);
    let failed = test_line(&lines, "T\\t")["property"].clone();
    assert_ne!(failed["seed"], default.as_str());

    let (again, _) = project.jsonl(&[]);
    assert_eq!(test_line(&again, "T\\t")["property"], failed);

    rewrite(&project, ALWAYS_PASSES);
    assert_eq!(project.jsonl(&[]).1, Some(0));
    rewrite(&project, ALMOST_ALWAYS_FAILS);
    assert_eq!(seed_of(&project, "T\\t", &[]), default);
}

#[test]
fn the_seed_of_a_test_that_is_no_longer_a_pbt_test_in_the_test_directory_is_dropped() {
    let default = default_seed();
    let renamed = ALMOST_ALWAYS_FAILS.replace("function t(", "function u(");
    let plain = "#[Test] function t(): void { assert_true(true); }\n";
    let other = "#[Test] function other(): void { assert_true(true); }\n";
    for changed in [renamed.as_str(), plain, other] {
        let project = pbt_project(ALMOST_ALWAYS_FAILS);
        project.jsonl(&["--random-seed"]);

        rewrite(&project, changed);
        let (lines, _) = project.jsonl(&[]);
        if changed == renamed {
            assert_eq!(
                test_line(&lines, "T\\u")["property"]["seed"],
                default.as_str()
            );
        }
        rewrite(&project, ALMOST_ALWAYS_FAILS);

        assert_eq!(seed_of(&project, "T\\t", &[]), default, "{changed}");
    }
}

#[test]
fn a_run_with_only_skipped_tests_drops_the_seeds_of_tests_gone_and_keeps_those_of_skipped_ones() {
    let default = default_seed();
    let skipped_plain = "#[Test, Skip('later')] function other(): void { assert_true(true); }\n";
    let skipped_pbt = ALMOST_ALWAYS_FAILS.replace("#[Test]", "#[Test, Skip('later')]");
    for (body, kept) in [(skipped_plain, false), (skipped_pbt.as_str(), true)] {
        let project = pbt_project(ALMOST_ALWAYS_FAILS);
        let saved = seed_of(&project, "T\\t", &["--random-seed"]);

        rewrite(&project, body);
        assert_eq!(project.jsonl(&[]).1, Some(0), "{body}");
        rewrite(&project, ALMOST_ALWAYS_FAILS);

        let expected = if kept { &saved } else { &default };
        assert_eq!(&seed_of(&project, "T\\t", &[]), expected, "{body}");
    }
}

#[test]
fn the_seed_of_a_test_left_out_of_a_run_is_kept() {
    let fails_first = "#[Test] function a(): void { assert_true(false); }\n";
    let other = "#[Test] function other(): void { assert_true(true); }\n";
    for (args, body) in [
        (
            vec!["--filter", "other"],
            format!("{ALMOST_ALWAYS_FAILS}{other}"),
        ),
        (
            vec![],
            format!(
                "{}{other}",
                ALMOST_ALWAYS_FAILS.replace("#[Test]", "#[Test, Skip('later')]")
            ),
        ),
        (
            vec!["--fail-fast", "--workers", "1"],
            format!("{fails_first}{ALMOST_ALWAYS_FAILS}"),
        ),
    ] {
        let project = pbt_project(&format!("{fails_first}{ALMOST_ALWAYS_FAILS}{other}"));
        let saved = seed_of(&project, "T\\t", &["--random-seed"]);

        rewrite(&project, &body);
        project.jsonl(&args);
        rewrite(
            &project,
            &format!("{fails_first}{ALMOST_ALWAYS_FAILS}{other}"),
        );

        assert_eq!(seed_of(&project, "T\\t", &[]), saved, "{args:?}");
    }
}

#[test]
fn a_run_with_seed_does_not_use_saved_seeds_and_does_not_drop_them() {
    let project = pbt_project(ALMOST_ALWAYS_FAILS);
    let saved = seed_of(&project, "T\\t", &["--random-seed"]);

    assert_eq!(
        seed_of(&project, "T\\t", &["--seed", "00000000000000ab"]),
        "00000000000000ab"
    );
    assert_eq!(seed_of(&project, "T\\t", &[]), "00000000000000ab");

    rewrite(&project, ALWAYS_PASSES);
    assert_eq!(project.jsonl(&["--seed", "00000000000000cd"]).1, Some(0));
    rewrite(&project, ALMOST_ALWAYS_FAILS);
    assert_eq!(seed_of(&project, "T\\t", &[]), "00000000000000ab");
    assert_ne!(saved, "00000000000000ab");
}

#[test]
fn the_seed_of_a_trial_that_exits_is_saved() {
    let project = pbt_project(&stopping_at(3, "exit(3);", ""));
    let random = seed_of(&project, "T\\t", &["--random-seed"]);

    assert_eq!(seed_of(&project, "T\\t", &[]), random);
}

#[test]
fn the_seed_of_a_test_that_discarded_too_many_trials_is_saved() {
    let project =
        pbt_project("#[Test] function t(Draw $d): void { $d->int(); $d->assume(false); }\n");
    let (first, _, _) = text(&project, &["--random-seed"]);

    let (again, _, _) = text(&project, &[]);

    assert_eq!(reproduction(&again), reproduction(&first));
}

/// `dir` の下のファイルとディレクトリの一覧。`.ptest/` の下は除く。
fn files_outside_ptest(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).expect("ディレクトリを読める") {
            let path = entry.expect("ディレクトリを読める").path();
            if path.file_name().is_some_and(|n| n == ".ptest") {
                continue;
            }
            if path.is_dir() {
                pending.push(path.clone());
            }
            found.push(path);
        }
    }
    found.sort();
    found
}

#[test]
fn saving_seeds_writes_nothing_outside_ptest() {
    let project = pbt_project(ALMOST_ALWAYS_FAILS);
    project.jsonl(&[]);
    let before = files_outside_ptest(project.dir.path());

    project.jsonl(&["--random-seed"]);
    project.jsonl(&[]);

    assert_eq!(files_outside_ptest(project.dir.path()), before);
}

#[test]
fn saving_seeds_does_not_write_through_a_link_in_place_of_the_ptest_directory() {
    let project = pbt_project("#[Test, Skip('later')] function other(): void {}\n");
    let outside = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let saved = "ptest seeds 1\n0000000000000001\tT\\gone\n";
    fs::write(outside.path().join("seeds"), saved).expect("書ける");
    std::os::unix::fs::symlink(outside.path(), project.dir.path().join(".ptest"))
        .expect("リンクを作れる");

    project.jsonl(&[]);

    let names: Vec<_> = fs::read_dir(outside.path())
        .expect("読める")
        .map(|entry| entry.expect("読める").file_name())
        .collect();
    assert_eq!(names, vec!["seeds"]);
    assert_eq!(
        fs::read_to_string(outside.path().join("seeds")).expect("読める"),
        saved
    );
}

#[test]
fn an_isolated_pbt_test_runs_every_trial_and_candidate_in_one_new_process() {
    let project = pbt_project(
        "final class Seen { public static bool $failed = false; }\n\
         #[Test, Isolated] function t(Draw $d): void {\n\
           $x = $d->int(0, 10000);\n\
           file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND);\n\
           if (Seen::$failed) { file_put_contents('shrinking', getmypid() . \"\\n\", FILE_APPEND); }\n\
           if ($x >= 500) { Seen::$failed = true; }\n\
           assert_true($x < 500);\n\
         }\n\
         #[Test] function plain(): void { file_put_contents('plain', (string) getmypid()); assert_true(true); }\n",
    );

    project.jsonl(&[]);

    let pids = lines_of(&project, "pids");
    assert!(pids.len() > 1, "{pids:?}");
    assert!(pids.iter().all(|p| p == &pids[0]), "{pids:?}");
    assert!(!lines_of(&project, "shrinking").is_empty());
    assert_ne!(lines_of(&project, "plain"), vec![pids[0].clone()]);
}

#[test]
fn the_first_example_of_the_spec_passes() {
    let project = pbt_project(
        "function cart_total(int $qty, array $prices): int { $sum = 0; foreach ($prices as $price) { $sum += $price * $qty; } return $sum; }\n\
         #[Test]\n\
         #[Runs(500)]\n\
         function total_is_sum_of_lines(Draw $d): void\n\
         {\n\
             $qty    = $d->int(1, 10, label: 'qty');\n\
             $prices = $d->list(fn () => $d->int(0, 1000), maxLength: 5);\n\
             $d->assume($prices !== []);\n\
             assert_eq(array_sum($prices) * $qty, cart_total($qty, $prices));\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
}

/// 仕様の2つ目の例の `tree()`。
const TREE: &str = "function tree(Draw $d, int $depth): array\n\
     {\n\
         if ($depth === 0 || !$d->bool()) {\n\
             return [];\n\
         }\n\
         return [tree($d, $depth - 1), tree($d, $depth - 1)];\n\
     }\n\
     function depth(array $tree): int { return $tree === [] ? 0 : 1 + max(array_map('T\\\\depth', $tree)); }\n";

#[test]
fn the_shapes_of_the_second_example_of_the_spec_are_written_with_plain_code() {
    let project = pbt_project(&format!(
        "{TREE}\
         final class Money {{ public function __construct(public readonly int $amount) {{}} }}\n\
         #[Test] function shapes(Draw $d): void {{\n\
           $pair = [$d->int(0, 9), $d->string()];\n\
           assert_true(is_int($pair[0]) && $pair[0] <= 9 && is_string($pair[1]));\n\
           $item = ['name' => $d->string(), 'qty' => $d->int(1, 5)];\n\
           assert_eq(['name', 'qty'], array_keys($item));\n\
           $price = new Money($d->int(0, 10000));\n\
           assert_true($price->amount >= 0 && $price->amount <= 10000);\n\
           $qty = $d->int(1, 9);\n\
           $discount = $qty >= 5 ? $d->int(0, 10) : 0;\n\
           assert_true($qty >= 5 || $discount === 0);\n\
           $value = $d->choice([fn () => $d->int(0, 3), fn () => $d->ascii(1, 2)])();\n\
           assert_true(is_int($value) || strlen($value) >= 1);\n\
           assert_true(depth(tree($d, 3)) <= 3);\n\
         }}\n"
    ));

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
}

#[test]
fn a_property_about_trees_shrinks_to_a_tree_of_depth_two() {
    let project = pbt_project(&format!(
        "{TREE}\
         #[Test] function shallow(Draw $d): void {{\n\
           $tree = tree($d, 4);\n\
           echo json_encode($tree);\n\
           assert_true(depth($tree) < 2);\n\
         }}\n"
    ));

    let (lines, _) = project.jsonl(&[]);

    let line = test_line(&lines, "T\\shallow");
    assert_eq!(kinds(line), vec!["assertion"], "{line}");
    // 最小反例での実行が出力した木
    let tree: Value = serde_json::from_str(line["output"].as_str().expect("出力がある"))
        .unwrap_or_else(|e| panic!("{e} {line}"));
    assert_eq!(tree_depth(&tree), 2, "{line}");
}

/// `TREE` の `depth()` と同じ数え方の、JSON の木の深さ。
fn tree_depth(tree: &Value) -> usize {
    tree.as_array()
        .expect("木は配列")
        .iter()
        .map(|child| 1 + tree_depth(child))
        .max()
        .unwrap_or(0)
}

#[test]
fn the_timeout_counts_every_trial_of_the_test_together() {
    let project = pbt_project(
        "#[Test, Runs(20)] function t(Draw $d): void { $d->bool(); usleep(200000); assert_true(true); }\n\
         #[Test] function next(): void { assert_true(true); }\n",
    )
    .file("ptest.toml", "timeout = 1\n");

    let (lines, _) = project.jsonl(&["--verbose"]);

    let line = test_line(&lines, "T\\t");
    assert_eq!(kinds(line), vec!["timeout"], "{line}");
    assert_eq!(
        line["property"]["counterexample"],
        serde_json::json!([]),
        "{line}"
    );
    assert!(line["property"]["runs"].as_u64().unwrap() > 1, "{line}");
}

#[test]
fn only_the_first_trial_decides_that_a_test_draws_nothing() {
    let project = pbt_project(
        "final class Count { public static int $n = 0; }\n\
         #[Test, Runs(5)] function t(Draw $d): void {\n\
           if (++Count::$n === 1) { $d->bool(); }\n\
           file_put_contents('ran', \"r\\n\", FILE_APPEND);\n\
           if (Count::$n === 3) { $d->assume(false); }\n\
           assert_true(true);\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
    assert_eq!(lines_of(&project, "ran").len(), 6);
}

#[test]
fn a_float_with_special_mixes_in_nan_infinities_and_negative_zero() {
    let project = pbt_project(
        "#[Test, Runs(2000)] function specials(Draw $d): void {\n\
           $f = $d->float(0.0, 1.0, special: true);\n\
           $kind = match (true) { is_nan($f) => 'nan', $f === INF => 'inf', $f === -INF => '-inf', $f === 0.0 && fdiv(1, $f) < 0 => '-0', default => 'finite' };\n\
           file_put_contents('kinds', $kind . \"\\n\", FILE_APPEND);\n\
           assert_true($kind !== 'finite' || ($f >= 0.0 && $f <= 1.0), $kind);\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(code, Some(0), "{lines:?}");
    let kinds: std::collections::BTreeSet<String> =
        lines_of(&project, "kinds").into_iter().collect();
    assert_eq!(
        kinds.into_iter().collect::<Vec<_>>(),
        vec!["-0", "-inf", "finite", "inf", "nan"]
    );
}
