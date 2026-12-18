<?php
namespace Shop;

final class Delivery
{
    public static function fee(string $zone, int $subtotal): int
    {
        return match ($zone) {
            'pickup' => 0,
            'island' => Island::fee(),
            'mainland' => Mainland::fee($subtotal),
        };
    }
}
