<?php

declare(strict_types=1);

// php ワーカー。本体が起動し、ループバックの TCP で本体とやり取りする。標準入力はやり取りに使わない。
// 標準出力には、テストの出力の前後に区切りを書く(本体は、区切りの間をそのテストの出力にする)。
//
// 本体が環境変数 PTEST_CONNECT(接続先)、PTEST_TOKEN(本体が決めた合言葉)、PTEST_SEPARATOR(区切りに
// 含める乱数)、PTEST_SPIN(指示を待つとき、眠る前にスピン待ちするなら 1)を渡す。ワーカーは接続して
// 合言葉を送り、本体の指示(準備ファイルの読み込み、テストファイルの読み込み、テストの実行、終了)を
// 1つずつ受けて、結果を返す。標準出力に多く書くときは、返事の前に、読むよう頼むメッセージ
// (read_stdout)も送る。準備ファイルとテストファイルは、利用者のコードがグローバルのスコープで
// 動くよう、このファイルの最上位で読み込む。

// php の設定で無効にされていても、テストの境界で回収できるよう、何かを作る前に有効にする(無効のまま
// 作られたオブジェクトは、後から有効にしても回収の対象にならない)
gc_enable();

require __DIR__ . '/ptest.php';
require __DIR__ . '/src/channel.php';
require __DIR__ . '/src/errors.php';
require __DIR__ . '/src/cycles.php';
require __DIR__ . '/src/cleanup.php';
require __DIR__ . '/src/case_provider.php';
require __DIR__ . '/src/property_run.php';
require __DIR__ . '/src/test_function.php';
require __DIR__ . '/src/output.php';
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
