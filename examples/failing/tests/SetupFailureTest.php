<?php

// 前準備が失敗するサンプル。#[BeforeEach] は同じファイルの全てのテストに掛かるので、別のファイルに置く。

declare(strict_types=1);

namespace Examples\Failing\Setup;

use Ptest\{BeforeEach, Test};

use function Ptest\assert_true;

#[BeforeEach]
function connect(): void
{
    throw new \RuntimeException('接続先が見つからない');
}

#[Test('前準備が失敗する(setup)')]
function needs_a_connection(): void
{
    assert_true(true);
}
