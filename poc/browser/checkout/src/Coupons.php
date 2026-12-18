<?php
namespace Shop;

final class Coupons
{
    public static function apply(string $code, int $subtotal): int
    {
        return match (strtoupper(trim($code))) {
            'SAVE15' => Percentage::discount($subtotal),
            'WELCOME' => Welcome::discount($subtotal),
            default => 0,
        };
    }
}
