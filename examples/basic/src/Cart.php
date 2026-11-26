<?php

declare(strict_types=1);

namespace App;

/** 商品ごとに単価と数量を持つカート。 */
final class Cart
{
    /** @var array<string, array{price: Money, quantity: int}> */
    private array $lines = [];

    public function add(string $item, Money $price, int $quantity): void
    {
        if ($quantity < 1) {
            throw new \InvalidArgumentException("数量は 1 以上にしてください: {$quantity}");
        }
        $current = $this->lines[$item]['quantity'] ?? 0;
        $this->lines[$item] = ['price' => $price, 'quantity' => $current + $quantity];
    }

    public function isEmpty(): bool
    {
        return $this->lines === [];
    }

    public function quantityOf(string $item): ?int
    {
        return $this->lines[$item]['quantity'] ?? null;
    }

    public function total(): Money
    {
        $total = new Money(0);
        foreach ($this->lines as $line) {
            $total = $total->add($line['price']->times($line['quantity']));
        }
        return $total;
    }
}
