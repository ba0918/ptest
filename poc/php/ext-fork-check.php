<?php

declare(strict_types=1);

// fork の手段を2つ比べる。親は brick/math の src/ の全クラスを読み込んだ状態から fork する。
//
//   A  pcntl_fork() + posix_kill(自分, SIGKILL) + pcntl_waitpid()       (pcntl と posix の拡張)
//   B  ptest_fork() + ptest_exit_now(0) + ptest_wait()                   (ptest の拡張に足した関数。poc/build/ext-fork)
//
//   C  pcntl_fork() + ptest_exit_now(0) + pcntl_waitpid()               (補助。時間だけ。A との差は子の終わり方だけ)
//   D  B と同じ関数を、A と同じ php(pcntl と posix も読み込む)で実行する  (補助。時間だけ。B との差は読み込む拡張だけ)
//   E  B の ptest_fork() を ptest_fork_child_init() に替えたもの。子で php_child_init() を呼ぶ   (補助。時間だけ。B の php)
//
// B の php には pcntl と posix を読み込まない。A、C、D の php にも同じ ptest.so を読み込む(条件を揃えるため)。
//
//   php ext-fork-check.php --drive [--ext <ptest.so>] [--runs 5] [--cycles 200] --out <json>
//       各ケースを別の php -n で実行し、結果を1つの JSON にまとめる
//   php -n ... ext-fork-check.php --case <case> --means <A|B|C|D|E> --cycles <N> --dir <marker dir>
//       1つのケースを実行し、最後に "RESULT " に続けて JSON を1行出力する
//
// ケース:
//   cycles  N 回の fork、子の計算、子から socket で1行、子の終了、親の回収。1回ごとの時間と、親の状態、
//           子で shutdown 関数とデストラクタが実行されなかったかを記録する
//   exit    対照。子を exit(0) で終える(PHP の終了処理を通る)
//   uncaught 子で捕まえない例外(Fatal error: Uncaught ...)
//   oom     子で memory_limit を超える(E_ERROR の Fatal error)
//   loop    子が無限ループし、親が 100 ミリ秒後に SIGKILL(9)を送る
//
// 親は fork の前に、ob_start() で "BUFFERED-<means>" をバッファに溜めておき、最後に出力する。
// 標準出力にこの文字列が何回出たかを数えれば、子が親のバッファを出力したかが分かる。

namespace PtestPoc\ExtFork;

const POC_DIR = __DIR__ . '/..';
const SIGKILL_NUMBER = 9;

function opts(array $argv): array
{
    $o = [];
    for ($i = 1; $i < count($argv); $i++) {
        $a = $argv[$i];
        if (!str_starts_with($a, '--')) {
            continue;
        }
        $k = substr($a, 2);
        if (in_array($k, ['drive'], true)) {
            $o[$k] = true;
        } else {
            $o[$k] = $argv[++$i];
        }
    }
    return $o;
}

$o = opts($argv);

if (isset($o['drive'])) {
    drive($o);
    exit(0);
}

// ---------------------------------------------------------------- 1つのケース

$means = $o['means'];
$case = $o['case'];
$cycles = (int) ($o['cycles'] ?? '1');
$dir = $o['dir'];

// 手段ごとの4つの操作。
if ($means === 'A' || $means === 'C') {
    $fork = static fn (): int => \pcntl_fork();
    $endChild = $means === 'A'
        ? static function (): never {
            \posix_kill(\getmypid(), \SIGKILL);
            exit(99); // 届かない
        }
        : static function (): never {
            \ptest_exit_now(0);
        };
    $kill = static fn (int $pid, int $sig): bool => \posix_kill($pid, $sig);
    $wait = static function (int $pid): array {
        $st = 0;
        $got = \pcntl_waitpid($pid, $st);
        return [
            'pid' => $got,
            'raw' => $st,
            'exited' => \pcntl_wifexited($st),
            'code' => \pcntl_wifexited($st) ? \pcntl_wexitstatus($st) : null,
            'signaled' => \pcntl_wifsignaled($st),
            'signal' => \pcntl_wifsignaled($st) ? \pcntl_wtermsig($st) : null,
        ];
    };
} else {
    $fork = $means === 'E' ? static fn (): int => \ptest_fork_child_init() : static fn (): int => \ptest_fork();
    $endChild = static function (): never {
        \ptest_exit_now(0);
    };
    $kill = static fn (int $pid, int $sig): bool => \ptest_kill($pid, $sig);
    $wait = static function (int $pid): array {
        $r = \ptest_wait($pid);
        if (!\is_array($r)) {
            throw new \RuntimeException('ptest_wait failed: errno ' . \ptest_errno());
        }
        return $r;
    };
}

