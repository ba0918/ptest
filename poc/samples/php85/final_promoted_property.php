<?php

declare(strict_types=1);

// PHP 8.5: コンストラクタのプロパティ昇格での final

namespace PtestSample;

class Point
{
    public function __construct(
        final public int $x,
        final public int $y = 0,
    ) {
    }

    public function length2(): int
    {
        return $this->x * $this->x + $this->y * $this->y;
    }
}
