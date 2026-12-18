<?php
namespace Shop;

final class Tax
{
    public static function amount(int $net, int $delivery): int
    {
        return intdiv($net + $delivery, 10);
    }
}
