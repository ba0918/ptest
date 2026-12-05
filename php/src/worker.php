<?php

declare(strict_types=1);

// php ワーカーの処理: 本体とのやり取り、エラーハンドラ、テスト1件の実行。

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
            fwrite(STDERR, "ptest: 本体に接続できません({$address}: {$message})\n");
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
        if (($message['hits'] ?? null) !== true) {
            $body = serialize($message);
            $frame = pack('N', strlen($body)) . $body;
            $written = 0;
            while ($written < strlen($frame)) {
                $count = @fwrite($this->socket, substr($frame, $written));
                if ($count === false || $count === 0) {
                    // 本体が接続を閉じた。続けても結果を受け取る相手がいない
                    exit(70);
                }
                $written += $count;
            }
            return;
        }
        // `hits` が true なら、通過記録を serialize() に含めず、長さの最上位のビットを立てて、内容の後ろに
        // 長さの付いたかたまりで続け、長さ 0 で終える(通った行の数に比例する php のメモリを使わないため)。
        // 先に数えないので、送る途中で動いたコード(シグナルのハンドラなど)が通った行は、キーが探している位置より
        // 後ろなら、同じ返事に入る(途中のかたまりを書いている間に通った行も、後のかたまりに入る)。探し終えた後
        // (最後のかたまりを書いている間)か、キーが探した位置より前のときは、この返事に入らず、置き場に残って
        // 次のテストの初めに消されるので、どのテストにも入らない
        unset($message['hits']);
        $body = serialize($message);
        $head = pack('N', strlen($body) | 0x80000000) . $body;
        unset($body);
        Hits::send($this, $head);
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
            fwrite(STDERR, "ptest: 本体から読めないメッセージが届きました\n");
            exit(70);
        }
        return $message;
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

/** PHP のエラー(warning、notice、deprecation)の扱い。 */
final class Errors
{
    private const WARNINGS = E_WARNING | E_USER_WARNING | E_NOTICE | E_USER_NOTICE;
    private const DEPRECATIONS = E_DEPRECATED | E_USER_DEPRECATED;
    public const HANDLED = self::WARNINGS | self::DEPRECATIONS;

    public static bool $failOnWarning = true;

    /**
     * テストの外で使うハンドラ。warning と deprecation を数えて本体に知らせる。テストが ptest のハンドラを
     * 外してこのハンドラが受け取った場合は、テストの中のものとして扱う。
     */
    public static function outside(): \Closure
    {
        return static function (int $type, string $message, string $file = '', int $line = 0): bool {
            return self::handle(Runtime::$test, $type, $message, $file, $line);
        };
    }

    /** テストの中で使うハンドラ。warning と notice はテストの失敗にし、deprecation は数える。 */
    public static function inside(TestRun $test): \Closure
    {
        return static function (int $type, string $message, string $file = '', int $line = 0) use ($test): bool {
            return self::handle($test, $type, $message, $file, $line);
        };
    }

    private static function handle(?TestRun $test, int $type, string $message, string $file, int $line): bool
    {
        if ($test !== null && $test->outside) {
            $test = null;
        }
        if (!(error_reporting() & $type) || !(self::HANDLED & $type)) {
            return false;
        }
        $text = self::describe($type, $message);
        $kind = self::isDeprecation($type) ? 'deprecation' : 'warning';
        if ($test === null) {
            Worker::notice($kind, $text, $file, $line, false);
        } elseif ($kind === 'warning' && self::$failOnWarning) {
            $test->record(['kind' => 'warning', 'message' => $text, 'file' => $file, 'line' => $line]);
        } else {
            Worker::notice($kind, $text, $file, $line, true);
        }
        return true;
    }

    private static function isDeprecation(int $type): bool
    {
        return (self::DEPRECATIONS & $type) !== 0;
    }

    private static function describe(int $type, string $message): string
    {
        $label = match ($type) {
            E_WARNING => 'Warning',
            E_USER_WARNING => 'User Warning',
            E_NOTICE => 'Notice',
            E_USER_NOTICE => 'User Notice',
            E_DEPRECATED => 'Deprecated',
            E_USER_DEPRECATED => 'User Deprecated',
            default => 'Error',
        };
        return "{$label}: {$message}";
    }

    /** テストの外で warning を数える ptest のハンドラ(土台)。ワーカーの起動時に、準備ファイルより先に積む。 */
    private static ?\Closure $base = null;

    /** テストの開始時に有効だったハンドラ。 */
    private static mixed $remembered = null;

    /** テストの開始時に積んだ、ptest の下のハンドラと上のハンドラ。 */
    private static ?\Closure $lower = null;
    private static ?\Closure $upper = null;

    /** 境界で、テストの開始前のハンドラまで外せたか(土台の場合)、下のハンドラを見つけて上のハンドラを見たか。 */
    private static bool $found = false;
    private static bool $seenUpper = false;

    /** ハンドラを外す回数の上限。 */
    private const REMOVE_LIMIT = 1024;

    /** 一番上が null のままこの回数を超えて外し続けたら、1つも無いとみなす。 */
    private const NULL_RUN = 16;

    /** ワーカーの起動時に、土台を積む。 */
    public static function install(): void
    {
        self::$base = self::outside();
        set_error_handler(self::$base, self::HANDLED);
    }

    /**
     * テスト1件の開始時に、今のハンドラを覚えて、その上に、テストの warning として扱うハンドラを2つ積む。
     * テストが `restore_error_handler()` を1回余分に呼んでも、下の1つが受け取る。
     */
    public static function begin(TestRun $test): void
    {
        self::$remembered = \get_error_handler();
        \set_error_handler(self::$lower = self::inside($test), self::HANDLED);
        \set_error_handler(self::$upper = self::inside($test), self::HANDLED);
    }

    /**
     * テストの中で ptest が処理を取り戻した所(前準備の関数の後、片付けのクロージャとテストの状態を捨てる
     * 前)で呼ぶ。一番上にハンドラが無ければ(フレームワークの後始末が全て外した、など)、テストの warning
     * として数えるハンドラを積み直す。その後の片付けとデストラクタの warning を数えるため。一番上に
     * ハンドラがあれば、それが受け取るので触らない。積み直すのは上のハンドラである(境界の 2 は、下の
     * ハンドラまで外す間に上のハンドラを見たかで、テストが ptest のハンドラを外したかを判定する。下の
     * ハンドラを積むと、その下を調べずに元どおりと判定してしまう)。
     */
    public static function ensure(): void
    {
        if (self::$upper !== null && \get_error_handler() === null) {
            \set_error_handler(self::$upper, self::HANDLED);
        }
    }

    /**
     * 境界の 2: テストが残したハンドラと ptest のハンドラを外し、回収の間に warning を数えるハンドラを
     * 一番上に置く。外したハンドラのデストラクタが投げた例外は `$failed` に渡す。
     *
     * 開始時のハンドラが土台なら、全て外して、土台と、数えるハンドラ(下のハンドラ)を積む。土台でなければ
     * (準備ファイルのハンドラ)、受け取る種類の絞りを ptest から読めないので外さずに、下のハンドラが
     * 一番上になるまで外す。
     *
     * @param \Closure(\Throwable): void $failed
     */
    public static function end(\Closure $failed): void
    {
        self::$seenUpper = false;
        if (self::$remembered === self::$base) {
            self::$found = self::removeDownTo(null, $failed);
            set_error_handler(self::$base, self::HANDLED);
            set_error_handler(self::$lower, self::HANDLED);
            return;
        }
        self::$found = self::removeDownTo(self::$lower, $failed);
        if (!self::$found) {
            // 下のハンドラも外されていた。回収の間の warning を数えるために積む(元どおりにはできない)
            set_error_handler(self::$lower, self::HANDLED);
        }
    }

    /**
     * 境界の 3(回収)の後: 回収の間に置いたハンドラを外し、テストの開始時の状態に戻す。元どおりにできた
     * ら null、できなければその理由を返す。
     *
     * @param \Closure(\Throwable): void $failed
     */
    public static function finish(\Closure $failed): ?string
    {
        $lower = self::$lower;
        $remembered = self::$remembered;
        self::$lower = self::$upper = self::$remembered = null;
        if ($remembered === self::$base) {
            $removed = self::removeDownTo(null, $failed);
            set_error_handler(self::$base, self::HANDLED);
            return self::$found && $removed
                ? null
                : 'テストの後に、ptest のエラーハンドラを外しきれませんでした(ハンドラを ' . self::REMOVE_LIMIT . ' 個以上残していないかを確認してください)';
        }
        $atLower = self::removeDownTo($lower, $failed);
        if ($atLower) {
            self::release($failed);
        }
        unset($lower);
        if (!self::$found || !$atLower) {
            return '準備ファイルが設定したエラーハンドラを、テストの開始前の状態に戻せませんでした(テストが、ptest のエラーハンドラを全て外したため)';
        }
        if (!self::$seenUpper) {
            return '準備ファイルが設定したエラーハンドラを、テストの開始前の状態に戻せませんでした(テストが、ptest のエラーハンドラを外したため)';
        }
        if (get_error_handler() !== $remembered) {
            return '準備ファイルが設定したエラーハンドラを、テストの開始前の状態に戻せませんでした(テストの開始前のハンドラが、別のハンドラに替わっていたため)';
        }
        return null;
    }

