<?php

declare(strict_types=1);

namespace Ptest {
    use Ptest\Internal\Processes;

    /**
     * 別のプロセスとして起動する php のコマンドラインに付ける引数。`$container` を渡すと、設定の `[[containers]]`
     * のその名前のコンテナの中で起動する php 用になる。計装する実行でなければ、空の配列を返す。起動する
     * プロセス1つごとに、起動の直前に1回呼ぶ。
     *
     * @return list<string>
     */
    function php_args(?string $container = null): array
    {
        return Processes::args($container);
    }

    /**
     * 常駐のサーバーへのリクエストに付ける HTTP のヘッダー(名前から値への連想配列)。計装する実行でなければ、
     * 空の配列を返す。リクエスト1つごとに、送る直前に1回呼ぶ。
     *
     * @return array<string, string>
     */
    function process_headers(): array
    {
        return Processes::headers();
    }
}

namespace Ptest\Internal {
    /**
     * 別のプロセス(docs/spec/processes.md)に渡す値の発行と、その記録の取り込み。
     *
     * 計装する実行では、値を作るたびに新しい ID(実行の ID、このプロセスの ID、このプロセスだけの乱数、番号)を
     * 発行する。別のプロセスの拡張は、ID ごとに、`.ptest/share/<名前>/<ID>.<pid>.<番号>.out` に記録を書き出す(形は ext/ptest.c の
     * ptest_write_out())。テストを実行したプロセスは、テスト1件の終わりに、その間に発行した ID の書き出しを
     * 読み、通過記録の置き場と演算子の記録に足して、読んだ書き出しを消す。
     */
    final class Processes
    {
        /** 値を付けた php とリクエストを示すヘッダーの名前。 */
        public const HEADER = 'X-Ptest';

        /**
         * 本体の初期化の指示の `processes`: `names`(`[[containers]]` の名前)と、計装する実行では `run`(実行の
         * ID)、`token`(`ptest mutate` の実行の合言葉。ほかの実行では null)、`host`(ホストの `.ptest/share`)、`shares`(名前ごとの、そのプロセスから見える `.ptest/share`)、
         * `extension`、`identifiers`(名前ごとの対応表の識別子)、`version`(求める拡張のバージョン)。
         *
         * 受け取ったまま持つ。中の配列を取り出して作り直すと、計装するかどうかで、テストから見える GC の根の数が
         * 変わる。
         *
         * @var array<string, mixed>
         */
        private static array $settings = ['names' => []];

        /** このプロセスで発行した ID の数。 */
        private static int $issued = 0;

        /**
         * ID に入れる、このプロセスだけの値と、それを作ったプロセスの ID。fork した子と、同じ PID で起動し直した
         * プロセスは、番号を受け継ぐか 0 から数え直すので、PID と番号だけでは ID が重なり得る。
         */
        private static string $instance = '';
        private static int $instancePid = 0;

        /** テスト(PBT では試行)の中か。 */
        private static bool $inTest = false;

        /**
         * テストの中で発行した ID と、値を渡した先(`php_args()` の名前、引数なしなら `_local`、`process_headers()`
         * なら空文字列)。
         *
         * @var array<string, string>
         */
        private static array $testIds = [];
        private static array $browserIds = [];

        /** @var array<string, string> テストの外で発行した ID と、値を渡した先。 */
        private static array $outsideIds = [];

        /**
         * テストの間に記録が返った、プロセス1つのサーバー(`isSingle()`)の、SAPI の名前(`cli-server` か `fpm-fcgi`)ごとの
         * `[[containers]]` の名前と、そこで実行した mutant の演算子の番号。
         *
         * @var array<string, array<string, list<int>>>
         */
        private static array $single = [];

        /** このプロセスが記録を待った時間の合計(ナノ秒)。本体に知らせた時間の合計と同じ。 */
        public static int $waited = 0;

        /** 子の中の有効な mutant と、そのテスト1件の上限時間(秒)。無ければ 0。 */
        public static int $mutant = 0;
        public static int $limit = 0;

        /** @param array<string, mixed> $settings 本体の初期化の指示の `processes` */
        public static function configure(array $settings): void
        {
            self::$settings = $settings;
        }

