<?php
namespace Shop;

final class Percentage
{
    public static function discount(int $subtotal): int
    {
        return intdiv($subtotal * 15, 100);
    }
}