// 親の読み込み: brick/math の src/ の全ファイル。
$src = realpath(POC_DIR . '/vendor/brick/math/src');
spl_autoload_register(static function (string $class) use ($src): void {
    if (str_starts_with($class, 'Brick\\Math\\')) {
        $f = $src . '/' . str_replace('\\', '/', substr($class, strlen('Brick\\Math\\'))) . '.php';
        if (is_file($f)) {
            require_once $f;
        }
    }
});
$it = new \RecursiveIteratorIterator(new \RecursiveDirectoryIterator($src, \FilesystemIterator::SKIP_DOTS));
foreach ($it as $file) {
    if ($file->getExtension() === 'php') {
        $class = 'Brick\\Math\\' . str_replace('/', '\\', substr($file->getPathname(), strlen($src) + 1, -4));
        class_exists($class) || interface_exists($class) || enum_exists($class);
    }
}
$loadedFiles = count(get_included_files());

// 終了処理で実行されたら、そのプロセスの pid の名前でファイルを書く。
$parentPid = getmypid();
final class Marker
{
    public function __construct(private string $dir) {}
    public function __destruct()
    {
        file_put_contents($this->dir . '/' . getmypid() . '.destruct', '1');
    }
}
$marker = new Marker($dir);
register_shutdown_function(static function () use ($dir): void {
    file_put_contents($dir . '/' . getmypid() . '.shutdown', '1');
});

// 親の状態。
$counter = 0;
$results = [];
$fh = fopen($dir . '/parent.log', 'w+');

ob_start();
echo "BUFFERED-$means\n";

$childMarkers = static function () use ($dir, $parentPid): array {
    $found = [];
    foreach (scandir($dir) as $f) {
        if (preg_match('/^(\d+)\.(shutdown|destruct)$/', $f, $m) && (int) $m[1] !== $parentPid) {
            $found[] = $f;
        }
    }
    sort($found);
    return $found;
};

$out = ['case' => $case, 'means' => $means, 'pid' => $parentPid, 'loaded_files' => $loadedFiles,
    'extensions' => ['pcntl' => extension_loaded('pcntl'), 'posix' => extension_loaded('posix'), 'ptest' => extension_loaded('ptest')]];

