<?php

declare(strict_types=1);

namespace Ptest\Internal;

/** 本体との接続。メッセージは、長さ(4バイト、ビッグエンディアン)と serialize() した内容。 */
final class Channel
{
    /** 指示を待つとき、眠る前にスピン待ちする上限(ナノ秒)。本体の `SPIN_LIMIT` と同じにする。 */
    private const SPIN_NANOS = 100_000;

    /**
     * @param resource $socket
     * @param bool $spin 指示を待つとき、眠る前に `SPIN_NANOS` の間スピン待ちするか
     */
    private function __construct(private $socket, private int $pid, private bool $spin)
    {
    }

    /**
     * テストが fork した子のプロセスが ptest の処理に戻ってきたら、接続に読み書きせず、次の処理にも
     * 進まずに終わる。子が書くと、親の結果と混ざり、別のテストの結果として届いてしまう。
     */
    public function leaveIfForked(): void
    {
        if (getmypid() !== $this->pid) {
            exit(0);
        }
    }

    public static function open(string $address, string $token, bool $spin): self
    {
        // 小さいメッセージ(結果と、テスト関数の終わり)を続けて送るので、Nagle のアルゴリズムで送るのを
        // 待たせない。待たせると、本体の遅延 ACK と重なり、メッセージごとに数十ミリ秒止まる
        $context = stream_context_create(['socket' => ['tcp_nodelay' => true]]);
        $socket = @stream_socket_client("tcp://{$address}", $code, $message, 30, STREAM_CLIENT_CONNECT, $context);
        if ($socket === false) {
            fwrite(STDERR, "ptest: cannot connect to ptest ({$address}: {$message})\n");
            exit(70);
        }
        stream_set_blocking($socket, true);
        stream_set_timeout($socket, 86400 * 365);
        $channel = new self($socket, getmypid(), $spin);
        $channel->send(['type' => 'hello', 'token' => $token, 'pid' => getmypid()]);
        return $channel;
    }

    /**
     * 本体に、ワーカーの標準出力のパイプを今読むよう頼む(`read_stdout`)。テストが fork した子は頼まずに
     * 戻る(子が接続に書くと親のメッセージと混ざり、`send()` は子を終わらせるため)。子が書いた分は、
     * 本体が一定の間隔で読む。
     */
    public function askToRead(): void
    {
        if (getmypid() === $this->pid) {
            $this->send(['type' => 'read_stdout']);
        }
    }

    /** @param array<string, mixed> $message */
    public function send(array $message): void
    {
        $this->leaveIfForked();
        // `late` が true なら、通過記録の後ろに、後で決まった分岐の側を続ける。通過記録を付けない内容には付けず、
        // 拡張の置き場に残す(次に付ける内容で送る)
        $late = ($message['late'] ?? null) === true;
        unset($message['late']);
        if (($message['hits'] ?? null) !== true) {
            $body = serialize($message);
            $this->write(pack('N', strlen($body)) . $body);
            return;
        }
        // `hits` が true なら、通過記録を serialize() に含めず、長さの最上位のビットを立てて、内容の後ろに
        // 長さの付いたかたまりで続け、長さ 0 で終える(通った行の数に比例する php のメモリを使わないため)。
        // 先に数えないので、送る途中で動いたコード(シグナルのハンドラなど)が通った行は、キーが探している位置より
        // 後ろなら、同じ返事に入る(途中のかたまりを書いている間に通った行も、後のかたまりに入る)。探し終えた後
        // (最後のかたまりを書いている間)か、キーが探した位置より前のときは、この返事に入らず、置き場に残って
        // 次のテストの初めに消されるので、どのテストにも入らない
        unset($message['hits']);
        // 後で決まった分岐の側があれば、長さの2番目のビットを立てる
        $first = $late ? Coverage::late() : '';
        $body = serialize($message);
        $head = pack('N', strlen($body) | 0x80000000 | ($first === '' ? 0 : 0x40000000)) . $body;
        unset($body);
        Hits::send($this, $head, $first);
    }

