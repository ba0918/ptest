<?php

declare(strict_types=1);

namespace Tests\Unit\Cart;

use App\{Cart, Money};
use Ptest\{BeforeEach, CasesFrom, Skip, Test};

use function Ptest\{assert_eq, assert_false, assert_null, assert_true, context, fail};

/** 前準備で作ったカートをテストに渡す入れ物。 */
final class CartContext
{
    public Cart $cart;
}

function cart(): Cart
{
    return context(CartContext::class)->cart;
}

#[BeforeEach]
function new_cart(): void
{
    context(CartContext::class)->cart = new Cart();
}

#[Test('空のカートの合計は0円')]
function empty_cart_total_is_zero(): void
{
    assert_true(cart()->isEmpty());
    assert_eq(new Money(0), cart()->total());
}

#[Test]
function cart_with_an_item_is_not_empty(): void
{
    cart()->add('apple', new Money(100), 1);
    assert_false(cart()->isEmpty());
}

#[Test]
function item_not_in_the_cart_has_no_quantity(): void
{
    assert_null(cart()->quantityOf('pear'));
}

/** @return iterable<string, array{list<array{string, int, int}>, int}> */
function total_cases(): iterable
{
    yield 'one apple' => [[['apple', 100, 1]], 100];
    yield 'apples and a pear' => [[['apple', 100, 2], ['pear', 150, 1]], 350];
    yield 'same item twice' => [[['apple', 100, 1], ['apple', 100, 2]], 300];
}

/** @param list<array{string, int, int}> $lines */
#[Test]
#[CasesFrom('total_cases')]
function total_is_the_sum_of_the_lines(array $lines, int $expected): void
{
    foreach ($lines as [$item, $price, $quantity]) {
        cart()->add($item, new Money($price), $quantity);
    }
    assert_eq(new Money($expected), cart()->total());
}

#[Test]
#[Skip('割引の仕様がまだ決まっていない')]
function discount_is_applied(): void
{
    fail('割引はまだ作っていない');
}
