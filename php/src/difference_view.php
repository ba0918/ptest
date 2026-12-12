<?php

declare(strict_types=1);

// 値の違い(`Difference`)から作る、JSONL の `differences` の要素と、text 形式の差分の元になる行。
// text 形式では、違いのある枝だけを 1 要素 1 行に整形した期待した値と実際の値の行を作り、本体が行の diff を
// 取る。違う要素の前後 CONTEXT 件を出し、それより離れた要素は、どこからどこまでかを書いた1行に省く。

namespace Ptest\Internal;

use function array_is_list, array_key_exists, array_keys, array_slice, count, is_array, is_int, is_object, is_string,
    ksort, max, min, spl_object_id, str_repeat, str_starts_with, strlen, strpos, strrpos, substr;

final class DifferenceView
{
    /** text 形式の差分の行の数の上限(先頭の2行と最後の行を含む)。 */
    public const LINES = 1000;
    /** text 形式の差分の1行の長さ(バイト)の上限(行の頭の印を含む)。 */
    public const LINE = 2000;
    /** text 形式の1行に入れる値の長さ(バイト)の上限。キーと字下げと印を足しても LINE に収まるように。 */
    public const CELL = 1800;
    /** 場所と行の頭に書くキーとプロパティの名前の長さ(バイト)の上限。 */
    public const KEY = 300;
    /**
     * 1つの報告で値を書く手間の上限(`Export::brief()` の数え方)。違う値そのもの(JSONL の `expected` と `actual`、
     * text 形式の違う行の値)と、text 形式の違いの無い要素の行(違う行の前後の行)が、JSONL と text 形式を通して
     * 1つを共有する(別々に持つと、違いを探す手間と合わせて時間の上限を超えた)。違う値は、違いの順に、残りが
     * あるうちは今と同じ規則で書き、使い切った後の違いは短く書く(配列は件数、オブジェクトは省略、文字列は最初に
     * 違うバイトを含む 100 バイト)。どちらで書くかは違いごとに1度だけ決め、両方の形式で同じにする。違いの無い
     * 要素の行は、使い切った後は配列とオブジェクトの中を書かず、文字列を 100 バイトで切る。
     */
    public const RENDER = 10_000;
    /** text 形式の行の頭に、本体が付ける字下げ(3 文字)と印(`- `、`+ `、`  `)の長さ。 */
    private const MARK = 5;

    /** @var array<int, array<int, true>> 入れ物の番号 => 違いを含んだ子の位置 */
    private static array $marked = [];
    /** @var array<int, array{object, string}> text 形式の行を作る間に書いたオブジェクト(`cell()`)。番号が使い回されないよう、オブジェクトも持つ */
    private static array $cells = [];
    /** 書いている間の、値を書く手間の残り(`RENDER`)。書き終えたら `Difference::$render` に戻す。 */
    private static int $work = 0;
    /** 書いている報告の違い(違いごとに決めた書き方を持つ)。 */
    private static ?Difference $current = null;
    /** @var array<string, array<string, list<string>>> クラス => そのクラスと親の private プロパティ(`privates()`) */
    private static array $privates = [];

    // ---------------------------------------------------------------- 場所と値

    /** 配列のキーの書き方。`$max` バイトより長いキーは `$max` バイトで切り、長さを添える。 */
    public static function keyText(int|string $key, int $max = self::KEY): string
    {
        if (is_int($key)) {
            return (string) $key;
        }
        $text = self::cut(Export::key(substr($key, 0, $max)), $max);
        return strlen($key) > $max ? $text . ' /* 長さ ' . strlen($key) . ' */' : $text;
    }

    /** プロパティのキーの、宣言したクラスを除いた名前。 */
    private static function shortName(int|string $key): string
    {
        return is_string($key) && str_starts_with($key, "\0") ? substr($key, strrpos($key, "\0") + 1) : (string) $key;
    }

    /**
     * プロパティの名前。親と子のクラスに同じ名前の private プロパティがあるときだけ(`$shadowed` にある名前)、
     * 宣言したクラスを含む PHP の内部の名前をエスケープして書き、違うプロパティが同じ場所に見えないようにする。
     * `$max` バイトより長い名前は切る。
     *
     * @param array<string, true> $shadowed
     */
    public static function propertyName(int|string $key, array $shadowed, int $max = self::KEY): string
    {
        $name = self::shortName($key);
        $shown = isset($shadowed[$name]) ? (string) $key : $name;
        return self::cut(Export::name(substr($shown, 0, $max)), $max);
    }

