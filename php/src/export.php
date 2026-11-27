<?php

declare(strict_types=1);

// 検証の失敗に添える expected と actual の文字列。PHP のコードとして読める形にし、深さと長さを切り詰める。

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

    /** 利用者のコードが例外を投げても、例外を外に出さない。 */
    public static function value(mixed $value): string
    {
        $path = [];
        try {
            $text = self::export($value, 0, $path);
        } catch (\Throwable $error) {
            $text = get_debug_type($value) . ' /* 文字列にできません: ' . $error::class . ' */';
        }
        if (strlen($text) > self::MAX_TOTAL) {
            $omitted = strlen($text) - self::MAX_TOTAL;
            $text = substr($text, 0, self::MAX_TOTAL) . " /* 後ろの {$omitted} バイトを省略 */";
        }
        return $text;
    }

    /** @param array<int, true> $path たどっている途中のオブジェクト */
    private static function export(mixed $value, int $depth, array &$path): string
    {
        return match (true) {
            $value === null => 'null',
            is_bool($value) => $value ? 'true' : 'false',
            is_int($value) => (string) $value,
            is_float($value) => self::float($value),
            is_string($value) => self::string($value),
            is_array($value) => self::array($value, $depth, $path),
            is_object($value) => self::object($value, $depth, $path),
            default => get_debug_type($value),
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
     * @param array<int, true> $path
     */
    private static function array(array $value, int $depth, array &$path): string
    {
        if ($value === []) {
            return '[]';
        }
        if ($depth >= self::MAX_DEPTH) {
            return '[/* ' . count($value) . ' 件 */]';
        }
        $list = array_is_list($value);
        $items = [];
        foreach ($value as $key => $item) {
            if (count($items) === self::MAX_ITEMS) {
                $items[] = '/* 他 ' . (count($value) - self::MAX_ITEMS) . ' 件 */';
                break;
            }
            $text = self::export($item, $depth + 1, $path);
            $items[] = $list ? $text : self::export($key, $depth + 1, $path) . ' => ' . $text;
        }
        return '[' . implode(', ', $items) . ']';
    }

    /**
     * 日時は、利用者のクラスが上書きしたメソッドを呼ばずに、組み込みのクラスの format() で書く。
     * 書けなければ(親のコンストラクタを呼んでいないなど)、書けなかったことが分かる形にする。
     */
    private static function date(\DateTimeInterface $value, string $class): string
    {
        $builtin = $value instanceof \DateTimeImmutable ? \DateTimeImmutable::class : \DateTime::class;
        try {
            $text = (new \ReflectionMethod($builtin, 'format'))->invoke($value, 'Y-m-d H:i:s.u e');
        } catch (\Throwable $error) {
            return $class . ' /* 日時を読めません: ' . $error::class . ' */';
        }
        [$date, $time, $zone] = explode(' ', $text, 3);
        return 'new ' . $class . "('{$date} {$time}', new \\DateTimeZone('{$zone}'))";
    }

    /** @param array<int, true> $path */
    private static function object(object $value, int $depth, array &$path): string
    {
        $class = '\\' . $value::class;
        if ($value instanceof \UnitEnum) {
            return $class . '::' . $value->name;
        }
        if ($value instanceof \Closure) {
            $function = new \ReflectionFunction($value);
            $where = $function->getFileName() === false
                ? ''
                : ' /* ' . $function->getFileName() . ':' . $function->getStartLine() . ' */';
            return 'function () {' . $where . ' }';
        }
        if ($value instanceof \DateTimeInterface) {
            return self::date($value, $class);
        }
        $id = spl_object_id($value);
        if (isset($path[$id])) {
            return $class . ' /* 循環 */';
        }
        if ($depth >= self::MAX_DEPTH) {
            return $class . '::__set_state([/* 省略 */])';
        }
        $path[$id] = true;
        $properties = [];
        foreach ((array) $value as $key => $item) {
            // private と protected のキーは "\0クラス名\0名前" の形なので、名前だけにする
            $name = is_string($key) && str_starts_with($key, "\0")
                ? substr($key, strrpos($key, "\0") + 1)
                : $key;
            $properties[$name] = $item;
        }
        $text = $class . '::__set_state(' . self::array($properties, $depth, $path) . ')';
        unset($path[$id]);
        return $text;
    }
}
