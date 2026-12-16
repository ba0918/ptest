<?php

declare(strict_types=1);

namespace Ptest\Internal;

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
            $problems[] = 'output: ' . \strlen($output) . ' bytes (below)';
        }
        \fwrite(STDERR, "ptest: deferred cycle collection {$range} ran outside a test ({$when}) and triggered "
            . 'a destructor failure or output. No test result includes it: '
            . \implode('. ', $problems) . "\n" . $output);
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
            "[ptest: destructor output from deferred cycle collection {$range}. It may come from objects left by this test or those tests]\n",
            "\n[ptest: end of destructor output from deferred cycle collection]\n",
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
            ? 'after test ' . self::$first
            : 'after test ' . self::$first . ' through ' . self::$latest . ' (' . self::$count . ' tests)';
    }

    /** 回収を省いた後に表に出た失敗の説明に足す文。 */
    private static function describe(): string
    {
        return ' (ptest deferred cycle collection ' . self::range() . ' because it was slow and collected nothing. '
            . 'This failure may come from a destructor of an object left by this test or those tests.)';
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
