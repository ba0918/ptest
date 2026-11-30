<?php

declare(strict_types=1);

// `--coverage` の実行の前に本体が起動する php のプロセス: 計装済みのコードをコンパイルして、元のファイルの
// パスの名前で OPcache のファイルキャッシュに入れる。テストのコードも準備ファイルも読み込まない。
//
// 引数は、対応の一覧(元のファイルの実体のパス、計装済みのファイルのパス、元のファイルの更新時刻を `\0` で
// 区切って並べたもの)、このプロセスが受け持つ範囲(始まりと終わりの位置)、結果を書くファイル。結果は
// serialize() した配列で、入れられなかったファイルの位置と理由を持つ。

namespace Ptest\Internal\Prime;

/**
 * `file` の stream wrapper。読み込み(include)のために開かれた元のファイルの代わりに計装済みのファイルを
 * 読ませ、`stat` には元のファイルの更新時刻を返す(ワーカーの OPcache が、元のファイルの更新時刻と
 * 比べるため)。php が覚えるファイルの名前は、開かれたパス(元のファイル)のままになる。このプロセスの
 * 中でだけ使う。
 */
final class Swap
{
    /** @var resource|null */
    public $context;

    /** @var array<string, array{string, int}> 元のファイル => [計装済みのファイル, 更新時刻] */
    public static array $map = [];

    /** @var array<string, true> 計装済みのファイルを読ませた元のファイル。 */
    public static array $swapped = [];

    /** @var resource|false */
    private $handle = false;

    private ?int $mtime = null;

    public static function on(): void
    {
        stream_wrapper_unregister('file');
        stream_wrapper_register('file', self::class);
    }

    public static function off(): void
    {
        stream_wrapper_restore('file');
    }

    public function stream_open(string $path, string $mode, int $options, ?string &$opened): bool
    {
        // 128 は STREAM_OPEN_FOR_INCLUDE(php の内部の値で、定数は PHP からは見えない)
        if (($options & 128) !== 0 && isset(self::$map[$path])) {
            self::$swapped[$path] = true;
            [$path, $this->mtime] = self::$map[$path];
        }
        self::off();
        try {
            $this->handle = @fopen($path, $mode);
        } finally {
            self::on();
        }
        return $this->handle !== false;
    }

    public function stream_read(int $count): string|false
    {
        return fread($this->handle, $count);
    }

    public function stream_eof(): bool
    {
        return feof($this->handle);
    }

    public function stream_close(): void
    {
        fclose($this->handle);
    }

    public function stream_set_option(int $option, int $arg1, ?int $arg2): bool
    {
        return false;
    }

    /** @return array<int|string, int>|false */
    public function stream_stat(): array|false
    {
        $stat = fstat($this->handle);
        if ($stat !== false && $this->mtime !== null) {
            $stat[9] = $stat['mtime'] = $this->mtime;
        }
        return $stat;
    }

    /** @return array<int|string, int>|false */
    public function url_stat(string $path, int $flags): array|false
    {
        self::off();
        try {
            return ($flags & STREAM_URL_STAT_LINK) !== 0 ? @lstat($path) : @stat($path);
        } finally {
            self::on();
        }
    }
}

// 入れるファイルが多いと、コンパイルした結果がメモリに残る
ini_set('memory_limit', '-1');
// コンパイルの warning と deprecation は、OPcache がキャッシュに記録し、ワーカーが読み込むときに出す
set_error_handler(static fn (): bool => true);

[, $mapFile, $start, $end, $resultFile] = $argv;
$fields = explode("\0", (string) file_get_contents($mapFile));
$entries = [];
for ($i = (int) $start; $i < (int) $end; $i++) {
    $original = $fields[$i * 3];
    $entries[$i] = $original;
    Swap::$map[$original] = [$fields[$i * 3 + 1], (int) $fields[$i * 3 + 2]];
}

$failed = [];
Swap::on();
foreach ($entries as $index => $original) {
    error_clear_last();
    $compiled = @opcache_compile_file($original);
    $error = error_get_last();
    if ($error !== null && ($error['type'] & (E_ERROR | E_PARSE | E_CORE_ERROR | E_COMPILE_ERROR)) !== 0) {
        $failed[] = ['index' => $index, 'message' => $error['message'], 'file' => $error['file'], 'line' => $error['line']];
    } elseif (!$compiled) {
        $failed[] = ['index' => $index, 'message' => 'コンパイルできませんでした'];
    } elseif (!isset(Swap::$swapped[$original])) {
        // このプロセスの中で、計装済みのコードを読ませる前に、元のファイルがコンパイルされていた
        $failed[] = ['index' => $index, 'message' => '計装済みのコードではなく、元のファイルがキャッシュに入りました(php の起動時に、このファイルが読み込まれていませんか)'];
    }
}
Swap::off();
$reported = array_column($failed, 'index');
foreach ($entries as $index => $original) {
    if (!in_array($index, $reported, true) && !opcache_is_script_cached_in_file_cache($original)) {
        $failed[] = ['index' => $index, 'message' => 'OPcache のファイルキャッシュに入りませんでした'];
    }
}
file_put_contents($resultFile, serialize(['failed' => $failed]));
