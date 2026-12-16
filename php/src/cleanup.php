<?php

declare(strict_types=1);

namespace Ptest\Internal;

/** 引数に使わない値の解放と、デストラクタから連続して投げられる例外の処理。 */
final class Cleanup
{
    /** 参照で受け取り、デストラクタが動く最後の参照の解放を discardUnused の中で行う。 */
    public static function discardValue(mixed &$value): void
    {
        self::discardUnused(static function () use (&$value): void {
            $value = null;
        });
    }

    /** @param array<int, array<array-key, mixed>> $rows */
    public static function discardRow(array &$rows, int $index): void
    {
        self::discardUnused(static function () use (&$rows, $index): void {
            unset($rows[$index]);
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
            fwrite(STDERR, 'ptest: exception while discarding unused case arguments: ' . Trace::describe($error) . "\n");
        });
        Cycles::outsideEnd();
    }

    /**
     * `$step` を実行し、投げられた例外を `$report` に渡す。その例外もここで捨て、捨てるときに投げられた
     * 例外も同じく扱う。捨てるたびに投げられる場合は、上限の回数で諦める。
     *
     * @param \Closure(\Throwable): void $report
     */
    public static function guarded(\Closure $step, \Closure $report): void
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
}
