<?php

declare(strict_types=1);

namespace Ptest\Internal;

/**
 * テストの標準出力。テストの出力は、本体がワーカーの標準出力のパイプから読む。ワーカーは溜めない。
 *
 * 起動時に、届いた内容をすぐに標準出力へ書く出力バッファ(中継)を開く。`echo` が PHP の「ヘッダーは
 * 送信済み」の状態を変えないようにするためで、テストが閉じるのは妨げない。テスト1件の前後と、テスト
 * 関数の指示を受け取ってテストの外の処理を始める前には、区切りを書く(形は本体の `stdout` にある)。
 * 区切りと中継は、起動時に複製した標準出力に書く(テストが `STDOUT` を閉じても書けるように)。
 * 中継が多く書くときは、パイプが溢れて止まらないよう、本体に読むよう頼む(`write()`)。
 */
final class Output
{
    /** 中継のバッファの、`ob_get_status()` と `ob_list_handlers()` での名前。 */
    private const RELAY = self::class . '::relay';

    /** 中継のバッファで閉じられないバッファを探す回数の上限。 */
    private const SETTLE_LIMIT = 1024;

    /** @var resource 起動時に複製した標準出力。 */
    private static $out;

    /** 起動時の標準出力の出力先(デバイスと inode)。 */
    private static int $device = -1;
    private static int $inode = -1;

    private static string $start = '';
    private static string $end = '';
    private static string $received = '';
    private static string $drop = '';
    private static string $dropEarlier = '';

    /** 中継のバッファより下にある(php の設定で開かれた)バッファの深さ。 */
    private static int $base = 0;

    /**
     * 本体が読まないまま書いてよいバイト数。超える分は区切って書き、この量に達するたびに本体に読むよう
     * 頼む。パイプの容量(64 KiB)より小さくして、テストが書き続けても、パイプが溢れて止まったままに
     * ならないようにする(本体が頼みを受け取って読むまでは、止まることがある)。これより少なく書く
     * テストでは、頼まない。
     * 16、32、48 KiB で測って、48 KiB が最も速かった(32 KiB を書くテストでは、32 KiB 以下にすると
     * テストごとに1つ頼むことになり遅い)。
     */
    private const ASK_BYTES = 49152;

    /**
     * 本体が最後に標準出力を読んだ後に、ワーカーが書いたバイト数(区切りは数えない)。本体は結果を受け取ると
     * 読むので、結果の前に書く終わりの区切りで 0 に戻す。
     */
    private static int $unread = 0;

    private static Channel $channel;

    /** 本体にまだ数を知らせていない、終わりの区切りまで書いたテストの出力の数(PBT のテストの試行ごと)。 */
    private static int $finished = 0;

    /** `ptest mutate` の子で、本体に読むよう頼むのを、子の接続にする。 */
    public static function rebind(Channel $channel): void
    {
        self::$channel = $channel;
    }

    /** ワーカーの起動時に1回呼ぶ。`$nonce` は、本体が決めた区切りの乱数。 */
    public static function start(string $nonce, Channel $channel): void
    {
        self::$channel = $channel;
        $out = @fopen('php://fd/1', 'wb');
        if ($out === false) {
            fwrite(STDERR, "ptest: cannot duplicate stdout\n");
            exit(70);
        }
        self::$out = $out;
        $stat = fstat($out);
        if ($stat !== false) {
            self::$device = $stat['dev'];
            self::$inode = $stat['ino'];
        }
        $prefix = "\0ptest:{$nonce}:";
        self::$start = "{$prefix}start\n";
        self::$end = "{$prefix}end\n";
        self::$received = "{$prefix}received\n";
        self::$drop = "{$prefix}drop\n";
        self::$dropEarlier = "{$prefix}drop-earlier\n";
        self::$base = ob_get_level();
        self::openRelay();
    }

