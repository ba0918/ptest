<?php

declare(strict_types=1);

// 検証の失敗に添える expected と actual の文字列。PHP のコードとして読める形にし、深さと長さを切り詰める。
// 全体の長さの上限は、書いている途中で確かめ、上限に達したらそれ以上たどらない。作る文字列と使う
// メモリが、値の大きさではなく上限で決まるようにするため。

namespace Ptest\Internal;

use function chr, intdiv, is_string, max, min, ord, preg_match, sprintf, strlen, strspn, strtr, substr, substr_compare,
    substr_count;

final class Export
{
    /** 配列とオブジェクトをたどる深さの上限。 */
    private const MAX_DEPTH = 6;
    /** 配列とオブジェクトの要素の数の上限。 */
    private const MAX_ITEMS = 50;
    /** 文字列の長さ(バイト)の上限。 */
    private const MAX_STRING = 2000;
    /** 長い文字列を途中から書くとき、最初に違うバイトの前に残すバイトの数。 */
    private const LEAD = 100;
    /** 全体の長さ(バイト)の上限。 */
    public const MAX_TOTAL = 20000;
    /**
     * `brief()` で、文字列を書く手間と、オブジェクトを開く手間。Xdebug と PCOV を読み込んだ状態で測った手間
     * (整数が約 0.3 µs、文字列が約 1 µs、オブジェクトを開くのが約 3.5 µs)の比から決めた。
     */
    private const WORK_STRING = 4;
    private const WORK_OBJECT = 8;
    /**
     * `brief()` の手間を使い切った後に書く、文字列の長さ(バイト)の上限。違う2つの文字列を短く書くとき
     * (`differing()` などの `$short`)も、この長さにし、最初に違うバイトの SPENT_LEAD バイト前から書く。
     */
    private const SPENT_STRING = 100;
    private const SPENT_LEAD = 40;
    /** `measured()` の、書く手間を数えるだけで使い切らないための初めの値。 */
    private const UNLIMITED = PHP_INT_MAX >> 1;
    /** 長い文字列の同じ部分を探すときに、一度に比べるバイトの数。 */
    private const CHUNK = 65536;

    /** 書いた文字列。 */
    private string $text = '';

    /** 全体の長さの上限に達し、書くのをやめたか。 */
    private bool $full = false;

    /** @var array<int, true> たどっている途中のオブジェクト */
    private array $path = [];

    /**
     * @var array<int, array{object, array{array<array-key, mixed>, int, string, string|null}}>|null
     *      `remember()` の間に読んだオブジェクトの中身(`contents()`)。オブジェクトも持ち、番号が使い回されないようにする
     */
    private static ?array $contents = null;

    /**
     * @param int $max 全体の長さの上限
     * @param int|null $work 書く手間の残り(`brief()`)。null なら数えない
     */
    private function __construct(private int $max, private ?int $work = null)
    {
    }

    /**
     * 利用者のコードが例外を投げても、例外を外に出さない。`$max` を全体の長さの上限より小さくすると、
     * 入りきらない部分の手前までを書く(値の違いの差分の1行に入れるため)。
     */
    public static function value(mixed $value, int $max = self::MAX_TOTAL): string
    {
        $export = new self($max);
        try {
            $export->export($value, 0);
        } catch (\Throwable $error) {
            return get_debug_type($value) . ' /* 文字列にできません: ' . self::name($error::class) . ' */';
        }
        return $export->full ? $export->text . ' /* 長さの上限に達したので、以降を省略 */' : $export->text;
    }

