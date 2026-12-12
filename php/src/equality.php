<?php

declare(strict_types=1);

// assert_eq と assert_ne の「等しい」の判定。

namespace Ptest\Internal;

/** 追跡せずにたどった配列が、循環を疑う深さに達した(`Equality`)。 */
final class EqualityTooDeep extends \Exception
{
}

final class Equality
{
    /**
     * 配列の組を追跡せずにたどる深さの上限。配列の循環は参照でしか作れず、循環すれば必ずこの深さを超えるので、
     * 超えたら最初から追跡してたどり直す。追跡は入れ子の配列ごとに `ReflectionReference` を引くので、循環の無い
     * ふつうの値の比較が 1.2〜1.9 倍遅くなる。
     */
    private const PLAIN_DEPTH = 64;

    /** @var array<string, true> 比較中の配列の組。参照から次の参照までのキーも区別する。 */
    private array $arrays = [];
    /** @var array<string, int> 比較中の参照または「親の番号とキー」から配列の番号を引く。 */
    private array $paths = [];
    /** 追跡せずにたどっているときの、配列の深さ。 */
    private int $level = 0;
    /** 配列の組を追跡せずにたどるか。 */
    private bool $plain = true;

    /**
     * @param array<string, true> $comparing 比べている途中のオブジェクトの組。循環して同じ組に戻ったら、
     *                                       等しいと仮定する(等しくない部分があれば、そこで偽になる)。
     * @param list<mixed> $states 比べるために作った状態。比べ終わるまで残し、中のオブジェクトの ID が
     *                            別のオブジェクトに使い回されて、比べている途中の組と取り違えないようにする。
     */
    private function __construct(private array $comparing = [], private array $states = [])
    {
    }

    public static function equals(mixed $expected, mixed $actual): bool
    {
        try {
            return (new self())->compare($expected, $actual);
        } catch (EqualityTooDeep) {
            $tracked = new self();
            $tracked->plain = false;
            return $tracked->compare($expected, $actual);
        }
    }

    private function compare(mixed $a, mixed $b, ?int $left = null, ?int $right = null): bool
    {
        if (is_array($a)) {
            if (!is_array($b) || count($a) !== count($b)) {
                return false;
            }
            if ($this->plain) {
                if (++$this->level > self::PLAIN_DEPTH) {
                    throw new EqualityTooDeep();
                }
                foreach ($a as $key => $value) {
                    if (!array_key_exists($key, $b) || !$this->compare($value, $b[$key])) {
                        $this->level--;
                        return false;
                    }
                }
                $this->level--;
                return true;
            }
            foreach ($a as $key => $value) {
                if (!array_key_exists($key, $b)) {
                    return false;
                }
                if (is_array($value) && is_array($b[$key])) {
                    $depth = count($this->paths);
                    $x = $this->arrayId($a, $key, $left);
                    $y = $this->arrayId($b, $key, $right);
                    $pair = $x !== null && $y !== null ? "$x:$y" : null;
                    if ($pair !== null) {
                        if (isset($this->arrays[$pair])) {
                            continue;
                        }
                        $this->arrays[$pair] = true;
                    }
                    if (!$this->compare($value, $b[$key], $x, $y)) {
                        return false;
                    }
                    if ($pair !== null) {
                        unset($this->arrays[$pair]);
                    }
                    // 共有された部分配列を別の枝からたどるときに、前の枝の経路を残さない。
                    while (count($this->paths) > $depth) {
                        array_pop($this->paths);
                    }
                } elseif (!$this->compare($value, $b[$key])) {
                    return false;
                }
            }
            return true;
        }
        if (is_object($a)) {
            return is_object($b) && $this->compareObjects($a, $b);
        }
        return $a === $b;
    }

    private function arrayId(array $parent, int|string $key, ?int $path): ?int
    {
        $reference = \ReflectionReference::fromArrayElement($parent, $key);
        if ($reference !== null) {
            return $this->paths['r' . $reference->getId()] ??= count($this->paths) + 1;
        }
        return $path === null ? null : ($this->paths[$path . ':' . $key] ??= count($this->paths) + 1);
    }

