<?php

declare(strict_types=1);

// 計装済みコードが参照する実行時の状態。計装なしのコードからは使われない。
//   PtestRt::$c  通過記録。キーは計装が割り当てた通過記録の ID(ファイルと行の組)。
//   PtestRt::$m  有効な mutant の ID。0 なら全て無効。

final class PtestRt
{
    /** @var array<int, true> */
    public static array $c = [];

    public static int $m = 0;

    /** 通過記録を取り出してクリアする。 */
    public static function take(): array
    {
        $c = self::$c;
        self::$c = [];
        return $c;
    }
}
