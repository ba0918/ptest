<?php

declare(strict_types=1);

// テスト1件の間の状態と、失敗の記録。検証の関数、cleanup()、context() と php ワーカーが使う。

namespace Ptest\Internal;

/** テスト1件のどの段階を実行しているか。 */
enum Phase: string
{
    case Setup = 'setup';
    case Body = 'body';
    case Cleanup = 'cleanup';
}

/** 実行中のテスト1件の状態。 */
final class TestRun
{
    public Phase $phase = Phase::Setup;

    /** テスト本体の中で呼ばれた検証の関数の数。 */
    public int $assertions = 0;

    /** @var list<array<string, mixed>> 失敗の内容。起きた順。 */
    public array $failures = [];

    /** @var list<callable> 登録された片付け。登録した順。 */
    public array $cleanups = [];

    /** @var array<string, object> 入れ物。クラス名(小文字)ごと。 */
    public array $contexts = [];

    /** テストの状態を捨てる段階に入ったか。入った後は、テストの外と同じく cleanup() と context() を受け付けない。 */
    public bool $releasing = false;

    /**
     * テストではなく、省いた回収が残っている間のテストの外のコードで、前のテストのデストラクタの検証の
     * 失敗を受け止める入れ物か。warning はテストの外のものとして数える。
     */
    public bool $outside = false;

    /** @var \WeakMap<\Ptest\AssertionFailed, true> 記録済みの検証の失敗。 */
    private \WeakMap $recorded;

    public function __construct()
    {
        $this->recorded = new \WeakMap();
    }

    /**
     * 失敗を記録する。テストの後の循環参照の回収を省いた後で、このテストの開始から回収が動いていたら、
     * その回収で動いた、前のテストのデストラクタの失敗かもしれないので、そのことを説明に足す
     * (デストラクタからは起きない、検証なしと ptest の仕組みへの干渉を除く)。
     *
     * @param array<string, mixed> $failure
     */
    public function record(array $failure): void
    {
        if (
            Runtime::$deferred !== null
            && $failure['kind'] !== 'no_assertion'
            && $failure['kind'] !== 'harness'
            && \gc_status()['runs'] !== Runtime::$runs
        ) {
            $failure['message'] .= Runtime::$deferred;
        }
        if ($this->failures === []) {
            \Ptest\BrowserPage::captureFailure();
        }
        $this->failures[] = $failure;
    }

    public function markRecorded(\Ptest\AssertionFailed $error): void
    {
        $this->recorded[$error] = true;
    }

    /** 検証の関数が記録した失敗か。記録したものは、例外として投げられても二重に数えない。 */
    public function isRecorded(\Throwable $error): bool
    {
        return $error instanceof \Ptest\AssertionFailed && isset($this->recorded[$error]);
    }

    /** 今の段階で起きた失敗の種別。検証の失敗のときに `$inBody` を使う。 */
    public function kindFor(string $inBody): string
    {
        return match ($this->phase) {
            Phase::Setup => 'setup',
            Phase::Body => $inBody,
            Phase::Cleanup => 'cleanup',
        };
    }
}

final class Runtime
{
    /** 実行中のテスト。テストの外では null。 */
    public static ?TestRun $test = null;

    /**
     * テストの後の循環参照の回収を省いている間、省いたテストの範囲の説明(失敗の説明に足す形)。省いて
     * いなければ null。
     */
    public static ?string $deferred = null;

    /** 実行中のテストの開始時の、循環参照の回収の回数(`gc_status()` の `runs`)。 */
    public static int $runs = 0;

    /**
     * 検証の失敗に、値(`expected`、`actual`、値の違い)を記録するか。`ptest mutate` の mutant を有効にした子では
     * 記録しない。本体は、そこでの失敗のテストと種別しか使わない。
     */
    public static bool $details = true;

    /** ライブラリのディレクトリ(末尾に / を付けた実際のパス)。呼び出しの履歴から ptest 自身を除くのに使う。 */
    public static string $libraryDir = '';

