<?php

declare(strict_types=1);

// PHP 8.5: 定数式の中のクロージャと第一級呼び出し可能構文

namespace PtestSample;

#[\Attribute]
final class Check
{
    public function __construct(public \Closure $fn)
    {
    }
}

final class Validator
{
    public const TRIM = trim(...);

    #[Check(static function (int $x): bool {
        return $x > 0 && $x < 100;
    })]
    public function run(int $x, \Closure $f = static function (int $y): int { return $y * 2; }): int
    {
        return $f($x) - 1;
    }
}
