<?php
namespace Shop;

final class Member
{
    private const RATE = 5;

    public static function discount(int $base): int
    {
        return intdiv($base * self::RATE, 100);
    }
}
