<?php

// 失敗の出方を見るためのサンプル。成功する1件のほかは、全て失敗する。
// 失敗の種別ごとに1件ずつある(前準備の失敗は SetupFailureTest.php にある)。
// 異常終了(crash)と ptest の仕組みへの干渉(harness)の後は、新しい php ワーカーで次のテストが続く。

declare(strict_types=1);

namespace Examples\Failing;

use Ptest\{CasesFrom, Test};

use function Ptest\{assert_eq, assert_true, cleanup};

function add(int $a, int $b): int
{
    return $a + $b + 1;
}

#[Test('比べた値が違う(assertion)')]
function sum_is_wrong(): void
{
    assert_eq(2, add(1, 1));
}

#[Test('例外が投げられる(exception)')]
function throws_unexpectedly(): void
{
    throw new \RuntimeException('想定していない例外');
}

#[Test('warning が出る(warning)')]
function reads_a_missing_key(): void
{
    $prices = ['apple' => 100];
    assert_eq(null, $prices['pear']);
}

#[Test('検証を1回も呼ばない(no_assertion)')]
function asserts_nothing(): void
{
    add(1, 2);
}

#[Test('片付けが失敗する(cleanup)')]
function cleanup_fails(): void
{
    cleanup(static function (): void {
        throw new \LogicException('片付けで例外');
    });
    assert_true(true);
}

function broken_cases(): iterable
{
    throw new \RuntimeException('組を作れない');
}

#[Test('組を作れない(data)')]
#[CasesFrom('broken_cases')]
function uses_broken_cases(int $value): void
{
    assert_true($value > 0);
}

#[Test('テストの途中で php が終わる(crash)')]
function exits_midway(): void
{
    echo '終わる前に書いた出力は、このテストの出力になる';
    exit(1);
}

#[Test('出力バッファを全て閉じてから出力する(harness)')]
function closes_every_output_buffer(): void
{
    while (ob_get_level() > 0) {
        ob_end_clean();
    }
    echo 'ヘッダーが送信済みになる';
    assert_true(true);
}

#[Test('成功する')]
function passes(): void
{
    echo '成功したテストの標準出力は捨てられる';
    assert_eq(3, 1 + 2);
}