    /**
     * `value()` と同じく書くが、手間を `$work` から引く。値1つを 1、文字列(キーも)を `literalWork()`、配列を 2、
     * オブジェクトを開くのを 1 + WORK_OBJECT とプロパティ 64 個ごとに 1 と数える。`$work` を使い切った後の配列と
     * オブジェクトは、深さの上限の所と同じく、中を書かずに要素の数か省略だけを書き、文字列は SPENT_STRING バイト
     * までを書く。値の違いの差分の、違いの無い行と、書く手間の上限を使い切った後の違う値に入れるため(どちらも
     * 1つの報告に数多くあり、1つずつ全てを書くと、時間が等しさの判定の手間によらなくなる)。
     */
    public static function brief(mixed $value, int $max, int &$work): string
    {
        $export = new self($max, $work);
        try {
            $export->export($value, 0);
        } catch (\Throwable $error) {
            return get_debug_type($value) . ' /* 文字列にできません: ' . self::name($error::class) . ' */';
        } finally {
            $work = $export->work;
        }
        return $export->full ? $export->text . ' /* 長さの上限に達したので、以降を省略 */' : $export->text;
    }

    /**
     * `value()` と同じものを書き、その手間(`brief()` の数え方)を `$work` から引く。手間で書き方を変えない。
     */
    public static function measured(mixed $value, int &$work, int $max = self::MAX_TOTAL): string
    {
        $export = new self($max, self::UNLIMITED);
        try {
            $export->export($value, 0);
        } catch (\Throwable $error) {
            return get_debug_type($value) . ' /* 文字列にできません: ' . self::name($error::class) . ' */';
        } finally {
            $work -= self::UNLIMITED - $export->work;
        }
        return $export->full ? $export->text . ' /* 長さの上限に達したので、以降を省略 */' : $export->text;
    }

    /**
     * 書いた文字列リテラル1つの手間(`brief()` の数え方)。WORK_STRING に、128 バイトごとに 1 と、エスケープ 16 個
     * ごとに 1 を足す。2000 バイトの文字列を書く時間を、Xdebug と PCOV を読み込んだ状態で測って決めた(引用符だけ
     * 14 µs、UTF-8 として正しくないバイトだけ 55 µs、ASCII 3 µs。1 は約 0.3 µs)。
     */
    public static function literalWork(string $literal): int
    {
        return self::WORK_STRING + (strlen($literal) >> 7) + intdiv(substr_count($literal, '\\'), 16);
    }

    /** `brief()` の手間を使い切ったか。 */
    private function spent(): bool
    {
        return $this->work !== null && $this->work <= 0;
    }

    /**
     * `forget()` までの間、同じオブジェクトの中身を1度だけ読む。プロパティを読む手間はプロパティの数に比例するので、
     * 1つの報告の中で同じオブジェクトを何度も書くとき(同じインスタンスを並べたリストの前後の行など)に、その数だけ
     * 読み直さないようにする。その間、オブジェクトの中身は変わらないものとする。
     */
    public static function remember(): void
    {
        self::$contents = [];
    }

    public static function forget(): void
    {
        self::$contents = null;
    }

    /** `$piece` を書き足す。入りきらなければ書かずに、上限に達したことにする。 */
    private function emit(string $piece): void
    {
        if ($this->full) {
            return;
        }
        if (strlen($this->text) + strlen($piece) > $this->max) {
            $this->full = true;
            if ($this->max < self::MAX_TOTAL) {
                $this->text .= self::head($piece, $this->max - strlen($this->text));
            }
            return;
        }
        $this->text .= $piece;
    }

    private function export(mixed $value, int $depth): void
    {
        if ($this->full) {
            return;
        }
        if ($this->work !== null) {
            $this->work -= is_string($value) ? self::WORK_STRING : 1;
        }
        match (true) {
            $value === null => $this->emit('null'),
            is_bool($value) => $this->emit($value ? 'true' : 'false'),
            is_int($value) => $this->emit((string) $value),
            is_float($value) => $this->emit(self::float($value)),
            is_string($value) => $this->emit($this->charged(
                $this->spent() ? self::literal($value, 0, self::SPENT_STRING) : self::string($value),
            )),
            is_array($value) => $this->array($value, $depth),
            is_object($value) => $this->object($value, $depth),
            // リソースは同じリソースかで比べるので、番号を添えて区別できるようにする
            default => $this->emit(get_debug_type($value) . ' /* #' . get_resource_id($value) . ' */'),
        };
    }

