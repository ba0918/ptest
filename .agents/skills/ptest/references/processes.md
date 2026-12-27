# 別のプロセス越しのテスト

テストが起動する php の子プロセスや、テストがリクエストを送る `php -S` や php-fpm のサーバーで動くコードを、カバレッジ、`--affected`、`ptest mutate`、`ptest fuzz` に入れる方法。
ここで「別のプロセス」は、ptest が起動する php ワーカー(と `#[Isolated]` のテストのプロセス、`ptest mutate` の親と子)のどれでもない php のプロセスを指す。

## 同じプロセスで呼ぶのが基本

ロジックは、テストから関数やメソッドを直接呼んで確かめる。別のプロセス越しのテストは、1件ごとに遅く、失敗したときに原因を辿りにくい。

別のプロセス越しにするのは、そこでしか動かないコードを確かめるときである。

- HTTP のルーティング、ミドルウェア、フロントコントローラ(`public/index.php`)
- サーバーの起動時の処理
- `php -r` や `php bin/tool.php` で動かすスクリプトの入口(引数の解釈、終了コード、標準出力)

別のプロセス越しのテストを書いてもよい。そのときは、次の値を付ける。

## 値を付ける

ptest のライブラリの2つの関数が、別のプロセスに渡す値を返す。

| 関数 | 返すもの | 付ける先 |
|---|---|---|
| `\Ptest\php_args(?string $container = null)` | php のコマンドラインに付ける引数(文字列の配列) | テストが起動する、1回だけ動いて終わる php |
| `\Ptest\process_headers()` | HTTP のヘッダー(名前から値への連想配列) | 常駐のサーバー(`php -S`、php-fpm)へのリクエスト |

```php
// 同じマシンの子プロセス
$process = proc_open([PHP_BINARY, ...\Ptest\php_args(), 'bin/tool.php'], [1 => ['pipe', 'w']], $pipes);

// コンテナの中の 1 回だけの CLI(api は ptest.toml の [[containers]] の名前)
$process = proc_open(['docker', 'compose', 'exec', '-T', 'api', 'php', ...\Ptest\php_args('api'), '-r', $code], $spec, $pipes);

// 常駐のサーバーへのリクエスト
$response = $client->get('/orders', ['headers' => \Ptest\process_headers()]);

// 引数を可変長で受け取る自前の関数に渡すときは、配列を作ってからまとめて展開する
$args = ['exec', '-T', 'api', 'php', ...\Ptest\php_args('api'), 'bin/app', 'import'];
compose(...$args);
```

- 関数呼び出しの引数に直接 `compose('exec', ...\Ptest\php_args('api'), 'bin/app')` と書くと、展開の後ろに引数を続けられないため、php が `Cannot use positional argument after argument unpacking` で止まる。配列の中での展開(上の `proc_open` の例)は問題ない。

- 関数は、リクエスト1つ(起動するプロセス1つ)ごとに、送る直前に1回だけ呼ぶ。呼ぶたびに新しい値ができ、ptest はその値の記録が返ってくることを確かめる。呼んだのに送らなかった値があると、記録が返ってこなかったとして実行が止まる(下の `error[process]`)。まとめて呼んでおく、使わないかもしれない値を作っておく、という書き方をしない。
- `ptest mutate` の実行中、`process_headers()` の値は、サーバーで mutant を有効にする合言葉を含み、その実行が終わるまで有効である。認証情報と同じように扱う。
  - テスト対象のサーバーにだけ送る。
  - HTTP クライアントがリダイレクトをたどるときに、別のオリジンへ `X-Ptest` ヘッダーを送らないようにする(リダイレクトをたどらないか、別のオリジンではヘッダーを外す設定にする)。
  - テスト環境の外に出るログや診断の出力に残さない。
