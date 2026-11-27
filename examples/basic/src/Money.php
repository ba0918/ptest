<?php

declare(strict_types=1);

namespace App;

/** 0 以上の金額(円)。 */
final class Money
{
    public function __construct(public readonly int $amount)
    {
        if ($amount < 0) {
            throw new \InvalidArgumentException("金額は 0 以上にしてください: {$amount}");
        }
    }

    public function add(Money $other): Money
    {
        return new Money($this->amount + $other->amount);
    }

    public function times(int $count): Money
    {
        return new Money($this->amount * $count);
    }
}
