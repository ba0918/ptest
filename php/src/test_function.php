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

    /**
     * `--coverage` の実行で、最後にテストに付けた番号(分岐の判定を始めたテストを、拡張と本体が見分けるため)。
     * 上位の32ビットをプロセスの ID にして、同じワーカーの番号で動く別のプロセス(`#[Isolated]` のテストの
     * プロセス、作り直したワーカー)の番号と重ならないようにする。
     */
    private static int $epoch = 0;

    /** 送った結果が全て成功なら true、失敗があれば false、まだ送っていなければ null。 */
    private ?bool $passed = null;

    private readonly string $function;
    /** @var list<string> */
    private readonly array $beforeEach;
    private readonly ?string $throws;
    /** @var array<string, mixed> */
    private readonly array $cases;
    /** @var list<string> 組の `[キー]` の中身。分かっていれば。 */
    private array $labels = [];

    /** @var array<string, mixed>|null PBT のテストの指示(seed、試行の数)。PBT のテストでなければ null。 */
    private readonly ?array $property;

    /** @param array<string, mixed> $message */
    public function __construct(array $message)
    {
        $this->function = (string) $message['function'];
        $this->beforeEach = array_values(array_map('strval', $message['before_each']));
        $this->throws = $message['throws'] === null ? null : (string) $message['throws'];
        $this->cases = $message['cases'];
        $property = $message['property'] ?? null;
        if (isset($message['fuzz'])) {
            $property['fuzz'] = true;
        }
        $this->property = $property;
    }

    /**
     * テスト関数を実行し、結果を送る。テストの境界で ptest の仕組みを元どおりにできず、作り直しを
     * 求める結果を送ったら、残りの組を実行せずに false を返す。
     */
    public function run(Channel $channel): bool
    {
        if (!function_exists($this->function)) {
            $channel->send(['type' => 'mismatch', 'message' => "Test function {$this->function} is not declared"]);
            return true;
        }
        switch ($this->cases['kind']) {
            case 'none':
                if ($this->property !== null) {
                    return $this->runProperty($channel, $this->property);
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

    /** @param array<string, mixed> $property */
    private function runProperty(Channel $channel, array $property): bool
    {
        $run = new PropertyRun($this->function, $property, $this->trial(...));
        $start = hrtime(true);
        Output::takeFinished();
        $this->beginCounting();
        $outcome = $run->run($channel, $start);
        $this->endCounting($outcome);
        $outcome['outputs'] = Output::takeFinished();
        $this->sendResult($channel, null, $outcome);
        return !$outcome['restart'];
    }

    /** @return array<string, mixed> */
    private function trial(Choices $choices): array
    {
        $arguments = [$choices->draw()];
        $result = $this->execute($arguments, null, $choices);
        $choices->close();
        return $result;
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
            $failure['message'] = 'Cannot construct #[Cases] values: ' . $failure['message'] . Cycles::outsideEnd();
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
                'message' => "#[Cases] keys for {$this->function} differ from the keys ptest read from source",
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
        Cleanup::discardValue($rows);
        return true;
    }

    private function provide(Channel $channel): ?array
    {
        return CaseProvider::collect($channel, $this->function, (string) $this->cases['function']);
    }

    /** @param list<string> $labels */
    private function sendCases(Channel $channel, array $labels): void
    {
        // 組を作る間の通過記録は、最初の組を実行する前に取り出す。
        Worker::processAbort(Processes::outside());
        $channel->send(['type' => 'cases', 'labels' => $labels, 'hits' => Worker::$coverage ? true : '']);
        $this->labels = $labels;
    }

    private function runFrom(Channel $channel): bool
    {
        $start = hrtime(true);
        $cases = $this->provide($channel);
        if ($cases === null) {
            return true;
        }
        if (isset($cases['failure'])) {
            // 計装した実行なら、失敗するまでに #[CasesFrom] の関数で通った行も送る。関数が別のプロセスを呼んで
            // いれば、その記録も、組を返したとき(sendCases())と同じく確かめる
            Worker::processAbort(Processes::outside());
            $this->sendUnrun($channel, null, $cases['failure'], hrtime(true) - $start, true);
            return true;
        }
        $this->sendCases($channel, $cases['labels']);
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
        $cases = $this->provide($channel);
        if ($cases === null) {
            return true;
        }
        if (isset($cases['failure'])) {
            $failure = $cases['failure'];
            $failure['message'] = 'Calling the #[CasesFrom] provider again after worker restart failed: ' . $failure['message'];
        } elseif ($cases['labels'] !== $labels) {
            $failure = [
                'kind' => 'data',
                'message' => 'The #[CasesFrom] provider returned a different key sequence after worker restart',
            ] + $cases['place'];
        } else {
            $failure = null;
        }
        if ($failure !== null) {
            // 呼び直した関数が別のプロセスを呼んでいれば、その記録も、組を実行するとき(sendCases())と同じく確かめる
            Worker::processAbort(Processes::outside());
            Cleanup::discardValue($cases);
            foreach ($remaining as $index) {
                $this->sendUnrun($channel, $index, $failure, 0);
            }
            return true;
        }
        $this->sendCases($channel, $labels);
        $rows = $cases['rows'];
        unset($cases);
        // 前のワーカーで結果を返した組の値は、テストの引数にならない
        foreach (array_diff(array_keys($rows), $remaining) as $index) {
            Cleanup::discardRow($rows, $index);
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
        $cases = $this->provide($channel);
        if ($cases === null) {
            return true;
        }
        if (isset($cases['failure'])) {
            $this->sendUnrun($channel, $case, $cases['failure'], 0);
            return true;
        }
        if ($cases['labels'] !== $labels) {
            $failure = [
                'kind' => 'data',
                'message' => 'The #[CasesFrom] provider returned a different key sequence than during case discovery',
            ] + $cases['place'];
            Cleanup::discardValue($cases);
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
                Cleanup::discardRow($rows, $index);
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
                    'message' => "Case size ({$count}) does not match the test parameters (required: "
                        . $reflection->getNumberOfRequiredParameters() . ', total: '
                        . $reflection->getNumberOfParameters() . ')',
                    'file' => (string) $reflection->getFileName(),
                    'line' => (int) $reflection->getStartLine(),
                ];
                Cleanup::discardRow($rows, $index);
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
            Cleanup::discardValue($rows);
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
     * @param array{failures: list<array<string, mixed>>, duration_ns: int, restart: bool, handler: ?string, hits?: true, epoch?: int, operators?: list<int>, executed?: int} $outcome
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
        foreach (['operators', 'executed', 'hits', 'epoch', 'outputs', 'seed', 'property', 'executions', 'single', 'issued'] as $key) {
            if (isset($outcome[$key])) {
                $result[$key] = $outcome[$key];
            }
        }
        self::addLate($result);
        $this->passed = $this->passed !== false && $result['failures'] === [];
        $channel->send($result);
    }

    /**
     * テストを実行せずに、組 `$case` の失敗の結果を送る。本体は結果ごとに区切りの対を読むので、
     * 空の出力の区切りを書いてから送る。`$hits` なら、計装した実行で、前に送った後に通った行を付ける。
     *
     * @param array<string, mixed> $failure
     */
    private function sendUnrun(Channel $channel, ?int $case, array $failure, int $durationNs, bool $hits = false): void
    {
        Output::none();
        $outcome = [
            'failures' => [$failure],
            'duration_ns' => $durationNs,
            'restart' => false,
            'handler' => null,
        ];
        if ($hits && Worker::$coverage) {
            $outcome['hits'] = true;
        }
        $this->sendResult($channel, $case, $outcome);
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
        self::addLate($result);
        $channel->send($result);
    }

    /**
     * `--coverage` の実行なら、前に結果を送ったテストの中で始まり、後で決まった分岐の側を、結果 `$result` に
     * 添えるよう印を付ける(送るときに、拡張の置き場から少しずつ取り出して、通過記録の後ろに続ける)。
     *
     * @param array<string, mixed> $result
     */
    private static function addLate(array &$result): void
    {
        if (Worker::$coverage) {
            // 送るときに、通過記録の後ろに続ける
            $result['late'] = true;
        }
    }

    /** 回収が決まった回数の中で終わらなかったことの説明。 */
    private static function unfinished(): string
    {
        return 'The cycle collection did not finish after ' . Cycles::ROUNDS . ' rounds (check whether a destructor creates new cycles '
            . 'during each collection)' . Cycles::note();
    }

    /** @param list<string> $problems */
    private static function harnessMessage(array $problems): string
    {
        return 'The test left ptest in an unrecoverable state. '
            . 'Restarted the PHP worker: ' . implode('. ', $problems);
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
    private function execute(array &$arguments, ?int $case, ?Choices $choices = null): array
    {
        // PBT は全試行をまとめて1件として記録する。
        $counted = $choices === null;
        if ($counted) {
            $this->beginCounting();
        } else {
            // 別のプロセスの記録は、試行ごとに集めて確かめる(fuzz の新しい行の判定は試行ごと)
            Processes::begin();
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
            $test->record(['kind' => 'no_assertion', 'message' => 'Test finished without calling an assertion']);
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
        } else {
            Worker::processEnd(Processes::end(), $outcome);
        }
        return $outcome;
    }

    /**
     * テスト1件の通過記録と演算子の記録を始める。テストの外(テストファイルの読み込み、組の値を作る処理など)で
     * 通った行と実行した演算子は、どのテストにも入れない。
     */
    private function beginCounting(): void
    {
        Processes::count();
        Processes::begin();
        if (Worker::$coverage) {
            Hits::clear();
            if (self::$epoch === 0) {
                self::$epoch = (int) getmypid() << 32;
            }
            Coverage::$t = ++self::$epoch;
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
        // 別のプロセスの記録は、このプロセスの記録と演算子の記録を読む前に足す
        Worker::processEnd(Processes::end(), $outcome);
        if (self::$operators) {
            $single = Processes::single();
            if ($single !== []) {
                $outcome['single'] = $single;
            }
            // ID を発行したテストは、mutant の子で、記録を待つ時間を上限時間に足す
            if (Processes::issued()) {
                $outcome['issued'] = true;
            }
        }
        if (Worker::$coverage) {
            // 通過記録は、結果を送るときに取り出す(間でテストのコードは動かない)
            $outcome['hits'] = true;
            $outcome['epoch'] = Coverage::$t;
            // テストの外で始まった分岐の判定は、どのテストにも入れない
            Coverage::$t = 0;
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
        Cleanup::guarded($step, static function (\Throwable $error) use ($test): void {
            if (!$test->isRecorded($error)) {
                $test->record(Runtime::exceptionFailure('cleanup', $error));
            }
        });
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
            $test->record(['kind' => 'exception', 'message' => "#[Throws] expected {$this->throws}, but nothing was thrown"]);
        } elseif (!$thrown instanceof $this->throws) {
            $failure = Runtime::exceptionFailure('exception', $thrown);
            $failure['message'] = "#[Throws] expected {$this->throws}, but a different exception was thrown: " . $failure['message'];
            $test->record($failure);
        }
    }
}
