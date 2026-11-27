<?php

declare(strict_types=1);

namespace App;

/** プロセスの中で数を数える。静的プロパティに状態を持つ。 */
final class Counter
{
    private static int $count = 0;

    public static function increment(): int
    {
        return ++self::$count;
    }
}
