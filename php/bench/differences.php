<?php

declare(strict_types=1);

// assert_eq の失敗の、値の違いの計算(`Difference`)を、重い値で測る。1回の実行で1つの値を測り、結果を JSON の
// 1行で出す。値の一覧は、仕様(docs/spec/output.md の「値の違い」)が決めた時間の上限を、重い値で確かめるための
// もの。
//
//   php bench/differences.php list
//       値の名前の一覧。
//   php bench/differences.php variants
//       同じ原因の変形の名前の一覧(`VARIANTS`)。time と held で、値と同じく測れる。
//   php bench/differences.php time <値>
//       等しさの判定と、差分の報告(違いを探し、JSONL の内容と text 形式の差分の元の行を作り、本体に送る形に
//       する)の時間を、それぞれ 5 回の最小で測る。上限は等しさの判定の 2 倍 + 20 ms。仕様がこの上限を守るのは
//       入れ子の深さが 1 万段までなので、3 万段の値(名前に 30000 を含む)は上限を超えてもよい(落ちずに違いを
//       示すことを確かめる)。
//   php bench/differences.php held <値>
//       memory_limit 128M のうち約 110 MiB を使っている状態で、等しさの判定と差分の報告を行う。
//   php bench/differences.php same <値>
//       等しい版の値で、変更の前の Equality(git の 2eb5c42 の php/src/equality.php を別の名前空間に写したもの)と
//       今の Equality の等しさの判定を、同じプロセスで交互に 8 回ずつ(先に測る方を1回ごとに入れ替えて)測る。
//
// 測るときは、他の重い処理と並べずに1つずつ実行する。Xdebug と PCOV を読み込んだ状態は `-d xdebug.mode=off`、
// 拡張なしは `-n` で測る。長い文字列の値(`longStrings` と変形の一部)は作るだけで 128M を超えるので、
// `-d memory_limit=2G` を付ける(held は、値を作った後に、その上限を使っている量 + 128M にする)。

require __DIR__ . '/../ptest.php';
// 入口は値の違いのファイルを読み込まない(`assert_eq` が失敗したときに読み込む)
require_once __DIR__ . '/../src/difference.php';
require_once __DIR__ . '/../src/difference_view.php';

use Ptest\Internal\Difference;
use Ptest\Internal\DifferenceView;
use Ptest\Internal\Equality;

final class Node
{
    public function __construct(public int $v, public ?Node $next = null)
    {
    }
}

final class Holder
{
    /** @param array<int, int> $items */
    public function __construct(public array $items)
    {
    }
}

final class Entity
{
    public function __construct(public int $id, public Holder $parent)
    {
    }
}

const CASES = [
    'list600', 'records', 'linked7000', 'linked30000', 'nested30000', 'nontail30000', 'dag', 'entities1000',
    'entities3000', 'sharedmapFirst', 'wideMapNested', 'firstThenDates', 'firstThenObjects', 'firstThenArrayObjects',
    'firstThenDeep', 'firstThenLinked30000', 'firstThenSmallArrays', 'trimNested30000', 'trimNested30000Deep',
    'trimLinked7000', 'trimBig', 'recMissing5000', 'wideMissing800', 'wideMissing2000', 'wideMissing3000',
    'wideMissing6000', 'wideEnd800', 'wideFront3000', 'wideObjectAll20k', 'wideObjectAll200k', 'wideObjectFirst200k',
    'sharedWideObject20k', 'sharedWideObject200k', 'distinctSharedObjects', 'distinctSharedLongObjects',
    'distinctSharedWideObjects', 'distinctSharedWiderObjects', 'distinctSharedDeepObjects', 'distinctSharedLongStrings',
    'distinctSharedBinaryStrings', 'distinctThenObjects', 'mismatchedClasses', 'mismatchedDense', 'longStrings',
];

/**
 * 合意の重い値と同じ原因で時間がかかる変形: 違う値を書く手間(クラスの違う重い値、エスケープの多い文字列)、長い
 * 文字列と複数行の文字列の違いを探す手間、それらと違いを探す手間を重ねたもの。
 */