    /**
     * 一番上が `$target`(同じインスタンス)になるまでハンドラを外し、なったら true を返す。`$target` が
     * null なら、1つも無くなるまで外し、無くなったら true を返す。上限に達するか、`$target` が見つからない
     * まま無くなったら false。途中で上のハンドラを見たら覚える。
     *
     * @param \Closure(\Throwable): void $failed
     */
    private static function removeDownTo(?\Closure $target, \Closure $failed): bool
    {
        $upper = self::$upper;
        $nulls = 0;
        for ($i = 0; $i < self::REMOVE_LIMIT; $i++) {
            $top = \get_error_handler();
            if ($top === null) {
                if (++$nulls > self::NULL_RUN) {
                    return $target === null;
                }
                // 今のハンドラが無いので、外しても何も捨てられない(デストラクタは動かない)
                \restore_error_handler();
                continue;
            }
            if ($top === $target) {
                return true;
            }
            if ($top === $upper) {
                self::$seenUpper = true;
            }
            $nulls = 0;
            // 外したハンドラのデストラクタが、外したときに動くように、参照を持たない
            $top = null;
            try {
                \restore_error_handler();
            } catch (\Throwable $error) {
                $failed($error);
            }
        }
        return false;
    }

    /** 一番上のハンドラを外す。デストラクタが投げた例外は `$failed` に渡す。 */
    private static function release(\Closure $failed): void
    {
        try {
            restore_error_handler();
        } catch (\Throwable $error) {
            $failed($error);
        }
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
            return 'php ワーカーに、ptest の拡張が通過記録の置き場を用意していません(拡張が読み込まれていないか、対応表を受け取っていません)';
        }
        if (strlen(Coverage::$hits) !== $records) {
            return 'php ワーカーの通過記録の置き場の長さが、本体が渡したものと違います';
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
     * 書くのは、かたまりごとに1回で、`$head` は最初のかたまりと、長さ 0 は最後のかたまりと一緒に書く
     * (別々に書くと、本体が続きを待って眠り、テスト1件ごとに時間がかかった)。キーの配列や、全体の大きさの
     * 文字列は作らない。
     */
    public static function send(Channel $channel, string $head): void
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
            return;
        }
        self::length($buffer, $base - 4, $to);
        $channel->write($buffer, $base + $to + 4);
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

/** 本体の指示を受けて実行する。 */
final class Worker
{
    /** 次にグローバルのスコープで読み込むファイル。 */
    public static string $file = '';

    private static Channel $channel;

    /** 今読み込んでいるのが準備ファイルか。 */
    private static bool $loadingBootstrap = false;

    /** 準備ファイルかテストファイルを読み込んでいる途中か。 */
    private static bool $loading = false;

    /** ワーカーのプロセス ID。テストが fork した子では、shutdown 関数で何もしない。 */
    private static int $pid = 0;

    /** `--coverage` の実行か。そうなら、テストごとに通過記録を本体に送る。 */
    public static bool $coverage = false;

    /** 本体の接続先と、スピン待ちするか。`ptest mutate` の子が、自分の接続を開くときに使う。 */
    private static string $address = '';
    private static bool $spin = false;

    /** 読み込みを止める PHP のエラーの種類。 */
    private const FATAL = E_ERROR | E_PARSE | E_CORE_ERROR | E_COMPILE_ERROR | E_USER_ERROR | E_RECOVERABLE_ERROR;

    public static function connect(): void
    {
        $address = (string) getenv('PTEST_CONNECT');
        $token = (string) getenv('PTEST_TOKEN');
        $separator = (string) getenv('PTEST_SEPARATOR');
        $spin = getenv('PTEST_SPIN') === '1';
        Cycles::configure((string) getenv('PTEST_COLLECT_LIMITS'));
        // テストから見える環境に、やり取りの情報を残さない
        foreach (['PTEST_CONNECT', 'PTEST_TOKEN', 'PTEST_SEPARATOR', 'PTEST_SPIN', 'PTEST_COLLECT_LIMITS'] as $name) {
            putenv($name);
            unset($_ENV[$name], $_SERVER[$name]);
        }
        self::$channel = Channel::open($address, $token, $spin);
        self::$address = $address;
        self::$spin = $spin;
        self::$pid = getmypid();
        // 読み込みの fatal error は捕まえられないので、終わるときに本体に知らせる。準備ファイルとテストが
        // 登録する shutdown 関数より先に動くよう、それらより前に登録する
        register_shutdown_function(self::shutdown(...));
        Errors::install();
        Output::start($separator, self::$channel);
    }

    /**
     * ワーカーが終わるときに動く。読み込みの途中に fatal error で終わるなら、その内容を読み込みの失敗として
     * 本体に知らせる(`exit()` の場合は、本体がワーカーの終わりから知る)。
     */
    private static function shutdown(): void
    {
        if (!self::$loading || getmypid() !== self::$pid) {
            return;
        }
        self::$loading = false;
        $error = error_get_last();
        if ($error === null || ($error['type'] & self::FATAL) === 0) {
            return;
        }
        self::$channel->send([
            'type' => 'load_failed',
            'failure' => ['kind' => 'load', 'message' => "Fatal error: {$error['message']}", 'file' => $error['file'], 'line' => $error['line']],
            'fatal' => true,
        ]);
    }

    /** テストのコードから戻ったところで呼ぶ。fork した子なら、片付けなどを実行せずに終わる。 */
    public static function leaveIfForked(): void
    {
        self::$channel->leaveIfForked();
    }

    /** @internal */
    public static function notice(string $kind, string $message, string $file, int $line, bool $inTest): void
    {
        self::$channel->send([
            'type' => 'notice',
            'kind' => $kind,
            'message' => $message,
            'file' => $file,
            'line' => $line,
            'in_test' => $inTest,
        ]);
    }

    /**
     * 本体の指示を受けて処理する。グローバルのスコープで読み込むファイルがあれば、`$file` に入れて
     * true を返す。終了の指示なら false を返す。
     */
    public static function nextFile(): bool
    {
        while (true) {
            $message = self::$channel->receive();
            switch ($message['type']) {
                case 'init':
                    Errors::$failOnWarning = (bool) $message['fail_on_warning'];
                    TestFunction::$failFast = (bool) $message['fail_fast'];
                    if ($message['isolated']) {
                        Cycles::neverSkip();
                    }
                    if ($message['coverage'] !== null) {
                        $missing = Hits::check((int) $message['coverage']);
                        if ($missing !== null) {
                            self::coverageAbort($missing);
                        }
                        self::$coverage = true;
                    }
                    if ($message['bootstrap'] === null) {
                        self::$channel->send(['type' => 'ready']);
                        break;
                    }
                    self::$loadingBootstrap = true;
                    self::$loading = true;
                    self::$file = (string) $message['bootstrap'];
                    return true;
                case 'load':
                    Cycles::outsideBegin();
                    self::$loadingBootstrap = false;
                    self::$loading = true;
                    self::$file = (string) $message['file'];
                    return true;
                case 'run':
                    // 作り直しを求めた後は、終わりを返さずに、終了の指示を待つ
                    if ((new TestFunction($message))->run(self::$channel)) {
                        self::$channel->send(['type' => 'done']);
                    }
                    break;
                case 'collect':
                    TestFunction::collectPending(self::$channel);
                    break;
                case 'load_hits':
                    // 準備ファイルとテストファイルの読み込みの間に通った行と、読み込みの前後の開いたソケットの
                    // 数(`ptest mutate` の親)
                    self::$channel->send(['type' => 'load_hits', 'sockets' => self::sockets(), 'hits' => true]);
                    break;
                case 'sockets':
                    self::$channel->send(['type' => 'sockets', 'count' => self::sockets()]);
                    break;
                case 'fork':
                    self::fork($message);
                    break;
                case 'preload':
                    self::preload($message['files']);
                    break;
                case 'quit':
                    Cycles::outside('ワーカーが終わる前');
                    return false;
                default:
                    fwrite(STDERR, "ptest: 知らない指示 {$message['type']} が届きました\n");
                    exit(70);
            }
        }
    }

    public static function fileLoaded(): void
    {
        self::$loading = false;
        if (!self::$loadingBootstrap) {
            Cycles::outsideEnd();
        }
        $left = Output::settle();
        if ($left !== null) {
            self::$channel->send(['type' => 'load_failed', 'failure' => ['kind' => 'load', 'message' => $left]]);
            return;
        }
        self::$channel->send(['type' => self::$loadingBootstrap ? 'ready' : 'loaded']);
    }

    /**
     * 開いているソケットの数(`ptest mutate` の親が、fork の前に開いたまま残された接続を見つけるのに使う)。
     * `/proc/self/fd` を読めなければ null。読む間に出る warning(読んでいる間に閉じた項目など)は、利用者の
     * エラーハンドラに渡さない。
     */
    private static function sockets(): ?int
    {
        set_error_handler(static fn (): bool => true);
        try {
            $entries = scandir('/proc/self/fd');
            if ($entries === false) {
                return null;
            }
            $count = 0;
            foreach ($entries as $entry) {
                if ($entry === '.' || $entry === '..') {
                    continue;
                }
                $target = readlink("/proc/self/fd/{$entry}");
                if ($target !== false && str_starts_with($target, 'socket:')) {
                    $count++;
                }
            }
            return $count;
        } finally {
            restore_error_handler();
        }
    }