    /**
     * 期待した値と実際の値のオブジェクトの組で、宣言したクラスを含めて書くプロパティの名前。どちらかの側に、
     * 同じ名前のプロパティが2つ以上あるもの。同じ名前が2つ以上になるのは、クラスかその親に同じ名前の private
     * プロパティがあるときだけなので、それらの内部の名前だけを確かめる(プロパティの数によらない手間で)。
     *
     * @param array<array-key, mixed> $e 期待した値のプロパティ
     * @param array<array-key, mixed> $a 実際の値のプロパティ
     * @return array<string, true>
     */
    public static function shadowed(object $object, array $e, array $a): array
    {
        $privates = self::$privates[$object::class] ??= self::privates($object);
        $shadowed = [];
        foreach ($privates as $name => $keys) {
            $found = 0;
            foreach ([$name, "\0*\0" . $name, ...$keys] as $key) {
                if (array_key_exists($key, $e) || array_key_exists($key, $a)) {
                    $found++;
                }
            }
            if ($found > 1) {
                $shadowed[$name] = true;
            }
        }
        return $shadowed;
    }

    /**
     * クラスとその親が宣言した private プロパティの、名前ごとの内部の名前("\0クラス名\0名前")。
     *
     * @return array<string, list<string>>
     */
    private static function privates(object $object): array
    {
        $privates = [];
        for ($class = new \ReflectionClass($object); $class !== false; $class = $class->getParentClass()) {
            foreach ($class->getProperties(\ReflectionProperty::IS_PRIVATE) as $property) {
                if (!$property->isStatic() && $property->getDeclaringClass()->name === $class->name) {
                    $privates[$property->name][] = "\0" . $class->name . "\0" . $property->name;
                }
            }
        }
        return $privates;
    }

    /**
     * text 形式の、違いの無い要素の行に入れる値。書く手間を `RENDER` の残りから引く。オブジェクトは、同じインスタンスを
     * 1度だけ書く(同じインスタンスを並べたリストの前後の行で、行の数だけ書き直さないように)。
     */
    private static function cell(mixed $value): string
    {
        if (!is_object($value)) {
            return self::cut(Export::brief($value, self::CELL, self::$work), self::CELL);
        }
        $id = spl_object_id($value);
        if (!isset(self::$cells[$id])) {
            self::$cells[$id] = [$value, self::cut(Export::brief($value, self::CELL, self::$work), self::CELL)];
        }
        return self::$cells[$id][1];
    }

    /**
     * 違い `$entry` の値の全体を書くか(そうでなければ短く書く)。違いごとに1度だけ、そのときの `RENDER` の残りで
     * 決め、JSONL と text 形式で同じにする。
     *
     * @param array<string, mixed> $entry
     */
    private static function whole(array $entry): bool
    {
        return self::$current === null || (self::$current->whole[$entry['n']] ??= self::$work > 0);
    }

    /**
     * 片方にしか無い違いの値か、文字列でない違う値。全体を書くなら(`whole()`)今と同じく書いてその手間を引き、
     * そうでなければ短く書く。
     *
     * @param array<string, mixed> $entry
     */
    private static function single(array $entry, mixed $value, int $max = Export::MAX_TOTAL): string
    {
        if (self::whole($entry)) {
            return Export::measured($value, self::$work, $max);
        }
        $spent = 0;
        return Export::brief($value, $max, $spent);
    }

    /**
     * 違い `$entry` の2つの値の文字列。切り詰めると同じ文字列になるもの(NAN、中身を出せない同じクラスの
     * オブジェクトなど)には、違いが分かるように注記を添える。長い文字列は、最初に違うバイトの前後を出す。
     *
     * @param array<string, mixed> $entry
     * @return array{string, string}
     */
    private static function pair(array $entry, ?int $max): array
    {
        $expected = $entry['e'];
        $actual = $entry['a'];
        if (is_string($expected) && is_string($actual)) {
            $short = !self::whole($entry);
            $at = $entry['at'] ?? null;
            // JSONL と text 形式で同じに書く組は、1度だけ書く(UTF-8 として正しくないバイトの長い文字列では、
            // エスケープが値を書く手間の大半になる)。手間は、書き直したときと同じく両方で引く
            $kept = self::$current !== null && Export::roomless($at, $short) ? self::$current->literals[$entry['n']] ?? null : null;
            [$x, $y] = $kept ?? [
                Export::differing($expected, $actual, $max, $at, $short),
                Export::differing($actual, $expected, $max, $at, $short),
            ];
            if ($kept === null && self::$current !== null && Export::roomless($at, $short)) {
                self::$current->literals[$entry['n']] = [$x, $y];
            }
            self::$work -= Export::literalWork($x) + Export::literalWork($y);
        } else {
            $x = self::single($entry, $expected, $max ?? Export::MAX_TOTAL);
            $y = self::single($entry, $actual, $max ?? Export::MAX_TOTAL);
        }
        if ($max !== null) {
            $x = self::cut($x, $max);
            $y = self::cut($y, $max);
        }
        if ($x === $y) {
            $note = ' /* 表示は同じだが等しくない */';
            $y = ($max === null ? $y : self::cut($y, $max - strlen($note))) . $note;
        }
        return [$x, $y];
    }