const VARIANTS = [
    'mismatchedDense200', 'mismatchedDeep', 'mismatchedObjects', 'mismatchedStrings', 'mismatchedQuotes', 'longStrings8m', 'longStringsEarly',
    'longBinaryStrings', 'binaryNearStart', 'longMultiline', 'longLines', 'binaryLines', 'manyBinaryLines',
    'walkStrings', 'firstPairHuge', 'firstPairHuge700', 'firstPairHugeNested', 'firstLinesHuge', 'topMultilineHuge', 'topMultilineHugeLate', 'stacked', 'stackedWorst', 'quoteContext',
    'sharedLongStrings', 'sharedLongStringsMap', 'sharedLongLines', 'sharedLongStringsAfter',
    'sharedLongStringArrays', 'sharedLongStringRecords',
];

/** 変形 `$case` の値。`$d` は `corpus()` と同じ。 */
function variant(string $case, int $d): mixed
{
    switch ($case) {
        case 'mismatchedDense200':
            // mismatchedDense を 200 件に
            $row = [];
            for ($f = 0; $f < 50; $f++) {
                $row[] = range(1, 50);
            }
            $out = [];
            for ($i = 0; $i < 200; $i++) {
                $out[] = $d === 1 ? (object) [$i, $row] : [$i, $row];
            }
            return $out;
        case 'mismatchedDeep':
            // 50 件の、期待した値は 8 段で各段 6 個の入れ子のリスト、実際の値は同じ中身のオブジェクト
            $x = 1;
            for ($k = 0; $k < 8; $k++) {
                $x = array_fill(0, 6, $x);
            }
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $out[] = $d === 1 ? (object) [$i, $x] : [$i, $x];
            }
            return $out;
        case 'mismatchedObjects':
            // 50 件の、期待した値は 50 個のオブジェクト(それぞれ 50 個のプロパティ)のリスト、実際の値は ArrayObject
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $row = [];
                for ($j = 0; $j < 50; $j++) {
                    $o = new \stdClass();
                    for ($p = 0; $p < 50; $p++) {
                        $o->{'p' . $p} = $p;
                    }
                    $row[] = $o;
                }
                $out[] = $d === 1 ? new \ArrayObject($row) : $row;
            }
            return $out;
        case 'mismatchedStrings':
            // 50 件の、期待した値は UTF-8 として正しくないバイトの長い文字列 50 個のリスト、実際の値はオブジェクト
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $row = [];
                for ($j = 0; $j < 50; $j++) {
                    $row[] = str_repeat("\xFF\x01", 1000) . $j;
                }
                $out[] = $d === 1 ? (object) $row : $row;
            }
            return $out;
        case 'mismatchedQuotes':
            // 50 件の、期待した値は引用符だけの 2000 バイトの文字列 50 個のリスト、実際の値はオブジェクト
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $row = [];
                for ($j = 0; $j < 50; $j++) {
                    $row[] = str_repeat("'", 2000) . $j;
                }
                $out[] = $d === 1 ? (object) $row : $row;
            }
            return $out;
        case 'longStrings8m':
            // 50 組の 8 MiB の文字列の、最後のバイトだけが違う
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $out[] = str_repeat(chr(97 + $i % 26), 8 << 20) . ($d === 1 ? 'Y' : 'X');
            }
            return $out;
        case 'longStringsEarly':
            // 50 組の 4 MiB の文字列の、3000 バイト目だけが違う
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $s = str_repeat(chr(97 + $i % 26), 4 << 20);
                $s[3000] = $d === 1 ? 'Y' : 'X';
                $out[] = $s;
            }
            return $out;
        case 'longBinaryStrings':
            // 50 組の、UTF-8 として正しくないバイトと制御文字だけの 4 MiB の文字列の、最後のバイトだけが違う
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $out[] = str_repeat("\xFF\x01", 2 << 20) . ($d === 1 ? "\xFE" : "\xFD");
            }
            return $out;
        case 'binaryNearStart':
            // 50 組の、UTF-8 として正しくないバイトの 6000 バイトの文字列の、2500 バイト目だけが違う
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $s = str_repeat("\xFF", 6000);
                $s[2500] = $d === 1 ? "\xFE" : "\xFD";
                $out[] = $s;
            }
            return $out;
        case 'longMultiline':
            // 50 組の、1000 バイトの行が 4000 行の文字列の、最後の行だけが違う
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $out[] = str_repeat(str_repeat(chr(97 + $i % 26), 999) . "\n", 4000) . ($d === 1 ? 'Y' : 'X');
            }
            return $out;
        case 'longLines':
            // 50 組の、2 MiB の行が 2 行の文字列の、2 行目の最後のバイトだけが違う
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $line = str_repeat(chr(97 + $i % 26), 2 << 20);
                $out[] = $line . "\n" . $line . ($d === 1 ? 'Y' : 'X');
            }
            return $out;
        case 'binaryLines':
            // 50 組の、UTF-8 として正しくないバイトの 4000 バイトの行が 3 行の文字列の、3 行目の 2500 バイト目が違う
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $line = str_repeat("\xFF", 4000);
                $last = $line;
                $last[2500] = $d === 1 ? "\xFE" : "\xFD";
                $out[] = $line . "\n" . $line . "\n" . $last;
            }
            return $out;
        case 'manyBinaryLines':
            // 1 組の、UTF-8 として正しくないバイトの 2000 バイトの行が 1000 行の文字列の、7 行ごとに1行が違う
            $out = [];
            for ($l = 0; $l < 1000; $l++) {
                $out[] = str_repeat("\xFF", 2000) . ($l % 7 === 3 && $d === 1 ? 'Y' : 'X');
            }
            return implode("\n", $out);
        case 'walkStrings':
            // 最初の違いの後に、両方の側で別々に作った、等しい 500 KiB の文字列が 600 個続く
            $out = [];
            for ($i = 0; $i < 600; $i++) {
                $out[] = str_repeat(chr(97 + $i % 26), 500 << 10) . $i;
            }
            return ['a' => $d, 'b' => $out];
        case 'firstPairHuge':
            // 配列の中の1組の 300 MiB の文字列の、最後のバイトだけが違う
            return ['s' => str_repeat('a', 300 << 20) . ($d === 1 ? 'Y' : 'X')];
        case 'firstPairHuge700':
            // 配列の中の1組の 700 MiB の改行の無い文字列の、最後のバイトだけが違う
            return ['s' => str_repeat('a', 700 << 20) . ($d === 1 ? 'Y' : 'X')];
        case 'firstPairHugeNested':
            // 要素が全てスカラーの子の配列の中の1組の 700 MiB の改行の無い文字列の、最後のバイトだけが違う
            return ['x' => ['s' => str_repeat('a', 700 << 20) . ($d === 1 ? 'Y' : 'X')]];
        case 'firstLinesHuge':
            // 配列の中の1組の、100 MiB の行が 3 行の文字列の、最後のバイトだけが違う
            $line = str_repeat('a', 100 << 20);
            return ['s' => $line . "\n" . $line . "\n" . $line . ($d === 1 ? 'Y' : 'X')];
        case 'topMultilineHuge':
        case 'topMultilineHugeLate':
            // 一番外側の、100 バイトの行が 300 万行(約 300 MiB)の文字列の、最初のバイトか最後のバイトだけが違う
            $s = str_repeat(str_repeat('a', 99) . "\n", 3_000_000) . 'X';
            if ($d === 1) {
                if ($case === 'topMultilineHuge') {
                    $s[0] = 'Y';
                } else {
                    $s[strlen($s) - 1] = 'Y';
                }
            }
            return $s;
        case 'stackedWorst':
            // 49 組の、UTF-8 として正しくないバイトの文字列の違い(2500 バイト目)の間に、等しい同じ種類の文字列が
            // 3 個ずつ(違いの無い行)。その後に、予算の残りを使い切る、等しい 3 万段の入れ子
            $out = [];
            for ($i = 0; $i < 49; $i++) {
                $s = str_repeat("\xFF", 6000) . $i;
                $s[2500] = $d === 1 ? "\xFE" : "\xFD";
                $out[] = $s;
                for ($j = 0; $j < 3; $j++) {
                    $out[] = str_repeat("\xFF", 2000) . $i . '/' . $j;
                }
            }
            $out[] = corpus('nested30000', false);
            return $out;
        case 'quoteContext':
            // 49 件の、3 段の入れ子の一番深い所の整数の違い。各段で違う要素の後に、引用符だけの 2000 バイトの文字列が
            // 6 個(違いの無い行)。その後に、予算の残りを使い切る、等しい 3 万段の入れ子
            $q = static fn (int $i, int $j): string => str_repeat("'", 2000) . $i . '/' . $j;
            $out = [];
            for ($i = 0; $i < 49; $i++) {
                $x = [$i + $d];
                for ($level = 0; $level < 3; $level++) {
                    for ($j = 0; $j < 6; $j++) {
                        $x[] = $q($i, $level * 6 + $j);
                    }
                    $x = $level < 2 ? [$x] : $x;
                }
                $out[] = $x;
            }
            $out[] = corpus('nested30000', false);
            return $out;
        case 'sharedLongStrings':
        case 'sharedLongStringsMap':
        case 'sharedLongLines':
        case 'sharedLongStringsAfter':
            // 両方の側で同じ 1 MiB の文字列(`sharedLongLines` は 1000 バイトの行が約 1000 行)を 4000 個並べたリスト
            // (`sharedLongStringsMap` は、入れ子の配列を2つ持つ map。2度中断した map の、キーの写しから続ける所を通る)
            // の後に、違う整数が1つ。`sharedLongStringsAfter` は、違う整数が先で、
            // その後に同じ文字列が並ぶ。等しさの判定は同じ文字列なので中を見ない
            static $long = [];
            $long[$case] ??= $case === 'sharedLongLines'
                ? str_repeat(str_repeat('l', 999) . "\n", 1 << 10)
                : str_repeat('s', 1 << 20);
            $out = [];
            if ($case === 'sharedLongStringsAfter') {
                $out[] = $d;
            } elseif ($case === 'sharedLongStringsMap') {
                $out = ['a' => [[1]], 'b' => [[2]]];
            }
            for ($i = 0; $i < 4000; $i++) {
                $out[$case === 'sharedLongStringsMap' ? 'k' . $i : $i + ($case === 'sharedLongStringsAfter' ? 1 : 0)] = $long[$case];
            }
            if ($case !== 'sharedLongStringsAfter') {
                $out[$case === 'sharedLongStringsMap' ? 'end' : 4000] = $d;
            }
            return $out;
        case 'sharedLongStringArrays':
        case 'sharedLongStringRecords':
            // 両方の側で同じ 64 KiB の文字列を持つ、要素が全てスカラーの小さな配列(`sharedLongStringArrays` は
            // その文字列1つだけ、`sharedLongStringRecords` は文字列と番号の map)を 40 万個並べたリストの後に、違う
            // 整数が1つ。等しさの判定は同じ文字列なので中を見ない
            static $small = null;
            $small ??= str_repeat('s', 1 << 16);
            $out = [];
            for ($i = 0; $i < 400_000; $i++) {
                $out[] = $case === 'sharedLongStringArrays' ? [$small] : ['s' => $small, 'n' => $i];
            }
            $out[] = $d;
            return $out;
        case 'stacked':
            // 予算をほぼ使い切るたどり方、値を書く手間(RENDER)、50 件のクラスの違う重い値を重ねる: 50 組の、
            // クラスの違う重い値の後に、両方の側で別々に作った等しいオブジェクト(プロパティ 50 個)が 6 個続く
            $row = [];
            for ($f = 0; $f < 50; $f++) {
                $row[] = range(1, 50);
            }
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $out[] = $d === 1 ? (object) [$i, $row] : [$i, $row];
                for ($j = 0; $j < 6; $j++) {
                    $o = new \stdClass();
                    for ($p = 0; $p < 50; $p++) {
                        $o->{'p' . $p} = $p + $j;
                    }
                    $out[] = $o;
                }
            }
            return $out;
    }
    throw new \InvalidArgumentException($case);
}