    /**
     * `ptest mutate` の親として、テスト1件を実行する子を fork する。親は、子の pid を本体に知らせ、本体が
     * 回収を指示するまで待ってから回収し、子の終わり方を知らせる(回収するまで子の pid は手放されないので、
     * 本体が上限時間を過ぎた子を止めるとき、別のプロセスに届かない)。親はテストを実行しない。
     *
     * @param array<string, mixed> $message
     */
    private static function fork(array $message): void
    {
        $pid = fork();
        if ($pid < 0) {
            self::$channel->send(['type' => 'fork_failed', 'errno' => -$pid]);
            return;
        }
        if ($pid === 0) {
            self::child($message);
        }
        self::$channel->send(['type' => 'forked', 'pid' => $pid]);
        $reap = self::$channel->receive();
        if ($reap['type'] !== 'reap') {
            fwrite(STDERR, "ptest: 子の回収の指示の代わりに {$reap['type']} が届きました\n");
            exit(70);
        }
        $status = wait($pid);
        if (is_int($status)) {
            self::$channel->send(['type' => 'wait_failed', 'errno' => -$status]);
            return;
        }
        self::$channel->send(['type' => 'reaped', 'exited' => $status['exited'], 'signal' => $status['signal']]);
    }

    /**
     * fork した子: 本体への自分の接続を開き、指示された mutant を有効にして、テストを実行し、結果を返して、
     * PHP の終了処理を通らずに終わる。fatal error と `exit()` でも、最初に登録する shutdown 関数で終わる
     * (拡張が、親から受け継いだ shutdown 関数を外してある)。テスト1件の子は `tests` の1件を実行する。
     * ファイル単位の子(`unit`)は `tests` を順に実行し、成功した結果を返して続けられるテストの後だけ、次の
     * テストに進む。
     *
     * @param array<string, mixed> $message
     */
    private static function child(array $message): never
    {
        // 親から受け継いだ接続には書かないので、自分の接続を開くまでは知らせない
        $own = null;
        register_shutdown_function(static function () use (&$own): void {
            // 拡張が mutant の演算子を見つけられずに php を止めたことは、display_errors によらずに知らせる
            $error = error_get_last();
            if ($own !== null && $error !== null && $error['type'] === E_ERROR
                && str_starts_with($error['message'], 'ptest: the operator of mutant ')) {
                $own->send(['type' => 'switch_failed', 'message' => $error['message']]);
            }
            exit_now(70);
        });
        self::$pid = getmypid();
        self::$channel = Channel::open(self::$address, (string) $message['token'], self::$spin);
        $own = self::$channel;
        Output::rebind(self::$channel);
        // 親が読み込み済みのファイル(子が読み込んだファイルを返すときに除く)
        $inherited = $message['included'] ? get_included_files() : [];
        Coverage::mutant((int) $message['mutant']);
        if ($message['record']) {
            // 単独での実行の子: テストごとに、実行した mutant の演算子を結果に入れる
            Coverage::record();
            TestFunction::$operators = true;
        }
        if ($message['unit']) {
            // ファイル単位の子: テストごとに、有効な mutant の演算子が実行された回数を結果に入れる
            TestFunction::$executed = true;
        }
        if ($message['isolated']) {
            // `#[Isolated]` のテスト関数だけの子は、`ptest run` の `#[Isolated]` のプロセスと同じく回収を省かない
            Cycles::neverSkip();
        }
        foreach ($message['tests'] as $request) {
            $test = new TestFunction($request);
            if (!$test->run(self::$channel) || !$message['unit'] || !$test->passed()) {
                break;
            }
        }
        if ($message['unit'] && Cycles::pending()) {
            // 子の終わりにデストラクタが動かないので、省いた回収を、最後に実行したテストの後に行う
            TestFunction::collectPending(self::$channel, 'collected');
        }
        if ($message['included']) {
            self::$channel->send(['type' => 'included', 'files' => array_values(array_diff(get_included_files(), $inherited))]);
        }
        self::$channel->send(['type' => 'done']);
        exit_now(0);
    }

    /**
     * `ptest mutate` の先読み: テストファイルを読み込んだ親が、`$files`(パスと、読み込む前に宣言済みになって
     * いる必要がある名前)のうち、まだ読み込んでいないものを、必要な名前が全て宣言済みになったものから順に
     * 読み込む。宣言済みかどうかは、オートローダーを起こさずに調べる。進まなくなったら、残りは読み込まない。
     * 例外を受け取ったら、そこでやめて `preload_failed` を返す(同じ名前の宣言などの fatal error では、php が
     * 終わる)。warning、notice、deprecation は失敗にせず、出力もしない。fatal error の文も出力しない(本体は
     * その親を使わずに続けるので、利用者に見せる失敗ではない)。
     *
     * @param list<array{path: string, needs: list<string>}> $files
     */
    private static function preload(array $files): void
    {
        $loaded = array_flip(get_included_files());
        $pending = [];
        foreach ($files as $file) {
            if (!isset($loaded[$file['path']])) {
                $pending[] = $file;
            }
        }
        set_error_handler(static fn (): bool => true);
        // fatal error は set_error_handler() に届かず、php が表示と記録をしてから終わる
        $display = ini_set('display_errors', '0');
        $log = ini_set('log_errors', '0');
        try {
            do {
                $progress = false;
                foreach ($pending as $index => $file) {
                    foreach ($file['needs'] as $name) {
                        if (!class_exists($name, false) && !interface_exists($name, false) && !trait_exists($name, false)) {
                            continue 2;
                        }
                    }
                    unset($pending[$index]);
                    $progress = true;
                    try {
                        (static function (string $path): void {
                            include_once $path;
                        })($file['path']);
                    } catch (\Throwable $error) {
                        self::$channel->send(['type' => 'preload_failed', 'message' => "{$file['path']}: " . get_class($error) . ': ' . $error->getMessage()]);
                        return;
                    }
                }
            } while ($progress);
        } finally {
            if ($display !== false) {
                ini_set('display_errors', $display);
            }
            if ($log !== false) {
                ini_set('log_errors', $log);
            }
            restore_error_handler();
        }
        self::$channel->send(['type' => 'preloaded']);
    }

    /** 計装済みのコードを実行できなくなったことを本体に知らせ、何も実行せずに終了の指示を待つ。 */
    private static function coverageAbort(string $message): never
    {
        self::$channel->send(['type' => 'coverage_unavailable', 'message' => $message]);
        while (self::$channel->receive()['type'] !== 'quit') {
        }
        exit(0);
    }

    public static function fileFailed(\Throwable $error): void
    {
        self::$loading = false;
        $note = '';
        if (!self::$loadingBootstrap) {
            Cycles::forget($error);
            $note = Cycles::outsideEnd();
        }
        $load = Runtime::exceptionFailure('load', $error);
        if ($note === '') {
            self::$channel->send(['type' => 'load_failed', 'failure' => $load]);
            return;
        }
        $load['message'] .= $note;
        // 読み込みの間に省いた回収が動いた。前のテストのデストラクタが読み込みを止めたのかもしれないので、
        // その失敗を本体に渡す(本体は、このワーカーの前の結果に足し、新しいワーカーで読み込み直す)
        $failure = Runtime::exceptionFailure('cleanup', $error);
        // 読み込んだファイルは呼び出しの履歴に出る。説明には、出力の形にしていない絶対パスを書かない
        $failure['message'] = "次のテストファイルの読み込みが、例外で止まりました: {$failure['message']}{$note}";
        self::$channel->send([
            'type' => 'load_failed',
            'failure' => $load,
            'failures' => [...Cycles::takeSunk(), $failure],
        ]);
    }
}

/**
 * テストの境界での循環参照の回収。
 *
 * ふだんは境界ごとに回収する。テストが生き続ける大きなオブジェクトに触ると、回収はそこから届く全ての
 * オブジェクトをたどるので、何も回収しないのに時間がかかる。何も回収せずに `$slowNs` を超えた回収が
 * `$entry` 回続き、そうした回収の時間の合計がワーカーの経過時間の `$sharePercent` % を超えている間は、境界の
 * 回収を省く(省いた状態)。PHP の自動の回収は止めない(止めると、1件の中で大量の循環参照を作るテストが
 * メモリ不足になる)ので、後のテストの中でそれが動くと、前のテストのごみのデストラクタがそこで動く。
 * 回収したときに、何かを回収したら、ふだんの状態に戻る。
 *
 * 省いた状態から出るのは、境界の回収(上の条件を満たさなくなったとき、可能性のある根が `ROOTS_LIMIT`
 * 個以上溜まったとき、使っているメモリが `MEMORY_GROWTH` 以上増えたとき)と、作り直すワーカーの最後の
 * テストと、本体の `collect` の指示(配るファイルがもう無いとき。本体は、表に出た失敗と出力を、その
 * ワーカーの最後のテストの結果に足す)で行う回収である。ワーカーが終了するときにデストラクタが動くと、
 * どのテストの結果にもならないため。省いた回収は、次のファイルに持ち越すことがある。その間のテストの外の
 * コードで動いたデストラクタの検証の失敗は受け止めて、次の結果に入れる(`outsideBegin()`)。
 * その回収で表に出た失敗には、省いたテストの範囲を説明に足し(`Runtime::$deferred`)、出力は前後に
 * 説明の行を付けて書く。
 */
final class Cycles
{
    /** 回収を繰り返す回数の上限。 */
    public const ROUNDS = 10;