        /** @return list<string> */
        public static function args(?string $container): array
        {
            if ($container !== null && !in_array($container, self::$settings['names'], true)) {
                $names = self::$settings['names'] === [] ? 'none' : implode(', ', self::$settings['names']);
                throw new \InvalidArgumentException(
                    "Unknown container {$container} passed to php_args() (configured names: {$names}). Correct the name or add it to [[containers]] in ptest.toml."
                );
            }
            if (!isset(self::$settings['run'])) {
                return [];
            }
            $settings = self::$settings;
            $args = [];
            if ($container === null) {
                if ($settings['extension'] !== null) {
                    $args = ['-d', "extension={$settings['extension']}"];
                }
                $share = $settings['shares']['_local'] . '/_local';
            } else {
                $base = $settings['shares'][$container];
                $args = ['-d', "extension={$base}/ptest.so"];
                $share = "{$base}/{$container}";
            }
            return [...$args, '-d', "ptest.share={$share}", '-d', 'ptest.tag=' . self::tag($container ?? '_local')];
        }

        /** @return array<string, string> */
        public static function headers(): array
        {
            if (!isset(self::$settings['run'])) {
                return [];
            }
            // ヘッダーは誰でも送れるので、ptest mutate の対応表を読んだサーバーは、この実行の合言葉の無い値を捨てる
            return [self::HEADER => self::tag('', self::$settings['token'])];
        }

        public static function browserRun(): ?string
        {
            return self::$settings['run'] ?? null;
        }

        /** @param list<string> $ids */
        public static function browserRequests(array $ids): void
        {
            foreach ($ids as $id) {
                self::$testIds[$id] = '_local';
                self::$browserIds[$id] = true;
            }
        }

        /**
         * 新しい ID を発行し、別のプロセスに渡す値(ID、`$token` があれば `-` と合言葉、子の中なら有効な mutant と
         * 上限時間)にする。合言葉は、mutant と上限時間の後ろの欄にはしない。0.2.1 の拡張は、知らない欄のある値の
         * 記録を書き出さないので、拡張を置き直す案内を出せなくなる。
         */
        private static function tag(string $target, ?string $token = null): string
        {
            $pid = getmypid();
            if (self::$instancePid !== $pid) {
                self::$instancePid = $pid;
                // テストの乱数(mt_rand など)の列を変えない乱数
                self::$instance = bin2hex(random_bytes(6));
            }
            $id = self::$settings['run'] . '-' . $pid . '-' . self::$instance . '-' . ++self::$issued;
            if (self::$inTest) {
                self::$testIds[$id] = $target;
            } else {
                self::$outsideIds[$id] = $target;
            }
            $value = $token === null ? $id : "{$id}-{$token}";
            return self::$mutant > 0 ? "{$value}," . self::$mutant . ',' . self::$limit : $value;
        }

        /**
         * 前に呼んだ後に記録が返った、プロセス1つのサーバー(`$single`)。
         *
         * @return array<string, array<string, list<int>>>
         */
        public static function single(): array
        {
            $single = self::$single;
            self::$single = [];
            return $single;
        }

        /** テスト(PBT では試行)の始まり。 */
        public static function begin(): void
        {
            self::$inTest = true;
            self::$testIds = [];
            self::$browserIds = [];
        }

        /**
         * テスト(PBT では試行)の終わり。その間に発行した ID の記録を読んで、このプロセスの記録に足す。書き出しの
         * 無い ID があれば、揃うか設定の `record_wait` がたつまで読み直す(常駐のサーバーは、応答を送った後に書き出す)。
         *
         * @return array<string, mixed>|null 記録が食い違ったか返ってこなかったときの、本体に送る返事
         */
        public static function end(): ?array
        {
            self::$inTest = false;
            $ids = self::$testIds;
            self::$testIds = [];
            $found = self::collect($ids);
            if ($found['missing'] !== []) {
                // 本体は、待つ間をテストの上限時間に数えない
                $started = hrtime(true);
                Worker::recordWait();
                $until = microtime(true) + self::$settings['wait_ms'] / 1000;
                do {
                    usleep(10000);
                    $again = self::collect($found['missing']);
                    $found['missing'] = $again['missing'];
                    $found['mismatched'] = [...$found['mismatched'], ...$again['mismatched']];
                } while ($found['missing'] !== [] && microtime(true) < $until);
                $waited = hrtime(true) - $started;
                self::$waited += $waited;
                Worker::recordWaited($waited);
            }
            return self::problem($found);
        }

        /**
         * テストの外で発行した ID の記録を読んで、このプロセスの記録に足す。返ってこなくても確かめないが、食い違った
         * 記録があれば、本体に送る返事を返す。
         *
         * @return array<string, mixed>|null
         */
        public static function outside(): ?array
        {
            $ids = self::$outsideIds;
            self::$outsideIds = [];
            $found = self::collect($ids);
            $found['missing'] = [];
            return self::problem($found);
        }

