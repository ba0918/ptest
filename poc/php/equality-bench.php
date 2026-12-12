<?php
// php -n poc/php/equality-bench.php [git-ref ...]。最後に作業中のコードも測る。
declare(strict_types=1);

$versions = [];
foreach (array_slice($argv, 1) as $ref) {
    $versions[$ref] = shell_exec('git show --end-of-options ' . escapeshellarg($ref . ':php/src/equality.php'));
}
$versions['working'] = file_get_contents(__DIR__ . '/../../php/src/equality.php');
$classes = [];
foreach ($versions as $ref => $source) {
    if (!is_string($source) || !str_starts_with($source, '<?php')) {
        throw new RuntimeException("Cannot read equality.php: $ref");
    }
    $namespace = 'Bench' . count($classes);
    eval(str_replace('namespace Ptest\\Internal;', "namespace $namespace;", substr($source, 5)));
    $classes[$ref] = "$namespace\\Equality";
}
$deep = 1;
for ($i = 0; $i < 100; ++$i) {
    $deep = [$deep];
}
$cases = [
    'int' => [1, 200000],
    'list' => [range(1, 100), 8000],
    'rows' => [array_fill(0, 100, ['id' => 1, 'name' => 'x', 'enabled' => true]), 2000],
    'empty rows' => [array_fill(0, 100, []), 4000],
    'depth 100' => [$deep, 3000],
    'different order' => [['a' => 1, 'b' => 2], 50000, ['b' => 2, 'a' => 1]],
    'different value' => [range(1, 100), 8000, [...range(1, 99), 0], false],
];
function cpu(): int
{
    $usage = getrusage();
    return $usage['ru_utime.tv_sec'] * 1000000 + $usage['ru_utime.tv_usec'];
}
foreach ($cases as $name => $case) {
    [$value, $count] = $case;
    $other = $case[2] ?? $value;
    $equal = $case[3] ?? true;
    $times = [];
    for ($round = 0; $round < 9; ++$round) {
        foreach ($classes as $ref => $class) {
            $start = cpu();
            for ($i = 0; $i < $count; ++$i) {
                if ($class::equals($value, $other) !== $equal) {
                    throw new RuntimeException($name);
                }
            }
            $times[$ref][] = (cpu() - $start) * 1000 / $count;
        }
        $first = array_key_first($classes);
        $class = $classes[$first];
        unset($classes[$first]);
        $classes[$first] = $class;
    }
    echo $name;
    foreach (array_keys($versions) as $ref) {
        sort($times[$ref]);
        printf("  %s %.1f ns", $ref, $times[$ref][4]);
    }
    echo "\n";
}