    /**
     * 省いた状態でも、可能性のある根(`gc_status()` の `roots`)がこの数以上溜まったら回収する。PHP の
     * 自動の回収が最初に動く数と同じにして、ごみがテストをまたいで溜まり続けないようにする。
     */
    private const ROOTS_LIMIT = 10_000;

    /**
     * 省いた状態でも、省き始めた時より使っているメモリ(`memory_get_usage()`)がこのバイト数以上増えたら
     * 回収する。根の数は、ごみの大きさを表さないため。
     */
    private const MEMORY_GROWTH = 8 * 1024 * 1024;

    /** 省き始めた時に使っていたメモリ。 */
    private static int $memory = 0;

    /** 何も回収しなかった回収が、これを超えたら時間がかかったとみなす(ナノ秒)。 */
    private static int $slowNs = 50_000;

    /** 時間がかかった回収の時間の合計が、経過時間のこの割合(%)を超えている間は省く。 */
    private static int $sharePercent = 10;

    /** 最初の境界の時刻。 */
    private static ?int $since = null;

    /** 時間がかかり、何も回収しなかった回収の時間の合計。 */
    private static int $spent = 0;

    /**
     * 何も回収せずに `$slowNs` を超えた回収が、続いた回数。何かを回収したか、速く終わったら 0。1回だけ
     * 遅いのは、ワーカーが CPU を待たされただけのことがあるので、`$entry` 回続くまで省かない。
     */
    private static int $slowRun = 0;

    /** 省き始めるのに要る、`$slowRun` の回数。 */
    private static int $entry = 3;

    /** 回収を省いた最初のテスト、最後のテスト、その件数。省いていなければ `$first` が null。 */
    private static ?string $first = null;
    private static string $latest = '';
    private static int $count = 0;

    /** 省いた範囲の後に行った回収の説明。`harness` の失敗の説明に足す。 */
    private static string $lastNote = '';

    /**
     * ワーカーの起動時に、`PTEST_COLLECT_LIMITS`(`時間:割合` か `時間:割合:回数`)があれば、省く条件を
     * それにする。検査で省いた状態を作るための設定で、テストから見える環境には残さない。
     */
    public static function configure(string $limits): void
    {
        if (preg_match('/^(\d+):(\d+)(?::(\d+))?$/', $limits, $match) === 1) {
            self::$slowNs = (int) $match[1];
            self::$sharePercent = (int) $match[2];
            if (isset($match[3])) {
                self::$entry = max(1, (int) $match[3]);
            }
        }
    }

    /**
     * 境界の回収を省かないようにする。`#[Isolated]` のテスト用のプロセスで使う(テスト関数1つで終わるので、
     * 省いた回収を持ち越す先が無い)。
     */
    public static function neverSkip(): void
    {
        self::$entry = PHP_INT_MAX;
    }

    /** 回収を省いたテストがあり、まだ回収していないか。 */
    public static function pending(): bool
    {
        return self::$first !== null;
    }

    /**
     * テスト1件の開始時に呼ぶ。省いた状態なら、回収の回数を覚える(テストの中で、PHP の自動の回収か
     * テスト自身の回収が動いたかを `TestRun::record()` が見る。動いたら、前のテストのデストラクタが
     * そこで動いたかもしれない)。
     */
    public static function begin(): void
    {
        if (self::$first === null) {
            return;
        }
        Runtime::$deferred = self::describe();
        Runtime::$runs = \gc_status()['runs'];
    }

    /**
     * 組 `$case` の境界の回収。省いたら true、回収したら、決まった回数の中で終わったかを返す。
     *
     * @param \Closure(\Throwable): void $failed
     */
    public static function boundary(TestFunction $function, ?int $case, \Closure $failed): bool
    {
        $now = \hrtime(true);
        self::$since ??= $now;
        if (
            self::$slowRun >= self::$entry
            && self::$spent * 100 > ($now - self::$since) * self::$sharePercent
            && self::fewRoots()
            && (self::$first === null || \memory_get_usage() - self::$memory < self::MEMORY_GROWTH)
        ) {
            $name = $function->name($case);
            if (self::$first === null) {
                self::$first = $name;
                self::$memory = \memory_get_usage();
            }
            self::$latest = $name;
            self::$count++;
            self::$lastNote = '';
            return true;
        }
        if (self::$first !== null) {
            return self::collect($failed);
        }
        // ふだんの回収。多くのテストで通るので、関数を呼ばずにここで繰り返す
        self::$lastNote = '';
        for ($round = 0; $round < self::ROUNDS; $round++) {
            try {
                if (\gc_collect_cycles() === 0) {
                    if ($round === 0) {
                        self::slow(\hrtime(true) - $now);
                    } else {
                        self::$slowRun = 0;
                    }
                    return true;
                }
            } catch (\Throwable $error) {
                $failed($error);
            }
        }
        self::$slowRun = 0;
        return false;
    }

    /**
     * 可能性のある根が、省いてよいほど少ないか。`ROOTS_LIMIT` 未満で、自動の回収が動く数(`threshold`)
     * までに `ROOTS_MARGIN` 以上の余裕がある(次のテストの前の ptest 自身のコードで動かないように)。
     */
    private static function fewRoots(): bool
    {
        $status = \gc_status();
        return $status['roots'] < self::ROOTS_LIMIT && $status['roots'] + self::ROOTS_MARGIN < $status['threshold'];
    }

    /** 何も回収しなかった回収にかかった時間 `$ns` を、省くかどうかの判断に入れる。 */
    private static function slow(int $ns): void
    {
        if ($ns > self::$slowNs) {
            self::$spent += $ns;
            self::$slowRun++;
        } else {
            self::$slowRun = 0;
        }
    }

    /**
     * 回収を省いたテストがあれば、テストの後のエラーハンドラを戻した後で回収する(作り直すワーカーの最後の
     * テストと、組を実行しなかった結果)。warning は `$test` に数える。決まった回数の中で終わったかを返す。
     *
     * @param \Closure(\Throwable): void $failed
     */
    public static function late(TestRun $test, \Closure $failed): bool
    {
        if (self::$first === null) {
            return true;
        }
        \set_error_handler(Errors::inside($test), Errors::HANDLED);
        $done = self::collect($failed);
        \restore_error_handler();
        return $done;
    }

    /**
     * 省いた回収が残っている間に動かすテストの外のコードで、前のテストのデストラクタの失敗を受け止める
     * 入れ物(`Runtime::$test` に置く)。テストの外のコードを動かしていなければ null。
     */
    private static ?TestRun $sink = null;

    /** @var list<array<string, mixed>> 受け止めて、まだどの結果にも入れていない失敗。 */
    private static array $sunk = [];

    /** `outsideBegin()` の入れ子の深さ。 */
    private static int $outsideDepth = 0;

    /** テストの外のコードの前の、回収の回数と、省いた範囲の説明。 */
    private static int $outsideRuns = 0;
    private static string $outsideNote = '';

    /**
     * 省いている間、自動の回収が動くまでに残しておく根の数。自動の回収が ptest 自身のコード(指示の
     * 受け取りなど)の中で動くと、デストラクタの例外を受け止められないので、その手前で回収する。
     */
    private const ROOTS_MARGIN = 1000;

    /**
     * 省いた回収が残っている間に、テストの外のコード(テストファイルの読み込み、`#[CasesFrom]` の関数、
     * 組の値を作る処理、使わなかった組の値を捨てる処理)を動かす前に呼ぶ。そのコードの中で PHP の自動の
     * 回収が動くと、前のテストのデストラクタがそこで動く。その検証の失敗は受け止めて、このワーカーの次の
     * 結果に、省いた範囲の説明付きで入れる。warning は、今までどおりテストの外のものとして数える。自動の
     * 回収は止めない(止めると、テストの外のコードが大量の循環参照を作るとメモリ不足になる)。
     * テストの外のコードの後に `outsideEnd()` を呼ぶ。
     */
    public static function outsideBegin(): void
    {
        // 入れ子になる(`#[CasesFrom]` の関数の誤りの後に、組の値を捨てる)ので、一番外側だけで扱う
        if (self::$outsideDepth++ > 0 || self::$first === null) {
            return;
        }
        $sink = new TestRun();
        $sink->phase = Phase::Cleanup;
        $sink->releasing = true;
        $sink->outside = true;
        self::$sink = $sink;
        Runtime::$test = $sink;
        self::$outsideNote = self::describe();
        Runtime::$deferred = self::$outsideNote;
        Runtime::$runs = self::$outsideRuns = \gc_status()['runs'];
    }

