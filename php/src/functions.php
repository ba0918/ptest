<?php

declare(strict_types=1);

// テストから呼ぶ関数: 検証の関数、cleanup()、context()。

namespace Ptest;

use Ptest\Internal\Difference;
use Ptest\Internal\Equality;
use Ptest\Internal\Export;
use Ptest\Internal\Runtime;

/**
 * 検証の失敗で投げる例外。対象コードの `catch (\Exception)` に捕まりにくいよう、`\Error` を継承する。
 * 捕まえられても、失敗は投げる前に記録してあるので、テストは失敗になる。
 */
final class AssertionFailed extends \Error
{
}

function assert_eq(mixed $expected, mixed $actual, string $message = ''): void
{
    Runtime::countAssertion();
    if (!Equality::equals($expected, $actual)) {
        $message = Runtime::withMessage('assert_eq: values are not equal', $message);
        if (!Runtime::$details) {
            Runtime::failAssertion($message);
        }
        // 値の違いを示すファイル(約 1,800 行)は、失敗したときにだけ読み込む。CLI では opcache が効かないので、
        // 入口で読み込むと、PHP のプロセスを起動するたびにコンパイルする手間が、失敗の無いスイートにもかかる
        require_once __DIR__ . '/difference.php';
        require_once __DIR__ . '/difference_view.php';
        $difference = Difference::of($expected, $actual);
        if ($difference !== null) {
            Runtime::failAssertion($message, difference: $difference);
        }
        Runtime::failAssertion($message, Export::value($expected), Export::value($actual));
    }
}

function assert_ne(mixed $expected, mixed $actual, string $message = ''): void
{
    Runtime::countAssertion();
    if (Equality::equals($expected, $actual)) {
        Runtime::failAssertion(
            Runtime::withMessage('assert_ne: values are equal', $message),
            Export::value($expected),
            Export::value($actual),
        );
    }
}

function assert_same(mixed $expected, mixed $actual, string $message = ''): void
{
    Runtime::countAssertion();
    if ($expected !== $actual) {
        $what = is_object($expected) && is_object($actual)
            ? 'assert_same: objects are not the same instance'
            : 'assert_same: values are not identical (===)';
        Runtime::failAssertion(Runtime::withMessage($what, $message), Export::value($expected), Export::value($actual));
    }
}

function assert_true(mixed $value, string $message = ''): void
{
    Runtime::countAssertion();
    if ($value !== true) {
        Runtime::failAssertion(Runtime::withMessage('assert_true: expected true, got ' . Export::value($value), $message));
    }
}

function assert_false(mixed $value, string $message = ''): void
{
    Runtime::countAssertion();
    if ($value !== false) {
        Runtime::failAssertion(Runtime::withMessage('assert_false: expected false, got ' . Export::value($value), $message));
    }
}

function assert_null(mixed $value, string $message = ''): void
{
    Runtime::countAssertion();
    if ($value !== null) {
        Runtime::failAssertion(Runtime::withMessage('assert_null: expected null, got ' . Export::value($value), $message));
    }
}

/**
 * `$callable` を呼び、`$class` かその子クラスの例外が投げられたら、その例外を返す。
 *
 * @template T of \Throwable
 * @param class-string<T> $class
 * @return T
 */
function assert_throws(string $class, callable $callable, string $message = ''): \Throwable
{
    Runtime::countAssertion();
    try {
        $callable();
    } catch (AssertionFailed $error) {
        // 中で失敗した検証は、そのまま検証の失敗にし、期待した例外には数えない
        throw $error;
    } catch (\Throwable $error) {
        if ($error instanceof $class) {
            return $error;
        }
        Runtime::failAssertion(Runtime::withMessage(
            "assert_throws: expected {$class}, got " . Internal\Trace::describe($error),
            $message,
        ));
    }
    Runtime::failAssertion(Runtime::withMessage("assert_throws: expected {$class}, but nothing was thrown", $message));
}

function assert_no_exception(): void
{
    Runtime::countAssertion();
}

function fail(string $message): never
{
    Runtime::countAssertion();
    Runtime::failAssertion($message);
}

/** テストの後に実行する処理を登録する。登録の逆順に実行する。 */
function cleanup(callable $fn): void
{
    Runtime::inTest('Ptest\cleanup()')->cleanups[] = $fn;
}

/**
 * テスト1件の間だけ有効な、`$class` のインスタンスを返す。最初に呼ばれたときに引数なしで作る。
 *
 * @template T of object
 * @param class-string<T> $class
 * @return T
 */
function context(string $class): object
{
    $test = Runtime::inTest('Ptest\context()');
    // class_alias() の別名は、元のクラスの名前にまとめる。無いクラスは、下の new でエラーにする
    $name = class_exists($class) ? (new \ReflectionClass($class))->getName() : ltrim($class, '\\');
    $key = strtolower($name);
    return $test->contexts[$key] ??= new $class();
}
