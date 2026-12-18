<?php
namespace Shop;

final class Mainland
{
    public static function fee(int $subtotal): int
    {
        return $subtotal >= 5000 ? 0 : 600;
    }
}
