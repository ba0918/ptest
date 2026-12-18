//! `ptest coverage`: 保存したカバレッジから、通っていない行と分岐の側を出す。

use super::*;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// `ptest coverage --format jsonl` に `args` を付けて実行する。
fn report(project: &Project, args: &[&str]) -> Run {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command.args(["coverage", "--format", "jsonl"]).args(args);
    project.run_command(command, &[])
}

/// `type` が `kind` の行。
fn of_type<'r>(run: &'r Run, kind: &str) -> Vec<&'r Value> {
    run.lines.iter().filter(|l| l["type"] == kind).collect()
}

/// `branch` の行の (行, 種類, 側)。
fn sides(run: &Run) -> BTreeSet<(u64, String, String)> {
    of_type(run, "branch")
        .into_iter()
        .map(|l| {
            (
                l["line"].as_u64().expect("行"),
                l["kind"].as_str().expect("種類").to_owned(),
                l["side"].as_str().expect("側").to_owned(),
            )
        })
        .collect()
}

/// `line` の行の行番号。
fn uncovered_lines(run: &Run) -> Vec<u64> {
    of_type(run, "line")
        .into_iter()
        .map(|l| l["line"].as_u64().expect("行"))
        .collect()
}

/// `text` の `line` 行目(1 から)の、`needle` の始まりの桁(1 から数える文字の位置)。
fn column(text: &str, line: usize, needle: &str) -> u64 {
    let row = text.lines().nth(line - 1).expect("行がある");
    let at = row
        .find(needle)
        .unwrap_or_else(|| panic!("{needle}: {row}"));
    row[..at].chars().count() as u64 + 1
}

/// 行 4、5、7 に通過記録を置き、`if` を1つ持つ関数 `{name}(bool $x)`。
fn holed(name: &str) -> String {
    format!(
        "<?php\nfunction {name}(bool $x): int\n{{\n    if ($x) {{\n        return 1;\n    }}\n    return 0;\n}}\n"
    )
}

/// 2件のテスト(`opens` は真、`closes` は偽で呼ぶ)のプロジェクト。
fn two_tests() -> Project {
    Project::new().file("src/hole.php", &holed("hole")).tests(
        "A",
        "require __DIR__ . '/../src/hole.php';\n\
         #[Test] function opens(): void { assert_eq(1, \\hole(true)); }\n\
         #[Test] function closes(): void { assert_eq(0, \\hole(false)); }\n",
    )
}