if ($case === 'cycles') {
    $ns = [];
    $bad = 0;
    $statuses = [];
    $t0 = hrtime(true);
    for ($i = 0; $i < $cycles; $i++) {
        $c0 = hrtime(true);
        [$pr, $cw] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
        $pid = $fork();
        if ($pid === 0) {
            fclose($pr);
            $v = \Brick\Math\BigInteger::of('123456789012345678901234567890')->multipliedBy($i + 1)->toString();
            fwrite($cw, "$i $v\n");
            fclose($cw);
            $endChild();
        }
        if ($pid < 0) {
            throw new \RuntimeException('fork failed');
        }
        fclose($cw);
        $line = fgets($pr);
        fclose($pr);
        $st = $wait($pid);
        $ns[] = hrtime(true) - $c0;
        $expect = $i . ' ' . \Brick\Math\BigInteger::of('123456789012345678901234567890')->multipliedBy($i + 1)->toString() . "\n";
        if ($line !== $expect) {
            $bad++;
        }
        $key = $st['exited'] ? 'exit:' . $st['code'] : ($st['signaled'] ? 'signal:' . $st['signal'] : 'other:' . $st['raw']);
        $statuses[$key] = ($statuses[$key] ?? 0) + 1;
        $counter++;
        $results[] = $i * 2;
        fwrite($fh, "line $i\n");
    }
    $total = hrtime(true) - $t0;
    sort($ns);
    $n = count($ns);
    $median = $n % 2 ? $ns[intdiv($n, 2)] : ($ns[$n / 2 - 1] + $ns[$n / 2]) / 2;
    rewind($fh);
    $lines = 0;
    while (fgets($fh) !== false) {
        $lines++;
    }
    fwrite($fh, "after\n");
    $out += [
        'cycles' => $cycles,
        'total_ns' => $total,
        'per_cycle_mean_ns' => $total / $cycles,
        'per_cycle_median_ns' => $median,
        'per_cycle_min_ns' => $ns[0],
        'per_cycle_max_ns' => $ns[$n - 1],
        'wrong_lines' => $bad,
        'child_statuses' => $statuses,
        'counter' => $counter,
        'results_count' => count($results),
        'results_sum_ok' => array_sum($results) === $cycles * ($cycles - 1),
        'file_lines_read_back' => $lines,
        'file_still_writable' => ftell($fh) > 0,
    ];
} else {
    $pid = $fork();
    if ($pid === 0) {
        if ($case === 'exit') {
            exit(0);
        } elseif ($case === 'uncaught') {
            throw new \LogicException('child failed');
        } elseif ($case === 'oom') {
            ini_set('memory_limit', '16M');
            $a = [];
            while (true) {
                $a[] = str_repeat('x', 1 << 20);
            }
        } elseif ($case === 'loop') {
            while (true) {
            }
        }
        $endChild();
    }
    if ($case === 'loop') {
        usleep(100_000);
        $out['kill_returned'] = $kill($pid, SIGKILL_NUMBER);
    }
    $out['child_status'] = $wait($pid);
    $out['child_pid'] = $pid;
}

clearstatcache();
$out['child_markers'] = $childMarkers();
$out['counter_after'] = $counter;
ob_end_flush();
echo 'RESULT ', json_encode($out, JSON_UNESCAPED_SLASHES), "\n";
// ここで親自身の終了処理が走り、<親の pid>.shutdown と .destruct ができる(仕組みが動くことの確認)。

// ---------------------------------------------------------------- まとめ役

function ext_paths(): array
{
    $paths = [];
    foreach (explode(',', (string) php_ini_scanned_files()) as $ini) {
        $ini = trim($ini);
        if ($ini === '') {
            continue;
        }
        foreach (file($ini, FILE_IGNORE_NEW_LINES) as $l) {
            if (preg_match('#^extension=(.*/(\w+)\.so)$#', trim($l), $m)) {
                $paths[$m[2]] = $m[1];
            }
        }
    }
    return $paths;
}

function clean_dir(string $d): void
{
    @mkdir($d, 0777, true);
    foreach (scandir($d) as $f) {
        if ($f !== '.' && $f !== '..') {
            unlink("$d/$f");
        }
    }
}

