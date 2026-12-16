<?php

declare(strict_types=1);

namespace Ptest\Internal;

/**
 * 試行1つの選択の並び。値を取る関数は、値を選択(0 以上 `$max` 以下の整数)の並びとして記録する。選択は、
 * 0 に近いほど「小さい」値になるように決めてある(整数なら 0 か範囲の端に近い値、文字列とリストなら短い
 * もの)。新しい入力を作る試行は、乱数で値を作ってから、その値の選択を記録する。縮小の候補を試す試行は、
 * 与えられた並びから選択を読み、並びが尽きたら 0 を読む。
 *
 * 乱数は試行ごとに、seed、テストの ID、試行の位置だけから作る(テストのコードの `mt_srand` などに影響されない)。
 */
final class Choices
{
    /** `string()` が出す文字の数(サロゲートを除く全ての符号位置)。 */
    private const CHARACTERS = 0x110000 - 0x800;

    private const INTEGER_BOUNDARIES = [
        -129, -128, -127, -10, -2, 2, 10, 100,
        127, 128, 129, 255, 256, 257, 32767, 32768, 65535, 65536,
        2147483647, 2147483648, 4294967295, 4294967296,
    ];

    private ?\Random\Randomizer $random;

    /** @var list<int> 縮小の候補の並び。新しい入力を作る試行では空。 */
    private array $prefix;

    private int $at = 0;

    /** @var list<int> 記録した選択。 */
    public array $used = [];

    /**
     * @var list<array{label?: string, file: string, line: int, value: string}> 取った値。`list()` の中で
     * 取った値は含めない。
     */
    public array $entries = [];

    /** 値を取った回数(`list()` の中を含む)。 */
    public int $draws = 0;

    /** 今いる `list()` の深さ。 */
    private int $depth = 0;

    /** 試行が終わったか。終わった後に値を取ると `LogicException` を投げる。 */
    private bool $closed = false;

    /** `assume(false)` で捨てた試行か。テストのコードが投げた例外を捕まえても、捨てたことは変わらない。 */
    public bool $discarded = false;

    /** @param list<int> $prefix */
    private function __construct(?\Random\Randomizer $random, array $prefix)
    {
        $this->random = $random;
        $this->prefix = $prefix;
    }

    /** seed `$seed`(16 桁の 16 進)、テスト `$test` の、`$index` 回目(0 から)の実行の新しい入力。 */
    public static function random(string $seed, string $test, int $index): self
    {
        $state = hash('sha256', "{$seed}\0{$test}\0{$index}", true);
        return new self(new \Random\Randomizer(new \Random\Engine\Xoshiro256StarStar($state)), []);
    }

    /**
     * 並び `$prefix` を読む試行。
     *
     * @param list<int> $prefix
     */
    public static function replay(array $prefix): self
    {
        return new self(null, $prefix);
    }

    /** この試行の `Draw`。 */
    public function draw(): \Ptest\Draw
    {
        static $make = null;
        $make ??= \Closure::bind(static fn (Choices $choices): \Ptest\Draw => new \Ptest\Draw($choices), null, \Ptest\Draw::class);
        return $make($this);
    }

    /** 試行を終える。 */
    public function close(): void
    {
        $this->closed = true;
    }

    /** 試行を捨てる。本体の残りを実行しないように、テストのコードが捕まえにくい例外を投げる。 */
    public function discard(): never
    {
        $this->discarded = true;
        throw new Discarded();
    }

    /** 値を取れるか確かめる。試行が終わった後なら `LogicException` を投げる。 */
    public function open(): void
    {
        if ($this->closed) {
            throw new \LogicException('Draw is only valid during the trial that received it. A saved Draw cannot be used after the trial ends');
        }
    }

    /**
     * 選択を1つ読んで記録する。新しい入力では `$random` で作り、縮小の候補では並びから読む(`$max` を超える
     * 値は `$max` にする)。
     *
     * @param \Closure(\Random\Randomizer): int $random
     */
    public function pick(int $max, \Closure $random): int
    {
        if ($this->random !== null) {
            $value = $random($this->random);
        } else {
            $value = min($this->prefix[$this->at] ?? 0, $max);
            $this->at++;
        }
        $this->used[] = $value;
        return $value;
    }

    /**
     * 新しい入力では `$value` を、縮小の候補では並びの値を、選択として記録する。
     */
    private function record(int $max, int $value): int
    {
        if ($this->random === null) {
            $value = min($this->prefix[$this->at] ?? 0, $max);
            $this->at++;
        }
        $this->used[] = $value;
        return $value;
    }

