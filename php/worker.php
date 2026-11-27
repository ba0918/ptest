<?php

declare(strict_types=1);

// php ワーカー。本体が起動し、ループバックの TCP で本体とやり取りする。標準入出力はやり取りに使わない。
//
// 本体が環境変数 PTEST_CONNECT(接続先)と PTEST_TOKEN(本体が決めた合言葉)を渡す。ワーカーは接続して
// 合言葉を送り、本体の指示(準備ファイルの読み込み、テストファイルの読み込み、テストの実行、終了)を
// 1つずつ受けて、結果を返す。準備ファイルとテストファイルは、利用者のコードがグローバルのスコープで
// 動くよう、このファイルの最上位で読み込む。

require __DIR__ . '/ptest.php';
require __DIR__ . '/src/worker.php';

use Ptest\Internal\Worker;

Worker::connect();
while (Worker::nextFile()) {
    try {
        require Worker::$file;
        Worker::fileLoaded();
    } catch (\Throwable $error) {
        Worker::fileFailed($error);
    }
}
