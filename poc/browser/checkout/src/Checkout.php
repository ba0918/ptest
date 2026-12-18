<?php
namespace Shop;

final class Checkout extends \Livewire\Component
{
    public string $sku = 'mug';
    public int $quantity = 1;
    public string $zone = 'mainland';
    public string $code = '';
    public array $amounts = [];

    public function estimate(): void
    {
        $this->validate([
            'sku' => 'required|in:mug,pen,bag',
            'quantity' => 'required|integer|between:1,99',
            'zone' => 'required|in:mainland,pickup,island',
            'code' => 'nullable|string|max:20',
        ]);
        $this->amounts = Quote::calculate($this->sku, $this->quantity, $this->zone, $this->code);
    }

    public function render()
    {
        return view('checkout');
    }
}
