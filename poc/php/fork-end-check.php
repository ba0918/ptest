<?php

declare(strict_types=1);

// 子の終わり方(exit、自分への SIGKILL、pcntl_exec)ごとに、子で登録した shutdown 関数と
// オブジェクトのデストラクタが実行されるかを調べる。DB は使わない。実行されたらファイルを書く。
//
//   php-run db-posix -- php/fork-end-check.php

$dir = __DIR__ . '/../build/fork-end-check';
@mkdir($dir, 0777, true);
final class Marker { public function __construct(private string $f) {} public function __destruct() { file_put_contents($this->f . '.destruct', '1'); } }
foreach (['exit', 'sigkill', 'exec'] as $end) {
    foreach (['.shutdown', '.destruct'] as $s) { if (is_file("$dir/$end$s")) unlink("$dir/$end$s"); }
    $pid = pcntl_fork();
    if ($pid === 0) {
        $m = new Marker("$dir/$end");
        register_shutdown_function(fn () => file_put_contents("$dir/$end.shutdown", '1'));
        if ($end === 'exit') exit(0);
        if ($end === 'sigkill') posix_kill(posix_getpid(), SIGKILL);
        pcntl_exec('/bin/true');
        posix_kill(posix_getpid(), SIGKILL);
    }
    pcntl_waitpid($pid, $st);
    clearstatcache();
    printf("%-8s exit=%s sig=%s shutdown=%s destruct=%s\n", $end, pcntl_wifexited($st) ? pcntl_wexitstatus($st) : '-', pcntl_wifsignaled($st) ? pcntl_wtermsig($st) : '-', var_export(is_file("$dir/$end.shutdown"), true), var_export(is_file("$dir/$end.destruct"), true));
}
