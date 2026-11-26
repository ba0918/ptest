<?php

declare(strict_types=1);

// 仮説1の測定の1回分。テスト一式を繰り返し実行し、繰り返しの区間の経過時間を出力する。
//
//   h1-bench.php <brick|gen> <条件> <繰り返し回数> [--sample]
//
// 条件と、使うソース・カバレッジの取り方:
//   none    計装なし                          取らない
//   pcov    計装なし + PCOV                   テスト1件ごとに \pcov\collect(通ったファイル)して \pcov\clear
//   xdebug  計装なし + Xdebug                 テスト1件ごとに xdebug_get_code_coverage して停止(破棄)
//
// PCOV の対象は php-cmd の pcov.directory、Xdebug の対象は php-cmd が読み込ませる php/xdebug-filter.php で、
// どちらも計装の対象と同じディレクトリに絞る。
//   cover   通過記録だけの計装                テスト1件ごとに PtestRt::take()
//   mutate  mutant の切り替えだけ(全て無効) 取らない
//   both    両方(mutant は全て無効)         テスト1件ごとに PtestRt::take()
//
// 対象のファイルとテストは、時間を測り始める前に全て読み込む。
// 出力は1行の JSON。--sample を付けると、最初のテスト1件のカバレッジの要約を含める。

namespace PtestPoc;

require_once __DIR__ . '/suite.php';

[$suiteName, $opts, $pos] = parse_args($argv, [], ['sample']);
$cond = $pos[1] ?? throw new \InvalidArgumentException('条件');
$reps = (int) ($pos[2] ?? throw new \InvalidArgumentException('繰り返し回数'));

$src = match ($cond) {
    'none', 'pcov', 'xdebug' => default_src($suiteName),
    'cover', 'mutate', 'both' => POC_DIR . "/build/$suiteName-$cond/src",
};
$suite = load_suite($suiteName, $src);
$tests = $suite->tests;
$files = $suite->files;
\PtestRt::$m = 0;

$collect = match ($cond) {
    'none', 'mutate' => null,
    // 通ったファイル(\pcov\waiting())のうち対象のファイルだけを取り出してクリアする。
    'pcov' => static function (\Closure $fn) use ($files): array {
        \pcov\start();
        run_test($fn);
        \pcov\stop();
        $c = \pcov\collect(\pcov\inclusive, array_values(array_intersect(\pcov\waiting(), $files)));
        \pcov\clear();
        return $c;
    },
    // XDEBUG_CC_UNUSED で、PCOV と同じく実行されなかった実行可能な行も含める。
    'xdebug' => static function (\Closure $fn): array {
        xdebug_start_code_coverage(XDEBUG_CC_UNUSED);
        run_test($fn);
        $c = xdebug_get_code_coverage();
        xdebug_stop_code_coverage(true);
        return $c;
    },
    'cover', 'both' => static function (\Closure $fn): array {
        run_test($fn);
        return \PtestRt::take();
    },
};

$sample = null;
if (isset($opts['sample'])) {
    $first = array_key_first($tests);
    $c = $collect ? $collect($tests[$first]) : [];
    $keys = array_keys($c);
    $outside = in_array($cond, ['pcov', 'xdebug'], true)
        ? array_values(array_filter($keys, fn ($f) => !str_starts_with($f, $suite->srcDir . '/')))
        : [];
    $sample = [
        'test' => $first,
        'entries' => count($c),
        'files' => in_array($cond, ['pcov', 'xdebug'], true) ? count($keys) : null,
        'executed_lines' => in_array($cond, ['pcov', 'xdebug'], true)
            ? array_sum(array_map(fn ($lines) => count(array_filter($lines, fn ($v) => $v > 0)), $c))
            : count($c),
        'files_outside_target' => count($outside),
    ];
}

$failed = 0;
$t0 = hrtime(true);
if ($collect === null) {
    for ($r = 0; $r < $reps; $r++) {
        foreach ($tests as $fn) {
            [$ok] = run_test($fn);
            $failed += $ok ? 0 : 1;
        }
    }
} else {
    for ($r = 0; $r < $reps; $r++) {
        foreach ($tests as $fn) {
            $collect($fn);
        }
    }
}
$elapsed = (hrtime(true) - $t0) / 1e9;

echo json_encode([
    'suite' => $suiteName,
    'condition' => $cond,
    'reps' => $reps,
    'tests' => count($tests),
    'seconds' => $elapsed,
    'failed' => $failed,
    'sample' => $sample,
]), "\n";
