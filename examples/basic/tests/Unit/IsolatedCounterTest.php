<?php

declare(strict_types=1);

namespace Tests\Unit\IsolatedCounter;

use App\Counter;
use Ptest\{Isolated, Test};

use function Ptest\assert_eq;

// #[Isolated] のテストは新しいプロセスで実行するので、同じワーカーの前のテストが増やした数は見えない。

#[Test('新しいプロセスでは、前のテストが増やした数が見えない')]
#[Isolated]
function isolated_test_starts_from_a_fresh_counter(): void
{
    assert_eq(1, Counter::increment());
}
