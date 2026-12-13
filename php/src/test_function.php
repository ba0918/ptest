<?php

declare(strict_types=1);

namespace Ptest\Internal;

/** 本体が指示したテスト関数1つ。組があれば、組ごとに実行する。 */
final class TestFunction
{
    /**
     * 組が失敗したら、同じテスト関数の残りの組を始めずに終わるか(`--fail-fast`)。本体に組ごとに確かめると、
     * 組1件ごとに往復が増えるので、ワーカーが自分で止まる。
     */
    public static bool $failFast = false;

    /**
     * 結果に、そのテスト(前準備、本体、片付け)が実行した mutant の演算子の番号を入れるか(`ptest mutate` の
     * 通過記録を取る実行の親)。区間は通過記録と同じにする。
     */
    public static bool $operators = false;

    /**
     * 結果に、そのテスト(前準備、本体、片付け)の間に、有効な mutant の演算子が実行された回数を入れるか
     * (`ptest mutate` の子)。区間は通過記録と同じにする。
     */
    public static bool $executed = false;

    /** 送った結果が全て成功なら true、失敗があれば false、まだ送っていなければ null。 */
    private ?bool $passed = null;

    private string $function;
    /** @var list<string> */
    private array $beforeEach;
    private ?string $throws;
    /** @var array<string, mixed> */
    private array $cases;
    /** @var list<string> 組の `[キー]` の中身。分かっていれば。 */
    private array $labels = [];

    /** @var array<string, mixed>|null PBT のテストの指示(seed、試行の数)。PBT のテストでなければ null。 */
    private ?array $property;

    /** @param array<string, mixed> $message */
    public function __construct(array $message)
    {
        $this->function = (string) $message['function'];
        $this->beforeEach = array_values(array_map('strval', $message['before_each']));
        $this->throws = $message['throws'] === null ? null : (string) $message['throws'];
        $this->cases = $message['cases'];
        $this->property = $message['property'] ?? null;
    }

    /**
     * テスト関数を実行し、結果を送る。テストの境界で ptest の仕組みを元どおりにできず、作り直しを
     * 求める結果を送ったら、残りの組を実行せずに false を返す。
     */
    public function run(Channel $channel): bool
    {
        if (!function_exists($this->function)) {
            $channel->send(['type' => 'mismatch', 'message' => "テスト関数 {$this->function} が宣言されていません"]);
            return true;
        }
        switch ($this->cases['kind']) {
            case 'none':
                if ($this->property !== null) {
                    return $this->runProperty($channel);
                }
                $arguments = [];
                return $this->runCase($channel, null, $arguments);
            case 'listed':
                return $this->runListed($channel);
            case 'from':
                return $this->runFrom($channel);
            case 'again':
                return $this->runAgain($channel);
            case 'pick':
                return $this->runPick($channel);
        }
        return true;
    }

    /**
     * 組 `$case` を実行して結果を送る。このワーカーで続けられれば true を返す。
     *
     * @param list<mixed> $arguments
     */
    private function runCase(Channel $channel, ?int $case, array &$arguments): bool
    {
        $outcome = $this->execute($arguments, $case);
        $this->sendResult($channel, $case, $outcome);
        return !$outcome['restart'];
    }

