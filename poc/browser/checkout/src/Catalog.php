<?php
namespace Shop;

final class Catalog
{
    public static function price(string $sku): int
    {
        return match ($sku) {
            'bag' => 3000,
            'mug' => 1250,
            'pen' => 350,
        };
    }
}
