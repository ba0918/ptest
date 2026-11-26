<?php

declare(strict_types=1);

// 規模の確認に使う対象コードとテストを生成する。
//
//   gen.php [--seed N] [--classes 1000] [--tests 50000] [--out build/gen]
//
// 出力: <out>/src/C0000.php ...(1クラス1ファイル、名前空間 Gen)と <out>/tests/t00.php ...(1ファイル1000件)。
// クラスは全て1つの乱数順の環に並び、各クラスの f() は次のクラスの f() を呼ぶ。テストは深さ 8〜12 で
// 呼ぶので、1件のテストは 9〜13 個のクラスを通る。期待値は、生成したコードを計装なしで実行して求める。

namespace PtestPoc;

require_once __DIR__ . '/suite.php';

[, $opts] = parse_args($argv, ['seed', 'classes', 'tests', 'out'], []);
$seed = (int) ($opts['seed'] ?? 20261126);
$nClasses = (int) ($opts['classes'] ?? 1000);
$nTests = (int) ($opts['tests'] ?? 50000);
$out = $opts['out'] ?? POC_DIR . '/build/gen';

mt_srand($seed, MT_RAND_MT19937);
$r = fn (int $a, int $b) => mt_rand($a, $b);
$pick = fn (array $xs) => $xs[mt_rand(0, count($xs) - 1)];
$name = fn (int $i) => sprintf('C%04d', $i);

@mkdir("$out/src", 0777, true);
@mkdir("$out/tests", 0777, true);
array_map('unlink', glob("$out/src/*.php") ?: []);
array_map('unlink', glob("$out/tests/*.php") ?: []);

$order = range(0, $nClasses - 1);
for ($i = $nClasses - 1; $i > 0; $i--) {
    $j = mt_rand(0, $i);
    [$order[$i], $order[$j]] = [$order[$j], $order[$i]];
}
$next = [];
foreach ($order as $k => $c) {
    $next[$c] = $order[($k + 1) % $nClasses];
}

const MOD = 1000003;

for ($i = 0; $i < $nClasses; $i++) {
    $cmp = $pick(['>', '<', '>=', '<=']);
    $cmp2 = $pick(['===', '!==']);
    $logic = $pick(['&&', '||']);
    $arith = $pick(['+', '-']);
    $m1 = $r(2, 97);
    $c1 = $r(1, 9999);
    $t1 = $r(100, 900000);
    $c2 = $r(1, 999);
    $c3 = $r(1, 999);
    $dv = $r(2, 9);
    $mod2 = $r(2, 7);
    $loop = $r(1, 4);
    $nx = $name($next[$i]);
    $cls = $name($i);
    $src = <<<PHP
<?php

declare(strict_types=1);

namespace Gen;

final class $cls
{
    public static function f(int \$x, int \$d): int
    {
        \$a = (\$x * $m1 + $c1) % 1000003;
        if (\$a $cmp $t1 $logic \$x % $mod2 $cmp2 0) {
            \$a = \$a $arith $c2;
        } elseif (\$a < $c3 || \$d === $loop) {
            \$a = \$a + $c3;
        } else {
            \$a = intdiv(\$a, $dv) + 1;
        }
        \$b = 0;
        for (\$i = 0; \$i < $loop; \$i++) {
            \$b = \$b + (\$a % ($dv + \$i)) * (\$i + 1);
        }
        \$a = \$a >= 0 ? \$a + \$b : \$b - \$a;
        if (\$d > 0) {
            \$a = $nx::f(\$a, \$d - 1);
        }
        return \$a % 1000003;
    }
}

PHP;
    file_put_contents("$out/src/$cls.php", $src);
}

// 期待値を、生成したコードを計装なしで実行して求める。
spl_autoload_register(function (string $c) use ($out): void {
    if (str_starts_with($c, 'Gen\\')) {
        require_once "$out/src/" . substr($c, 4) . '.php';
    }
});

$perFile = 1000;
$fh = null;
for ($t = 0; $t < $nTests; $t++) {
    if ($t % $perFile === 0) {
        if ($fh) {
            fclose($fh);
        }
        $fh = fopen(sprintf('%s/tests/t%02d.php', $out, intdiv($t, $perFile)), 'w');
        fwrite($fh, "<?php\n\ndeclare(strict_types=1);\n\nnamespace PtestPoc;\n\n");
    }
    $start = $name($r(0, $nClasses - 1));
    $x = $r(0, 999999);
    $d = $r(8, 12);
    $fq = "\\Gen\\$start";
    $expected = $fq::f($x, $d);
    fwrite($fh, sprintf("test('gen %05d', fn () => assert_same(%d, \\Gen\\%s::f(%d, %d)));\n", $t, $expected, $start, $x, $d));
}
fclose($fh);
printf("gen: seed=%d classes=%d tests=%d out=%s\n", $seed, $nClasses, $nTests, basename($out));