    /**
     * PBT のテストを、試行の数だけ、試行ごとに前準備、本体、片付け、テストの境界を行って実行し、結果を1つ
     * 送る。試行を始める前に、何件目の試行かを本体に知らせる。失敗した試行があれば、残りの試行は行わない。
     * 通過記録と演算子の記録は、全ての試行を合わせてテスト1件分にする。
     */
    private function runProperty(Channel $channel): bool
    {
        $seed = (string) $this->property['seed'];
        $runs = (int) $this->property['runs'];
        // ptest mutate の子と起動し直した親は、通過記録を取る実行と同じ並びをちょうど同じ数だけ実行する
        // (捨てた試行も成功として扱い、10 倍の決まりと、値を取らなければ終える決まりを使わない)
        $fixed = isset($this->property['executions']) ? (int) $this->property['executions'] : null;
        $start = hrtime(true);
        // 前のテストの出力の数は、本体がそのテストの結果で読み終えている
        Output::takeFinished();
        $this->beginCounting();
        $passed = 0;
        $discarded = 0;
        $executions = 0;
        do {
            if ($executions > 0) {
                // 前の試行は成功したか捨てたので、その出力は結果に使わない
                Output::drop();
            }
            $channel->send(['type' => 'trial', 'run' => $passed + 1, 'outputs' => Output::takeFinished()]);
            $choices = Choices::random($seed, $this->function, $executions);
            $executions++;
            $arguments = [$choices->draw()];
            $outcome = $this->execute($arguments, null, false, $choices);
            $choices->close();
            if ($outcome['restart']) {
                // 残りの試行を続けるワーカーが無いので、成功とは言えない
                if ($outcome['failures'] === []) {
                    $outcome['failures'][] = [
                        'kind' => 'harness',
                        'message' => 'テストの境界で ptest の仕組みを元どおりにできず、php ワーカーを作り直すことになったので、残りの試行を続けられませんでした: ' . $outcome['handler'],
                    ];
                }
                $outcome['property'] = self::property($passed + 1, 0, []);
                break;
            }
            if ($outcome['failures'] !== []) {
                $outcome = $this->shrink($channel, $choices, $outcome, $passed + 1, $start);
                break;
            }
            if ($fixed !== null) {
                if ($executions >= $fixed) {
                    break;
                }
                if (!$choices->discarded) {
                    $passed++;
                }
                continue;
            }
            if ($choices->discarded) {
                $discarded++;
                // 最初の試行で値を取らずに捨てたら、何度行っても同じく捨てられる
                $nothing = $executions === 1 && $choices->draws === 0;
                if ($nothing || $discarded >= $runs * 10) {
                    $outcome['failures'][] = [
                        'kind' => 'data',
                        'message' => $nothing
                            ? '値を1つも取らずに assume() で試行を捨てました。条件に合う入力を作れません'
                            : "assume() で捨てた試行が、試行の数({$runs})の 10 倍に達しました。条件に合う入力が少なすぎます",
                    ];
                    break;
                }
                continue;
            }
            $passed++;
            // 最初の試行で値を取らなかったテストは、何度行っても同じ入力になる
            if ($executions === 1 && $choices->draws === 0) {
                break;
            }
        } while ($fixed !== null || $passed < $runs);
        $outcome['duration_ns'] = hrtime(true) - $start;
        $outcome['seed'] = $seed;
        $outcome['executions'] = $executions;
        $this->endCounting($outcome);
        $outcome['outputs'] = Output::takeFinished();
        $this->sendResult($channel, null, $outcome);
        return !$outcome['restart'];
    }

    /**
     * `$run` 件目の試行で失敗した入力 `$choices` を、元と同じ失敗のまま縮小し、最小反例での実行の結果を返す。
     * 縮小を始める前と、より小さい反例を採るたびに、その反例を本体に送る(候補の途中でワーカーが止まっても、
     * 本体がそれまでで一番小さい反例を報告できるように)。テスト関数の実行を始めた `$start` から上限時間の
     * 90% が過ぎたら、新しい候補を始めない。
     *
     * @param array<string, mixed> $outcome 失敗した試行の結果
     * @return array<string, mixed>
     */
    private function shrink(Channel $channel, Choices $choices, array $outcome, int $run, int $start): array
    {
        $outcome['property'] = self::property($run, 0, $choices->entries);
        if (!$this->property['shrink']) {
            return $outcome;
        }
        $this->sendCounterexample($channel, $outcome);
        $signature = self::signature($outcome['failures'][0]);
        $limit = $start + (int) $this->property['timeout_ms'] * 900_000;
        $best = $outcome;
        $bestUsed = $choices->used;
        $shrinks = 0;
        $restart = null;
        $try = function (array $prefix) use (&$best, &$bestUsed, &$shrinks, &$restart, $signature, $run, $channel): ?array {
            $candidate = Choices::replay($prefix);
            $arguments = [$candidate->draw()];
            $result = $this->execute($arguments, null, false, $candidate);
            $candidate->close();
            if ($result['restart']) {
                $restart = $result;
                return null;
            }
            if ($candidate->discarded || $result['failures'] === []
                || self::signature($result['failures'][0]) !== $signature
                || Shrinker::compare($candidate->used, $bestUsed) >= 0) {
                Output::drop();
                return null;
            }
            Output::dropEarlier();
            $shrinks++;
            $result['property'] = self::property($run, $shrinks, $candidate->entries);
            $best = $result;
            $bestUsed = $candidate->used;
            $this->sendCounterexample($channel, $best);
            return $candidate->used;
        };
        $more = static function () use (&$restart, $limit): bool {
            return $restart === null && hrtime(true) < $limit;
        };
        (new Shrinker($choices->used, $try, $more))->run();
        if ($restart !== null) {
            // 候補のテストの境界が作り直しを求めたら、それまでで一番小さい反例で元の失敗を報告する
            $best['restart'] = true;
            $best['handler'] = $restart['handler'];
        }
        return $best;
    }

    /**
     * 縮小で同じ失敗とみなすための、試行の最初の失敗の特徴。種別と場所(検証、例外、warning と notice)と、
     * 例外で失敗したときは、投げられた例外のクラス。
     *
     * @param array<string, mixed> $failure
     */
    private static function signature(array $failure): string
    {
        return $failure['kind'] . "\0" . ($failure['file'] ?? '') . "\0" . ($failure['line'] ?? '')
            . "\0" . ($failure['class'] ?? '');
    }