    /** `$bytes` の先頭の `$length` バイト(null なら全て)を書く。 */
    public function write(string $bytes, ?int $length = null): void
    {
        $written = 0;
        $length ??= strlen($bytes);
        while ($written < $length) {
            $count = $written === 0
                ? @fwrite($this->socket, $bytes, $length)
                : @fwrite($this->socket, substr($bytes, $written, $length - $written));
            if ($count === false || $count === 0) {
                // 本体が接続を閉じた。続けても結果を受け取る相手がいない
                exit(70);
            }
            $written += $count;
        }
    }

    /** @return array<string, mixed> */
    public function receive(): array
    {
        $this->leaveIfForked();
        if ($this->spin) {
            $this->spinUntilReadable();
        }
        $length = unpack('N', $this->read(4))[1];
        $message = unserialize($this->read($length), ['allowed_classes' => false]);
        if (!is_array($message)) {
            fwrite(STDERR, "ptest: received an unreadable message from ptest\n");
            exit(70);
        }
        return $message;
    }

    /**
     * 待たずに調べて、接続に読めるもの(本体からの指示か、接続の終わり)が届いているか。`ptest mutate` の子が、
     * テスト1件の結果を返すたびに、終わりの指示を確かめるのに使う。
     */
    public function hasMessage(): bool
    {
        $read = [$this->socket];
        $write = null;
        $except = null;
        return @stream_select($read, $write, $except, 0, 0) > 0;
    }

    /**
     * 接続に読めるものが届くまで、`SPIN_NANOS` の間スピン待ちする。眠ったプロセスを起こすには時間が
     * かかるので、すぐに届く指示は、スピン待ちするほうが早く受け取れる。届かなければ、続く読み取りで
     * 眠って待つ。
     */
    private function spinUntilReadable(): void
    {
        $until = hrtime(true) + self::SPIN_NANOS;
        do {
            $read = [$this->socket];
            $write = null;
            $except = null;
            // 失敗(false)したときも、確かめるのをやめて読み取りに任せる
            if (@stream_select($read, $write, $except, 0, 0) !== 0) {
                return;
            }
        } while (hrtime(true) < $until);
    }

    private function read(int $length): string
    {
        $data = '';
        while (strlen($data) < $length) {
            $chunk = @fread($this->socket, $length - strlen($data));
            if ($chunk === false || ($chunk === '' && feof($this->socket))) {
                exit(70);
            }
            $data .= $chunk;
        }
        return $data;
    }
}

/**
 * `--coverage` の実行の、通過記録の取り出し。計装済みのコードを使えないときは、ptest の拡張がその場で php を
 * 止めるので、ここでは扱わない。
 *
 * 通過記録の置き場は、ptest の拡張が用意するクラス `Ptest\Internal\Coverage` の静的プロパティ `$hits` で、
 * 0 のバイトを並べた文字列である。計装済みのコードは、通った行のキーの位置に `"1"` を書く
 * (`\Ptest\Internal\Coverage::$hits[キー]=1;`)。置き場はプロセスの初めに1回だけ確保されるので、ここでは
 * 作り直さず、書かれた位置だけを 0 に戻す。置き場の文字列を変数に写してから書き戻すと、php が文字列全体を
 * 複製するので、ここでは常にプロパティを直接読み書きする。
 *
 * `--coverage` でないワーカーでも同じファイルにあるのは、読み込んだファイルの一覧とリソースの番号を、
 * `--coverage` の有無で変えないためである。
 */
final class Hits
{
    /**
     * 拡張が置き場を用意していて、その長さが `$records` か。違えば、その説明を返す。
     */
    public static function check(int $records): ?string
    {
        if (!class_exists(Coverage::class, false)) {
            return 'The ptest extension did not allocate a coverage buffer in the PHP worker (extension not loaded or map not received)';
        }
        if (strlen(Coverage::$hits) !== $records) {
            return 'PHP worker coverage buffer length differs from the length requested by ptest';
        }
        return null;
    }

