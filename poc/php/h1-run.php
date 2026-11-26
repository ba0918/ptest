<?php

declare(strict_types=1);

// 仮説1の測定を回し、results/h1.json に書く。bin/instrument-all のあとに実行する。
//
//   h1-run.php [--reps N] [--runs 5] [--target-seconds 11]
//
// 繰り返し回数は、--reps が無ければ、計装なしの短い試行から target-seconds 秒になる回数を求める。
// brick/math は6条件 × runs 回を、回ごとに6条件を順に回す形で測る。生成コードは6条件 × 1回(繰り返しなし)。
// 条件ごとに php プロセスを1つ起動し、時間は php の中で繰り返しの区間だけを hrtime() で測る。

namespace PtestPoc;

require_once __DIR__ . '/suite.php';

[, $opts] = parse_args($argv, ['reps', 'runs', 'target-seconds'], []);
$runs = (int) ($opts['runs'] ?? 5);
$target = (float) ($opts['target-seconds'] ?? 11);
$conds = ['none', 'pcov', 'xdebug', 'cover', 'mutate', 'both'];
$phpCond = fn (string $c) => match ($c) { 'pcov' => 'pcov', 'xdebug' => 'xdebug', default => 'plain' };

$cmdFor = function (string $suite, string $cond, int $reps) use ($phpCond): string {
    $dir = $suite === 'brick' ? default_src('brick') : default_src('gen');
    $php = trim(shell_exec(escapeshellarg(POC_DIR . '/bin/php-cmd') . ' ' . $phpCond($cond) . ' ' . escapeshellarg(realpath($dir))));
    return $php . ' ' . escapeshellarg(realpath(POC_DIR . '/php/h1-bench.php')) . " $suite $cond $reps";
};
$run = function (string $cmd): array {
    $line = exec($cmd, $o, $code);
    if ($code !== 0) {
        throw new \RuntimeException("失敗: $cmd");
    }
    return json_decode($line, true, flags: JSON_THROW_ON_ERROR);
};

// 繰り返し回数を決める。
$calibration = null;
if (isset($opts['reps'])) {
    $reps = (int) $opts['reps'];
} else {
    $probeReps = 20;
    $r = $run($cmdFor('brick', 'none', $probeReps));
    $reps = (int) ceil($probeReps * $target / $r['seconds']);
    $calibration = ['probe_reps' => $probeReps, 'probe_seconds' => $r['seconds'], 'target_seconds' => $target];
}
fprintf(STDERR, "h1: reps=%d\n", $reps);

// 取り出したカバレッジの確認(1件分)。
$samples = [];
foreach (['brick', 'gen'] as $suite) {
    foreach (['pcov', 'xdebug', 'cover', 'both'] as $c) {
        $samples[$suite][$c] = $run($cmdFor($suite, $c, 0) . ' --sample')['sample'];
    }
}

$brick = array_fill_keys($conds, []);
$commands = [];
for ($i = 0; $i < $runs; $i++) {
    foreach ($conds as $c) {
        $cmd = $cmdFor('brick', $c, $reps);
        $commands['brick'][$c] = $cmd;
        $r = $run($cmd);
        $brick[$c][] = $r['seconds'];
        fprintf(STDERR, "brick run %d %-6s %.3f s (failed=%d)\n", $i + 1, $c, $r['seconds'], $r['failed']);
    }
}
$gen = [];
foreach ($conds as $c) {
    $cmd = $cmdFor('gen', $c, 1);
    $commands['gen'][$c] = $cmd;
    $r = $run($cmd);
    $gen[$c] = $r['seconds'];
    fprintf(STDERR, "gen %-6s %.3f s (tests=%d failed=%d)\n", $c, $r['seconds'], $r['tests'], $r['failed']);
}

$median = function (array $xs): float {
    sort($xs);
    $n = count($xs);
    return $n % 2 ? $xs[intdiv($n, 2)] : ($xs[$n / 2 - 1] + $xs[$n / 2]) / 2;
};
$stats = [];
foreach ($conds as $c) {
    $stats[$c] = ['median' => $median($brick[$c]), 'min' => min($brick[$c]), 'max' => max($brick[$c])];
}
foreach ($conds as $c) {
    $stats[$c]['ratio_to_none'] = $stats[$c]['median'] / $stats['none']['median'];
}
$overlap = $stats['cover']['min'] <= $stats['pcov']['max'] && $stats['pcov']['min'] <= $stats['cover']['max'];
$pass = $stats['cover']['median'] <= $stats['pcov']['median'];
$genRatio = array_map(fn ($s) => $s / $gen['none'], $gen);

$result = [
    'hypothesis' => 1,
    'reps' => $reps,
    'calibration' => $calibration,
    'none_runs_all_at_least_10s' => min($brick['none']) >= 10.0,
    'brick' => ['runs' => $brick, 'stats' => $stats, 'tests' => count(load_suite('brick')->tests)],
    'gen' => ['seconds' => $gen, 'ratio_to_none' => $genRatio, 'tests' => 50000],
    'pass' => $pass,
    'cover_vs_pcov_ranges_overlap' => $overlap,
    'coverage_samples' => $samples,
    'commands' => $commands,
];
@mkdir(POC_DIR . '/results', 0777, true);
file_put_contents(POC_DIR . '/results/h1.json', json_encode($result, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES));
printf("h1: %s (cover median %.3f s, pcov median %.3f s, overlap=%s)\n", $pass ? 'PASS' : 'FAIL',
    $stats['cover']['median'], $stats['pcov']['median'], var_export($overlap, true));
foreach ($conds as $c) {
    printf("  %-6s median %.3f min %.3f max %.3f x%.2f | gen %.3f s x%.2f\n", $c, $stats[$c]['median'], $stats[$c]['min'], $stats[$c]['max'], $stats[$c]['ratio_to_none'], $gen[$c], $genRatio[$c]);
}