/**
 * 値 `$case` の、期待した値(`$actual` が false)か実際の値。それぞれの側を別に作り、2つの間で何も共有しない
 * (`sharedWideObject` と `distinct` で始まる値だけは、両方の側で同じインスタンスを共有する)。`$equal` なら、実際の値も期待した値と
 * 等しく作る。
 */
function corpus(string $case, bool $actual, bool $equal = false): mixed
{
    $d = $actual && !$equal ? 1 : 0;
    if (in_array($case, VARIANTS, true)) {
        return variant($case, $d);
    }
    switch ($case) {
        case 'list600':
            // 600 × 600 の全て違うリストのリスト
            $out = [];
            for ($i = 0; $i < 600; $i++) {
                $row = [];
                for ($j = 0; $j < 600; $j++) {
                    $row[] = $i * 600 + $j + $d;
                }
                $out[] = $row;
            }
            return $out;
        case 'records':
            // 1000 件 × 80 列のレコードで、全ての行の id が違う
            $out = [];
            for ($i = 0; $i < 1000; $i++) {
                $row = ['id' => 'id-' . $i . ($d === 1 ? 'x' : '')];
                for ($f = 1; $f < 80; $f++) {
                    $row['field' . $f] = 'value ' . $i . '/' . $f;
                }
                $out[] = $row;
            }
            return $out;
        case 'linked7000':
        case 'linked30000':
            // つながったオブジェクトの、一番深い所が違う
            $node = new Node($d);
            for ($i = 1, $n = $case === 'linked7000' ? 7000 : 30000; $i < $n; $i++) {
                $node = new Node($i, $node);
            }
            return $node;
        case 'nested30000':
            // 3 万段の入れ子の配列の、一番深い所が違う
            $x = $d;
            for ($i = 0; $i < 30000; $i++) {
                $x = ['k' => $x];
            }
            return $x;
        case 'nontail30000':
            // 最後の子でない所に 3 万段の入れ子がある
            $x = $d;
            for ($i = 0; $i < 30000; $i++) {
                $x = ['k' => $x, 'z' => 1];
            }
            return $x;
        case 'dag':
            // 10 万要素の配列を 300 段で共有した値
            $shared = range(1, 100000);
            $x = ['end' => $d];
            for ($i = 0; $i < 300; $i++) {
                $x = ['shared' => $shared, 'next' => $x];
            }
            return $x;
        case 'entities1000':
        case 'entities3000':
            // 5 万要素の配列を持つ親を共有するエンティティ。最後のエンティティが違う
            $n = $case === 'entities1000' ? 1000 : 3000;
            $parent = new Holder(range(1, 50000));
            $out = [];
            for ($i = 0; $i < $n; $i++) {
                $out[] = new Entity($i === $n - 1 ? $i + $d : $i, $parent);
            }
            return $out;
        case 'sharedmapFirst':
            // 1 万キーの map を共有する 1000 件のレコードの、最初のレコードが違う
            $map = [];
            for ($i = 0; $i < 10000; $i++) {
                $map['key' . $i] = $i;
            }
            $out = [];
            for ($i = 0; $i < 1000; $i++) {
                $out[] = ['name' => 'r' . $i . ($i === 0 && $d === 1 ? 'x' : ''), 'data' => $map];
            }
            return $out;
        case 'wideMapNested':
            // 1 段下に 50 万キーの map。最後の値が違う
            $m = [];
            for ($i = 0; $i < 500_000; $i++) {
                $m['key' . $i] = [$i];
            }
            $m['key499999'] = [$d === 1 ? -1 : 499999];
            return ['m' => $m];
        case 'firstThenDates':
        case 'firstThenObjects':
        case 'firstThenArrayObjects':
        case 'firstThenDeep':
        case 'firstThenLinked30000':
        case 'firstThenSmallArrays':
            // 最初の違いの後に、同じ種類の値がたくさん続く
            return ['a' => $d, 'b' => many($case)];
        case 'trimNested30000':
        case 'trimNested30000Deep':
        case 'trimLinked7000':
        case 'trimBig':
            // 長さが違うリストの、後ろの共有された要素が深いか大きい(期待した値の先頭に1つ多い)
            $tail = match ($case) {
                'trimNested30000' => corpus('nested30000', false),
                'trimNested30000Deep' => corpus('nested30000', $actual && !$equal),
                'trimLinked7000' => corpus('linked7000', false),
                default => array_map(static fn () => range(1, 1000), range(1, 2000)),
            };
            return $actual && !$equal ? [$tail] : [1, $tail];
        case 'wideObjectAll20k':
        case 'wideObjectAll200k':
        case 'wideObjectFirst200k':
            // 動的プロパティをたくさん持つ1つのオブジェクトの、全てのプロパティか、最初のプロパティだけが違う
            $n = $case === 'wideObjectAll20k' ? 20_000 : 200_000;
            $all = $case !== 'wideObjectFirst200k';
            $o = new \stdClass();
            for ($i = 0; $i < $n; $i++) {
                $o->{'p' . $i} = $i + ($all || $i === 0 ? $d : 0);
            }
            return $o;
        case 'sharedWideObject20k':
        case 'sharedWideObject200k':
            // 400 件のリストの、7 件ごとの1件が違う整数で、他は両方の側で同じインスタンスの、動的プロパティを
            // たくさん持つオブジェクト(等しさの判定は同じインスタンスなので中を見ない)
            static $shared = [];
            $n = $case === 'sharedWideObject20k' ? 20_000 : 200_000;
            if (!isset($shared[$n])) {
                $shared[$n] = new \stdClass();
                for ($i = 0; $i < $n; $i++) {
                    $shared[$n]->{'p' . $i} = $i;
                }
            }
            $out = [];
            for ($i = 0; $i < 400; $i++) {
                $out[] = $i % 7 === 3 ? $i + $d : $shared[$n];
            }
            return $out;
        case 'distinctSharedObjects':
        case 'distinctSharedLongObjects':
        case 'distinctSharedWideObjects':
        case 'distinctSharedWiderObjects':
        case 'distinctSharedDeepObjects':
        case 'distinctSharedLongStrings':
        case 'distinctSharedBinaryStrings':
        case 'distinctThenObjects':
            // 7 件ごとの1件が違う整数で、他は両方の側で同じインスタンス(か同じ文字列)の、別々の値のリスト
            // (等しさの判定は同じインスタンスなので中を見ない)。text 形式の前後の行は、要素ごとに別の値を書く。
            // `distinctThenObjects` は、違いが 40 件で、その後に等しい別々のオブジェクトが 2 万件続く(違いを
            // 探す予算を使い切る)
            static $distinct = [];
            $n = match ($case) {
                'distinctSharedWiderObjects' => 40,
                'distinctThenObjects' => 280,
                default => 400,
            };
            $distinct[$case] ??= distinct($case, $n);
            $out = [];
            for ($i = 0; $i < $n; $i++) {
                $out[] = $i % 7 === 3 ? $i + $d : $distinct[$case][$i];
            }
            if ($case === 'distinctThenObjects') {
                for ($i = 0; $i < 20000; $i++) {
                    $out[] = new Node($i);
                }
            }
            return $out;
        case 'mismatchedClasses':
            // 50 件の、期待した値は大きい配列、実際の値は同じ中身のオブジェクト(クラスが違うので中は比べない)
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $row = [];
                for ($f = 0; $f < 50; $f++) {
                    $row['field' . $f] = str_repeat(chr(97 + $f % 26), 390) . $i;
                }
                $out[] = $d === 1 ? (object) $row : $row;
            }
            return $out;
        case 'mismatchedDense':
            // 50 件の、期待した値は小さい整数の入れ子のリスト、実際の値は同じ中身のオブジェクト
            $row = [];
            for ($f = 0; $f < 50; $f++) {
                $row[] = range(1, 50);
            }
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $out[] = $d === 1 ? (object) [$i, $row] : [$i, $row];
            }
            return $out;
        case 'longStrings':
            // 50 組の 4 MiB の文字列の、それぞれ最後のバイトだけが違う
            $out = [];
            for ($i = 0; $i < 50; $i++) {
                $out[] = str_repeat(chr(97 + $i % 26), 4 << 20) . ($d === 1 ? 'Y' : 'X');
            }
            return $out;
        case 'wideMissing800':
        case 'wideMissing2000':
        case 'wideMissing3000':
        case 'wideMissing6000':
        case 'wideEnd800':
        case 'wideFront3000':
            // id、20 個の文字列、入れ子の配列を持つレコードの、名前の数の件数のリスト。実際の値の側で、Missing は
            // 真ん中の1件、Front は先頭の1件が抜け、End は最後の1件の項目が1つ違う
            $n = (int) preg_replace('/\\D/', '', $case);
            $skip = str_contains($case, 'Front') ? 0 : intdiv($n, 2);
            $out = [];
            for ($i = 0; $i < $n; $i++) {
                if ($d === 1 && $i === $skip && !str_contains($case, 'End')) {
                    continue;
                }
                $row = ['id' => $i];
                for ($f = 0; $f < 20; $f++) {
                    $row['field' . $f] = 'value ' . $i . '/' . $f;
                }
                $row['tags'] = ['a' . $i, 'b', ['c' => $i]];
                if ($d === 1 && $i === $n - 1 && str_contains($case, 'End')) {
                    $row['field3'] = 'changed';
                }
                $out[] = $row;
            }
            return $out;
        case 'recMissing5000':
            // 5000 件のレコードから1件抜けた
            $out = [];
            for ($i = 0; $i < 5000; $i++) {
                if ($d === 1 && $i === 2500) {
                    continue;
                }
                $out[] = ['id' => $i, 'name' => 'n' . $i];
            }
            return $out;
    }
    throw new \InvalidArgumentException($case);
}