    /**
     * `brief()` で、書いた文字列リテラルの、長さとエスケープの手間を引く(`literalWork()`。WORK_STRING は
     * `export()` で引いてある)。その手間は、文字列を1つ書く手間の数十倍になることがある(UTF-8 として正しくない
     * バイトが 2000 続くと、約 25 倍)。エスケープの `\x` だけを数えると、引用符だけの 2000 バイトの文字列
     * (約 14 µs)を軽く数え、違いの無い行の手間が時間の上限を超えた。
     */
    private function charged(string $literal): string
    {
        if ($this->work !== null) {
            $this->work -= self::literalWork($literal) - self::WORK_STRING;
        }
        return $literal;
    }

    private static function float(float $value): string
    {
        if (is_nan($value)) {
            return 'NAN';
        }
        if (is_infinite($value)) {
            return $value > 0 ? 'INF' : '-INF';
        }
        $text = var_export($value, true);
        return $text;
    }

    private static function string(string $value): string
    {
        return self::literal($value, 0, self::MAX_STRING);
    }

    /** 配列のキー。キーは、違うキーが同じに見えないよう、長さを切り詰めずに書く。 */
    public static function key(int|string $key): string
    {
        return is_int($key) ? (string) $key : self::literal($key, 0, null);
    }

    /**
     * クラスかプロパティの名前。そのまま書く。制御文字か UTF-8 として正しくないバイトを含む名前(匿名クラスの
     * 名前は NUL を含む)だけ、キーと同じく文字列リテラルで書き、端末に制御文字を出さない。
     */
    public static function name(string $name): string
    {
        return self::plain($name) ? $name : self::literal($name, 0, null);
    }

    /**
     * 違う2つの文字列の、`$value` の方。長さの上限を超えるときは、先頭だけを残すと違いが隠れることがあるので、
     * 最初に違うバイトの少し前から書く(`Export::start()`)。`$room` があれば、書いた後に `$room` バイトに切られても
     * 最初に違うバイトが残るようにする。`$common` は、分かっていれば、2つの文字列の先頭から同じバイトの数
     * (探し直さない)。`$short` なら、最初に違うバイトを含む SPENT_STRING バイトだけを書く。
     */
    public static function differing(string $value, string $other, ?int $room = null, ?int $common = null, bool $short = false): string
    {
        $from = self::start($value, 0, strlen($value), $other, 0, strlen($other), $room, true, $common, $short);
        return self::literal($value, $from, $short ? self::SPENT_STRING : self::MAX_STRING);
    }

    /**
     * `differing()` が書く文字列が `$room` によらないか。最初に違うバイト(先頭から同じバイトの数 `$common`)が長さの
     * 上限の外にあれば、`$room` によらずその少し前から書く(`Export::start()`)。
     */
    public static function roomless(?int $common, bool $short = false): bool
    {
        return $common !== null && $common >= ($short ? self::SPENT_STRING : self::MAX_STRING);
    }

    /**
     * 複数行の文字列の1行(`$text` の `$offset` バイト目から `$length` バイト)を、文字列リテラルにする。
     * `$other`(違う相手の行。`[文字列, 位置, 長さ]`)があれば、最初に違うバイトの少し前から書く。
     * 行を取り出して写さずに書くので、長い行でも、使うメモリは長さの上限で決まる。`$common` と `$short` は
     * `differing()` と同じ。
     *
     * @param array{string, int, int}|null $other
     */
    public static function lineLiteral(string $text, int $offset, int $length, ?array $other, ?int $common = null, bool $short = false): string
    {
        $from = $other === null ? 0 : self::start($text, $offset, $length, $other[0], $other[1], $other[2], null, true, $common, $short);
        $max = $short ? self::SPENT_STRING : self::MAX_STRING;
        return self::literal(substr($text, $offset + $from, min($max, $length - $from)), 0, null, $from, $length - $from);
    }

