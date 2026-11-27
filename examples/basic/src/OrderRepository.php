<?php

declare(strict_types=1);

namespace App;

/** 注文を orders テーブルに保存する。 */
final class OrderRepository
{
    public function __construct(private readonly \PDO $pdo)
    {
    }

    public function save(string $item, int $amount): int
    {
        $statement = $this->pdo->prepare('INSERT INTO orders (item, amount) VALUES (:item, :amount)');
        $statement->execute(['item' => $item, 'amount' => $amount]);
        return (int) $this->pdo->lastInsertId();
    }

    /** @return array{id: int, item: string, amount: int}|null */
    public function find(int $id): ?array
    {
        $statement = $this->pdo->prepare('SELECT id, item, amount FROM orders WHERE id = :id');
        $statement->execute(['id' => $id]);
        $row = $statement->fetch(\PDO::FETCH_ASSOC);
        if ($row === false) {
            return null;
        }
        return ['id' => (int) $row['id'], 'item' => (string) $row['item'], 'amount' => (int) $row['amount']];
    }

    public function count(): int
    {
        return (int) $this->pdo->query('SELECT COUNT(*) FROM orders')->fetchColumn();
    }
}