- `--coverage` も `--affected` も付けない `ptest run` では、どちらも空の配列を返す。実行の種類でテストの書き方を分けなくてよい。
- `php_args()` に、`ptest.toml` の `[[containers]]` に無い名前を渡すと、例外を投げてテストが失敗する。
- 値を付けたプロセスで通った行は、そのテストの記録に入る。テストのコードで集める必要は無い。

## 値を付けないと

- 値を付けずに起動したプロセスと、値を付けずに送ったリクエストで通った行は、どのテストのカバレッジにも入らない。テストは成功するが、その行は通っていない扱いになる。
- `--affected` は、そのコードの変更を追えない。変えてもテストが選ばれないことがある(`SKILL.md` の `--affected` の注意)。
- 常駐の CLI ワーカー(キューのジョブを処理し続ける `php bin/app worker` など)は対象外である。`php_args()` は1回だけ動いて終わるプロセス用なので、常駐のプロセスには付けない。そのコードはどのテストにも入らず、`--affected` も追えない。ジョブの処理を確かめるテストは、ジョブを処理する関数を同じプロセスで呼んで書く。

## サーバーとコンテナの準備

対象の常駐のサーバーは `php -S` と php-fpm である(php-cgi と Apache の mod_php は対象外)。サーバーは、利用者が ptest の拡張と `ptest.share` を付けて起動し、`ptest.toml` の `[[containers]]` に名前を書く。同じマシンで動かすサーバーも同じである。コンテナの中で php を起動するときも、`[[containers]]` に名前と、パスが違えば `paths` を書く。

この準備(サーバーに渡す拡張。コンテナの中の php には、そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を実行して置き、同じマシンのサーバーには `ptest setup` が置いた拡張を渡す。`[[containers]]`、サーバーの起動の仕方)は、ptest-install スキルが扱う。準備ができていないプロジェクトで別のプロセス越しのテストを書くときは、利用者に ptest-install の手順を案内する。

一度起動したサーバーは、ソースを変えても、`ptest run --coverage` と `ptest mutate` を交互に実行しても、起動し直さなくてよい。

## `error[process]` の直し方

別のプロセスの記録に問題があると、ptest は実行を止め、`error[process]: ...` を出して終了コード 2 で終わる(JSONL では `kind` が `"process"` の `error` の行)。見つけたテストは結果を出さず、そのテストの前回までの保存したカバレッジは残る。

| エラーの内容 | 直し方 |
|---|---|
| `No data returned by ...`(記録が返ってこなかった) | 関数を呼んだのに値を送っていない箇所が無いかを確かめる(呼ぶのは送る直前に1回)。値を送っているなら、そのサーバーかプロセスが ptest の拡張と `ptest.share` を付けて動いているかを確かめ、起動し直す。php-fpm なら、下の「php-fpm の場合」も確かめる。`php -S` で、php の設定の `variables_order` に `S` が無ければ、`disable_functions` に `getallheaders` が入っていないかも確かめる(ptest はこの関数でヘッダーを読む)。サーバーが応答を返した後も処理を続けるなら、`ptest.toml` の `record_wait` を延ばす(下の「応答の後に続く処理」) |
| `The ptest extension could not write its data to ...`(記録の書き込みに失敗した) | そこに示された `.ptest/share/` の下のディレクトリのファイルシステムに、空きがあるかを確かめる(`df -h` と `df -i`)。コンテナなら、マウントした側の空きである。空けてから実行し直す |
| `Data from ... does not match the current instrumentation`(記録が今回の計装と違う) | そのサーバーかプロセスの php に、今の ptest の拡張と `ptest.share` を付けて起動し直す。ptest を更新した後なら、拡張を置き直してから起動し直す。コンテナの php なら、そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を実行する。同じマシンの php なら、プロジェクトのルートで `ptest setup` を実行する(ptest-install) |
| `Single-process server: ...`(サーバーがプロセス1つで動いている。`ptest mutate` だけ) | `php -S` なら、`PHP_CLI_SERVER_WORKERS` を 2 以上にして起動し直す。php-fpm なら、`pm = static` で `pm.max_children` を 2 以上にするか、`pm = dynamic` で `pm.start_servers` を 2 以上にして起動し直す(リクエストを受けたときに起動しているプロセスを数えるので、`pm.max_children` だけを増やしても直らないことがある)。`pm.max_requests` を使うプールは、プロセスが入れ替わる瞬間に 1 つと数えられることがある。`pm = static` なら、そのプールが同時に 2 つ以上のリクエストを処理したことがあれば止まらない。`pm = dynamic` では止まることがあるので、`pm = static` にするか、テスト用の設定で `pm.max_requests` を外す。既に 2 つ以上起動しているのに止まるなら、php の設定の `disable_functions` に `fpm_get_status` が入っていないかを確かめ、入っていれば外して起動し直す(ptest はこの関数でプロセスを数え、無効だと 1 つとして扱う) |

