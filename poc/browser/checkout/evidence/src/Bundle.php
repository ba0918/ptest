<?php
namespace Shop;

final class Bundle
{
    public static function discount(int $subtotal): int
    {
        $voucher = Welcome::discount($subtotal);
        $remaining = $subtotal - $voucher;
        $campaign = Percentage::discount($remaining);
        $member = Member::discount($remaining - $campaign);
        return $voucher + $campaign + $member;
    }
}