    /**
     * 縮小で見つけた、今までで一番小さい反例 `$outcome` を本体に送る。その反例の実行の出力は、本体が
     * この返事の直前に終わった区切りの対から読む。
     *
     * @param array<string, mixed> $outcome
     */
    private function sendCounterexample(Channel $channel, array $outcome): void
    {
        $channel->send([
            'type' => 'counterexample',
            'case' => null,
            'failures' => $outcome['failures'],
            'duration_ns' => $outcome['duration_ns'],
            'restart' => false,
            'seed' => (string) $this->property['seed'],
            'property' => $outcome['property'],
            'outputs' => Output::takeFinished(),
        ]);
    }

    /**
     * 失敗した試行 `$runs` 件目と、最小反例で取った値 `$values`。
     *
     * @param list<array<string, mixed>> $values
     * @return array<string, mixed>
     */
    private static function property(int $runs, int $shrinks, array $values): array
    {
        return ['runs' => $runs, 'shrinks' => $shrinks, 'counterexample' => $values];
    }

    /** 結果を1つ以上返し、どれも成功だったか(テストの外の失敗で、結果を返さずに終わったものを除く)。 */
    public function passed(): bool
    {
        return $this->passed === true;
    }

    /** `--fail-fast` で、失敗した組の後の組を始めないところか。 */
    private function stopsAfterFailure(): bool
    {
        return self::$failFast && $this->passed === false;
    }

    private function runListed(Channel $channel): bool
    {
        /** @var list<string> $labels */
        $labels = array_values($this->cases['labels']);
        $this->labels = $labels;
        $selected = array_values($this->cases['selected']);
        Output::received();
        Cycles::outsideBegin();
        try {
            $attributes = (new \ReflectionFunction($this->function))->getAttributes(\Ptest\Cases::class);
            $cases = $attributes[0]->newInstance()->cases;
            Cycles::outsideEnd();
        } catch (\Throwable $error) {
            // 組の値を作れなかった。対象の組を1件ずつ、データの準備の失敗にする
            Cycles::forget($error);
            $failure = Runtime::exceptionFailure('data', $error);
            $failure['message'] = '#[Cases] の組の値を作れません: ' . $failure['message'] . Cycles::outsideEnd();
            foreach ($selected as $index) {
                $this->sendUnrun($channel, $index, $failure, 0);
            }
            return true;
        }
        $rows = array_values($cases);
        $matches = self::labels($cases) === $labels;
        unset($cases);
        if (!$matches) {
            $channel->send([
                'type' => 'mismatch',
                'message' => "{$this->function} の #[Cases] の組のキーが、本体がソースから読んだものと違います",
            ]);
            return true;
        }
        foreach ($selected as $index) {
            $arguments = self::take($rows, $index);
            if (!$this->runCase($channel, $index, $arguments)) {
                return false;
            }
            if ($this->stopsAfterFailure()) {
                break;
            }
        }
        // 選ばれなかった組
        self::discardUnused(static function () use (&$rows): void {
            $rows = [];
        });
        return true;
    }

    private function runFrom(Channel $channel): bool
    {
        $start = hrtime(true);
        Output::received();
        $cases = $this->provide((string) $this->cases['function']);
        if (!$this->settled($channel)) {
            return true;
        }
        if (isset($cases['failure'])) {
            $this->sendUnrun($channel, null, $cases['failure'], hrtime(true) - $start);
            return true;
        }
        $channel->send(['type' => 'cases', 'labels' => $cases['labels']]);
        $this->labels = $cases['labels'];
        $rows = $cases['rows'];
        unset($cases);
        return $this->runRows($channel, $rows);
    }

    /**
     * 組の途中でワーカーが作り直された `#[CasesFrom]` のテストの続き。関数を呼び直し、組のキーの並びが
     * 前と同じなら、組の一覧を返して、残りの組だけを実行する。違うか、呼び直しが失敗したら、残りの組を
     * データの準備の失敗にする。
     */
    private function runAgain(Channel $channel): bool
    {
        /** @var list<string> $labels */
        $labels = array_values(array_map('strval', $this->cases['labels']));
        /** @var list<int> $remaining */
        $remaining = array_values(array_map('intval', $this->cases['remaining']));
        Output::received();
        $cases = $this->provide((string) $this->cases['function']);
        if (!$this->settled($channel)) {
            return true;
        }
        if (isset($cases['failure'])) {
            $failure = $cases['failure'];
            $failure['message'] = 'ワーカーを作り直した後の #[CasesFrom] の関数の呼び直しが失敗しました: ' . $failure['message'];
        } elseif ($cases['labels'] !== $labels) {
            $failure = [
                'kind' => 'data',
                'message' => 'ワーカーを作り直した後に呼び直した #[CasesFrom] の関数が、前と違うキーの並びの組を返しました',
            ] + $cases['place'];
        } else {
            $failure = null;
        }
        if ($failure !== null) {
            self::discardUnused(static function () use (&$cases): void {
                $cases = null;
            });
            foreach ($remaining as $index) {
                $this->sendUnrun($channel, $index, $failure, 0);
            }
            return true;
        }
        $channel->send(['type' => 'cases', 'labels' => $labels]);
        $this->labels = $labels;
        $rows = $cases['rows'];
        unset($cases);
        // 前のワーカーで結果を返した組の値は、テストの引数にならない
        foreach (array_diff(array_keys($rows), $remaining) as $index) {
            self::discardUnused(static function () use (&$rows, $index): void {
                unset($rows[$index]);
            });
        }
        return $this->runRows($channel, $rows);
    }

