//! 分岐(C1)の数え方と、集計の分岐の割合。

use super::*;

/// `if ($a && $b)` を持つ関数 `gate()`。分岐の側は4つ(`if` の真と偽、`&&` の右側を評価した、しなかった)。
const GATE: &str = "<?php\nfunction gate(bool $a, bool $b): int\n{\n    if ($a && $b) {\n        return 1;\n    }\n    return 0;\n}\n";

#[test]
fn summary_coverage_keeps_the_line_fields_and_adds_the_branch_fields() {
    let project = Project::new().file("src/gate.php", GATE).tests(
        "A",
        "require __DIR__ . '/../src/gate.php';\n\
         #[Test] function opens(): void { assert_eq(1, \\gate(true, true)); }\n",
    );

    let run = project.coverage();

    run.assert_passed(1);
    let coverage = coverage_of(&run).as_object().expect("オブジェクト");
    let mut fields: Vec<&str> = coverage.keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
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
    assert_eq!(coverage["branches_total"], 4, "{}", run.stdout);
}

#[test]
fn branches_are_counted_only_where_line_records_are_placed() {
    let project = Project::new()
        .file(
            "src/places.php",
            "<?php\n\
             $top = $argc > 1 ? 1 : 2;\n\
             function defaults(int $x = PHP_INT_SIZE > 4 ? 1 : 2): int\n\
             {\n\
                 if ($x > 0) {\n\
                     return 1;\n\
                 }\n\
                 assert((function () { return true ?: false; })());\n\
                 $arrow = fn ($y) => $y ?? 0;\n\
                 return $arrow($x);\n\
             }\n\
             final class Holder\n\
             {\n\
                 public const C = PHP_INT_SIZE > 4 ? 1 : 2;\n\
                 public int $hooked { get => $this->hooked ?? 0; }\n\
             }\n",
        )
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(coverage_of(&run)["branches_total"], 2, "{}", run.stdout);
}

#[test]
fn every_construct_has_two_sides_and_variants_count_as_their_construct() {
    // 数える構文: if、elseif、else if、別の書き方の if、while、for(最後の条件)、do-while、foreach、
    // case 2つと default、match の腕と default、catch、三項演算子、短い三項演算子、??、??=、&&、and、||、or
    // で 23 個。数えないもの: ?->、xor、for(;;)、default の無い match の一致しない側
    let project = Project::new()
        .file(
            "src/all.php",
            "<?php\n\
             function all($a, $b, array $xs, ?object $o): mixed\n\
             {\n\
                 if ($a) {\n\
                     $r = 1;\n\
                 } elseif ($b) {\n\
                     $r = 2;\n\
                 } else if ($a === $b) {\n\
                     $r = 3;\n\
                 }\n\
                 if ($b):\n\
                     $r = 4;\n\
                 endif;\n\
                 while ($a) {\n\
                     $a = false;\n\
                 }\n\
                 for ($i = 0, $j = 0; $i < 1, $j < 2; $j++) {\n\
                     $r = 5;\n\
                 }\n\
                 for (;;) {\n\
                     break;\n\
                 }\n\
                 do {\n\
                     $r = 6;\n\
                 } while ($a);\n\
                 foreach ($xs as $x) {\n\
                     $r = $x;\n\
                 }\n\
                 switch ($r) {\n\
                     case 1:\n\
                         $r = 7;\n\
                         break;\n\
                     case 2:\n\
                         $r = 8;\n\
                         break;\n\
                     default:\n\
                         $r = 9;\n\
                 }\n\
                 $m = match ($r) {\n\
                     1 => 'one',\n\
                     default => 'other',\n\
                 };\n\
                 $n = match ($r + 0) { 9 => 'nine' };\n\
                 try {\n\
                     $r = 10;\n\
                 } catch (\\RuntimeException $e) {\n\
                     $r = 11;\n\
                 }\n\
                 $t = $a ? 1 : 2;\n\
                 $s = $a ?: 3;\n\
                 $c = $a ?? 4;\n\
                 $d ??= 5;\n\
                 $e1 = $a && $b;\n\
                 $e2 = $a and $b;\n\
                 $e3 = $a || $b;\n\
                 $e4 = $a or $b;\n\
                 $p = $o?->name;\n\
                 $q = $a xor $b;\n\
                 return [$m, $n, $t, $s, $c, $d, $e1, $e2, $e3, $e4, $p, $q];\n\
             }\n",
        )
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(coverage_of(&run)["branches_total"], 46, "{}", run.stdout);
}

