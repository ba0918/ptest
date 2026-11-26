<?php

// 準備ファイル。php ワーカーが起動時に1回読み込む。
// composer に頼らず、src/ と tests/ のクラスを読み込むオートローダーを登録する。

declare(strict_types=1);

spl_autoload_register(static function (string $class): void {
    $prefixes = [
        'App\\' => __DIR__ . '/../src/',
        'Tests\\' => __DIR__ . '/',
    ];
    foreach ($prefixes as $prefix => $directory) {
        if (!str_starts_with($class, $prefix)) {
            continue;
        }
        $file = $directory . str_replace('\\', '/', substr($class, strlen($prefix))) . '.php';
        if (is_file($file)) {
            require $file;
        }
        return;
    }
});
