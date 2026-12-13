<?php

declare(strict_types=1);

// assert_eq の失敗の、値の違いの計算。期待した値と実際の値を等しさの判定と同じ順に、再帰を使わずに1回たどり、
// 最初の違いを見つけた後は、決まった量(予算)だけ比べる。違いを MAX 件記録したか、予算を使い切ったところで
// 探すのをやめる。リストは位置、map はキー、オブジェクトはプロパティで対応付ける。長さの違うリストと複数行の
// 文字列だけは、後ろの等しい部分を先に取り除いてから対応付け、途中の1件の抜けや増えを1件の違いにする。

namespace Ptest\Internal;

// 名前空間の中で呼ぶ関数を取り込み、コンパイルで命令にさせる。取り込まないと、1段ごとの呼び出しの手間
// (Xdebug を読み込んだだけの状態でも大きい)で、深い値の時間が上限を超える
use function array_is_list, array_key_exists, array_keys, count, intdiv, is_array, is_object, is_string, max, min,
    spl_object_id, str_contains, strlen, strpos, strrpos, strspn, substr, substr_compare, substr_count;

/** 違いを探すのをやめるときに投げる。 */
final class DifferenceStop extends \Exception
{
}

/** 予算の中で等しさを確かめる探索が、違いを見つけたときに投げる。 */
final class DifferenceFound extends \Exception
{
}

/** 深い所で参照の要素を見つけたので、配列の組の循環を一番上から調べて、たどり直す(`Difference::revisits()`)。 */
final class DifferenceRestart extends \Exception
{
}

final class Difference
{
    /** 記録する違いの数の上限。今の export の1つの配列の上限(`Export` の MAX_ITEMS)と揃えた。 */
    public const MAX = 50;
    /**
     * 最初の違いを見つけた後に比べる量。値1つを 1、配列を 2、オブジェクトを 8 と数え、文字列は STRING_SHIFT の
     * バイト数ごとに 1 を足し、最初に違うバイトを探す所と行を比べる所は SCAN_SHIFT、行を数える所は COUNT_SHIFT の
     * バイト数ごとに 1 を足す。Xdebug と PCOV を読み込んだ状態で測った手間(オブジェクトを開くのが 2〜8 µs、
     * 配列が約 1 µs、スカラーの比較が約 0.1 µs)の比から決めた。文字列の手間は、`!==` が約 0.047 ms/MiB、
     * `Export::commonPrefix()` が約 0.067 ms/MiB、`substr_count()` が約 0.025 ms/MiB で、予算を使い切るたどり方の
     * 1 の手間(約 0.2〜0.45 µs)に合わせた。長さの違うリストで、配列の組を入れ物を作らずに比べる所(`lean()`)は、
     * 1つずつの手間が小さいので、値を 1/4、配列を 1/2 に数える(LEAN_SHIFT と LEAN_ARRAY)。
     */
    public const BUDGET = 20_000;
    /** 文字列を `!==` で比べる手間の、1 を足すバイト数の桁(8 KiB)。 */
    private const STRING_SHIFT = 13;
    /** 最初に違うバイトを探す(`locate()` と `Export::commonPrefix()`)手間の、1 を足すバイト数の桁(4 KiB)。 */
    private const SCAN_SHIFT = 12;
    /** 行を数える(`substr_count()`)手間の、1 を足すバイト数の桁(16 KiB)。 */
    private const COUNT_SHIFT = 14;
    /**
     * 長さの違うリストで、配列の組を入れ物を作らずに比べる所(`lean()`)の手間を、予算の 1 の 1/4 を単位に数える
     * ための桁。予算を使い切るまでの時間が、入れ物を作ってたどる比べ方(1 件に約 39 µs かかる、約 25 個の値を持つレコードで、
     * 約 650 件で使い切る)と同じ約 12 ms(Xdebug と PCOV を読み込み、`xdebug.mode=off`)になるように選んだ。
     * 1/8 では約 15.6 ms かかり、使い切るまでが長すぎた。
     */
    private const LEAN_SHIFT = 2;
    /** `lean()` で配列1つを開く手間(LEAN_SHIFT の単位。予算の 1)。 */
    private const LEAN_ARRAY = 4;
    /**
     * 最初の違いの後で、`!==` の代わりに、最初に違うバイトを探して比べる文字列の長さの下限(`longStrings()`)。
     * 最初の違いより前は `!==` で比べる。両方の側で同じ文字列なら `!==` は中を見ずに終わり(等しさの判定の `===` と
     * 同じ)、探すと予算から引かない手間で全てのバイトを読む。
     */
    private const LONG = 65536;
    /**
     * 配列の組の循環を疑う深さ。等しさの判定(`Equality` の PLAIN_DEPTH)と同じ。配列の循環は参照でしか作れない
     * ので、この深さで参照の要素を見つけたら、一番上から、両方の側で参照の要素になっている配列の組を覚えて
     * たどり直し、たどっている途中の組(循環)か、違いの無かった組に戻ったら、等しさの判定と同じく等しいと仮定して
     * たどらない。初めから覚えないのは、要素
     * ごとに `ReflectionReference` を引く手間を、循環の無いふつうの値にかけないため。途中から覚えると、循環を
     * 何周もした深い所で違いを示す。最初の違いを見つけた後は、たどる量に上限があるので、たどり直さずに、その所
     * から覚える。
     */
    private const CYCLE_DEPTH = 64;
    /**
     * 最初に違うバイトを探すときに、片方から写して比べるかたまりのバイト数(`locate()`)。先頭から LOCATE_NEAR
     * バイトまでは `Export::commonPrefix()` と同じ 64 KiB、その後ろは 1 MiB。700 MiB の組で測り、32 KiB〜1 MiB
     * では大きいほど速かった(1 MiB で `!==` の約 1.3 倍、64 KiB で約 1.4 倍)。2 MiB では 6 倍近く遅くなった。
     * 一方、キャッシュに収まる 4 MiB の文字列では、1 MiB のかたまりは 64 KiB の約 6 倍遅かった。
     */
    private const LOCATE_CHUNK = 1 << 20;
    /**
     * 最初に違うバイトを、64 KiB のかたまりで探す長さ(16 MiB)。測って決めた数ではなく、測った環境の L3 キャッシュ
     * (32 MiB)より小さく選んだ。
     */
    private const LOCATE_NEAR = 1 << 24;
    /** text 形式で、違う行の前後に出す行の数。 */
    public const CONTEXT = 3;
    /**
     * text 形式で、深い入れ子の根元と末尾から出す段の数。1段は最大 2 + 2 * CONTEXT + 2 行(括弧、前後の行、
     * 省略の2行)を使い、根元と末尾がそれぞれ text 形式の行の上限の 1/4 に収まるようにした数。
     */
    public const CHAIN = DifferenceView::LINES / (4 * (2 + 2 * self::CONTEXT + 2));

