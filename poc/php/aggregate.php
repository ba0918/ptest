<?php

declare(strict_types=1);

// poc/results/ の測定結果と測定環境を1つの JSON にまとめる。
//
//   aggregate.php [--out ../docs/notes/poc/measurements.json]
//
// 文字列の中の、リポジトリの絶対パスは "poc" からの相対の形に、ホームディレクトリは "~" に、
// Nix ストアのパスはハッシュを省いた "<nix>/名前" に置き換える。これは記録のためで、再現には bin/php-cmd を使う。

namespace PtestPoc;

require_once __DIR__ . '/suite.php';

[, $opts] = parse_args($argv, ['out'], []);
$out = $opts['out'] ?? POC_DIR . '/../docs/notes/poc/measurements.json';
$res = POC_DIR . '/results';
$poc = realpath(POC_DIR);
$home = getenv('HOME') ?: '/nonexistent-home';

$read = fn (string $f) => json_decode(file_get_contents("$res/$f"), true, flags: JSON_THROW_ON_ERROR);

$clean = function (mixed $v) use (&$clean, $poc, $home): mixed {
    if (is_array($v)) {
        $o = [];
        foreach ($v as $k => $x) {
            $o[is_string($k) ? $clean($k) : $k] = $clean($x);
        }
        return $o;
    }
    if (!is_string($v)) {
        return $v;
    }
    $v = str_replace($poc . '/', 'poc/', $v);
    $v = str_replace($poc, 'poc', $v);
    $v = str_replace($home, '~', $v);
    return preg_replace('#/nix/store/[a-z0-9]{32}-#', '<nix>/', $v);
};

// 拡張のバージョンは、その拡張を読み込む条件の php で調べる。
$probe = fn (string $cond) => json_decode(shell_exec(trim(shell_exec(escapeshellarg(POC_DIR . '/bin/php-cmd') . " $cond")) . ' -r '
    . escapeshellarg('$e = []; foreach (get_loaded_extensions() as $x) $e[$x] = phpversion($x); echo json_encode(["php" => PHP_VERSION, "extensions" => $e, "opcache_jit" => ini_get("opcache.jit")]);')), true);
$extVersions = $probe('db');
foreach (['pcov', 'xdebug'] as $c) {
    $extVersions['extensions'] += $probe($c)['extensions'];
}

$installed = json_decode(file_get_contents(POC_DIR . '/vendor/composer/installed.json'), true);
$brick = array_values(array_filter($installed['packages'], fn ($p) => $p['name'] === 'brick/math'))[0];
preg_match('/name = "php-rs-parser"\nversion = "([^"]+)"/', file_get_contents(POC_DIR . '/rust/Cargo.lock'), $pm);
preg_match('/^model name\s*:\s*(.+)$/m', file_get_contents('/proc/cpuinfo'), $cpu);
preg_match('/^PRETTY_NAME="?([^"\n]+)"?/m', @file_get_contents('/etc/os-release') ?: '', $os);
preg_match('/^MemTotal:\s+(\d+)/m', file_get_contents('/proc/meminfo'), $mem);

$environment = [
    'php' => $extVersions['php'],
    'php_extensions' => $extVersions['extensions'],
    'opcache_jit' => $extVersions['opcache_jit'],
    'gmp_bcmath_loaded' => false,
    'brick_math' => $brick['version'],
    'php_rs_parser' => $pm[1] ?? null,
    'rustc' => trim(shell_exec('rustc --version')),
    'cpu' => $cpu[1] ?? null,
    'cpu_cores' => (int) trim(shell_exec('nproc')),
    'memory_kb' => (int) ($mem[1] ?? 0),
    'os' => $os[1] ?? null,
    'kernel' => php_uname('r'),
    'php_command_lines' => array_combine(
        ['plain', 'pcov', 'xdebug', 'fork', 'db'],
        array_map(fn ($c) => trim(shell_exec(escapeshellarg(POC_DIR . '/bin/php-cmd') . " $c")), ['plain', 'pcov', 'xdebug', 'fork', 'db']),
    ),
];

$data = [
    'environment' => $environment,
    'test_suites' => [
        'brick' => $read('brick-covmap.json'),
        'gen' => $read('gen-covstats.json'),
    ],
    'hypothesis1' => $read('h1.json'),
    'hypothesis2' => $read('h2.json'),
    'hypothesis3' => $read('h3.json'),
    'hypothesis4' => $read('h4.json'),
    'db_fork' => $read('db-fork.json') + ['image' => trim((string) @file_get_contents("$res/db-fork-image.txt"))],
];
// テストごとの通過行の一覧は大きく、判定の根拠には件数で足りるので除く。
unset($data['test_suites']['brick']['tests']);

@mkdir(dirname($out), 0777, true);
file_put_contents($out, json_encode($clean($data), JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES) . "\n");
printf("aggregate: %s (%d bytes)\n", basename($out), filesize($out));