    /**
     * `$min` 以上 `$max` 以下の整数。選択は、原点(範囲にあれば 0、無ければ 0 に近い端)からの向きと距離。
     */
    public function int(int $min, int $max): int
    {
        $origin = $min > 0 ? $min : ($max < 0 ? $max : 0);
        $up = $max - $origin;
        $below = $origin > $min;
        // 原点より下の値の数から 1 を引いたもの(`$origin - $min` は int を超えることがある)
        $down = $below ? $origin - 1 - $min : 0;
        $side = 0;
        $distance = 0;
        if ($this->random !== null) {
            $value = match ($this->random->getInt(0, 15)) {
                0 => $origin,
                1 => $min,
                2 => $max,
                3 => $origin < $max ? $origin + 1 : $origin,
                4 => $origin > $min ? $origin - 1 : $origin,
                5 => $min < $max ? $min + 1 : $min,
                6 => $min < $max ? $max - 1 : $max,
                7, 8, 9, 10 => self::boundary($this->random, $min, $max),
                default => $this->random->getInt($min, $max),
            };
            if ($value >= $origin) {
                $distance = $value - $origin;
            } else {
                $side = 1;
                $distance = $origin - 1 - $value;
            }
        }
        // 原点より上に値が無くても向きを選ぶ(向きを決め打ちにすると、原点を取れない)
        if ($below) {
            $side = $this->record(1, $side);
        }
        $distance = $this->record($side === 1 ? $down : $up, $distance);
        return $side === 1 ? $origin - 1 - $distance : $origin + $distance;
    }

    private static function boundary(\Random\Randomizer $random, int $min, int $max): int
    {
        $value = self::INTEGER_BOUNDARIES[$random->getInt(0, count(self::INTEGER_BOUNDARIES) - 1)];
        // 範囲外の候補を端に丸めると、狭い範囲で端に集中する。
        return $min <= $value && $value <= $max ? $value : $random->getInt($min, $max);
    }

    /** `$min` 以上 `$max` 以下の有限の浮動小数点(`$special` なら NaN、無限大、-0.0 も)。 */
    public function float(float $min, float $max, bool $special): float
    {
        if ($special) {
            $kind = $this->pick(4, static fn (\Random\Randomizer $r): int => max(0, $r->getInt(0, 15) - 11));
            if ($kind > 0) {
                return [1 => NAN, 2 => INF, 3 => -INF, 4 => -0.0][$kind];
            }
        }
        // -0.0 のビット列は負の整数なので、端の -0.0 は 0.0 にそろえる
        $min = $min == 0.0 ? 0.0 : $min;
        $max = $max == 0.0 ? 0.0 : $max;
        $origin = $min > 0.0 ? $min : ($max < 0.0 ? $max : 0.0);
        $up = self::bits($max - $origin);
        $down = self::bits($origin - $min);
        $side = 0;
        $distance = 0;
        if ($this->random !== null) {
            $r = $this->random->getInt(0, 15);
            if ($r <= 2 || $r >= 9) {
                $value = match ($r) {
                    0 => $origin,
                    1 => $min,
                    2 => $max,
                    default => null,
                };
                if ($value === null) {
                    // 指数が偏らないように、距離のビット列を一様に選ぶ
                    $side = $down > 0 && ($up === 0 || $this->random->getInt(0, 1) === 1) ? 1 : 0;
                    $distance = $this->random->getInt(0, $side === 1 ? $down : $up);
                } elseif ($value >= $origin) {
                    $distance = self::bits($value - $origin);
                } else {
                    $side = 1;
                    $distance = self::bits($origin - $value);
                }
            } else {
                $value = $this->random->getFloat($min, $max, \Random\IntervalBoundary::ClosedClosed);
                [$side, $distance] = $value >= $origin
                    ? [0, self::bits($value - $origin)]
                    : [1, self::bits($origin - $value)];
            }
            $distance = min($distance, $side === 1 ? $down : $up);
        }
        if ($down > 0 && $up > 0) {
            $side = $this->record(1, $side);
        } elseif ($down > 0) {
            $side = 1;
        }
        $distance = $this->record($side === 1 ? $down : $up, $distance);
        $d = unpack('d', pack('q', $distance))[1];
        $value = $side === 1 ? $origin - $d : $origin + $d;
        $value = max($min, min($max, $value));
        // -0.0 は出さない
        return $value == 0.0 ? 0.0 : $value;
    }

    /** 0 以上の有限の浮動小数点のビット列。この範囲では、値の大小とビット列の大小が一致する。 */
    private static function bits(float $value): int
    {
        return unpack('q', pack('d', $value))[1];
    }

