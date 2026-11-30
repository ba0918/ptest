<?php

declare(strict_types=1);

// `--coverage` の実行で、利用者の php に auto_prepend_file があるときに、ワーカー、作り直したワーカー、
// `#[Isolated]` のプロセスの auto_prepend_file にするファイル。利用者のファイルが計装済みのコードを実行しても
// 通過記録を受けられるよう、先に通過記録を受けるクラスを定義してから、利用者のファイルを php と同じく
// グローバルのスコープで読み込む。利用者のファイルは、環境変数 `PTEST_PREPEND` で本体から受け取る。
// グローバルのスコープに変数を残さないよう、値はクラスに持つ。

namespace Ptest\Internal\Prepend;

require_once __DIR__ . '/coverage.php';

final class Prepend
{
    /** 読み込む利用者のファイル。 */
    public static string $path = '';

    private static ?\Closure $handler = null;

    public static function start(): void
    {
        $file = (string) getenv('PTEST_PREPEND');
        // テストから見える環境に、やり取りの情報を残さない
        putenv('PTEST_PREPEND');
        unset($_ENV['PTEST_PREPEND'], $_SERVER['PTEST_PREPEND']);
        $path = self::resolve($file);
        if ($path === null) {
            self::missing($file);
        }
        self::$path = $path;
        // 利用者のファイルで捕まえられなかった例外を、php と同じ形で出す(このファイルの場所を出さない)
        self::$handler = static function (\Throwable $error): void {
            self::uncaught($error);
        };
        set_exception_handler(self::$handler);
    }

    /** 利用者のファイルを読み込んだ後。利用者が別のハンドラを設定していなければ、ここで設定したものを外す。 */
    public static function finish(): void
    {
        if (get_exception_handler() === self::$handler) {
            restore_exception_handler();
        }
        self::$handler = null;
    }

    /**
     * php が auto_prepend_file を探すのと同じく、`include_path` をたどってファイルを探す(絶対パスと、`./` と
     * `../` で始まるパスは、そのまま使う)。見つからなければ null。
     */
    private static function resolve(string $file): ?string
    {
        if ($file === '') {
            return null;
        }
        $direct = str_starts_with($file, '/') || str_starts_with($file, './') || str_starts_with($file, '../');
        if (!$direct) {
            foreach (explode(PATH_SEPARATOR, (string) get_include_path()) as $dir) {
                if ($dir === '') {
                    continue;
                }
                $candidate = rtrim($dir, '/') . '/' . $file;
                if (is_file($candidate)) {
                    return $candidate;
                }
            }
        }
        return is_file($file) ? $file : null;
    }

    /**
     * php がエラーを出すのと同じく、`log_errors` なら記録し(`PHP 種類:  内容`)、`display_errors` に従って
     * 表示する(`種類: 内容`)。
     */
    private static function report(string $level, string $text): void
    {
        if (filter_var(ini_get('log_errors'), FILTER_VALIDATE_BOOLEAN)) {
            error_log("PHP {$level}:  {$text}");
        }
        $setting = strtolower((string) ini_get('display_errors'));
        if ($setting === '' || $setting === '0' || $setting === 'off') {
            return;
        }
        fwrite($setting === 'stderr' ? STDERR : STDOUT, "\n{$level}: {$text}\n");
    }

    /** 利用者のファイルが無いときに、php が出すのと同じ内容を出して終わる。 */
    private static function missing(string $file): never
    {
        $reason = 'No such file or directory';
        if (@fopen($file, 'rb') === false) {
            $last = (string) (error_get_last()['message'] ?? '');
            $at = strpos($last, 'Failed to open stream: ');
            if ($at !== false) {
                $reason = substr($last, $at + strlen('Failed to open stream: '));
            }
        }
        self::report('Warning', "Unknown: Failed to open stream: {$reason} in Unknown on line 0");
        self::report('Fatal error', "Failed opening required '{$file}' (include_path='" . get_include_path()
            . "') in Unknown on line 0\nStack trace:\n#0 {main}");
        exit(255);
    }

    /** 利用者のファイルの例外が捕まえられなかったときに、php が出すのと同じ内容を出して終わる。 */
    private static function uncaught(\Throwable $error): never
    {
        $lines = [];
        foreach ($error->getTrace() as $frame) {
            if (($frame['file'] ?? '') === __FILE__) {
                continue;
            }
            $call = (isset($frame['class']) ? $frame['class'] . $frame['type'] : '') . $frame['function'] . '()';
            $where = isset($frame['file']) ? "{$frame['file']}({$frame['line']}): " : '[internal function]: ';
            $lines[] = '#' . count($lines) . " {$where}{$call}";
        }
        $lines[] = '#' . count($lines) . ' {main}';
        self::report('Fatal error', 'Uncaught ' . $error::class . ': ' . $error->getMessage()
            . " in {$error->getFile()}:{$error->getLine()}\nStack trace:\n" . implode("\n", $lines)
            . "\n  thrown in {$error->getFile()} on line {$error->getLine()}");
        exit(255);
    }
}

Prepend::start();
require Prepend::$path;
Prepend::finish();
