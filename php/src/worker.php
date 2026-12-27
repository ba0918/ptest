<?php

declare(strict_types=1);

namespace Ptest\Internal;

/** 本体の指示を受けて実行する。 */
final class Worker
{
    /** 次にグローバルのスコープで読み込むファイル。 */
    public static string $file = '';

    private static Channel $channel;

    /** 今読み込んでいるのが準備ファイルか。 */
    private static bool $loadingBootstrap = false;

    /** 準備ファイルかテストファイルを読み込んでいる途中か。 */
    private static bool $loading = false;

    /** ワーカーのプロセス ID。テストが fork した子では、shutdown 関数で何もしない。 */
    private static int $pid = 0;

    /** `ptest mutate` の親から fork した子か。 */
    private static bool $forked = false;

    /** `--coverage` の実行か。そうなら、テストごとに通過記録を本体に送る。 */
    public static bool $coverage = false;

    /** 本体の接続先と、スピン待ちするか。`ptest mutate` の子が、自分の接続を開くときに使う。 */
    private static string $address = '';
    private static bool $spin = false;

    /** 読み込みを止める PHP のエラーの種類。 */
    private const FATAL = E_ERROR | E_PARSE | E_CORE_ERROR | E_COMPILE_ERROR | E_USER_ERROR | E_RECOVERABLE_ERROR;

    public static function connect(): void
    {
        $address = (string) getenv('PTEST_CONNECT');
        $token = (string) getenv('PTEST_TOKEN');
        $separator = (string) getenv('PTEST_SEPARATOR');
        $spin = getenv('PTEST_SPIN') === '1';
        Cycles::configure((string) getenv('PTEST_COLLECT_LIMITS'));
        // テストから見える環境に、やり取りの情報を残さない
        foreach (['PTEST_CONNECT', 'PTEST_TOKEN', 'PTEST_SEPARATOR', 'PTEST_SPIN', 'PTEST_COLLECT_LIMITS'] as $name) {
            putenv($name);
            unset($_ENV[$name], $_SERVER[$name]);
        }
        self::$channel = Channel::open($address, $token, $spin);
        self::$address = $address;
        self::$spin = $spin;
        self::$pid = getmypid();
        // 読み込みの fatal error は捕まえられないので、終わるときに本体に知らせる。準備ファイルとテストが
        // 登録する shutdown 関数より先に動くよう、それらより前に登録する
        register_shutdown_function(self::shutdown(...));
        Errors::install();
        Output::start($separator, self::$channel);
    }

    /**
     * ワーカーが終わるときに動く。読み込みの途中に fatal error で終わるなら、その内容を読み込みの失敗として
     * 本体に知らせる(`exit()` の場合は、本体がワーカーの終わりから知る)。
     */
    private static function shutdown(): void
    {
        if (!self::$loading || getmypid() !== self::$pid) {
            return;
        }
        self::$loading = false;
        $error = error_get_last();
        if ($error === null || ($error['type'] & self::FATAL) === 0) {
            return;
        }
        self::$channel->send([
            'type' => 'load_failed',
            'failure' => ['kind' => 'load', 'message' => "Fatal error: {$error['message']}", 'file' => $error['file'], 'line' => $error['line']],
            'fatal' => true,
        ]);
    }

    /** テストのコードから戻ったところで呼ぶ。fork した子なら、片付けなどを実行せずに終わる。 */
    public static function leaveIfForked(): void
    {
        self::$channel->leaveIfForked();
    }

    /** @internal */
    public static function notice(string $kind, string $message, string $file, int $line, bool $inTest): void
    {
        self::$channel->send([
            'type' => 'notice',
            'kind' => $kind,
            'message' => $message,
            'file' => $file,
            'line' => $line,
            'in_test' => $inTest,
        ]);
    }

