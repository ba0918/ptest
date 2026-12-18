import { rules as base, cases as original } from '../cases.mjs';

export const instruction = `Investigate an order estimate failure. If the faulty code is already
visible you may edit immediately. Otherwise request only files you need, up to three new
files per request and six total: {"read":["Example.php"]}. Functions are excerpts, not
complete files. Submit one exact unique single-line substring replacement in visible code:
{"file":"Example.php","from":"...","to":"..."}. Change one integer, comparison operator
or local variable. Fix the cause; do not hardcode results or modify tests. Return one action.`;

export const rules = `${base}
STACK applies WELCOME first, then SAVE15 to the remainder, then a member
discount of 5% of the remaining merchandise. Round each discount down separately.
The delivery threshold still uses the original merchandise subtotal.`;

export const cases = [
  {input:['bag',2,'pickup','STACK'], expected:'6000 / 1558 / 0 / 444 / 4886'},
  {input:['mug',4,'mainland','STACK'], expected:'5000 / 1366 / 0 / 363 / 3997'},
  {input:['bag',1,'island','STACK'], expected:'3000 / 981 / 950 / 296 / 3265'},
  {input:['pen',3,'mainland','STACK'], expected:'1050 / 605 / 600 / 104 / 1149'},
  {input:['pen',1,'island','STACK'], expected:'350 / 350 / 950 / 95 / 1045'},
  ...original.slice(0,3),
];

export const faults = [
  ['Bundle.php', 'Percentage::discount($remaining)', 'Percentage::discount($subtotal)'],
  ['Quote.php', 'Delivery::fee($zone, $subtotal)', 'Delivery::fee($zone, $net)'],
  ['Member.php', 'RATE = 5', 'RATE = 8'],
];
export const brokenTotals = [
  '6000 / 1630 / 0 / 437 / 4807',
  '5000 / 1366 / 600 / 423 / 4657',
  '3000 / 1045 / 950 / 290 / 3195',
];