    private function compareObjects(object $a, object $b): bool
    {
        if ($a === $b) {
            return true;
        }
        if ($a::class !== $b::class || $a instanceof \Closure || $a instanceof \UnitEnum) {
            return false;
        }
        // 初期化前の lazy object にはプロパティがまだ見えないので、比べる前に初期化する。初期化の処理が
        // 投げた例外は、そのまま外に出す
        ObjectState::initialize($a);
        ObjectState::initialize($b);
        $pair = spl_object_id($a) . ':' . spl_object_id($b);
        if (isset($this->comparing[$pair])) {
            return true;
        }
        $this->comparing[$pair] = true;
        if ($a instanceof \DateTimeInterface) {
            return self::sameInstant($a, $b) && $this->compareProperties($a, $b);
        }
        $stateA = ObjectState::builtin($a);
        $stateB = ObjectState::builtin($b);
        if ($stateA === false || $stateB === false) {
            // ptest から状態が見えない。同じインスタンスでなければ等しくない
            return false;
        }
        $this->states[] = [$stateA, $stateB];
        return $this->compare($stateA, $stateB) && $this->compareProperties($a, $b);
    }

    private function compareProperties(object $a, object $b): bool
    {
        return $this->compare(ObjectState::properties($a), ObjectState::properties($b));
    }

    /** 日時は PHP の `==` で比べる。比べられない(親のコンストラクタを呼んでいない)ものは等しくない。 */
    private static function sameInstant(\DateTimeInterface $a, \DateTimeInterface $b): bool
    {
        try {
            return $a == $b;
        } catch (\Throwable) {
            return false;
        }
    }
}

/**
 * オブジェクトの状態の取り出し方。等しさの判定と、expected と actual の文字列の両方が使い、
 * 判定が比べる状態と、文字列に出す状態を同じにする。
 */
final class ObjectState
{
    /**
     * 初期化前の lazy object(ghost と proxy)を初期化する。初期化した proxy のプロパティは、実体の
     * プロパティとして読める。
     */
    public static function initialize(object $value): void
    {
        $class = new \ReflectionClass($value);
        if ($class->isUninitializedLazyObject($value)) {
            $class->initializeLazyObject($value);
        }
    }

    /**
     * 全てのプロパティ(親クラスの private のもの、動的に足したものを含む。未初期化のものは含まない)。
     * キーは、private と protected では宣言したクラスを含む形("\0クラス名\0名前"、"\0*\0名前")。
     * 配列への変換と違い、ArrayObject などの中身や日時の値は含まない。
     *
     * @return array<array-key, mixed>
     */
    public static function properties(object $value): array
    {
        return get_mangled_object_vars($value);
    }

    /**
     * プロパティの他に組み込みのクラスが持つ状態。組み込みのクラスを継承していなければ、プロパティの他に
     * 状態は無い(null)。組み込みのクラスが `__serialize()` を持てば、利用者のクラスの上書きを通さずに
     * その結果を状態にする。それ以外は、状態を全てプロパティに持つクラスだけ null、状態が見えなければ false。
     *
     * @return array<array-key, mixed>|null|false
     */
    public static function builtin(object $value): array|null|false
    {
        $builtin = new \ReflectionClass($value);
        while (!$builtin->isInternal()) {
            $parent = $builtin->getParentClass();
            if ($parent === false) {
                return null;
            }
            $builtin = $parent;
        }
        if ($builtin->hasMethod('__serialize')) {
            try {
                $state = $builtin->getMethod('__serialize')->invoke($value);
            } catch (\Throwable) {
                return false;
            }
            return is_array($state) ? $state : false;
        }
        if ($value instanceof \stdClass || $value instanceof \Throwable) {
            return null;
        }
        return false;
    }
}