    /**
     * 長さ `$min` 以上 `$max` 以下の並びの要素を、`$element` を呼んで作る。`$min` を超える要素の前に、
     * 続けるか(1)やめるか(0)の選択を置く(縮小で、要素とその選択をまとめて消せるように)。
     */
    public function repeat(int $min, int $max, \Closure $element): void
    {
        $length = 0;
        if ($this->random !== null) {
            $length = match ($this->random->getInt(0, 7)) {
                0 => $min,
                1 => $max,
                default => $this->random->getInt($min, $max),
            };
        }
        for ($i = 0; $i < $max; $i++) {
            if ($i >= $min && $this->record(1, $i < $length ? 1 : 0) === 0) {
                break;
            }
            $element();
        }
    }

    /** `$step` の中で取った値を、取った値の一覧に別に並べない(`list()` の要素)。 */
    public function nested(\Closure $step): void
    {
        $this->depth++;
        try {
            $step();
        } finally {
            $this->depth--;
        }
    }

    /** 値 `$value` を取った。`list()` の外なら、名前か呼んだ場所と一緒に記録する。 */
    public function took(mixed $value, ?string $label): void
    {
        $this->draws++;
        if ($this->depth > 0) {
            return;
        }
        $entry = [];
        if ($label !== null) {
            $entry['label'] = $label;
        }
        // 0 は Choices::took、1 は Draw の関数を呼んだ場所
        $frame = debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1] ?? [];
        $entry['file'] = (string) ($frame['file'] ?? '');
        $entry['line'] = (int) ($frame['line'] ?? 0);
        $entry['value'] = Export::value($value);
        $this->entries[] = $entry;
    }

    /** 長さの引数を確かめる。 */
    public static function lengths(string $function, int $min, int $max): void
    {
        if ($min < 0 || $max < 0) {
            throw new \InvalidArgumentException("{$function}() requires nonnegative lengths (min {$min}, max {$max})");
        }
        if ($min > $max) {
            throw new \InvalidArgumentException("{$function}() minimum length ({$min}) exceeds maximum ({$max})");
        }
    }

    /** 生成時だけ文字列の傾向を選び、縮小では通常の文字列と同じく1文字ずつ変更できるようにする。 */
    public function text(int $min, int $max, bool $ascii): string
    {
        $last = $ascii ? 94 : self::CHARACTERS - 1;
        $pattern = $this->random?->getInt(0, 15);
        $cycle = match ($pattern) {
            1 => [self::SPACE],
            2 => [$this->random->getInt(0, $last)],
            4 => $ascii ? [] : [self::CR, self::LF],
            5 => $ascii ? [] : [self::LETTER_E, 0x301],
            default => [],
        };
        $position = 0;
        $next = static function (\Random\Randomizer $r) use ($pattern, $cycle, $ascii, &$position): int {
            if ($cycle !== []) {
                return $cycle[$position++ % count($cycle)];
            }
            if ($pattern === 0) {
                return $r->getInt(0, 9);
            }
            if (!$ascii && $pattern === 3 && $position++ === 0) {
                return self::NUL;
            }
            return $r->getInt(0, !$ascii && $r->getInt(0, 3) === 0 ? self::CHARACTERS - 1 : 94);
        };
        $value = '';
        $this->repeat($min, $max, function () use ($next, $last, &$value): void {
            $value .= self::character($this->pick($last, $next));
        });
        return $value;
    }

    private const SPACE = 95 - 16;
    private const LETTER_E = 0x65 - 0x30;
    private const NUL = 95;
    private const LF = self::NUL + 10;
    private const CR = self::NUL + 13;

    /**
     * 選択 `$index` の文字(UTF-8)。0〜94 は 0x20〜0x7E の文字で、0 が `0`。それより後は、制御文字、
     * 0x80 以上の符号位置の順。
     */
    private static function character(int $index): string
    {
        if ($index < 95) {
            return chr(0x20 + ($index + 16) % 95);
        }
        $index -= 95;
        if ($index < 32) {
            return chr($index);
        }
        if ($index === 32) {
            return "\x7F";
        }
        $code = 0x80 + $index - 33;
        if ($code >= 0xD800) {
            $code += 0x800;
        }
        if ($code < 0x800) {
            return chr(0xC0 | $code >> 6) . chr(0x80 | $code & 0x3F);
        }
        if ($code < 0x10000) {
            return chr(0xE0 | $code >> 12) . chr(0x80 | $code >> 6 & 0x3F) . chr(0x80 | $code & 0x3F);
        }
        return chr(0xF0 | $code >> 18) . chr(0x80 | $code >> 12 & 0x3F) . chr(0x80 | $code >> 6 & 0x3F) . chr(0x80 | $code & 0x3F);
    }
}

/**
 * `assume(false)` で試行を捨てたときに投げる。捨てたかどうかは `Choices::$discarded` で判定するので、テストの
 * コードがこれを捕まえて続けても、その試行は捨てたものとして扱う。
 */
final class Discarded extends \Error
{
    public function __construct()
    {
        parent::__construct('Trial discarded because assume() was false');
    }
}
