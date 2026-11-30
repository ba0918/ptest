<?php

declare(strict_types=1);

// `--coverage` のときだけ php ワーカーが読み込む: 通過記録の取り出しと、ptest の拡張が計装済みのコードに差し替え
// なかったファイルの確認。
//
// 通過記録の置き場は、ptest の拡張が用意するクラス `Ptest\Internal\Coverage` の静的プロパティ `$hits` で、
// 0 のバイトを並べた文字列である。計装済みのコードは、通った行のキーの位置に `"1"` を書く
// (`\Ptest\Internal\Coverage::$hits[キー]=1;`)。置き場はプロセスの初めに1回だけ確保されるので、ここでは
// 作り直さず、書かれた位置だけを 0 に戻す。置き場の文字列を変数に写してから書き戻すと、php が文字列全体を
// 複製するので、ここでは常にプロパティを直接読み書きする。

namespace Ptest\Internal;

final class Hits
{
    /** 前回の確認で見た、拡張の差し替えなかった回数(理由ごと)。 */
    private static array $seen = ['wrapper' => 0, 'unreadable' => 0, 'mismatch' => 0];

    /** 利用者の wrapper かフィルタを通して読まれたファイルを、このプロセスで本体に知らせたか。 */
    private static bool $told = false;

    /**
     * 拡張が置き場を用意していて、その長さが `$records` か。違えば、その説明を返す。
     */
    public static function check(int $records): ?string
    {
        if (!class_exists(Coverage::class, false)) {
            return 'php ワーカーに、ptest の拡張が通過記録の置き場を用意していません(拡張が読み込まれていないか、対応表を受け取っていません)';
        }
        if (strlen(Coverage::$hits) !== $records) {
            return 'php ワーカーの通過記録の置き場の長さが、本体が渡したものと違います';
        }
        return null;
    }

    /** 通過記録を全て消す。 */
    public static function clear(): void
    {
        $at = strpos(Coverage::$hits, '1');
        while ($at !== false) {
            Coverage::$hits[$at] = "\0";
            $at = strpos(Coverage::$hits, '1', $at + 1);
        }
    }

    /** 通過記録を、キーを1つ4バイト(リトルエンディアン)で詰めて取り出し、消す。 */
    public static function take(): string
    {
        $keys = [];
        $at = strpos(Coverage::$hits, '1');
        while ($at !== false) {
            $keys[] = $at;
            Coverage::$hits[$at] = "\0";
            $at = strpos(Coverage::$hits, '1', $at + 1);
        }
        return $keys === [] ? '' : pack('V*', ...$keys);
    }

    /**
     * 前回の確認の後に、拡張が計装済みのコードに差し替えなかったファイルを調べる。計装済みのコードを読め
     * なかったか、内容が違ったなら、その説明を `unavailable` に入れる。利用者の stream wrapper かフィルタを
     * 通して読まれたファイルがあれば、このプロセスで初めてのときだけ、最初のファイルを `wrapper` に入れる。
     * 元のファイルの内容が変わっていた場合は、何もしない。
     *
     * @return array{unavailable: ?string, wrapper: ?string}
     */
    public static function skipped(): array
    {
        $skipped = Coverage::status()['skipped'];
        $found = ['unavailable' => null, 'wrapper' => null];
        foreach (['unreadable' => '読めません', 'mismatch' => 'が、本体が書いたものと違います'] as $reason => $what) {
            if ($skipped[$reason]['count'] > self::$seen[$reason]) {
                $found['unavailable'] ??= $reason === 'unreadable'
                    ? "計装の対象のファイル {$skipped[$reason]['first']} の計装済みのコードを{$what}(.ptest/ の下が、実行の途中で消されたか壊れました)"
                    : "計装の対象のファイル {$skipped[$reason]['first']} の計装済みのコード{$what}(.ptest/ の下が、実行の途中で書き換えられたか壊れました)";
            }
        }
        if (!self::$told && $skipped['wrapper']['count'] > self::$seen['wrapper']) {
            self::$told = true;
            $found['wrapper'] = (string) $skipped['wrapper']['first'];
        }
        foreach (self::$seen as $reason => $_) {
            self::$seen[$reason] = $skipped[$reason]['count'];
        }
        return $found;
    }
}