/**
 * 両方の側で共有する、要素ごとに別の値 `$n` 件: 50 個の整数のプロパティ(`distinctSharedObjects` と
 * `distinctThenObjects`)、50 個の長い文字列のプロパティ、2000 個か 2 万個のプロパティ、6 段の入れ子の
 * オブジェクト、100 KiB の文字列、UTF-8 として正しくないバイトが 2000 続く文字列。
 *
 * @return list<mixed>
 */
function distinct(string $case, int $n): array
{
    $out = [];
    for ($i = 0; $i < $n; $i++) {
        switch ($case) {
            case 'distinctSharedLongStrings':
                $out[] = str_repeat('s', 100_000) . $i;
                break;
            case 'distinctSharedBinaryStrings':
                $out[] = str_repeat("\xFF", 2000) . $i;
                break;
            case 'distinctSharedDeepObjects':
                $o = null;
                for ($depth = 0; $depth < 6; $depth++) {
                    $next = new \stdClass();
                    for ($p = 0; $p < 8; $p++) {
                        $next->{'p' . $p} = $o ?? $p;
                    }
                    $o = $next;
                }
                $out[] = $o;
                break;
            default:
                $o = new \stdClass();
                $width = match ($case) {
                    'distinctSharedWideObjects' => 2000,
                    'distinctSharedWiderObjects' => 20_000,
                    default => 50,
                };
                for ($p = 0; $p < $width; $p++) {
                    $o->{'p' . $p} = $case === 'distinctSharedLongObjects' ? str_repeat('v', 60) . $i : $p;
                }
                $out[] = $o;
        }
    }
    return $out;
}

