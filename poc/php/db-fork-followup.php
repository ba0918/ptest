<?php

declare(strict_types=1);

// DB 接続を持った状態での fork の追加の観察。親で PDO の接続を開いた状態から fork し、子の終わり方と
// 子での接続の使い方を変えて、子が終わった後に親の接続が使えるかを記録する。
//
//   db-fork-followup.php --case --db <sqlite|pgsql> --end <exit|sigkill|exec> --use <none|parent|new|parent_tx>
//                        --parent-tx <0|1> --forks <N>        1つの組み合わせを実行し、JSON を1行出力する
//   db-fork-followup.php --versions                          PHP、SQLite、PostgreSQL のバージョンを JSON で出力する
//   db-fork-followup.php --collect <jsonl> --versions-file <json> --out <json>   1行ずつの結果を1つの JSON にまとめる
//
// 環境変数(pgsql のとき): POSTGRES_PASSWORD(必須)、PTEST_PG_HOST(既定 127.0.0.1)、PTEST_PG_PORT(既定 55433)
//
// 子の終わり方(--end):
//   exit     exit(0)。PHP の終了処理(オブジェクトの破棄、shutdown 関数)を通る
//   sigkill  posix_kill(posix_getpid(), SIGKILL)。PHP の終了処理を通らない
//   exec     pcntl_exec('/bin/true')。PHP の終了処理を通らずに別のプログラムに置き換わり、それが終了する。
//            pcntl_exec が戻ってきた(失敗した)ときは SIGKILL で終わる。親からは終了のシグナルで区別できる
//
// 子での接続の使い方(--use):
//   none       DB に触らない
//   parent     親の接続をそのまま使って SELECT と INSERT を実行する
//   new        新しい接続を開いて、そちらだけで SELECT と INSERT を実行する
//   parent_tx  親の接続で beginTransaction() と INSERT を実行し、コミットせずに終わる
//
// --parent-tx 1 のとき、親は fork の前に beginTransaction() と INSERT を実行し、子が終わるたびに同じトランザクションで
// INSERT し、最後の子の後に commit() する。0 のときも、親は子が終わるたびに INSERT する(自動コミット)。
// どちらも最後に、別の新しい接続から、親が書いた行が見えるか(コミットされたか)を数える。
//
// fork の時点で開いている PDO の接続は、観察する親の接続1つだけにする。確認用の接続(行の数、pg_stat_activity)は
// 子の終了を待った後に開いて、次の fork の前に閉じる。

namespace PtestPoc;

const CHILD_ID_BASE = 1000;
const PARENT_ID_BASE = 2000;

require_once __DIR__ . '/suite.php';

[, $opts] = parse_args($argv, ['db', 'end', 'use', 'parent-tx', 'forks', 'collect', 'versions-file', 'out'], ['case', 'versions']);

$sqliteFile = POC_DIR . '/build/db-fork-followup.sqlite';

$connect = function (string $db) use ($sqliteFile): \PDO {
    if ($db === 'sqlite') {
        $pdo = new \PDO('sqlite:' . $sqliteFile);
        // ロック待ちの既定は 60 秒。親がトランザクションの途中のとき、子の新しい接続の書き込みが待たされるので短くする。
        $pdo->setAttribute(\PDO::ATTR_TIMEOUT, 1);
    } else {
        $pass = getenv('POSTGRES_PASSWORD') ?: throw new \RuntimeException('POSTGRES_PASSWORD が無い');
        $dsn = sprintf('pgsql:host=%s;port=%s;dbname=postgres', getenv('PTEST_PG_HOST') ?: '127.0.0.1', getenv('PTEST_PG_PORT') ?: '55433');
        $pdo = new \PDO($dsn, 'postgres', $pass);
    }
    $pdo->setAttribute(\PDO::ATTR_ERRMODE, \PDO::ERRMODE_EXCEPTION);
    return $pdo;
};

/** @return array{ok: bool, value?: mixed, error?: string} */
$try = function (\Closure $fn): array {
    try {
        return ['ok' => true, 'value' => $fn()];
    } catch (\Throwable $e) {
        return ['ok' => false, 'error' => $e::class . ': ' . $e->getMessage()];
    }
};

if (isset($opts['versions'])) {
    echo json_encode([
        'php' => PHP_VERSION,
        'sqlite' => (new \PDO('sqlite::memory:'))->getAttribute(\PDO::ATTR_SERVER_VERSION),
        'pgsql' => $connect('pgsql')->getAttribute(\PDO::ATTR_SERVER_VERSION),
    ], JSON_UNESCAPED_SLASHES), "\n";
    exit(0);
}

