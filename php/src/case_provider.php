<?php

declare(strict_types=1);

namespace Ptest\Internal;

/** `#[CasesFrom]` の各組を受け取るテスト関数の引数。 */
final readonly class CaseParameters
{
    private \ReflectionFunction $test;
    private int $required;
    private int $total;
    private bool $variadic;

    public function __construct(string $function)
    {
        $this->test = new \ReflectionFunction($function);
        $this->required = $this->test->getNumberOfRequiredParameters();
        $this->total = $this->test->getNumberOfParameters();
        $this->variadic = $this->test->isVariadic();
    }

    /** @return array{kind: string, message: string, file: string, line: int}|null */
    public function failure(int $count): ?array
    {
        if ($count >= $this->required && ($this->variadic || $count <= $this->total)) {
            return null;
        }
        return [
            'kind' => 'data',
            'message' => "Case size ({$count}) does not match the test parameters (required: {$this->required}, total: {$this->total})",
            'file' => (string) $this->test->getFileName(),
            'line' => (int) $this->test->getStartLine(),
        ];
    }
}

/** `#[CasesFrom]` の関数の解決、呼び出しと組の検査。 */
final class CaseProvider
{
    private static function resolve(string $test, string $name): ?string
    {
        $separator = strrpos($test, '\\');
        if ($separator !== false && $separator > 0 && !str_starts_with($name, '\\')) {
            $local = substr($test, 0, $separator + 1) . $name;
            if (function_exists($local)) {
                return $local;
            }
        }
        $global = ltrim($name, '\\');
        return function_exists($global) ? $global : null;
    }

    /**
     * `#[CasesFrom]` の関数を呼んで、組を全て読み切る。テストの外として扱う。`place` は、組を返した関数の場所。
     *
     * 出力バッファを閉じられなければ、本体に続行できないことを通知して null を返す。
     *
     * @return array{labels: list<string>, rows: list<array<array-key, mixed>>, place: array{file: string, line: int}}|array{failure: array<string, mixed>}|null
     */
    public static function collect(Channel $channel, string $test, string $name): ?array
    {
        Output::received();
        Cycles::outsideBegin();
        $cases = self::readRows($test, $name);
        $note = Cycles::outsideEnd();
        if ($note !== '' && isset($cases['failure'])) {
            $cases['failure']['message'] .= $note;
        }
        $left = Output::settle();
        if ($left !== null) {
            $channel->send(['type' => 'unrecoverable', 'message' => "#[CasesFrom] provider: {$left}"]);
            return null;
        }
        return $cases;
    }

    /**
     * 組の型とキーの重複を検査し、失敗したらそれまでに受け取った値を解放する。
     *
     * @return array{labels: list<string>, rows: list<array<array-key, mixed>>, place: array{file: string, line: int}}|array{failure: array<string, mixed>}
     */
    private static function readRows(string $test, string $name): array
    {
        $provider = self::resolve($test, $name);
        if ($provider === null) {
            return ['failure' => ['kind' => 'data', 'message' => "#[CasesFrom] provider {$name} not found"]];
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
                $failure = $fail("#[CasesFrom] provider {$provider} must return an iterable, got " . get_debug_type($data) . ' instead');
            } else {
                $position = 0;
                foreach ($data as $key => $row) {
                    if (!is_array($row)) {
                        $failure = $fail("#[CasesFrom] provider {$provider} case {$position} must be an array, got " . get_debug_type($row));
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
                            $failure = $fail("#[CasesFrom] provider {$provider} returned duplicate key {$label}");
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
            $failure['message'] = "#[CasesFrom] provider {$provider} threw an exception: " . $failure['message'];
            $failure = ['failure' => $failure];
        }
        if ($failure !== null) {
            // 誤りより前に読んだ組と、関数が返した値は、テストの引数にならない。1つが投げても残りを捨てる
            Cleanup::discardValue($key);
            Cleanup::discardValue($row);
            Cleanup::discardValue($data);
            Cleanup::discardValue($rows);
            Cleanup::discardValue($error);
            return $failure;
        }
        if ($rows === []) {
            return $fail("#[CasesFrom] provider {$provider} returned no cases");
        }
        $place = ['file' => (string) $function->getFileName(), 'line' => (int) $function->getStartLine()];
        return ['labels' => $labels, 'rows' => $rows, 'place' => $place];
    }
}