    /** @var list<array<string, mixed>> 記録した違い */
    public array $entries = [];
    /** 探すのを途中でやめ、比べていない値が残ったか。 */
    public bool $stopped = false;
    /** @var array{0: list<array<string, mixed>>, 1: int|null}|null やめた所までの段と、その段の中の位置 */
    public ?array $stopAt = null;
    /** @var array<int, array{int, int}> 長さの違うリストの番号 => 後ろの等しい部分が始まる位置(期待、実際) */
    public array $shifts = [];
    /** @var array<int, int> 開いていた入れ物の番号 => やめた要素の位置(-1 は最初の要素の前) */
    public array $stopOrds = [];
    /** @var array<int, true> 開いていた map とオブジェクトのうち、実際の値の側にだけあるキーを比べていないもの */
    public array $extrasLeft = [];
    /** @var array<int, true> 違いを含んだ子の (位置 << 32 | 親の番号) */
    public array $marks = [];
    /** 違う値を書く手間の残り(`DifferenceView::RENDER`)。JSONL と text 形式で共有する。 */
    public int $render = DifferenceView::RENDER;
    /** @var array<int, bool> 違いの番号(`entries` の添え字。違いの `n`)=> その値の全体を書くか */
    public array $whole = [];
    /**
     * @var array<int, array{string, string}> 違いの番号 => JSONL に書いた、違う2つの文字列の値(`Export::differing()`)。
     *      text 形式で、書き方が行の長さによらないときに使い、同じ文字列を2度エスケープしない
     */
    public array $literals = [];

    /** 最初の違いを見つけたか。見つけた後は、比べる値ごとに予算を使う。 */
    private bool $found;
    /** 違いを MAX 件記録したか。次の値を比べる前にやめる。 */
    private bool $full = false;
    /** @var array<string, true> 比べている途中のオブジェクトの組(`Equality` の同じ名前のものと同じ役目) */
    private array $comparing = [];
    /** @var list<mixed> 比べるために作った状態(同じく) */
    private array $states = [];
    /** @var array<string, true> たどり始めた、両方の側で参照の要素になっている配列の組(`revisits()`) */
    private array $cycles = [];
    /** 一番上から、配列の組の循環を調べながらたどっているか。 */
    private bool $tracking = false;
    /** @var array<int, ?string> 段ごとの、`$cycles` に覚えた配列の組(覚えていなければ null) */
    private array $pair = [];
    /** 次に開く段の、`$cycles` に覚えた配列の組 */
    private ?string $next = null;
    /** @var array<string, mixed>|null 最初に見つけた、等しくない組。何も記録せずにやめたときに、違いとして示す */
    private ?array $site = null;
    private DifferenceStop $stop;
    private DifferenceFound $unequal;

    // 開いている入れ物の段。添え字は深さ
    private int $d = -1;
    /** @var list<array<array-key, mixed>|object> 期待した値の側の入れ物 */
    private array $ve = [];
    /** @var list<array<array-key, mixed>|object> 実際の値の側の入れ物 */
    private array $va = [];
    /** @var list<array<array-key, mixed>> たどる配列(オブジェクトではプロパティ) */
    private array $ce = [];
    /** @var list<array<array-key, mixed>> 同じく、実際の値の側 */
    private array $ca = [];
    /** @var list<int|string|null> 親の中のキー */
    private array $key = [];
    /** @var list<int> 次に見る位置 */
    private array $pos = [];
    /** @var list<int|null> リストでは位置で対応付ける部分の長さ。map では null */
    private array $lim = [];
    /** @var list<list<int|string>|int|null> map: null。一度中断した後は飛ばす数、その後はキーの写し */
    private array $keys = [];
    /** @var list<bool> キーが食い違う。最後に実際の値の側にだけあるキーをたどる */
    private array $miss = [];
    /** @var list<int> 入れ物の番号 */
    private array $id = [];
    /** @var list<array<string, true>> オブジェクトで、宣言したクラスを含めて書くプロパティの名前 */
    private array $shadowed = [];
    /** @var list<int> 親の中の位置(組み込みのクラスの状態は -1) */
    private array $ord = [];
    private int $ids = 0;
    /** `lean()` の手間のうち、予算の 1 に満たず、まだ予算から引いていない端数(LEAN_SHIFT の単位)。 */
    private int $leanRest = 0;
    /**
     * 今の `trimList()` で、配列の要素をまず `lean()` で比べるか。`lean()` が一度決められなければ、そのリストの
     * 残りの要素も同じ形(オブジェクトを含むレコードなど)と見て使わない。決められない要素ごとに、`lean()` の
     * 手間と入れ物を作る比べ方の手間を重ねて払わないため。
     */
    private bool $leanTail = true;
    /** @var list<bool> 段ごとの、位置で対応付ける部分の配列の要素を、まず `lean()` で比べるか(長さの違うリスト) */
    private array $leanList = [];
    /** 一番上の入れ物の中で見ている要素の位置。 */
    private int $at = -1;
    /** `flatEqual()` が見つけた、等しくないスカラーの組のキー。 */
    private int|string $flatKey = 0;
    /** @var list<int> 入れ物を開いたときに記録していた違いの数 */
    private array $tot = [];
    /** @var array<int, string> 段の、親の中の場所の `path` での書き方(`sgId` が同じ入れ物の間だけ有効) */
    private array $sg = [];
    /** @var array<int, int> */
    private array $sgId = [];
    /** @var array<int, string> 同じく、text 形式での書き方(キーを短く切る) */
    private array $tg = [];
    /** @var array<int, int> */
    private array $tgId = [];

    private function __construct(private int $budget, private bool $probe)
    {
        $this->stop = new DifferenceStop();
        $this->unequal = new DifferenceFound();
        $this->found = $probe;
    }

    /**
     * 等しくない2つの値の違い。どちらも配列かオブジェクトのとき、または、どちらも改行を含む文字列のときだけ
     * 計算する。それ以外は null。lazy object の初期化の処理が最初の違いより前で投げた例外は、そのまま外に出す。
     */
    public static function of(mixed $expected, mixed $actual): ?self
    {
        $containers = (is_array($expected) || is_object($expected)) && (is_array($actual) || is_object($actual));
        $lines = is_string($expected) && is_string($actual) && str_contains($expected, "\n") && str_contains($actual, "\n");
        if (!$containers && !$lines) {
            return null;
        }
        $difference = new self(self::BUDGET, false);
        try {
            try {
                $difference->walk($expected, $actual, $lines);
            } catch (DifferenceRestart) {
                $difference = new self(self::BUDGET, false);
                $difference->tracking = true;
                $difference->walk($expected, $actual, $lines);
            }
        } catch (DifferenceStop) {
            $difference->stopped = true;
        }
        if ($difference->entries === [] && $difference->site !== null) {
            // 何も記録せずにやめた。最初に見つけた等しくない組を、そのまま違いとして示す
            $difference->entries[] = $difference->site;
        }
        // 違いごとに、値の全体を書くか短く書くかを決めるための番号
        foreach ($difference->entries as $n => $_) {
            $difference->entries[$n]['n'] = $n;
        }
        $difference->ce = $difference->ca = $difference->keys = $difference->sg = $difference->sgId = $difference->tg
            = $difference->tgId = $difference->shadowed = [];
        return $difference;
    }