if (isset($opts['collect'])) {
    $cases = [];
    foreach (file($opts['collect'], FILE_IGNORE_NEW_LINES | FILE_SKIP_EMPTY_LINES) as $line) {
        $cases[] = json_decode($line, true, flags: JSON_THROW_ON_ERROR);
    }
    $versions = json_decode(file_get_contents($opts['versions-file']), true, flags: JSON_THROW_ON_ERROR);
    file_put_contents($opts['out'], json_encode(
        ['observation' => 'db_fork_followup', 'versions' => $versions, 'cases' => $cases],
        JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES,
    ) . "\n");
    exit(0);
}

if (!isset($opts['case'])) {
    fwrite(STDERR, "--case、--versions、--collect のどれかを指定する\n");
    exit(2);
}

$db = $opts['db'];
$end = $opts['end'];
$use = $opts['use'];
$parentTx = ($opts['parent-tx'] ?? '0') === '1';
$forks = (int) ($opts['forks'] ?? '1');

// 確認用の接続で1回だけ問い合わせて閉じる。
$probe = function (\Closure $fn) use ($connect, $db, $try): array {
    return $try(function () use ($connect, $db, $fn) {
        $m = $connect($db);
        $v = $fn($m);
        $m = null;
        return $v;
    });
};
$pgClientCount = fn () => $probe(fn (\PDO $m) => (int) $m->query(
    "SELECT count(*) FROM pg_stat_activity WHERE backend_type = 'client backend' AND pid <> pg_backend_pid()"
)->fetchColumn());
$pgBackendState = fn (int $pid) => $probe(function (\PDO $m) use ($pid) {
    $st = $m->prepare('SELECT state FROM pg_stat_activity WHERE pid = ?');
    $st->execute([$pid]);
    $v = $st->fetchColumn();
    return $v === false ? 'gone' : $v;
});
// is_file の結果は PHP の stat のキャッシュに残るので、毎回消してから調べる。
$journalExists = function () use ($sqliteFile): bool {
    clearstatcache();
    return is_file($sqliteFile . '-journal');
};

foreach (['', '-journal'] as $suffix) {
    if (is_file($sqliteFile . $suffix)) {
        unlink($sqliteFile . $suffix);
    }
}

$pdo = $connect($db);
$pdo->exec('DROP TABLE IF EXISTS t');
$pdo->exec('CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)');
$pdo->exec("INSERT INTO t (id, v) VALUES (1, 'parent')");
$backendPid = $db === 'pgsql' ? (int) $pdo->query('SELECT pg_backend_pid()')->fetchColumn() : null;
$countBefore = $db === 'pgsql' ? $pgClientCount() : null;
if ($parentTx) {
    $pdo->beginTransaction();
    $pdo->exec("INSERT INTO t (id, v) VALUES (2, 'parent-tx')");
}

$childUse = function (int $i) use ($use, $pdo, $connect, $db, $try): array {
    $id = CHILD_ID_BASE + $i;
    return match ($use) {
        'none' => [],
        'parent' => [
            'select' => $try(fn () => $pdo->query('SELECT count(*) FROM t')->fetchColumn()),
            'insert' => $try(fn () => $pdo->exec("INSERT INTO t (id, v) VALUES ($id, 'child-parent')")),
        ],
        'new' => (function () use ($connect, $db, $try, $id) {
            $c = $try(fn () => $connect($db));
            if (!$c['ok']) {
                return ['connect' => $c];
            }
            $n = $c['value'];
            return [
                'connect' => ['ok' => true],
                'select' => $try(fn () => $n->query('SELECT count(*) FROM t')->fetchColumn()),
                'insert' => $try(fn () => $n->exec("INSERT INTO t (id, v) VALUES ($id, 'child-new')")),
            ];
        })(),
        'parent_tx' => [
            'begin' => $try(fn () => $pdo->beginTransaction()),
            'insert' => $try(fn () => $pdo->exec("INSERT INTO t (id, v) VALUES ($id, 'child-tx')")),
        ],
    };
};

