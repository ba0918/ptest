<?php

declare(strict_types=1);

namespace Tests\Support;

/**
 * integration のテストが使う SQLite の接続。
 *
 * ワーカーごとに別の DB のファイルを使うので、並列に実行しても互いに干渉しない。
 * テストは前準備でトランザクションを始め、片付けで巻き戻すので、DB には何も残らない。
 */
final class Database
{
    private static ?\PDO $connection = null;

    public static function connection(): \PDO
    {
        if (self::$connection === null) {
            $worker = getenv('PTEST_WORKER') ?: '1';
            $path = sys_get_temp_dir() . "/ptest-example-basic-worker-{$worker}.sqlite";
            $pdo = new \PDO("sqlite:{$path}");
            $pdo->setAttribute(\PDO::ATTR_ERRMODE, \PDO::ERRMODE_EXCEPTION);
            $pdo->exec(
                'CREATE TABLE IF NOT EXISTS orders ('
                . 'id INTEGER PRIMARY KEY AUTOINCREMENT, item TEXT NOT NULL, amount INTEGER NOT NULL)'
            );
            self::$connection = $pdo;
        }
        return self::$connection;
    }
}