    /** `Equality::compare()` と同じ順にたどる。 */
    private function loop(): void
    {
        while (($d = $this->d) >= 0) {
            $e = $this->ce[$d];
            $a = $this->ca[$d];
            $lim = $this->lim[$d];
            if ($lim !== null) {
                // リスト: 位置で対応付ける
                for ($i = $this->pos[$d]; $i < $lim; $i++) {
                    $v = $e[$i];
                    if ($this->found) {
                        $this->at = $i;
                        $this->spend($v, $i);
                    }
                    $w = $a[$i];
                    if (is_array($v) ? is_array($w) : (is_object($v) && is_object($w))) {
                        if (is_array($v) && ($this->found || $this->tracking || $d >= self::CYCLE_DEPTH)
                            && ($r = \ReflectionReference::fromArrayElement($e, $i)) !== null && $this->revisits($r, $a, $i, $i)) {
                            continue;
                        }
                        if ($this->leanList[$d] && is_array($v) && $this->leanAt($i, $v, $w)) {
                            // `revisits()` が覚えた組を、次に開く段に持ち越さない
                            $this->next = null;
                            continue;
                        }
                        $p = 0;
                        if (!$this->found && is_array($v)) {
                            // 先頭の要素が入れ物なら `flatEqual()` は 0。深い入れ子で、段ごとに呼ばない
                            $f = null;
                            foreach ($v as $f) {
                                break;
                            }
                            if (!is_array($f) && !is_object($f) && ($p = $this->flatEqual($v, $w)) < 0) {
                                $this->next = null;
                                continue;
                            }
                        }
                        $this->at = $i;
                        $this->pos[$d] = $i + 1;
                        if ($i + 1 === $lim && !$this->miss[$d]) {
                            // ここで見る要素はもう無い。深い入れ子で配列を持ち続けないよう、手放す
                            $this->ce[$d] = $this->ca[$d] = [];
                        }
                        if (is_array($v) ? $this->push($i, $v, $w, $v, $w) && ($p === 0 || $this->resume($p)) : $this->enter($i, $v, $w)) {
                            continue 2;
                        }
                    } elseif ($this->found && is_string($v) && is_string($w) && ($m = strlen($v)) >= self::LONG && $m === strlen($w)) {
                        $this->at = $i;
                        $this->longStrings($i, $v, $w, $m);
                    } elseif ($v !== $w) {
                        $this->at = $i;
                        $this->leaf($i, $v, $w);
                    }
                }
            } elseif (!is_array($keys = $this->keys[$d])) {
                // map: 先頭から foreach でたどる(一度中断した後は、済んだ数を飛ばす。初めは、開く前に等しいと
                // 分かった数を飛ばす)
                $skip = $keys ?? $this->pos[$d];
                $o = 0;
                $n = count($e);
                foreach ($e as $k => $v) {
                    if ($o < $skip) {
                        $o++;
                        continue;
                    }
                    $o++;
                    if ($this->found) {
                        $this->at = $o - 1;
                        $this->spend($v, $k);
                    }
                    if (!array_key_exists($k, $a)) {
                        $this->at = $o - 1;
                        $this->miss[$d] = true;
                        $this->record($k, true, $v, false, null);
                        continue;
                    }
                    $w = $a[$k];
                    if (is_array($v) ? is_array($w) : (is_object($v) && is_object($w))) {
                        if (is_array($v) && ($this->found || $this->tracking || $d >= self::CYCLE_DEPTH)
                            && ($r = \ReflectionReference::fromArrayElement($e, $k)) !== null && $this->revisits($r, $a, $k, $o - 1)) {
                            continue;
                        }
                        $p = 0;
                        if (!$this->found && is_array($v)) {
                            // 先頭の要素が入れ物なら `flatEqual()` は 0。深い入れ子で、段ごとに呼ばない
                            $f = null;
                            foreach ($v as $f) {
                                break;
                            }
                            if (!is_array($f) && !is_object($f) && ($p = $this->flatEqual($v, $w)) < 0) {
                                $this->next = null;
                                continue;
                            }
                        }
                        $this->at = $o - 1;
                        if (is_array($v) ? $this->push($k, $v, $w, $v, $w) && ($p === 0 || $this->resume($p)) : $this->enter($k, $v, $w)) {
                            // この map を中断する。続きは、1回目は済んだ数を飛ばし、2回目からはキーの写しから
                            // (1つの map を2回より多くは先頭からたどらない)。最後のキーなら続きは無い
                            if ($o === $n) {
                                $this->keys[$d] = [];
                                $this->pos[$d] = 0;
                                if (!$this->miss[$d]) {
                                    $this->ce[$d] = $this->ca[$d] = [];
                                }
                            } elseif ($keys === null) {
                                $this->keys[$d] = $o;
                            } else {
                                $this->keys[$d] = array_keys($e);
                                $this->pos[$d] = $o;
                            }
                            continue 2;
                        }
                    } elseif ($this->found && is_string($v) && is_string($w) && ($m = strlen($v)) >= self::LONG && $m === strlen($w)) {
                        $this->at = $o - 1;
                        $this->longStrings($k, $v, $w, $m);
                    } elseif ($v !== $w) {
                        $this->at = $o - 1;
                        $this->leaf($k, $v, $w);
                    }
                }
            } else {
                // map: キーの写しから続ける
                $n = count($keys);
                for ($o = $this->pos[$d]; $o < $n; $o++) {
                    $k = $keys[$o];
                    $v = $e[$k];
                    $this->at = $o;
                    if ($this->found) {
                        $this->spend($v, $k);
                    }
                    if (!array_key_exists($k, $a)) {
                        $this->miss[$d] = true;
                        $this->record($k, true, $v, false, null);
                        continue;
                    }
                    $w = $a[$k];
                    if (is_array($v) ? is_array($w) : (is_object($v) && is_object($w))) {
                        if (is_array($v) && ($this->found || $this->tracking || $d >= self::CYCLE_DEPTH)
                            && ($r = \ReflectionReference::fromArrayElement($e, $k)) !== null && $this->revisits($r, $a, $k, $o)) {
                            continue;
                        }
                        $p = 0;
                        if (!$this->found && is_array($v)) {
                            // 先頭の要素が入れ物なら `flatEqual()` は 0。深い入れ子で、段ごとに呼ばない
                            $f = null;
                            foreach ($v as $f) {
                                break;
                            }
                            if (!is_array($f) && !is_object($f) && ($p = $this->flatEqual($v, $w)) < 0) {
                                $this->next = null;
                                continue;
                            }
                        }
                        $this->pos[$d] = $o + 1;
                        if (is_array($v) ? $this->push($k, $v, $w, $v, $w) && ($p === 0 || $this->resume($p)) : $this->enter($k, $v, $w)) {
                            continue 2;
                        }
                    } elseif ($this->found && is_string($v) && is_string($w) && ($m = strlen($v)) >= self::LONG && $m === strlen($w)) {
                        $this->longStrings($k, $v, $w, $m);
                    } elseif ($v !== $w) {
                        $this->leaf($k, $v, $w);
                    }
                }
            }
            if ($this->miss[$d]) {
                $this->finish($d);
            }
            if (($pair = $this->pair[$d]) !== null && count($this->entries) !== $this->tot[$d]) {
                // 違いを含んだ組。参照で別の所から同じ組に来たら、そこでもたどって違いを示す
                unset($this->cycles[$pair]);
            }
            if (count($this->entries) !== $this->tot[$d] && $d > 0 && $this->ord[$d] >= 0) {
                // 違いを含んだ子。text 形式で、親の中のこの行を、同じ行として省かない
                $this->marks[($this->ord[$d] << 32) | $this->id[$d - 1]] = true;
            }
            $this->d--;
        }
    }

