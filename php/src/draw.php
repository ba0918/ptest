<?php

declare(strict_types=1);

// PBT のテストが値を取る `Draw` と、その裏で選択の並びを記録する仕組み。

namespace Ptest;

use Ptest\Internal\Choices;

/**
 * PBT のテストに渡す、値を取る引数。試行1つの間だけ使える。値は、取るたびに選択(範囲の付いた 0 以上の
 * 整数)の並びとして記録され、縮小では、その並びを小さくして実行し直す。テストのコードからは作れない。
 */
final class Draw
{
    private function __construct(private readonly Choices $choices)
    {
    }

    /** `$min` 以上 `$max` 以下の整数。省くと PHP の int の最小と最大。範囲の端を一定の割合で混ぜる。 */
    public function int(?int $min = null, ?int $max = null, ?string $label = null): int
    {
        $min ??= PHP_INT_MIN;
        $max ??= PHP_INT_MAX;
        if ($min > $max) {
            throw new \InvalidArgumentException("int() の最小({$min})が最大({$max})より大きくなっています");
        }
        $this->choices->open();
        $value = $this->choices->int($min, $max);
        $this->choices->took($value, $label);
        return $value;
    }

    /** `$min` 以上 `$max` 以下の有限の浮動小数点。`$special` が true なら NaN、無限大、-0.0 も混ぜる。 */
    public function float(?float $min = null, ?float $max = null, bool $special = false, ?string $label = null): float
    {
        $min ??= -PHP_FLOAT_MAX;
        $max ??= PHP_FLOAT_MAX;
        if (!is_finite($min) || !is_finite($max)) {
            throw new \InvalidArgumentException('float() の最小と最大は、有限の値にしてください(NaN と無限大は使えません)');
        }
        if ($min > $max) {
            throw new \InvalidArgumentException("float() の最小({$min})が最大({$max})より大きくなっています");
        }
        $this->choices->open();
        $value = $this->choices->float($min, $max, $special);
        $this->choices->took($value, $label);
        return $value;
    }

    /** 真偽値。 */
    public function bool(?string $label = null): bool
    {
        $this->choices->open();
        $value = $this->choices->pick(1, static fn (\Random\Randomizer $r): int => $r->getInt(0, 1)) === 1;
        $this->choices->took($value, $label);
        return $value;
    }

    /** 正しい UTF-8 の文字列。長さは文字の数。 */
    public function string(int $minLength = 0, int $maxLength = 32, ?string $label = null): string
    {
        Choices::lengths('string', $minLength, $maxLength);
        $this->choices->open();
        $value = '';
        $this->choices->repeat($minLength, $maxLength, function () use (&$value): void {
            $value .= Choices::character($this->choices->pick(Choices::CHARACTERS - 1, static fn (\Random\Randomizer $r): int => $r->getInt(0, 3) === 0
                ? $r->getInt(0, Choices::CHARACTERS - 1)
                : $r->getInt(0, 94)));
        });
        $this->choices->took($value, $label);
        return $value;
    }

    /** 0x20〜0x7E の文字だけの文字列。 */
    public function ascii(int $minLength = 0, int $maxLength = 32, ?string $label = null): string
    {
        Choices::lengths('ascii', $minLength, $maxLength);
        $this->choices->open();
        $value = '';
        $this->choices->repeat($minLength, $maxLength, function () use (&$value): void {
            $value .= Choices::character($this->choices->pick(94, static fn (\Random\Randomizer $r): int => $r->getInt(0, 94)));
        });
        $this->choices->took($value, $label);
        return $value;
    }

    /** 任意のバイト列。長さはバイトの数。 */
    public function bytes(int $minLength = 0, int $maxLength = 32, ?string $label = null): string
    {
        Choices::lengths('bytes', $minLength, $maxLength);
        $this->choices->open();
        $value = '';
        $this->choices->repeat($minLength, $maxLength, function () use (&$value): void {
            $value .= chr($this->choices->pick(255, static fn (\Random\Randomizer $r): int => $r->getInt(0, 255)));
        });
        $this->choices->took($value, $label);
        return $value;
    }

    /** UTC の `DateTimeImmutable`。秒の単位。省くと 1970-01-01 から 2100-12-31 の終わりまで。 */
    public function dateTime(?\DateTimeImmutable $min = null, ?\DateTimeImmutable $max = null, ?string $label = null): \DateTimeImmutable
    {
        $from = $min === null ? 0 : $min->getTimestamp() + ((int) $min->format('u') > 0 ? 1 : 0);
        $to = $max === null ? 4133980799 : $max->getTimestamp();
        if ($from > $to) {
            throw new \InvalidArgumentException('dateTime() の範囲に、秒の単位の時刻がありません(最小が最大より後になっています)');
        }
        $this->choices->open();
        $value = (new \DateTimeImmutable('@' . $this->choices->int($from, $to)))->setTimezone(new \DateTimeZone('UTC'));
        $this->choices->took($value, $label);
        return $value;
    }

    /**
     * `$item()` を要素の数だけ呼んだ値のリスト。`$item` の中で取った値は、このリストの値に含める。
     *
     * @template T
     * @param callable(): T $item
     * @return list<T>
     */
    public function list(callable $item, int $minLength = 0, int $maxLength = 32, ?string $label = null): array
    {
        Choices::lengths('list', $minLength, $maxLength);
        $this->choices->open();
        $value = [];
        $this->choices->nested(function () use ($item, $minLength, $maxLength, &$value): void {
            $this->choices->repeat($minLength, $maxLength, static function () use ($item, &$value): void {
                $value[] = $item();
            });
        });
        $this->choices->took($value, $label);
        return $value;
    }

    /**
     * `$candidates` の値のどれか1つ。縮小では、前の候補ほど小さいとする。
     *
     * @template T
     * @param array<array-key, T> $candidates
     * @return T
     */
    public function choice(array $candidates, ?string $label = null): mixed
    {
        if ($candidates === []) {
            throw new \InvalidArgumentException('choice() の候補が空です。候補を1つ以上渡してください');
        }
        $this->choices->open();
        $values = array_values($candidates);
        $last = count($values) - 1;
        $value = $values[$this->choices->pick($last, static fn (\Random\Randomizer $r): int => $r->getInt(0, $last))];
        $this->choices->took($value, $label);
        return $value;
    }

    /** `$condition` が false なら、その試行を捨てる。 */
    public function assume(bool $condition): void
    {
        $this->choices->open();
        if (!$condition) {
            $this->choices->discard();
        }
    }
}
