<?php

declare(strict_types=1);

// テスト一式の読み込み。対象コードのディレクトリを指定でき、計装前と計装済みを同じテストで実行できる。
//
//   suite "brick": brick/math。既定のソースは vendor/brick/math/src、テストは tests/brick/*.php
//   suite "gen":   生成コード。既定のソースは build/gen/src、テストは build/gen/tests/*.php

namespace PtestPoc;

const POC_DIR = __DIR__ . '/..';

require_once __DIR__ . '/testlib.php';
require_once __DIR__ . '/rt.php';

final class Suite
{
    /**
     * @param array<string, \Closure> $tests
     * @param list<string> $files 読み込んだ対象コードのファイル(実パス)
     */
    public function __construct(
        public readonly string $name,
        public readonly string $srcDir,
        public readonly array $tests,
        public readonly array $files,
    ) {
    }
}

function default_src(string $suite): string
{
    return match ($suite) {
        'brick' => POC_DIR . '/vendor/brick/math/src',
        'gen' => POC_DIR . '/build/gen/src',
    };
}

/** @return list<string> */
function php_files(string $dir): array
{
    $out = [];
    $it = new \RecursiveIteratorIterator(new \RecursiveDirectoryIterator($dir, \FilesystemIterator::SKIP_DOTS));
    foreach ($it as $f) {
        if ($f->getExtension() === 'php') {
            $out[] = $f->getRealPath();
        }
    }
    sort($out);
    return $out;
}

/**
 * 対象コードのオートローダを登録し、対象コードの全ファイルとテストを読み込む。
 * $preload が false なら対象コードは読み込まず、オートロードに任せる($files は対象のファイルの一覧のまま)。
 *
 * @param list<string> $exclude 読み込まないファイルの、ソースディレクトリからの相対パス
 */
function load_suite(string $suite, ?string $srcDir = null, array $exclude = [], bool $preload = true): Suite
{
    $srcDir = realpath($srcDir ?? default_src($suite)) ?: throw new \RuntimeException("ソースが無い: $srcDir");
    [$prefix, $testGlob] = match ($suite) {
        'brick' => ['Brick\\Math\\', POC_DIR . '/tests/brick/*.php'],
        'gen' => ['Gen\\', POC_DIR . '/build/gen/tests/*.php'],
    };

    spl_autoload_register(static function (string $class) use ($prefix, $srcDir): void {
        if (!str_starts_with($class, $prefix)) {
            return;
        }
        $file = $srcDir . '/' . str_replace('\\', '/', substr($class, strlen($prefix))) . '.php';
        if (is_file($file)) {
            require_once $file;
        }
    });

    $files = [];
    foreach (php_files($srcDir) as $file) {
        $rel = substr($file, strlen($srcDir) + 1);
        if (in_array($rel, $exclude, true)) {
            continue;
        }
        if ($preload) {
            require_once $file;
        }
        $files[] = $file;
    }

    $testFiles = glob($testGlob);
    sort($testFiles);
    foreach ($testFiles as $tf) {
        require_once $tf;
    }

    // 対象コードが、指定したディレクトリ以外から読み込まれていないことを確かめる。
    foreach (get_included_files() as $inc) {
        if (str_contains($inc, '/brick/math/src/') && $suite === 'brick' && !str_starts_with($inc, $srcDir . '/')) {
            throw new \RuntimeException("指定外の brick/math が読み込まれた: $inc");
        }
    }

    return new Suite($suite, $srcDir, Registry::$tests, $files);
}

/**
 * 引数を [最初の位置引数, オプション] に分ける。$valued は値を取るオプション、$flags は値を取らないもの。
 *
 * @param list<string> $argv
 * @param list<string> $valued
 * @param list<string> $flags
 * @return array{0: ?string, 1: array<string, string|true>, 2: list<string>}
 */
function parse_args(array $argv, array $valued, array $flags): array
{
    $opts = [];
    $pos = [];
    for ($i = 1; $i < count($argv); $i++) {
        $a = $argv[$i];
        if (str_starts_with($a, '--')) {
            $k = substr($a, 2);
            if (in_array($k, $valued, true)) {
                $opts[$k] = $argv[++$i] ?? throw new \InvalidArgumentException("値が無い: $a");
            } elseif (in_array($k, $flags, true)) {
                $opts[$k] = true;
            } else {
                throw new \InvalidArgumentException("未知のオプション: $a");
            }
        } else {
            $pos[] = $a;
        }
    }
    return [$pos[0] ?? null, $opts, $pos];
}

/**
 * テストを1件実行する。戻り値は [成否, 失敗の内容]。
 *
 * @return array{0: bool, 1: string}
 */
function run_test(\Closure $fn): array
{
    try {
        $fn();
        return [true, ''];
    } catch (\Throwable $e) {
        return [false, $e::class . ': ' . $e->getMessage()];
    }
}