    /**
     * `ptest mutate` の、組1つを実行する子: `#[CasesFrom]` の関数をもう1回呼び、組 `case` だけを実行する。
     * 組のキーの並びが、通過記録を取る実行の親で組の一覧を得たときと違うか、呼び出しが失敗したら、その組を
     * データの準備の失敗にする。
     */
    private function runPick(Channel $channel): bool
    {
        /** @var list<string> $labels */
        $labels = $this->cases['labels'];
        $case = (int) $this->cases['case'];
        $this->labels = $labels;
        Output::received();
        $cases = $this->provide((string) $this->cases['function']);
        if (!$this->settled($channel)) {
            return true;
        }
        if (isset($cases['failure'])) {
            $this->sendUnrun($channel, $case, $cases['failure'], 0);
            return true;
        }
        if ($cases['labels'] !== $labels) {
            $failure = [
                'kind' => 'data',
                'message' => '#[CasesFrom] の関数が、組の一覧を得たときと違うキーの並びの組を返しました',
            ] + $cases['place'];
            self::discardUnused(static function () use (&$cases): void {
                $cases = null;
            });
            $this->sendUnrun($channel, $case, $failure, 0);
            return true;
        }
        $rows = $cases['rows'];
        unset($cases);
        foreach (array_keys($rows) as $index) {
            if ($index !== $case) {
                // スカラーだけの組を捨ててもデストラクタは動かない。
                if (array_all($rows[$index], static fn (mixed $v): bool => $v === null || is_scalar($v))) {
                    unset($rows[$index]);
                    continue;
                }
                self::discardUnused(static function () use (&$rows, $index): void {
                    unset($rows[$index]);
                });
            }
        }
        return $this->runRows($channel, $rows);
    }

    /**
     * `#[CasesFrom]` の組を順に実行する。要素の数がテスト関数の引数に合わない組は、実行せずに
     * データの準備の失敗にする。
     *
     * @param array<int, array<array-key, mixed>> $rows
     */
    private function runRows(Channel $channel, array &$rows): bool
    {
        $reflection = new \ReflectionFunction($this->function);
        foreach (array_keys($rows) as $index) {
            $count = count($rows[$index]);
            $tooFew = $count < $reflection->getNumberOfRequiredParameters();
            $tooMany = !$reflection->isVariadic() && $count > $reflection->getNumberOfParameters();
            if ($tooFew || $tooMany) {
                // 場所は、組を受け取るテスト関数
                $failure = [
                    'kind' => 'data',
                    'message' => "組の要素の数({$count})が、テスト関数の引数(必須 "
                        . $reflection->getNumberOfRequiredParameters() . '、全部で '
                        . $reflection->getNumberOfParameters() . ')に合いません',
                    'file' => (string) $reflection->getFileName(),
                    'line' => (int) $reflection->getStartLine(),
                ];
                self::discardUnused(static function () use (&$rows, $index): void {
                    unset($rows[$index]);
                });
                $this->sendUnrun($channel, $index, $failure, 0);
                if ($this->stopsAfterFailure()) {
                    break;
                }
                continue;
            }
            $arguments = self::take($rows, $index);
            if (!$this->runCase($channel, $index, $arguments)) {
                return false;
            }
            if ($this->stopsAfterFailure()) {
                break;
            }
        }
        // 始めなかった組の値
        if ($rows !== []) {
            self::discardUnused(static function () use (&$rows): void {
                $rows = [];
            });
        }
        return true;
    }

    /** 組 `$case` のテストの ID。 */
    public function name(?int $case): string
    {
        return $case === null ? $this->function : "{$this->function}[" . ($this->labels[$case] ?? (string) $case) . ']';
    }

    /**
     * 組 `$index` の値を、組の並びから取り出して返す。テストに渡した値を、ptest がそのテストの片付けの
     * 後まで持ち続けないようにする。
     *
     * @param array<int, array<array-key, mixed>> $rows
     * @return list<mixed>
     */
    private static function take(array &$rows, int $index): array
    {
        $row = $rows[$index];
        unset($rows[$index]);
        return array_values($row);
    }

