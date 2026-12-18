export const rules = `All prices are in yen. Mug 1250, bag 3000, pen 350.
SAVE15 discounts 15% of merchandise rounded down. WELCOME deducts up to 500.
Pickup is free. Mainland delivery costs 600, waived at a merchandise subtotal
of 5000 or more before discounts. Island delivery is always 950.
Tax is 10% of discounted merchandise plus delivery, rounded down once.
Display subtotal, discount, delivery, tax and total, in that order.`;

export const cases = [
  {input:['mug',4,'mainland','WELCOME'], expected:'5000 / 500 / 0 / 450 / 4950'},
  {input:['bag',1,'pickup','SAVE15'], expected:'3000 / 450 / 0 / 255 / 2805'},
  {input:['bag',1,'island',''], expected:'3000 / 0 / 950 / 395 / 4345'},
  {input:['pen',1,'pickup','WELCOME'], expected:'350 / 350 / 0 / 0 / 0'},
  {input:['pen',3,'mainland','SAVE15'], expected:'1050 / 157 / 600 / 149 / 1642'},
  {input:['bag',2,'island','WELCOME'], expected:'6000 / 500 / 950 / 645 / 7095'},
  {input:['mug',3,'mainland',''], expected:'3750 / 0 / 600 / 435 / 4785'},
  {input:['mug',4,'mainland',''], expected:'5000 / 0 / 0 / 500 / 5500'},
];

export const faults = [
  ['Mainland.php', '>= 5000', '> 5000'],
  ['Percentage.php', '* 15', '* 10'],
  ['Quote.php', 'Tax::amount($net, $delivery)', 'Tax::amount($net, 0)'],
];

export const brokenTotals = [
  '5000 / 500 / 600 / 510 / 5610',
  '3000 / 300 / 0 / 270 / 2970',
  '3000 / 0 / 950 / 300 / 4250',
];