    /**
     * テストの外のコードを止めた例外 `$error` が、受け止めた検証の失敗と同じものなら、受け止めた方を
     * 消す(呼び出し側が、その例外を読み込みの失敗かデータの準備の失敗として報告する)。
     */
    public static function forget(\Throwable $error): void
    {
        $sink = self::$sink;
        if ($sink === null || !$sink->isRecorded($error)) {
            return;
        }
        for ($i = \count($sink->failures) - 1; $i >= 0; $i--) {
            if (\str_starts_with((string) $sink->failures[$i]['message'], $error->getMessage())) {
                \array_splice($sink->failures, $i, 1);
                return;
            }
        }
    }

    /**
     * テストの外のコードが終わった。その間に回収が動いていたら、その間の失敗の説明に足す文を返す(前の
     * テストのデストラクタで起きたものかもしれない)。根が自動の回収の閾値に近ければ、ptest 自身のコードの
     * 中で自動の回収が動かないよう、ここで省いた回収を行う。
     */
    public static function outsideEnd(): string
    {
        if (--self::$outsideDepth > 0) {
            return '';
        }
        $sink = self::$sink;
        if ($sink === null) {
            return '';
        }
        $status = \gc_status();
        if ($status['roots'] + self::ROOTS_MARGIN >= $status['threshold']) {
            self::collect(static function (\Throwable $error) use ($sink): void {
                if (!$sink->isRecorded($error)) {
                    $sink->record(Runtime::exceptionFailure('cleanup', $error));
                }
            });
            $status = \gc_status();
        }
        $ran = $status['runs'] !== self::$outsideRuns;
        Runtime::$test = null;
        Runtime::$deferred = null;
        self::$sink = null;
        \array_push(self::$sunk, ...$sink->failures);
        return $ran ? self::$outsideNote : '';
    }

    /**
     * テストの外のコードで受け止めて、まだどの結果にも入れていない失敗を取り出す。
     *
     * @return list<array<string, mixed>>
     */
    public static function takeSunk(): array
    {
        $sunk = self::$sunk;
        self::$sunk = [];
        return $sunk;
    }

    /**
     * 回収を省いたテストが、どのテストの境界でも回収されないまま残っていたら、テストの外(`$when`)で
     * 回収する。ふつうは本体の `collect` の指示で回収するので、ここには来ない。デストラクタが例外を
     * 投げたり、warning を出したり、出力したりしたら、どのテストの結果にもならないので、標準エラー出力に
     * そのことを1行出す(出力はその後に続ける)。
     */
    public static function outside(string $when): void
    {
        if (self::$first === null) {
            return;
        }
        $range = self::range();
        $problems = [];
        \set_error_handler(static function (int $type, string $message) use (&$problems): bool {
            if (!(\error_reporting() & $type)) {
                return false;
            }
            $problems[] = $message;
            return true;
        }, Errors::HANDLED);
        \ob_start();
        $level = \ob_get_level();
        self::rounds(static function (\Throwable $error) use (&$problems): void {
            $problems[] = Trace::describe($error);
        }, \hrtime(true));
        $output = \ob_get_level() === $level ? (string) \ob_get_clean() : '';
        \restore_error_handler();
        Runtime::$deferred = null;
        self::$first = null;
        self::$count = 0;
        if ($problems === [] && $output === '') {
            return;
        }
        if ($output !== '') {
            $problems[] = '出力 ' . \strlen($output) . ' バイト(この行の後に続けます)';
        }
        \fwrite(STDERR, "ptest: {$range}で省いていた循環参照の回収を、テストの外({$when})で行ったところ、"
            . 'デストラクタの失敗か出力がありました。どのテストの結果にもなっていません: '
            . \implode('。', $problems) . "\n" . $output);
    }

    /** 直前の回収が、省いた範囲の後に行ったものなら、その説明。そうでなければ空。 */
    public static function note(): string
    {
        return self::$lastNote;
    }

    /**
     * 回収を省いたテストの後の回収。表に出た失敗の説明に、省いた範囲を足し、出力は前後に説明の行を
     * 付けて書く。
     *
     * @param \Closure(\Throwable): void $failed
     */
    private static function collect(\Closure $failed): bool
    {
        $range = self::range();
        $note = self::describe();
        Runtime::$deferred = $note;
        $done = Output::bracketed(
            static fn (): bool => self::rounds($failed, \hrtime(true)),
            "[ptest: 以下は、{$range}で省いていた循環参照の回収で動いたデストラクタの出力です。このテストか、それらのテストが残したオブジェクトのものかもしれません]\n",
            "\n[ptest: 以上が、省いていた回収で動いたデストラクタの出力です]\n",
        );
        Runtime::$deferred = null;
        self::$first = null;
        self::$count = 0;
        self::$lastNote = $note;
        return $done;
    }

    /** 回収を省いたテストの範囲。 */
    private static function range(): string
    {
        return self::$count === 1
            ? 'テスト ' . self::$first . ' の後'
            : 'テスト ' . self::$first . ' から ' . self::$latest . ' までの ' . self::$count . ' 件の後';
    }

    /** 回収を省いた後に表に出た失敗の説明に足す文。 */
    private static function describe(): string
    {
        return '(ptest は、' . self::range() . 'で、循環参照の回収を、時間がかかり何も回収しなかったので省いていました。'
            . 'これは、このテストか、それらのテストが残したオブジェクトのデストラクタで起きたものかもしれません)';
    }

    /**
     * 回収した数が 0 になるまで、最大 `ROUNDS` 回回収する。投げた回は、まだ回収するものがあるとみなす。
     * `$start` からの時間を、省くかどうかの判断に使う。
     *
     * @param \Closure(\Throwable): void $failed
     */
    private static function rounds(\Closure $failed, int $start): bool
    {
        $found = false;
        $done = false;
        for ($round = 0; $round < self::ROUNDS; $round++) {
            try {
                if (\gc_collect_cycles() === 0) {
                    $done = true;
                    break;
                }
            } catch (\Throwable $error) {
                $failed($error);
            }
            $found = true;
        }
        if ($found) {
            self::$slowRun = 0;
        } else {
            self::slow(\hrtime(true) - $start);
        }
        return $done;
    }
}

/** 本体が指示したテスト関数1つ。組があれば、組ごとに実行する。 */
final class TestFunction
{
    /** テストの境界で、循環参照の回収を繰り返す回数の上限。 */
    private const COLLECT_ROUNDS = Cycles::ROUNDS;

    /**
     * 組が失敗したら、同じテスト関数の残りの組を始めずに終わるか(`--fail-fast`)。本体に組ごとに確かめると、
     * 組1件ごとに往復が増えるので、ワーカーが自分で止まる。
     */
    public static bool $failFast = false;

    /**
     * 結果に、そのテスト(前準備、本体、片付け)が実行した mutant の演算子の番号を入れるか(`ptest mutate` の
     * 単独での実行の子)。区間は通過記録と同じにする。
     */
    public static bool $operators = false;

    /**
     * 結果に、そのテスト(前準備、本体、片付け)の間に、有効な mutant の演算子が実行された回数を入れるか
     * (`ptest mutate` のファイル単位の子)。区間は通過記録と同じにする。
     */
    public static bool $executed = false;

    /** 最後に送った組の結果が、失敗だったか。 */
    private bool $failed = false;

    /** 送った結果の数と、そのどれかが失敗だったか。 */
    private int $sent = 0;
    private bool $anyFailed = false;

    private string $function;
    /** @var list<string> */
    private array $beforeEach;
    private ?string $throws;
    /** @var array<string, mixed> */
    private array $cases;
    /** @var list<string> 組の `[キー]` の中身。分かっていれば。 */
    private array $labels = [];

    /** @param array<string, mixed> $message */
    public function __construct(array $message)
    {
        $this->function = (string) $message['function'];
        $this->beforeEach = array_values(array_map('strval', $message['before_each']));
        $this->throws = $message['throws'] === null ? null : (string) $message['throws'];
        $this->cases = $message['cases'];
    }

    /**
     * テスト関数を実行し、結果を送る。テストの境界で ptest の仕組みを元どおりにできず、作り直しを
     * 求める結果を送ったら、残りの組を実行せずに false を返す。
     */
    public function run(Channel $channel): bool
    {
        if (!function_exists($this->function)) {
            $channel->send(['type' => 'mismatch', 'message' => "テスト関数 {$this->function} が宣言されていません"]);
            return true;
        }
        switch ($this->cases['kind']) {
            case 'none':
                $arguments = [];
                return $this->runCase($channel, null, $arguments);
            case 'listed':
                return $this->runListed($channel);
            case 'from':
                return $this->runFrom($channel);
            case 'again':
                return $this->runAgain($channel);
            case 'provide':
                return $this->runProvide($channel);
            case 'pick':
                return $this->runPick($channel);
        }
        return true;
    }

    /**
     * 組 `$case` を実行して結果を送る。このワーカーで続けられれば true を返す。
     *
     * @param list<mixed> $arguments
     */
    private function runCase(Channel $channel, ?int $case, array &$arguments): bool
    {
        $outcome = $this->execute($arguments, $case);
        $result = $this->result($case, $outcome);
        $this->failed = $result['failures'] !== [];
        $this->sent++;
        $this->anyFailed = $this->anyFailed || $this->failed;
        $channel->send($result);
        return !$outcome['restart'];
    }