    /**
     * 最初の違いより前で、要素が全てスカラーの子の配列を、入れ物として開かずに親の中で比べる。等しさの判定の
     * 規則で等しいのは、数が同じで、期待した値の全てのキーに同じ値(`===`)があるとき。等しければ -1。等しく
     * なければ、開いた後に比べ始める位置 p(その前の要素は、もう等しいと分かっている)を、位置 p の組が等しくない
     * スカラーと分かったなら 2p + 1(そのキーを `flatKey` に置く)、そうでなければ 2p で返す。開いた後は、比べた
     * 要素を比べ直さない(長い文字列を2度読まない)。
     *
     * @param array<array-key, mixed> $v
     * @param array<array-key, mixed> $w
     */
    private function flatEqual(array $v, array $w): int
    {
        if (count($v) !== count($w)) {
            return 0;
        }
        $o = 0;
        foreach ($v as $k => $x) {
            if (is_array($x) || is_object($x) || !array_key_exists($k, $w)) {
                return $o << 1;
            }
            if ($x !== $w[$k]) {
                $this->flatKey = $k;
                return ($o << 1) | 1;
            }
            $o++;
        }
        return -1;
    }

    /**
     * `flatEqual()` が等しくないと返した子の配列を開いた直後に、その結果 `$code` の位置から続ける。等しくない
     * スカラーの組は、比べ直さずに違いにする。いつも true。
     */
    private function resume(int $code): bool
    {
        $d = $this->d;
        $p = $code >> 1;
        if (($code & 1) !== 0) {
            $k = $this->flatKey;
            $this->at = $p++;
            $this->leaf($k, $this->ce[$d][$k], $this->ca[$d][$k]);
        }
        // リストでは次に見る位置。map では、1回目に先頭から飛ばす数
        $this->pos[$d] = $p;
        return true;
    }

    /**
     * 一番上の入れ物のキー `$k` の、入れ物の組(両方が配列か、両方がオブジェクト)を開く。中をたどるなら true。
     *
     * @param array<array-key, mixed>|object $v
     * @param array<array-key, mixed>|object $w
     */
    private function enter(int|string|null $k, array|object $v, array|object $w): bool
    {
        if (is_array($v)) {
            return $this->push($k, $v, $w, $v, $w);
        }
        try {
            $opened = $this->open($v, $w);
        } catch (\Throwable $error) {
            if (!$this->found) {
                // 等しさの判定でも同じ例外が出る所。テストの例外にする
                throw $error;
            }
            $this->halt($k);
        }
        if ($opened === true) {
            return false;
        }
        if ($opened === false) {
            $this->record($k, true, $v, true, $w);
            return false;
        }
        [$sameInstant, $stateA, $stateB] = $opened;
        if (!$sameInstant) {
            $this->record($k, true, $v, true, $w);
        }
        $this->push($k, $v, $w, ObjectState::properties($v), ObjectState::properties($w));
        if ($stateA !== null) {
            // 組み込みのクラスの状態を、プロパティより先にたどる(`Equality` と同じ順)
            $this->push('__serialize()', $stateA, $stateB, $stateA, $stateB, true);
        }
        return true;
    }

    /**
     * オブジェクトの組の比べ方。`Equality::compareObjects()` の規則を写したもので、片方だけを直すと、等しさの判定と
     * 差分が食い違う(共有すると、等しさの判定のオブジェクト1組ごとの手間が増え、成功する assert_eq が遅くなった)。
     * 中を見ずに決まる組では、その結果(同じインスタンスか、比べている途中の組なら true)。それ以外では、日時が
     * 同じ時刻か(日時でなければ true)と、組み込みのクラスの状態(無ければ null)を返し、その後にプロパティを
     * 比べる。lazy object の初期化の処理が投げた例外は、そのまま外に出す。
     *
     * @return bool|array{bool, array<array-key, mixed>|null, array<array-key, mixed>|null}
     */
    private function open(object $a, object $b): bool|array
    {
        if ($a === $b) {
            return true;
        }
        if ($a::class !== $b::class || $a instanceof \Closure || $a instanceof \UnitEnum) {
            return false;
        }
        ObjectState::initialize($a);
        ObjectState::initialize($b);
        $pair = spl_object_id($a) . ':' . spl_object_id($b);
        if (isset($this->comparing[$pair])) {
            return true;
        }
        $this->comparing[$pair] = true;
        if ($a instanceof \DateTimeInterface) {
            return [Equality::sameInstant($a, $b), null, null];
        }
        $stateA = ObjectState::builtin($a);
        $stateB = ObjectState::builtin($b);
        if ($stateA === false || $stateB === false) {
            return false;
        }
        if ($stateA !== null) {
            $this->states[] = [$stateA, $stateB];
        }
        return [true, $stateA, $stateB];
    }

    /**
     * 入れ物の組を開く。いつも true(呼ぶ側で `push(...) || enter(...)` を1つの条件に書けるように)。
     *
     * @param array<array-key, mixed>|object $v
     * @param array<array-key, mixed>|object $w
     * @param array<array-key, mixed> $e
     * @param array<array-key, mixed> $a
     */
    private function push(int|string|null $k, array|object $v, array|object $w, array $e, array $a, bool $state = false): bool
    {
        $d = ++$this->d;
        $this->ve[$d] = $v;
        $this->va[$d] = $w;
        $this->ce[$d] = $e;
        $this->ca[$d] = $a;
        $this->key[$d] = $k;
        $this->pair[$d] = $this->next;
        $this->next = null;
        $this->pos[$d] = 0;
        $this->keys[$d] = null;
        $this->id[$d] = ++$this->ids;
        $this->shadowed[$d] = is_object($v) ? DifferenceView::shadowed($v, $e, $a) : [];
        $this->ord[$d] = $state ? -1 : $this->at;
        $this->tot[$d] = count($this->entries);
        $na = count($e);
        $nb = count($a);
        $this->miss[$d] = $na !== $nb;
        if ($na !== $nb) {
            if ($this->probe) {
                throw $this->unequal;
            }
            if (!$this->found) {
                $this->found = true;
                $this->site = $this->entry($d - 1, $k, true, $v, true, $w);
            }
        }
        $this->lim[$d] = is_object($v) || !array_is_list($e) || !array_is_list($a) ? null
            : ($na === $nb ? $na : $this->trimList($e, $a, $na, $nb));
        $this->leanList[$d] = $this->lim[$d] !== null && $na !== $nb && $this->leanTail;
        return true;
    }