    /**
     * `$text` を `$max` バイト以内にする。長ければ、省いたバイト数の注記を含めて `$max` バイトに収める。
     */
    public static function cut(string $text, int $max): string
    {
        if (strlen($text) <= $max) {
            return $text;
        }
        // 注記の長さは、省くバイト数が一番大きい場合の桁で見積もる
        $room = $max - strlen(' /* 後ろの ' . strlen($text) . ' バイトを省略 */');
        $kept = Export::head($text, $room);
        return $kept . ' /* 後ろの ' . (strlen($text) - strlen($kept)) . ' バイトを省略 */';
    }

    // ---------------------------------------------------------------- JSONL

    /**
     * JSONL の `differences` の要素。
     *
     * @return list<array<string, string|int>>
     */
    public static function entries(Difference $difference): array
    {
        Export::remember();
        self::$current = $difference;
        self::$work = $difference->render;
        try {
            return self::rows($difference);
        } finally {
            Export::forget();
            $difference->render = self::$work;
            self::$current = null;
        }
    }

    /**
     * @return list<array<string, string|int>>
     */
    private static function rows(Difference $difference): array
    {
        $rows = [];
        foreach ($difference->entries as $entry) {
            $row = [];
            if (isset($entry['line'])) {
                if ($entry['path'] !== '') {
                    $row['path'] = self::cut($entry['path'], self::LINE);
                }
                $row['line'] = $entry['line'];
                $expected = $entry['hasE'] ? [$entry['se'], ...$entry['e']] : null;
                $actual = $entry['hasA'] ? [$entry['sa'], ...$entry['a']] : null;
                $short = !self::whole($entry);
                foreach (['expected' => [$expected, $actual], 'actual' => [$actual, $expected]] as $side => [$line, $other]) {
                    if ($line !== null) {
                        $row[$side] = Export::lineLiteral($line[0], $line[1], $line[2], $other, $entry['at'] ?? null, $short);
                        self::$work -= Export::literalWork($row[$side]);
                    }
                }
            } else {
                $row['path'] = self::cut($entry['path'], self::LINE);
                if ($entry['hasE'] && $entry['hasA']) {
                    [$row['expected'], $row['actual']] = self::pair($entry, null);
                } elseif ($entry['hasE']) {
                    $row['expected'] = self::single($entry, $entry['e']);
                } else {
                    $row['actual'] = self::single($entry, $entry['a']);
                }
            }
            $rows[] = $row;
        }
        return $rows;
    }

    // ---------------------------------------------------------------- text 形式

    /**
     * 期待した値と実際の値の、違いのある枝だけを整形した行。行の diff は本体が取る。
     *
     * @return array{list<string>, list<string>}
     */
    public static function lines(Difference $difference): array
    {
        Export::remember();
        self::$current = $difference;
        self::$work = $difference->render;
        try {
            return self::text($difference);
        } finally {
            Export::forget();
            self::$cells = [];
            $difference->render = self::$work;
            self::$current = null;
        }
    }

    /**
     * @return array{list<string>, list<string>}
     */
    private static function text(Difference $difference): array
    {
        // 記録した違い(と、やめた所)の段を、入れ物の番号でつないだ木
        $root = ['kids' => [], 'leaves' => [], 'item' => null];
        $marks = $difference->entries;
        $stopPath = [];
        if ($difference->stopAt !== null) {
            $marks[] = ['stop' => true, 'levels' => $difference->stopAt[0]];
            foreach ($difference->stopOrds as $id => $o) {
                $stopPath[$id] = [$o, isset($difference->extrasLeft[$id])];
            }
        }
        foreach ($marks as $entry) {
            $node = &$root;
            foreach ($entry['levels'] as $item) {
                // 省いた段は、表示する入れ物とまとめない
                $id = isset($item['skip']) ? 's' . $item['id'] : $item['id'];
                $node['kids'][$id] ??= ['kids' => [], 'leaves' => [], 'item' => $item];
                $node = &$node['kids'][$id];
            }
            if (!isset($entry['stop'])) {
                $node['leaves'][] = $entry;
            }
            unset($node);
        }
        // 表示する入れ物の、違いを含んだ子(同じ行として省かない)
        self::$marked = [];
        $shown = [];
        foreach ($marks as $entry) {
            foreach ($entry['levels'] as $item) {
                $shown[$item['id']] = true;
            }
        }
        foreach ($difference->marks as $mark => $_) {
            if (isset($shown[$mark & 0xFFFFFFFF])) {
                self::$marked[$mark & 0xFFFFFFFF][$mark >> 32] = true;
            }
        }
        $E = [];
        $A = [];
        self::leaves($root['leaves'], '', $E, $A, 0, $stopPath);
        foreach ($root['kids'] as $kid) {
            self::node($kid, '', $E, $A, 0, $stopPath);
        }
        self::$marked = [];
        $limit = self::LINE - self::MARK;
        foreach ($E as $i => $line) {
            $E[$i] = self::cut($line, $limit);
        }
        foreach ($A as $i => $line) {
            $A[$i] = self::cut($line, $limit);
        }
        return [$E, $A];
    }