    /**
     * 本体の指示を受けて処理する。グローバルのスコープで読み込むファイルがあれば、`$file` に入れて
     * true を返す。終了の指示なら false を返す。
     */
    public static function nextFile(): bool
    {
        while (true) {
            $message = self::$channel->receive();
            switch ($message['type']) {
                case 'init':
                    Errors::$failOnWarning = (bool) $message['fail_on_warning'];
                    TestFunction::$failFast = (bool) $message['fail_fast'];
                    Processes::configure($message['processes']);
                    if ($message['isolated']) {
                        Cycles::neverSkip();
                    }
                    if ($message['coverage'] !== null) {
                        $missing = Hits::check((int) $message['coverage']);
                        if ($missing !== null) {
                            self::coverageAbort($missing);
                        }
                        self::$coverage = true;
                    }
                    if ($message['operators']) {
                        // `ptest mutate` の通過記録を取る実行の親: テストごとに、実行した mutant の演算子を結果に入れる
                        Coverage::record();
                        TestFunction::$operators = true;
                    }
                    if ($message['bootstrap'] === null) {
                        self::$channel->send(['type' => 'ready']);
                        break;
                    }
                    self::$loadingBootstrap = true;
                    self::$loading = true;
                    self::$file = (string) $message['bootstrap'];
                    return true;
                case 'load':
                    Cycles::outsideBegin();
                    self::$loadingBootstrap = false;
                    self::$loading = true;
                    self::$file = (string) $message['file'];
                    return true;
                case 'run':
                    // 作り直しを求めた後は、終わりを返さずに、終了の指示を待つ
                    if ((new TestFunction($message))->run(self::$channel)) {
                        self::$channel->send(['type' => 'done']);
                    }
                    break;
                case 'collect':
                    TestFunction::collectPending(self::$channel);
                    break;
                case 'load_hits':
                    // 準備ファイルとテストファイルの読み込みの間に通った行と、読み込みの前後の開いたソケットの
                    // 数(`ptest mutate` の親)
                    self::processAbort(Processes::outside());
                    self::$channel->send(['type' => 'load_hits', 'sockets' => self::sockets(), 'hits' => true]);
                    break;
                case 'outside_hits':
                    // 準備ファイルかテストファイルの読み込みの間に通った行(計装した `ptest run`)
                    self::processAbort(Processes::outside());
                    self::$channel->send(['type' => 'load_hits', 'sockets' => null, 'hits' => true]);
                    break;
                case 'sockets':
                    self::$channel->send(['type' => 'sockets', 'count' => self::sockets()]);
                    break;
                case 'fork':
                    self::fork($message);
                    break;
                case 'quit':
                    Cycles::outside('before worker exit');
                    return false;
                default:
                    fwrite(STDERR, "ptest: unknown command {$message['type']}\n");
                    exit(70);
            }
        }
    }

    public static function fileLoaded(): void
    {
        self::$loading = false;
        if (!self::$loadingBootstrap) {
            Cycles::outsideEnd();
        }
        $left = Output::settle();
        if ($left !== null) {
            self::$channel->send(['type' => 'load_failed', 'failure' => ['kind' => 'load', 'message' => $left]]);
            return;
        }
        self::$channel->send(['type' => self::$loadingBootstrap ? 'ready' : 'loaded']);
    }

    /**
     * 開いているソケットの数(`ptest mutate` の親が、fork の前に開いたまま残された接続を見つけるのに使う)。
     * `/proc/self/fd` を読めなければ null。読む間に出る warning(読んでいる間に閉じた項目など)は、利用者の
     * エラーハンドラに渡さない。
     */
    private static function sockets(): ?int
    {
        set_error_handler(static fn (): bool => true);
        try {
            $entries = scandir('/proc/self/fd');
            if ($entries === false) {
                return null;
            }
            $count = 0;
            foreach ($entries as $entry) {
                if ($entry === '.' || $entry === '..') {
                    continue;
                }
                $target = readlink("/proc/self/fd/{$entry}");
                if ($target !== false && str_starts_with($target, 'socket:')) {
                    $count++;
                }
            }
            return $count;
        } finally {
            restore_error_handler();
        }
    }