    /** キーが食い違う入れ物の終わり。片方にしか無い要素。 */
    private function finish(int $d): void
    {
        $e = $this->ce[$d];
        $a = $this->ca[$d];
        if ($this->lim[$d] !== null) {
            [$ma, $mb] = $this->shifts[$this->id[$d]] ?? [count($e), count($a)];
            for ($i = $this->lim[$d]; $i < $ma; $i++) {
                $this->at = $i;
                $this->spend(null, $i);
                $this->record($i, true, $e[$i], false, null);
            }
            for ($i = $this->lim[$d]; $i < $mb; $i++) {
                $this->at = $i;
                $this->spend(null, $i);
                $this->record($i, false, null, true, $a[$i]);
            }
            return;
        }
        $o = count($e);
        foreach ($a as $k => $w) {
            // 実際の値のキーを1つずつ確かめるのも、予算から引く。やめるのは、比べていない(実際の値の側にだけ
            // ある)キーが見つかったときと、予算を使い切ったときだけ
            $this->at = $o;
            $this->budget--;
            if (!array_key_exists($k, $e)) {
                $this->spend(null, $k);
                $this->record($k, false, null, true, $w);
                $o++;
            } elseif ($this->budget < 0) {
                $this->halt($k);
            }
        }
    }

    /**
     * 長さの違うリスト: 後ろの等しい部分を、同じ予算の中で先に比べる(`same()`)。その前の部分は位置で対応付け、
     * 残りは抜けたか増えた要素にする。位置で対応付ける部分も、`loop()` が、配列の要素をまず入れ物を作らずに
     * 比べる(`lean()`)。位置で対応付ける部分の長さを返す。予算の中で取り除き切れなければ、リスト全体を
     * 1件の違いにしてやめる。
     *
     * @param array<array-key, mixed> $e
     * @param array<array-key, mixed> $a
     */
    private function trimList(array $e, array $a, int $na, int $nb): int
    {
        $s = 0;
        $shorter = min($na, $nb);
        $this->leanTail = true;
        try {
            while ($s < $shorter && $this->same($e[$na - 1 - $s], $a[$nb - 1 - $s])) {
                $s++;
            }
        } catch (DifferenceStop) {
            // このリストを閉じ、親の中の1件の違いにする。親の、このリストから後ろは比べていない
            $d = $this->d--;
            if (!$this->full) {
                $this->record($this->key[$d], true, $this->ve[$d], true, $this->va[$d], ['trimmed' => [$s, $na, $nb]]);
            }
            $this->halt($this->key[$d] ?? 0);
        }
        $this->shifts[$this->id[$this->d]] = [$na - $s, $nb - $s];
        return $shorter - $s;
    }

    /**
     * 両方の側で参照の要素になっている配列の組 `$e[$k]` と `$a[$k]`(期待した値の側の参照が `$x`)を、たどらずに
     * 等しいと仮定するか。たどっている途中の組(循環)と、たどり終えて違いの無かった組なら true。その行は、text
     * 形式で、それぞれの側の値で書く(位置 `$o`)。初めての組なら覚えて false(たどり終えて違いがあれば、
     * `loop()` が忘れる)。
     *
     * @param array<array-key, mixed> $a
     */
    private function revisits(\ReflectionReference $x, array $a, int|string $k, int $o): bool
    {
        if (!$this->tracking && !$this->found) {
            throw new DifferenceRestart();
        }
        $y = \ReflectionReference::fromArrayElement($a, $k);
        if ($y === null) {
            return false;
        }
        $pair = $x->getId() . ':' . $y->getId();
        if (isset($this->cycles[$pair])) {
            $this->marks[($o << 32) | $this->id[$this->d]] = true;
            return true;
        }
        $this->cycles[$pair] = true;
        $this->next = $pair;
        return false;
    }

    /** `of()` の、値の組をたどる所。 */
    private function walk(mixed $expected, mixed $actual, bool $lines): void
    {
        if ($lines) {
            // 等しい文字列では何も記録しない(`lines()` が、最初に違うバイトを探して確かめる)
            $this->lines(null, $expected, $actual);
        } elseif (is_array($expected) === is_array($actual)) {
            if ($this->enter(null, $expected, $actual)) {
                $this->loop();
            }
        } else {
            $this->record(null, true, $expected, true, $actual);
        }
    }

    /**
     * 等しさを、同じ予算の中で確かめる。配列の組は、まず入れ物を作らずに比べ(`lean()`)、それで決まらなければ
     * (オブジェクトを含むか、深い入れ子か、長い配列)、最初の違いで終わる、入れ物を作る別のたどり方で比べる。
     */
    private function same(mixed $v, mixed $w): bool
    {
        $this->spend($v, null);
        if (!(is_array($v) ? is_array($w) : (is_object($v) && is_object($w)))) {
            return $v === $w;
        }
        if (is_array($v) && $this->leanTail) {
            $equal = $this->lean($v, $w, 0);
            if ($equal !== null) {
                return $equal;
            }
            $this->leanTail = false;
        }
        $probe = new self($this->budget, true);
        $probe->tracking = $this->tracking;
        try {
            $probe->enter(null, $v, $w) && $probe->loop();
            $equal = true;
        } catch (DifferenceFound) {
            $equal = false;
        } catch (DifferenceStop) {
            $this->budget = -1;
            throw $this->stop;
        }
        $this->budget = $probe->budget;
        return $equal;
    }

    /**
     * 長さの違うリストの、位置で対応付ける部分の要素 `$i` の配列の組が、等しいと `lean()` で分かったか。予算を
     * 使い切ったら、その要素から後ろを比べていないことにしてやめる。
     *
     * @param array<array-key, mixed> $v
     * @param array<array-key, mixed> $w
     */
    private function leanAt(int $i, array $v, array $w): bool
    {
        try {
            $equal = $this->lean($v, $w, 0);
        } catch (DifferenceStop) {
            $this->halt($i);
        }
        if ($equal === null) {
            // `$leanTail` と同じく、このリストの残りの要素には使わない
            $this->leanList[$this->d] = false;
        }
        return $equal === true;
    }