    /**
     * 両方がもう LINES 行ある。その後の行は、行の diff の結果で LINES 行目より後ろになり、切り捨てられるので、
     * 作るのをやめる。
     *
     * @param list<string> $E
     * @param list<string> $A
     */
    private static function full(array $E, array $A): bool
    {
        return count($E) >= self::LINES && count($A) >= self::LINES;
    }

    /**
     * @param array<string, mixed> $tree
     * @param list<string> $E
     * @param list<string> $A
     * @param array<int, array{int, bool}> $stopPath
     */
    private static function node(array $tree, string $label, array &$E, array &$A, int $indent, array $stopPath): void
    {
        if (self::full($E, $A)) {
            return;
        }
        $pad = str_repeat('  ', $indent);
        $item = $tree['item'];
        if (isset($item['skip'])) {
            // 深い入れ子の省いた段。最初と最後の段の場所を書き、その下の段を続ける
            foreach ($tree['kids'] as $kid) {
                $hidden = $kid['item']['depth'] - $item['depth'];
                $range = $hidden > 1 ? $item['seg'] . ' 〜 ' . $kid['item']['before'] : $item['seg'];
                $E[] = $A[] = $pad . '... (' . $range . ' の ' . $hidden . ' 段を省略)';
                self::node($kid, $kid['item']['seg'] . ' => ', $E, $A, $indent + 1, $stopPath);
            }
            return;
        }
        $stop = $stopPath[$item['id']] ?? null;
        if (is_object($item['e'])) {
            $E[] = $pad . $label . '\\' . Export::name($item['e']::class) . ' {';
            $A[] = $pad . $label . '\\' . Export::name($item['a']::class) . ' {';
            $properties = [];
            foreach ($tree['kids'] as $id => $kid) {
                if ($kid['item']['o'] === -1) {
                    self::node($kid, '__serialize() => ', $E, $A, $indent + 1, $stopPath);
                } else {
                    $properties[$id] = $kid;
                }
            }
            self::block(ObjectState::properties($item['e']), ObjectState::properties($item['a']), true, $properties,
                $tree['leaves'], $E, $A, $indent + 1, $stop, $stopPath, null, self::$marked[$item['id']] ?? [], $item['shadowed']);
            $E[] = $A[] = $pad . '}';
            return;
        }
        $E[] = $A[] = $pad . $label . '[';
        self::block($item['e'], $item['a'], false, $tree['kids'], $tree['leaves'], $E, $A, $indent + 1, $stop, $stopPath,
            $item['shift'], self::$marked[$item['id']] ?? [], []);
        $E[] = $A[] = $pad . ']';
    }

    /**
     * リストの行の位置を、両方の値の位置にする。位置で対応付けた部分、片方にしか無い要素(抜けたか増えた)、
     * 後ろの等しい部分(`$shift` = その始まり)の順に並ぶ。
     *
     * @param array{int, int}|null $shift
     * @return array{?int, ?int} 期待した値と実際の値の中の位置
     */
    private static function aligned(int $row, int $na, int $nb, ?array $shift): array
    {
        [$ma, $mb] = $shift ?? [$na, $nb];
        $lo = min($ma, $mb);
        $hi = max($ma, $mb);
        if ($row < $lo) {
            return [$row, $row];
        }
        if ($row < $hi) {
            return $ma > $mb ? [$row, null] : [null, $row];
        }
        return [$row - $hi + $ma, $row - $hi + $mb];
    }

