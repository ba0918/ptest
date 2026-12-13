<?php

declare(strict_types=1);

// PBT のテストの試行の重さを測る。本体が整数を1つ取って検証を1回だけ行う `#[Runs(100)]` の PBT のテスト1件と、
// 同じ検証を1回行う普通のテスト 100 件を、別々の一時的なプロジェクトに置き、`ptest run --workers 1` の全体の
// 時間をそれぞれ 5 回測って、最小を1行で出す。変更の合意(docs/changes/pbt.md の「試行の重さの上限」)は、
// PBT のテストの最小が、普通のテストの最小以下であることを求める。
//
//   php bench/pbt_trials.php <ptest の実行ファイル> [<設定の php に書くコマンド>]
//
// ptest は release ビルドのもの(`cargo build --release` の target/release/ptest)を渡す。測るときは、他の重い
// 処理と並べずに実行する。ワーカーの php に読み込む拡張で、テスト1件の時間が大きく変わるので、拡張を読み込んだ
// 既定の状態(設定の php を省く)と、拡張を読み込まない状態(`php -n "$@"` を実行する包みのスクリプトを2つ目の
// 引数に渡す)の両方で測る。

if ($argc < 2) {
    fwrite(STDERR, "使い方: php bench/pbt_trials.php <ptest の実行ファイル> [<設定の php に書くコマンド>]\n");
    exit(2);
}
$ptest = $argv[1];
$php = $argv[2] ?? null;

$header = "<?php\nnamespace Bench;\nuse Ptest\\{Draw, Runs, Test};\nuse function Ptest\\assert_true;\n";
$bodies = [
    'pbt' => "#[Test, Runs(100)] function prop(Draw \$d): void { assert_true(\$d->int(0, 1000) >= 0); }\n",
    'plain' => implode('', array_map(
        static fn (int $i): string => "#[Test] function t{$i}(): void { assert_true({$i} >= 0); }\n",
        range(0, 99),
    )),
];

$work = sys_get_temp_dir() . '/ptest-bench-' . getmypid();
$best = [];
foreach ($bodies as $kind => $body) {
    $root = "{$work}/{$kind}";
    mkdir("{$root}/tests", 0777, true);
    file_put_contents("{$root}/ptest.toml", $php === null ? '' : 'php = "' . addcslashes($php, '"\\') . "\"\n");
    file_put_contents("{$root}/tests/BenchTest.php", $header . $body);
    $times = [];
    for ($i = 0; $i < 5; $i++) {
        $start = hrtime(true);
        $process = proc_open([$ptest, 'run', '--workers', '1'], [1 => ['file', '/dev/null', 'w'], 2 => ['file', '/dev/null', 'w']], $pipes, $root);
        $code = proc_close($process);
        $times[] = (hrtime(true) - $start) / 1e6;
        if ($code !== 0) {
            fwrite(STDERR, "{$kind} の実行が終了コード {$code} で終わりました\n");
            exit(1);
        }
    }
    $best[$kind] = min($times);
}
exec('rm -rf ' . escapeshellarg($work));

printf(
    "pbt %.1f ms, plain %.1f ms (5 回の最小。php: %s)%s\n",
    $best['pbt'],
    $best['plain'],
    $php ?? '既定',
    $best['pbt'] <= $best['plain'] ? '' : '  PBT のテストの方が遅い',
);