    /**
     * 配列の組の等しさを、入れ物を作らずに、予算の中で確かめる。等しければ true、等しくなければ false。
     * オブジェクトに会うか、入れ子が CYCLE_DEPTH より深いか(循環かもしれない)、残りの予算で比べ切れない長さの
     * 配列に会えば、決めずに null を返し、呼ぶ側が入れ物を作ってたどる。比べ方は等しさの判定
     * (`Equality::arraysEqual()`)と同じ。手間は LEAN_SHIFT の単位で、値1つを 1、配列を LEAN_ARRAY と数え、
     * 文字列のバイト数の分は `spend()` と同じ割合で数える。予算を使い切ったら DifferenceStop を投げる。
     *
     * @param array<array-key, mixed> $v
     * @param array<array-key, mixed> $w
     */
    private function lean(array $v, array $w, int $depth): ?bool
    {
        $c = self::LEAN_ARRAY;
        if (count($v) !== count($w)) {
            $this->charge($c);
            return false;
        }
        if ($depth > self::CYCLE_DEPTH || count($v) >> self::LEAN_SHIFT > $this->budget) {
            // 予算の中で比べ切れない長さの配列は、途中でやめられる、入れ物を作るたどり方に任せる
            $this->charge($c);
            return null;
        }
        foreach ($v as $k => $x) {
            if (!array_key_exists($k, $w)) {
                $this->charge($c);
                return false;
            }
            $y = $w[$k];
            if (is_array($x)) {
                $this->charge($c);
                $c = 0;
                if (!is_array($y)) {
                    return false;
                }
                if ($this->budget < 0) {
                    $this->budget = -1;
                    throw $this->stop;
                }
                $equal = $this->lean($x, $y, $depth + 1);
                if ($equal !== true) {
                    return $equal;
                }
            } elseif (is_object($x)) {
                $this->charge($c);
                return null;
            } else {
                if (is_string($x)) {
                    $c += 1 + (strlen($x) >> (self::STRING_SHIFT - self::LEAN_SHIFT));
                    if ($c >> self::LEAN_SHIFT > $this->budget) {
                        // `spend()` と同じく、予算を使い切るなら、長い文字列を比べる前にやめる
                        $this->charge($c);
                        $this->budget = -1;
                        throw $this->stop;
                    }
                } else {
                    $c++;
                }
                if ($x !== $y) {
                    $this->charge($c);
                    return false;
                }
            }
        }
        $this->charge($c);
        if ($this->budget < 0) {
            $this->budget = -1;
            throw $this->stop;
        }
        return true;
    }

    /** `lean()` の手間 `$c`(LEAN_SHIFT の単位)を、端数を持ち越して予算から引く。 */
    private function charge(int $c): void
    {
        $c += $this->leanRest;
        $this->budget -= $c >> self::LEAN_SHIFT;
        $this->leanRest = $c & ((1 << self::LEAN_SHIFT) - 1);
    }

    /** 値 `$v` を比べる前に、その手間を予算から引く。予算を使い切ったか、違いを MAX 件記録していればやめる。 */
    private function spend(mixed $v, int|string|null $k): void
    {
        $this->budget -= is_string($v) ? 1 + (strlen($v) >> self::STRING_SHIFT) : (is_array($v) ? 2 : (is_object($v) ? 8 : 1));
        if ($this->budget < 0 || $this->full) {
            $this->halt($k);
        }
    }

    /**
     * 探すのをやめる。`$k` が null でなければ、一番上の入れ物の、今見ている要素から後ろを比べていない。
     * null なら、一番上の入れ物の中を何も比べていない。
     */
    private function halt(int|string|null $k): never
    {
        if (!$this->probe) {
            $this->stopAt = [$this->levels($this->d), $k === null ? null : $this->at];
            // 開いている入れ物ごとに、たどっていた子の位置(その後ろは比べていない)
            for ($i = 0; $i < $this->d; $i++) {
                $this->stopOrds[$this->id[$i]] = $this->ord[$i + 1];
            }
            for ($i = 0; $i <= $this->d; $i++) {
                if ($this->lim[$i] === null && $this->miss[$i]) {
                    $this->extrasLeft[$this->id[$i]] = true;
                }
            }
            if ($this->d >= 0) {
                $this->stopOrds[$this->id[$this->d]] = $k === null ? -1 : $this->at;
            }
        }
        throw $this->stop;
    }

    // ---------------------------------------------------------------- 記録

    /**
     * 入れ物 `$d` までの段。text 形式で使う。全ての段か、2 * CHAIN より深ければ、根元と末尾の CHAIN 段ずつと、
     * その間を省いたことを示す1つ(その後ろの段が、省いた最後の段の場所を持つ)。
     *
     * @return list<array<string, mixed>>
     */
    private function levels(int $d): array
    {
        $out = [];
        $from = $d - self::CHAIN + 1;
        for ($i = 0; $i <= $d; $i++) {
            if ($i >= self::CHAIN && $i < $from) {
                $out[] = ['skip' => true, 'depth' => $i, 'o' => $this->ord[$i], 'id' => $this->id[$i], 'key' => $this->key[$i], 'seg' => $this->textSeg($i)];
                $before = $this->textSeg($from - 1);
                $i = $from - 1;
                continue;
            }
            $level = ['id' => $this->id[$i], 'depth' => $i, 'o' => $this->ord[$i], 'key' => $this->key[$i], 'seg' => $this->textSeg($i),
                'e' => $this->ve[$i], 'a' => $this->va[$i], 'shift' => $this->shifts[$this->id[$i]] ?? null,
                'shadowed' => $this->shadowed[$i]];
            if (isset($before)) {
                $level['before'] = $before;
                unset($before);
            }
            $out[] = $level;
        }
        return $out;
    }

    /** 段 `$i` の、親の中の場所の `path` での書き方(同じ入れ物の間は、作ったものを使う)。 */
    private function seg(int $i): string
    {
        if (($this->sgId[$i] ?? 0) === $this->id[$i]) {
            return $this->sg[$i];
        }
        $this->sgId[$i] = $this->id[$i];
        return $this->sg[$i] = $this->segment($i - 1, $this->key[$i], $i === 0 ? '' : $this->kindAt($i), DifferenceView::LINE);
    }

    /** 同じく、text 形式での書き方。 */
    private function textSeg(int $i): string
    {
        if (($this->tgId[$i] ?? 0) === $this->id[$i]) {
            return $this->tg[$i];
        }
        $this->tgId[$i] = $this->id[$i];
        return $this->tg[$i] = $this->segment($i - 1, $this->key[$i], $i === 0 ? '' : $this->kindAt($i), DifferenceView::KEY);
    }

    /**
     * 入れ物 `$p` までの場所に `$last` を続けたもの。`DifferenceView::LINE` バイトに収まれば全ての段を書き、
     * 超えるときだけ、根元と末尾からそれぞれ半分まで段を残し、間を `/* N 段を省略 *\/` にする。そのとき、半分に
     * 入らない長い段は、キーを短く切った text 形式の書き方(`$lastShort` は `$last` のそれ)にする。
     */
    private function pathTo(int $p, string $last, string $lastShort): string
    {
        // 全体の長さ。超えたと分かったところで数えるのをやめる(1段は 3 バイト以上なので、数える段にも上限がある)
        $length = strlen($last);
        for ($i = 0; $i <= $p && $length <= DifferenceView::LINE; $i++) {
            $length += strlen($this->seg($i));
        }
        if ($length <= DifferenceView::LINE) {
            $path = '';
            for ($i = 0; $i <= $p; $i++) {
                $path .= $this->seg($i);
            }
            return $path . $last;
        }
        $half = intdiv(DifferenceView::LINE - 40, 2);   // 40: 間に書く注記の分
        $head = '';
        for ($i = 0; $i <= $p; $i++) {
            $s = $this->seg($i);
            if (strlen($s) > $half) {
                $s = $this->textSeg($i);
            }
            if (strlen($head) + strlen($s) > $half) {
                break;
            }
            $head .= $s;
        }
        $tail = strlen($last) > $half ? $lastShort : $last;
        for ($j = $p; $j >= $i; $j--) {
            $s = $this->seg($j);
            if (strlen($s) > $half) {
                $s = $this->textSeg($j);
            }
            if (strlen($tail) + strlen($s) > $half) {
                break;
            }
            $tail = $s . $tail;
        }
        return $j < $i ? $head . $tail : $head . '/* ' . ($j - $i + 1) . ' 段を省略 */' . $tail;
    }

