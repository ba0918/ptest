<?php

declare(strict_types=1);

// `--coverage` のときだけ php ワーカーが読み込む: 通過記録を受けるクラスと、計装済みのコードを実行できるかの確認。

namespace Ptest\Internal;

/**
 * 計装済みのコードが通過記録を書くクラス(計装が埋め込む文は `\Ptest\Internal\Coverage::$hits[キー]=1;`)。
 * キーは本体がファイルと行に割り当てた整数で、テスト1件ごとに取り出して捨てる。
 */
final class Coverage
{
    /** @var array<int, int> 通った行のキー。 */
    public static array $hits = [];

    /** 計装済みのコードを使えなくなったのを見つけたか(OPcache が止められた、`file` の stream wrapper が差し替えられた)。 */
    private static bool $off = false;

    /** stream wrapper の確認に開く、ptest 自身のファイル。 */
    private static string $probe = '';

    /** @var array<string, true> 計装の対象のファイル(実体のパス => true)。 */
    private static array $targets = [];

    /** 前回の確認の時点で、読み込まれていたファイルの数(`get_included_files()` の数)。 */
    private static int $seen = 0;

    /**
     * ワーカーの起動時に、計装の対象のファイルが全て OPcache のファイルキャッシュにあるかを確かめる。
     * `$targets` は、本体が書いた一覧(実体のパスと、計装したときの更新時刻を `\0` で区切って並べたもの)。
     * 計装した後に更新時刻が変わったファイルと、無くなったファイルは、実行の途中で書き換えられたか消された
     * ものなので確かめない。キャッシュに無いファイルがあれば、その説明を返す。
     */
    public static function check(string $targets, string $probe): ?string
    {
        self::$probe = $probe;
        $list = @file_get_contents($targets);
        if ($list === false) {
            return '計装の対象のファイルの一覧を読めません';
        }
        $fields = explode("\0", $list);
        $missing = [];
        $count = intdiv(count($fields), 2);
        for ($i = 0; $i < $count; $i++) {
            $path = $fields[$i * 2];
            self::$targets[$path] = true;
            if (\opcache_is_script_cached_in_file_cache($path)) {
                continue;
            }
            $mtime = @filemtime($path);
            if ($mtime === false || $mtime !== (int) $fields[$i * 2 + 1]) {
                continue;
            }
            $missing[] = $path;
        }
        if ($missing === []) {
            self::$seen = count(get_included_files());
            return null;
        }
        $shown = array_slice($missing, 0, 10);
        $rest = count($missing) - count($shown);
        return 'php ワーカーが、計装済みのコードを OPcache のファイルキャッシュから読めません(' . implode('、', $shown)
            . ($rest > 0 ? " ほか {$rest} ファイル" : '') . ')';
    }

    /** テスト1件の通過記録を、キーを1つ4バイト(リトルエンディアン)で詰めて取り出し、捨てる。 */
    public static function take(): string
    {
        $keys = array_keys(self::$hits);
        self::$hits = [];
        return $keys === [] ? '' : pack('V*', ...$keys);
    }

    /** OPcache の共有メモリが満杯になったか。満杯だと、計装済みのコードを読めないことがある。 */
    public static function full(): bool
    {
        $status = \opcache_get_status(false);
        return is_array($status) && ($status['cache_full'] ?? false) === true;
    }

    /**
     * テストか準備ファイルが、OPcache を止めたか、`file` の stream wrapper を差し替えた(外しただけの場合を
     * 含む)かを確かめる。wrapper が差し替えられていたら、このプロセスでは、この後に読み込むファイルに
     * OPcache を使わない(利用者の wrapper を通して読み込ませる)。初めて見つけたときだけ、その理由
     * (`opcache` か `wrapper`)を返す。wrapper のときは、前回の確認の後に初めて読み込まれた計装の対象の
     * ファイルも返す(差し替えの後に読み込まれたなら、利用者の wrapper を通らずに計装済みのコードで
     * 実行されている)。
     *
     * @return array{cause: string, loaded: list<string>}|null
     */
    public static function turnedOff(): ?array
    {
        if (self::$off) {
            return null;
        }
        $included = get_included_files();
        $since = self::$seen;
        self::$seen = count($included);
        $status = \opcache_get_status(false);
        if (!is_array($status) || ($status['opcache_enabled'] ?? false) !== true) {
            self::$off = true;
            return ['cause' => 'opcache', 'loaded' => []];
        }
        $handle = @fopen(self::$probe, 'rb');
        if ($handle !== false) {
            $type = stream_get_meta_data($handle)['wrapper_type'] ?? '';
            fclose($handle);
            if ($type === 'plainfile') {
                return null;
            }
        } elseif (in_array('file', stream_get_wrappers(), true) && (string) ini_get('open_basedir') !== '') {
            // テストが open_basedir を狭めて開けないときは確かめられないので、差し替えられていないものと
            // して扱う(外されただけなら、`file` が一覧に無い)
            return null;
        }
        self::$off = true;
        ini_set('opcache.enable', '0');
        $loaded = [];
        foreach (array_slice($included, $since) as $file) {
            if (isset(self::$targets[$file])) {
                $loaded[] = $file;
            }
        }
        return ['cause' => 'wrapper', 'loaded' => $loaded];
    }
}
