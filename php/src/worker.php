<?php

declare(strict_types=1);

// php ワーカーの処理: 本体とのやり取り、エラーハンドラ、テスト1件の実行。

namespace Ptest\Internal;

/** 本体との接続。メッセージは、長さ(4バイト、ビッグエンディアン)と serialize() した内容。 */
final class Channel
{
    /** @param resource $socket */
    private function __construct(private $socket, private int $pid)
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

    public static function open(string $address, string $token): self
    {
        $socket = @stream_socket_client("tcp://{$address}", $code, $message, 30);
        if ($socket === false) {
            fwrite(STDERR, "ptest: 本体に接続できません({$address}: {$message})\n");
            exit(70);
        }
        stream_set_blocking($socket, true);
        stream_set_timeout($socket, 86400 * 365);
        $channel = new self($socket, getmypid());
        $channel->send(['type' => 'hello', 'token' => $token, 'pid' => getmypid()]);
        return $channel;
    }

    /** @param array<string, mixed> $message */
    public function send(array $message): void
    {
        $this->leaveIfForked();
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
    }

    /** @return array<string, mixed> */
    public function receive(): array
    {
        $this->leaveIfForked();
        $length = unpack('N', $this->read(4))[1];
        $message = unserialize($this->read($length), ['allowed_classes' => false]);
        if (!is_array($message)) {
            fwrite(STDERR, "ptest: 本体から読めないメッセージが届きました\n");
            exit(70);
        }
        return $message;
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

    /** テストの外で使うハンドラ。`outside()` が作る。 */
    private static ?\Closure $outside = null;

    /**
     * テストの外で使うハンドラ。warning と deprecation を数えて本体に知らせる。テストが ptest のハンドラを
     * 外してこのハンドラが受け取った場合は、テストの中のものとして扱う。
     */
    public static function outside(): \Closure
    {
        return self::$outside ??= static function (int $type, string $message, string $file = '', int $line = 0): bool {
            return self::handle(Runtime::$test, $type, $message, $file, $line);
        };
    }

    /**
     * テストが ptest のハンドラを外して、テストの開始前のハンドラ `$before` に戻したかを調べる。それが
     * 準備ファイルなどの ptest のものでないハンドラなら、その後の warning を ptest は受け取れないので、
     * テストの warning として知らせる。
     */
    public static function checkRemoved(TestRun $test, ?callable $before): void
    {
        if (get_error_handler() !== $before || $before === self::$outside) {
            return;
        }
        $text = 'ptest のエラーハンドラがテストの中で外され、テストの開始前のハンドラに戻ったため、'
            . 'その後の warning を検出できません';
        if (self::$failOnWarning) {
            $test->record(['kind' => 'warning', 'message' => $text]);
        } else {
            Worker::notice('warning', $text, '', 0, true);
        }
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
        if ($type === E_NOTICE && str_contains($message, Output::HANDLER)) {
            Output::closeRefused();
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

    /** `$handler` が今のハンドラになるまで、テストの中で積まれたハンドラを外す。 */
    public static function restore(?callable $handler): void
    {
        for ($i = 0; $i < 10000 && get_error_handler() !== $handler; $i++) {
            if (get_error_handler() === null) {
                // テストが外しすぎた。元のハンドラを付け直す
                set_error_handler($handler);
                return;
            }
            restore_error_handler();
        }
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

    public static function connect(): void
    {
        $address = (string) getenv('PTEST_CONNECT');
        $token = (string) getenv('PTEST_TOKEN');
        // テストから見える環境に、やり取りの情報を残さない
        foreach (['PTEST_CONNECT', 'PTEST_TOKEN'] as $name) {
            putenv($name);
            unset($_ENV[$name], $_SERVER[$name]);
        }
        self::$channel = Channel::open($address, $token);
        set_error_handler(Errors::outside(), Errors::HANDLED);
        Output::start();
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
                    if ($message['bootstrap'] === null) {
                        self::$channel->send(['type' => 'ready']);
                        break;
                    }
                    self::$loadingBootstrap = true;
                    self::$file = (string) $message['bootstrap'];
                    return true;
                case 'load':
                    self::$loadingBootstrap = false;
                    self::$file = (string) $message['file'];
                    return true;
                case 'run':
                    (new TestFunction($message))->run(self::$channel);
                    self::$channel->send(['type' => 'done']);
                    break;
                case 'quit':
                    return false;
                default:
                    fwrite(STDERR, "ptest: 知らない指示 {$message['type']} が届きました\n");
                    exit(70);
            }
        }
    }

    public static function fileLoaded(): void
    {
        self::$channel->send(['type' => self::$loadingBootstrap ? 'ready' : 'loaded']);
    }

    public static function fileFailed(\Throwable $error): void
    {
        self::$channel->send([
            'type' => 'load_failed',
            'message' => Trace::describe($error) . ' (' . $error->getFile() . ':' . $error->getLine() . ')',
        ]);
    }
}

/** 本体が指示したテスト関数1つ。組があれば、組ごとに実行する。 */
final class TestFunction
{
    private string $function;
    /** @var list<string> */
    private array $beforeEach;
    private ?string $throws;
    /** @var array<string, mixed> */
    private array $cases;

    /** @param array<string, mixed> $message */
    public function __construct(array $message)
    {
        $this->function = (string) $message['function'];
        $this->beforeEach = array_values(array_map('strval', $message['before_each']));
        $this->throws = $message['throws'] === null ? null : (string) $message['throws'];
        $this->cases = $message['cases'];
    }

    public function run(Channel $channel): void
    {
        if (!function_exists($this->function)) {
            $channel->send(['type' => 'mismatch', 'message' => "テスト関数 {$this->function} が宣言されていません"]);
            return;
        }
        switch ($this->cases['kind']) {
            case 'none':
                $channel->send($this->result(null, $this->execute([])));
                return;
            case 'listed':
                $this->runListed($channel);
                return;
            case 'from':
                $this->runFrom($channel);
                return;
        }
    }

    private function runListed(Channel $channel): void
    {
        /** @var list<string> $labels */
        $labels = array_values($this->cases['labels']);
        $selected = array_values($this->cases['selected']);
        try {
            $attributes = (new \ReflectionFunction($this->function))->getAttributes(\Ptest\Cases::class);
            $cases = $attributes[0]->newInstance()->cases;
        } catch (\Throwable $error) {
            // 組の値を作れなかった。対象の組を1件ずつ、データの準備の失敗にする
            $failure = Runtime::exceptionFailure('data', $error);
            $failure['message'] = '#[Cases] の組の値を作れません: ' . $failure['message'];
            foreach ($selected as $index) {
                $channel->send($this->result($index, ['failures' => [$failure], 'duration_ns' => 0, 'output' => '']));
            }
            return;
        }
        $rows = array_values($cases);
        if (self::labels($cases) !== $labels) {
            $channel->send([
                'type' => 'mismatch',
                'message' => "{$this->function} の #[Cases] の組のキーが、本体がソースから読んだものと違います",
            ]);
            return;
        }
        foreach ($selected as $index) {
            $channel->send($this->result($index, $this->execute(array_values($rows[$index]))));
        }
    }

    private function runFrom(Channel $channel): void
    {
        $start = hrtime(true);
        $cases = $this->provide((string) $this->cases['function']);
        if (isset($cases['failure'])) {
            $failure = $cases['failure'];
            $channel->send($this->result(null, [
                'failures' => [$failure],
                'duration_ns' => hrtime(true) - $start,
                'output' => '',
            ]));
            return;
        }
        $channel->send(['type' => 'cases', 'labels' => $cases['labels']]);
        $reflection = new \ReflectionFunction($this->function);
        foreach ($cases['rows'] as $index => $row) {
            $count = count($row);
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
                $channel->send($this->result($index, ['failures' => [$failure], 'duration_ns' => 0, 'output' => '']));
                continue;
            }
            $channel->send($this->result($index, $this->execute(array_values($row))));
        }
    }

    /**
     * `#[CasesFrom]` の関数を呼んで、組を全て読み切る。テストの外として扱う。
     *
     * @return array{labels: list<string>, rows: list<array<array-key, mixed>>}|array{failure: array<string, mixed>}
     */
    private function provide(string $name): array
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
        try {
            $data = $provider();
            if (!is_array($data) && !$data instanceof \Traversable) {
                return $fail("#[CasesFrom] の関数 {$provider} が、配列でも繰り返せるものでもない値(" . get_debug_type($data) . ')を返しました');
            }
            $position = 0;
            foreach ($data as $key => $row) {
                if (!is_array($row)) {
                    return $fail("#[CasesFrom] の関数 {$provider} の組 {$position} が配列ではありません(" . get_debug_type($row) . ')');
                }
                // 文字列のキーと並びの位置は、どちらも ID の [キー] になるので、まとめて重複を調べる
                $label = is_string($key) ? $key : (string) $position;
                if (isset($seen[$label])) {
                    return $fail("#[CasesFrom] の関数 {$provider} が、同じキー {$label} の組を2回返しました");
                }
                $seen[$label] = true;
                $labels[] = $label;
                $rows[] = $row;
                $position++;
            }
        } catch (\Throwable $error) {
            $failure = Runtime::exceptionFailure('data', $error);
            $failure['message'] = "#[CasesFrom] の関数 {$provider} が例外を投げました: " . $failure['message'];
            return ['failure' => $failure];
        }
        if ($rows === []) {
            return $fail("#[CasesFrom] の関数 {$provider} が組を1つも返しませんでした");
        }
        return ['labels' => $labels, 'rows' => $rows];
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
     * @param array{failures: list<array<string, mixed>>, duration_ns: int, output: string} $outcome
     * @return array<string, mixed>
     */
    private function result(?int $case, array $outcome): array
    {
        return [
            'type' => 'result',
            'case' => $case,
            'failures' => $outcome['failures'],
            'duration_ns' => $outcome['duration_ns'],
            'output' => $outcome['failures'] === [] ? '' : $outcome['output'],
        ];
    }

    /**
     * テスト1件を、前準備、本体、片付けの順に実行する。
     *
     * @param list<mixed> $arguments
     * @return array{failures: list<array<string, mixed>>, duration_ns: int, output: string}
     */
    private function execute(array $arguments): array
    {
        $start = hrtime(true);
        $test = Runtime::begin();
        $outside = get_error_handler();
        $reporting = error_reporting();
        set_error_handler(Errors::inside($test), Errors::HANDLED);
        Output::begin();

        $test->phase = Phase::Setup;
        $setupPassed = true;
        foreach ($this->beforeEach as $function) {
            try {
                $function();
            } catch (\Throwable $error) {
                Worker::leaveIfForked();
                if (!$test->isRecorded($error)) {
                    $test->record(Runtime::exceptionFailure('setup', $error));
                }
                $setupPassed = false;
                break;
            }
            Worker::leaveIfForked();
        }

        if ($setupPassed) {
            $test->phase = Phase::Body;
            $thrown = null;
            try {
                ($this->function)(...$arguments);
            } catch (\Throwable $error) {
                $thrown = $error;
            }
            Worker::leaveIfForked();
            $this->judgeBody($test, $thrown);
        }

        $test->phase = Phase::Cleanup;
        while (($cleanup = array_pop($test->cleanups)) !== null) {
            try {
                $cleanup();
            } catch (\Throwable $error) {
                if (!$test->isRecorded($error)) {
                    $test->record(Runtime::exceptionFailure('cleanup', $error));
                }
            }
            Worker::leaveIfForked();
        }

        $output = Output::end();
        Errors::checkRemoved($test, $outside);
        Errors::restore($outside);
        error_reporting($reporting);
        Runtime::end();

        if ($setupPassed && $this->throws === null && $test->assertions === 0 && $test->failures === []) {
            $test->record(['kind' => 'no_assertion', 'message' => '検証の関数を1回も呼ばずに終わりました']);
        }
        return ['failures' => $test->failures, 'duration_ns' => hrtime(true) - $start, 'output' => $output];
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
 * テストの標準出力の捕まえ方。ワーカーの起動時に、テストが閉じられない出力のバッファを1つ開き、
 * 書かれた内容を、テストの間はコールバックで受け取って取っておき、テストの外ではそのまま流す。
 * テストがこのバッファを閉じたり flush したりしても、内容は失われない。
 */
final class Output
{
    /** ptest のバッファの深さ。 */
    private static int $level = 0;
    private static bool $capturing = false;
    private static string $captured = '';
    /** テストの開始時の深さ。 */
    private static int $startLevel = 0;
    /** テストの開始時に、前のテストが残した削除できないバッファに入っていた長さ。 */
    private static int $startOffset = 0;

    /** ptest のバッファのハンドラの名前。PHP が、このバッファを閉じられなかったときの notice に含める。 */
    public const HANDLER = self::class . '::handle';

    /** テストの間(またはテストの外のひと続き)に、ptest のバッファを閉じようとした回数。 */
    private static int $closeAttempts = 0;

    public static function start(): void
    {
        ob_start([self::class, 'handle'], 1, PHP_OUTPUT_HANDLER_STDFLAGS & ~PHP_OUTPUT_HANDLER_REMOVABLE);
        self::$level = ob_get_level();
    }

    /** @internal ptest のバッファのハンドラ。 */
    public static function handle(string $buffer, int $phase): string
    {
        if (($phase & PHP_OUTPUT_HANDLER_FINAL) !== 0) {
            // プロセスが終わる(テストの途中の exit() を含む)。捕まえていた分も、ワーカーの標準出力に出す
            $text = (self::$capturing ? self::$captured : '') . $buffer;
            self::$captured = '';
            return $text;
        }
        if (self::$capturing) {
            self::$captured .= $buffer;
            return '';
        }
        return $buffer;
    }

    /**
     * ptest のバッファを閉じようとして、PHP が断った。1回目は notice のまま扱う。2回目からは例外を
     * 投げる。`while (ob_get_level() > 0) { ob_end_clean(); }` のように、閉じられるまで繰り返す
     * コードが終わらなくなるのを避ける。
     */
    public static function closeRefused(): void
    {
        self::$closeAttempts++;
        if (self::$closeAttempts > 1) {
            throw new \LogicException(
                'ptest がテストの標準出力を捕まえるための出力のバッファは閉じられません。自分で開いたバッファだけを閉じてください'
            );
        }
    }

    public static function begin(): void
    {
        self::$closeAttempts = 0;
        self::$captured = '';
        self::$capturing = true;
        self::$startLevel = ob_get_level();
        self::$startOffset = self::$startLevel > self::$level ? strlen((string) ob_get_contents()) : 0;
    }

    /**
     * テストの間に書かれた内容。テストが開いたままにしたバッファは閉じて、その内容も含める。
     * 削除できないバッファは、内容を読むだけにして閉じるのを諦める。
     */
    public static function end(): string
    {
        $inner = [];
        $stuck = false;
        while (ob_get_level() > self::$startLevel) {
            $status = ob_get_status();
            if ((($status['flags'] ?? 0) & PHP_OUTPUT_HANDLER_REMOVABLE) === 0) {
                $inner[] = (string) ob_get_contents();
                $stuck = true;
                break;
            }
            $content = ob_get_clean();
            if ($content === false) {
                break;
            }
            $inner[] = $content;
        }
        if (!$stuck && ob_get_level() === self::$startLevel && self::$startLevel > self::$level) {
            // 前のテストが残した削除できないバッファの、このテストの分
            $inner[] = substr((string) ob_get_contents(), self::$startOffset);
        }
        self::$capturing = false;
        self::$closeAttempts = 0;
        $output = self::$captured;
        self::$captured = '';
        return $output . implode('', array_reverse($inner));
    }
}
