<?php

declare(strict_types=1);

namespace Ptest\Internal;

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
                : 'Could not remove all ptest error handlers after the test (check whether ' . self::REMOVE_LIMIT . ' or more handlers were left installed)';
        }
        $atLower = self::removeDownTo($lower, $failed);
        if ($atLower) {
            self::release($failed);
        }
        unset($lower);
        if (!self::$found || !$atLower) {
            return 'Could not restore the bootstrap error handler because the test removed all ptest error handlers';
        }
        if (!self::$seenUpper) {
            return 'Could not restore the bootstrap error handler because the test removed the ptest error handler';
        }
        if (get_error_handler() !== $remembered) {
            return 'Could not restore the bootstrap error handler because the original handler was replaced';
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
