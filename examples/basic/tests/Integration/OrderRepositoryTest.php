<?php

declare(strict_types=1);

namespace Tests\Integration\Orders;

use App\OrderRepository;
use Ptest\{BeforeEach, Test};
use Tests\Support\Database;

use function Ptest\{assert_eq, assert_no_exception, assert_null, cleanup};

#[BeforeEach]
function in_transaction(): void
{
    $pdo = Database::connection();
    $pdo->beginTransaction();
    cleanup(static fn () => $pdo->rollBack());
}

function repository(): OrderRepository
{
    return new OrderRepository(Database::connection());
}

#[Test('保存した注文を ID で読み出せる')]
function saved_order_can_be_found(): void
{
    $id = repository()->save('apple', 300);

    assert_eq(['id' => $id, 'item' => 'apple', 'amount' => 300], repository()->find($id));
}

#[Test('前のテストで保存した注文は巻き戻されて残らない')]
function orders_of_other_tests_are_rolled_back(): void
{
    assert_eq(0, repository()->count());
}

#[Test]
function missing_order_is_null(): void
{
    assert_null(repository()->find(999));
}

#[Test]
function saving_an_order_does_not_throw(): void
{
    repository()->save('pear', 150);
    assert_no_exception();
}
