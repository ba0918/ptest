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

    /**
     * テスト1件の開始時に、今のハンドラの上に、テストの warning として扱うハンドラを2つ積む。テストが
     * `restore_error_handler()` を1回余分に呼んでも、下の1つが受け取る。
     *
     * 2回以上余分に外した場合と、外した後に自分のハンドラを設定した場合は保証しない。
     *
     * @return \WeakReference<\Closure> 下の1つ。`end()` に渡す
     */
    public static function begin(TestRun $test): \WeakReference
    {
        $lower = self::inside($test);
        set_error_handler($lower, self::HANDLED);
        set_error_handler(self::inside($test), self::HANDLED);
        return \WeakReference::create($lower);
    }

    /**
     * `begin()` が積んだハンドラと、テストがその上に積んだハンドラを外す。1つ外すごとに `$release` に
     * 渡して実行させる(テストが残したハンドラはそこで捨てられ、デストラクタが例外を投げることがある)。
     *
     * @param \WeakReference<\Closure> $lower
     * @param \Closure(\Closure(): void): void $release
     */
    public static function end(\WeakReference $lower, \Closure $release): void
    {
        // 下の1つへの参照はハンドラの積み重ねだけが持つので、テストに外されていれば既に無く、
        // 積み重ねは開始前の状態以下になっている
        for ($i = 0; $i < 10000 && ($handler = $lower->get()) !== null; $i++) {
            $reached = false;
            $release(static function () use ($handler, &$reached): void {
                $top = get_error_handler();
                restore_error_handler();
                $reached = $top === $handler;
            });
            if ($reached) {
                return;
            }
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
                $arguments = [];
                $this->runCase($channel, null, $arguments);
                return;
            case 'listed':
                $this->runListed($channel);
                return;
            case 'from':
                $this->runFrom($channel);
                return;
            case 'again':
                $this->runAgain($channel);
                return;
        }
    }

    /**
     * 組 `$case` を実行して、結果を送る。始める前に、始めることを本体に知らせる(本体は、この後に
     * ワーカーが終わったら、この組の異常終了にする)。
     *
     * @param list<mixed> $arguments
     */
    private function runCase(Channel $channel, ?int $case, array &$arguments): void
    {
        $channel->send(['type' => 'start', 'case' => $case]);
        $channel->send($this->result($case, $this->execute($arguments)));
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
        $matches = self::labels($cases) === $labels;
        unset($cases);
        if (!$matches) {
            $channel->send([
                'type' => 'mismatch',
                'message' => "{$this->function} の #[Cases] の組のキーが、本体がソースから読んだものと違います",
            ]);
            return;
        }
        foreach ($selected as $index) {
            $arguments = self::take($rows, $index);
            $this->runCase($channel, $index, $arguments);
        }
        // 選ばれなかった組
        self::discardUnused(static function () use (&$rows): void {
            $rows = [];
        });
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
        $rows = $cases['rows'];
        unset($cases);
        $this->runRows($channel, $rows);
    }

    /**
     * 組の途中でワーカーが作り直された `#[CasesFrom]` のテストの続き。関数を呼び直し、組のキーの並びが
     * 前と同じなら、組の一覧を返して、残りの組だけを実行する。違うか、呼び直しが失敗したら、残りの組を
     * データの準備の失敗にする。
     */
    private function runAgain(Channel $channel): void
    {
        /** @var list<string> $labels */
        $labels = array_values(array_map('strval', $this->cases['labels']));
        /** @var list<int> $remaining */
        $remaining = array_values(array_map('intval', $this->cases['remaining']));
        $cases = $this->provide((string) $this->cases['function']);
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
                $channel->send($this->result($index, ['failures' => [$failure], 'duration_ns' => 0, 'output' => '']));
            }
            return;
        }
        $channel->send(['type' => 'cases', 'labels' => $labels]);
        $rows = $cases['rows'];
        unset($cases);
        // 前のワーカーで結果を返した組の値は、テストの引数にならない
        foreach (array_diff(array_keys($rows), $remaining) as $index) {
            self::discardUnused(static function () use (&$rows, $index): void {
                unset($rows[$index]);
            });
        }
        $this->runRows($channel, $rows);
    }

    /**
     * `#[CasesFrom]` の組を順に実行する。要素の数がテスト関数の引数に合わない組は、実行せずに
     * データの準備の失敗にする。
     *
     * @param array<int, array<array-key, mixed>> $rows
     */
    private function runRows(Channel $channel, array &$rows): void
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
                $channel->send($this->result($index, ['failures' => [$failure], 'duration_ns' => 0, 'output' => '']));
                continue;
            }
            $arguments = self::take($rows, $index);
            $this->runCase($channel, $index, $arguments);
        }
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
     * テストの状態(入れ物、片付けのクロージャ、組の値、投げられた例外)は、片付けの区間の中で捨てる。
     * デストラクタの warning と出力はそのテストのものになり、デストラクタが投げた例外は片付けの失敗に
     * なる。組の値は参照で受け取り、ここで捨てる(値で受け取ると、Xdebug などが引数として持ち続ける)。
     * 循環参照などで、捨てても解放されないオブジェクトのデストラクタは、いつ動くか保証しない。
     *
     * @param list<mixed> $arguments
     * @return array{failures: list<array<string, mixed>>, duration_ns: int, output: string}
     */
    private function execute(array &$arguments): array
    {
        $start = hrtime(true);
        $test = Runtime::begin();
        $reporting = error_reporting();
        $lowerHandler = Errors::begin($test);
        Output::begin();

        $test->phase = Phase::Setup;
        $setupPassed = true;
        $thrown = null;
        foreach ($this->beforeEach as $function) {
            try {
                $function();
            } catch (\Throwable $thrown) {
                Worker::leaveIfForked();
                if (!$test->isRecorded($thrown)) {
                    $test->record(Runtime::exceptionFailure('setup', $thrown));
                }
                $setupPassed = false;
                break;
            }
            Worker::leaveIfForked();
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
        $output = Output::end($release);
        Errors::end($lowerHandler, $release);
        error_reporting($reporting);
        Runtime::end();

        if ($setupPassed && $this->throws === null && $test->assertions === 0 && $test->failures === []) {
            $test->record(['kind' => 'no_assertion', 'message' => '検証の関数を1回も呼ばずに終わりました']);
        }
        return ['failures' => $test->failures, 'duration_ns' => hrtime(true) - $start, 'output' => $output];
    }

    /**
     * 片付けの区間で `$step` を実行し、投げられた例外を片付けの失敗にする。その例外もここで捨てる
     * (例外が持つオブジェクトのデストラクタが、さらに投げることがある)。捨てるたびに投げられる場合は、
     * 上限の回数で諦める。
     */
    private static function inCleanup(TestRun $test, \Closure $step): void
    {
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
        self::guarded($step, static function (\Throwable $error): void {
            fwrite(STDERR, 'ptest: テストの引数にならなかった組の値を捨てるときに、例外が投げられました: ' . Trace::describe($error) . "\n");
        });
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
 * テストの標準出力の捕まえ方。テストごとに、閉じられる普通の出力のバッファを、書かれた内容を受け取る
 * コールバック付きで開く。テストがこのバッファを閉じたり消したりするのは妨げない。
 */
final class Output
{
    /** 実行中のテストのバッファ。テストの外では null。 */
    private static ?Capture $current = null;

    /** プロセスが終わるところか(shutdown 関数より後に、残っているバッファが閉じられる)。 */
    public static bool $exiting = false;

    /** ワーカーの起動時に1回呼ぶ。 */
    public static function start(): void
    {
        register_shutdown_function(static function (): void {
            self::$exiting = true;
            // テストの途中で終わる(exit() など)。テストが ptest のバッファを閉じた後なら、捕まえていた分を
            // ここで出す。閉じていなければ、バッファが閉じられるときに出る
            if (self::$current !== null && !self::$current->open) {
                fwrite(STDOUT, self::$current->take());
            }
        });
    }

    public static function begin(): void
    {
        self::$current = new Capture(ob_get_level());
        ob_start(self::$current->handle(...));
    }

    /**
     * テストの間に書かれた内容。
     *
     * @param \Closure(\Closure(): void): void $release `Capture::finish()` に渡す
     */
    public static function end(\Closure $release): string
    {
        $capture = self::$current;
        self::$current = null;
        return $capture === null ? '' : $capture->finish($release);
    }
}

/** テスト1件のために開いたバッファと、そこから受け取った内容。 */
final class Capture
{
    /** ptest のバッファがまだ開いているか。 */
    public bool $open = true;
    private string $captured = '';

    /** @param int $below テストの開始時のバッファの深さ。ptest のバッファはこの1つ上にある。 */
    public function __construct(private int $below)
    {
    }

    /** バッファのコールバック。flush された内容は取っておき、消された内容は捨てる。 */
    public function handle(string $buffer, int $phase): string
    {
        if (($phase & PHP_OUTPUT_HANDLER_FINAL) !== 0) {
            $this->open = false;
        }
        if (($phase & PHP_OUTPUT_HANDLER_CLEAN) !== 0) {
            return '';
        }
        if (Output::$exiting) {
            // プロセスが終わる。捕まえていた分も、ワーカーの標準出力に出す
            return $this->take() . $buffer;
        }
        $this->captured .= $buffer;
        return '';
    }

    public function take(): string
    {
        $text = $this->captured;
        $this->captured = '';
        return $text;
    }

    /**
     * テストが開いたままにしたバッファは閉じて、その内容も含める。閉じられないバッファがあれば、内容を
     * 読むだけにして、それより下は閉じない。ptest のバッファが残っていれば閉じる。
     *
     * テストのバッファは1つ閉じるごとに `$release` に渡して実行させる(コールバックがそこで捨てられ、
     * デストラクタが例外を投げることがある)。
     *
     * @param \Closure(\Closure(): void): void $release
     */
    public function finish(\Closure $release): string
    {
        $inner = [];
        while (($level = ob_get_level()) > $this->below) {
            if ($this->open && $level === $this->below + 1) {
                ob_end_flush();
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
        // 閉じられずに残った ptest のバッファは、もう使わない
        $this->open = false;
        return $this->take() . implode('', array_reverse($inner));
    }
}
