<?php

declare(strict_types=1);

namespace Ptest\Internal;

/**
 * 失敗した試行の選択の並びを、短く、小さくする。候補と今の反例の並びを `$try` に渡し、`$try` は、候補で
 * 実行して元と同じ失敗になり、使った選択の並びが今の反例より小さければ、使った並びを返す(採らなければ
 * null)。候補の順は並びの内容だけで決まるので、同じ並びからは同じ手順で進む。
 */
final class Shrinker
{
    /** @var list<int> 今の反例の並び。 */
    private array $best;

    /**
     * @var array<string, true> 試した候補の並びのハッシュ(同じ候補を2回実行しない)。並びそのものを持つと、
     * 長い並びではメモリが並びの長さの2乗で増える。
     */
    private array $tried = [];

    /**
     * @param list<int> $best
     * @param \Closure(list<int>, list<int>): ?list<int> $try
     * @param \Closure(): bool $more 新しい候補を始めてよいか(上限時間の前か)
     */
    public function __construct(array $best, private readonly \Closure $try, private readonly \Closure $more)
    {
        $this->best = $best;
    }

    /** 小さくできなくなるか、候補を始められなくなるまで縮小する。 */
    public function run(): void
    {
        do {
            $before = $this->best;
            $this->deleteBlocks();
            $this->zeroBlocks();
            $this->minimizeEach();
        } while ($this->best !== $before && ($this->more)());
    }

    /** 連続する選択をまとめて消す(リストの要素と、その前の続けるかの選択など)。 */
    private function deleteBlocks(): void
    {
        foreach ([8, 4, 2, 1] as $size) {
            for ($i = count($this->best) - $size; $i >= 0; $i--) {
                $candidate = $this->best;
                array_splice($candidate, $i, $size);
                if (!$this->attempt($candidate)) {
                    return;
                }
                $i = min($i, count($this->best) - $size + 1);
            }
        }
    }

    /** 連続する選択をまとめて 0(一番小さい選択)にする。 */
    private function zeroBlocks(): void
    {
        foreach ([8, 4, 2] as $size) {
            for ($i = 0; $i + $size <= count($this->best); $i++) {
                $block = array_slice($this->best, $i, $size);
                if (max($block) === 0) {
                    continue;
                }
                $candidate = $this->best;
                array_splice($candidate, $i, $size, array_fill(0, $size, 0));
                if (!$this->attempt($candidate)) {
                    return;
                }
            }
        }
    }

    /** 選択を1つずつ、同じ失敗のままでいられる一番小さい値に近づける(二分探索)。 */
    private function minimizeEach(): void
    {
        for ($i = 0; $i < count($this->best); $i++) {
            $high = $this->best[$i];
            if ($high === 0) {
                continue;
            }
            $low = 0;
            while ($low < $high && $i < count($this->best)) {
                $middle = $low + intdiv($high - $low, 2);
                $candidate = $this->best;
                $candidate[$i] = $middle;
                if (!($this->more)()) {
                    return;
                }
                if ($this->accepts($candidate)) {
                    $high = $i < count($this->best) ? min($middle, $this->best[$i]) : 0;
                } else {
                    $low = $middle + 1;
                }
            }
            // まず二分探索で大きく縮め、失敗する範囲が飛び飛びでも小さな値を取りこぼさないようにする。
            for ($small = 0; $small <= 2 && $small < ($this->best[$i] ?? 0); $small++) {
                $candidate = $this->best;
                $candidate[$i] = $small;
                if (!$this->attempt($candidate)) {
                    return;
                }
            }
        }
    }

    /** 候補を試す。続けてよければ true(採ったかどうかは問わない)。 */
    private function attempt(array $candidate): bool
    {
        if (!($this->more)()) {
            return false;
        }
        $this->accepts($candidate);
        return true;
    }

    /**
     * 候補 `$candidate` を試し、採ったか。今の反例より小さくない候補と、前に試した候補は実行しない。
     *
     * @param list<int> $candidate
     */
    private function accepts(array $candidate): bool
    {
        if (self::compare($candidate, $this->best) >= 0) {
            return false;
        }
        $key = hash('xxh128', implode(',', $candidate), true);
        if (isset($this->tried[$key])) {
            return false;
        }
        $this->tried[$key] = true;
        $used = ($this->try)($candidate, $this->best);
        if ($used === null) {
            return false;
        }
        $this->best = $used;
        return true;
    }

    /**
     * 選択の並びの大小。短い方が小さく、同じ長さなら辞書順。
     *
     * @param list<int> $a
     * @param list<int> $b
     */
    public static function compare(array $a, array $b): int
    {
        return count($a) <=> count($b) ?: $a <=> $b;
    }
}
