<?php

declare(strict_types=1);

// php ワーカー。Rust のプログラムが子プロセスとして起動し、標準入出力で1行1件の JSON をやり取りする。
//
//   worker.php <brick|gen> --src DIR [--no-preload] [--no-test-list]
//
// 起動すると対象コード(--no-preload なら読み込まず、オートロードに任せる)とテストを読み込み、
// {"ready":true,"pid":..,"tests":[テスト名...]} を返す。以降の指示と応答:
//
//   {"cmd":"run","i":N}              テスト N を実行し、通過記録を取り出して捨てる
//                                    → {"i":N,"ok":bool,"cov":[通過記録の ID...]}
//   {"cmd":"mem"}                    → {"mem":memory_get_usage(false),"mem_real":memory_get_usage(true),"rss_kb":..,"pid":..}
//   {"cmd":"warmup"}                 全テストを mutant 無効で1回実行する(ウォームアップ)
//                                    → {"warmup":true,"base":[テストごとの秒],"failed":件数}
//   {"cmd":"mutant","id":M,"tests":[N...],"limits":[秒...]}
//                                    このプロセスの中で mutant M を有効にしてテストを順に実行する
//   {"cmd":"fork", ...mutant と同じ...} fork した子で実行し、子から結果を受け取る
//                                    → {"id":M,"verdict":"killed"|"survived","reason":..,"ran":件数,...}
//   {"cmd":"quit"}
//
// mutant と fork の指示には、省略できる次の項目がある(bin/h2_followup が使う。省略時は上の動作のまま)。
//   "progress":true   テストごとに、実行する直前に {"progress":"start","pid":実行するプロセス,"k":N,"limit":秒} を、
//                     終えた直後に {"progress":"end","pid":..,"k":N} を標準出力に書く。fork の子も親と同じ標準出力に書く。
//                     Rust 側はこれを見て、上限を過ぎたテストのプロセスを kill する。
//   "alarm_extra":S   pcntl_alarm に S 秒を足す。Rust 側が止めるときの予備として使う。
//
// mutant の判定: テストが1件でも失敗したら test_failure、テストの実行時間が limits を超えたら timeout、
// fatal error で止まったら fatal(シャットダウン関数から報告する)。どれかが起きたら残りのテストは実行しない。
// テストごとに pcntl_alarm(ceil(上限)) を掛け、止まらないテストはプロセスごと SIGALRM で終わらせる。
// 結果を返さずに終わったプロセスは、SIGALRM で終わった場合は timeout、それ以外は abnormal_exit とする
// (fork の子はこの親が、新プロセス方式と使い回し方式のプロセスは Rust 側が判定する)。

namespace PtestPoc;

// 標準出力は Rust とのやり取りに使うので、PHP のエラー表示(CLI の既定は標準出力)は標準エラーに出す。
ini_set('display_errors', 'stderr');

require_once __DIR__ . '/suite.php';

[$suiteName, $opts] = parse_args($argv, ['src'], ['no-preload', 'no-test-list']);

final class Sink
{
    /** @var resource|null 結果の書き込み先。mutant の実行中だけ設定する。 */
    public static $out = null;
    public static int $mutant = 0;
    public static int $ran = 0;
    /** @var resource|null 指示に progress があるとき、テストの開始と終了を書く先(Rust への標準出力)。 */
    public static $progress = null;
    /** 指示の alarm_extra。pcntl_alarm に足す秒数。 */
    public static int $alarmExtra = 0;
}

register_shutdown_function(static function (): void {
    $e = error_get_last();
    if (Sink::$out !== null && $e !== null && in_array($e['type'], [E_ERROR, E_CORE_ERROR, E_COMPILE_ERROR, E_USER_ERROR, E_RECOVERABLE_ERROR, E_PARSE], true)) {
        fwrite(Sink::$out, json_encode([
            'id' => Sink::$mutant, 'verdict' => 'killed', 'reason' => 'fatal', 'ran' => Sink::$ran,
            'message' => $e['message'],
        ]) . "\n");
        fflush(Sink::$out);
    }
});

$suite = load_suite($suiteName, $opts['src'] ?? null, preload: !isset($opts['no-preload']));
$tests = array_values($suite->tests);
$names = array_keys($suite->tests);

$stdout = fopen('php://stdout', 'w');
$reply = static function (array $data) use ($stdout): void {
    fwrite($stdout, json_encode($data) . "\n");
    fflush($stdout);
};

/** /proc から RSS(kB)を読む。 */
function rss_kb(): int
{
    $s = file_get_contents('/proc/self/status');
    return preg_match('/^VmRSS:\s+(\d+)/m', $s, $m) ? (int) $m[1] : -1;
}

/**
 * mutant を有効にしてテストを順に実行する。
 *
 * @param list<int> $idx
 * @param list<float> $limits
 */