$iterations = [];
for ($i = 1; $i <= $forks; $i++) {
    [$pEnd, $cEnd] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
    $pid = pcntl_fork();
    if ($pid === -1) {
        throw new \RuntimeException('fork に失敗した');
    }
    if ($pid === 0) {
        fclose($pEnd);
        pcntl_alarm(10); // 子が止まったときの予備。親は子がソケットを閉じるまで待つ
        $res = $childUse($i);
        fwrite($cEnd, json_encode($res));
        fclose($cEnd);
        switch ($end) {
            case 'exit':
                exit(0);
            case 'sigkill':
                posix_kill(posix_getpid(), SIGKILL);
                break;
            case 'exec':
                pcntl_exec('/bin/true');
                // 戻ってきたら失敗。終了処理を通らないように SIGKILL で終わる(親はシグナル 9 で失敗と分かる)
                posix_kill(posix_getpid(), SIGKILL);
                break;
        }
        posix_kill(posix_getpid(), SIGKILL);
    }
    fclose($cEnd);
    $child = json_decode(stream_get_contents($pEnd), true);
    fclose($pEnd);
    pcntl_waitpid($pid, $status);
    // 親がまだ何もしていない時点のジャーナル。親の次のクエリは、残ったジャーナルを見つけると巻き戻して消す。
    $journalAfterChild = $db === 'sqlite' ? $journalExists() : null;

    $pid2 = PARENT_ID_BASE + $i;
    $it = [
        'child' => $child,
        'child_exit' => pcntl_wifexited($status) ? pcntl_wexitstatus($status) : null,
        'child_signal' => pcntl_wifsignaled($status) ? pcntl_wtermsig($status) : null,
        'parent_select' => $try(fn () => $pdo->query('SELECT count(*) FROM t')->fetchColumn()),
        'parent_insert' => $try(fn () => $pdo->exec("INSERT INTO t (id, v) VALUES ($pid2, 'parent-after')")),
        'parent_in_transaction' => $try(fn () => $pdo->inTransaction()),
    ];
    if ($db === 'pgsql') {
        $it['server_state'] = $pgBackendState($backendPid);
    } else {
        $it['journal_after_child'] = $journalAfterChild;
        $it['journal_after_parent_queries'] = $journalExists();
    }
    $iterations[] = $it;
}

$final = [];
if ($parentTx) {
    $final['commit'] = $try(fn () => $pdo->commit());
}
$final['parent_select'] = $try(fn () => $pdo->query('SELECT count(*) FROM t')->fetchColumn());
$final['parent_in_transaction'] = $try(fn () => $pdo->inTransaction());
// 親の接続を閉じる前と後に、別の接続から見える(コミット済みの)行を数える。
$rows = fn () => $probe(fn (\PDO $m) => array_column(
    $m->query('SELECT v, count(*) AS n FROM t GROUP BY v ORDER BY v')->fetchAll(\PDO::FETCH_ASSOC), 'n', 'v'));
$final['committed_rows'] = $rows();
if ($db === 'pgsql') {
    $final['server_state'] = $pgBackendState($backendPid);
    $final['client_backends_before'] = $countBefore;
    $final['client_backends_after_children'] = $pgClientCount();
} else {
    $final['journal_exists'] = $journalExists();
}
// 親の接続を閉じる。子での使い方のクロージャも親の PDO を持っているので、先に捨てる。
$childUse = null;
$pdo = null;
if ($db === 'pgsql') {
    usleep(500_000);
    $final['client_backends_after_parent_closed'] = $pgClientCount();
}
$final['rows_after_parent_closed'] = $rows();
if ($db === 'sqlite') {
    $final['journal_exists_after_parent_closed'] = $journalExists();
    $final['integrity_check'] = $probe(fn (\PDO $m) => $m->query('PRAGMA integrity_check')->fetchColumn());
}

// 回ごとの結果をまとめる。最初の回と最後の回は全部残し、残りは数と最初の失敗だけにする。
$summary = [
    'child_exit' => array_count_values(array_map(fn ($it) => json_encode([$it['child_exit'], $it['child_signal']]), $iterations)),
    'parent_select_ok' => count(array_filter($iterations, fn ($it) => $it['parent_select']['ok'])),
    'parent_insert_ok' => count(array_filter($iterations, fn ($it) => $it['parent_insert']['ok'])),
    'first_parent_failure' => null,
    'child_errors' => [],
    'server_states' => [],
];
foreach ($iterations as $n => $it) {
    if ($summary['first_parent_failure'] === null && (!$it['parent_select']['ok'] || !$it['parent_insert']['ok'])) {
        $summary['first_parent_failure'] = ['iteration' => $n + 1,
            'error' => $it['parent_select']['error'] ?? $it['parent_insert']['error']];
    }
    foreach ((array) $it['child'] as $op => $r) {
        if (is_array($r) && !$r['ok']) {
            $summary['child_errors'][$op][$r['error']] = ($summary['child_errors'][$op][$r['error']] ?? 0) + 1;
        }
    }
    if (isset($it['server_state'])) {
        $s = $it['server_state']['ok'] ? $it['server_state']['value'] : 'error: ' . $it['server_state']['error'];
        $summary['server_states'][$s] = ($summary['server_states'][$s] ?? 0) + 1;
    }
    foreach (['journal_after_child', 'journal_after_parent_queries'] as $k) {
        if (isset($it[$k])) {
            $summary[$k] = ($summary[$k] ?? 0) + ($it[$k] ? 1 : 0);
        }
    }
}

echo json_encode([
    'db' => $db, 'end' => $end, 'use' => $use, 'parent_tx' => $parentTx, 'forks' => $forks,
    'first_iteration' => $iterations[0],
    'last_iteration' => $forks > 1 ? $iterations[$forks - 1] : null,
    'summary' => $summary,
    'final' => $final,
], JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES), "\n";