    /**
     * 複数行の文字列の1行(`$text` の `$offset` バイト目から `$length` バイト)を、引用符を付けずにそのまま書く。
     * 制御文字か UTF-8 として正しくないバイトを含む行だけ、文字列と同じエスケープで書き(`\` も `\\` にする)、
     * 端末に制御文字を出さず、違う行が同じに見えないようにする。長さは文字列と同じく切り詰め、`$other`(違う相手の
     * 行。`[文字列, 位置, 長さ]`)があれば、最初に違うバイトの少し前から書く。相手の行をエスケープするときは、
     * この行もエスケープする。`\r` の2文字の行と CR を含む行が同じに見えないように。
     *
     * `$room`、`$common`、`$short` は `differing()` と同じ(`$other` が無ければ、`$short` は先頭の SPENT_STRING
     * バイトだけを書く)。
     *
     * @param array{string, int, int}|null $other
     */
    public static function line(string $text, int $offset, int $length, ?array $other = null, ?int $room = null, ?int $common = null, bool $short = false): string
    {
        $from = $other === null ? 0 : self::start($text, $offset, $length, $other[0], $other[1], $other[2], $room, false, $common, $short);
        $max = $short ? self::SPENT_STRING : self::MAX_STRING;
        $value = substr($text, $offset + $from, min($max, $length - $from));
        $plain = self::plain($value);
        if ($plain && $other !== null) {
            [$otherText, $otherOffset, $otherLength] = $other;
            $plain = self::plain(substr($otherText, $otherOffset + $from, max(0, min($max, $otherLength - $from))));
        }
        [$prefix, $suffix] = self::notes($from, $length - $from - strlen($value));
        return $prefix . ($plain ? $value : self::escape($value, false)) . $suffix;
    }

    /**
     * 違う2つの文字列(`$a` の `$offsetA` バイト目から `$lengthA` バイトと、`$b` の同じく)を書き始める位置。
     * 最初に違うバイトが長さの上限の内にあり、`$room` があれば先頭から書いて `$room` バイトの内に入るなら先頭から、
     * そうでなければその `LEAD` バイト前から。UTF-8 の文字の途中からにはしない(2つの文字列はそこまで同じなので、
     * 同じ位置になる)。`$quoted` は、引用符で囲んで書くか。`$common` と `$short` は `differing()` と同じ(`$short`
     * なら、長さの上限は SPENT_STRING、前に残すのは SPENT_LEAD バイト)。
     */
    private static function start(string $a, int $offsetA, int $lengthA, string $b, int $offsetB, int $lengthB, ?int $room, bool $quoted, ?int $common, bool $short): int
    {
        $common ??= self::commonPrefix($a, $offsetA, $b, $offsetB, min($lengthA, $lengthB));
        if ($common < ($short ? self::SPENT_STRING : self::MAX_STRING)
            && ($room === null || self::shownWithin(substr($a, $offsetA, min($common + 1, $lengthA)), $room, $quoted))) {
            return 0;
        }
        $from = max(0, $common - ($short ? self::SPENT_LEAD : self::LEAD));
        // UTF-8 の文字の先頭は、続きのバイトの 3 つ前までにある。それより前に無ければ、正しい UTF-8 ではないので、
        // そこから書く(正しくないバイトが続く長い文字列で、先頭まで戻らないように)
        for ($back = 0; $back < 3 && $from > 0 && (ord($a[$offsetA + $from]) & 0xC0) === 0x80; $back++) {
            $from--;
        }
        return $from;
    }

    /**
     * 文字列の先頭 `$head` を書いたものが、後ろの注記と引用符を足しても `$room` バイトに入るか。書いたときの長さは、
     * エスケープで長くなる分を多めに見積もる。
     */
    private static function shownWithin(string $head, int $room, bool $quoted): bool
    {
        $length = strlen(self::escape($head, $quoted)) + ($quoted ? substr_count($head, "'") : 0);
        return $length + 60 <= $room;
    }

