<?php
namespace Shop;

final class Welcome
{
    public static function discount(int $subtotal): int
    {
        return min(500, $subtotal);
    }
}
