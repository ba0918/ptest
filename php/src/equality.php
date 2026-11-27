<?php

declare(strict_types=1);

// assert_eq と assert_ne の「等しい」の判定。

namespace Ptest\Internal;

final class Equality
{
    public static function equals(mixed $expected, mixed $actual): bool
    {
        $comparing = [];
        return self::compare($expected, $actual, $comparing);
    }

    /**
     * @param array<string, true> $comparing 比べている途中のオブジェクトの組。循環して同じ組に戻ったら、
     *                                       等しいと仮定する(等しくない部分があれば、そこで偽になる)。
     */
    private static function compare(mixed $a, mixed $b, array &$comparing): bool
    {
        if (is_array($a)) {
            if (!is_array($b) || count($a) !== count($b)) {
                return false;
            }
            foreach ($a as $key => $value) {
                if (!array_key_exists($key, $b) || !self::compare($value, $b[$key], $comparing)) {
                    return false;
                }
            }
            return true;
        }
        if (is_object($a)) {
            if (!is_object($b)) {
                return false;
            }
            if ($a === $b) {
                return true;
            }
            if ($a::class !== $b::class || $a instanceof \Closure || $a instanceof \UnitEnum) {
                return false;
            }
            $pair = spl_object_id($a) . ':' . spl_object_id($b);
            if (isset($comparing[$pair])) {
                return true;
            }
            $comparing[$pair] = true;
            if (self::isBuiltinWithoutProperties($a)) {
                return $a == $b;
            }
            // 配列への変換は、親クラスの private のもの、動的に足したものを含む全てのプロパティを、
            // 宣言したクラスで区別したキーで持つ。未初期化のプロパティは含まれない。
            return self::compare((array) $a, (array) $b, $comparing);
        }
        return $a === $b;
    }

    /** 状態をプロパティとして持たない組み込みのクラス(日時など)か。 */
    public static function isBuiltinWithoutProperties(object $value): bool
    {
        return !$value instanceof \stdClass && (new \ReflectionClass($value))->isInternal();
    }
}