function run_mutant(array $tests, int $id, array $idx, array $limits): array
{
    \PtestRt::$m = $id;
    Sink::$mutant = $id;
    Sink::$ran = 0;
    $times = [];
    $verdict = ['verdict' => 'survived', 'reason' => null];
    foreach ($idx as $k => $i) {
        // 止まらないテストは SIGALRM でプロセスごと終わらせる(秒単位なので、上限より最大1秒遅れる)。
        // 3方式とも、mutant を実行するプロセスがこの同じ仕組みで止まる。
        pcntl_alarm((int) ceil($limits[$k]) + Sink::$alarmExtra);
        progress(['progress' => 'start', 'pid' => getmypid(), 'k' => $k, 'limit' => $limits[$k]]);
        $t0 = hrtime(true);
        [$ok, $msg] = run_test($tests[$i]);
        $dt = (hrtime(true) - $t0) / 1e9;
        pcntl_alarm(0);
        progress(['progress' => 'end', 'pid' => getmypid(), 'k' => $k]);
        \PtestRt::$c = [];
        $times[] = $dt;
        Sink::$ran++;
        if ($dt > $limits[$k]) {
            $verdict = ['verdict' => 'killed', 'reason' => 'timeout', 'test' => $i];
            break;
        }
        if (!$ok) {
            $verdict = ['verdict' => 'killed', 'reason' => 'test_failure', 'test' => $i, 'message' => mb_substr_safe($msg)];
            break;
        }
    }
    \PtestRt::$m = 0;
    return ['id' => $id] + $verdict + ['ran' => Sink::$ran, 'times' => $times];
}

function progress(array $data): void
{
    if (Sink::$progress !== null) {
        fwrite(Sink::$progress, json_encode($data) . "\n");
        fflush(Sink::$progress);
    }
}

function mb_substr_safe(string $s): string
{
    return strlen($s) > 200 ? substr($s, 0, 200) : $s;
}

$reply(['ready' => true, 'pid' => getmypid()] + (isset($opts['no-test-list']) ? [] : ['tests' => $names]));

$stdin = fopen('php://stdin', 'r');
while (($line = fgets($stdin)) !== false) {
    $req = json_decode($line, true, flags: JSON_THROW_ON_ERROR);
    Sink::$progress = ($req['progress'] ?? false) ? $stdout : null;
    Sink::$alarmExtra = (int) ($req['alarm_extra'] ?? 0);
    switch ($req['cmd']) {
        case 'run':
            [$ok] = run_test($tests[$req['i']]);
            $reply(['i' => $req['i'], 'ok' => $ok, 'cov' => array_keys(\PtestRt::take())]);
            break;
        case 'mem':
            $reply(['mem' => memory_get_usage(false), 'mem_real' => memory_get_usage(true), 'rss_kb' => rss_kb(), 'pid' => getmypid()]);
            break;
        case 'warmup':
            \PtestRt::$m = 0;
            $base = [];
            $failed = 0;
            foreach ($tests as $fn) {
                $t0 = hrtime(true);
                [$ok] = run_test($fn);
                $base[] = (hrtime(true) - $t0) / 1e9;
                $failed += $ok ? 0 : 1;
                \PtestRt::$c = [];
            }
            $reply(['warmup' => true, 'base' => $base, 'failed' => $failed]);
            break;
        case 'mutant':
            Sink::$out = $stdout;
            $res = run_mutant($tests, $req['id'], $req['tests'], $req['limits']);
            Sink::$out = null;
            $reply($res);
            break;
        case 'fork':
            [$parentEnd, $childEnd] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
            $pid = pcntl_fork();
            if ($pid === -1) {
                $reply(['id' => $req['id'], 'error' => 'fork failed']);
                break;
            }
            if ($pid === 0) {
                // 子: 結果をソケットに書いて終わる。
                fclose($parentEnd);
                Sink::$out = $childEnd;
                $res = run_mutant($tests, $req['id'], $req['tests'], $req['limits']);
                fwrite($childEnd, json_encode($res) . "\n");
                fflush($childEnd);
                Sink::$out = null;
                exit(0);
            }
            fclose($childEnd);
            $data = stream_get_contents($parentEnd);
            fclose($parentEnd);
            pcntl_waitpid($pid, $status);
            $res = $data !== '' && $data !== false ? json_decode(trim($data), true) : null;
            if ($res === null) {
                $sig = pcntl_wifsignaled($status) ? pcntl_wtermsig($status) : null;
                $res = ['id' => $req['id'], 'verdict' => 'killed',
                    'reason' => $sig === SIGALRM ? 'timeout' : 'abnormal_exit', 'ran' => null,
                    'signal' => $sig, 'exit' => pcntl_wifexited($status) ? pcntl_wexitstatus($status) : null];
            }
            $reply($res);
            break;
        case 'quit':
            exit(0);
    }
}