    /**
     * `ptest mutate` の親として、テストを実行する子を fork する。親は、子の pid を本体に知らせ、本体が
     * 回収を指示するまで待ってから回収し、子の終わり方を知らせる(回収するまで子の pid は手放されないので、
     * 本体が上限時間を過ぎた子を止めるとき、別のプロセスに届かない)。子がテストを実行する間、親は何もしない。
     *
     * @param array<string, mixed> $message
     */
    private static function fork(array $message): void
    {
        $pid = fork();
        if ($pid < 0) {
            self::$channel->send(['type' => 'fork_failed', 'errno' => -$pid]);
            return;
        }
        if ($pid === 0) {
            self::child($message);
        }
        self::$channel->send(['type' => 'forked', 'pid' => $pid]);
        $reap = self::$channel->receive();
        if ($reap['type'] !== 'reap') {
            fwrite(STDERR, "ptest: expected a reap command, got {$reap['type']}\n");
            exit(70);
        }
        $status = wait($pid);
        if (is_int($status)) {
            self::$channel->send(['type' => 'wait_failed', 'errno' => -$status]);
            return;
        }
        self::$channel->send(['type' => 'reaped', 'exited' => $status['exited'], 'signal' => $status['signal']]);
    }

    /**
     * fork した子: 本体への自分の接続を開き、指示された mutant を有効にして、テストを実行し、結果を返して、
     * PHP の終了処理を通らずに終わる。fatal error と `exit()` でも、最初に登録する shutdown 関数で終わる
     * (拡張が、親から受け継いだ shutdown 関数を外してある)。子は `tests` を順に実行し、成功した結果を返して
     * 続けられるテストの後だけ、次のテストに進む。
     *
     * @param array<string, mixed> $message
     */
    private static function child(array $message): never
    {
        // 親から受け継いだ接続には書かないので、自分の接続を開くまでは知らせない
        $own = null;
        register_shutdown_function(static function () use (&$own): void {
            // 拡張が mutant の演算子を見つけられずに php を止めたことは、display_errors によらずに知らせる
            $error = error_get_last();
            if ($own !== null && $error !== null && $error['type'] === E_ERROR
                && str_starts_with($error['message'], 'ptest: the operator of mutant ')) {
                $own->send(['type' => 'switch_failed', 'message' => $error['message']]);
            }
            exit_now(70);
        });
        self::$pid = getmypid();
        self::$forked = true;
        self::$channel = Channel::open(self::$address, (string) $message['token'], self::$spin);
        $own = self::$channel;
        Output::rebind(self::$channel);
        Coverage::mutant((int) $message['mutant']);
        // テストが別のプロセスに渡す値に、有効な mutant を入れる
        Processes::$mutant = (int) $message['mutant'];
        // 通過記録を取る実行の子(`record`)の失敗は表示するが、mutant を有効にした子の失敗は表示しない
        Runtime::$details = (bool) $message['record'];
        // 通過記録を取る実行の親の子は、結果に演算子を入れる設定を受け継ぐので、決め直す(拡張は記録を続けるが、
        // 読まれない)。`record` は、通過記録を取る実行の `#[Isolated]` のテストの子
        TestFunction::$operators = (bool) $message['record'];
        // 判定に使うのは有効な演算子の実行回数だけ。初回の記録を取る子だけが行を送る。
        self::$coverage = TestFunction::$operators;
        if ($message['record']) {
            Coverage::record();
        }
        // テストごとに、有効な mutant の演算子が実行された回数を結果に入れる
        TestFunction::$executed = true;
        if ($message['isolated']) {
            // `#[Isolated]` のテスト関数だけの子は、`ptest run` の `#[Isolated]` のプロセスと同じく回収を省かない
            Cycles::neverSkip();
        }
        $labels = null;
        foreach ($message['tests'] as $request) {
            if (array_key_exists('labels', $request['cases'])) {
                $labels = $request['cases']['labels'] ?? $labels;
                $request['cases']['labels'] = $labels;
            }
            Processes::$limit = (int) ($request['limit'] ?? 0);
            $test = new TestFunction($request);
            // 本体が終わりを指示したら(他の親の子で mutant の判定が決まった)、次のテストを始めない
            if (!$test->run(self::$channel) || !$test->passed() || self::$channel->hasMessage()) {
                break;
            }
        }
        if (Cycles::pending()) {
            // 子の終わりにデストラクタが動かないので、省いた回収を、最後に実行したテストの後に行う
            TestFunction::collectPending(self::$channel, 'collected');
        }
        self::$channel->send(['type' => 'done']);
        exit_now(0);
    }