/** 最初の違いの後に続ける、同じ種類の値の並び。 */
function many(string $case): mixed
{
    $out = [];
    switch ($case) {
        case 'firstThenDates':
            for ($i = 0; $i < 20000; $i++) {
                $out[] = new \DateTimeImmutable('@' . (1_700_000_000 + $i));
            }
            return $out;
        case 'firstThenObjects':
            for ($i = 0; $i < 20000; $i++) {
                $out[] = new Node($i);
            }
            return $out;
        case 'firstThenArrayObjects':
            for ($i = 0; $i < 20000; $i++) {
                $out[] = new \ArrayObject([$i]);
            }
            return $out;
        case 'firstThenDeep':
            return corpus('nested30000', false);
        case 'firstThenLinked30000':
            return corpus('linked30000', false);
        default:
            for ($i = 0; $i < 20000; $i++) {
                $out['k' . $i] = [$i];
            }
            return $out;
    }
}

/**
 * 差分の報告: 違いを探し、JSONL の内容と text 形式の差分の元の行を作り、本体に送る形(serialize)にする。
 *
 * @return array{Difference, list<string>, list<string>, string}
 */
function report(mixed $expected, mixed $actual): array
{
    $difference = Difference::of($expected, $actual);
    if ($difference === null) {
        throw new \LogicException('Value produces no diff');
    }
    $entries = DifferenceView::entries($difference);
    [$e, $a] = DifferenceView::lines($difference);
    $wire = serialize(['differences' => $entries, 'diff' => ['expected' => $e, 'actual' => $a]]);
    return [$difference, $e, $a, $wire];
}

