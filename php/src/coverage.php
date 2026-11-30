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


    /** 準備ファイルかテストファイルを最後に読み込んだ時点で、読み込まれていたファイルの数。 */
    private static int $seen = 0;

    /**
     * ワーカーの起動時に、計装の対象のファイルが OPcache のファイルキャッシュにあるかを、1つだけ確かめる
     * (全てが入ったことは、キャッシュを作るプロセスが確かめている。キャッシュは php の構成ごとの置き場に
     * 入るので、構成が違えば1つ目で分かる)。`$targets` は、本体が書いた一覧(実体のパスと、計装したときの
     * 更新時刻を `\0` で区切って並べたもの)。計装した後に更新時刻が変わったファイルと、無くなったファイルは、
     * 実行の途中で書き換えられたか消されたものなので、次のファイルを確かめる。キャッシュに無ければ、その
     * 説明を返す。
     */
    public static function check(string $targets, string $probe): ?string
    {
        self::$probe = $probe;
        $list = @file_get_contents($targets);
        if ($list === false) {
            return '計装の対象のファイルの一覧を読めません';
        }
        $fields = explode("\0", $list);
        $count = intdiv(count($fields), 2);
        for ($i = 0; $i < $count; $i++) {
            $path = $fields[$i * 2];
            if (\opcache_is_script_cached_in_file_cache($path)) {
                break;
            }
            $mtime = @filemtime($path);
            if ($mtime === false || $mtime !== (int) $fields[$i * 2 + 1]) {
                continue;
            }
            return "php ワーカーが、計装済みのコードを OPcache のファイルキャッシュから読めません({$path})";
        }
        self::$seen = count(get_included_files());
        return null;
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
     * (`opcache` か `wrapper`)を返す。wrapper のときは、準備ファイルかテストファイルを最後に読み込んだ後に
     * 初めて読み込まれたファイルも返す(その中の計装の対象のファイルは、差し替えの後に読み込まれたなら、
     * 利用者の wrapper を通らずに計装済みのコードで実行されている)。`$afterLoad` は、準備ファイルかテストファイルを読み込んだ
     * 直後の確認か(そこを次の起点にする。テストごとには `get_included_files()` を呼ばない)。
     *
     * @return array{cause: string, loaded: list<string>}|null
     */
    public static function turnedOff(bool $afterLoad): ?array
    {
        if (self::$off) {
            return null;
        }
        // ptest は opcache.enable=1 で起動するので、値が変わっていなければ止められていない
        if (ini_get('opcache.enable') !== '1') {
            $status = \opcache_get_status(false);
            if (!is_array($status) || ($status['opcache_enabled'] ?? false) !== true) {
                self::$off = true;
                return ['cause' => 'opcache', 'loaded' => []];
            }
        }
        if (!self::wrapperReplaced()) {
            return self::rebase($afterLoad);
        }
        self::$off = true;
        ini_set('opcache.enable', '0');
        // どれが計装の対象かは本体が選ぶ(ここでファイルを読むと、利用者の wrapper を通る)
        return ['cause' => 'wrapper', 'loaded' => array_slice(get_included_files(), self::$seen)];
    }

    /**
     * `file` の stream wrapper が差し替えられているか。ptest のファイルを1つ開いて、どの wrapper が開いたかを
     * 見る。確かめられないとき(`open_basedir` が設定されている、開けなかった)は、差し替えられていないものと
     * する。`open_basedir` があるときに開かないのは、開けないと利用者のエラーハンドラに warning が届くため。
     * 確かめる間は ptest のエラーハンドラを置くので、失敗しても利用者のエラーハンドラにも
     * `error_get_last()` にも残らない。利用者の wrapper が投げた例外は、テストに伝えない。
     */
    private static function wrapperReplaced(): bool
    {
        if (!in_array('file', stream_get_wrappers(), true)) {
            return true;
        }
        if ((string) ini_get('open_basedir') !== '') {
            return false;
        }
        set_error_handler(static fn (): bool => true);
        try {
            $handle = fopen(self::$probe, 'rb');
            if ($handle === false) {
                return false;
            }
            $type = stream_get_meta_data($handle)['wrapper_type'] ?? '';
            fclose($handle);
            return $type !== 'plainfile';
        } catch (\Throwable) {
            return true;
        } finally {
            restore_error_handler();
        }
    }

    /** `$afterLoad` なら、今読み込まれているファイルの数を、差し替えを見つけたときの起点にする。 */
    private static function rebase(bool $afterLoad): null
    {
        if ($afterLoad) {
            self::$seen = count(get_included_files());
        }
        return null;
    }
}