    /**
     * 省いた行 `$from` 〜 `$to` の1行。それぞれの値の中の位置で書く(`... ([3] 〜 [9] は同じ)`)。前で抜けたか
     * 増えた要素があり、実際の値の中の位置が違えば、それも書く(`... ([3] 〜 [9] は同じ。実際の側では [2] 〜 [8])`)。
     *
     * @param array{int, int}|null $shift
     * @param callable(int): string $name
     */
    private static function gapLine(int $from, int $to, int $na, int $nb, ?array $shift, callable $name, string $what, string $unit = ''): string
    {
        [$ma, $mb] = $shift ?? [$na, $nb];
        $lo = min($ma, $mb);
        $hi = max($ma, $mb);
        $sides = [];
        foreach ([0, 1] as $side) {
            $f = self::aligned($from, $na, $nb, $shift)[$side] === null ? $hi : $from;
            $t = self::aligned($to, $na, $nb, $shift)[$side] === null ? $lo - 1 : $to;
            if ($f <= $t) {
                $x = self::aligned($f, $na, $nb, $shift)[$side];
                $y = self::aligned($t, $na, $nb, $shift)[$side];
                $sides[$side] = ($x === $y ? $name($x) : $name($x) . ' 〜 ' . $name($y)) . $unit;
            }
        }
        if (!isset($sides[1]) || ($sides[0] ?? null) === $sides[1]) {
            return '... (' . ($sides[0] ?? '') . $what . ')';
        }
        return isset($sides[0])
            ? '... (' . $sides[0] . $what . '。実際の側では ' . $sides[1] . ')'
            : '... (実際の側の ' . $sides[1] . $what . ')';
    }