function load(): string
{
    return trim((string) file_get_contents('/proc/loadavg'));
}

function out(array $row): void
{
    echo json_encode($row, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES | JSON_INVALID_UTF8_SUBSTITUTE), "\n";
}

[, $mode, $case] = $argv + [1 => 'list', 2 => ''];
if ($mode === 'list') {
    echo implode("\n", CASES), "\n";
    exit;
}
if ($mode === 'variants') {
    echo implode("\n", VARIANTS), "\n";
    exit;
}
$config = extension_loaded('xdebug') ? 'extensions' : 'bare';
$row = ['case' => $case, 'mode' => $mode, 'config' => $config];
$stage = 'build';
register_shutdown_function(static function () use (&$row, &$stage): void {
    $error = error_get_last();
    if ($error !== null && in_array($error['type'], [E_ERROR, E_CORE_ERROR, E_COMPILE_ERROR], true)) {
        $row['fatal'] = $stage . ': ' . substr($error['message'], 0, 200);
        $row['load'] = load();
        out($row);
    }
});

if ($mode === 'same') {
    $source = shell_exec('git -C ' . escapeshellarg(__DIR__) . ' show 2eb5c42:php/src/equality.php');
    if (!is_string($source) || !str_contains($source, 'namespace Ptest\Internal;')) {
        throw new \RuntimeException('Cannot read the previous version of Equality');
    }
    $file = tempnam(sys_get_temp_dir(), 'equality-before');
    file_put_contents($file, str_replace('namespace Ptest\Internal;', 'namespace PtestBench\Before;', $source));
    require $file;
    unlink($file);
    $e = corpus($case, false, true);
    $a = corpus($case, true, true);
    $best = ['before' => INF, 'after' => INF];
    $runs = ['before' => static fn () => \PtestBench\Before\Equality::equals($e, $a), 'after' => static fn () => Equality::equals($e, $a)];
    for ($r = 0; $r < 8; $r++) {
        // 先に測る方による偏りを避けるため、順を1回ごとに入れ替える
        foreach ($r % 2 === 0 ? $runs : array_reverse($runs) as $name => $equals) {
            $t = hrtime(true);
            if (!$equals()) {
                throw new \LogicException('Expected equal variants differ');
            }
            $best[$name] = min($best[$name], hrtime(true) - $t);
        }
    }
    out($row + [
        'before_ms' => round($best['before'] / 1e6, 2),
        'after_ms' => round($best['after'] / 1e6, 2),
        'change' => sprintf('%+.1f%%', 100 * ($best['after'] / $best['before'] - 1)),
        'load' => load(),
    ]);
    exit;
}

