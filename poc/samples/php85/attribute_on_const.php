<?php

declare(strict_types=1);

// PHP 8.5: 定数への属性

namespace PtestSample;

#[\Deprecated(message: 'use NEW_LIMIT')]
const OLD_LIMIT = 10;

const NEW_LIMIT = 20;

function limit(bool $old): int
{
    return $old ? NEW_LIMIT - 10 : NEW_LIMIT;
}
