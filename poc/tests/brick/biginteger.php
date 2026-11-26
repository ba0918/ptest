<?php

declare(strict_types=1);

// BigInteger の主な演算のテスト。

namespace PtestPoc;

use Brick\Math\BigInteger;
use Brick\Math\Exception\DivisionByZeroException;
use Brick\Math\Exception\NumberFormatException;
use Brick\Math\Exception\RoundingNecessaryException;
use Brick\Math\Exception\NegativeNumberException;
use Brick\Math\RoundingMode;

const BIG_A = '123456789012345678901234567890';
const BIG_B = '987654321098765432109876543210';

test('of: 10進文字列', function () {
    assert_str(BIG_A, BigInteger::of(BIG_A));
});

test('of: 負数と先頭の符号', function () {
    assert_str('-42', BigInteger::of('-42'));
    assert_str('42', BigInteger::of('+42'));
});

test('of: 不正な文字列は例外', function () {
    assert_throws(NumberFormatException::class, fn () => BigInteger::of('12a3'));
});

test('plus: 小さい数', function () {
    assert_str('5', BigInteger::of(2)->plus(3));
});

test('plus: 桁上がりのある大きい数', function () {
    assert_str('1111111110111111111011111111100', BigInteger::of(BIG_A)->plus(BIG_B));
});

test('plus: 符号の違う数', function () {
    assert_str('-864197532086419753208641975320', BigInteger::of(BIG_A)->plus('-' . BIG_B));
});

test('minus: 大きい数', function () {
    assert_str('-864197532086419753208641975320', BigInteger::of(BIG_A)->minus(BIG_B));
    assert_str('864197532086419753208641975320', BigInteger::of(BIG_B)->minus(BIG_A));
});

test('minus: 負数を引く', function () {
    assert_str('15', BigInteger::of(10)->minus(-5));
});

test('multipliedBy: 小さい数', function () {
    assert_str('-56', BigInteger::of(7)->multipliedBy(-8));
});

test('multipliedBy: 大きい数', function () {
    assert_str('121932631137021795226185032733622923332237463801111263526900', BigInteger::of(BIG_A)->multipliedBy(BIG_B));
});

test('dividedBy: 割り切れる', function () {
    assert_str('8', BigInteger::of(56)->dividedBy(7));
});

test('dividedBy: 割り切れないと例外', function () {
    assert_throws(RoundingNecessaryException::class, fn () => BigInteger::of(10)->dividedBy(3));
});

test('dividedBy: 丸めモード', function () {
    assert_str('4', BigInteger::of(10)->dividedBy(3, RoundingMode::Up));
    assert_str('3', BigInteger::of(10)->dividedBy(3, RoundingMode::Down));
    assert_str('4', BigInteger::of(7)->dividedBy(2, RoundingMode::HalfUp));
    assert_str('3', BigInteger::of(7)->dividedBy(2, RoundingMode::HalfDown));
    assert_str('4', BigInteger::of(7)->dividedBy(2, RoundingMode::HalfEven));
    assert_str('-4', BigInteger::of(-7)->dividedBy(2, RoundingMode::Floor));
    assert_str('-3', BigInteger::of(-7)->dividedBy(2, RoundingMode::Ceiling));
});

test('dividedBy: ゼロ除算は例外', function () {
    assert_throws(DivisionByZeroException::class, fn () => BigInteger::of(1)->dividedBy(0));
});

test('quotient と remainder: 大きい数', function () {
    assert_str('8', BigInteger::of(BIG_B)->quotient(BIG_A));
    assert_str('9000000000900000000090', BigInteger::of(BIG_B)->remainder(BIG_A));
});

test('quotient と remainder: 負数', function () {
    assert_str('-3', BigInteger::of(-7)->quotient(2));
    assert_str('-1', BigInteger::of(-7)->remainder(2));
});

test('quotientAndRemainder', function () {
    [$q, $r] = BigInteger::of(100)->quotientAndRemainder(7);
    assert_str('14', $q);
    assert_str('2', $r);
});

test('mod: 負数の剰余は正', function () {
    assert_str('1', BigInteger::of(-7)->mod(2));
    assert_str('3', BigInteger::of(-7)->mod(5));
});

test('power', function () {
    assert_str('1024', BigInteger::of(2)->power(10));
    assert_str('1', BigInteger::of(12345)->power(0));
    assert_str('-27', BigInteger::of(-3)->power(3));
    assert_str('1267650600228229401496703205376', BigInteger::of(2)->power(100));
});

