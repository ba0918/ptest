<?php

declare(strict_types=1);

// PHP 8.5: (void) キャスト(#[\NoDiscard] の戻り値を意図して捨てる)

namespace PtestSample;

#[\NoDiscard]
function version(): string
{
    return 'PHP ' . (8 + 0) . '.5';
}

function useVersion(): void
{
    (void) version();
}
