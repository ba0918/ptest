<?php

declare(strict_types=1);

// 検証の失敗に添える expected と actual の文字列。PHP のコードとして読める形にし、深さと長さを切り詰める。
// 全体の長さの上限は、書いている途中で確かめ、上限に達したらそれ以上たどらない。作る文字列と使う
// メモリが、値の大きさではなく上限で決まるようにするため。

namespace Ptest\Internal;

final class Export
{
    /** 配列とオブジェクトをたどる深さの上限。 */
    private const MAX_DEPTH = 6;
    /** 配列とオブジェクトの要素の数の上限。 */
    private const MAX_ITEMS = 50;
    /** 文字列の長さ(バイト)の上限。 */
    private const MAX_STRING = 2000;
    /** 全体の長さ(バイト)の上限。 */
    private const MAX_TOTAL = 20000;

    /** 書いた文字列。 */
    private string $text = '';

    /** 全体の長さの上限に達し、書くのをやめたか。 */
    private bool $full = false;

    /** @var array<int, true> たどっている途中のオブジェクト */
    private array $path = [];

    private function __construct()
    {
    }

    /** 利用者のコードが例外を投げても、例外を外に出さない。 */
    public static function value(mixed $value): string
    {
        $export = new self();
        try {
            $export->export($value, 0);
        } catch (\Throwable $error) {
            return get_debug_type($value) . ' /* 文字列にできません: ' . $error::class . ' */';
        }
        return $export->full ? $export->text . ' /* 長さの上限に達したので、以降を省略 */' : $export->text;
    }

    /** `$piece` を書き足す。入りきらなければ書かずに、上限に達したことにする。 */
    private function emit(string $piece): void
    {
        if ($this->full) {
            return;
        }
        if (strlen($this->text) + strlen($piece) > self::MAX_TOTAL) {
            $this->full = true;
            return;
        }
        $this->text .= $piece;
    }

    private function export(mixed $value, int $depth): void
    {
        if ($this->full) {
            return;
        }
        match (true) {
            $value === null => $this->emit('null'),
            is_bool($value) => $this->emit($value ? 'true' : 'false'),
            is_int($value) => $this->emit((string) $value),
            is_float($value) => $this->emit(self::float($value)),
            is_string($value) => $this->emit(self::string($value)),
            is_array($value) => $this->array($value, $depth),
            is_object($value) => $this->object($value, $depth),
            // リソースは同じリソースかで比べるので、番号を添えて区別できるようにする
            default => $this->emit(get_debug_type($value) . ' /* #' . get_resource_id($value) . ' */'),
        };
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
        $suffix = '';
        if (strlen($value) > self::MAX_STRING) {
            $suffix = ' /* 後ろの ' . (strlen($value) - self::MAX_STRING) . ' バイトを省略 */';
            $value = substr($value, 0, self::MAX_STRING);
        }
        $plain = preg_match('//u', $value) === 1 && preg_match('/[\x00-\x1F\x7F]/', $value) !== 1;
        if ($plain) {
            return "'" . strtr($value, ['\\' => '\\\\', "'" => "\\'"]) . "'" . $suffix;
        }
        // 制御文字や UTF-8 として正しくないバイトは、PHP のエスケープで書く
        $escaped = '';
        foreach (str_split($value) as $byte) {
            $code = ord($byte);
            $escaped .= match (true) {
                $byte === "\n" => '\n',
                $byte === "\r" => '\r',
                $byte === "\t" => '\t',
                $byte === '\\' => '\\\\',
                $byte === '"' => '\"',
                $byte === '$' => '\$',
                $code < 0x20 || $code === 0x7F => sprintf('\x%02X', $code),
                default => $byte,
            };
        }
        // UTF-8 として正しくないバイトは、正しい部分を残してエスケープする
        if (preg_match('//u', $escaped) !== 1) {
            $escaped = self::escapeInvalidUtf8($escaped);
        }
        return '"' . $escaped . '"' . $suffix;
    }

    private static function escapeInvalidUtf8(string $text): string
    {
        $result = '';
        $length = strlen($text);
        $offset = 0;
        while ($offset < $length) {
            if (preg_match('/\G(?:[\x00-\x7F]|[\xC2-\xDF][\x80-\xBF]|\xE0[\xA0-\xBF][\x80-\xBF]|[\xE1-\xEC\xEE\xEF][\x80-\xBF]{2}|\xED[\x80-\x9F][\x80-\xBF]|\xF0[\x90-\xBF][\x80-\xBF]{2}|[\xF1-\xF3][\x80-\xBF]{3}|\xF4[\x80-\x8F][\x80-\xBF]{2})+/', $text, $match, 0, $offset) === 1) {
                $result .= $match[0];
                $offset += strlen($match[0]);
                continue;
            }
            $result .= sprintf('\x%02X', ord($text[$offset]));
            $offset++;
        }
        return $result;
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
        if ($depth >= self::MAX_DEPTH) {
            $this->emit('[/* ' . $total . ' 件 */]');
            return;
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

    private function object(object $value, int $depth): void
    {
        $class = '\\' . $value::class;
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
        if ($depth >= self::MAX_DEPTH) {
            $this->emit($class . '::__set_state([/* 省略 */])');
            return;
        }
        try {
            ObjectState::initialize($value);
        } catch (\Throwable $error) {
            $this->emit($class . ' /* lazy object を初期化できません: ' . $error::class . ' */');
            return;
        }
        [$properties, $count] = self::properties($value);
        // 等しさの判定と同じく、日時は日時の値とプロパティ、組み込みのクラスの状態が見えるものは
        // その状態とプロパティを書く。状態が見えないものは、同じインスタンスかで比べるので、それが分かる
        // ようにする
        $note = '';
        if ($value instanceof \DateTimeInterface) {
            if ($count === 0) {
                $this->emit(self::date($value, $class));
                return;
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
        $this->path[$id] = true;
        $this->emit($class . '::__set_state(');
        $this->array($properties, $depth, $count);
        $this->emit(')' . $note);
        unset($this->path[$id]);
    }
}
