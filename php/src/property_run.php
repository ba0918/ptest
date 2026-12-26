<?php

declare(strict_types=1);

namespace Ptest\Internal;

/** PBT の試行回数、失敗時の縮小と反例の通知。試行ごとのテストの境界は TestFunction が管理する。 */
final class PropertyRun
{
    /**
     * @param array<string, mixed> $property
     * @param \Closure(Choices): array<string, mixed> $trial
     */
    public function __construct(
        private readonly string $function,
        private readonly array $property,
        private readonly \Closure $trial,
    ) {
    }

    /**
     * PBT のテストを、試行の数だけ、試行ごとに前準備、本体、片付け、テストの境界を行って実行し、結果を1つ
     * 返す。試行を始める前に、何件目の試行かを本体に知らせる。失敗した試行があれば、残りの試行は行わない。
     *
     * @return array<string, mixed>
     */
    public function run(Channel $channel, int $start): array
    {
        $seed = (string) $this->property['seed'];
        $runs = (int) $this->property['runs'];
        // ptest mutate の子と起動し直した親は、通過記録を取る実行と同じ並びをちょうど同じ数だけ実行する
        // (捨てた試行も成功として扱い、10 倍の決まりと、値を取らなければ終える決まりを使わない)
        $fixed = isset($this->property['executions']) ? (int) $this->property['executions'] : null;
        $passed = 0;
        $discarded = 0;
        $executions = 0;
        $fuzz = isset($this->property['fuzz']);
        $waited = Processes::$waited;
        $limit = null;
        $previous = null;
        do {
            if ($fuzz) {
                $message = ['type' => 'next_input', 'discarded' => $previous?->discarded ?? false];
                if ($previous !== null) {
                    $message['choices'] = $previous->used;
                    $message['hits'] = true;
                }
                // 本体と時計の原点を共有しない。通信にかかった時間も残り時間から引く。
                $sent = hrtime(true);
                $channel->send($message);
                $input = $channel->receive();
                $limit = $sent + $input['remaining'];
                $choices = isset($input['choices'])
                    ? Choices::replay($input['choices'])
                    : Choices::random($seed, $this->function, $executions);
                Hits::clear();
                if (hrtime(true) >= $limit) {
                    $outcome ??= ['failures' => [], 'restart' => false, 'handler' => null];
                    break;
                }
            } else {
                $choices = Choices::random($seed, $this->function, $executions);
            }
            if ($executions > 0) {
                // 前の試行は成功したか捨てたので、その出力は結果に使わない
                Output::drop();
            }
            $run = ($fuzz ? $executions : $passed) + 1;
            $channel->send(['type' => 'trial', 'run' => $run, 'outputs' => Output::takeFinished()]);
            $executions++;
            $outcome = ($this->trial)($choices);
            if ($outcome['restart']) {
                // 残りの試行を続けるワーカーが無いので、成功とは言えない
                if ($outcome['failures'] === []) {
                    $outcome['failures'][] = [
                        'kind' => 'harness',
                        'message' => 'Cannot continue trials because ptest could not restore state after the test and had to restart the PHP worker: ' . $outcome['handler'],
                    ];
                }
                $outcome['property'] = self::property($run, 0, []);
                break;
            }
            if ($outcome['failures'] !== []) {
                $outcome = $this->shrink($channel, $choices, $outcome, $run, $start, $waited, $limit);
                break;
            }
            if ($fuzz) {
                $previous = $choices;
                continue;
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
                            ? 'assume() discarded a trial before any value was drawn. Cannot generate valid inputs'
                            : "assume() discarded 10 times the trial count ({$runs}). Too few inputs satisfy the condition",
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
        } while ($fuzz || $fixed !== null || $passed < $runs);
        $outcome['duration_ns'] = hrtime(true) - $start;
        $outcome['seed'] = $seed;
        $outcome['executions'] = $executions;
        return $outcome;
    }

    /**
     * `$run` 件目の試行で失敗した入力 `$choices` を、元と同じ失敗のまま縮小し、最小反例での実行の結果を返す。
     * 縮小を始める前と、より小さい反例を採るたびに、その反例を本体に送る(候補の途中でワーカーが止まっても、
     * 本体がそれまでで一番小さい反例を報告できるように)。テスト関数の実行を始めた `$start` から上限時間の
     * 90% が過ぎたら、新しい候補を始めない。別のプロセスの記録を待った時間は、本体と同じく数えない(`$waited` は、
     * `$start` のときの `Processes::$waited`)。`ptest fuzz` の `$limit` は本体が決めた探索の終わりなので、待った時間も
     * 数える。
     *
     * @param array<string, mixed> $outcome 失敗した試行の結果
     * @return array<string, mixed>
     */
    private function shrink(Channel $channel, Choices $choices, array $outcome, int $run, int $start, int $waited, int|float|null $limit): array
    {
        $outcome['property'] = self::property($run, 0, $choices->entries);
        if (!$this->property['shrink']) {
            return $outcome;
        }
        $fuzz = $limit !== null;
        if ($fuzz) {
            $outcome['property']['choices'] = $choices->used;
        }
        $this->sendCounterexample($channel, $outcome);
        $signature = self::signature($outcome['failures'][0]);
        $limit ??= $start + (int) $this->property['timeout_ms'] * 900_000;
        $best = $outcome;
        $shrinks = 0;
        $restart = null;
        $try = function (array $prefix, array $bestUsed) use (&$best, &$shrinks, &$restart, $signature, $run, $channel, $fuzz, &$limit): ?array {
            $candidate = Choices::replay($prefix);
            if ($fuzz) {
                Hits::clear();
                $sent = hrtime(true);
                $channel->send(['type' => 'next_input', 'discarded' => false]);
                $limit = $sent + $channel->receive()['remaining'];
                if (hrtime(true) >= $limit) {
                    return null;
                }
                $channel->send(['type' => 'trial', 'run' => $run, 'outputs' => Output::takeFinished()]);
            }
            $result = ($this->trial)($candidate);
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
            if ($fuzz) {
                $result['property']['choices'] = $candidate->used;
            }
            $best = $result;
            $this->sendCounterexample($channel, $best);
            return $candidate->used;
        };
        $more = static function () use (&$restart, &$limit, $fuzz, $waited): bool {
            $uncounted = $fuzz ? 0 : Processes::$waited - $waited;
            return $restart === null && hrtime(true) - $uncounted < $limit;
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
}