    /**
     * `#[CasesFrom]` の関数を呼んで、組を全て読み切る。テストの外として扱う。`place` は、組を返した関数の場所。
     *
     * @return array{labels: list<string>, rows: list<array<array-key, mixed>>, place: array{file: string, line: int}}|array{failure: array<string, mixed>}
     */
    private function provide(string $name): array
    {
        Cycles::outsideBegin();
        $cases = $this->provideRows($name);
        $note = Cycles::outsideEnd();
        if ($note !== '' && isset($cases['failure'])) {
            $cases['failure']['message'] .= $note;
        }
        return $cases;
    }

    /**
     * `provide()` の中身。
     *
     * @return array{labels: list<string>, rows: list<array<array-key, mixed>>, place: array{file: string, line: int}}|array{failure: array<string, mixed>}
     */
    private function provideRows(string $name): array
    {
        $namespace = str_contains($this->function, '\\') ? substr($this->function, 0, strrpos($this->function, '\\')) : '';
        $candidates = $namespace !== '' && !str_starts_with($name, '\\') ? ["{$namespace}\\{$name}"] : [];
        $candidates[] = ltrim($name, '\\');
        $provider = null;
        foreach ($candidates as $candidate) {
            if (function_exists($candidate)) {
                $provider = $candidate;
                break;
            }
        }
        if ($provider === null) {
            return ['failure' => ['kind' => 'data', 'message' => "#[CasesFrom] の関数 {$name} が見つかりません"]];
        }
        // 組の誤りの場所は、組を返した関数
        $function = new \ReflectionFunction($provider);
        $fail = static fn (string $message): array => ['failure' => [
            'kind' => 'data',
            'message' => $message,
            'file' => (string) $function->getFileName(),
            'line' => (int) $function->getStartLine(),
        ]];
        $labels = [];
        $rows = [];
        $seen = null;
        $failure = null;
        try {
            $data = $provider();
            if (!is_array($data) && !$data instanceof \Traversable) {
                $failure = $fail("#[CasesFrom] の関数 {$provider} が、配列でも繰り返せるものでもない値(" . get_debug_type($data) . ')を返しました');
            } else {
                $position = 0;
                foreach ($data as $key => $row) {
                    if (!is_array($row)) {
                        $failure = $fail("#[CasesFrom] の関数 {$provider} の組 {$position} が配列ではありません(" . get_debug_type($row) . ')');
                        break;
                    }
                    // 位置だけなら重複しない。文字列のキーが初めて現れたら、それまでの位置も含めて調べる。
                    if (is_string($key)) {
                        $seen ??= array_fill_keys($labels, true);
                        $label = $key;
                    } else {
                        $label = (string) $position;
                    }
                    if ($seen !== null) {
                        if (isset($seen[$label])) {
                            $failure = $fail("#[CasesFrom] の関数 {$provider} が、同じキー {$label} の組を2回返しました");
                            break;
                        }
                        $seen[$label] = true;
                    }
                    $labels[] = $label;
                    $rows[] = $row;
                    $position++;
                }
                if ($failure === null) {
                    // 最後のキーやジェネレータの戻り値のデストラクタも、データの準備中に実行する。
                    unset($key, $data);
                }
            }
        } catch (\Throwable $error) {
            Cycles::forget($error);
            $failure = Runtime::exceptionFailure('data', $error);
            $failure['message'] = "#[CasesFrom] の関数 {$provider} が例外を投げました: " . $failure['message'];
            $failure = ['failure' => $failure];
        }
        if ($failure !== null) {
            // 誤りより前に読んだ組と、関数が返した値は、テストの引数にならない。1つが投げても残りを捨てる
            self::discardUnused(static function () use (&$key): void {
                $key = null;
            });
            self::discardUnused(static function () use (&$row): void {
                $row = null;
            });
            self::discardUnused(static function () use (&$data): void {
                $data = null;
            });
            self::discardUnused(static function () use (&$rows): void {
                $rows = [];
            });
            self::discardUnused(static function () use (&$error): void {
                $error = null;
            });
            return $failure;
        }
        if ($rows === []) {
            return $fail("#[CasesFrom] の関数 {$provider} が組を1つも返しませんでした");
        }
        $place = ['file' => (string) $function->getFileName(), 'line' => (int) $function->getStartLine()];
        return ['labels' => $labels, 'rows' => $rows, 'place' => $place];
    }

    /**
     * 組ごとの ID の `[キー]` の中身。文字列のキーはそのまま、それ以外は並びの位置。
     *
     * @param array<array-key, mixed> $cases
     * @return list<string>
     */
    private static function labels(array $cases): array
    {
        $labels = [];
        $position = 0;
        foreach ($cases as $key => $_) {
            $labels[] = is_string($key) ? $key : (string) $position;
            $position++;
        }
        return $labels;
    }