    /** 中継のバッファのコールバック。消された内容(溜まらないので、ふつうは無い)は捨てる。 */
    public static function relay(string $buffer, int $phase): string
    {
        if ($buffer !== '' && ($phase & PHP_OUTPUT_HANDLER_CLEAN) === 0) {
            self::write($buffer);
        }
        return '';
    }

    /**
     * テストの外の処理(準備ファイル、テストファイルの読み込み、`#[CasesFrom]` の関数)が、中継の
     * バッファの上に残したバッファを閉じ、内容をテストの外の出力として流す。中継のバッファが閉じられて
     * いたら開き直す。閉じられないバッファがあれば、その説明を返す。
     */
    public static function settle(): ?string
    {
        for ($i = 0; $i < self::SETTLE_LIMIT && !self::relayOnTop(); $i++) {
            $level = ob_get_level();
            if ($level <= self::$base) {
                self::openRelay();
                return null;
            }
            $status = ob_get_status();
            if ((($status['flags'] ?? 0) & PHP_OUTPUT_HANDLER_REMOVABLE) === 0) {
                return "A non-removable output buffer ({$status['name']}) was left open";
            }
            ob_end_flush();
            if (ob_get_level() >= $level) {
                return "Could not close the output buffer ({$status['name']}) left open";
            }
        }
        return self::relayOnTop() ? null : 'Too many output buffers were left open to close them all';
    }

    /** テスト1件を始める。中継のバッファが一番上に無ければ開き、開始の区切りを書く。 */
    public static function begin(): void
    {
        if (!self::relayOnTop()) {
            self::openRelay();
        }
        fwrite(self::$out, self::$start);
    }

    /**
     * テストが開いたまま残したバッファを、中継のバッファが一番上になるまで閉じ、その内容を出力に書く。
     * テストが中継のバッファを閉じていたら、開き直す。閉じられないバッファがあれば、内容を読むだけに
     * して、それより下は閉じない(`restored()` が元どおりでないと判定する)。
     *
     * バッファは1つ閉じるごとに `$release` に渡して実行させる(コールバックがそこで捨てられ、
     * デストラクタが例外を投げることがある)。
     *
     * @param \Closure(\Closure(): void): void $release
     */
    public static function end(\Closure $release): void
    {
        $inner = [];
        for ($i = 0; $i < self::SETTLE_LIMIT && !self::relayOnTop(); $i++) {
            $level = ob_get_level();
            if ($level <= self::$base) {
                self::openRelay();
                break;
            }
            $status = ob_get_status();
            $inner[] = (string) ob_get_contents();
            if ((($status['flags'] ?? 0) & PHP_OUTPUT_HANDLER_REMOVABLE) === 0) {
                break;
            }
            // デストラクタが投げると ob_end_clean() の戻り値は受け取れないので、閉じたかは深さで見る
            $release(static function (): void {
                ob_end_clean();
            });
            if (ob_get_level() >= $level) {
                break;
            }
        }
        if ($inner !== []) {
            self::write(implode('', array_reverse($inner)));
        }
    }

    /**
     * 出力の仕組みが、テストの開始前と同じ状態か。違えば、何が違うかの説明を返す。
     *
     * @return list<string>
     */
    public static function restored(): array
    {
        $problems = [];
        $handlers = \ob_list_handlers();
        if (\count($handlers) !== self::$base + 1 || $handlers[self::$base] !== self::RELAY) {
            $problems[] = 'Extra output buffers remain after the test (check for non-removable buffers left open)';
        }
        // fd 1 は STDOUT が持つ(php の CLI は、STDOUT を fd 1 のまま開く)。テストが STDOUT を閉じると fd 1 も
        // 閉じ、その後に開いたファイルが fd 1 になる。STDOUT が開いている間は、fd 1 の出力先を直接見る
        $stat = \is_resource(STDOUT) ? \fstat(STDOUT) : false;
        if ($stat === false || $stat['dev'] !== self::$device || $stat['ino'] !== self::$inode) {
            $problems[] = 'Worker stdout no longer points to its original destination (check whether STDOUT was closed)';
        }
        if (\headers_sent()) {
            $problems[] = 'PHP reports headers already sent (check for output after closing the ptest output buffer)';
        }
        return $problems;
    }