#[test]
fn uncovered_side_of_each_construct_is_shown_with_its_kind_and_side() {
    let project = Project::new()
        .file(
            "src/each.php",
            "<?php\n\
function f_elseif($a, $b) { if ($a) { return 1; } elseif ($b) { return 2; } return 0; }\n\
function f_for($n) { for ($i = 0; $i < $n; $i++) { $n--; } return $n; }\n\
function f_do($n) { do { $n--; } while ($n > 0); return $n; }\n\
function f_while($n) { while ($n > 0) { $n--; } return $n; }\n\
function f_foreach($xs) { $r = 0; foreach ($xs as $x) { $r += $x; } return $r; }\n\
function f_switch($x) { switch ($x) { case 1: return 1; default: return 2; } }\n\
function f_match($x) { return match ($x) { 1 => 'one', default => 'other' }; }\n\
function f_catch($f) { try { $f(); return 0; } catch (\\RuntimeException $e) { return 1; } }\n\
function f_ternary($a) { return $a ? 1 : 2; }\n\
function f_short($a) { return $a ?: 2; }\n\
function f_coalesce($a) { return $a ?? 2; }\n\
function f_assign($a) { $a ??= 2; return $a; }\n\
function f_and($a, $b) { return $a && $b; }\n\
function f_land($a, $b) { $r = ($a and $b); return $r; }\n\
function f_or($a, $b) { return $a || $b; }\n\
function f_lor($a, $b) { $r = ($a or $b); return $r; }\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/each.php';\n\
             #[Test] function one_side(): void {\n\
                 \\f_elseif(false, true); \\f_for(0); \\f_do(1); \\f_while(0); \\f_foreach([]);\n\
                 \\f_switch(1); \\f_match(1); \\f_catch(fn () => null); \\f_ternary(true); \\f_short(true);\n\
                 \\f_coalesce(null); \\f_assign(1); \\f_and(true, true); \\f_land(false, true);\n\
                 \\f_or(true, true); \\f_lor(false, true);\n\
                 assert_true(true);\n\
             }\n",
        );
    project.coverage().assert_passed(1);

    let run = report(&project, &["src/each.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let expected: BTreeSet<(u64, String, String)> = [
        (2, "if", "true"),
        (2, "elseif", "false"),
        (3, "for", "true"),
        (4, "do", "true"),
        (5, "while", "true"),
        (6, "foreach", "entered"),
        (7, "case", "not_matched"),
        (7, "default", "matched"),
        (8, "match_arm", "not_matched"),
        (8, "match_default", "matched"),
        (9, "catch", "entered"),
        (10, "ternary", "false"),
        (11, "short_ternary", "false"),
        (12, "coalesce", "not_null"),
        (13, "coalesce", "null"),
        (14, "&&", "short_circuit"),
        (15, "&&", "evaluated"),
        (16, "||", "evaluated"),
        (17, "||", "short_circuit"),
    ]
    .into_iter()
    .map(|(line, kind, side)| (line, kind.to_owned(), side.to_owned()))
    .collect();
    assert_eq!(sides(&run), expected, "{}", run.stdout);
}

#[test]
fn fallthrough_case_match_true_arm_and_interleaved_generators_record_their_own_sides() {
    let source = "<?php\n\
function g_switch($x) { $r = 0; switch ($x) { case 1: $r = 1; case 2: $r += 2; } return $r; }\n\
function g_match($x) { return match (true) { 1 => 'one', $x > 0 => 'pos', default => 'other' }; }\n\
function g_gen() { if (yield) { yield 'T'; } else { yield 'F'; } }\n\
function g_gen2() { if (yield) { yield 'T'; } else { yield 'F'; } }\n";
    let project = Project::new().file("src/own.php", source).tests(
        "A",
        "require __DIR__ . '/../src/own.php';\n\
         #[Test] function own(): void {\n\
             \\g_switch(1); \\g_match(5);\n\
             $g = \\g_gen(); $h = \\g_gen2(); $g->current(); $h->current(); $g->send(true); $h->send(false);\n\
             assert_true(true);\n\
         }\n",
    );
    project.coverage().assert_passed(1);

    let run = report(&project, &["src/own.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let at = |line: u64, kind: &str, side: &str| -> Vec<u64> {
        of_type(&run, "branch")
            .into_iter()
            .filter(|l| l["line"] == line && l["kind"] == kind && l["side"] == side)
            .map(|l| l["column"].as_u64().expect("桁"))
            .collect()
    };
    // 続けて入っただけの case 2 は、一致した側を通っていない
    assert!(
        at(2, "case", "matched").contains(&column(source, 2, "case 2")),
        "{}",
        run.stdout
    );
    assert!(
        !at(2, "case", "matched").contains(&column(source, 2, "case 1")),
        "{}",
        run.stdout
    );
    // match(true) の腕 1 は === で比べられるので、一致した側を通っていない
    assert_eq!(
        at(3, "match_arm", "matched"),
        vec![column(source, 3, "1 =>")],
        "{}",
        run.stdout
    );
    assert_eq!(
        sides(&run).iter().filter(|s| s.0 == 4).count(),
        1,
        "{}",
        run.stdout
    );
    assert!(sides(&run).contains(&(4, "if".to_owned(), "false".to_owned())));
    assert!(sides(&run).contains(&(5, "if".to_owned(), "true".to_owned())));
    assert_eq!(
        sides(&run).iter().filter(|s| s.0 == 5).count(),
        1,
        "{}",
        run.stdout
    );
}

#[test]
fn positions_are_the_line_and_character_column_of_each_construct() {
    let source = "<?php\n\
function p1($a, $b) { $s = 'あい'; if ($a) { return 1; } if ($b) { return 2; } return 0; }\n\
function p2($a, $b) { return [$a ? 1 : 2, $b ? 3 : 4, $a ?? 5, $b ?? 6, $a && $b, $b && $a, $a || $b, $b || $a]; }\n\
function p3($x) { switch ($x) { case 1: return 1; case 2: return 2; } }\n\
function p4($x) { return match ($x + 0) { 1 => 'a', 2 => 'b' }; }\n\
function p5($f) { try { $f(); } catch (\\LogicException $e) { return 1; } catch (\\RuntimeException $e) { return 2; } return 0; }\n\
function p6($n) { for ($i = 0, $j = 0; $i < $n, $j < $n; $i++) { } while ($n > 0) { $n--; } while ($n < 0) { $n++; } }\n";
    let project = Project::new().file("src/places.php", source).tests(
        "A",
        "#[Test] function nothing(): void { assert_true(true); }\n",
    );
    project.coverage().assert_passed(1);

    let run = report(&project, &["src/places.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let columns = |line: u64, kind: &str| -> BTreeSet<u64> {
        of_type(&run, "branch")
            .into_iter()
            .filter(|l| l["line"] == line && l["kind"] == kind)
            .map(|l| l["column"].as_u64().expect("桁"))
            .collect()
    };
    let expected = |line: usize, needles: &[&str]| -> BTreeSet<u64> {
        needles.iter().map(|n| column(source, line, n)).collect()
    };
    assert_eq!(
        columns(2, "if"),
        expected(2, &["$a) { return 1", "$b) { return 2"]),
        "{}",
        run.stdout
    );
    assert_eq!(columns(3, "ternary"), expected(3, &["$a ? 1", "$b ? 3"]));
    assert_eq!(columns(3, "coalesce"), expected(3, &["$a ?? 5", "$b ?? 6"]));
    assert_eq!(columns(3, "&&"), expected(3, &["$b, $b &&", "$a, $a ||"]));
    assert_eq!(columns(3, "||"), expected(3, &["$b, $b ||", "$a]"]));
    assert_eq!(columns(4, "case"), expected(4, &["case 1", "case 2"]));
    assert_eq!(columns(5, "match_arm"), expected(5, &["1 =>", "2 =>"]));
    assert_eq!(
        columns(6, "catch"),
        expected(6, &["catch (\\Logic", "catch (\\Runtime"])
    );
    assert_eq!(columns(7, "for"), expected(7, &["$j < $n"]));
    assert_eq!(columns(7, "while"), expected(7, &["$n > 0", "$n < 0"]));
}

/// `branch` の行の (行, 種類, `code`)。
fn codes(run: &Run) -> BTreeSet<(u64, String, String)> {
    of_type(run, "branch")
        .into_iter()
        .map(|l| {
            (
                l["line"].as_u64().expect("行"),
                l["kind"].as_str().expect("種類").to_owned(),
                l["code"]
                    .as_str()
                    .unwrap_or_else(|| panic!("code が無い: {l}"))
                    .to_owned(),
            )
        })
        .collect()
}

#[test]
fn branch_line_has_the_source_that_decides_the_branch_for_each_kind() {
    let project = Project::new()
        .file(
            "src/each.php",
            "<?php\n\
function f_elseif($a, $b) { if ($a) { return 1; } elseif ($b) { return 2; } return 0; }\n\
function f_for($n) { for ($i = 0; $i < $n; $i++) { $n--; } return $n; }\n\
function f_do($n) { do { $n--; } while ($n > 0); return $n; }\n\
function f_while($m) { while ($m > 0) { $m--; } return $m; }\n\
function f_foreach($xs) { $r = 0; foreach ($xs as $x) { $r += $x; } return $r; }\n\
function f_switch($x) { switch ($x) { case 1: return 1; default: return 2; } }\n\
function f_match($x) { return match ($x) { 1, 2 => 'low', 3 => 'mid', default => 'other' }; }\n\
function f_catch($f) { try { $f(); return 0; } catch (\\RuntimeException | \\LogicException $e) { return 1; } }\n\
function f_ternary($t) { return $t ? 1 : 2; }\n\
function f_short($s) { return $s ?: 2; }\n\
function f_coalesce($c) { return $c ?? 2; }\n\
function f_assign($g) { $g ??= 2; return $g; }\n\
function f_and($left, $right) { return $left && $right; }\n\
function f_or($p, $q) { return $p || $q; }\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/each.php';\n\
             #[Test] function one_side(): void {\n\
                 \\f_elseif(false, true); \\f_for(0); \\f_do(1); \\f_while(0); \\f_foreach([]);\n\
                 \\f_switch(1); \\f_match(1); \\f_catch(fn () => null); \\f_ternary(true); \\f_short(true);\n\
                 \\f_coalesce(null); \\f_assign(1); \\f_and(true, true); \\f_or(true, true);\n\
                 assert_true(true);\n\
             }\n",
        );
    project.coverage().assert_passed(1);

    let run = report(&project, &["src/each.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let expected: BTreeSet<(u64, String, String)> = [
        (2, "if", "$a"),
        (2, "elseif", "$b"),
        (3, "for", "$i < $n"),
        (4, "do", "$n > 0"),
        (5, "while", "$m > 0"),
        (6, "foreach", "$xs"),
        (7, "case", "1"),
        (7, "default", "default"),
        (8, "match_arm", "1, 2"),
        (8, "match_arm", "3"),
        (8, "match_default", "default"),
        (9, "catch", "\\RuntimeException | \\LogicException"),
        (10, "ternary", "$t"),
        (11, "short_ternary", "$s"),
        (12, "coalesce", "$c"),
        (13, "coalesce", "$g"),
        (14, "&&", "$right"),
        (15, "||", "$q"),
    ]
    .into_iter()
    .map(|(line, kind, code)| (line, kind.to_owned(), code.to_owned()))
    .collect();
    assert_eq!(codes(&run), expected, "{}", run.stdout);
}

#[test]
fn branch_code_joins_spaces_and_line_breaks_and_is_cut_after_60_characters() {
    let long = "$value === 'abcdefghijklmnopqrstuvwxyz' || $other === 'ABCDEFGHIJKLMNOPQRSTUVWXYZ'";
    let project = Project::new()
        .file(
            "src/shape.php",
            &format!(
                "<?php\n\
function multi($first, $second)\n{{\n    if ($first\n        &&   $second) {{\n        return 1;\n    }}\n    return 0;\n}}\n\
function long($value, $other)\n{{\n    if ({long}) {{\n        return 1;\n    }}\n    return 0;\n}}\n"
            ),
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/shape.php';\n\
             #[Test] function calls(): void { assert_eq(2, \\multi(true, true) + \\long('abcdefghijklmnopqrstuvwxyz', '')); }\n",
        );
    project.coverage().assert_passed(1);

    let run = report(&project, &["src/shape.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let code_of = |line: u64, kind: &str| -> String {
        of_type(&run, "branch")
            .into_iter()
            .find(|l| l["line"] == line && l["kind"] == kind)
            .unwrap_or_else(|| panic!("{line} {kind}: {}", run.stdout))["code"]
            .as_str()
            .expect("code")
            .to_owned()
    };
    assert_eq!(code_of(4, "if"), "$first && $second", "{}", run.stdout);
    let cut: String = long.chars().take(60).collect();
    assert_eq!(code_of(12, "if"), format!("{cut}…"), "{}", run.stdout);
}

/// 条件の文字列リテラルに `byte` をそのまま置いた分岐を1つ持ち、片側だけ通るプロジェクトを作って記録する。
fn branch_with_raw_byte(byte: u8) -> Project {
    let project = Project::new().tests(
        "A",
        "require __DIR__ . '/../src/raw.php';\n\
         #[Test] function calls(): void { assert_eq(0, \\raw('')); }\n",
    );
    let mut source = b"<?php\nfunction raw($x)\n{\n    if ($x === 'a".to_vec();
    source.push(byte);
    source.extend_from_slice(b"b') {\n        return 1;\n    }\n    return 0;\n}\n");
    fs::write(project.root().join("src/raw.php"), source).expect("書ける");
    project.coverage().assert_passed(1);
    project
}

/// `ptest coverage` の、JSONL 形式の `branch` の行の `code` と、text 形式の出力。
fn codes_in_both_formats(project: &Project) -> (Vec<String>, String) {
    let run = report(project, &["src/raw.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let codes = of_type(&run, "branch")
        .into_iter()
        .map(|l| l["code"].as_str().expect("code").to_owned())
        .collect();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command.args(["coverage", "src/raw.php"]);
    let (code, text, stderr) = project.execute(command, &[]);
    assert_eq!(code, Some(0), "{text}{stderr}");
    (codes, text)
}

#[test]
fn branch_code_shows_a_byte_that_is_not_utf8_as_hex() {
    let project = branch_with_raw_byte(0xE9);

    let (codes, text) = codes_in_both_formats(&project);

    assert_eq!(codes, ["$x === 'a\\xE9b'"], "{text}");
    assert!(text.contains("$x === 'a\\xE9b'"), "{text}");
    assert!(!text.contains('\u{FFFD}'), "{text}");
}

#[test]
fn branch_code_shows_a_control_character_as_hex() {
    let project = branch_with_raw_byte(0x1B);

    let (codes, text) = codes_in_both_formats(&project);

    assert_eq!(codes, ["$x === 'a\\x1Bb'"], "{text}");
    assert!(text.contains("$x === 'a\\x1Bb'"), "{text}");
    assert!(!text.contains('\u{1B}'), "{text:?}");
}

#[test]
fn text_report_shows_the_code_and_calls_the_listed_tests_those_that_went_the_other_way() {
    let project = Project::new()
        .file(
            "src/gate.php",
            "<?php\nfunction gate($active, $verified)\n{\n    if ($active && $verified) {\n        return 1;\n    }\n    return 0;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/gate.php';\n\
             #[Test] function both(): void { assert_eq(1, \\gate(true, true)); }\n",
        );
    project.coverage().assert_passed(1);
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command.args(["coverage", "src/gate.php"]);

    let (code, stdout, stderr) = project.execute(command, &[]);

    assert_eq!(code, Some(0), "{stdout}{stderr}");
    let branch_lines: Vec<&str> = stdout
        .lines()
        .filter(|l| l.contains("T\\A\\both"))
        .collect();
    assert_eq!(branch_lines.len(), 2, "{stdout}");
    assert!(
        branch_lines[0].contains("if") && branch_lines[0].contains("$active && $verified"),
        "{stdout}"
    );
    assert!(
        branch_lines[1].contains("&&") && branch_lines[1].contains("$verified"),
        "{stdout}"
    );
    for line in branch_lines {
        assert!(line.contains("tests covering the other branch"), "{stdout}");
        assert!(!line.contains("tests covering this branch"), "{stdout}");
    }
}

#[test]
fn side_taken_only_while_loading_is_not_saved() {
    let project = Project::new().file("src/hole.php", &holed("hole")).tests(
        "A",
        "require __DIR__ . '/../src/hole.php';\n\
         \\hole(false);\n\
         #[Test] function opens(): void { assert_eq(1, \\hole(true)); }\n",
    );
    project.coverage().assert_passed(1);

    let run = report(&project, &["src/hole.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(
        sides(&run).contains(&(4, "if".to_owned(), "false".to_owned())),
        "{}",
        run.stdout
    );
}

#[test]
fn side_decided_after_a_later_test_resumed_the_generator_belongs_to_the_starting_test() {
    let project = Project::new()
        .file(
            "src/paused.php",
            "<?php\nfunction paused()\n{\n    if (yield) {\n        yield 'T';\n    }\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/paused.php';\n\
             final class Holder { public static ?\\Generator $g = null; }\n\
             #[Test] function a_starts(): void { Holder::$g = \\paused(); Holder::$g->current(); assert_true(true); }\n\
             #[Test] function b_resumes(): void { Holder::$g?->send(true); assert_true(true); }\n\
             #[Test] function c_other(): void { assert_true(true); }\n",
        );
    let check = |run: &Run| {
        assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
        let branches = of_type(run, "branch");
        assert_eq!(branches.len(), 1, "{}", run.stdout);
        assert_eq!(branches[0]["side"], "false", "{}", run.stdout);
        assert_eq!(
            branches[0]["tests"],
            serde_json::json!(["T\\A\\a_starts"]),
            "{}",
            run.stdout
        );
    };
    project.coverage().assert_passed(3);
    check(&report(&project, &["src/paused.php"]));

    // B を実行し直さない絞り込みの後
    project
        .run(&["--coverage", "--filter", "c_other"], &[])
        .assert_passed(1);
    check(&report(&project, &["src/paused.php"]));

    // B だけを実行し直しても、A の記録に入った側は残る
    project
        .run(&["--coverage", "--filter", "b_resumes"], &[])
        .assert_passed(1);
    check(&report(&project, &["src/paused.php"]));
}

#[test]
fn file_outside_the_project_is_shown_by_its_absolute_path_in_the_run_and_in_the_report() {
    let project = Project::named("app")
        .file("ptest.toml", "sources = [\"src\", \"../shared\"]\n")
        .file("../shared/s.php", &holed("shared"))
        .tests(
            "A",
            "require __DIR__ . '/../../shared/s.php';\n\
             #[Test] function opens(): void { assert_eq(1, \\shared(true)); }\n",
        );
    let absolute = fs::canonicalize(project.root().join("../shared/s.php")).expect("ある");

    let run = project.coverage();
    let shown = report(&project, &["../shared"]);

    run.assert_passed(1);
    let in_run = of_type(&run, "file");
    let in_report = of_type(&shown, "file");
    assert_eq!(in_run.len(), 1, "{}", run.stdout);
    assert_eq!(
        in_run[0]["path"],
        absolute.to_str().expect("UTF-8"),
        "{}",
        run.stdout
    );
    assert_eq!(in_report, in_run, "{}", shown.stdout);
}

#[test]
fn side_decided_after_an_isolated_test_ran_between_belongs_to_the_starting_test_of_the_worker() {
    let project = Project::new()
        .file(
            "src/paused.php",
            "<?php\nfunction paused()\n{\n    if (yield) {\n        yield 'T';\n    }\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/paused.php';\n\
             final class Holder { public static ?\\Generator $g = null; }\n\
             #[Test] function a_starts(): void { Holder::$g = \\paused(); Holder::$g->current(); assert_true(true); }\n\
             #[Test, Isolated] function b_alone(): void { assert_true(true); }\n\
             #[Test] function c_resumes(): void { Holder::$g?->send(true); assert_true(true); }\n",
        );
    project
        .run(&["--coverage", "--workers", "1"], &[])
        .assert_passed(3);

    let run = report(&project, &["src/paused.php"]);

    let branches = of_type(&run, "branch");
    assert_eq!(branches.len(), 1, "{}", run.stdout);
    assert_eq!(
        branches[0]["tests"],
        serde_json::json!(["T\\A\\a_starts"]),
        "{}",
        run.stdout
    );
}

#[test]
fn memory_that_ptest_uses_to_send_many_sides_decided_after_a_later_test_does_not_grow_with_their_number()
 {
    // 2000 個の関数が、それぞれの `if (yield)` で止まり、次のテストで再開される
    const COUNT: usize = 2000;
    let functions: String = (0..COUNT)
        .map(|i| format!("function p{i}()\n{{\n    if (yield) {{\n        yield 1;\n    }}\n}}\n"))
        .collect();
    let project = Project::new()
        .file("src/paused.php", &format!("<?php\n{functions}"))
        .tests(
            "A",
            &format!(
                "require __DIR__ . '/../src/paused.php';\n\
                 final class Holder {{ public static array $g = []; }}\n\
                 #[Test] function a_starts(): void {{ for ($i = 0; $i < {COUNT}; $i++) {{ $g = (\"\\\\p$i\")(); $g->current(); Holder::$g[] = $g; }} assert_true(true); }}\n\
                 #[Test] function b_resumes(): void {{ foreach (Holder::$g as $g) {{ $g->send(true); }} assert_true(true); memory_reset_peak_usage(); }}\n\
                 #[Test] function c_peak(): void {{ fail('peak: ' . (memory_get_peak_usage() - memory_get_usage())); }}\n"
            ),
        );
    let message = |run: &Run, id: &str| -> String {
        run.failures()[id]["failures"][0]["message"]
            .as_str()
            .unwrap_or_else(|| panic!("{}{}", run.stdout, run.stderr))
            .to_owned()
    };
    let peak = |run: &Run| -> i64 {
        message(run, "T\\A\\c_peak")
            .strip_prefix("peak: ")
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{}", run.stdout))
    };

    let plain = project.run(&["--workers", "1"], &[]);
    let covered = project.run(&["--coverage", "--workers", "1"], &[]);

    let extra = peak(&covered) - peak(&plain);
    // 通過記録と同じく、送るのに使うメモリは、側の数に関わらず一定の範囲に収まる
    assert!(extra <= 160 * 1024, "{extra} バイト");
    let run = report(&project, &["src/paused.php"]);
    let branches = of_type(&run, "branch");
    assert_eq!(branches.len(), COUNT, "{}", run.stdout);
    for branch in branches {
        assert_eq!(branch["side"], "false", "{}", run.stdout);
        assert_eq!(branch["tests"], serde_json::json!(["T\\A\\a_starts"]));
    }
}

#[test]
fn tests_are_those_that_took_either_side_and_not_those_stopped_by_an_earlier_case() {
    let project = Project::new()
        .file(
            "src/cases.php",
            "<?php\nfunction cases($x)\n{\n    switch ($x) {\n        case 1:\n            return 1;\n        case 2:\n            return 2;\n    }\n    return 0;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/cases.php';\n\
             #[Test] function a_first(): void { assert_eq(1, \\cases(1)); }\n\
             #[Test] function b_none(): void { assert_eq(0, \\cases(3)); }\n",
        );
    project.coverage().assert_passed(2);

    let run = report(&project, &["src/cases.php"]);

    let second: Vec<&Value> = of_type(&run, "branch")
        .into_iter()
        .filter(|l| l["line"] == 7)
        .collect();
    assert_eq!(second.len(), 1, "{}", run.stdout);
    assert_eq!(second[0]["side"], "matched", "{}", run.stdout);
    assert_eq!(second[0]["tests"], serde_json::json!(["T\\A\\b_none"]));
    assert_eq!(second[0]["tests_total"], 1);
}

#[test]
fn half_covered_branch_lists_the_first_ten_test_ids_and_the_total() {
    let mut tests = String::from("require __DIR__ . '/../src/hole.php';\n");
    for i in 1..=11 {
        tests.push_str(&format!(
            "#[Test] function t{i:02}(): void {{ assert_eq(1, \\hole(true)); }}\n"
        ));
    }
    let project = Project::new()
        .file("src/hole.php", &holed("hole"))
        .file("src/never.php", &holed("never"))
        .tests("A", &tests);
    project.coverage().assert_passed(11);

    let run = report(&project, &["src"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    for line in of_type(&run, "branch") {
        if line["path"] == "src/hole.php" {
            let expected: Vec<String> = (1..=10).map(|i| format!("T\\A\\t{i:02}")).collect();
            assert_eq!(line["tests"], serde_json::json!(expected), "{}", run.stdout);
            assert_eq!(line["tests_total"], 11, "{}", run.stdout);
        } else {
            assert!(line.get("tests").is_none(), "{}", run.stdout);
            assert!(line.get("tests_total").is_none(), "{}", run.stdout);
        }
    }
    assert_eq!(of_type(&run, "branch").len(), 3, "{}", run.stdout);
    for line in of_type(&run, "line") {
        assert!(line.get("tests").is_none(), "{}", run.stdout);
    }
}

#[test]
fn lines_passed_by_tests_not_rerun_after_a_filtered_run_are_still_covered() {
    let project = two_tests();
    project.coverage().assert_passed(2);
    project
        .run(&["--coverage", "--filter", "opens"], &[])
        .assert_passed(1);

    let run = report(&project, &["src/hole.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(uncovered_lines(&run).is_empty(), "{}", run.stdout);
    assert!(sides(&run).is_empty(), "{}", run.stdout);
}

#[test]
fn records_of_a_deleted_test_are_not_used() {
    let project = two_tests();
    project.coverage().assert_passed(2);
    let project = project.tests(
        "A",
        "require __DIR__ . '/../src/hole.php';\n\
         #[Test] function opens(): void { assert_eq(1, \\hole(true)); }\n",
    );

    let run = report(&project, &["src/hole.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(uncovered_lines(&run), vec![7], "{}", run.stdout);
    assert_eq!(
        sides(&run),
        BTreeSet::from([(4, "if".to_owned(), "false".to_owned())]),
        "{}",
        run.stdout
    );
}

#[test]
fn directory_shows_only_files_with_holes_and_a_file_given_twice_once() {
    let project = Project::new()
        .file("src/full.php", "<?php\nfunction full(): int\n{\n    return 1;\n}\n")
        .file("src/b_hole.php", &holed("b_hole"))
        .file("src/a_hole.php", &holed("a_hole"))
        .tests(
            "A",
            "require __DIR__ . '/../src/full.php';\n\
             require __DIR__ . '/../src/a_hole.php';\n\
             require __DIR__ . '/../src/b_hole.php';\n\
             #[Test] function calls(): void { assert_eq(3, \\full() + \\a_hole(true) + \\b_hole(true)); }\n",
        );
    project.coverage().assert_passed(1);
    let files = |run: &Run| -> Vec<String> {
        of_type(run, "file")
            .into_iter()
            .map(|l| l["path"].as_str().expect("パス").to_owned())
            .collect()
    };

    let directory = report(&project, &["src"]);
    let full = report(&project, &["src/full.php"]);
    let twice = report(
        &project,
        &["src", "src/a_hole.php", "src/../src/a_hole.php"],
    );

    assert_eq!(
        files(&directory),
        ["src/a_hole.php", "src/b_hole.php"],
        "{}",
        directory.stdout
    );
    assert_eq!(files(&full), ["src/full.php"], "{}", full.stdout);
    assert_eq!(
        files(&twice),
        ["src/a_hole.php", "src/b_hole.php"],
        "{}",
        twice.stdout
    );
    // file の行の後に、そのファイルの通っていない所が続く
    assert_eq!(directory.lines[0]["type"], "file");
    assert_eq!(directory.lines[1]["path"], "src/a_hole.php");
}

/// `dir` の下の全てのファイルのパスと中身。
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).expect("読める") {
            let path = entry.expect("項目").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(path.clone(), fs::read(&path).expect("読める"));
            }
        }
    }
    files
}

#[test]
fn coverage_command_writes_nothing_under_ptest_and_runs_no_test() {
    let project = Project::new().file("src/hole.php", &holed("hole")).tests(
        "A",
        "require __DIR__ . '/../src/hole.php';\n\
         #[Test] function opens(): void { file_put_contents(__DIR__ . '/../ran.log', 'x', FILE_APPEND); assert_eq(1, \\hole(true)); }\n",
    );
    project.coverage().assert_passed(1);
    let before = snapshot(&project.root().join(".ptest"));
    let ran = fs::read(project.root().join("ran.log")).expect("テストが書いた");

    let run = report(&project, &["src"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(snapshot(&project.root().join(".ptest")), before);
    assert_eq!(fs::read(project.root().join("ran.log")).expect("ある"), ran);
}

#[test]
fn tests_without_usable_records_are_counted_in_a_notice() {
    let project = two_tests();
    project.coverage().assert_passed(2);
    let project = project.tests(
        "B",
        "require_once __DIR__ . '/../src/hole.php';\n\
         #[Test] function later(): void { assert_eq(1, \\hole(true)); }\n\
         #[Test] #[Skip('後で')] function skipped(): void { assert_eq(1, \\hole(true)); }\n",
    );

    let run = report(&project, &["src"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let last = run.lines.last().expect("行がある");
    assert_eq!(last["type"], "notice", "{}", run.stdout);
    assert_eq!(last["missing"], 1, "{}", run.stdout);
    assert!(last["message"].is_string());
}

#[test]
fn provider_cases_count_only_missing_labels_even_with_similar_function_names() {
    let project = Project::new().file("src/hole.php", &holed("hole")).tests(
        "A",
        "require __DIR__ . '/../src/hole.php';\n\
         function rows(): array { return ['z' => [true], 'a' => [], 'm' => [false]]; }\n\
         #[Test, CasesFrom('rows')] function open(bool $b): void { assert_eq((int) $b, \\hole($b)); }\n\
         #[Test, CasesFrom('rows')] function opens(bool $b): void { assert_eq((int) $b, \\hole($b)); }\n",
    );
    let initial = project.coverage();
    assert_eq!(initial.code, Some(1), "{}", initial.stdout);

    let run = report(&project, &["src"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let notices = of_type(&run, "notice");
    assert_eq!(notices.len(), 1, "{}", run.stdout);
    assert_eq!(notices[0]["missing"], 2, "{}", run.stdout);
    assert!(sides(&run).is_empty(), "{}", run.stdout);
}

#[test]
fn errors_before_output_exit_with_2_and_their_kind() {
    let fresh = two_tests().file("src/readme.txt", "x\n");
    let recorded = two_tests()
        .file("src/readme.txt", "x\n")
        .file("src/ticks.php", "<?php\ndeclare(ticks=1);\n$x = 1;\n")
        .file("src/halt.php", "<?php\n$x = 1;\n__halt_compiler();data")
        .file("src/constant.php", "<?php\nconst X = 1;\n");
    recorded.coverage().assert_passed(2);

    for (project, args, kind) in [
        (&fresh, &["src"][..], "no_coverage"),
        (&recorded, &["src/missing.php"][..], "filter"),
        (&recorded, &["tests/A.php"][..], "filter"),
        (&recorded, &["src/readme.txt"][..], "filter"),
        (&recorded, &["src/ticks.php"][..], "filter"),
        (&recorded, &["src/halt.php"][..], "filter"),
        (&recorded, &[][..], "usage"),
    ] {
        let run = report(project, args);

        assert_eq!(run.code, Some(2), "{args:?}: {}{}", run.stdout, run.stderr);
        let errors = of_type(&run, "error");
        assert_eq!(errors.len(), 1, "{args:?}: {}", run.stdout);
        assert_eq!(errors[0]["kind"], kind, "{args:?}: {}", run.stdout);

        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.arg("coverage").args(args);
        let (code, stdout, stderr) = project.execute(command, &[]);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(stdout.is_empty(), "{args:?}: {stdout}");
        assert!(!stderr.is_empty(), "{args:?}");
    }

    // 実行可能な行の無い、計装の対象のファイルは渡せる
    let run = report(&recorded, &["src/constant.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(of_type(&run, "file").len(), 1, "{}", run.stdout);
}

#[test]
fn coverage_command_needs_no_extension() {
    let project = two_tests();
    project
        .run(&["--coverage", "--filter", "opens"], &[])
        .assert_passed(1);
    let project = project.file("ptest.toml", "php = \"php\"\n");

    let run = report(&project, &["src"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(uncovered_lines(&run), vec![7], "{}", run.stdout);
}

#[test]
fn uncovered_places_exit_with_0() {
    let project = two_tests();
    project
        .run(&["--coverage", "--filter", "closes"], &[])
        .assert_passed(1);

    let run = report(&project, &["src/hole.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(uncovered_lines(&run), vec![5], "{}", run.stdout);
}

#[test]
fn adding_a_line_at_the_top_moves_the_positions() {
    let project = two_tests();
    project
        .run(&["--coverage", "--filter", "opens"], &[])
        .assert_passed(1);
    let project = project.file(
        "src/hole.php",
        &holed("hole").replacen("<?php\n", "<?php\nconst ADDED = 1;\n", 1),
    );

    let run = report(&project, &["src/hole.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(uncovered_lines(&run), vec![8], "{}", run.stdout);
    assert_eq!(
        sides(&run),
        BTreeSet::from([(5, "if".to_owned(), "false".to_owned())]),
        "{}",
        run.stdout
    );
    assert_eq!(of_type(&run, "file").len(), 1, "{}", run.stdout);
}

/// 文 `$a = 1;` と `$b = 2;` を `between` で区切り、`if` と2つの `return` を続ける関数 `pair(bool $x)`。
fn pair(between: &str) -> String {
    format!(
        "<?php\nfunction pair(bool $x): int\n{{\n    $a = 1;{between}$b = 2;\n    if ($x) {{\n        return $a;\n    }}\n    return $b;\n}}\n"
    )
}

#[test]
fn splitting_or_joining_statements_on_a_line_keeps_each_line_with_its_statement() {
    let split = "\n    ";
    // (記録のときの区切り、今の区切り、今の、通っていない行、今の if の行)。テストは真だけで呼ぶ
    for (recorded, now, uncovered, branch) in [(" ", split, 9, 6), (split, " ", 8, 5)] {
        let project = Project::new().file("src/pair.php", &pair(recorded)).tests(
            "A",
            "require __DIR__ . '/../src/pair.php';\n\
             #[Test] function taken(): void { assert_eq(1, \\pair(true)); }\n",
        );
        project.coverage().assert_passed(1);
        let project = project.file("src/pair.php", &pair(now));

        let run = report(&project, &["src/pair.php"]);

        // 通った行と側を、通っていないと出さない
        assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
        assert!(
            uncovered_lines(&run).iter().all(|&line| line == uncovered),
            "{}",
            run.stdout
        );
        assert!(
            sides(&run).is_subset(&BTreeSet::from([(
                branch,
                "if".to_owned(),
                "false".to_owned()
            )])),
            "{}",
            run.stdout
        );
    }
}

/// 関数 g と h を持つファイル。`g_return` は g の最後の `return` の式。
fn g_and_h(g_return: &str) -> String {
    format!(
        "<?php\nfunction g(bool $x): int\n{{\n    if ($x) {{\n        return 1;\n    }}\n    return {g_return};\n}}\n\
         function h(bool $x): int\n{{\n    if ($x) {{\n        return 1;\n    }}\n    return 0;\n}}\n"
    )
}

#[test]
fn changed_function_is_stale_until_an_affected_run() {
    let project = Project::new().file("src/gh.php", &g_and_h("0")).tests(
        "A",
        "require __DIR__ . '/../src/gh.php';\n\
         #[Test] function g_true(): void { assert_eq(1, \\g(true)); }\n\
         #[Test] function h_true(): void { assert_eq(1, \\h(true)); }\n",
    );
    project.coverage().assert_passed(2);
    let project = project.file("src/gh.php", &g_and_h("0 + 0"));

    let run = report(&project, &["src/gh.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let stale = of_type(&run, "stale");
    assert_eq!(stale.len(), 1, "{}", run.stdout);
    assert_eq!(stale[0]["path"], "src/gh.php");
    assert_eq!(stale[0]["line"], 2);
    assert_eq!(stale[0]["function"], "g");
    assert!(stale[0]["message"].is_string());
    assert!(of_type(&run, "file").is_empty(), "{}", run.stdout);
    assert_eq!(uncovered_lines(&run), vec![14], "{}", run.stdout);
    assert_eq!(
        sides(&run),
        BTreeSet::from([(11, "if".to_owned(), "false".to_owned())]),
        "{}",
        run.stdout
    );

    project.run(&["--affected"], &[]).assert_passed(1);
    let run = report(&project, &["src/gh.php"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(of_type(&run, "stale").is_empty(), "{}", run.stdout);
    assert_eq!(of_type(&run, "file").len(), 1, "{}", run.stdout);
    assert_eq!(uncovered_lines(&run), vec![7, 14], "{}", run.stdout);
    assert_eq!(
        sides(&run),
        BTreeSet::from([
            (4, "if".to_owned(), "false".to_owned()),
            (11, "if".to_owned(), "false".to_owned()),
        ]),
        "{}",
        run.stdout
    );
}

#[test]
fn directory_shows_a_file_whose_only_news_is_a_stale_function() {
    let full = |value: &str| format!("<?php\nfunction full(): int\n{{\n    return {value};\n}}\n");
    let project = Project::new()
        .file("src/full.php", &full("1"))
        .file(
            "src/same.php",
            "<?php\nfunction same(): int\n{\n    return 1;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/full.php';\n\
             require __DIR__ . '/../src/same.php';\n\
             #[Test] function calls(): void { assert_eq(2, \\full() + \\same()); }\n",
        );
    project.coverage().assert_passed(1);
    let project = project.file("src/full.php", &full("0 + 1"));

    let run = report(&project, &["src"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let stale = of_type(&run, "stale");
    assert_eq!(stale.len(), 1, "{}", run.stdout);
    assert_eq!(stale[0]["path"], "src/full.php", "{}", run.stdout);
    assert_eq!(run.lines.len(), 1, "{}", run.stdout);
}