    /**
     * 1つの入れ物の要素: 違いのある要素(開いた入れ物か、違い)、その前後 CONTEXT 件、それ以外の続く要素を
     * まとめた1行。
     *
     * @param array<array-key, mixed> $cE
     * @param array<array-key, mixed> $cA
     * @param array<array-key, array<string, mixed>> $kids
     * @param list<array<string, mixed>> $leaves
     * @param list<string> $E
     * @param list<string> $A
     * @param array{int, bool}|null $stop
     * @param array<int, array{int, bool}> $stopPath
     * @param array{int, int}|null $shift
     * @param array<int, true> $marked
     * @param array<string, true> $shadowed 宣言したクラスを含めて書くプロパティの名前(`shadowed()`)
     */
    private static function block(array $cE, array $cA, bool $isProperties, array $kids, array $leaves, array &$E, array &$A,
        int $indent, ?array $stop, array $stopPath, ?array $shift, array $marked, array $shadowed): void
    {
        $pad = str_repeat('  ', $indent);
        $isList = !$isProperties && array_is_list($cE) && array_is_list($cA);
        // リストの位置は、違う要素(開いた入れ物、違う行)にだけ書く。前後の要素の行は、両方の側で同じ1行にする
        $label = $isProperties ? fn ($k) => '->' . self::propertyName($k, $shadowed) . ' => ' : fn ($k) => self::keyText($k) . ' => ';
        $same = $isList ? fn ($k) => '' : $label;
        // 違いのある要素を位置ごとに: 期待した値の順、その後に実際の値の側にだけあるキー
        $focus = [];
        foreach ($kids as $kid) {
            $focus[$kid['item']['o']]['key'] = $kid['item']['key'];
            $focus[$kid['item']['o']]['kids'][] = $kid;
        }
        foreach ($leaves as $entry) {
            $focus[$entry['o']]['key'] = $entry['key'];
            $focus[$entry['o']]['leaves'][] = $entry;
        }
        $nE = count($cE);
        $n = $isList ? max($nE, count($cA)) : max($nE, $focus === [] ? 0 : max(array_keys($focus)) + 1);
        $stopPos = $stop === null ? null : $stop[0];
        $show = [];
        foreach ($focus as $o => $_) {
            // 前後の行は、やめた所より前まで(その後ろは比べていない)
            $to = min($n - 1, $o + Difference::CONTEXT, $stopPos === null ? PHP_INT_MAX : $stopPos - 1);
            for ($r = max(0, $o - Difference::CONTEXT); $r <= $to; $r++) {
                $show[$r] = true;
            }
            $show[$o] = true;
        }
        foreach ($marked as $o => $_) {
            $show[$o] = true;
        }
        ksort($show);
        // 表示する位置と、省く範囲の両端のキー。map では、期待した値の続く範囲を切り出して引く
        $keyAt = [];
        if (!$isList) {
            $need = [0 => true, $nE - 1 => true];
            if ($stopPos !== null) {
                $need[$stopPos - 1] = $need[$stopPos] = true;
            }
            foreach ($show as $o => $_) {
                $need[$o - 1] = $need[$o] = $need[$o + 1] = true;
            }
            ksort($need);
            $run = null;
            foreach (array_keys($need) + [PHP_INT_MAX => PHP_INT_MAX] as $r) {
                if ($r < 0) {
                    continue;
                }
                if ($run !== null && ($r !== $run[0] + $run[1] || $r >= $nE)) {
                    $i = $run[0];
                    foreach (array_slice($cE, $run[0], $run[1], true) as $k => $_) {
                        $keyAt[$i++] = $k;
                    }
                    $run = null;
                }
                if ($r < $nE) {
                    $run = $run === null ? [$r, 1] : [$run[0], $run[1] + 1];
                }
            }
        }
        $range = function (int $from, int $to, string $what) use ($isList, $isProperties, $cE, $cA, $shift, $shadowed, &$keyAt): string {
            if ($isList) {
                return self::gapLine($from, $to, count($cE), count($cA), $shift, fn ($i) => '[' . $i . ']', ' ' . $what);
            }
            if (!isset($keyAt[$from], $keyAt[$to])) {
                // 実際の値の側にだけあるキー(期待した値の順に無い)
                return '... (' . ($to - $from + 1) . ' 件' . $what . ')';
            }
            $name = $isProperties ? fn ($k) => '->' . self::propertyName($k, $shadowed) : fn ($k) => '[' . self::keyText($k) . ']';
            return '... (' . ($from === $to ? $name($keyAt[$from]) : $name($keyAt[$from]) . ' 〜 ' . $name($keyAt[$to])) . ' ' . $what . ')';
        };
        $gap = function (int $from, int $to) use (&$E, &$A, $pad, $stopPos, $range): void {
            $cut = $stopPos === null ? $to + 1 : max($from, $stopPos);
            if ($cut > $from) {
                $E[] = $A[] = $pad . $range($from, min($cut, $to + 1) - 1, 'は同じ');
            }
            if ($to >= $cut) {
                $E[] = $A[] = $pad . $range($cut, $to, 'は比べていません');
            }
        };
        $prev = -1;
        foreach ($show as $o => $_) {
            if (self::full($E, $A)) {
                return;
            }
            if ($o > $prev + 1) {
                $gap($prev + 1, min($o, $n) - 1);
            }
            $prev = $o;
            if (isset($focus[$o])) {
                $k = $focus[$o]['key'];
                foreach ($focus[$o]['kids'] ?? [] as $kid) {
                    self::node($kid, $label($k), $E, $A, $indent, $stopPath);
                }
                self::leaves($focus[$o]['leaves'] ?? [], $label($k), $E, $A, $indent, $stopPath);
                continue;
            }
            // 違いの無い要素
            [$ke, $ka] = $isList ? self::aligned($o, count($cE), count($cA), $shift) : [$keyAt[$o] ?? null, $keyAt[$o] ?? null];
            $k = $ke ?? $ka;
            $hasE = $ke !== null && array_key_exists($ke, $cE);
            $hasA = $ka !== null && array_key_exists($ka, $cA);
            if ($hasE && $hasA && !isset($marked[$o])) {
                // 比べて等しかった要素。中の map のキーの並び順が違っても、期待した値の側で書いた同じ行にする
                $E[] = $A[] = $pad . $same($k) . self::cell($cE[$ke]) . ',';
                continue;
            }
            // 片方にしか無いか、違いを別の場所で示す要素。リストでは、それぞれの側の位置を書く
            $x = $hasE ? $pad . $label($ke) . self::cell($cE[$ke]) . ',' : null;
            $y = $hasA ? $pad . $label($ka) . self::cell($cA[$ka]) . ',' : null;
            if (isset($marked[$o]) && $x === $y) {
                $y .= ' /* 違いを含む(別の場所で表示) */';
            }
            if ($x !== null) {
                $E[] = $x;
            }
            if ($y !== null) {
                $A[] = $y;
            }
        }
        if ($prev < $nE - 1 || ($isList && $prev < $n - 1)) {
            $gap($prev + 1, ($isList ? $n : $nE) - 1);
        }
        if ($stop !== null && $stop[1]) {
            $E[] = $A[] = $pad . ($isProperties ? '... (実際の側にだけあるプロパティは比べていません)' : '... (実際の側にだけあるキーは比べていません)');
        }
    }

    /**
     * 違い(入れ物でない値か、片方にしか無い要素)の行。
     *
     * @param list<array<string, mixed>> $leaves
     * @param list<string> $E
     * @param list<string> $A
     * @param array<int, array{int, bool}> $stopPath
     */
    private static function leaves(array $leaves, string $label, array &$E, array &$A, int $indent, array $stopPath): void
    {
        if ($leaves !== [] && isset($leaves[0]['line'])) {
            self::stringBlock($leaves, $label, $E, $A, $indent);
            return;
        }
        $pad = str_repeat('  ', $indent);
        // 一番外側の値そのものには、要素の区切りを付けない
        $end = $indent === 0 && $label === '' ? '' : ',';
        foreach ($leaves as $entry) {
            if (self::full($E, $A)) {
                return;
            }
            if ($entry['hasE'] && $entry['hasA']) {
                // 行の長さの上限から字下げとキーの分を引いた長さで切り、違う所が後で切られないようにする
                [$x, $y] = self::pair($entry, min(self::CELL, self::LINE - self::MARK - strlen($pad . $label . $end)));
                $E[] = $pad . $label . $x . $end;
                $A[] = $pad . $label . $y . $end;
                if (isset($entry['trimmed'])) {
                    self::trimmed($entry['trimmed'], $E, $A, $pad);
                }
            } elseif ($entry['hasE']) {
                $E[] = $pad . $label . self::cut(self::single($entry, $entry['e'], self::CELL), self::CELL) . $end;
            } else {
                $A[] = $pad . $label . self::cut(self::single($entry, $entry['a'], self::CELL), self::CELL) . $end;
            }
        }
    }

