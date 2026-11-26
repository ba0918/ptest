<?php

declare(strict_types=1);

// 仮説4の判定。bin/instrument-all で計装したあとに実行する。
//
//   h4-judge.php [--out results/h4.json]
//
// 1. brick/math の src/ 以下の全ファイルと PHP 8.5 の構文サンプルが、エラーなしでパースできるか(計装の meta から読む)
// 2. 計装後の全ファイル(3種類の計装それぞれ)が php -l を通るか
// 3. 計装後の brick/math で mutant を全て無効にしたテスト結果が、計装前と一致するか

namespace PtestPoc;

require_once __DIR__ . '/suite.php';

[, $opts] = parse_args($argv, ['out'], []);
$out = $opts['out'] ?? POC_DIR . '/results/h4.json';
$modes = ['cover', 'mutate', 'both'];
$plain = trim(shell_exec(escapeshellarg(POC_DIR . '/bin/php-cmd') . ' plain'));

$rel = fn (string $p) => substr($p, strlen(realpath(POC_DIR)) + 1);

// 1. パース
$parse = [];
foreach (['brick', 'samples'] as $t) {
    $meta = json_decode(file_get_contents(POC_DIR . "/build/$t-both/meta.json"), true, flags: JSON_THROW_ON_ERROR);
    foreach ($meta['files'] as $f) {
        $parse[] = ['target' => $t, 'file' => $f['file'], 'parse_ok' => $f['parse_ok'], 'errors' => $f['parse_errors']];
    }
}
$parseOk = array_reduce($parse, fn ($c, $f) => $c && $f['parse_ok'], true);

// 2. php -l(計装前のファイルも参考として記録する)
$lint = [];
$lintOk = true;
foreach (['brick' => POC_DIR . '/vendor/brick/math/src', 'samples' => POC_DIR . '/samples/php85'] as $t => $origDir) {
    foreach (['original' => $origDir] + array_combine($modes, array_map(fn ($m) => POC_DIR . "/build/$t-$m/src", $modes)) as $kind => $dir) {
        foreach (php_files($dir) as $file) {
            exec("$plain -l " . escapeshellarg($file) . ' 2>&1', $o, $code);
            $msg = trim(implode("\n", $o));
            $o = [];
            $lint[] = ['target' => $t, 'kind' => $kind, 'file' => substr($file, strlen(realpath($dir)) + 1), 'ok' => $code === 0,
                'message' => $code === 0 ? '' : str_replace(realpath(POC_DIR) . '/', '', $msg)];
            if ($kind !== 'original' && $code !== 0) {
                $lintOk = false;
            }
        }
    }
}

// 3. テスト結果の比較
$run = function (string $src) use ($plain): array {
    $line = exec("$plain " . escapeshellarg(POC_DIR . '/php/run-tests.php') . ' brick --quiet --json --src ' . escapeshellarg($src), $o, $code);
    return json_decode($line, true, flags: JSON_THROW_ON_ERROR);
};
$before = $run(POC_DIR . '/vendor/brick/math/src');
$tests = ['before' => $before];
$testsOk = true;
foreach ($modes as $m) {
    $after = $run(POC_DIR . "/build/brick-$m/src");
    $tests[$m] = ['same_as_before' => $after === $before, 'passed' => count(array_filter($after)), 'total' => count($after), 'results' => $after];
    $testsOk = $testsOk && $after === $before;
}

$result = [
    'hypothesis' => 4,
    'parser' => 'php-rs-parser 0.29.1 (PhpVersion::Php85)',
    'criteria' => [
        'parse_all_files' => $parseOk,
        'lint_all_instrumented_files' => $lintOk,
        'tests_same_after_instrumentation' => $testsOk,
    ],
    'pass' => $parseOk && $lintOk && $testsOk,
    'counts' => [
        'parsed_files' => count($parse),
        'parse_failed' => count(array_filter($parse, fn ($f) => !$f['parse_ok'])),
        'linted_instrumented_files' => count(array_filter($lint, fn ($l) => $l['kind'] !== 'original')),
        'lint_failed_instrumented' => count(array_filter($lint, fn ($l) => $l['kind'] !== 'original' && !$l['ok'])),
        'brick_tests' => count($before),
        'brick_tests_passed_before' => count(array_filter($before)),
    ],
    'parse' => $parse,
    'lint' => $lint,
    'tests' => $tests,
    'command' => 'bin/instrument-all brick samples && bin/php-run plain -- php/h4-judge.php',
];
@mkdir(dirname($out), 0777, true);
file_put_contents($out, json_encode($result, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES));
printf("h4: parse=%s lint=%s tests=%s => %s (files=%d, instrumented linted=%d, tests=%d)\n",
    var_export($parseOk, true), var_export($lintOk, true), var_export($testsOk, true), $result['pass'] ? 'PASS' : 'FAIL',
    count($parse), $result['counts']['linted_instrumented_files'], count($before));