    /** 段 `$i` の種類: 'k' 配列の要素、'p' プロパティ、's' 組み込みのクラスの状態。 */
    private function kindAt(int $i): string
    {
        return is_object($this->ve[$i - 1]) ? ($this->ord[$i] === -1 ? 's' : 'p') : 'k';
    }

    /** 入れ物 `$p` の中のキー `$k` の書き方。キーとプロパティの名前は `$max` バイトで切る。 */
    private function segment(int $p, int|string|null $k, string $kind, int $max): string
    {
        return match ($kind) {
            '' => '',
            's' => '->__serialize()',
            'p' => '->' . DifferenceView::propertyName($k, $this->shadowed[$p], $max),
            default => '[' . DifferenceView::keyText($k, $max) . ']',
        };
    }

    /**
     * 違い1つ。入れ物 `$p` のキー `$k` の場所(`$k` が null なら、入れ物 `$p` そのもの)。
     *
     * @param array<string, mixed> $extra
     * @return array<string, mixed>
     */
    private function entry(int $p, int|string|null $k, bool $hasE, mixed $e, bool $hasA, mixed $a, array $extra = []): array
    {
        if ($k === null) {
            // 入れ物そのもの: その親の中の場所
            $levels = $p > 0 ? $this->levels($p - 1) : [];
            $path = $p > 0 ? $this->pathTo($p - 1, $this->seg($p), $this->textSeg($p)) : '';
            return ['levels' => $levels, 'path' => $path, 'key' => $p > 0 ? $this->key[$p] : null,
                'o' => $p > 0 ? $this->ord[$p] : -1, 'hasE' => $hasE, 'e' => $e, 'hasA' => $hasA, 'a' => $a] + $extra;
        }
        $kind = is_object($this->ve[$p]) ? 'p' : 'k';
        $last = $this->segment($p, $k, $kind, DifferenceView::LINE);
        $path = $this->pathTo($p, $last, strlen($last) > DifferenceView::KEY ? $this->segment($p, $k, $kind, DifferenceView::KEY) : $last);
        return ['levels' => $this->levels($p), 'path' => $path, 'key' => $k,
            'o' => $this->at, 'hasE' => $hasE, 'e' => $e, 'hasA' => $hasA, 'a' => $a] + $extra;
    }

    /**
     * 一番上の入れ物のキー `$k` の違いを記録する(`$k` が null なら、一番上の入れ物そのもの)。
     *
     * @param array<string, mixed> $extra
     */
    private function record(int|string|null $k, bool $hasE, mixed $e, bool $hasA, mixed $a, array $extra = []): void
    {
        if ($this->probe) {
            throw $this->unequal;
        }
        $this->found = true;
        $this->entries[] = $this->entry($this->d, $k, $hasE, $e, $hasA, $a, $extra);
        if (count($this->entries) >= self::MAX) {
            $this->full = true;
        }
    }

    /**
     * 最初の違いの後の、長さの同じ長い文字列の組。`!==` の代わりに最初に違うバイトを探して比べ、違えば、その位置を
     * 違いに記録する(`!==` と合わせて2度たどらず、表示でも探し直さない)。探す手間は予算から引く。
     */
    private function longStrings(int|string $k, string $v, string $w, int $length): void
    {
        [$at, $line] = self::locate($v, $w, $length);
        $this->budget -= $at >> self::SCAN_SHIFT;
        if ($at !== $length) {
            $this->leaf($k, $v, $w, $at, $line);
        }
    }

    /**
     * 2つの文字列の、先頭から同じバイトの数(最大 `$length`)と、その同じ部分の最後の改行の次の位置(改行が無ければ
     * -1)。2つの文字列を1度だけ読む: `$b` をかたまりごとに写して `$a` の中と比べ、同じ部分の改行は、写した
     * かたまり(`$a` と同じバイト)の中で探す。
     *
     * @return array{int, int}
     */
    private static function locate(string $a, string $b, int $length): array
    {
        $line = -1;
        for ($done = 0; $done < $length; $done += $size) {
            $size = min($done < self::LOCATE_NEAR ? 65536 : self::LOCATE_CHUNK, $length - $done);
            $y = substr($b, $done, $size);
            if (substr_compare($a, $y, $done, $size) !== 0) {
                $same = strspn(substr($a, $done, $size) ^ $y, "\0");
                $p = $same === 0 ? false : strrpos($y, "\n", $same - 1 - $size);
                return [$done + $same, $p === false ? $line : $done + $p + 1];
            }
            $p = strrpos($y, "\n");
            if ($p !== false) {
                $line = $done + $p + 1;
            }
        }
        return [$length, $line];
    }

    /**
     * 入れ物でない値の違い。どちらも改行を含む文字列なら、行で対応付ける。文字列の組では、最初に違うバイトの位置
     * (`$at`)と、その前の最後の改行の次の位置(`$line`。無ければ -1)を違いに記録し、表示で探し直さない。呼ぶ側が
     * 探していなければ、ここで探す。
     *
     * 長い文字列の組を読む回数: 呼ぶ側か `flatEqual()` の `!==`(等しさの判定と同じ1回。最初の違いの後は
     * `longStrings()` が代わりに探す)、`locate()` の1回(改行も、その中で探す)、最初に違うバイトより前に改行が無ければ、その後ろの最初の改行
     * まで(両方の側)。前に改行があれば、行で対応付ける(`lines()`)。
     */
    private function leaf(int|string|null $k, mixed $v, mixed $w, ?int $at = null, int $line = -1): void
    {
        if ($this->probe) {
            throw $this->unequal;
        }
        if (!is_string($v) || !is_string($w)) {
            $this->record($k, true, $v, true, $w);
            return;
        }
        if ($at === null) {
            [$at, $line] = self::locate($v, $w, min(strlen($v), strlen($w)));
            if ($this->found) {
                $this->budget -= $at >> self::SCAN_SHIFT;
            }
        }
        // どちらも改行を含むか。最初に違うバイトより前は2つの文字列で同じなので、そこに改行があれば両方にある。
        // その前の最後の改行の次の位置(最初に違うバイトを含む行の始まり)を `lines()` でも使う
        if ($line >= 0 || (strpos($v, "\n", $at) !== false && strpos($w, "\n", $at) !== false)) {
            $this->lines($k, $v, $w, $at, $line >= 0 ? $line : 0);
            return;
        }
        $this->record($k, true, $v, true, $w, ['at' => $at]);
    }