    /**
     * 2つの文字列の部分の、先頭から同じバイトの数(最大 `$length`)。かたまりごとに比べ、長い文字列でも
     * 比べる部分より大きな文字列を作らない。
     */
    public static function commonPrefix(string $a, int $offsetA, string $b, int $offsetB, int $length): int
    {
        $done = 0;
        while ($done < $length) {
            $size = min(self::CHUNK, $length - $done);
            // 写すのは片方だけにし、もう片方は元の文字列の中で比べる(写す量が半分になる)
            $y = substr($b, $offsetB + $done, $size);
            if (substr_compare($a, $y, $offsetA + $done, $size) !== 0) {
                return $done + strspn(substr($a, $offsetA + $done, $size) ^ $y, "\0");
            }
            $done += $size;
        }
        return $length;
    }

    /**
     * 文字列リテラル。`$value` の `$from` バイト目から `$length` バイト(null なら最後まで)を書き、
     * 省いた前後のバイト数を添える。`$skipped` と `$rest` は、`$value` が長い文字列の一部のときに、
     * その前と後ろに省いたバイト数として、注記に足す。
     */
    private static function literal(string $value, int $from, ?int $length, int $skipped = 0, ?int $rest = null): string
    {
        $part = substr($value, $from, $length);
        [$prefix, $suffix] = self::notes($skipped + $from, ($rest ?? strlen($value) - $from) - strlen($part));
        if (self::plain($part)) {
            return $prefix . "'" . strtr($part, ['\\' => '\\\\', "'" => "\\'"]) . "'" . $suffix;
        }
        return $prefix . '"' . self::escape($part, true) . '"' . $suffix;
    }

    /**
     * 文字列の前と後ろを省いたときに添える注記。
     *
     * @return array{0: string, 1: string}
     */
    private static function notes(int $before, int $after): array
    {
        return [
            $before > 0 ? '/* 先頭の ' . $before . ' バイトを省略 */ ' : '',
            $after > 0 ? ' /* 後ろの ' . $after . ' バイトを省略 */' : '',
        ];
    }

    /** `$text` の先頭の、`$bytes` バイト以内の部分。UTF-8 の文字の途中では切らない。 */
    public static function head(string $text, int $bytes): string
    {
        if ($bytes <= 0) {
            return '';
        }
        if (strlen($text) <= $bytes) {
            return $text;
        }
        while ($bytes > 0 && (ord($text[$bytes]) & 0xC0) === 0x80) {
            $bytes--;
        }
        return substr($text, 0, $bytes);
    }

    /** 制御文字も UTF-8 として正しくないバイトも含まないか。 */
    private static function plain(string $value): bool
    {
        return preg_match('//u', $value) === 1 && preg_match('/[\x00-\x1F\x7F]/', $value) !== 1;
    }

    /**
     * 制御文字や UTF-8 として正しくないバイトを、PHP のエスケープで書く。`$quoted` なら、二重引用符の中に
     * 書くので、`"` と `$` もエスケープする。
     */
    private static function escape(string $value, bool $quoted): string
    {
        static $maps = null;
        if ($maps === null) {
            $map = ["\n" => '\n', "\r" => '\r', "\t" => '\t', '\\' => '\\\\'];
            for ($code = 0; $code < 0x20; $code++) {
                $map[chr($code)] ??= sprintf('\x%02X', $code);
            }
            $map[chr(0x7F)] = '\x7F';
            $maps = [$map, $map + ['"' => '\"', '$' => '\$']];
        }
        $escaped = strtr($value, $maps[$quoted ? 1 : 0]);
        // UTF-8 として正しくないバイトは、正しい部分を残してエスケープする
        if (preg_match('//u', $escaped) !== 1) {
            $escaped = self::escapeInvalidUtf8($escaped);
        }
        return $escaped;
    }