    /** 結果を1つ以上返し、どれも成功だったか(テストの外の失敗で、結果を返さずに終わったものを除く)。 */
    public function passed(): bool
    {
        return $this->sent > 0 && !$this->anyFailed;
    }

    /** `--fail-fast` で、失敗した組の後の組を始めないところか。 */
    private function stopsAfterFailure(): bool
    {
        return self::$failFast && $this->failed;
    }

    private function runListed(Channel $channel): bool
    {
        /** @var list<string> $labels */
        $labels = array_values($this->cases['labels']);
        $this->labels = $labels;
        $selected = array_values($this->cases['selected']);
        Output::received();
        Cycles::outsideBegin();
        try {
            $attributes = (new \ReflectionFunction($this->function))->getAttributes(\Ptest\Cases::class);
            $cases = $attributes[0]->newInstance()->cases;
            Cycles::outsideEnd();
        } catch (\Throwable $error) {
            // 組の値を作れなかった。対象の組を1件ずつ、データの準備の失敗にする
            Cycles::forget($error);
            $failure = Runtime::exceptionFailure('data', $error);
            $failure['message'] = '#[Cases] の組の値を作れません: ' . $failure['message'] . Cycles::outsideEnd();
            foreach ($selected as $index) {
                $this->sendUnrun($channel, $index, $failure, 0);
            }
            return true;
        }
        $rows = array_values($cases);
        $matches = self::labels($cases) === $labels;
        unset($cases);
        if (!$matches) {
            $channel->send([
                'type' => 'mismatch',
                'message' => "{$this->function} の #[Cases] の組のキーが、本体がソースから読んだものと違います",
            ]);
            return true;
        }
        foreach ($selected as $index) {
            $arguments = self::take($rows, $index);
            if (!$this->runCase($channel, $index, $arguments)) {
                return false;
            }
            if ($this->stopsAfterFailure()) {
                break;
            }
        }
        // 選ばれなかった組
        self::discardUnused(static function () use (&$rows): void {
            $rows = [];
        });
        return true;
    }

    private function runFrom(Channel $channel): bool
    {
        $start = hrtime(true);
        Output::received();
        $cases = $this->provide((string) $this->cases['function']);
        if (!$this->settled($channel)) {
            return true;
        }
        if (isset($cases['failure'])) {
            $this->sendUnrun($channel, null, $cases['failure'], hrtime(true) - $start);
            return true;
        }
        $channel->send(['type' => 'cases', 'labels' => $cases['labels']]);
        $this->labels = $cases['labels'];
        $rows = $cases['rows'];
        unset($cases);
        return $this->runRows($channel, $rows);
    }

    /**
     * 組の途中でワーカーが作り直された `#[CasesFrom]` のテストの続き。関数を呼び直し、組のキーの並びが
     * 前と同じなら、組の一覧を返して、残りの組だけを実行する。違うか、呼び直しが失敗したら、残りの組を
     * データの準備の失敗にする。
     */
    private function runAgain(Channel $channel): bool
    {
        /** @var list<string> $labels */
        $labels = array_values(array_map('strval', $this->cases['labels']));
        /** @var list<int> $remaining */
        $remaining = array_values(array_map('intval', $this->cases['remaining']));
        Output::received();
        $cases = $this->provide((string) $this->cases['function']);
        if (!$this->settled($channel)) {
            return true;
        }
        if (isset($cases['failure'])) {
            $failure = $cases['failure'];
            $failure['message'] = 'ワーカーを作り直した後の #[CasesFrom] の関数の呼び直しが失敗しました: ' . $failure['message'];
        } elseif ($cases['labels'] !== $labels) {
            $failure = [
                'kind' => 'data',
                'message' => 'ワーカーを作り直した後に呼び直した #[CasesFrom] の関数が、前と違うキーの並びの組を返しました',
            ] + $cases['place'];
        } else {
            $failure = null;
        }
        if ($failure !== null) {
            self::discardUnused(static function () use (&$cases): void {
                $cases = null;
            });
            foreach ($remaining as $index) {
                $this->sendUnrun($channel, $index, $failure, 0);
            }
            return true;
        }
        $channel->send(['type' => 'cases', 'labels' => $labels]);
        $this->labels = $labels;
        $rows = $cases['rows'];
        unset($cases);
        // 前のワーカーで結果を返した組の値は、テストの引数にならない
        foreach (array_diff(array_keys($rows), $remaining) as $index) {
            self::discardUnused(static function () use (&$rows, $index): void {
                unset($rows[$index]);
            });
        }
        return $this->runRows($channel, $rows);
    }

    /**
     * `ptest mutate` の、組の一覧を得るための子: `#[CasesFrom]` の関数を呼び、組の一覧を返す。テストは
     * 実行しない。呼び出しが失敗したら、`ptest run` と同じくデータの準備の失敗を返す。
     */
    private function runProvide(Channel $channel): bool
    {
        $start = hrtime(true);
        Output::received();
        $cases = $this->provide((string) $this->cases['function']);
        if (!$this->settled($channel)) {
            return true;
        }
        if (isset($cases['failure'])) {
            $this->sendUnrun($channel, null, $cases['failure'], hrtime(true) - $start);
            return true;
        }
        $channel->send(['type' => 'cases', 'labels' => $cases['labels']]);
        self::discardUnused(static function () use (&$cases): void {
            $cases = null;
        });
        return true;
    }

    /**
     * `ptest mutate` の、組1つを実行する子: `#[CasesFrom]` の関数をもう1回呼び、組 `case` だけを実行する。
     * 組のキーの並びが、組の一覧を得た子と違うか、呼び出しが失敗したら、その組をデータの準備の失敗にする。
     */
    private function runPick(Channel $channel): bool
    {
        /** @var list<string> $labels */
        $labels = array_values(array_map('strval', $this->cases['labels']));
        $case = (int) $this->cases['case'];
        $this->labels = $labels;
        Output::received();
        $cases = $this->provide((string) $this->cases['function']);
        if (!$this->settled($channel)) {
            return true;
        }
        if (isset($cases['failure'])) {
            $this->sendUnrun($channel, $case, $cases['failure'], 0);
            return true;
        }
        if ($cases['labels'] !== $labels) {
            $failure = [
                'kind' => 'data',
                'message' => '#[CasesFrom] の関数が、組の一覧を得たときと違うキーの並びの組を返しました',
            ] + $cases['place'];
            self::discardUnused(static function () use (&$cases): void {
                $cases = null;
            });
            $this->sendUnrun($channel, $case, $failure, 0);
            return true;
        }
        $rows = $cases['rows'];
        unset($cases);
        foreach (array_keys($rows) as $index) {
            if ($index !== $case) {
                self::discardUnused(static function () use (&$rows, $index): void {
                    unset($rows[$index]);
                });
            }
        }
        return $this->runRows($channel, $rows);
    }

    /**
     * `#[CasesFrom]` の組を順に実行する。要素の数がテスト関数の引数に合わない組は、実行せずに
     * データの準備の失敗にする。
     *
     * @param array<int, array<array-key, mixed>> $rows
     */
    private function runRows(Channel $channel, array &$rows): bool
    {
        $reflection = new \ReflectionFunction($this->function);
        foreach (array_keys($rows) as $index) {
            $count = count($rows[$index]);
            $tooFew = $count < $reflection->getNumberOfRequiredParameters();
            $tooMany = !$reflection->isVariadic() && $count > $reflection->getNumberOfParameters();
            if ($tooFew || $tooMany) {
                // 場所は、組を受け取るテスト関数
                $failure = [
                    'kind' => 'data',
                    'message' => "組の要素の数({$count})が、テスト関数の引数(必須 "
                        . $reflection->getNumberOfRequiredParameters() . '、全部で '
                        . $reflection->getNumberOfParameters() . ')に合いません',
                    'file' => (string) $reflection->getFileName(),
                    'line' => (int) $reflection->getStartLine(),
                ];
                self::discardUnused(static function () use (&$rows, $index): void {
                    unset($rows[$index]);
                });
                $this->sendUnrun($channel, $index, $failure, 0);
                if (self::$failFast) {
                    break;
                }
                continue;
            }
            $arguments = self::take($rows, $index);
            if (!$this->runCase($channel, $index, $arguments)) {
                return false;
            }
            if ($this->stopsAfterFailure()) {
                break;
            }
        }
        // 始めなかった組の値
        if ($rows !== []) {
            self::discardUnused(static function () use (&$rows): void {
                $rows = [];
            });
        }
        return true;
    }

    /** 組 `$case` のテストの ID。 */
    public function name(?int $case): string
    {
        return $case === null ? $this->function : "{$this->function}[" . ($this->labels[$case] ?? (string) $case) . ']';
    }

    /**
     * 組 `$index` の値を、組の並びから取り出して返す。テストに渡した値を、ptest がそのテストの片付けの
     * 後まで持ち続けないようにする。
     *
     * @param array<int, array<array-key, mixed>> $rows
     * @return list<mixed>
     */
    private static function take(array &$rows, int $index): array
    {
        $row = $rows[$index];
        unset($rows[$index]);
        return array_values($row);
    }

