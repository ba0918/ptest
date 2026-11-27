<?php

declare(strict_types=1);

namespace Tests\Unit\Counter;

use App\Counter;
use Ptest\{Isolated, Test};

use function Ptest\assert_eq;

// 同じワーカーのテストは静的プロパティの値を引き継ぐ。#[Isolated] のテストは新しいプロセスで実行する。

#[Test]
function first_increment_in_the_worker_returns_one(): void
{
    assert_eq(1, Counter::increment());
}

#[Test('新しいプロセスでは、前のテストが増やした数が見えない')]
#[Isolated]
function isolated_test_starts_from_a_fresh_counter(): void
{
    assert_eq(1, Counter::increment());
}
