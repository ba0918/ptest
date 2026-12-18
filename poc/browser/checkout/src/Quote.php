<?php
namespace Shop;

final class Quote
{
    public static function calculate(string $sku, int $quantity, string $zone, string $code): array
    {
        $subtotal = Catalog::price($sku) * $quantity;
        $discount = Coupons::apply($code, $subtotal);
        $net = $subtotal - $discount;
        $delivery = Delivery::fee($zone, $subtotal);
        $tax = Tax::amount($net, $delivery);
        $total = $net + $delivery + $tax;
        return [$subtotal, $discount, $delivery, $tax, $total];
    }
}
