<?php

declare(strict_types=1);

// PoC 用の最小のテスト関数。クロージャを名前付きで登録するだけ。製品のテスト定義 API とは無関係。

namespace PtestPoc;

final class Registry
{
    /** @var array<string, \Closure> */
    public static array $tests = [];
}

final class AssertionFailed extends \Exception
{
}

function test(string $name, \Closure $fn): void
{
    if (isset(Registry::$tests[$name])) {
        throw new \LogicException("テスト名が重複している: $name");
    }
    Registry::$tests[$name] = $fn;
}

function assert_same(mixed $expected, mixed $actual, string $message = ''): void
{
    if ($expected !== $actual) {
        throw new AssertionFailed(sprintf(
            'expected %s, got %s%s',
            var_export($expected, true),
            var_export($actual, true),
            $message === '' ? '' : " ($message)",
        ));
    }
}

/** BigNumber などの値を文字列にして比べる。 */
function assert_str(string $expected, \Stringable|string|int $actual, string $message = ''): void
{
    assert_same($expected, (string) $actual, $message);
}

function assert_true(bool $actual, string $message = ''): void
{
    assert_same(true, $actual, $message);
}

function assert_false(bool $actual, string $message = ''): void
{
    assert_same(false, $actual, $message);
}

/** @param class-string<\Throwable> $class */
function assert_throws(string $class, \Closure $fn): void
{
    try {
        $fn();
    } catch (\Throwable $e) {
        if ($e instanceof AssertionFailed) {
            throw $e;
        }
        if (!$e instanceof $class) {
            throw new AssertionFailed(sprintf('expected %s, got %s: %s', $class, $e::class, $e->getMessage()));
        }
        return;
    }
    throw new AssertionFailed("expected $class, nothing was thrown");
}