    /**
     * 長さの違うリストの、後ろの等しい部分を取り除き切れずにやめたときの、比べた範囲と比べていない範囲の行。
     * 後ろから `$same` 件は同じで、その前は比べていない。
     *
     * @param array{int, int, int} $trimmed
     * @param list<string> $E
     * @param list<string> $A
     */
    private static function trimmed(array $trimmed, array &$E, array &$A, string $pad): void
    {
        [$same, $na, $nb] = $trimmed;
        $range = static fn (int $from, int $count): string
            => $count === 1 ? "[{$from}]" : "[{$from}] 〜 [" . ($from + $count - 1) . ']';
        $line = static function (?string $expected, ?string $actual, string $what) use ($pad): string {
            if ($expected === null) {
                return "{$pad}... (このリストの実際の側の {$actual}{$what})";
            }
            if ($actual === null || $actual === $expected) {
                return "{$pad}... (このリストの {$expected}{$what})";
            }
            return "{$pad}... (このリストの {$expected}{$what}。実際の側では {$actual})";
        };
        if ($same > 0) {
            $E[] = $A[] = $line($range($na - $same, $same), $range($nb - $same, $same), ' は同じ');
        }
        $restE = $na - $same;
        $restA = $nb - $same;
        $E[] = $A[] = $line($restE > 0 ? $range(0, $restE) : null, $restA > 0 ? $range(0, $restA) : null, ' は比べていません');
    }

    /**
     * 複数行の文字列を、行のリストのように出す: 違う行、その前後 CONTEXT 行、省いた行の範囲。入れ子の中では
     * `<<<` と `>>>` で囲む。一番外側の文字列は囲まない。
     *
     * @param list<array<string, mixed>> $leaves
     * @param list<string> $E
     * @param list<string> $A
     */
    private static function stringBlock(array $leaves, string $label, array &$E, array &$A, int $indent): void
    {
        $wrap = $indent > 0 || $label !== '';
        $pad = str_repeat('  ', $indent);
        $linePad = $wrap ? $pad . '  ' : $pad;
        // 行の長さの上限から字下げの分を引いた長さ。違う所が後で切られないように
        $room = self::LINE - self::MARK - strlen($linePad);
        $se = $leaves[0]['se'];
        $sa = $leaves[0]['sa'];
        $shift = $leaves[0]['shift'] ?? null;
        $byLine = [];
        foreach ($leaves as $entry) {
            $byLine[$entry['line']] = $entry;
        }
        $stopLine = $leaves[0]['stopLine'] ?? null;
        // 行の数と、最初に違う行とその前の行の始まりは、違いを探したときに分かっている(数え直さない)
        $na = $leaves[0]['na'];
        $nb = $leaves[0]['nb'];
        $starts = $leaves[0]['starts'];
        $n = max($na, $nb);
        $show = [];
        foreach ($byLine as $l => $_) {
            $to = min($n, $l + Difference::CONTEXT, $stopLine === null ? PHP_INT_MAX : $stopLine - 1);
            for ($o = max(1, $l - Difference::CONTEXT); $o <= $to; $o++) {
                $show[$o] = true;
            }
            $show[$l] = true;
        }
        ksort($show);
        if ($wrap) {
            $E[] = $A[] = $pad . $label . '<<<';
        }
        // 側ごとの [行番号, 位置, 行の終わり(分かっていれば)]。前にだけ進める
        $cur = [[...$leaves[0]['base'], null], [...$leaves[0]['base'], null]];
        $prev = 0;
        foreach ($show as $l => $_) {
            if (self::full($E, $A)) {
                return;
            }
            if ($l > $prev + 1) {
                self::lineGap($prev + 1, $l - 1, $stopLine, $E, $A, $linePad, $na, $nb, $shift);
            }
            $prev = $l;
            [$ie, $ia] = self::aligned($l - 1, $na, $nb, $shift);
            $entry = $byLine[$l] ?? null;
            // 違う行の位置は、違いを探したときに記録したもの
            $le = $ie === null ? null : self::lineAt($se, $cur[0], $ie + 1, $starts,
                $entry !== null && $entry['hasE'] && $ie + 1 === $l ? $entry['e'] : null);
            $la = $ia === null ? null : self::lineAt($sa, $cur[1], $ia + 1, $starts,
                $entry !== null && $entry['hasA'] && $ia + 1 === $l ? $entry['a'] : null);
            $differs = $entry !== null;
            // 違う行は、違いを探したときに求めた同じ部分の長さを使い、違いごとに決めた書き方で書く。違いの無い行は、
            // `RENDER` の残りが無ければ短く書く
            $common = $differs ? $entry['at'] : null;
            $short = $differs ? !self::whole($entry) : self::$work <= 0;
            // 違う行には、それぞれの側の行番号を書く。その分を、行の長さの上限から引く
            $numberE = $differs && $ie !== null ? self::lineNumber($ie + 1) : '';
            $numberA = $differs && $ia !== null ? self::lineNumber($ia + 1) : '';
            $x = $le === null ? null : Export::line($se, $le[0], $le[1], $differs && $la !== null ? [$sa, ...$la] : null, $room - strlen($numberE), $common, $short);
            $y = $la === null ? null : Export::line($sa, $la[0], $la[1], $differs && $le !== null ? [$se, ...$le] : null, $room - strlen($numberA), $common, $short);
            self::$work -= ($x === null ? 0 : Export::literalWork($linePad . $x)) + ($y === null ? 0 : Export::literalWork($linePad . $y));
            if ($x !== null && $x === $y && !$differs) {
                $E[] = $A[] = $linePad . $x;
                continue;
            }
            if ($x !== null) {
                $E[] = $linePad . $numberE . $x;
            }
            if ($y !== null) {
                $A[] = $linePad . $numberA . $y;
            }
        }
        if ($prev < $n) {
            self::lineGap($prev + 1, $n, $stopLine, $E, $A, $linePad, $na, $nb, $shift);
        }
        if ($wrap) {
            $E[] = $A[] = $pad . '>>>';
        }
    }