    /** 通過記録を全て消す。 */
    public static function clear(): void
    {
        $at = strpos(Coverage::$hits, '1');
        while ($at !== false) {
            Coverage::$hits[$at] = "\0";
            $at = strpos(Coverage::$hits, '1', $at + 1);
        }
    }

    /** 1回に送る通過記録の大きさ(バイト)。取り出しに使う php のメモリは、通った行の数に関わらず、これで決まる。 */
    private const PIECE = 65536;

    /**
     * 返事の始まり `$head`(長さと内容)に続けて、通過記録を、キーを1つ4バイト(リトルエンディアン)で詰めて、
     * `PIECE` バイトまでのかたまりごとに長さを付けて `$channel` に書き、長さ 0 で終え、通過記録を消す。
     * `$late` が空でなければ、その後ろに、後で決まった分岐の側を、拡張が渡すかたまり(`$late` が最初のもの)ごとに
     * 長さを付けて書き、長さ 0 で終える。
     * 書くのは、かたまりごとに1回で、`$head` は最初のかたまりと、長さ 0 は最後のかたまりと一緒に書く
     * (別々に書くと、本体が続きを待って眠り、テスト1件ごとに時間がかかった)。キーの配列や、全体の大きさの
     * 文字列は作らない。
     */
    public static function send(Channel $channel, string $head, string $late = ''): void
    {
        // 0 で埋めた置き場に書くので、かたまりの後ろの4バイトは、そのまま長さ 0 になる(str_pad() は1バイトずつ
        // 埋めるので、64 KiB で 90 マイクロ秒ほどかかった)
        $buffer = $head . str_repeat("\0", 4 + self::PIECE + 4);
        $base = strlen($head) + 4;
        $to = 0;
        $at = strpos(Coverage::$hits, '1');
        while ($at !== false) {
            $buffer[$base + $to] = chr($at & 0xFF);
            $buffer[$base + $to + 1] = chr(($at >> 8) & 0xFF);
            $buffer[$base + $to + 2] = chr(($at >> 16) & 0xFF);
            $buffer[$base + $to + 3] = chr($at >> 24);
            $to += 4;
            Coverage::$hits[$at] = "\0";
            $at = strpos(Coverage::$hits, '1', $at + 1);
            if ($to === self::PIECE && $at !== false) {
                // 続きがあるので、長さ 0 を付けずに書いて、次のかたまりを始める
                self::length($buffer, $base - 4, $to);
                $channel->write($buffer, $base + $to);
                $buffer = null;
                $buffer = str_repeat("\0", 4 + self::PIECE + 4);
                $base = 4;
                $to = 0;
            }
        }
        if ($to === 0) {
            // 通った行が無い: `$head` の後ろの4バイトの 0 が、終わりの長さ 0 になる
            $channel->write($buffer, $base);
        } else {
            self::length($buffer, $base - 4, $to);
            $channel->write($buffer, $base + $to + 4);
        }
        if ($late === '') {
            return;
        }
        $buffer = null;
        // 後で決まった分岐の側は、たまに少しだけあるものなので、かたまりごとに書く
        while ($late !== '') {
            $channel->write(pack('N', strlen($late)) . $late);
            $late = '';
            $late = Coverage::late();
        }
        $channel->write(pack('N', 0));
    }

    /** `$buffer` の `$at` から4バイトに、`$length` をビッグエンディアンで書く。 */
    private static function length(string &$buffer, int $at, int $length): void
    {
        $buffer[$at] = chr($length >> 24);
        $buffer[$at + 1] = chr(($length >> 16) & 0xFF);
        $buffer[$at + 2] = chr(($length >> 8) & 0xFF);
        $buffer[$at + 3] = chr($length & 0xFF);
    }
}