    /**
     * テストの出力とテストの外の出力を書く。本体が最後に読んだ後に書いた量が `ASK_BYTES` に達するたびに、
     * その分を書いた後で、本体に読むよう頼む(頼むのはデータの後なので、本体はそれまでのデータを読める)。
     */
    private static function write(string $bytes): void
    {
        $length = strlen($bytes);
        if (self::$unread + $length < self::ASK_BYTES) {
            fwrite(self::$out, $bytes);
            self::$unread += $length;
            return;
        }
        $at = 0;
        while ($at < $length) {
            $piece = min($length - $at, self::ASK_BYTES - self::$unread);
            fwrite(self::$out, substr($bytes, $at, $piece));
            $at += $piece;
            self::$unread += $piece;
            if (self::$unread >= self::ASK_BYTES) {
                self::$channel->askToRead();
                self::$unread = 0;
            }
        }
    }

    /**
     * `$step` を実行し、その間に PHP の出力に書かれた内容があれば、`$before` と `$after` で挟んで書く。
     * `$step` の中で出力バッファの深さが変わったら、挟まずにそのままにする(`restored()` が判定する)。
     *
     * @template T
     * @param \Closure(): T $step
     * @return T
     */
    public static function bracketed(\Closure $step, string $before, string $after): mixed
    {
        \ob_start();
        $level = \ob_get_level();
        $result = $step();
        if (\ob_get_level() === $level) {
            $captured = (string) \ob_get_clean();
            if ($captured !== '') {
                self::write($before . $captured . $after);
            }
        }
        return $result;
    }

    /**
     * テスト1件(PBT のテストでは試行1つ)を終えた。終わりの区切りを書く。`$read` が false なら、本体はこの後
     * すぐには読まない(PBT のテストの、最後でない試行)ので、本体が読まないまま書いた量を数え続ける。
     */
    public static function finish(bool $read = true): void
    {
        if ($read) {
            self::$unread = 0;
        }
        self::$finished++;
        fwrite(self::$out, self::$end);
    }

    /** 前に呼んだ後に終わりの区切りまで書いた、テストの出力の数。本体は、最後のもの以外を捨てる。 */
    public static function takeFinished(): int
    {
        $count = self::$finished;
        self::$finished = 0;
        return $count;
    }

    /**
     * 最後に終わりの区切りまで書いたテストの出力(PBT のテストの、成功した試行か、採らなかった縮小の候補)を、
     * 結果に使わないと決めた。本体がすぐに手放せるように、捨てる区切りを書く。出力の数には入れたままにする。
     */
    public static function drop(): void
    {
        fwrite(self::$out, self::$drop);
    }

    /**
     * 最後に終わりの区切りまで書いたテストの出力(縮小で採った、より小さい反例の実行)より前の出力を、結果に
     * 使わないと決めた(前の反例は、新しい反例で置き換わる)。本体がすぐに手放せるように、区切りを書く。
     */
    public static function dropEarlier(): void
    {
        fwrite(self::$out, self::$dropEarlier);
    }

    /** テストを実行しなかった組の、空の出力の区切りを書く。 */
    public static function none(): void
    {
        self::$unread = 0;
        fwrite(self::$out, self::$start . self::$end);
    }

    /** テスト関数の指示を受け取り、テストの外の処理を始める。受け取りの区切りを書く。 */
    public static function received(): void
    {
        fwrite(self::$out, self::$received);
    }

    private static function openRelay(): void
    {
        ob_start([self::class, 'relay'], 1);
    }

    private static function relayOnTop(): bool
    {
        $handlers = \ob_list_handlers();
        $level = \count($handlers);
        return $level > self::$base && $handlers[$level - 1] === self::RELAY;
    }
}