        /**
         * 食い違い(先に報告する。直し方で、返ってこない方も直ることが多い)か、返ってこなかった ID の、本体に送る
         * 返事。どちらも無ければ null。
         *
         * @param array{missing: array<string, string>, mismatched: list<string>} $found
         * @return array<string, mixed>|null
         */
        private static function problem(array $found): ?array
        {
            if ($found['mismatched'] !== []) {
                return ['type' => 'process_problem', 'problem' => 'mismatch', 'names' => array_values(array_unique($found['mismatched']))];
            }
            if ($found['missing'] !== []) {
                [$missing, $unwritten] = self::unwritten($found['missing']);
                // ヘッダーからは送った先が分からないので、process_headers() の分は、受け得たサーバーを全て示す
                return [
                    'type' => 'process_problem',
                    'problem' => 'missing',
                    'names' => array_values(array_unique($missing)),
                    'unwritten' => array_values(array_unique($unwritten)),
                    'servers' => self::$settings['names'],
                ];
            }
            return null;
        }

        /**
         * 返ってこなかった ID を、拡張が書き込みの失敗の目印(`<ID>.<pid>.<番号>.unwritten`)を置いたものと、そうで
         * ないものに分ける。
         *
         * @param array<string, string> $ids ID と、値を渡した先
         * @return array{array<string, string>, list<string>} 目印の無い ID と渡した先、目印のあったディレクトリの名前
         */
        private static function unwritten(array $ids): array
        {
            $names = [];
            foreach (array_keys(self::$settings['identifiers']) as $name) {
                foreach (@scandir(self::$settings['host'] . "/{$name}", SCANDIR_SORT_NONE) ?: [] as $entry) {
                    if (str_ends_with($entry, '.unwritten')) {
                        $names[explode('.', $entry, 2)[0]][] = (string) $name;
                    }
                }
            }
            return [array_diff_key($ids, $names), array_merge(...array_values(array_intersect_key($names, $ids)))];
        }

        /**
         * @param array<string, string> $ids ID と、値を渡した先
         * @return array{missing: array<string, string>, mismatched: list<string>}
         */
        private static function collect(array $ids): array
        {
            $missing = [];
            $mismatched = [];
            // 発行していなければ、設定の配列に触らない(計装するかどうかで、GC の根の数を変えない)
            if ($ids === [] || !isset(self::$settings['run'])) {
                return ['missing' => $missing, 'mismatched' => $mismatched];
            }
            $settings = self::$settings;
            // パスと名前は、パターンにせずにそのまま使う([ や * を含むプロジェクトのパスでも見つける)
            $entries = [];
            foreach ($settings['identifiers'] as $name => $identifier) {
                $listed = @scandir("{$settings['host']}/{$name}", SCANDIR_SORT_NONE);
                $entries[$name] = $listed === false ? [] : $listed;
            }
            foreach ($ids as $id => $target) {
                $found = false;
                foreach ($settings['identifiers'] as $name => $identifier) {
                    foreach ($entries[$name] as $entry) {
                        // 書き出しの名前は `<ID>.<pid>.<番号>.out`(ID は . を含まない)。合言葉を確かめない古い拡張は、
                        // 合言葉の付いた値の全体を ID にする
                        $unchecked = str_starts_with($entry, "{$id}-");
                        if ((!$unchecked && !str_starts_with($entry, "{$id}.")) || !str_ends_with($entry, '.out')) {
                            continue;
                        }
                        $file = "{$settings['host']}/{$name}/{$entry}";
                        $record = self::read($file);
                        @unlink($file);
                        if ($record === null) {
                            continue;
                        }
                        $found = true;
                        // SAPI の名前が無いのは、それを書き出さない古い拡張の記録
                        if ($unchecked || $record['map'] !== $identifier || $record['version'] !== $settings['version'] || $record['sapi'] === '') {
                            $mismatched[] = (string) $name;
                            continue;
                        }
                        if (isset(self::$browserIds[$id])) {
                            self::browserReport($record['browser'], $record['path']);
                        }
                        self::absorb($record);
                        // プロセス1つのサーバーで mutant の演算子を実行したら、本体が止めるか決める
                        if ($record['operators'] !== [] && self::isSingle($record)) {
                            self::$single[$record['sapi']][(string) $name] = [...self::$single[$record['sapi']][(string) $name] ?? [], ...$record['operators']];
                        }
                    }
                }
                if (!$found) {
                    $missing[$id] = $target;
                }
            }
            return ['missing' => $missing, 'mismatched' => $mismatched];
        }