    /**
     * @param array{failures: list<array<string, mixed>>, duration_ns: int, restart: bool, handler: ?string, hits?: true, operators?: list<int>, executed?: int} $outcome
     */
    private function sendResult(Channel $channel, ?int $case, array $outcome): void
    {
        $result = [
            'type' => 'result',
            'case' => $case,
            // テストの外のコードで受け止めた、前のテストのデストラクタの失敗を先に入れる
            'failures' => [...Cycles::takeSunk(), ...$outcome['failures']],
            'duration_ns' => $outcome['duration_ns'],
            'restart' => $outcome['restart'],
            'handler' => $outcome['handler'],
        ];
        if (Cycles::pending()) {
            $result['deferred'] = true;
        }
        if (isset($outcome['operators'])) {
            $result['operators'] = $outcome['operators'];
        }
        if (isset($outcome['executed'])) {
            $result['executed'] = $outcome['executed'];
        }
        if (isset($outcome['hits'])) {
            $result['hits'] = $outcome['hits'];
        }
        foreach (['outputs', 'seed', 'property', 'executions'] as $key) {
            if (isset($outcome[$key])) {
                $result[$key] = $outcome[$key];
            }
        }
        $this->passed = $this->passed !== false && $result['failures'] === [];
        $channel->send($result);
    }

    /**
     * テストを実行せずに、組 `$case` の失敗の結果を送る。本体は結果ごとに区切りの対を読むので、
     * 空の出力の区切りを書いてから送る。
     *
     * @param array<string, mixed> $failure
     */
    private function sendUnrun(Channel $channel, ?int $case, array $failure, int $durationNs): void
    {
        Output::none();
        $this->sendResult($channel, $case, [
            'failures' => [$failure],
            'duration_ns' => $durationNs,
            'restart' => false,
            'handler' => null,
        ]);
    }

    /**
     * 本体の `collect` の指示: ワーカーに次のファイルが無いので、回収を省いたテストがあれば回収する。
     * 本体は、この結果の失敗と出力を、そのワーカーの最後のテストの結果に足す。デストラクタは、テストの
     * 片付けの区間と同じく扱う。`ptest mutate` の子は、最後のテストの後に、返事の種類
     * `collected` で使う。
     */
    public static function collectPending(Channel $channel, string $type = 'result'): void
    {
        if (Worker::$coverage) {
            Hits::clear();
        }
        if (self::$operators) {
            // この回収で実行した演算子だけを、回収を待っていたテストに入れる
            Coverage::operators();
        }
        Output::begin();
        $test = Runtime::begin();
        $test->phase = Phase::Cleanup;
        $test->releasing = true;
        Cycles::begin();
        $done = Cycles::late($test, static function (\Throwable $error) use ($test): void {
            self::caught($test, $error);
        });
        Runtime::end();
        if (!$done) {
            $test->record(['kind' => 'harness', 'message' => self::harnessMessage([self::unfinished()])]);
        }
        Output::finish();
        $result = [
            'type' => $type,
            'case' => null,
            'failures' => [...Cycles::takeSunk(), ...$test->failures],
            'duration_ns' => 0,
            'restart' => !$done,
            'handler' => null,
            // `--coverage` なら、送るときに通過記録を取り出す
            'hits' => Worker::$coverage ? true : '',
        ];
        if (self::$operators) {
            $result['operators'] = Coverage::operators();
        }
        $channel->send($result);
    }

    /** 回収が決まった回数の中で終わらなかったことの説明。 */
    private static function unfinished(): string
    {
        return '循環参照の回収が ' . Cycles::ROUNDS . ' 回で終わりませんでした(デストラクタが、'
            . '回収のたびに新しい循環参照を作っていないかを確認してください)' . Cycles::note();
    }

    /** @param list<string> $problems */
    private static function harnessMessage(array $problems): string
    {
        return 'テストが、ptest の仕組みを元どおりにできない状態を残したので、php ワーカーを'
            . '作り直しました: ' . implode('。', $problems);
    }

    /**
     * `#[CasesFrom]` の関数が残した出力バッファを閉じる。閉じられなければ、続けられないことを本体に
     * 知らせて、false を返す。
     */
    private function settled(Channel $channel): bool
    {
        $left = Output::settle();
        if ($left === null) {
            return true;
        }
        $channel->send(['type' => 'unrecoverable', 'message' => "#[CasesFrom] の関数が、{$left}"]);
        return false;
    }