test('modPow', function () {
    assert_str('445', BigInteger::of(4)->modPow(13, 497));
});

test('modInverse', function () {
    assert_str('4', BigInteger::of(3)->modInverse(11));
});

test('gcd と lcm', function () {
    assert_str('6', BigInteger::of(48)->gcd(18));
    assert_str('144', BigInteger::of(48)->lcm(18));
    assert_str('6', BigInteger::gcdAll(12, 18, 30));
});

test('sqrt', function () {
    assert_str('12', BigInteger::of(144)->sqrt());
    assert_str('11111111100', BigInteger::of('123456789876543210100')->sqrt(RoundingMode::Down));
});

test('sqrt: 負数は例外', function () {
    assert_throws(NegativeNumberException::class, fn () => BigInteger::of(-4)->sqrt());
});

test('negated と abs', function () {
    assert_str('-5', BigInteger::of(5)->negated());
    assert_str('5', BigInteger::of(-5)->abs());
});

test('比較', function () {
    $a = BigInteger::of(BIG_A);
    $b = BigInteger::of(BIG_B);
    assert_same(-1, $a->compareTo($b));
    assert_same(1, $b->compareTo($a));
    assert_same(0, $a->compareTo(BIG_A));
    assert_true($a->isLessThan($b));
    assert_true($b->isGreaterThan($a));
    assert_true($a->isLessThanOrEqualTo(BIG_A));
    assert_true($a->isGreaterThanOrEqualTo(BIG_A));
    assert_true($a->isEqualTo(BIG_A));
});

test('符号', function () {
    assert_same(-1, BigInteger::of(-3)->getSign());
    assert_same(0, BigInteger::zero()->getSign());
    assert_true(BigInteger::of(3)->isPositive());
    assert_true(BigInteger::of(-3)->isNegative());
    assert_true(BigInteger::zero()->isZero());
});

test('isEven と isOdd', function () {
    assert_true(BigInteger::of(BIG_A)->isEven());
    assert_true(BigInteger::of('-12345678901234567891')->isOdd());
});

test('min と max と sum', function () {
    assert_str('-2', BigInteger::min(5, -2, 3));
    assert_str('5', BigInteger::max(5, -2, 3));
    assert_str('6', BigInteger::sum(5, -2, 3));
});

test('fromBase と toBase', function () {
    assert_str('255', BigInteger::fromBase('ff', 16));
    assert_same('11111111', BigInteger::of(255)->toBase(2));
    assert_same('-zz', BigInteger::of(-1295)->toBase(36));
});

test('toBase: 大きい数', function () {
    assert_same('18ee90ff6c373e0ee4e3f0ad2', BigInteger::of(BIG_A)->toBase(16));
    assert_str(BIG_A, BigInteger::fromBase('18ee90ff6c373e0ee4e3f0ad2', 16));
});

test('fromArbitraryBase と toArbitraryBase', function () {
    assert_str('5', BigInteger::fromArbitraryBase('101', '01'));
    assert_same('bc', BigInteger::of(10)->toArbitraryBase('abcdefgh'));
});

test('ビット演算', function () {
    assert_str('8', BigInteger::of(12)->and(10));
    assert_str('14', BigInteger::of(12)->or(10));
    assert_str('6', BigInteger::of(12)->xor(10));
    assert_str('-13', BigInteger::of(12)->not());
});

test('ビット演算: 負数', function () {
    assert_str('4', BigInteger::of(-12)->and(6));
    assert_str('-10', BigInteger::of(-12)->or(6));
});

test('shiftedLeft と shiftedRight', function () {
    assert_str('48', BigInteger::of(3)->shiftedLeft(4));
    assert_str('3', BigInteger::of(48)->shiftedRight(4));
    assert_str('-4', BigInteger::of(-7)->shiftedRight(1));
});

test('getBitLength と getLowestSetBit と isBitSet', function () {
    assert_same(8, BigInteger::of(255)->getBitLength());
    assert_same(3, BigInteger::of(40)->getLowestSetBit());
    assert_true(BigInteger::of(40)->isBitSet(5));
    assert_false(BigInteger::of(40)->isBitSet(4));
});

test('toInt と toFloat', function () {
    assert_same(12345, BigInteger::of('12345')->toInt());
    assert_same(1.0e30, BigInteger::of('1000000000000000000000000000000')->toFloat());
});