    /**
     * UTF-8 として正しくないバイトを `\xHH` にする。制御文字をエスケープした後の文字列に使うので、`$text` は NUL を
     * 含まない。正しくないバイトの前に NUL を置いてから、NUL とそのバイトの組を置き換え、バイトごとに PHP の
     * 処理を回さない(正しくないバイトが続く長い文字列でも、手間がバイト数に比例する PHP の処理にならないように)。
     */
    private static function escapeInvalidUtf8(string $text): string
    {
        static $map = null;
        if ($map === null) {
            $map = [];
            for ($code = 0x80; $code <= 0xFF; $code++) {
                $map["\0" . chr($code)] = sprintf('\x%02X', $code);
            }
        }
        // \G で、前の置き換えの終わりから続けてだけ探す(最後の正しくないバイトの後ろを、位置ごとに探し直さない)
        $marked = preg_replace('/\G((?:[\x00-\x7F]|[\xC2-\xDF][\x80-\xBF]|\xE0[\xA0-\xBF][\x80-\xBF]|[\xE1-\xEC\xEE\xEF][\x80-\xBF]{2}|\xED[\x80-\x9F][\x80-\xBF]|\xF0[\x90-\xBF][\x80-\xBF]{2}|[\xF1-\xF3][\x80-\xBF]{3}|\xF4[\x80-\x8F][\x80-\xBF]{2})*+)([\x80-\xFF])/', "\$1\0\$2", $text);
        return strtr((string) $marked, $map);
    }

    /**
     * @param array<array-key, mixed> $value
     * @param int|null $total 要素の数。`$value` が先頭の一部だけのときに、全体の数を渡す
     */
    private function array(array $value, int $depth, ?int $total = null): void
    {
        $total ??= count($value);
        if ($value === []) {
            $this->emit('[]');
            return;
        }
        if ($depth >= self::MAX_DEPTH || $this->spent()) {
            $this->emit('[/* ' . $total . ' 件 */]');
            return;
        }
        if ($this->work !== null) {
            $this->work--;
        }
        $list = array_is_list($value);
        $this->emit('[');
        $written = 0;
        $noted = false;
        foreach ($value as $key => $item) {
            if ($this->full) {
                return;
            }
            if ($written > 0) {
                $this->emit(', ');
            }
            if ($written === self::MAX_ITEMS) {
                $this->emit('/* 他 ' . ($total - self::MAX_ITEMS) . ' 件 */');
                $noted = true;
                break;
            }
            if (!$list) {
                $this->export($key, $depth + 1);
                $this->emit(' => ');
            }
            $this->export($item, $depth + 1);
            $written++;
        }
        if ($total > $written && !$noted) {
            $this->emit(', /* 他 ' . ($total - $written) . ' 件 */');
        }
        $this->emit(']');
    }

    /**
     * 日時は、利用者のクラスが上書きしたメソッドを呼ばずに、組み込みのクラスの format() で書く。
     * 書けなければ(親のコンストラクタを呼んでいないなど)、書けなかったことが分かる形にする。
     */
    private static function date(\DateTimeInterface $value, string $class): string
    {
        $text = self::dateText($value);
        if ($text instanceof \Throwable) {
            return $class . ' /* 日時を読めません: ' . $text::class . ' */';
        }
        [$date, $time, $zone] = explode(' ', $text, 3);
        return 'new ' . $class . "('{$date} {$time}', new \\DateTimeZone('{$zone}'))";
    }

    /** 日時の `Y-m-d H:i:s.u e`。書けなければ、そのときの例外。 */
    private static function dateText(\DateTimeInterface $value): string|\Throwable
    {
        $builtin = $value instanceof \DateTimeImmutable ? \DateTimeImmutable::class : \DateTime::class;
        try {
            return (string) (new \ReflectionMethod($builtin, 'format'))->invoke($value, 'Y-m-d H:i:s.u e');
        } catch (\Throwable $error) {
            return $error;
        }
    }