    /**
     * テスト1件を、前準備、本体、片付けの順に実行する。
     *
     * テストの状態(入れ物、片付けのクロージャ、組の値、投げられた例外)は、片付けの区間の中で捨てる。
     * デストラクタの warning と出力はそのテストのものになり、デストラクタが投げた例外は片付けの失敗に
     * なる。組の値は参照で受け取り、ここで捨てる(値で受け取ると、Xdebug などが引数として持ち続ける)。
     * 循環参照で残ったオブジェクトは、その後に回収する(`Cycles`)。static 変数などが持ち続ける
     * オブジェクトのデストラクタは、いつ動くか保証しない。
     *
     * 出力は、開始の区切りと終わりの区切りの間に、ワーカーの標準出力に書かれる。
     *
     * @param list<mixed> $arguments
     * @return array{failures: list<array<string, mixed>>, duration_ns: int, restart: bool, handler: ?string, hits?: true, operators?: list<int>, executed?: int}
     */
    private function execute(array &$arguments, ?int $case, bool $counted = true, ?Choices $choices = null): array
    {
        if ($counted) {
            $this->beginCounting();
        }
        Output::begin();
        $start = hrtime(true);
        $test = Runtime::begin();
        Cycles::begin();
        $reporting = error_reporting();
        Errors::begin($test);

        $test->phase = Phase::Setup;
        $setupPassed = true;
        $thrown = null;
        foreach ($this->beforeEach as $function) {
            try {
                $function();
            } catch (\Throwable $thrown) {
                Worker::leaveIfForked();
                Errors::ensure();
                if (!$test->isRecorded($thrown)) {
                    $test->record(Runtime::exceptionFailure('setup', $thrown));
                }
                $setupPassed = false;
                break;
            }
            Worker::leaveIfForked();
            Errors::ensure();
        }

        if ($setupPassed) {
            $test->phase = Phase::Body;
            $before = count($test->failures);
            try {
                ($this->function)(...$arguments);
            } catch (\Throwable $thrown) {
            }
            Worker::leaveIfForked();
            if ($choices?->discarded) {
                // 捨てた試行は、本体の失敗にも検証なしにもしない(テストのコードが捨てるための例外を捕まえて
                // 続けた後の失敗も含む)
                $thrown = null;
                array_splice($test->failures, $before);
            } else {
                $this->judgeBody($test, $thrown);
            }
        }

        self::cleanup($test, $arguments, $thrown);
        [$problems, $handler] = $this->restoreAfterTest($test, $case, $reporting);
        Runtime::end();

        if ($problems === [] && $setupPassed && $this->throws === null && $test->assertions === 0 && $test->failures === [] && !$choices?->discarded) {
            $test->record(['kind' => 'no_assertion', 'message' => '検証の関数を1回も呼ばずに終わりました']);
        }
        if ($problems !== []) {
            $test->record(['kind' => 'harness', 'message' => self::harnessMessage($problems)]);
        }
        $duration = hrtime(true) - $start;
        Output::finish($counted);
        $outcome = [
            'failures' => $test->failures,
            'duration_ns' => $duration,
            'restart' => $problems !== [] || $handler !== null,
            'handler' => $handler,
        ];
        if ($counted) {
            $this->endCounting($outcome);
        }
        return $outcome;
    }

    /**
     * テスト1件の通過記録と演算子の記録を始める。テストの外(テストファイルの読み込み、組の値を作る処理など)で
     * 通った行と実行した演算子は、どのテストにも入れない。
     */
    private function beginCounting(): void
    {
        if (Worker::$coverage) {
            Hits::clear();
        }
        if (self::$operators) {
            Coverage::operators();
        }
        if (self::$executed) {
            Coverage::executed();
        }
    }

    /**
     * テスト1件の通過記録と演算子の記録を、結果 `$outcome` に入れる。
     *
     * @param array<string, mixed> $outcome
     */
    private function endCounting(array &$outcome): void
    {
        if (Worker::$coverage) {
            // 通過記録は、結果を送るときに取り出す(間でテストのコードは動かない)
            $outcome['hits'] = true;
        }
        if (self::$operators) {
            $outcome['operators'] = Coverage::operators();
        }
        if (self::$executed) {
            $outcome['executed'] = Coverage::executed();
        }
    }

    /** @param list<mixed> $arguments */
    private static function cleanup(TestRun $test, array &$arguments, ?\Throwable &$thrown): void
    {
        $test->phase = Phase::Cleanup;
        while ($test->cleanups !== []) {
            // 片付けのクロージャは、呼んだ後にここで捨てる
            self::inCleanup($test, static function () use ($test): void {
                $cleanup = array_pop($test->cleanups);
                $cleanup();
            });
        }
        // ここからは捨てるだけにする。この後のデストラクタが登録した片付けは実行されず、作った入れ物は捨てられないので、
        // cleanup() と context() は受け付けない
        $test->releasing = true;
        self::inCleanup($test, static function () use ($test): void {
            $test->contexts = [];
        });
        self::inCleanup($test, static function () use (&$arguments): void {
            $arguments = [];
        });
        self::inCleanup($test, static function () use (&$thrown): void {
            $thrown = null;
        });
    }

