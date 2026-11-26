<?php

declare(strict_types=1);

// 登録されたテストを順に実行し、テストごとの成否を出力する。
//
//   run-tests.php <brick|gen> [--src DIR] [--json] [--quiet]
//
// --json を付けると、最後に1行の JSON(テスト名 => 成否)を出力する。
// 終了コードは、全件成功なら 0、そうでなければ 1。

namespace PtestPoc;

require_once __DIR__ . '/suite.php';

[$suiteName, $opts] = parse_args($argv, ['src'], ['json', 'quiet']);
$suite = load_suite($suiteName ?? 'brick', $opts['src'] ?? null);

$results = [];
$failed = 0;
foreach ($suite->tests as $name => $fn) {
    [$ok, $msg] = run_test($fn);
    $results[$name] = $ok;
    if (!$ok) {
        $failed++;
    }
    if (!isset($opts['quiet']) || !$ok) {
        echo ($ok ? 'ok   ' : 'FAIL ') . $name . ($ok ? '' : "  -- $msg") . "\n";
    }
}

printf("%s: %d tests, %d passed, %d failed (src=%s, files=%d)\n",
    $suiteName, count($results), count($results) - $failed, $failed, basename(dirname($suite->srcDir)) . '/' . basename($suite->srcDir), count($suite->files));
if (isset($opts['json'])) {
    echo json_encode($results), "\n";
}
exit($failed === 0 ? 0 : 1);
