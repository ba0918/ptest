<?php

declare(strict_types=1);

// DB 接続を持った状態での fork の観察。親で PDO の接続を開いて fork し、子と親で何が起きるかを記録する。
//
//   db-fork.php --out results/db-fork.json
//
// 環境変数: POSTGRES_PASSWORD(必須)、PTEST_PG_HOST(既定 127.0.0.1)、PTEST_PG_PORT(既定 55432)
//
// 場合:
//   sqlite   + shared      子が親の接続をそのまま使う
//   sqlite   + reconnect   子で接続し直す
//   pgsql    + shared
//   pgsql    + reconnect
//   pgsql    + shared_in_transaction  親がトランザクションの途中で fork し、子が親の接続を使う(追加の場合)
//
// 記録: 子でのクエリの成否とエラー、子の終了の状態、子の終了後に親の接続が使えるかとエラー。

namespace PtestPoc;

require_once __DIR__ . '/suite.php';

[, $opts] = parse_args($argv, ['out'], []);
$out = $opts['out'] ?? POC_DIR . '/results/db-fork.json';
$pgPass = getenv('POSTGRES_PASSWORD') ?: throw new \RuntimeException('POSTGRES_PASSWORD が無い');
$pgDsn = sprintf('pgsql:host=%s;port=%s;dbname=postgres', getenv('PTEST_PG_HOST') ?: '127.0.0.1', getenv('PTEST_PG_PORT') ?: '55432');
$sqliteFile = POC_DIR . '/build/db-fork.sqlite';

$connect = function (string $db) use ($pgDsn, $pgPass, $sqliteFile): \PDO {
    $pdo = $db === 'sqlite'
        ? new \PDO('sqlite:' . $sqliteFile)
        : new \PDO($pgDsn, 'postgres', $pgPass);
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

$cases = [
    ['sqlite', 'shared'],
    ['sqlite', 'reconnect'],
    ['pgsql', 'shared'],
    ['pgsql', 'reconnect'],
    ['pgsql', 'shared_in_transaction'],
];

$records = [];
foreach ($cases as [$db, $mode]) {
    if ($db === 'sqlite' && is_file($sqliteFile)) {
        unlink($sqliteFile);
    }
    $pdo = $connect($db);
    $pdo->exec('DROP TABLE IF EXISTS t');
    $pdo->exec('CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)');
    $pdo->exec("INSERT INTO t (id, v) VALUES (1, 'parent')");
    if ($mode === 'shared_in_transaction') {
        $pdo->beginTransaction();
        $pdo->exec("INSERT INTO t (id, v) VALUES (2, 'parent-tx')");
    }

    [$pEnd, $cEnd] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
    $pid = pcntl_fork();
    if ($pid === 0) {
        fclose($pEnd);
        $conn = $mode === 'reconnect' ? $try(fn () => $connect($db)) : ['ok' => true, 'value' => $pdo];
        $res = ['connect' => $mode === 'reconnect' ? ['ok' => $conn['ok'], 'error' => $conn['error'] ?? null] : null];
        if ($conn['ok']) {
            $c = $conn['value'];
            $res['select'] = $try(fn () => $c->query('SELECT count(*) FROM t')->fetchColumn());
            $res['insert'] = $try(fn () => $c->exec("INSERT INTO t (id, v) VALUES (10, 'child')"));
        }
        fwrite($cEnd, json_encode($res));
        fclose($cEnd);
        exit(0); // 通常の終了。PDO のオブジェクトはここで破棄される。
    }
    fclose($cEnd);
    $child = json_decode(stream_get_contents($pEnd), true);
    fclose($pEnd);
    pcntl_waitpid($pid, $status);

    $parent = [];
    if ($mode === 'shared_in_transaction') {
        $parent['commit'] = $try(fn () => $pdo->commit());
    }
    $parent['select'] = $try(fn () => $pdo->query('SELECT count(*) FROM t')->fetchColumn());
    $parent['insert'] = $try(fn () => $pdo->exec("INSERT INTO t (id, v) VALUES (20, 'parent-after')"));
    $parent['rows'] = $try(fn () => $connect($db)->query('SELECT id, v FROM t ORDER BY id')->fetchAll(\PDO::FETCH_NUM));

    $records[] = [
        'db' => $db,
        'mode' => $mode,
        'child' => $child,
        'child_exit' => pcntl_wifexited($status) ? pcntl_wexitstatus($status) : null,
        'child_signal' => pcntl_wifsignaled($status) ? pcntl_wtermsig($status) : null,
        'parent_after_child' => $parent,
    ];
    $pdo = null;
    fprintf(STDERR, "%-6s %-22s child select=%s insert=%s | parent select=%s insert=%s\n", $db, $mode,
        json_encode($child['select']['ok'] ?? null), json_encode($child['insert']['ok'] ?? null),
        json_encode($parent['select']['ok']), json_encode($parent['insert']['ok']));
}

$versions = [
    'sqlite' => (new \PDO('sqlite::memory:'))->getAttribute(\PDO::ATTR_SERVER_VERSION),
    'pgsql' => $connect('pgsql')->getAttribute(\PDO::ATTR_SERVER_VERSION),
];
@mkdir(dirname($out), 0777, true);
file_put_contents($out, json_encode(['observation' => 'db_fork', 'server_versions' => $versions, 'cases' => $records],
    JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES));
