<?php

declare(strict_types=1);

namespace Tests\Unit\Counter;

use App\Counter;
use Ptest\Test;

use function Ptest\assert_eq;

// 同じワーカーのテストは静的プロパティの値を引き継ぐ。新しいプロセスで実行する #[Isolated] のテストは
// IsolatedCounterTest.php にある。

#[Test]
function first_increment_in_the_worker_returns_one(): void
{
    assert_eq(1, Counter::increment());
}
