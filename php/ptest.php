<?php

declare(strict_types=1);

// ptest の PHP 側のライブラリの入口。php ワーカーが最初に読み込む。

require_once __DIR__ . '/src/attributes.php';
require_once __DIR__ . '/src/runtime.php';
require_once __DIR__ . '/src/equality.php';
require_once __DIR__ . '/src/export.php';
require_once __DIR__ . '/src/functions.php';
require_once __DIR__ . '/src/draw.php';
require_once __DIR__ . '/src/choices.php';
require_once __DIR__ . '/src/shrink.php';
require_once __DIR__ . '/src/processes.php';
require_once __DIR__ . '/src/browser.php';

Ptest\Internal\Runtime::$libraryDir = rtrim((string) realpath(__DIR__), '/') . '/';