test('fromBytes と toBytes', function () {
    assert_same("\x01\x00", BigInteger::of(256)->toBytes());
    assert_str('-1', BigInteger::fromBytes("\xff"));
    assert_str('255', BigInteger::fromBytes("\xff", false));
});

test('toScale', function () {
    assert_str('12.00', BigInteger::of(12)->toScale(2));
});

test('randomBits: 注入した乱数源で決まる', function () {
    $bytes = fn (int $n) => str_repeat("\xAB", $n);
    assert_str('43947', BigInteger::randomBits(16, $bytes));
});

test('randomRange: 注入した乱数源で範囲内', function () {
    $bytes = fn (int $n) => str_repeat("\x05", $n);
    $r = BigInteger::randomRange(10, 20, $bytes);
    assert_true($r->isGreaterThanOrEqualTo(10) && $r->isLessThanOrEqualTo(20));
});

// 以下、BigInteger の公開メソッドを一通り呼ぶために足したテスト。

test('ofNullable', function () {
    assert_same(null, BigInteger::ofNullable(null));
    assert_str('7', BigInteger::ofNullable('7'));
});

test('parse: 許可した構文だけを受け付ける', function () {
    assert_str('1200', BigInteger::parse('1.2e3', \Brick\Math\NumberSyntax::SCIENTIFIC, 10));
    assert_throws(NumberFormatException::class, fn () => BigInteger::parse('1.2e3', \Brick\Math\NumberSyntax::INTEGER, 10));
});

test('parse: 桁数の上限', function () {
    assert_throws(NumberFormatException::class, fn () => BigInteger::parse('123456', \Brick\Math\NumberSyntax::INTEGER, 5));
});

test('parseNullable', function () {
    assert_same(null, BigInteger::parseNullable(null, \Brick\Math\NumberSyntax::INTEGER, 10));
    assert_str('42', BigInteger::parseNullable('42', \Brick\Math\NumberSyntax::INTEGER, 10));
});

test('one と ten', function () {
    assert_str('1', BigInteger::one());
    assert_str('10', BigInteger::ten());
});

test('lcmAll', function () {
    assert_str('60', BigInteger::lcmAll(4, 6, 10));
});

test('nthRoot', function () {
    assert_str('3', BigInteger::of(27)->nthRoot(3));
    assert_str('-3', BigInteger::of(-27)->nthRoot(3));
    assert_str('4', BigInteger::of(100)->nthRoot(3, RoundingMode::Down));
    assert_str('5', BigInteger::of(100)->nthRoot(3, RoundingMode::Up));
});

test('nthRoot: 割り切れないと例外', function () {
    assert_throws(RoundingNecessaryException::class, fn () => BigInteger::of(100)->nthRoot(3));
});

test('clamp', function () {
    assert_str('10', BigInteger::of(5)->clamp(10, 20));
    assert_str('20', BigInteger::of(25)->clamp(10, 20));
    assert_str('15', BigInteger::of(15)->clamp(10, 20));
});

test('isNegativeOrZero と isPositiveOrZero', function () {
    assert_true(BigInteger::zero()->isNegativeOrZero());
    assert_true(BigInteger::zero()->isPositiveOrZero());
    assert_false(BigInteger::of(1)->isNegativeOrZero());
    assert_false(BigInteger::of(-1)->isPositiveOrZero());
});

test('toBigDecimal と toBigRational と toBigInteger', function () {
    assert_str('12', BigInteger::of(12)->toBigDecimal());
    assert_str('12', BigInteger::of(12)->toBigRational());
    assert_str('12', BigInteger::of(12)->toBigInteger());
});

test('toString と jsonSerialize', function () {
    assert_same('-99', BigInteger::of(-99)->toString());
    assert_same('"-99"', json_encode(BigInteger::of(-99)));
});

test('serialize と unserialize', function () {
    $s = serialize(BigInteger::of(BIG_A));
    assert_str(BIG_A, unserialize($s));
});

test('modPow: 大きい数', function () {
    assert_str('881324763952222147862110942378622324760', BigInteger::of(BIG_A)->modPow(BIG_B, '1527229998585248450016808958343740453060'));
});

test('getLowestSetBit: ゼロは null', function () {
    assert_same(null, BigInteger::zero()->getLowestSetBit());
});
