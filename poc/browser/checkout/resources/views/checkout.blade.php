<form wire:submit="estimate">
  <label>Product
    <select wire:model="sku">
      <option value="mug">Mug</option>
      <option value="bag">Bag</option>
      <option value="pen">Pen</option>
    </select>
  </label>
  <label>Quantity <input type="number" min="1" max="99" wire:model="quantity"></label>
  <label>Delivery
    <select wire:model="zone">
      <option value="mainland">Mainland</option>
      <option value="island">Island</option>
      <option value="pickup">Store pickup</option>
    </select>
  </label>
  <label>Coupon <input wire:model="code"></label>
  <button>Estimate</button>
  @if ($errors->any())
    <div role="alert">{{ $errors->first() }}</div>
  @elseif ($amounts)
    <p>Subtotal / Discount / Delivery / Tax / Total (JPY)</p>
    <output>{{ implode(' / ', $amounts) }}</output>
  @endif
</form>