    /**
     * 別のプロセスの記録が食い違ったか返ってこなかったことを本体に知らせ、何も実行せずに終了の指示を待つ。
     * `$problem` が null なら何もしない。
     *
     * @param array<string, mixed>|null $problem
     */
    public static function processAbort(?array $problem): void
    {
        if ($problem === null) {
            return;
        }
        self::$channel->send($problem);
        if (self::$forked) {
            // 子は終了の指示を受けない。本体は、子の返事から、止めるか決める
            exit_now(70);
        }
        while (self::$channel->receive()['type'] !== 'quit') {
        }
        exit(0);
    }

    /**
     * テスト(か試行)の終わりに見つけた、別のプロセスの記録の問題 `$problem` を扱う。mutant を有効にした子で
     * 記録が返ってこなかったなら、mutant がプロセスを止めたのかもしれないので、そのほかに失敗が無かったか
     * (`passed`)を付けて本体に知らせたうえで、そのテストを失敗にして終わる(本体が mutant なしで確かめる)。
     * PBT では、その試行で終わる。それ以外は `processAbort()`。
     *
     * @param array<string, mixed>|null $problem
     * @param array<string, mixed> $outcome
     */
    public static function processEnd(?array $problem, array &$outcome): void
    {
        if ($problem !== null && self::$forked && $problem['problem'] === 'missing' && Processes::$mutant > 0) {
            self::$channel->send($problem + ['passed' => $outcome['failures'] === []]);
            // 本体は、先に送った知らせから、このテストの失敗を判定に使うか決める(`crash` は本体だけが作る種別)
            $outcome['failures'][] = [
                'kind' => 'harness',
                'message' => 'No data returned by another process (the mutant may have stopped it)',
            ];
            return;
        }
        self::processAbort($problem);
    }

    /** 終わったテストの、別のプロセスの記録を待ち始めることを本体に知らせる(`record_wait`)。 */
    public static function recordWait(): void
    {
        self::$channel->send(['type' => 'record_wait']);
    }

    /** `recordWait()` の後に、`$nanoseconds` だけ待ち終えたことを本体に知らせる(`record_waited`)。 */
    public static function recordWaited(int $nanoseconds): void
    {
        self::$channel->send(['type' => 'record_waited', 'ns' => $nanoseconds]);
    }

    /** 計装済みのコードを実行できなくなったことを本体に知らせ、何も実行せずに終了の指示を待つ。 */
    private static function coverageAbort(string $message): never
    {
        self::$channel->send(['type' => 'coverage_unavailable', 'message' => $message]);
        while (self::$channel->receive()['type'] !== 'quit') {
        }
        exit(0);
    }

    public static function fileFailed(\Throwable $error): void
    {
        self::$loading = false;
        $note = '';
        if (!self::$loadingBootstrap) {
            Cycles::forget($error);
            $note = Cycles::outsideEnd();
        }
        $load = Runtime::exceptionFailure('load', $error);
        if ($note === '') {
            self::$channel->send(['type' => 'load_failed', 'failure' => $load]);
            return;
        }
        $load['message'] .= $note;
        // 読み込みの間に省いた回収が動いた。前のテストのデストラクタが読み込みを止めたのかもしれないので、
        // その失敗を本体に渡す(本体は、このワーカーの前の結果に足し、新しいワーカーで読み込み直す)
        $failure = Runtime::exceptionFailure('cleanup', $error);
        // 読み込んだファイルは呼び出しの履歴に出る。説明には、出力の形にしていない絶対パスを書かない
        $failure['message'] = "Exception while loading the next test file: {$failure['message']}{$note}";
        self::$channel->send([
            'type' => 'load_failed',
            'failure' => $load,
            'failures' => [...Cycles::takeSunk(), $failure],
        ]);
    }
}
