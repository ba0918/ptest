<?php

declare(strict_types=1);

// 通過記録の計装をしたコードでテストを1件ずつ実行し、テストごとに通る行の対応を作る。
//
//   coverage-map.php <brick|gen> --src DIR --meta META.json --out MAP.json [--mutants META.json] [--stats-only]
//
// --stats-only では、テストごとの行の一覧を書かず、テスト1件が通るファイル数の平均・最小・最大だけを書く。
//
// 行は計装前の元のソースの行番号で、"相対パス:行" の形で記録する。
// --mutants に mutant の一覧を含む meta を渡すと、テストが通る行にある mutant の件数も数える。

namespace PtestPoc;

require_once __DIR__ . '/suite.php';

[$suiteName, $opts] = parse_args($argv, ['src', 'meta', 'out', 'mutants'], ['stats-only']);
$suite = load_suite($suiteName, $opts['src']);
$meta = json_decode(file_get_contents($opts['meta']), true, flags: JSON_THROW_ON_ERROR);
$probeLine = [];
foreach ($meta['probes'] as $p) {
    $probeLine[$p['id']] = $p['file'] . ':' . $p['line'];
}

\PtestRt::take();
$map = [];
$failed = [];
$covered = [];
$filesPerTest = [];
foreach ($suite->tests as $name => $fn) {
    [$ok, $msg] = run_test($fn);
    if (!$ok) {
        $failed[$name] = $msg;
    }
    $lines = array_map(fn ($id) => $probeLine[$id], array_keys(\PtestRt::take()));
    $files = [];
    foreach ($lines as $l) {
        $covered[$l] = true;
        $files[strstr($l, ':', true)] = true;
    }
    $filesPerTest[] = count($files);
    if (!isset($opts['stats-only'])) {
        sort($lines);
        $map[$name] = $lines;
    }
}
$stats = [
    'files_per_test_avg' => round(array_sum($filesPerTest) / max(1, count($filesPerTest)), 2),
    'files_per_test_min' => min($filesPerTest),
    'files_per_test_max' => max($filesPerTest),
];
$out = ['suite' => $suiteName, 'covered_lines' => count($covered), 'failed' => $failed] + $stats;
if (!isset($opts['stats-only'])) {
    $out['tests'] = $map;
}

if (isset($opts['mutants'])) {
    $mm = json_decode(file_get_contents($opts['mutants']), true, flags: JSON_THROW_ON_ERROR);
    $onCovered = array_values(array_filter($mm['mutants'], fn ($m) => isset($covered[$m['file'] . ':' . $m['line']])));
    $out['mutants_total'] = count($mm['mutants']);
    $out['mutants_on_covered_lines'] = count($onCovered);
}

file_put_contents($opts['out'], json_encode($out, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES));
printf("tests=%d failed=%d covered_lines=%d files_per_test avg=%s min=%d max=%d%s\n", count($filesPerTest), count($failed), count($covered),
    $stats['files_per_test_avg'], $stats['files_per_test_min'], $stats['files_per_test_max'],
    isset($out['mutants_total']) ? sprintf(' mutants_total=%d mutants_on_covered_lines=%d', $out['mutants_total'], $out['mutants_on_covered_lines']) : '');
