<?php

declare(strict_types=1);

// 通過記録の計装をしたコードでテストを1件ずつ実行し、テストごとに通る行の対応を作る。
//
//   coverage-map.php <brick|gen> --src DIR --meta META.json --out MAP.json [--mutants META.json]
//
// 行は計装前の元のソースの行番号で、"相対パス:行" の形で記録する。
// --mutants に mutant の一覧を含む meta を渡すと、テストが通る行にある mutant の件数も数える。

namespace PtestPoc;

require_once __DIR__ . '/suite.php';

[$suiteName, $opts] = parse_args($argv, ['src', 'meta', 'out', 'mutants'], []);
$suite = load_suite($suiteName, $opts['src']);
$meta = json_decode(file_get_contents($opts['meta']), true, flags: JSON_THROW_ON_ERROR);
$probeLine = [];
foreach ($meta['probes'] as $p) {
    $probeLine[$p['id']] = $p['file'] . ':' . $p['line'];
}

\PtestRt::take();
$map = [];
$failed = [];
foreach ($suite->tests as $name => $fn) {
    [$ok, $msg] = run_test($fn);
    if (!$ok) {
        $failed[$name] = $msg;
    }
    $lines = array_map(fn ($id) => $probeLine[$id], array_keys(\PtestRt::take()));
    sort($lines);
    $map[$name] = $lines;
}

$covered = [];
foreach ($map as $lines) {
    foreach ($lines as $l) {
        $covered[$l] = true;
    }
}
$out = ['suite' => $suiteName, 'tests' => $map, 'covered_lines' => count($covered), 'failed' => $failed];

if (isset($opts['mutants'])) {
    $mm = json_decode(file_get_contents($opts['mutants']), true, flags: JSON_THROW_ON_ERROR);
    $onCovered = array_values(array_filter($mm['mutants'], fn ($m) => isset($covered[$m['file'] . ':' . $m['line']])));
    $out['mutants_total'] = count($mm['mutants']);
    $out['mutants_on_covered_lines'] = count($onCovered);
}

file_put_contents($opts['out'], json_encode($out, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES));
printf("tests=%d failed=%d covered_lines=%d%s\n", count($map), count($failed), count($covered),
    isset($out['mutants_total']) ? sprintf(' mutants_total=%d mutants_on_covered_lines=%d', $out['mutants_total'], $out['mutants_on_covered_lines']) : '');