    /**
     * `#[CasesFrom]` の関数を呼んで、組を全て読み切る。テストの外として扱う。`place` は、組を返した関数の場所。
     *
     * @return array{labels: list<string>, rows: list<array<array-key, mixed>>, place: array{file: string, line: int}}|array{failure: array<string, mixed>}
     */
    private function provide(string $name): array
    {
        Cycles::outsideBegin();
        $cases = $this->provideRows($name);
        $note = Cycles::outsideEnd();
        if ($note !== '' && isset($cases['failure'])) {
            $cases['failure']['message'] .= $note;
        }
        return $cases;
    }

    /**
     * `provide()` の中身。
     *
     * @return array{labels: list<string>, rows: list<array<array-key, mixed>>, place: array{file: string, line: int}}|array{failure: array<string, mixed>}
     */
    private function provideRows(string $name): array
    {
        $namespace = str_contains($this->function, '\\') ? substr($this->function, 0, strrpos($this->function, '\\')) : '';
        $candidates = $namespace !== '' && !str_starts_with($name, '\\') ? ["{$namespace}\\{$name}"] : [];
        $candidates[] = ltrim($name, '\\');
        $provider = null;
        foreach ($candidates as $candidate) {
            if (function_exists($candidate)) {
                $provider = $candidate;
                break;
            }
        }
        if ($provider === null) {
            return ['failure' => ['kind' => 'data', 'message' => "#[CasesFrom] の関数 {$name} が見つかりません"]];
        }
        // 組の誤りの場所は、組を返した関数
        $function = new \ReflectionFunction($provider);
        $fail = static fn (string $message): array => ['failure' => [
            'kind' => 'data',
            'message' => $message,
            'file' => (string) $function->getFileName(),
            'line' => (int) $function->getStartLine(),
        ]];
        $labels = [];
        $rows = [];
        $seen = [];
        $failure = null;
        try {
            $data = $provider();
            if (!is_array($data) && !$data instanceof \Traversable) {
                $failure = $fail("#[CasesFrom] の関数 {$provider} が、配列でも繰り返せるものでもない値(" . get_debug_type($data) . ')を返しました');
            } else {
                $position = 0;
                foreach ($data as $key => $row) {
                    if (!is_array($row)) {
                        $failure = $fail("#[CasesFrom] の関数 {$provider} の組 {$position} が配列ではありません(" . get_debug_type($row) . ')');
                        break;
                    }
                    // 文字列のキーと並びの位置は、どちらも ID の [キー] になるので、まとめて重複を調べる
                    $label = is_string($key) ? $key : (string) $position;
                    if (isset($seen[$label])) {
                        $failure = $fail("#[CasesFrom] の関数 {$provider} が、同じキー {$label} の組を2回返しました");
                        break;
                    }
                    $seen[$label] = true;
                    $labels[] = $label;
                    $rows[] = $row;
                    $position++;
                }
            }
        } catch (\Throwable $error) {
            Cycles::forget($error);
            $failure = Runtime::exceptionFailure('data', $error);
            $failure['message'] = "#[CasesFrom] の関数 {$provider} が例外を投げました: " . $failure['message'];
            $failure = ['failure' => $failure];
        }
        if ($failure !== null) {
            // 誤りより前に読んだ組と、関数が返した値は、テストの引数にならない。1つが投げても残りを捨てる
            self::discardUnused(static function () use (&$row): void {
                $row = null;
            });
            self::discardUnused(static function () use (&$data): void {
                $data = null;
            });
            self::discardUnused(static function () use (&$rows): void {
                $rows = [];
            });
            self::discardUnused(static function () use (&$error): void {
                $error = null;
            });
            return $failure;
        }
        if ($rows === []) {
            return $fail("#[CasesFrom] の関数 {$provider} が組を1つも返しませんでした");
        }
        $place = ['file' => (string) $function->getFileName(), 'line' => (int) $function->getStartLine()];
        return ['labels' => $labels, 'rows' => $rows, 'place' => $place];
    }

    /**
     * 組ごとの ID の `[キー]` の中身。文字列のキーはそのまま、それ以外は並びの位置。
     *
     * @param array<array-key, mixed> $cases
     * @return list<string>
     */
    private static function labels(array $cases): array
    {
        $labels = [];
        $position = 0;
        foreach ($cases as $key => $_) {
            $labels[] = is_string($key) ? $key : (string) $position;
            $position++;
        }
        return $labels;
    }

    /**
     * @param array{failures: list<array<string, mixed>>, duration_ns: int, restart: bool, handler: ?string, hits?: true, operators?: list<int>, executed?: int} $outcome
     * @return array<string, mixed>
     */
    private function result(?int $case, array $outcome): array
    {
        $result = [
            'type' => 'result',
            'case' => $case,
            // テストの外のコードで受け止めた、前のテストのデストラクタの失敗を先に入れる
            'failures' => [...Cycles::takeSunk(), ...$outcome['failures']],
            'duration_ns' => $outcome['duration_ns'],
            'restart' => $outcome['restart'],
            'handler' => $outcome['handler'],
        ];
        if (Cycles::pending()) {
            $result['deferred'] = true;
        }
        if (isset($outcome['operators'])) {
            $result['operators'] = $outcome['operators'];
        }
        if (isset($outcome['executed'])) {
            $result['executed'] = $outcome['executed'];
        }
        if (isset($outcome['hits'])) {
            $result['hits'] = $outcome['hits'];
        }
        return $result;
    }

    /**
     * テストを実行せずに、組 `$case` の失敗の結果を送る。本体は結果ごとに区切りの対を読むので、
     * 空の出力の区切りを書いてから送る。
     *
     * @param array<string, mixed> $failure
     */
    private function sendUnrun(Channel $channel, ?int $case, array $failure, int $durationNs): void
    {
        Output::none();
        $this->sent++;
        $this->anyFailed = true;
        $channel->send($this->result($case, ['failures' => [$failure], 'duration_ns' => $durationNs, 'restart' => false, 'handler' => null]));
    }

    /**
     * 本体の `collect` の指示: ワーカーに次のファイルが無いので、回収を省いたテストがあれば回収する。
     * 本体は、この結果の失敗と出力を、そのワーカーの最後のテストの結果に足す。デストラクタは、テストの
     * 片付けの区間と同じく扱う。`ptest mutate` のファイル単位の子は、最後のテストの後に、返事の種類
     * `collected` で使う。
     */
    public static function collectPending(Channel $channel, string $type = 'result'): void
    {
        if (Worker::$coverage) {
            Hits::clear();
        }
        Output::begin();
        $test = Runtime::begin();
        $test->phase = Phase::Cleanup;
        $test->releasing = true;
        Cycles::begin();
        $done = Cycles::late($test, static function (\Throwable $error) use ($test): void {
            self::caught($test, $error);
        });
        Runtime::end();
        if (!$done) {
            $test->record(['kind' => 'harness', 'message' => self::harnessMessage([self::unfinished()])]);
        }
        Output::finish();
        $channel->send([
            'type' => $type,
            'case' => null,
            'failures' => [...Cycles::takeSunk(), ...$test->failures],
            'duration_ns' => 0,
            'restart' => !$done,
            'handler' => null,
            // `--coverage` なら、送るときに通過記録を取り出す
            'hits' => Worker::$coverage ? true : '',
        ]);
    }

    /** 回収が決まった回数の中で終わらなかったことの説明。 */
    private static function unfinished(): string
    {
        return '循環参照の回収が ' . self::COLLECT_ROUNDS . ' 回で終わりませんでした(デストラクタが、'
            . '回収のたびに新しい循環参照を作っていないかを確認してください)' . Cycles::note();
    }

    /** @param list<string> $problems */
    private static function harnessMessage(array $problems): string
    {
        return 'テストが、ptest の仕組みを元どおりにできない状態を残したので、php ワーカーを'
            . '作り直しました: ' . implode('。', $problems);
    }

    /**
     * `#[CasesFrom]` の関数が残した出力バッファを閉じる。閉じられなければ、続けられないことを本体に
     * 知らせて、false を返す。
     */
    private function settled(Channel $channel): bool
    {
        $left = Output::settle();
        if ($left === null) {
            return true;
        }
        $channel->send(['type' => 'unrecoverable', 'message' => "#[CasesFrom] の関数が、{$left}"]);
        return false;
    }