$e = corpus($case, false);
$a = corpus($case, true);
gc_collect_cycles();

if ($mode === 'time') {
    $equalsNs = PHP_INT_MAX;
    $reportNs = PHP_INT_MAX;
    for ($r = 0; $r < 5; $r++) {
        $stage = 'equals';
        $t = hrtime(true);
        $equal = Equality::equals($e, $a);
        $equalsNs = min($equalsNs, hrtime(true) - $t);
        $stage = 'report';
        $t = hrtime(true);
        $result = report($e, $a);
        $reportNs = min($reportNs, hrtime(true) - $t);
        unset($result);
    }
    [$difference, $lineE, $lineA] = report($e, $a);
    $lines = [...$lineE, ...$lineA];
    out($row + [
        'equals_ms' => round($equalsNs / 1e6, 2),
        'report_ms' => round($reportNs / 1e6, 2),
        'limit_ms' => round(2 * $equalsNs / 1e6 + 20, 2),
        'within' => $reportNs <= 2 * $equalsNs + 20_000_000,
        'differences' => count($difference->entries),
        'stopped' => $difference->stopped,
        'first_path' => substr((string) ($difference->entries[0]['path'] ?? ''), 0, 60),
        'lines' => max(count($lineE), count($lineA)),
        'max_line_bytes' => max(array_map('strlen', $lines)),
        'equal' => $equal,
        'load' => load(),
    ]);
    exit;
}

if ($mode === 'held') {
    // 値を作った後の使用量に 128M を足した上限で、空きが 18 MiB になるまで確保する(テストが約 110 MiB を使う)
    $limit = (int) (ceil((memory_get_usage() + (128 << 20)) / (1 << 20)) << 20);
    ini_set('memory_limit', (string) $limit);
    $held = [];
    while (memory_get_usage(true) + (2 << 20) < $limit - (18 << 20)) {
        $held[] = str_repeat('x', (256 << 10) - 64);
    }
    $row['free_mib'] = round(($limit - memory_get_usage(true)) / (1 << 20), 1);
    $stage = 'equals';
    Equality::equals($e, $a);
    $stage = 'report';
    memory_reset_peak_usage();
    $base = memory_get_usage();
    [$difference] = report($e, $a);
    out($row + [
        'report' => 'ok',
        'report_peak_kib' => intdiv(memory_get_peak_usage() - $base, 1024),
        'differences' => count($difference->entries),
        'load' => load(),
    ]);
    exit;
}

throw new \InvalidArgumentException($mode);
