# 別のプロセスのカバレッジ

テストが起動した、またはテストが呼んだ、php ワーカーの外の php のプロセスで通った行と分岐の側を、そのテストの記録に入れる仕様。
`ptest run` の [`--coverage`](coverage.md) と [`--affected`](affected.md)、[`ptest mutate`](mutation.md)、[`ptest fuzz`](fuzz.md) で同じ仕組みを使う。

用語は [CONTEXT.md](../../CONTEXT.md) に定義がある。この文書で「別のプロセス」と書くときは、php ワーカーと [`#[Isolated]`](test-run.md#テスト間の状態) のテストのプロセス、`ptest mutate` の親と子のどれでもない php のプロセスを指す。「計装する実行」は、`--coverage` か `--affected` を付けた `ptest run`、`ptest mutate`、`ptest fuzz` を指す。

## 対象にするプロセス

次の3つの形を対象にする。

| 形 | 例 | つなぎ方 |
|---|---|---|
| 同じマシンの子プロセス | テストが `proc_open`、`exec` で起動する `php bin/tool.php` | 起動する php のコマンドラインに `\Ptest\php_args()` の値を付ける |
| 1回だけ動く CLI | テストが起動する `docker compose exec api php -r ...` | コンテナの中の php のコマンドラインに `\Ptest\php_args('api')` の値を付ける |
| 常駐のサーバー(`php -S`、php-fpm) | 利用者が先に起動しておく、またはテストや準備ファイルが起動する、Docker の中や同じマシンの `php -S` と php-fpm | サーバーの php に拡張の設定を付けて起動し([サーバーの起動](#サーバーの起動))、テストはリクエストに `\Ptest\process_headers()` の値を付ける |

- 別のプロセスに拡張の設定を渡すのは、テストと利用者である。本体は、テストが起動する php に設定を自動では引き継がせない([読み込ませる条件](extension.md#読み込ませる条件))。値を付けなかったプロセスは、今までどおり、計装されないコードを実行し、その行はどのテストにも入らない。
- 常駐の CLI ワーカー(キューのジョブを処理し続ける `php bin/app worker` など)は対象にしない。CLI のプロセスには、プロセスの始めと終わりのほかに、ジョブの区切りを拡張が知る手段が無い。
- `php_args()` は、1回だけ動いて終わるプロセスのためのものである。テストや準備ファイルが自分で起動する常駐のサーバーも、ほかのサーバーと同じく `[[containers]]` に書いて[拡張の設定を付けて起動し](#サーバーの起動)、リクエストごとに `process_headers()` の値を付ける。
- Web 用の実行方法のうち、対象は `php -S` と php-fpm である。php-cgi、Apache の mod_php などは対象にしない([拡張の作らないもの](extension.md#作らないもの))。php-fpm の前に置く Web サーバー(nginx など)は問わない。

ロジックは、テストから同じプロセスで呼んで確かめる方が速く、[`ptest mutate`](#ptest-mutate) での制約も無い。別のプロセス越しのテストは、そこでしか動かないコード(HTTP のルーティング、サーバーの起動時の処理、`php -r` で動かすスクリプトなど)のための道である。ptest は、どちらで書くかを強制しない。この案内は[使い方のスキル](usage-skill.md#扱う範囲)が書く。

## つなぎ方

### テストが付ける値

ライブラリの2つの関数が、別のプロセスに渡す値を返す。形は[テストの書き方](test-writing.md#別のプロセスに渡す値)にある。

- `\Ptest\php_args(?string $container = null)` は、php のコマンドラインに付ける引数を返す。引数なしなら、同じマシンで起動する php 用で、記録は予約した名前のディレクトリ `.ptest/share/_local/` に書き出す。拡張の読み込みの指定は、php ワーカーと同じ決まりで付ける(本体がワーカーに読み込みの指定を足さない場合、つまり利用者の php の設定で拡張を読み込んでいる場合は付けない。[読み込ませる条件](extension.md#読み込ませる条件))。名前を渡すと、[設定](config.md#containers)の `[[containers]]` のその名前のコンテナの中で起動する php 用で、`-d extension=<share>/ptest.so` を必ず付ける。そのため、そのコンテナのイメージの php の設定で ptest の拡張を読み込んでいないことを前提にする(読み込んでいると、php が2回の読み込みの warning を出す)。
- `\Ptest\process_headers()` は、常駐のサーバーへのリクエストに付ける HTTP のヘッダーを返す。
- どちらも、呼んだテスト(PBT のテストでは呼んだ試行)を示す値と、`ptest mutate` では有効な mutant を示す値を含む。中身の形は定めない。
- 計装する実行では、呼ぶたびに新しい ID を発行して値に含める。ID は、実行、プロセス、fork をまたいで重ならない。発行した ID ごとに記録が返ることを確かめる([記録が返ってこないとき](#記録が返ってこないとき))。そのため、テストは、リクエスト1つ(起動するプロセス1つ)ごとに、送る直前に1回呼ぶ。呼んだのに値を送らないと、記録が返ってこなかったとして実行が止まる。
- 1つの ID で記録が複数返っても(リダイレクトや再送で同じヘッダーが何回も届いた、値を付けたプロセスが子を fork した、など)、それらを1つにまとめる。記録は1つ返れば足りる。
- テストの外(準備ファイル、テストファイルの読み込み、`#[CasesFrom]` の関数)で発行した ID の記録は、どのテストにも入れず、準備ファイルの読み込み中か、そのテストファイルの読み込み中に通った行として扱う([保存](coverage.md#保存)、[テストの選び方](affected.md#テストの選び方))。
- [計装しない実行](#計装しない実行)では、どちらも空の配列を返す。テストは、実行の種類で書き方を分けなくてよい。
- `[[containers]]` に無い名前を `php_args()` に渡すと、計装するかどうかに関わらず、例外を投げる。そのテストは失敗になる。

```php
// 同じマシンの子プロセス
proc_open([PHP_BINARY, ...\Ptest\php_args(), 'bin/tool.php'], $spec, $pipes);
// コンテナの中の 1 回だけの CLI
proc_open(['docker', 'compose', 'exec', '-T', 'api', 'php', ...\Ptest\php_args('api'), '-r', $code], $spec, $pipes);
// 常駐のサーバーへのリクエスト
$response = $client->get('/orders', ['headers' => \Ptest\process_headers()]);
```

### サーバーの起動

この節は利用者が管理する常駐サーバーを扱う。利用者が拡張を読み込ませて起動し、停止する。
[ブラウザテスト専用のサーバー](browser.md#通信と計装)は ptest が管理し、利用者による `[[containers]]` の設定やヘッダーの付与を必要としない。

```yaml
api:
  command: php -d extension=/ptest/ptest.so -d ptest.share=/ptest/api -S 0.0.0.0:8080 public/index.php
  volumes: [ "./.ptest/share:/ptest" ]
```

php-fpm では、同じ2つの設定を `php-fpm` のコマンドラインに付ける。

```yaml
web:
  command: php-fpm -d extension=/ptest/ptest.so -d ptest.share=/ptest/web
  volumes: [ "./.ptest/share:/ptest" ]
```

- `ptest.share` には、プロジェクトの [`.ptest/share/`](config.md#ptest-が作るファイル) の下の、そのサーバーの名前のディレクトリを、サーバーから見えるパスで渡す。`[[containers]]` の `share` に、その名前を足したものである。
- コンテナの php 用の拡張は、そのコンテナの中で [`ptest setup --output`](install.md#ptest-setup) を実行してビルドし、`.ptest/share/ptest.so` に置く。
- サーバーは一度起動すれば、どの計装する実行でも、拡張がリクエストの始めにその実行の計装に[読み直す](extension.md#別のプロセスでの動き)。ソースを変えても、`ptest run --coverage` と `ptest mutate` を交互に実行しても、起動し直さなくてよい。
- 同じマシンで動かす `php -S` も、`[[containers]]` に書いて同じように起動する(`paths` は書かない)。
- php-fpm では、2つの設定を php の設定ファイル(conf.d の ini)に書いても動く。その場合は同じコンテナの CLI の php にも効くので、そのコンテナに `php_args()` の値を付けると、拡張を2回読み込む warning が出る。プールの設定(`php_admin_value` など)に書いた `ptest.share` は効かない。拡張が設定を読むのは php-fpm の起動時で、プールの設定が効くのはその後だからである。
- php-fpm のプールの種類(`static`、`dynamic`、`ondemand`)と `pm.max_requests` には、条件を付けない。`ptest mutate` だけは、[プロセスの数](#ptest-mutate)を確かめる。
- ptest が php-fpm を起動する形は無い。[ブラウザテスト専用のサーバー](browser.md#通信と計装)は `php -S` のままである。
- `.ptest/share/<名前>/` は、計装する実行の始めにホストの本体が作る。コンテナの中の利用者がそこに書き込めるようにするのは、利用者と[入れるスキル](install.md#スキル)の役目である。

### パスの対応

- 拡張は、ファイルの実体のパスで対応表を引く。コンテナの中のパスがホストと違う場合は、`[[containers]]` の `paths` に対応を書く。
- 本体は、計装する実行のたびに、`paths` の対応でパスを書き換えた対応表と計装済みコードを、そのコンテナの名前のディレクトリ(`.ptest/share/<名前>/`)に作る。コンテナは、その対応表と計装済みコードを `share` のパスで読む。
- `paths` の対応に当たらない計装の対象のファイルは、そのコンテナでは差し替えない。当たるファイルが1つも無くても、本体は空の対応表を作る(拡張は何も差し替えず、値の付いたリクエストの書き出しだけを残す)。
- 記録の中のファイルは、本体がホストのパスに戻して振り分ける。出力と[保存](coverage.md#保存)に、コンテナの中のパスは出ない。

## 記録の振り分け

- 別のプロセスの拡張は、通った行、進んだ分岐の側、`ptest mutate` では実行した演算子([条件の mutant](mutation.md#条件の-mutant)では条件)と回数を、リクエスト1つ(子プロセスと1回だけの CLI ではプロセス1つ)ごとに、`ptest.share` の下に書き出す。書き出しには、値を付けたテストを示す値が入る。
- 拡張は、書き出しを別の名前で最後まで書いてから、本体が読む名前に変える。途中までしか書けなかった書き出しを、本体は読まない。
- テストを実行したプロセス(php ワーカー、`#[Isolated]` のテストのプロセス、`ptest mutate` の子)は、テスト1件が終わった後に、そのテストを示す書き出しを集めて、そのテストの記録に足す。テストのコードで足す必要は無い。PBT のテストと `ptest fuzz` では、試行ごとに(縮小の候補を試す実行も試行と同じに)集めて、その試行の記録に足す。
- 足した記録は、php ワーカーの中で通った分と区別しない。[保存](coverage.md#保存)、[集計](coverage-report.md#集計)、[`--affected` の選び方](affected.md#テストの選び方)、[mutant のテスト](mutation.md#mutant-の実行)、[fuzz の探索](fuzz.md#入力の探索と保存)は、どれも足した後の記録を使う。
- 常駐のサーバーは、応答を返した後に動いた行(php-fpm の `fastcgi_finish_request()` の後の処理など)も、そのリクエストの記録に入れる。書き出すのは、リクエストの処理が全て終わったときである。php の実行時間の上限、fatal error、`exit()` で終わったリクエストも、終わりに書き出す。
- 値の付いたリクエスト(またはプロセス)は、計装の対象の行を1行も通らなくても、その ID の書き出しを残す。
- テストを示す値の無いリクエストは、何も書き出さず、mutant を有効にしない。前のリクエストの mutant は残らない。
- テストが終わって集めた後に書き終えた分(テストが待たずに終わった非同期のリクエストなど)は、どのテストにも入れない。[待つ時間](#記録が返ってこないとき)を過ぎても書き出しが無ければ、[記録が返ってこない](#記録が返ってこないとき)ことになる。
- タイムアウトか異常終了で終わったテスト(と試行)は、記録を集めず、ID も確かめない。その ID の記録が後から届いても捨てる。[保存](coverage.md#保存)と同じく、最後まで実行されていないテストだからである。
- 計装する実行は、始めに `.ptest/share/` の下の前の実行の書き出しと、書き込みの失敗を示す[目印のファイル](#記録が返ってこないとき)を消す。
- 複数の php ワーカーが同時に同じサーバーにリクエストを送っても、記録はリクエストごとに、値を付けたテストに振り分ける。

## 計装の食い違い

別のプロセスの記録が、今回の実行の計装と違う計装で書かれていたら(対応表を読み直せない古い拡張のサーバー、拡張のバージョンが本体と違うコンテナなど)、本体は[実行の中止](test-run.md#実行の中止)にする。黙って記録を捨てると、誤った割合と誤った `--affected` の選び方になり、注意を出しても読み飛ばされるためである。

- 書き出しには、どの対応表で書いたかを示す識別子と、拡張のバージョンを付ける。本体は、それを今回の実行のものと比べる。
- エラーには、どのコンテナ(`[[containers]]` の名前。同じマシンの子プロセスならそのこと)の記録か、と直し方(そのプロセスの php に今の ptest の拡張と `ptest.share` を付けて起動し直すこと。拡張のバージョンが違えば、そのコンテナの中で [`ptest setup --output`](install.md#ptest-setup) を実行して拡張を置き直すこと)を書く。JSONL の `kind` は `"process"` である。終了コードは 2 である。文面は定めない。
- 食い違いを見つけたテストは、結果を出さず、そのテストの前回までの保存したカバレッジは残す(計装済みコードを読めなかったことを見つけたテストと同じ。[保存](coverage.md#保存))。

```text
error[process]: Data from PHP in container api does not match the current instrumentation. Restart PHP with the current ptest extension and ptest.share. If the extension version differs, run ptest setup --output .ptest/share/ptest.so inside the container (or ptest setup for a local server such as php -S), replace the extension and restart PHP or the server.
```

## 記録が返ってこないとき

テストを実行したプロセスは、テスト1件(PBT のテストと `ptest fuzz` では試行1つ)が終わって記録を集めるとき、その間に `php_args()` と `process_headers()` が発行した ID のうち、書き出しの無いものがあれば、下の時間まで待ち、それでも無ければ、記録が返ってこなかったとする。拡張を読み込まずに起動したサーバー、`ptest.share` を付けずに起動したサーバー、途中で落ちたサーバー、関数を呼んだのに値を付けずに起動したプロセスのどれも、これで見つかる。

- 常駐のサーバーは応答を返した後に書き出すので、テストが応答を受け取った時点では、書き出しがまだ無いことがある。書き出しの無い ID があれば、揃うまで、[設定](config.md#設定の項目)の `record_wait`(秒。既定値は 1)を上限に待つ。揃えばすぐに進む。上限を過ぎても無ければ、記録が返ってこなかったとする。
- `record_wait` は、`php -S` と php-fpm のどちらのサーバーにも、子プロセスと1回だけの CLI にも、同じく効く。`[[containers]]` ごとには分けない。応答を返した後に 1 秒を超えて動く処理があるアプリでは、その時間より長くする。
- 待ち始めた後は、待つ間にテストの上限時間(設定の `timeout` と、`ptest mutate` の mutant のテスト1件の[上限時間](mutation.md#タイムアウト))を過ぎても、タイムアウトにしない。待った時間は、テストの時間には入る。`ptest mutate` が上限時間の元にする[通過記録を取る実行で測った時間](mutation.md#タイムアウト)にも入る。

- `ptest run`(`--coverage` か `--affected`)と `ptest fuzz` では、[実行の中止](test-run.md#実行の中止)にする。`ptest mutate` では、通過記録を取る実行の中なら[mutation の実行の中止](mutation.md#実行の中止)にし、mutant の実行の中なら下の [ptest mutate](#ptest-mutate) のとおり、mutant なしで確かめてから決める。JSONL の `kind` は `"process"`、終了コードは 2 である。黙って続けると、そのプロセスで通った行が抜けた割合、選び方、探索、判定になるためである。
- エラーには、どのコンテナ(または同じマシンのプロセス)か、どのテストか、直し方(そのサーバーかプロセスが ptest の拡張と `ptest.share` を付けて動いているかを確かめること。php-fpm では、`ptest.share` をプールの設定にだけ書いていないか、プールの実行ユーザーが共有のディレクトリに書き込めるかを確かめること。応答を返した後も処理が続くアプリでは `record_wait` を延ばすこと)を書く。文面は定めない。
- 拡張が記録の書き込みに失敗したとき(空き容量が無いなど)は、拡張が、失敗を示す目印のファイルを `ptest.share` の下に置く。途中までしか書けなかった書き出しは[読まない](#記録の振り分け)ので、記録が返ってこなかったことになる。目印は、書き込みに失敗したリクエスト(またはプロセス)の ID に結び付ける。本体は、記録が返ってこなかった ID の目印があれば、書き込みに失敗したことを原因としてエラーに書く。別の ID の目印(別のリクエストやテストが残したもの)は、原因として書かない。php のログは、php-fpm の設定によってはどこにも出ないので、この案内には使わない。目印のファイルも置けないとき(ディレクトリに書き込めないなど)は、上の直し方だけを書く。
- 見つけたテストは、結果を出さず、そのテストの前回までの保存したカバレッジは残す。
- テストの外(準備ファイル、テストファイルの読み込み、`#[CasesFrom]` の関数)で発行した ID は確かめない。
- 本体には、テストが値を実際に送ったかは分からない。関数を呼んだのに送らなかったテストは、記録が返ってこなかったとして止まる。これを避ける手段は設けない。関数は、送る直前に、1つのリクエストかプロセスにつき1回呼ぶ。

```text
error[process]: No data returned by the server on api receiving a request with process_headers(). Check that the server or process uses the ptest extension and ptest.share (with php-fpm, pass both with php-fpm -d, not in the pool configuration, and let the pool user write to the share). Restart it and retry. If the application keeps working after it responds, raise record_wait in ptest.toml. Call php_args() or process_headers() exactly once immediately before each process or request. Running test: Shop\route_test.
```

## ptest mutate

`ptest mutate` は、別のプロセスで動くコードの mutant も試す。

- `php_args()` と `process_headers()` の値は、子の中のテストでは、その子で有効な mutant を含む。別のプロセスの拡張は、その mutant を、そのリクエスト(またはプロセス)の間だけ有効にする。
- 別のプロセスが実行した演算子(条件の mutant では条件)と回数は、[通過記録を取る実行](mutation.md#通過記録を取る実行)の演算子の記録と、[子の中で演算子を実行した回数](mutation.md#子の中で演算子を実行しなかったテスト)に足す。
- 有効な mutant のあるリクエストと、有効な mutant を含む `php_args()` の値で起動したプロセスには、その mutant のテスト1件の[上限時間](mutation.md#タイムアウト)を、php の実行時間の上限(`max_execution_time` と同じ仕組み)として掛ける。秒に切り上げ、1 秒より短くはしない。止まらなくなった mutant のリクエストが、サーバーのプロセスを長く使い続けないようにするためである。
- この上限は php 自身のもので、スレッド非対応の PHP(NTS)では CPU を使った時間で、スレッド対応の PHP(ZTS)では実時間で数える(Linux の場合)。NTS では、I/O を待つ間や `sleep` の間は数えないので、そこで止まった mutant のリクエストは、この上限では止まらない。
- 通過記録を取る実行で、ある常駐のサーバーの記録に対象の mutant の演算子が入っていて、その書き出しがプロセスの数が 2 未満であることを示したら(php-fpm の `static` のプールには、次の項目の例外がある)、本体は mutant を1件も実行せずに止め(`isolate_files` が `true` のときは、[そのテストファイルの mutant を実行せずに](mutation.md#テストファイルごとに進める実行)止める)、プロセスを2つ以上にして起動し直すよう案内する。プロセスの数は、`php -S` では `PHP_CLI_SERVER_WORKERS` の値、php-fpm ではそのリクエストを受けたときにそのプールで起動しているプロセスの数(リクエストを処理中かどうかを問わない)である。php-fpm で `fpm_get_status()` を使えないか、その結果にプロセスの一覧が無いときは、プロセスの数を 1 として扱う。プロセスが1つだと、止まらなくなった mutant 1件がそのプロセスを使い続け、以後の mutant が誤って survived になる。対象の mutant の演算子を1つも実行しなかったサーバーは、mutant がそこで有効にならないので、プロセスの数を確かめない。プロセスの数は書き出しで分かるので、見つけるのは通過記録を取る実行の中である。
- php-fpm では、プロセスの数がリクエストごとに変わる。対象の mutant の演算子を実行したリクエストの書き出しのうち、1つでも 2 未満を示したら止める。例外は `static` のプールで、2 未満を示しても、`fpm_get_status()` の `max-active-processes`(そのプールで同時に処理中だったプロセスの数の最大)が 2 以上なら止めない。`pm.max_requests` でプロセスが入れ替わる瞬間には、2つ以上で動かしているプールでも 1 と読めることがあり、`static` ではそれ以外にプロセスの数が減らないためである。`dynamic` と `ondemand` は例外にしないので、入れ替わりの瞬間に 1 と読めて止まることがある。プールの種類か `max-active-processes` を読めないときは、例外にせず止める。プールの上限(`pm.max_children`)は拡張から読めないので、使わない。そのため、上限が 2 以上のプールでも、リクエストを受けたときに1つしか起動していなければ止まる(`pm.start_servers = 1` の `dynamic`、`ondemand`)。案内には、`pm = static` にするか、`dynamic` で `pm.start_servers` を 2 以上にする方法を書く。
- 通過記録を取る実行の中で[記録が返ってこなかった](#記録が返ってこないとき)ら(mutant は無効なので、サーバーやプロセスの側の問題である。`isolate_files` が `true` のときは、[前のテストファイルの mutant が残した状態](mutation.md#テストファイルごとに進める実行)のこともある)、本体は `ptest mutate` を止める。
- mutant の実行の中で記録が返ってこなかったら、そのテストを、子の中での失敗と同じく、[mutant なしで実行](mutation.md#mutant-なしでの実行)する。そこで記録が返り、テストが成功したら、mutant を有効にしたときのテストの結果で決める。
  - テストが成功していたら、そのテストを、その mutant を killed にする理由にせず、その mutant の残りのテストを続ける。他のテストで killed にならなければ、その mutant は [`no_record`](mutation.md#mutant-の状態) である。このテストはその mutant を見つけていない。応答を返した後の処理が上の実行時間の上限で打ち切られて、記録が `record_wait` に間に合わなかっただけのことがあり、mutant がプロセスを止めた場合と区別できない。
  - テストが失敗していたら、その mutant は killed である(`killed_kind` は[mutant なしでの実行](mutation.md#mutant-なしでの実行)で決まる)。
- mutant なしでも記録が返ってこなければ、サーバーかプロセスが止まったままなので、本体は `ptest mutate` を止める。その mutant を killed にも survived にもしない。サーバーが落ちたままだと、以後の mutant が全て誤った判定になるためである。mutant なしで記録は返ったがテストが失敗したときは、[2回目に失敗するテスト](mutation.md#mutant-なしでの実行)の決まりに従う。
- 止める場合は、[mutation の実行の中止](mutation.md#実行の中止)として扱う。JSONL の `kind` は `"process"`、終了コードは 2 で、集計を出さない。それまでに出した mutant の行は、取り消さない。文面は定めない。

```text
error[process]: Single-process server: php -S in container api. Aborted before running mutants because a hanging mutant could block subsequent results. Restart with PHP_CLI_SERVER_WORKERS set to at least 2.
error[process]: Single-process server: php-fpm in container web. Aborted before running mutants because a hanging mutant could block subsequent results. Use pm = static with pm.max_children of at least 2, or pm = dynamic with pm.start_servers of at least 2, and restart php-fpm.
```

## ptest fuzz

`ptest fuzz` は、試行の中で別のプロセスで通った行を、その試行の記録に足して、[新しい行を通ったか](fuzz.md#入力の探索と保存)の判定に使う。サーバー越しの試行は、同じプロセスで呼ぶ試行より1回ごとに遅い。

## 計装しない実行

- `--coverage` も `--affected` も付けない `ptest run` と、`ptest list`、`ptest coverage` では、`php_args()` と `process_headers()` は空の配列を返す。
- 本体は、計装する実行の間だけ、`.ptest/share/<名前>/` に対応表を置き、実行の終わり(実行の中止を含む)に消す。中止などで残った対応表は、次の計装する実行が始めに消す。計装しない実行は、`.ptest/share/` に一切触らない。
- 1つのプロジェクトで同時に動ける計装する実行は1つだけである。計装する実行は、実行の間 `.ptest/share/` のロックを持つ。ロックを持てなかった計装する実行は、[実行前のエラー](test-run.md#実行前のエラー)で終わる。別のプロセスの拡張は、どのコマンドの対応表かを区別できないためである。
- 対応表が無いと、別のプロセスの拡張は何もしない。元のコードがそのまま実行され、何も書き出さない。対応表が消えたときは、差し替えていたファイルを OPcache からも消して、元のコードに戻す。

## 作らないもの

- 常駐の CLI ワーカーの記録
- テストが起動する php に、拡張の設定を自動で引き継がせること
- 本体が常駐のサーバーを起動、停止、起動し直すこと
- 同じプロセスで呼ぶテストの書き方の強制
- 値を付けずに起動されたプロセスや、値を付けずに送られたリクエストを見つけて知らせること
- php-cgi と Apache の mod_php への対応
- ブラウザテスト専用のサーバーを php-fpm にすること
- 計装の対象のファイルを、リクエストごとにコンパイルし直さない仕組み([別のプロセスのコードから見える違い](extension.md#別のプロセスでの動き))

## 見送った案

| 案 | 見送った理由 |
|---|---|
| 常駐の CLI ワーカーも対象にする | ジョブの区切りを拡張に知らせる仕組みを、試作で確かめられていない。区切りには、利用者のワーカーのコードを変えてもらう必要がある |
| 計装の食い違いでは、その記録だけ捨てて、注意を出して続ける | 注意を読み飛ばすと気づけない |
| 拡張の設定を、環境変数などで、テストが起動する全ての php に自動で引き継がせる | 試作で `PHP_INI_SCAN_DIR` で渡すと、php の設定の読み込み先が変わり、Xdebug と PCOV が読み込まれなくなった。Docker の中へは環境変数が届かないので、結局テストの側の手当てが要る |
| 拡張は起動時の対応表だけを使い、計装が変わったら利用者がサーバーを起動し直す | サービスを `ptest run` の前に起動するプロジェクトで、起動の順番を変える必要がある。試作で、リクエストの始めの読み直しと OPcache からの消去で、起動し直したサーバーと同じ割合になった。読み直しだけでは、ファイルを足したときに OPcache が古い計装のコンパイル結果を使い続けた |
| コンテナの中でも、プロジェクトをホストと同じパスにマウントしてもらう | vendor をイメージの中に持つプロジェクトでは、アプリ全体を置き直す必要がある |
| `ptest mutate` で、プロセスが1つのサーバーには注意だけ出して続ける | 試作で、止まらなくなる mutant 1件のために、10件が誤って survived になった |
| プロセスの数を、全ての常駐のサーバーで確かめる | 対象の mutant が有効にならないサーバーでは、止まらなくなる mutant が起きない。そこでプロセスを増やすよう求めると、関係の無い設定の変更を強いる |
| 記録が返らない mutant を、確かめずに killed にして続ける | サーバーが落ちたままだと、以後の mutant が全て誤って killed になる |
| mutant の実行の中で記録が返らなければ、mutant なしで確かめずに、いつも `ptest mutate` を止める | サーバーを落とす mutant(fatal error、`exit()` など)があるたびに、毎回そこで止まり、mutate が最後まで終わらない。mutant なしで記録が返るなら、止まったのは mutant のせいと分かる |
| php-cgi も対象に足す | 動くかを確かめていない。求められてもいない |
| 記録を待つ時間を 1 秒に固定したままにする | 応答を返した後に 1 秒を超えて動く処理があるリクエストを送るテストが、計装する実行を毎回止める(試作で、1.1 秒以上の処理で 5 回中 5 回) |
| 応答を返した時点で記録を区切る | 応答の後に動いた行が全て記録から失われる(試作で確認した) |
| 記録を待つ時間を `[[containers]]` ごとに決める | 待つのはテストの側で、1件のテストが複数のサーバーに送った分をまとめて待つ |
| php-fpm では、`static` のプールでだけプロセスの数を確かめる | 上限が 1 の `dynamic` と `ondemand` が通る。試作で、CPU を使わずに 10 秒以上止まる mutant があると、killed のはずの mutant が 31 件中 6〜15 件 survived になった |
| php-fpm では、プロセスの数を確かめない | 上限が 1 のプールが全て通り、同じ誤った判定が出る |
| php-fpm では、プールの種類を問わず `max-active-processes` で判定する | 一度 2 つになって、今は 1 つしか動いていない `dynamic` も通る。その状態での mutant の判定は確かめていない |
| `pm.max_requests` で 1 と読めることには、案内だけを足す | プロセス 2 つで `pm.max_requests` を使う構成が、設定を変えるまで止まり続ける |
| プロセスの数が 1 と読めたら、少し待って読み直す | 止めなければならない、`pm.start_servers = 1` の `dynamic` のプールが、読み直しの間に 2 つに増えた(実測で、200 ミリ秒の間読み直すと 160 回中 34 回) |
| mutant が有効な間は、記録を mutant の上限時間に余裕を足した時間まで待つ | 同じコンテナの CPU に負荷を掛けた NTS の PHP 8.5 で、記録が上限時間の最大 4.9 倍まで遅れた(実測)。固定の余裕では足りない |
| テストは成功したが記録が返らなかった mutant を、killed(`crash`)に数える | `record_wait` が既定の 1 秒だと、上限時間が 2 秒以上で打ち切られる mutant が毎回 killed になり(実測)、テストが見つけた数が実際より多く出る |
| php-fpm のサーバーは `ptest mutate` の対象にしない | php-fpm 越しにしか動かないコードを確かめられなくなる。試作で、数を確かめれば、プロセス 8 つの `php -S` と同じ判定になった |
| php-fpm を対象に足すときに、計装する実行を速くする対応も入れる | 試作で、同じアプリでの時間は `php -S` の 1.0〜1.2 倍で、php-fpm に固有の遅さはほぼ無かった。対象に足すことと切り離せる |
| 記録が返ってこないことを、`ptest mutate` でだけ、通過記録を取る実行と比べて見つける | 比べる形では、mutant がリクエストを送らない側に分岐を変えた正しい survived をエラーにし得る。`ptest run` と `ptest fuzz` では比べる基準が無く、拡張の無いサーバーに気づけない |

## 任せたこと

| 内容 | 理由 |
|---|---|
| `php_args()` と `process_headers()` の値の中身、ID の作り方(実行の ID、プロセスの ID、番号を組み合わせる、など)、ヘッダーの名前、子プロセスへの mutant の伝え方 | [記録の振り分け](#記録の振り分け)と [ptest mutate](#ptest-mutate) が守られれば任せる。コンテナの中へは環境変数が届かないので、`php_args()` の値だけで伝わる形にする |
| 書き出しの形と置き方、対応表の識別子の作り方 | [計装の食い違い](#計装の食い違い)が見つけられれば任せる。試作では、拡張が計算した XXH64 が、本体が計算したものと一致した |
