<?php

declare(strict_types=1);

use Ptest\Internal\Choices;
use Ptest\Internal\Difference;
use Ptest\Internal\DifferenceView;
use Ptest\Internal\Runtime;
use Ptest\Internal\TestFunction;

require 'php/ptest.php';
require 'php/src/difference.php';
require 'php/src/difference_view.php';
require 'php/src/test_function.php';

$size = (int) $argv[2];
$values = range(0, $size - 1);
$other = $values;
$other[$size - 1] = -1;
if ($argv[1] === 'php-cases') {
    $cases = array_fill(0, $size, [1]);
    $labels = array_map('strval', $values);
    $matches = method_exists(TestFunction::class, 'labelsMatch');
    $method = new ReflectionMethod(TestFunction::class, $matches ? 'labelsMatch' : 'labels');
}
$task = match ($argv[1]) {
    'php-assert' => static function () use ($values): void {
        foreach ($values as $value) {
            Ptest\assert_eq($value, $value);
        }
    },
    'php-diff' => static function () use ($values, $other): void {
        $difference = Difference::of($values, $other);
        DifferenceView::entries($difference);
        DifferenceView::lines($difference);
    },
    'php-cases' => static function () use ($method, $matches, $cases, $labels): void {
        $ok = $matches ? $method->invoke(null, $cases, $labels) : $method->invoke(null, $cases) === $labels;
        if (!$ok) {
            throw new LogicException('Case labels did not match');
        }
    },
    'php-pbt' => static function () use ($values): void {
        foreach ($values as $i) {
            Choices::random('0000000000000001', 'bench', $i)->draw()->int(0, 100);
        }
    },
};
Runtime::begin();
$task();
memory_reset_peak_usage();
$base = memory_get_usage();
$start = hrtime(true);
for ($i = 0; $i < 20; $i++) {
    $task();
}
$elapsed = hrtime(true) - $start;
$peak = memory_get_peak_usage() - $base;
Runtime::end();
echo json_encode(['task_ms' => $elapsed / 20e6, 'extra_bytes' => $peak], JSON_THROW_ON_ERROR);