テストを直すのはエージェントの作業だが、サーバーの起動し直しと拡張の置き直しは、利用者の環境を変えるので、利用者に伝えて確認してから行う。

例(値を作ったのに子プロセスのコマンドラインに付けなかったテスト):

```text
error[process]: No data returned by local PHP started with php_args(). Check that the server or process uses the ptest extension and ptest.share (with php-fpm, pass both with php-fpm -d, not in the pool configuration, and let the pool user write to the share). Restart it and retry. If the application keeps working after it responds, raise record_wait in ptest.toml. Call php_args() or process_headers() exactly once immediately before each process or request. Running test: Tests\prints_the_header.
```

同じプロジェクトで計装する実行(`--coverage` か `--affected` の `ptest run`、`ptest mutate`、`ptest fuzz`)を2つ同時には動かせない。2つ目は、別の実行が動いていることを示すエラーで終わる。終わるのを待ってから実行し直す。

### php-fpm の場合

記録が返ってこないときは、次の2つを確かめる。どちらも、php のログに `ptest:` を含む行が、プロセスごとに1回出る(php-fpm のログの設定によっては出ない)。

- `ptest.share` を、プールの設定(`php_admin_value` など)にだけ書いていないか。php-fpm の起動時に要るので、`php-fpm -d` で渡す。
- プールの実行ユーザー(公式のイメージでは `www-data`)が、`.ptest/share/<名前>/` に書き込めるか。

### 応答の後に続く処理

サーバーは、`fastcgi_finish_request()` の後の処理なども含めて、リクエストの処理が全て終わったときに記録を書き出す。そこで通った行も、そのテストの記録に入る。ptest は、テストの終わりに、記録が揃うまで `ptest.toml` の `record_wait`(秒。1 以上の整数で、既定値は 1)を上限に待つ。応答の後の処理がそれより長いと、`No data returned by ...` になる。処理の時間より長い値にする。記録が揃えばすぐに進み、待つ間はテストの `timeout` で失敗にならない。

## `ptest mutate` と `ptest fuzz`

- `ptest mutate` は、値を付けたプロセスとリクエストでも mutant を有効にして判定する。値の無いリクエストでは、mutant は有効にならない。
- mutant を有効にしたリクエストには、php の実行時間の上限(`max_execution_time` と同じ仕組み)が掛かる。この上限は、スレッド非対応の php(NTS)では CPU を使った時間で、スレッド対応の php(ZTS)では実際に過ぎた時間で数える(Linux の場合。`php -v` に `NTS` か `ZTS` と出る)。NTS では、`sleep` や I/O の待ちで止まった mutant のリクエストは、この上限では止まらない。
- mutant が有効なときだけ記録が返らず、テストが成功した mutant は `no_record` になる(`references/mutate-fuzz-pbt.md`)。テストも失敗していれば killed である。
- `ptest fuzz` と PBT のテストは、試行ごとに、別のプロセスで通った行をその試行の記録に入れる。サーバー越しの試行は、同じプロセスで呼ぶ試行より遅い。探索に使う関数は、できるだけ同じプロセスで呼ぶ。