function run_case(array $cmd, string $script, string $case, string $means, int $cycles, string $dir): array
{
    clean_dir($dir);
    $argv = array_merge($cmd[$means], [$script, '--case', $case, '--means', $means, '--cycles', (string) $cycles, '--dir', $dir]);
    $p = proc_open($argv, [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
    $stdout = stream_get_contents($pipes[1]);
    $stderr = stream_get_contents($pipes[2]);
    $code = proc_close($p);
    $result = null;
    foreach (explode("\n", $stdout) as $l) {
        if (str_starts_with($l, 'RESULT ')) {
            $result = json_decode(substr($l, 7), true, flags: JSON_THROW_ON_ERROR);
        }
    }
    if ($result === null) {
        throw new \RuntimeException("no result for $case/$means: exit $code\n$stdout\n$stderr");
    }
    clearstatcache();
    $result['buffered_marker_count'] = substr_count($stdout, "BUFFERED-$means\n");
    $result['parent_exit_code'] = $code;
    $result['parent_markers_after_exit'] = [
        'shutdown' => is_file($dir . '/' . $result['pid'] . '.shutdown'),
        'destruct' => is_file($dir . '/' . $result['pid'] . '.destruct'),
    ];
    // 親の終了後に、子の pid のマーカーが増えていないか(子が遅れて終了処理をしていないか)。
    $late = [];
    foreach (scandir($dir) as $f) {
        if (preg_match('/^(\d+)\.(shutdown|destruct)$/', $f, $m) && (int) $m[1] !== $result['pid']) {
            $late[] = $f;
        }
    }
    sort($late);
    $result['child_markers_after_parent_exit'] = $late;
    $result['stderr'] = $stderr;
    return $result;
}

function drive(array $o): void
{
    $ext = realpath($o['ext'] ?? POC_DIR . '/build/ext-fork/ptest.so') ?: throw new \RuntimeException('ptest.so が無い');
    $runs = (int) ($o['runs'] ?? '5');
    $cycles = (int) ($o['cycles'] ?? '200');
    $paths = ext_paths();
    $base = [PHP_BINARY, '-n', '-d', 'opcache.enable=1', '-d', 'opcache.enable_cli=0', '-d', 'display_errors=stderr',
        '-d', 'memory_limit=128M', '-d', 'extension=' . $paths['filter'], '-d', 'extension=' . $ext];
    $cmd = [
        'A' => array_merge($base, ['-d', 'extension=' . $paths['pcntl'], '-d', 'extension=' . $paths['posix']]),
        'B' => $base,
    ];
    $cmd['C'] = $cmd['A'];
    $cmd['D'] = $cmd['A'];
    $cmd['E'] = $cmd['B'];
    $script = __FILE__;
    $root = POC_DIR . '/build/ext-fork-check';
    $loadBefore = trim(file_get_contents('/proc/loadavg'));
    $timing = [];
    for ($r = 0; $r < $runs; $r++) {
        // A と B は回ごとに順を入れ替える。C、D、E は補助なので、毎回 A と B の後に置き、順を回す。
        $aux = ['C', 'D', 'E'];
        $aux = array_merge(array_slice($aux, $r % 3), array_slice($aux, 0, $r % 3));
        $order = array_merge($r % 2 === 0 ? ['A', 'B'] : ['B', 'A'], $aux);
        foreach ($order as $m) {
            $res = run_case($cmd, $script, 'cycles', $m, $cycles, "$root/cycles-$m-$r");
            $res['run'] = $r;
            $res['order'] = implode('', $order);
            $timing[] = $res;
            fprintf(STDERR, "run %d %s median %.1f us mean %.1f us\n", $r, $m, $res['per_cycle_median_ns'] / 1000, $res['per_cycle_mean_ns'] / 1000);
        }
    }
    $behaviour = [];
    foreach (['exit', 'uncaught', 'oom', 'loop'] as $case) {
        foreach (['A', 'B'] as $m) {
            $behaviour[] = run_case($cmd, $script, $case, $m, 1, "$root/$case-$m");
        }
    }
    $summary = [];
    foreach (['A', 'B', 'C', 'D', 'E'] as $m) {
        $med = array_map(fn ($x) => $x['per_cycle_median_ns'], array_values(array_filter($timing, fn ($x) => $x['means'] === $m)));
        $mean = array_map(fn ($x) => $x['per_cycle_mean_ns'], array_values(array_filter($timing, fn ($x) => $x['means'] === $m)));
        sort($med);
        sort($mean);
        $summary[$m] = ['median_of_run_medians_ns' => $med[intdiv(count($med), 2)], 'run_medians_ns' => $med,
            'median_of_run_means_ns' => $mean[intdiv(count($mean), 2)], 'run_means_ns' => $mean];
    }
    $data = [
        'observation' => 'ext_fork_check',
        'php' => PHP_VERSION,
        'uname' => php_uname('s') . ' ' . php_uname('r') . ' ' . php_uname('m'),
        'loadavg_before' => $loadBefore,
        'loadavg_after' => trim(file_get_contents('/proc/loadavg')),
        'ptest_so_sha256' => hash_file('sha256', $ext),
        'commands' => $cmd,
        'runs' => $runs,
        'cycles' => $cycles,
        'summary' => $summary,
        'timing' => $timing,
        'behaviour' => $behaviour,
    ];
    // Nix ストアのパスとリポジトリの場所は、環境に依存するので省略して書く。
    $json = json_encode($data, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) . "\n";
    $json = preg_replace('#/nix/store/[0-9a-z]{32}-#', '<nix>/', $json);
    $json = str_replace(realpath(POC_DIR . '/..'), '<repo>', $json);
    file_put_contents($o['out'], $json);
}
