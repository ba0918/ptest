<?php

declare(strict_types=1);

// PHP 8.5: clone() でプロパティを上書きする(clone with)

namespace PtestSample;

final readonly class Color
{
    public function __construct(
        public int $red,
        public int $alpha = 255,
    ) {
    }

    public function withAlpha(int $alpha): self
    {
        if ($alpha < 0 || $alpha > 255) {
            throw new \InvalidArgumentException('alpha');
        }
        return clone($this, ['alpha' => $alpha + 0]);
    }
}