    /**
     * 等しさの判定が比べるプロパティ。先頭の `MAX_ITEMS` 個だけを、書くときのキーにして返す。キーは
     * プロパティの名前にする。親クラスの private などで同じ名前が2つ以上あれば、区別できるよう、それらは
     * 宣言したクラスを含むキー("\0クラス名\0名前"、"\0*\0名前")のままにする。
     *
     * @return array{0: array<array-key, mixed>, 1: int} 先頭のプロパティと、プロパティの数
     */
    private static function properties(object $value): array
    {
        $properties = ObjectState::properties($value);
        $entries = [];
        $names = [];
        foreach ($properties as $key => $item) {
            if (count($entries) === self::MAX_ITEMS) {
                break;
            }
            $name = is_string($key) && str_starts_with($key, "\0") ? substr($key, strrpos($key, "\0") + 1) : $key;
            $entries[] = [$key, $name, $item];
            $names[$name] = ($names[$name] ?? 0) + 1;
        }
        $shown = [];
        foreach ($entries as [$key, $name, $item]) {
            $shown[$names[$name] === 1 ? $name : $key] = $item;
        }
        return [$shown, count($properties)];
    }

    /**
     * オブジェクトの書く中身: 先頭のプロパティ(と、日時の値か組み込みのクラスの状態)、その数、後ろに添える注記。
     * 中身ではなく1つの文字列で書くもの(プロパティの無い日時)は、その文字列。
     *
     * @return array{array<array-key, mixed>, int, string, string|null}
     */
    private static function contents(object $value, string $class, int $id): array
    {
        [$properties, $count] = self::properties($value);
        // 等しさの判定と同じく、日時は日時の値とプロパティ、組み込みのクラスの状態が見えるものは
        // その状態とプロパティを書く。状態が見えないものは、同じインスタンスかで比べるので、それが分かる
        // ようにする
        $note = '';
        if ($value instanceof \DateTimeInterface) {
            if ($count === 0) {
                return [[], 0, '', self::date($value, $class)];
            }
            $text = self::dateText($value);
            $properties = ['format()' => $text instanceof \Throwable ? '日時を読めません: ' . $text::class : $text] + $properties;
            $count++;
        } else {
            $state = ObjectState::builtin($value);
            if (is_array($state)) {
                $properties = ['__serialize()' => $state] + $properties;
                $count++;
            } elseif ($state === false) {
                $note = " /* 中身を読めないクラス。インスタンス #{$id} */";
            }
        }
        return [$properties, $count, $note, null];
    }

    private function object(object $value, int $depth): void
    {
        $class = '\\' . self::name($value::class);
        if ($value instanceof \UnitEnum) {
            $this->emit($class . '::' . $value->name);
            return;
        }
        if ($value instanceof \Closure) {
            // クロージャは同じインスタンスかで比べるので、同じ場所で作ったものも区別できるようにする
            $function = new \ReflectionFunction($value);
            $where = $function->getFileName() === false
                ? ''
                : $function->getFileName() . ':' . $function->getStartLine() . '、';
            $this->emit('function () { /* ' . $where . 'インスタンス #' . spl_object_id($value) . ' */ }');
            return;
        }
        $id = spl_object_id($value);
        if (isset($this->path[$id])) {
            $this->emit($class . ' /* 循環 */');
            return;
        }
        if ($depth >= self::MAX_DEPTH || $this->spent()) {
            $this->emit($class . '::__set_state([/* 省略 */])');
            return;
        }
        try {
            ObjectState::initialize($value);
        } catch (\Throwable $error) {
            $this->emit($class . ' /* lazy object を初期化できません: ' . self::name($error::class) . ' */');
            return;
        }
        if (self::$contents !== null && isset(self::$contents[$id])) {
            [$properties, $count, $note, $text] = self::$contents[$id][1];
        } else {
            [$properties, $count, $note, $text] = self::contents($value, $class, $id);
            if (self::$contents !== null) {
                self::$contents[$id] = [$value, [$properties, $count, $note, $text]];
            }
        }
        if ($this->work !== null) {
            $this->work -= self::WORK_OBJECT + intdiv($count, 64);
        }
        if ($text !== null) {
            $this->emit($text);
            return;
        }
        $this->path[$id] = true;
        $this->emit($class . '::__set_state(');
        $this->array($properties, $depth, $count);
        $this->emit(')' . $note);
        unset($this->path[$id]);
    }
}
