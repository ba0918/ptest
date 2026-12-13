<?php

declare(strict_types=1);

// テストを書くときに使う属性。本体はソースを解析して属性を読むので、ここでの定義は、
// php がテストファイルを読み込むときと、ワーカーが属性の値を読むときに使われる。

namespace Ptest;

/** テストとして扱う関数。`$name` は表示名。 */
#[\Attribute(\Attribute::TARGET_FUNCTION)]
final class Test
{
    public function __construct(public readonly ?string $name = null)
    {
    }
}

/** 同じファイルのテストの前に、テスト1件ごとに実行する関数。 */
#[\Attribute(\Attribute::TARGET_FUNCTION)]
final class BeforeEach
{
}

/** テストに渡す組の配列。 */
#[\Attribute(\Attribute::TARGET_FUNCTION)]
final class Cases
{
    /** @param array<array-key, array<int, mixed>> $cases */
    public function __construct(public readonly array $cases)
    {
    }
}

/** テストに渡す組を返す関数の名前。 */
#[\Attribute(\Attribute::TARGET_FUNCTION)]
final class CasesFrom
{
    public function __construct(public readonly string $function)
    {
    }
}

/** テスト本体から投げられることを期待する例外のクラス。 */
#[\Attribute(\Attribute::TARGET_FUNCTION)]
final class Throws
{
    /** @param class-string<\Throwable> $class */
    public function __construct(public readonly string $class)
    {
    }
}

/** 実行しないテスト。理由は必須。 */
#[\Attribute(\Attribute::TARGET_FUNCTION)]
final class Skip
{
    public function __construct(public readonly string $reason)
    {
    }
}

/** 新しいプロセスで実行するテスト。 */
#[\Attribute(\Attribute::TARGET_FUNCTION)]
final class Isolated
{
}

/** PBT のテスト1件で試す試行の数。 */
#[\Attribute(\Attribute::TARGET_FUNCTION)]
final class Runs
{
    public function __construct(public readonly int $count)
    {
    }
}
