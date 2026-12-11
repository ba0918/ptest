<?php

declare(strict_types=1);

// ptest の PHP 側のライブラリの入口。php ワーカーが最初に読み込む。

require_once __DIR__ . '/src/attributes.php';
require_once __DIR__ . '/src/runtime.php';
require_once __DIR__ . '/src/equality.php';
require_once __DIR__ . '/src/export.php';
require_once __DIR__ . '/src/difference.php';
require_once __DIR__ . '/src/difference_view.php';
require_once __DIR__ . '/src/functions.php';

Ptest\Internal\Runtime::$libraryDir = rtrim((string) realpath(__DIR__), '/') . '/';