    public static function begin(): TestRun
    {
        return self::$test = new TestRun();
    }

    public static function end(): ?TestRun
    {
        $test = self::$test;
        self::$test = null;
        return $test;
    }

    /** テストの中でだけ使える関数のために、実行中のテストを返す。テストの外と、テストの状態を捨てている間はエラーにする。 */
    public static function inTest(string $function): TestRun
    {
        if (self::$test === null || self::$test->releasing) {
            throw new \LogicException(
                "{$function} can only be called inside a test (#[BeforeEach], test body or cleanup)"
            );
        }
        return self::$test;
    }

    /** 失敗の説明に、利用者のメッセージを添える。 */
    public static function withMessage(string $what, string $message): string
    {
        return $message === '' ? $what : "{$what}: {$message}";
    }

    /** 検証の関数が呼ばれたことを数える。数えるのはテスト本体の中だけ。 */
    public static function countAssertion(): void
    {
        if (self::$test !== null && self::$test->phase === Phase::Body) {
            self::$test->assertions++;
        }
    }

    /**
     * 検証の失敗を記録してから、例外を投げる。テストの外では記録せずに投げる。`$difference`(`assert_eq` の
     * 値の違い)があれば、`expected` と `actual` の代わりに、違いの一覧と text 形式の差分の元になる行を記録する。
     */
    public static function failAssertion(
        string $message,
        ?string $expected = null,
        ?string $actual = null,
        ?Difference $difference = null,
    ): never {
        $error = new \Ptest\AssertionFailed($message);
        if (self::$test !== null) {
            $trace = Trace::fromFrames(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), null);
            $failure = ['kind' => self::$test->kindFor('assertion'), 'message' => $message];
            if ($trace !== []) {
                $failure['file'] = $trace[0]['file'];
                $failure['line'] = $trace[0]['line'];
            }
            if ($expected !== null) {
                $failure['expected'] = $expected;
            }
            if ($actual !== null) {
                $failure['actual'] = $actual;
            }
            if ($difference !== null) {
                $failure['differences'] = DifferenceView::entries($difference);
                if ($difference->stopped) {
                    $failure['differences_stopped'] = true;
                }
                [$expectedLines, $actualLines] = DifferenceView::lines($difference);
                $failure['diff'] = ['expected' => $expectedLines, 'actual' => $actualLines];
            }
            $failure['trace'] = $trace;
            self::$test->record($failure);
            self::$test->markRecorded($error);
        }
        throw $error;
    }

    /**
     * 例外による失敗の内容。`class` は投げられた例外のクラスで、ワーカーの中で使う(縮小で同じ失敗かを
     * 見る)。本体は読まない。
     */
    public static function exceptionFailure(string $kind, \Throwable $error): array
    {
        $trace = Trace::ofThrowable($error);
        $failure = [
            'kind' => $kind,
            'message' => Trace::describe($error),
            'class' => $error::class,
        ];
        // 履歴の先頭は、示せるなら投げられた場所、示せなければ、それを呼んだ場所
        if ($trace !== []) {
            $failure['file'] = $trace[0]['file'];
            $failure['line'] = $trace[0]['line'];
        }
        $failure['trace'] = $trace;
        [$previous, $stopped] = Trace::previousOf($error);
        if ($previous !== []) {
            $failure['previous'] = $previous;
        }
        if ($stopped) {
            $failure['previous_stopped'] = true;
        }
        return $failure;
    }
}

/** 呼び出しの履歴。要素は、実行していた場所と、その場所を含む関数。 */
final class Trace
{
    /** 原因の例外を書く数の上限。 */
    private const MAX_PREVIOUS = 10;
    /** 原因の例外1つの、クラス名とメッセージの長さ(バイト)の上限。 */
    private const MAX_PREVIOUS_MESSAGE = 4096;

    public static function isLibraryFile(string $file): bool
    {
        return Runtime::$libraryDir !== '' && str_starts_with($file, Runtime::$libraryDir);
    }