    /**
     * テスト1件を、前準備、本体、片付けの順に実行する。
     *
     * テストの状態(入れ物、片付けのクロージャ、組の値、投げられた例外)は、片付けの区間の中で捨てる。
     * デストラクタの warning と出力はそのテストのものになり、デストラクタが投げた例外は片付けの失敗に
     * なる。組の値は参照で受け取り、ここで捨てる(値で受け取ると、Xdebug などが引数として持ち続ける)。
     * 循環参照で残ったオブジェクトは、その後に回収する(`Cycles`)。static 変数などが持ち続ける
     * オブジェクトのデストラクタは、いつ動くか保証しない。
     *
     * 出力は、開始の区切りと終わりの区切りの間に、ワーカーの標準出力に書かれる。
     *
     * @param list<mixed> $arguments
     * @return array{failures: list<array<string, mixed>>, duration_ns: int, restart: bool, handler: ?string, hits?: true, operators?: list<int>, executed?: int}
     */
    private function execute(array &$arguments, ?int $case): array
    {
        if (Worker::$coverage) {
            // テストの外(テストファイルの読み込み、組の値を作る処理など)で通った行は、どのテストにも入れない
            Hits::clear();
        }
        if (self::$operators) {
            // テストの外で実行した演算子は、どのテストにも入れない
            Coverage::operators();
        }
        if (self::$executed) {
            Coverage::executed();
        }
        Output::begin();
        $start = hrtime(true);
        $test = Runtime::begin();
        Cycles::begin();
        $reporting = error_reporting();
        Errors::begin($test);

        $test->phase = Phase::Setup;
        $setupPassed = true;
        $thrown = null;
        foreach ($this->beforeEach as $function) {
            try {
                $function();
            } catch (\Throwable $thrown) {
                Worker::leaveIfForked();
                Errors::ensure();
                if (!$test->isRecorded($thrown)) {
                    $test->record(Runtime::exceptionFailure('setup', $thrown));
                }
                $setupPassed = false;
                break;
            }
            Worker::leaveIfForked();
            Errors::ensure();
        }

        if ($setupPassed) {
            $test->phase = Phase::Body;
            try {
                ($this->function)(...$arguments);
            } catch (\Throwable $thrown) {
            }
            Worker::leaveIfForked();
            $this->judgeBody($test, $thrown);
        }

        $test->phase = Phase::Cleanup;
        while ($test->cleanups !== []) {
            // 片付けのクロージャは、呼んだ後にここで捨てる
            self::inCleanup($test, static function () use ($test): void {
                $cleanup = array_pop($test->cleanups);
                $cleanup();
            });
        }
        // ここからは捨てるだけにする。この後のデストラクタが登録した片付けは実行されず、作った入れ物は捨てられないので、
        // cleanup() と context() は受け付けない
        $test->releasing = true;
        self::inCleanup($test, static function () use ($test): void {
            $test->contexts = [];
        });
        self::inCleanup($test, static function () use (&$arguments): void {
            $arguments = [];
        });
        self::inCleanup($test, static function () use (&$thrown): void {
            $thrown = null;
        });

        // テストが残したバッファのコールバックとエラーハンドラも、片付けの区間の中で捨てる
        $release = static function (\Closure $step) use ($test): void {
            self::inCleanup($test, $step);
        };
        $failed = static function (\Throwable $error) use ($test): void {
            self::caught($test, $error);
        };
        Output::end($release);
        Errors::end($failed);
        error_reporting($reporting);
        $problems = [];
        $collected = Cycles::boundary($this, $case, $failed);
        $handler = Errors::finish($failed);
        if (!$collected) {
            $problems[] = self::unfinished();
        }
        array_push($problems, ...Output::restored());
        if (($problems !== [] || $handler !== null) && !Cycles::late($test, $failed)) {
            // ワーカーを作り直すので、回収を省いたテストがあれば、ここで回収する
            $problems[] = self::unfinished();
        }
        Runtime::end();

        if ($problems === [] && $setupPassed && $this->throws === null && $test->assertions === 0 && $test->failures === []) {
            $test->record(['kind' => 'no_assertion', 'message' => '検証の関数を1回も呼ばずに終わりました']);
        }
        if ($problems !== []) {
            $test->record(['kind' => 'harness', 'message' => self::harnessMessage($problems)]);
        }
        $duration = hrtime(true) - $start;
        Output::finish();
        $outcome = ['failures' => $test->failures, 'duration_ns' => $duration, 'restart' => $problems !== [] || $handler !== null, 'handler' => $handler];
        if (Worker::$coverage) {
            // 通過記録は、結果を送るときに取り出す(間でテストのコードは動かない)
            $outcome['hits'] = true;
        }
        if (self::$operators) {
            $outcome['operators'] = Coverage::operators();
        }
        if (self::$executed) {
            $outcome['executed'] = Coverage::executed();
        }
        return $outcome;
    }

    /**
     * 境界で投げられた例外を、片付けの失敗にする(検証の関数が記録したものは二重に数えない)。例外も
     * 片付けの区間で捨てる。
     */
    private static function caught(TestRun $test, \Throwable $error): void
    {
        Worker::leaveIfForked();
        if (!$test->isRecorded($error)) {
            $test->record(Runtime::exceptionFailure('cleanup', $error));
        }
        self::inCleanup($test, static function () use (&$error): void {
            $error = null;
        });
    }

    /**
     * 片付けの区間で `$step` を実行し、投げられた例外を片付けの失敗にする。その例外もここで捨てる
     * (例外が持つオブジェクトのデストラクタが、さらに投げることがある)。捨てるたびに投げられる場合は、
     * 上限の回数で諦める。
     */
    private static function inCleanup(TestRun $test, \Closure $step): void
    {
        Errors::ensure();
        self::guarded($step, static function (\Throwable $error) use ($test): void {
            if (!$test->isRecorded($error)) {
                $test->record(Runtime::exceptionFailure('cleanup', $error));
            }
        });
    }

    /**
     * テストの引数にならなかった組の値を捨てる `$step` を、テストの外で実行する。デストラクタが投げた
     * 例外は、テストの外の出来事として標準エラー出力に出して、続ける。
     */
    private static function discardUnused(\Closure $step): void
    {
        Cycles::outsideBegin();
        self::guarded($step, static function (\Throwable $error): void {
            fwrite(STDERR, 'ptest: テストの引数にならなかった組の値を捨てるときに、例外が投げられました: ' . Trace::describe($error) . "\n");
        });
        Cycles::outsideEnd();
    }

    /**
     * `$step` を実行し、投げられた例外を `$report` に渡す。その例外もここで捨て、捨てるときに投げられた
     * 例外も同じく扱う。捨てるたびに投げられる場合は、上限の回数で諦める。
     *
     * @param \Closure(\Throwable): void $report
     */
    private static function guarded(\Closure $step, \Closure $report): void
    {
        $caught = self::attempt($step, $report);
        for ($round = 0; $caught !== null && $round < 100; $round++) {
            $caught = self::attempt(static function () use (&$caught): void {
                $caught = null;
            }, $report);
        }
    }

    /**
     * `$step` を実行し、投げられた例外を `$report` に渡して返す。
     *
     * @param \Closure(\Throwable): void $report
     */
    private static function attempt(\Closure $step, \Closure $report): ?\Throwable
    {
        try {
            $step();
        } catch (\Throwable $error) {
            Worker::leaveIfForked();
            $report($error);
            return $error;
        }
        Worker::leaveIfForked();
        return null;
    }

    private function judgeBody(TestRun $test, ?\Throwable $thrown): void
    {
        if ($thrown !== null && $test->isRecorded($thrown)) {
            return;
        }
        if ($this->throws === null) {
            if ($thrown !== null) {
                $test->record(Runtime::exceptionFailure('exception', $thrown));
            }
            return;
        }
        // #[Throws] のテストで検証が失敗していれば、検証の失敗だけを記録する
        foreach ($test->failures as $failure) {
            if ($failure['kind'] === 'assertion') {
                return;
            }
        }
        if ($thrown === null) {
            $test->record(['kind' => 'exception', 'message' => "#[Throws] の {$this->throws} を期待しましたが、何も投げられませんでした"]);
        } elseif (!$thrown instanceof $this->throws) {
            $failure = Runtime::exceptionFailure('exception', $thrown);
            $failure['message'] = "#[Throws] の {$this->throws} を期待しましたが、別の例外が投げられました: " . $failure['message'];
            $test->record($failure);
        }
    }
}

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
            fwrite(STDERR, "ptest: 標準出力を複製できません\n");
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
                return "閉じられない出力バッファ({$status['name']})を開いたまま残しました";
            }
            ob_end_flush();
            if (ob_get_level() >= $level) {
                return "出力バッファ({$status['name']})を開いたまま残し、閉じられませんでした";
            }
        }
        return self::relayOnTop() ? null : '出力バッファを数多く開いたまま残し、閉じきれませんでした';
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
            $problems[] = 'テストの開始前より深い出力バッファが残っています(閉じられないバッファを開いたままにしていないかを確認してください)';
        }
        // fd 1 は STDOUT が持つ(php の CLI は、STDOUT を fd 1 のまま開く)。テストが STDOUT を閉じると fd 1 も
        // 閉じ、その後に開いたファイルが fd 1 になる。STDOUT が開いている間は、fd 1 の出力先を直接見る
        $stat = \is_resource(STDOUT) ? \fstat(STDOUT) : false;
        if ($stat === false || $stat['dev'] !== self::$device || $stat['ino'] !== self::$inode) {
            $problems[] = 'ワーカーの標準出力が、起動時と同じ出力先ではなくなりました(STDOUT を閉じていないかを確認してください)';
        }
        if (\headers_sent()) {
            $problems[] = 'PHP が「ヘッダーは送信済み」の状態になりました(ptest の出力バッファを閉じた後に出力していないかを確認してください)';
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

    /** テスト1件を終えた。終わりの区切りを書く。 */
    public static function finish(): void
    {
        self::$unread = 0;
        fwrite(self::$out, self::$end);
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
