<?php

declare(strict_types=1);

// assert_eq と assert_ne の「等しい」の判定。

namespace Ptest\Internal;

final class Equality
{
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
        return (new self())->compare($expected, $actual);
    }

    private function compare(mixed $a, mixed $b): bool
    {
        if (is_array($a)) {
            if (!is_array($b) || count($a) !== count($b)) {
                return false;
            }
            foreach ($a as $key => $value) {
                if (!array_key_exists($key, $b) || !$this->compare($value, $b[$key])) {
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

    private function compareObjects(object $a, object $b): bool
    {
        $opened = self::open($a, $b, $this->comparing, $this->states);
        if (is_bool($opened)) {
            return $opened;
        }
        [$sameInstant, $stateA, $stateB, $propertiesA, $propertiesB] = $opened;
        return $sameInstant && $this->compare($stateA, $stateB) && $this->compare($propertiesA, $propertiesB);
    }

    /**
     * オブジェクトの組の比べ方。等しさの判定と値の違いの計算(`Difference`)が共有し、2つが食い違わないようにする。
     * 中を見ずに決まる組では、その結果(同じインスタンスか、比べている途中の組なら true)。それ以外では、
     * 比べるものを比べる順に返す: 日時が同じ時刻か(日時でなければ true)、組み込みのクラスの状態(無ければ
     * null)、プロパティ。lazy object の初期化の処理が投げた例外は、そのまま外に出す。
     *
     * @param array<string, true> $comparing 比べている途中のオブジェクトの組
     * @param list<mixed> $states 比べるために作った状態
     * @return bool|array{bool, array<array-key, mixed>|null, array<array-key, mixed>|null, array<array-key, mixed>, array<array-key, mixed>}
     */
    public static function open(object $a, object $b, array &$comparing, array &$states): bool|array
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
        if (isset($comparing[$pair])) {
            return true;
        }
        $comparing[$pair] = true;
        if ($a instanceof \DateTimeInterface) {
            return [self::sameInstant($a, $b), null, null, ObjectState::properties($a), ObjectState::properties($b)];
        }
        $stateA = ObjectState::builtin($a);
        $stateB = ObjectState::builtin($b);
        if ($stateA === false || $stateB === false) {
            // ptest から状態が見えない。同じインスタンスでなければ等しくない
            return false;
        }
        $states[] = [$stateA, $stateB];
        return [true, $stateA, $stateB, ObjectState::properties($a), ObjectState::properties($b)];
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