    /**
     * 複数行の文字列の違う行の頭に書く、行番号(1 から数える。省いた行の行と同じ数え方)。行の中身は数字で始まる
     * こともあるので、注記の形にして中身と分ける。
     */
    private static function lineNumber(int $number): string
    {
        return '/* ' . $number . ' 行目 */ ';
    }

    /**
     * `$text` の `$number` 行目(1 から数える)の位置と長さ。`$cur` = [行番号, 位置, 行の終わり(分かっていれば)] から
     * 前にだけ進める。分かっている行の始まり(`$starts`、行番号 => 位置)と、この行の位置と長さ(`$known`)があれば、
     * 使う(長い行を2度探さない)。
     *
     * @param array{int, int, int|null} $cur
     * @param array<int, int> $starts
     * @param array{int, int}|null $known
     * @return array{int, int}|null
     */
    private static function lineAt(string $text, array &$cur, int $number, array $starts, ?array $known): ?array
    {
        if ($known !== null) {
            $cur = [$number, $known[0], $known[0] + $known[1]];
            return $known;
        }
        while ($cur[0] < $number) {
            if (isset($starts[$cur[0] + 1])) {
                $cur = [$cur[0] + 1, $starts[$cur[0] + 1], null];
                continue;
            }
            $p = $cur[2] ?? strpos($text, "\n", $cur[1]);
            if ($p === false || $p >= strlen($text)) {
                return null;
            }
            $cur = [$cur[0] + 1, $p + 1, null];
        }
        if ($cur[2] === null) {
            $p = isset($starts[$number + 1]) ? $starts[$number + 1] - 1 : strpos($text, "\n", $cur[1]);
            $cur[2] = $p === false ? strlen($text) : $p;
        }
        return [$cur[1], $cur[2] - $cur[1]];
    }

    /**
     * 省いた行 `$from` 〜 `$to`(1 から数える行の位置)の1行。それぞれの値の中の行番号で書く。
     *
     * @param list<string> $E
     * @param list<string> $A
     * @param array{int, int}|null $shift
     */
    private static function lineGap(int $from, int $to, ?int $stopLine, array &$E, array &$A, string $pad, int $na, int $nb, ?array $shift): void
    {
        $name = fn ($i) => (string) ($i + 1);
        $cut = $stopLine === null ? $to + 1 : max($from, $stopLine);
        if ($cut > $from) {
            $E[] = $A[] = $pad . self::gapLine($from - 1, min($cut, $to + 1) - 2, $na, $nb, $shift, $name, 'は同じ', ' 行目');
        }
        if ($to >= $cut) {
            $E[] = $A[] = $pad . self::gapLine($cut - 1, $to - 1, $na, $nb, $shift, $name, 'は比べていません', ' 行目');
        }
    }
}
