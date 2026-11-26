<?php

// php-cmd の xdebug 条件で auto_prepend_file として読み込む。
// Xdebug のカバレッジのフィルタは、設定した後にコンパイルされたファイルにだけ効くので、
// 他のファイルより先に、計装の対象と同じディレクトリに絞る。
$dir = get_cfg_var('ptest.cover_dir');
if (is_string($dir) && $dir !== '') {
    xdebug_set_filter(XDEBUG_FILTER_CODE_COVERAGE, XDEBUG_PATH_INCLUDE, [rtrim($dir, '/') . '/']);
}