    /**
     * 複数行の文字列: 行を、リストと同じく位置で対応付ける(行の数が違えば、後ろの等しい行を取り除いてから)。
     * 最初に違うバイト(`$g`。呼ぶ側が探していれば、その手間はもう予算から引いてある)を先に探し、等しければ何も
     * 記録しない。その前は2つの文字列で同じなので、その前の行は片方で1度だけ数え、等しさの判定の `===` と同じく、
     * C の速さで飛ばす(最初の違いでは予算を使わない)。その後ろの行を数える手間は、最初の違いでも予算から引き、
     * 足りなければ文字列全体を1件の違いにしてやめる。`$from` は、呼ぶ側が探していれば、`$g` を含む行の始まり。
     */
    private function lines(int|string|null $k, string $a, string $b, ?int $g = null, ?int $from = null): void
    {
        $la = strlen($a);
        $lb = strlen($b);
        $scanned = $g !== null;
        $g ??= Export::commonPrefix($a, 0, $b, 0, min($la, $lb));
        if ($g === $la && $la === $lb) {
            return;
        }
        $charged = $this->found;
        if (!$this->found) {
            $this->found = true;
            $this->site = $this->entry($this->d, $k, true, $a, true, $b, ['at' => $g]);
        }
        $first = count($this->entries);
        $i = 1;
        $trimmed = false;
        try {
            if ($charged) {
                $this->budget -= ($scanned ? 0 : $g >> self::SCAN_SHIFT) + ($g >> self::COUNT_SHIFT);
            }
            $this->budget -= ($la - $g + $lb - $g) >> self::COUNT_SHIFT;
            if ($this->budget < 0) {
                $this->halt($k);
            }
            // 最初に違う行と、その前に出す CONTEXT 行の始まり(2つの文字列で同じ)を後ろから探し、それより前の改行だけを
            // 数える(最初に違うバイトより前を、行を数える所と行の始まりを探す所で2度読まない)
            $back = [$from ?? self::lineStart($a, $g)];
            while (count($back) <= self::CONTEXT && $back[count($back) - 1] > 0) {
                $back[] = self::lineStart($a, $back[count($back) - 1] - 1);
            }
            $earliest = $back[count($back) - 1];
            $before = ($earliest === 0 ? 0 : substr_count($a, "\n", 0, $earliest)) + count($back) - 1;
            $known = [];
            foreach ($back as $j => $offset) {
                $known[$before + 1 - $j] = $offset;
            }
            $na = $before + substr_count($a, "\n", $g) + 1;
            $nb = $before + substr_count($b, "\n", $g) + 1;
            $extra = ['se' => $a, 'sa' => $b, 'na' => $na, 'nb' => $nb];
            $ma = $mb = PHP_INT_MAX;
            if ($na !== $nb) {
                [$ma, $mb] = $this->lineSuffix($a, $b, $na, $nb, $k);
                $extra['shift'] = [$ma, $mb];
            }
            $trimmed = true;
            $i = $before + 1;
            $start = $known[$i];
            // 最初に違う行とその前に出す行の始まり。表示で探し直さない
            $starts = [$i => $start];
            while ($i > min($ma, $mb) + 1) {
                $i--;
                $start = $known[$i] ?? self::lineStart($a, $start - 1);
                $starts[$i] = $start;
            }
            $base = [$i, $start];
            while ($base[0] > max(1, $i - self::CONTEXT)) {
                $l = $base[0] - 1;
                $base = [$l, $known[$l] ?? self::lineStart($a, $base[1] - 1)];
                $starts[$l] = $base[1];
            }
            $extra['base'] = $base;
            $extra['starts'] = $starts;
            $oa = $ob = $start;
            $firstLine = $i;
            for (; ($oa !== null && $i <= $ma) || ($ob !== null && $i <= $mb); $i++) {
                $lenA = $lenB = null;
                // 最初に違うバイトを含む行の、その前の部分には改行が無いので、行の終わりはその後ろから探す
                $past = $oa !== null && $oa >= $back[0] && $oa <= $g ? $g : $oa;
                if ($oa !== null && $i <= $ma) {
                    $p = strpos($a, "\n", $past);
                    $lenA = ($p === false ? $la : $p) - $oa;
                }
                if ($ob !== null && $i <= $mb) {
                    $q = strpos($b, "\n", $ob >= $back[0] && $ob <= $g ? $g : $ob);
                    $lenB = ($q === false ? $lb : $q) - $ob;
                }
                if ($i > $firstLine) {
                    $this->spend(null, $k);
                    $this->budget -= max($lenA ?? 0, $lenB ?? 0) >> self::SCAN_SHIFT;
                }
                // 行の同じ部分の長さ。表示で使う。2つの文字列は `$g` バイトまで同じなので、同じ位置から始まる行の
                // その部分は探さない
                $c = null;
                if ($lenA !== null && $lenB !== null) {
                    $shorter = min($lenA, $lenB);
                    $c = $oa === $ob && $oa + $shorter <= $g ? $shorter
                        : ($oa === $ob && $oa <= $g ? $g - $oa : Export::commonPrefix($a, $oa, $b, $ob, $shorter));
                }
                if ($c === null || $lenA !== $lenB || $c !== $lenA) {
                    $this->record($k, $lenA !== null, $lenA === null ? null : [$oa, $lenA],
                        $lenB !== null, $lenB === null ? null : [$ob, $lenB], ['line' => $i, 'at' => $c] + $extra);
                }
                if ($lenA !== null) {
                    $oa = $p === false ? null : $p + 1;
                }
                if ($lenB !== null) {
                    $ob = $q === false ? null : $q + 1;
                }
            }
        } catch (DifferenceStop $stop) {
            if (!$trimmed) {
                // 行を数え切れないか、後ろの等しい行を取り除き切れなかった。文字列全体を1件の違いにする
                if (!$this->full) {
                    $this->record($k, true, $a, true, $b, ['at' => $g]);
                }
                throw $stop;
            }
            // $i 行目から後ろは比べていない(記録したばかりの $i 行目は除く)
            $last = count($this->entries) > $first ? $this->entries[count($this->entries) - 1] : null;
            $from = $last !== null && ($last['line'] ?? null) === $i ? $i + 1 : $i;
            for ($j = $first; $j < count($this->entries); $j++) {
                $this->entries[$j]['stopLine'] = $from;
            }
            throw $stop;
        }
    }

    /**
     * 行の数が違う2つの文字列の、後ろの等しい行を除いた行の数(それぞれ)。同じ予算の中で比べる。
     *
     * @return array{int, int}
     */
    private function lineSuffix(string $a, string $b, int $na, int $nb, int|string|null $k): array
    {
        $ea = strlen($a);
        $eb = strlen($b);
        $s = 0;
        while ($s < min($na, $nb) - 1) {
            $this->spend(null, $k);
            $pa = strrpos($a, "\n", $ea - strlen($a) - 1);
            $pb = strrpos($b, "\n", $eb - strlen($b) - 1);
            $length = $ea - $pa - 1;
            $this->budget -= $length >> self::SCAN_SHIFT;
            if ($length !== $eb - $pb - 1 || Export::commonPrefix($a, $pa + 1, $b, $pb + 1, $length) !== $length) {
                break;
            }
            $s++;
            $ea = $pa;
            $eb = $pb;
        }
        return [$na - $s, $nb - $s];
    }

    /** バイト `$offset` を含む行の始まり。 */
    public static function lineStart(string $text, int $offset): int
    {
        if ($offset === 0) {
            return 0;
        }
        $p = strrpos($text, "\n", $offset - 1 - strlen($text));
        return $p === false ? 0 : $p + 1;
    }
}
