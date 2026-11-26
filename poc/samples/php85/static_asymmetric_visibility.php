<?php

declare(strict_types=1);

// PHP 8.5: static プロパティの非対称可視性

namespace PtestSample;

final class Counter
{
    public private(set) static int $count = 0;

    public static function increment(): int
    {
        self::$count = self::$count + 1;
        return self::$count;
    }
}