        /**
         * プロセス1つのサーバーの記録か(CLI のプロセスは 0)。php-fpm の `static` のプールは、`pm.max_requests` で
         * プロセスが入れ替わる瞬間に 1 と読めることがあるので、同時に2つ以上が処理中だったことがあれば、そうみなさない。
         * プールの種類か処理中の数を読めなかった記録には、その行が無い。
         *
         * @param array{workers: int, pool: string, active: int} $record
         */
        private static function isSingle(array $record): bool
        {
            return $record['workers'] === 1 && !($record['pool'] === 'static' && $record['active'] >= 2);
        }

        private static function browserReport(?string $reason, string $path): void
        {
            if ($reason === 'ok') {
                return;
            }
            if ($path === '' || !in_array($reason, ['wrapper', 'unreadable', 'mismatch'], true)) {
                Worker::processAbort(['type' => 'unrecoverable', 'message' => 'Missing browser instrumentation status. Rebuild the ptest extension.']);
            }
            $what = $reason === 'wrapper' ? 'wrapper' : "unavailable {$reason}";
            $line = "ptest-extension: {$what} " . strlen($path) . ":{$path}\n";
            if (fwrite(STDERR, $line) !== strlen($line) || $reason !== 'wrapper') {
                Worker::processAbort(['type' => 'unrecoverable', 'message' => "Cannot record browser coverage for {$path} ({$reason})"]);
            }
        }

        /**
         * 書き出し1つ。形が違えば null。`sapi` は、書き出さない古い拡張の記録では空。
         * `pool` と `active` は、それを読めた php-fpm の記録だけにある(無ければ空と 0)。
         *
         * @return array{map: string, version: string, sapi: string, workers: int, pool: string, active: int, operators: list<int>, executed: int, keys: string, browser: ?string, path: string}|null
         */
        private static function read(string $file): ?array
        {
            $text = @file_get_contents($file);
            if ($text === false || !str_starts_with($text, "ptest-out-1\n")) {
                return null;
            }
            $at = strpos($text, "\nkeys ");
            $end = $at === false ? false : strpos($text, "\n", $at + 1);
            if ($end === false) {
                return null;
            }
            $fields = [];
            foreach (explode("\n", substr($text, 12, $end - 12)) as $line) {
                [$key, $value] = explode(' ', $line, 2) + [1 => ''];
                $fields[$key] = $value;
            }
            foreach (['map', 'version', 'workers', 'operators', 'executed', 'keys'] as $key) {
                if (!isset($fields[$key])) {
                    return null;
                }
            }
            $keys = substr($text, $end + 1);
            $path = '';
            if (isset($fields['browser']) && $fields['browser'] !== 'ok') {
                $length = 4 * (int) $fields['keys'];
                $path = substr($keys, $length);
                $keys = substr($keys, 0, $length);
            }
            if (strlen($keys) !== 4 * (int) $fields['keys']) {
                return null;
            }
            return [
                'map' => $fields['map'],
                'version' => $fields['version'],
                'sapi' => $fields['sapi'] ?? '',
                'workers' => (int) $fields['workers'],
                'pool' => $fields['pool'] ?? '',
                'active' => (int) ($fields['active'] ?? 0),
                'operators' => $fields['operators'] === '' ? [] : array_map('intval', explode(',', $fields['operators'])),
                'executed' => (int) $fields['executed'],
                'keys' => $keys,
                'browser' => $fields['browser'] ?? null,
                'path' => $path,
            ];
        }

        /** @param array{operators: list<int>, executed: int, keys: string} $record */
        private static function absorb(array $record): void
        {
            if (!class_exists(Coverage::class, false)) {
                return;
            }
            $length = strlen(Coverage::$hits);
            $keys = $record['keys'];
            for ($at = 0, $end = strlen($keys); $at < $end; $at += 4) {
                $key = unpack('V', $keys, $at)[1];
                if ($key < $length) {
                    // 置き場はプロパティのまま1つずつ書く(写すと、ptest mutate のファイルの置き場との対応が切れる)
                    Coverage::$hits[$key] = '1';
                }
            }
            Coverage::absorb($record['operators'], $record['executed']);
        }
    }
}
