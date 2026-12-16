<?php

declare(strict_types=1);

// php -n php/bench/pbt_search.php
// 100 個の固定 seed で各 100 試行。条件を満たす入力を最初に見つけるまでの試行数と、
// 既知の最小反例に縮む割合を測る。時間制限やワーカーの起動コストは含めない。

use Ptest\Draw;
use Ptest\Internal\Choices;
use Ptest\Internal\Shrinker;

require __DIR__ . '/../src/choices.php';
require __DIR__ . '/../src/draw.php';
require __DIR__ . '/../src/export.php';
require __DIR__ . '/../src/shrink.php';

function measure(string $name, Closure $generate, Closure $fails, int|string $minimum): void
{
    $found = $minimal = $trials = $attempts = 0;
    for ($seed = 0; $seed < 100; $seed++) {
        for ($i = 0; $i < 100; $i++) {
            $input = Choices::random(sprintf('%016x', $seed), $name, $i);
            $value = $generate($input->draw());
            if (!$fails($value)) {
                continue;
            }
            $found++;
            $trials += $i + 1;
            if ($generate(Choices::replay($input->used)->draw()) !== $value) {
                throw new RuntimeException("Cannot reproduce: {$name} seed={$seed} index={$i}");
            }
            $try = static function (array $prefix, array $best) use ($generate, $fails, &$value, &$attempts): ?array {
                $attempts++;
                $candidate = Choices::replay($prefix);
                $next = $generate($candidate->draw());
                if (!$fails($next) || Shrinker::compare($candidate->used, $best) >= 0) {
                    return null;
                }
                $value = $next;
                return $candidate->used;
            };
            (new Shrinker($input->used, $try, static fn (): bool => true))->run();
            if ($value === $minimum) {
                $minimal++;
            }
            break;
        }
    }
    echo json_encode([
        'case' => $name,
        'detected' => $found,
        'mean_trials_if_detected' => $found ? round($trials / $found, 2) : null,
        'minimal' => $minimal,
        'mean_candidates_if_detected' => $found ? round($attempts / $found, 2) : null,
    ], JSON_THROW_ON_ERROR), "\n";
}

$integer = static fn (Draw $d): int => $d->int();
$text = static fn (Draw $d): string => $d->string();
measure('unit', $integer, static fn (int $x): bool => $x === 1, 1);
measure('signed-byte', $integer, static fn (int $x): bool => $x === -128, -128);
measure('large', $integer, static fn (int $x): bool => $x >= 1 << 60, 1 << 60);
measure('threshold', static fn (Draw $d): int => $d->int(0, 10000), static fn (int $x): bool => $x >= 500, 500);
measure('separated', $integer, static fn (int $x): bool => $x === 1 || $x >= 1000, 1);
measure('nul', $text, static fn (string $x): bool => str_contains($x, "\0"), "\0");
measure('combining', $text, static fn (string $x): bool => str_contains($x, "e\u{301}"), "e\u{301}");
measure('digits', static fn (Draw $d): string => $d->ascii(), static fn (string $x): bool => preg_match('/^[0-9]{3,}$/D', $x) === 1, '000');