    /**
     * 結果に書く場所か。ptest 自身のファイルは書かない。例外の行は利用者のコードが決められる(`ErrorException` の
     * 引数など)ので、本体が行として読めない値(負の数、32 ビットに収まらない数)のことがある。
     */
    private static function isShown(string $file, int $line): bool
    {
        return $line >= 0 && $line <= 0xFFFFFFFF && !self::isLibraryFile($file);
    }

    /** 例外のクラス名とメッセージ。 */
    public static function describe(\Throwable $error): string
    {
        return $error::class . ': ' . $error->getMessage();
    }

    /**
     * 例外の原因(`getPrevious()`)を、近い順に `MAX_PREVIOUS` 個まで。その後ろにも原因があれば、2つ目の値を
     * true にする。場所は、示せるときだけ付ける。
     * リフレクションで原因を循環させた例外は辿り終わらないので、既に出た例外に戻ったら、そこで止める。
     *
     * @return array{list<array{message: string, file?: string, line?: int}>, bool}
     */
    public static function previousOf(\Throwable $error): array
    {
        $causes = [];
        $seen = [spl_object_id($error) => true];
        while (($error = $error->getPrevious()) !== null && !isset($seen[spl_object_id($error)])) {
            if (count($causes) === self::MAX_PREVIOUS) {
                return [$causes, true];
            }
            $seen[spl_object_id($error)] = true;
            $cause = ['message' => self::describeBriefly($error)];
            if (self::isShown($error->getFile(), $error->getLine())) {
                $cause += ['file' => $error->getFile(), 'line' => $error->getLine()];
            }
            $causes[] = $cause;
        }
        return [$causes, false];
    }

    /** `describe()` を `MAX_PREVIOUS_MESSAGE` バイトまでにしたもの。 */
    private static function describeBriefly(\Throwable $error): string
    {
        $room = self::MAX_PREVIOUS_MESSAGE - strlen($error::class . ': ');
        $message = $error->getMessage();
        if (strlen($message) <= $room) {
            return self::describe($error);
        }
        // 長いメッセージでだけ使うので、入口では読み込まない。つなげる前に切るのは、メモリの上限に近い長さの
        // メッセージの写しを作らないため
        require_once __DIR__ . '/difference_view.php';
        return $error::class . ': ' . DifferenceView::cut($message, $room);
    }

    /** @return list<array{file: string, line: int, function: string}> */
    public static function ofThrowable(\Throwable $error): array
    {
        return self::fromFrames($error->getTrace(), ['file' => $error->getFile(), 'line' => $error->getLine()]);
    }

    /**
     * PHP の履歴(各要素は、呼ばれた関数と、それを呼んだ場所)を、実行していた場所とそれを含む関数の
     * 並びにする。ptest 自身のファイルの場所は除く。
     *
     * @param list<array<string, mixed>> $frames
     * @param array{file: string, line: int}|null $innermost 最初の要素より内側で実行していた場所
     * @return list<array{file: string, line: int, function: string}>
     */
    public static function fromFrames(array $frames, ?array $innermost): array
    {
        $trace = [];
        if ($innermost !== null && self::isShown($innermost['file'], $innermost['line'])) {
            $trace[] = $innermost + ['function' => self::functionOf($frames[0] ?? null)];
        }
        foreach ($frames as $index => $frame) {
            if (!isset($frame['file'], $frame['line']) || !self::isShown($frame['file'], $frame['line'])) {
                continue;
            }
            $trace[] = [
                'file' => $frame['file'],
                'line' => $frame['line'],
                'function' => self::functionOf($frames[$index + 1] ?? null),
            ];
        }
        return $trace;
    }

    /** @param array<string, mixed>|null $frame */
    private static function functionOf(?array $frame): string
    {
        if ($frame === null) {
            return '{main}';
        }
        $function = (string) ($frame['function'] ?? '{main}');
        return isset($frame['class']) ? $frame['class'] . '::' . $function : $function;
    }
}