    /** @return array{list<string>, ?string} 復旧できなかった問題とエラーハンドラの異常 */
    private function restoreAfterTest(TestRun $test, ?int $case, int $reporting): array
    {
        // テストが残したバッファのコールバックとエラーハンドラも、片付けの区間の中で捨てる
        $release = static function (\Closure $step) use ($test): void {
            self::inCleanup($test, $step);
        };
        $failed = static function (\Throwable $error) use ($test): void {
            self::caught($test, $error);
        };
        Output::end($release);
        Errors::end($failed);
        error_reporting($reporting);
        $problems = [];
        $collected = Cycles::boundary($this, $case, $failed);
        $handler = Errors::finish($failed);
        if (!$collected) {
            $problems[] = self::unfinished();
        }
        array_push($problems, ...Output::restored());
        if (($problems !== [] || $handler !== null) && !Cycles::late($test, $failed)) {
            // ワーカーを作り直すので、回収を省いたテストがあれば、ここで回収する
            $problems[] = self::unfinished();
        }
        return [$problems, $handler];
    }

    /**
     * 境界で投げられた例外を、片付けの失敗にする(検証の関数が記録したものは二重に数えない)。例外も
     * 片付けの区間で捨てる。
     */
    private static function caught(TestRun $test, \Throwable $error): void
    {
        Worker::leaveIfForked();
        if (!$test->isRecorded($error)) {
            $test->record(Runtime::exceptionFailure('cleanup', $error));
        }
        self::inCleanup($test, static function () use (&$error): void {
            $error = null;
        });
    }

    /**
     * 片付けの区間で `$step` を実行し、投げられた例外を片付けの失敗にする。その例外もここで捨てる
     * (例外が持つオブジェクトのデストラクタが、さらに投げることがある)。捨てるたびに投げられる場合は、
     * 上限の回数で諦める。
     */
    private static function inCleanup(TestRun $test, \Closure $step): void
    {
        Errors::ensure();
        self::guarded($step, static function (\Throwable $error) use ($test): void {
            if (!$test->isRecorded($error)) {
                $test->record(Runtime::exceptionFailure('cleanup', $error));
            }
        });
    }

    /**
     * テストの引数にならなかった組の値を捨てる `$step` を、テストの外で実行する。デストラクタが投げた
     * 例外は、テストの外の出来事として標準エラー出力に出して、続ける。
     */
    private static function discardUnused(\Closure $step): void
    {
        Cycles::outsideBegin();
        self::guarded($step, static function (\Throwable $error): void {
            fwrite(STDERR, 'ptest: テストの引数にならなかった組の値を捨てるときに、例外が投げられました: ' . Trace::describe($error) . "\n");
        });
        Cycles::outsideEnd();
    }

    /**
     * `$step` を実行し、投げられた例外を `$report` に渡す。その例外もここで捨て、捨てるときに投げられた
     * 例外も同じく扱う。捨てるたびに投げられる場合は、上限の回数で諦める。
     *
     * @param \Closure(\Throwable): void $report
     */
    private static function guarded(\Closure $step, \Closure $report): void
    {
        $caught = self::attempt($step, $report);
        for ($round = 0; $caught !== null && $round < 100; $round++) {
            $caught = self::attempt(static function () use (&$caught): void {
                $caught = null;
            }, $report);
        }
    }

    /**
     * `$step` を実行し、投げられた例外を `$report` に渡して返す。
     *
     * @param \Closure(\Throwable): void $report
     */
    private static function attempt(\Closure $step, \Closure $report): ?\Throwable
    {
        try {
            $step();
        } catch (\Throwable $error) {
            Worker::leaveIfForked();
            $report($error);
            return $error;
        }
        Worker::leaveIfForked();
        return null;
    }

    private function judgeBody(TestRun $test, ?\Throwable $thrown): void
    {
        if ($thrown !== null && $test->isRecorded($thrown)) {
            return;
        }
        if ($this->throws === null) {
            if ($thrown !== null) {
                $test->record(Runtime::exceptionFailure('exception', $thrown));
            }
            return;
        }
        // #[Throws] のテストで検証が失敗していれば、検証の失敗だけを記録する
        foreach ($test->failures as $failure) {
            if ($failure['kind'] === 'assertion') {
                return;
            }
        }
        if ($thrown === null) {
            $test->record(['kind' => 'exception', 'message' => "#[Throws] の {$this->throws} を期待しましたが、何も投げられませんでした"]);
        } elseif (!$thrown instanceof $this->throws) {
            $failure = Runtime::exceptionFailure('exception', $thrown);
            $failure['message'] = "#[Throws] の {$this->throws} を期待しましたが、別の例外が投げられました: " . $failure['message'];
            $test->record($failure);
        }
    }
}
