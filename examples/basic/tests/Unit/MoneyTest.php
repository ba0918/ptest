<?php

declare(strict_types=1);

namespace Tests\Unit\Money;

use App\Money;
use Ptest\{Cases, Test, Throws};

use function Ptest\{assert_eq, assert_ne, assert_same, assert_throws};

#[Test('同じ金額の Money は等しい')]
function equal_amounts_are_equal(): void
{
    assert_eq(new Money(100), new Money(100));
}

#[Test]
function different_amounts_are_not_equal(): void
{
    assert_ne(new Money(100), new Money(200));
}

#[Test]
function add_sums_the_amounts(): void
{
    assert_same(300, (new Money(100))->add(new Money(200))->amount);
}

#[Test('掛け算は数量ぶんの金額になる')]
#[Cases([[1, 100, 100], 'bulk' => [10, 100, 1000], 'zero' => [0, 100, 0]])]
function times_multiplies_the_amount(int $count, int $amount, int $expected): void
{
    assert_same($expected, (new Money($amount))->times($count)->amount);
}

#[Test]
#[Throws(\InvalidArgumentException::class)]
function negative_amount_is_rejected(): void
{
    new Money(-1);
}

#[Test]
function rejection_tells_the_amount(): void
{
    $error = assert_throws(\InvalidArgumentException::class, static fn () => new Money(-5));
    assert_eq('金額は 0 以上にしてください: -5', $error->getMessage());
}