/// 同じプロジェクトを `--coverage` の有無で実行し、結果の行(失敗の説明を含む)が同じで、`failed` 件のテストが
/// 失敗したことを確かめる。
fn same_with_and_without_coverage(project: &Project, failed: u64) {
    let plain = project.plain();
    let covered = project.coverage();

    assert_eq!(
        plain.summary()["failed"],
        failed,
        "{}{}",
        plain.stdout,
        plain.stderr
    );
    assert_eq!(
        plain.results(),
        covered.results(),
        "{}{}",
        covered.stdout,
        covered.stderr
    );
}

#[test]
fn failed_assert_message_with_and_or_is_the_same_with_and_without_coverage() {
    let project = Project::new()
        .file(
            "src/both.php",
            "<?php\nfunction both(int $a, int $b): bool\n{\n    assert($a > 0 && $b > 0 || $a < -5);\n    return true;\n}\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/both.php';\n\
             #[Test] function fails(): void { assert_true(\\both(1, -1)); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn undefined_variable_left_of_coalesce_warns_the_same_with_and_without_coverage() {
    // 警告と、ArrayAccess の呼ばれた回数を記録し、わざと失敗させて、記録を失敗の説明に出す
    let project = Project::new()
        .file(
            "src/left.php",
            "<?php\n\
             final class Box implements ArrayAccess\n\
             {\n\
                 public array $log = [];\n\
                 public array $items = ['set' => 1];\n\
                 public function offsetExists(mixed $k): bool { $this->log[] = \"exists $k\"; return isset($this->items[$k]); }\n\
                 public function offsetGet(mixed $k): mixed { $this->log[] = \"get $k\"; return $this->items[$k]; }\n\
                 public function offsetSet(mixed $k, mixed $v): void { $this->log[] = \"set $k\"; $this->items[$k] = $v; }\n\
                 public function offsetUnset(mixed $k): void { $this->log[] = \"unset $k\"; }\n\
             }\n\
             function left(): array\n\
             {\n\
                 $warnings = [];\n\
                 set_error_handler(function (int $no, string $message) use (&$warnings): bool { $warnings[] = $message; return true; });\n\
                 $array = [];\n\
                 $box = new Box();\n\
                 $r = [$undefined ?? 'a', $array['missing'] ?? 'b', $box['set'] ?? 'c', $box['missing'] ?? 'd'];\n\
                 $fresh ??= 'e';\n\
                 $array['k'] ??= 'f';\n\
                 $box['set'] ??= 'g';\n\
                 $box['new'] ??= 'h';\n\
                 $r[] = $fresh;\n\
                 restore_error_handler();\n\
                 return [$r, $array, $box->log, $warnings];\n\
             }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/left.php';\n\
             #[Test] function shows(): void { assert_eq([], \\left()); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn operands_written_right_after_a_keyword_run_the_same_with_and_without_coverage() {
    // 式の分岐の左側が、空白を挟まずにキーワードの直後にある
    let project = Project::new()
        .file(
            "src/tight.php",
            "<?php\n\
             function tight($a, $b): array\n\
             {\n\
                 $r = [];\n\
                 $r[] = (function () use ($a) { return$a ?? 2; })();\n\
                 $r[] = (function () use ($a) { return$a ?: 3; })();\n\
                 $r[] = (function () use ($a, $b) { return$a && $b; })();\n\
                 $r[] = (function () use ($a) { return$a ? 4 : 5; })();\n\
                 return $r;\n\
             }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/tight.php';\n\
             #[Test] function shows(): void { assert_eq([], \\tight(0, true)); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn case_right_after_a_body_ending_in_a_nested_statement_falls_through_unchanged() {
    // 前の case の本体が try、foreach、波括弧の無い if で終わり、空白を挟まずに次の case が続く
    let source = "<?php\n\
         function after_try($x) { $r = []; switch ($x) { case 1: try { $r[] = 't'; } catch (\\Exception $e) { $r[] = 'c'; }case 2: $r[] = 2; } return $r; }\n\
         function after_foreach($x, $xs) { $r = []; switch ($x) { case 1: foreach ($xs as $v) $r[] = $v;case 2: $r[] = 2; } return $r; }\n\
         function after_if($x, $a) { $r = []; switch ($x) { case 1: if ($a)\n $r[] = 'i';case 2: $r[] = 2; } return $r; }\n";
    let project = Project::new().file("src/fall.php", source).tests(
        "A",
        "require_once __DIR__ . '/../src/fall.php';\n\
         #[Test] function shows(): void { assert_eq([], [\\after_try(1), \\after_foreach(1, [7, 8]), \\after_if(1, false), \\after_if(1, true)]); }\n",
    );

    same_with_and_without_coverage(&project, 1);

    // after_if の case 1 の一致と if の偽だけに進む。続けて入った case 2 を一致と数えない
    let project = Project::new().file("src/fall.php", source).tests(
        "A",
        "require_once __DIR__ . '/../src/fall.php';\n\
         #[Test] function falls(): void { assert_eq([2], \\after_if(1, false)); }\n",
    );
    let run = project.coverage();
    run.assert_passed(1);
    assert_eq!(coverage_of(&run)["branches_covered"], 2, "{}", run.stdout);
}

#[test]
fn switch_and_match_on_a_variable_read_it_the_same_with_and_without_coverage() {
    // php は、値が変数1つの switch と match では、比べるたびにその変数を読む(case や腕の条件で代わった値と
    // 比べ、未定義なら switch は比べた回数だけ警告する。match は、書いたままの値の条件では全体で1回だけ
    // 警告する)。比べない default だけなら読まない
    let project = Project::new()
        .file(
            "src/subjects.php",
            "<?php\n\
             function sw_assigned($x) { switch ($x) { case $x = 2: return 'a'; case 2: return 'b'; default: return 'd'; } }\n\
             function m_assigned($x) { return match ($x) { $x = 2 => 'a', 2 => 'b', default => 'd' }; }\n\
             function sw_undefined() { switch ($u) { case 1: return 'a'; case 2: return 'b'; } return 'n'; }\n\
             function m_undefined() { return match ($u) { 1 => 'a', 2 => 'b', default => 'd' }; }\n\
             function sw_default() { switch ($u) { default: return 'd'; } }\n\
             function m_default() { return match ($u) { default => 'd' }; }\n\
             function m_parenthesized($x) { return match (($x)) { $x = 2 => 'a', default => 'd' }; }\n\
             function m_folded() { return match ($u) { 1 => 'a', (1 ?: 2) => 'b', default => 'd' }; }\n\
             function subjects(): array\n\
             {\n\
                 $warnings = [];\n\
                 set_error_handler(function (int $no, string $message, string $file, int $line) use (&$warnings): bool { $warnings[] = \"$line: $message\"; return true; });\n\
                 $r = [sw_assigned(1), m_assigned(1), sw_undefined(), m_undefined(), sw_default(), m_default(), m_parenthesized(1), m_folded()];\n\
                 restore_error_handler();\n\
                 return [$r, $warnings];\n\
             }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/subjects.php';\n\
             #[Test] function shows(): void { assert_eq([], \\subjects()); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn unhandled_match_errors_report_the_same_line_with_and_without_coverage() {
    // php は、default の無い match でどの腕にも一致しないと UnhandledMatchError を投げる。その行は、値と
    // 腕の条件の書き方で決まる
    let project = Project::new()
        .file(
            "src/unhandled.php",
            "<?php\n\
             function strings($x) {\n    return match ($x) {\n        'a' => 1,\n        'b' => 2,\n    };\n}\n\
             function ints($x) {\n    return match ($x) {\n        1 => 1,\n        2 => 2,\n    };\n}\n\
             function many($x) {\n    return match ($x) {\n        1 => 1,\n        2 => 2,\n        3, 4 => 3,\n        5 => 5,\n    };\n}\n\
             function computed($x, $y) {\n    return match ($x) {\n        $y => 1,\n        $y + 1 => 2,\n    };\n}\n\
             function subject($x) {\n    return match (\n        $x + 0\n    ) {\n        1 => strlen(\n            'a'),\n        2 => 2,\n    };\n}\n\
             function assigned($x) {\n    return match ($x ??=\n        1\n    ) {\n        1 => 1,\n        2 => 2,\n    };\n}\n\
             function one_line($x) { return match ($x) { 1 => 1, 2 => 2 }; }\n\
             function unhandled(): array\n\
             {\n\
                 $r = [];\n\
                 foreach ([['strings', ['z']], ['ints', [9]], ['many', [9]], ['computed', [9, 1]], ['subject', [9]], ['assigned', [9]], ['one_line', [9]], ['ints', [2]]] as [$f, $args]) {\n\
                     try {\n\
                         $r[] = $f(...$args);\n\
                     } catch (UnhandledMatchError $e) {\n\
                         $r[] = [$f, $e->getMessage(), $e->getLine()];\n\
                     }\n\
                 }\n\
                 return $r;\n\
             }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/unhandled.php';\n\
             #[Test] function shows(): void { assert_eq([], \\unhandled()); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn coalescing_assignment_passed_by_reference_fails_the_same_with_and_without_coverage() {
    // php は ??= の値を変数として渡さないので、参照で受ける引数には渡せない(Error)
    let project = Project::new()
        .file(
            "src/refs.php",
            "<?php\n\
             function takes(&$a) { $a = 'set'; return 'ran'; }\n\
             function unset_left() { $r = takes($b ??= 3); return [$r, $b]; }\n\
             function set_left() { $b = 1; $r = takes($b ??= 3); return [$r, $b]; }\n\
             function internal() { $a = null; $x = array_pop($a ??= [1, 2]); return [$x, $a]; }\n\
             function refs(): array\n\
             {\n\
                 $r = [];\n\
                 $warnings = [];\n\
                 set_error_handler(function (int $no, string $message, string $file, int $line) use (&$warnings): bool { $warnings[] = \"$line: $message\"; return true; });\n\
                 foreach (['unset_left', 'set_left', 'internal'] as $f) {\n\
                     try {\n\
                         $r[$f] = $f();\n\
                     } catch (Error $e) {\n\
                         $r[$f] = [$e->getMessage(), $e->getLine()];\n\
                     }\n\
                 }\n\
                 restore_error_handler();\n\
                 return [$r, $warnings];\n\
             }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/refs.php';\n\
             #[Test] function shows(): void { assert_eq([], \\refs()); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn bodies_that_are_only_a_closing_tag_run_the_same_with_and_without_coverage() {
    // 波括弧の無い本体が `?>` だけ(php はそれを空の文として読む)で、後ろの HTML は本体の外
    let project = Project::new()
        .file(
            "src/tags.php",
            "<?php\n\
             function in_foreach($xs) { foreach ($xs as $x) ?>e<?php\n    return 1; }\n\
             function nested($a, $xs) { if ($a) foreach ($xs as $x) ?>n<?php\n    return 2; }\n\
             function in_if() { if (yield) ?>i<?php\n    return 3; }\n\
             function in_while() { while (yield) ?>w<?php\n    return 4; }\n\
             function in_for() { for (; yield;) ?>f<?php\n    return 5; }\n\
             function in_elseif() { if (false) { } elseif (yield) ?>l<?php\n    return 6; }\n\
             function tags(): string\n\
             {\n\
                 ob_start();\n\
                 in_foreach([]);\n\
                 in_foreach([1, 2]);\n\
                 nested(true, [1]);\n\
                 nested(false, []);\n\
                 foreach (['in_if', 'in_while', 'in_for', 'in_elseif'] as $f) {\n\
                     $g = $f();\n\
                     $g->current();\n\
                     $g->send(true);\n\
                     $g->send(false);\n\
                 }\n\
                 return ob_get_clean();\n\
             }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/tags.php';\n\
             #[Test] function shows(): void { assert_eq([], \\tags()); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn line_comments_ended_by_a_closing_tag_after_a_bare_yield_run_the_same_with_and_without_coverage()
{
    // 1行のコメントは `?>` で終わり、その後ろはコードの外
    let project = Project::new()
        .file(
            "src/comments.php",
            "<?php\n\
             function slashes() { $x = null; $x ??= yield // c ?>\n<?php return $x; }\n\
             function hashes($a) { $r = $a ?: yield # c ?>\n<?php return $r; }\n\
             function both() { $r = (yield) ?? yield // c ?>\n<?php return $r; }\n\
             function in_case($a) { switch ($a) { case 1 // c ?>\n<?php return 'one'; default: return 'other'; } }\n\
             function comments(): array\n\
             {\n\
                 $r = [in_case(1), in_case(2)];\n\
                 foreach (['slashes', 'hashes', 'both'] as $f) {\n\
                     $g = $f === 'hashes' ? $f(0) : $f();\n\
                     $g->current();\n\
                     $g->send(5);\n\
                     if ($g->valid()) { $g->send(6); }\n\
                     $r[] = $g->getReturn();\n\
                 }\n\
                 return $r;\n\
             }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/comments.php';\n\
             #[Test] function shows(): void { assert_eq([], \\comments()); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn switch_in_a_function_with_labels_named_like_the_added_ones_runs_the_same_with_and_without_coverage()
 {
    // 計装が case に足すラベルと同じ形の名前のラベルを、記録のキーになりうる番号の分だけ置く
    let labels: String = (1..=200).map(|n| format!("ptest_branch_{n}: ")).collect();
    let source = format!(
        "<?php\nfunction labeled($x) {{ switch ($x) {{ case 1: return 1; case 2: return 2; }} {labels}return 0; }}\n"
    );
    let project = Project::new().file("src/labels.php", &source).tests(
        "A",
        "require_once __DIR__ . '/../src/labels.php';\n\
         #[Test] function shows(): void { assert_eq([], [\\labeled(1), \\labeled(2), \\labeled(3)]); }\n",
    );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn nan_condition_warns_once_with_and_without_coverage() {
    let project = Project::new()
        .file(
            "src/nan.php",
            "<?php\n\
             function nan_conditions(): array\n\
             {\n\
                 $warnings = [];\n\
                 set_error_handler(function (int $no, string $message) use (&$warnings): bool { $warnings[] = $message; return true; });\n\
                 $n = NAN;\n\
                 $r = [];\n\
                 if ($n) {\n\
                     $r[] = 'if';\n\
                 }\n\
                 $i = 0;\n\
                 while ($n && $i < 1) {\n\
                     $i++;\n\
                 }\n\
                 $r[] = $n ? 't' : 'f';\n\
                 $r[] = $n ?: 's';\n\
                 $r[] = $n || false;\n\
                 restore_error_handler();\n\
                 return [$r, $warnings];\n\
             }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/nan.php';\n\
             #[Test] function shows(): void { assert_eq([], \\nan_conditions()); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn nan_sent_into_a_condition_split_over_lines_warns_on_the_same_line_with_and_without_coverage() {
    // 条件の yield に NAN を送り、警告の行を失敗の説明に出す
    let project = Project::new()
        .file(
            "src/nan.php",
            "<?php\n\
             function in_if() {\n    if (\n        yield\n    ) {\n        return 1;\n    }\n}\n\
             function in_elseif() {\n    if (false) {\n    } elseif (\n        yield\n    ) {\n        return 1;\n    }\n}\n\
             function in_while() {\n    while (\n        yield\n    ) {\n        return 1;\n    }\n}\n\
             function in_for() {\n    for (;\n        yield\n    ;) {\n        return 1;\n    }\n}\n\
             function in_do() {\n    do {\n    } while (\n        yield\n    );\n}\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/nan.php';\n\
             #[Test] function shows(): void {\n\
                 $lines = [];\n\
                 set_error_handler(function (int $no, string $message, string $file, int $line) use (&$lines): bool { $lines[] = $line; return true; });\n\
                 foreach (['in_if', 'in_elseif', 'in_while', 'in_for', 'in_do'] as $f) { $g = $f(); $g->current(); $g->send(NAN); }\n\
                 restore_error_handler();\n\
                 assert_eq([], $lines);\n\
             }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn generators_suspended_in_a_decision_whose_condition_yields_hold_no_more_memory_with_coverage() {
    // 表の構文ごとに、判定の条件(catch は try の中)の yield で止める。記録の呼び出しを途中のまま抱えて止まると、
    // php はその呼び出しのフレームを generator に移すので、止める前後でメモリの使用量が増える
    let project = Project::new()
        .file(
            "src/held.php",
            "<?php\n\
             function g_if() { if (yield) { return 1; } return 0; }\n\
             function g_elseif() { if (false) { return 2; } elseif (yield) { return 1; } return 0; }\n\
             function g_while() { while (yield) { return 1; } return 0; }\n\
             function g_for() { for (; yield;) { return 1; } return 0; }\n\
             function g_do() { do { $x = 1; } while (yield); return 0; }\n\
             function g_foreach() { foreach ((yield) ?? [] as $x) { return 1; } return 0; }\n\
             function g_case() { switch (1) { case yield: return 1; default: return 0; } }\n\
             function g_switch() { switch (yield) { case 1: return 1; default: return 0; } }\n\
             function g_arm() { return match (1) { yield => 1, default => 0 }; }\n\
             function g_match() { return match (yield) { 1 => 1, default => 0 }; }\n\
             function g_catch() { try { $x = yield; } catch (\\Exception $e) { return 1; } return 0; }\n\
             function g_ternary() { return (yield) ? 1 : 0; }\n\
             function g_short() { return (yield) ?: 0; }\n\
             function g_coalesce() { return (yield) ?? 0; }\n\
             function g_assign() { $a = []; $a[yield] ??= 1; return $a; }\n\
             function g_and() { return (yield) && true; }\n\
             function g_or() { return (yield) || false; }\n\
             function g_and_word() { return (yield) and true; }\n\
             function g_or_word() { return (yield) or false; }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/held.php';\n\
             function grown(\\Generator $g): int {\n\
                 $before = memory_get_usage();\n\
                 $g->current();\n\
                 return memory_get_usage() - $before;\n\
             }\n\
             #[Test] function holds(): void {\n\
                 $names = ['g_if', 'g_elseif', 'g_while', 'g_for', 'g_do', 'g_foreach', 'g_case', 'g_switch', 'g_arm',\n\
                     'g_match', 'g_catch', 'g_ternary', 'g_short', 'g_coalesce', 'g_assign', 'g_and', 'g_or',\n\
                     'g_and_word', 'g_or_word'];\n\
                 $held = [];\n\
                 $grown = [];\n\
                 foreach ($names as $name) {\n\
                     $g = $name();\n\
                     $grown[$name] = grown($g);\n\
                     $held[] = $g;\n\
                 }\n\
                 assert_eq(array_fill_keys($names, 0), $grown);\n\
             }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
}

#[test]
fn static_initializers_php_folds_keep_their_value_before_the_first_call_with_and_without_coverage()
{
    // php は、条件か左側がコンパイルのときに決まる初期値を畳み、呼び出しの前からリフレクションで値が見える
    let project = Project::new()
        .file(
            "src/folded.php",
            "<?php\n\
             function seed() { return 5; }\n\
             function f_ternary() { static $v = true ? 1 : seed(); return $v; }\n\
             function f_coalesce() { static $v = 1 ?? seed(); return $v; }\n\
             function f_and() { static $v = false && seed(); return $v; }\n\
             function f_or() { static $v = true || seed(); return $v; }\n\
             function f_short() { static $v = 2 ?: seed(); return $v; }\n\
             function f_run() { static $v = seed() ? 1 : 2; return $v; }\n\
             function statics(): array\n\
             {\n\
                 $r = [];\n\
                 foreach (['f_ternary', 'f_coalesce', 'f_and', 'f_or', 'f_short', 'f_run'] as $f) {\n\
                     $r[$f] = (new ReflectionFunction($f))->getStaticVariables();\n\
                 }\n\
                 return $r;\n\
             }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/folded.php';\n\
             #[Test] function shows(): void { assert_eq([], \\statics()); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn defined_variables_are_the_same_with_and_without_coverage() {
    let project = Project::new()
        .file(
            "src/vars.php",
            "<?php\n\
             function vars($a, array $xs): array\n\
             {\n\
                 if ($a && $xs) {\n\
                     $r = 1;\n\
                 } elseif ($a || $xs) {\n\
                     $r = 2;\n\
                 }\n\
                 while ($a) {\n\
                     $a = false;\n\
                 }\n\
                 foreach ($xs as $x) {\n\
                     $r = $x;\n\
                 }\n\
                 switch ($a) {\n\
                     case 1:\n\
                         $s = 1;\n\
                 }\n\
                 $m = match ($a) { 1 => 'one', default => 'other' };\n\
                 try {\n\
                     $t = 1;\n\
                 } catch (\\Exception $e) {\n\
                     $t = 2;\n\
                 }\n\
                 $u = $a ? 1 : ($a ?: ($a ?? 2));\n\
                 $w ??= 3;\n\
                 return array_keys(get_defined_vars());\n\
             }\n",
        )
        .tests(
            "A",
            "require_once __DIR__ . '/../src/vars.php';\n\
             #[Test] function shows(): void { assert_eq([], \\vars(false, [1])); }\n",
        );

    same_with_and_without_coverage(&project, 1);
}

#[test]
fn branch_sides_count_only_the_sides_taken_while_tests_run() {
    let project = Project::new().file("src/gate.php", GATE).tests(
        "A",
        "require __DIR__ . '/../src/gate.php';\n\
         #[Test] function opens(): void { assert_eq(1, \\gate(true, true)); }\n",
    );
    let loading = Project::new().file("src/gate.php", GATE).tests(
        "A",
        "require __DIR__ . '/../src/gate.php';\n\
         \\gate(false, false);\n\
         #[Test] function opens(): void { assert_eq(1, \\gate(true, true)); }\n",
    );

    for project in [project, loading] {
        let run = project.coverage();

        run.assert_passed(1);
        let coverage = coverage_of(&run);
        assert_eq!(coverage["branches_total"], 4, "{}", run.stdout);
        assert_eq!(coverage["branches_covered"], 2, "{}", run.stdout);
    }
}

#[test]
fn branch_denominator_includes_files_no_test_loads_and_branch_percent_never_fails_the_run() {
    let project = Project::new()
        .file("src/gate.php", GATE)
        .file(
            "src/other.php",
            "<?php\nfunction other(bool $a): int\n{\n    return $a ? 1 : 0;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/gate.php';\n\
             #[Test] function opens(): void { assert_eq(1, \\gate(true, true)); }\n",
        );

    let run = project.coverage();

    run.assert_passed(1);
    let coverage = coverage_of(&run);
    assert_eq!(coverage["branches_total"], 6, "{}", run.stdout);
    assert!(
        coverage["branches_percent"].as_f64().expect("数") <= 50.0,
        "{}",
        run.stdout
    );
}

#[test]
fn branch_percent_is_99_9_and_0_1_near_the_ends() {
    // if を 1000 個持つ関数。条件は、渡したクロージャが番号ごとに返す値
    let mut source = String::from("<?php\nfunction thousand(Closure $c): void\n{\n");
    for i in 0..1000 {
        source.push_str(&format!("    if ($c({i})) {{\n        $c(-1);\n    }}\n"));
    }
    source.push_str("}\n");
    let all_but_one = Project::new().file("src/thousand.php", &source).tests(
        "A",
        "require __DIR__ . '/../src/thousand.php';\n\
         #[Test] function most(): void {\n\
             \\thousand(fn (int $i) => true);\n\
             \\thousand(fn (int $i) => $i === 999);\n\
             assert_true(true);\n\
         }\n",
    );
    let only_one = Project::new().file("src/thousand.php", &source).tests(
        "A",
        "require __DIR__ . '/../src/thousand.php';\n\
         #[Test] function first(): void {\n\
             try {\n\
                 \\thousand(fn (int $i) => $i === 0 ? false : throw new \\LogicException());\n\
             } catch (\\LogicException) {\n\
             }\n\
             assert_true(true);\n\
         }\n",
    );

    for (project, covered, percent) in [(all_but_one, 1999, 99.9), (only_one, 1, 0.1)] {
        let run = project.coverage();

        run.assert_passed(1);
        let coverage = coverage_of(&run);
        assert_eq!(coverage["branches_total"], 2000, "{}", run.stdout);
        assert_eq!(coverage["branches_covered"], covered, "{}", run.stdout);
        assert_eq!(coverage["branches_percent"], percent, "{}", run.stdout);
    }
}

/// 構文ごとに1つの判定を持つ関数(`switch`、`match`、`elseif` は、その構文の分岐だけ)。
const CONSTRUCTS: &str = "<?php\n\
function c_if($a) { if ($a) { return 1; } return 0; }\n\
function c_elseif($a, $b) { if ($a) { return 1; } elseif ($b) { return 2; } return 0; }\n\
function c_else_if($a, $b) { if ($a) { return 1; } else if ($b) { return 2; } return 0; }\n\
function c_alt($a) { if ($a): return 1; endif; return 0; }\n\
function c_while($n) { while ($n > 0) { $n--; } return $n; }\n\
function c_for($n) { for ($i = 0; $i < $n; $i++) { $n--; } return $n; }\n\
function c_do($n) { do { $n--; } while ($n > 0); return $n; }\n\
function c_foreach($xs) { $r = 0; foreach ($xs as $x) { $r += $x; } return $r; }\n\
function c_foreach_bare($xs) { $r = 0; foreach ($xs as $x) $r += $x; return $r; }\n\
function c_switch($x) { $r = 0; switch ($x) { case 1: $r = 1; case 2: $r += 2; } return $r; }\n\
function c_default($x) { switch ($x) { case 1: return 1; default: return 2; } }\n\
function c_match($x) { return match ($x) { 1 => 'one', default => 'other' }; }\n\
function c_match_true($x) { return match (true) { 1 => 'one', $x > 0 => 'pos', default => 'other' }; }\n\
function c_match_bare($x) { return match ($x + 0) { 1 => 'one' }; }\n\
function c_catch($f) { try { $f(); return 0; } catch (\\RuntimeException $e) { return 1; } }\n\
function c_ternary($a) { return $a ? 1 : 2; }\n\
function c_short($a) { return $a ?: 2; }\n\
function c_coalesce($a) { return $a ?? 2; }\n\
function c_assign($a) { $a ??= 2; return $a; }\n\
function c_and($a, $b) { return $a && $b; }\n\
function c_or($a, $b) { return $a || $b; }\n\
function c_land($a, $b) { $r = ($a and $b); return $r; }\n\
function c_lor($a, $b) { $r = ($a or $b); return $r; }\n\
function c_gen() { if (yield) { yield 'T'; } else { yield 'F'; } }\n\
function c_loop() { foreach ([1] as $x) { yield $x; } }\n";

#[test]
fn each_side_of_every_construct_is_counted_once_taken() {
    // (テストの名前, テストの本体, 数える側)
    let cases: &[(&str, &str, u64)] = &[
        ("t01_if_one", "\\c_if(true);", 1),
        ("t02_if_both", "\\c_if(true); \\c_if(false);", 2),
        ("t03_elseif_one", "\\c_elseif(false, true);", 2),
        (
            "t04_elseif_both",
            "\\c_elseif(false, true); \\c_elseif(false, false);",
            3,
        ),
        ("t05_else_if_one", "\\c_else_if(false, true);", 2),
        (
            "t06_else_if_both",
            "\\c_else_if(false, true); \\c_else_if(false, false);",
            3,
        ),
        ("t07_alt_one", "\\c_alt(true);", 1),
        ("t08_alt_both", "\\c_alt(true); \\c_alt(false);", 2),
        ("t09_while_one", "\\c_while(0);", 1),
        ("t10_while_both", "\\c_while(1);", 2),
        ("t11_for_one", "\\c_for(0);", 1),
        ("t12_for_both", "\\c_for(1);", 2),
        ("t13_do_one", "\\c_do(1);", 1),
        ("t14_do_both", "\\c_do(2);", 2),
        ("t15_foreach_one", "\\c_foreach([1]);", 1),
        ("t16_foreach_both", "\\c_foreach([1]); \\c_foreach([]);", 2),
        ("t17_foreach_bare_one", "\\c_foreach_bare([]);", 1),
        (
            "t18_foreach_bare_both",
            "\\c_foreach_bare([1]); \\c_foreach_bare([]);",
            2,
        ),
        // 続けて入った case 2 は、一致したとも、一致しなかったとも数えない
        ("t19_switch_fallthrough", "\\c_switch(1);", 1),
        ("t20_switch_second", "\\c_switch(2);", 2),
        ("t21_switch_none", "\\c_switch(1); \\c_switch(3);", 3),
        ("t22_default_one", "\\c_default(5);", 2),
        ("t23_default_both", "\\c_default(5); \\c_default(1);", 4),
        ("t24_match_one", "\\c_match(1);", 2),
        ("t25_match_both", "\\c_match(1); \\c_match(2);", 4),
        // match(true) の腕 1 は === で比べられるので一致しない
        ("t26_match_true", "\\c_match_true(5);", 3),
        ("t27_match_bare_one", "\\c_match_bare(1);", 1),
        (
            "t28_match_bare_both",
            "\\c_match_bare(1); try { \\c_match_bare(2); } catch (\\UnhandledMatchError) {}",
            2,
        ),
        ("t29_catch_one", "\\c_catch(fn () => null);", 1),
        (
            "t30_catch_both",
            "\\c_catch(fn () => null); \\c_catch(fn () => throw new \\RuntimeException());",
            2,
        ),
        ("t31_ternary_one", "\\c_ternary(true);", 1),
        (
            "t32_ternary_both",
            "\\c_ternary(true); \\c_ternary(false);",
            2,
        ),
        ("t33_short_one", "\\c_short(true);", 1),
        ("t34_short_both", "\\c_short(true); \\c_short(0);", 2),
        ("t35_coalesce_one", "\\c_coalesce(null);", 1),
        (
            "t36_coalesce_both",
            "\\c_coalesce(null); \\c_coalesce(1);",
            2,
        ),
        ("t37_assign_one", "\\c_assign(null);", 1),
        ("t38_assign_both", "\\c_assign(null); \\c_assign(1);", 2),
        ("t39_and_one", "\\c_and(true, true);", 1),
        (
            "t40_and_both",
            "\\c_and(true, true); \\c_and(false, true);",
            2,
        ),
        ("t41_or_one", "\\c_or(true, true);", 1),
        ("t42_or_both", "\\c_or(true, true); \\c_or(false, true);", 2),
        ("t43_land_one", "\\c_land(false, true);", 1),
        (
            "t44_land_both",
            "\\c_land(true, true); \\c_land(false, true);",
            2,
        ),
        ("t45_lor_one", "\\c_lor(false, true);", 1),
        (
            "t46_lor_both",
            "\\c_lor(true, true); \\c_lor(false, true);",
            2,
        ),
        // 2つのジェネレータを判定の途中で止めて、交互に進める
        (
            "t47_generators_one",
            "$g = \\c_gen(); $h = \\c_gen(); $g->current(); $h->current(); $g->send(true); $h->send(true);",
            1,
        ),
        (
            "t48_generators_both",
            "$g = \\c_gen(); $h = \\c_gen(); $g->current(); $h->current(); $g->send(true); $h->send(false);",
            2,
        ),
        (
            "t49_loops_interleaved",
            "$g = \\c_loop(); $h = \\c_loop(); $g->current(); $h->current(); $g->next(); $h->next();",
            1,
        ),
    ];
    // テストごとに別のプロジェクトで実行する(集計の数は、その実行のテストの分だけ)
    let failures: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = cases
            .iter()
            .map(|&(name, body, expected)| {
                scope.spawn(move || {
                    let project = Project::new().file("src/constructs.php", CONSTRUCTS).tests(
                        "A",
                        &format!(
                            "require_once __DIR__ . '/../src/constructs.php';\n\
                                 #[Test] function {name}(): void {{ {body} assert_true(true); }}\n"
                        ),
                    );
                    let run = project.coverage();
                    let covered = coverage_of(&run)["branches_covered"].clone();
                    (run.code == Some(0) && covered == expected)
                        .then_some(())
                        .map_or_else(
                            || {
                                Some(format!(
                                    "{name}: {covered} (期待 {expected})\n{}{}",
                                    run.stdout, run.stderr
                                ))
                            },
                            |()| None,
                        )
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().expect("検査のスレッド"))
            .collect()
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
