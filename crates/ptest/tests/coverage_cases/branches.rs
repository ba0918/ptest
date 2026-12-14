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
                 $n = match ($r) {\n\
                     9 => 'nine',\n\
                 };\n\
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
