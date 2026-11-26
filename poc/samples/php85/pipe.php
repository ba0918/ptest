<?php

declare(strict_types=1);

// PHP 8.5: パイプ演算子 |>

namespace PtestSample;

function slug(string $title): string
{
    $n = strlen($title) + 1;
    return $title
        |> trim(...)
        |> (fn ($s) => str_replace(' ', '-', $s))
        |> (fn ($s) => $n > 1 ? strtolower($s) : $s);
}
