# 別のプロセス越しのテスト

テストが起動する php の子プロセスや、テストがリクエストを送る `php -S` のサーバーで動くコードを、カバレッジ、`--affected`、`ptest mutate`、`ptest fuzz` に入れる方法。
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
| `\Ptest\process_headers()` | HTTP のヘッダー(名前から値への連想配列) | 常駐の `php -S` へのリクエスト |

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
- `--coverage` も `--affected` も付けない `ptest run` では、どちらも空の配列を返す。実行の種類でテストの書き方を分けなくてよい。
- `php_args()` に、`ptest.toml` の `[[containers]]` に無い名前を渡すと、例外を投げてテストが失敗する。
- 値を付けたプロセスで通った行は、そのテストの記録に入る。テストのコードで集める必要は無い。

## 値を付けないと

- 値を付けずに起動したプロセスと、値を付けずに送ったリクエストで通った行は、どのテストのカバレッジにも入らない。テストは成功するが、その行は通っていない扱いになる。
- `--affected` は、そのコードの変更を追えない。変えてもテストが選ばれないことがある(`SKILL.md` の `--affected` の注意)。
- 常駐の CLI ワーカー(キューのジョブを処理し続ける `php bin/app worker` など)は対象外である。`php_args()` は1回だけ動いて終わるプロセス用なので、常駐のプロセスには付けない。そのコードはどのテストにも入らず、`--affected` も追えない。ジョブの処理を確かめるテストは、ジョブを処理する関数を同じプロセスで呼んで書く。

## サーバーとコンテナの準備

常駐のサーバーは `php -S` だけが対象である(php-fpm などは対象外)。サーバーは、利用者が ptest の拡張と `ptest.share` を付けて起動し、`ptest.toml` の `[[containers]]` に名前を書く。同じマシンで動かす `php -S` も同じである。コンテナの中で php を起動するときも、`[[containers]]` に名前と、パスが違えば `paths` を書く。

この準備(サーバーに渡す拡張。コンテナの中の php には、そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を実行して置き、同じマシンの `php -S` には `ptest setup` が置いた拡張を渡す。`[[containers]]`、サーバーの起動の仕方)は、ptest-install スキルが扱う。準備ができていないプロジェクトで別のプロセス越しのテストを書くときは、利用者に ptest-install の手順を案内する。

一度起動したサーバーは、ソースを変えても、`ptest run --coverage` と `ptest mutate` を交互に実行しても、起動し直さなくてよい。

## `error[process]` の直し方

別のプロセスの記録に問題があると、ptest は実行を止め、`error[process]: ...` を出して終了コード 2 で終わる(JSONL では `kind` が `"process"` の `error` の行)。見つけたテストは結果を出さず、そのテストの前回までの保存したカバレッジは残る。

| エラーの内容 | 直し方 |
|---|---|
| `No data returned by ...`(記録が返ってこなかった) | 関数を呼んだのに値を送っていない箇所が無いかを確かめる(呼ぶのは送る直前に1回)。値を送っているなら、そのサーバーかプロセスが ptest の拡張と `ptest.share` を付けて `php -S` で動いているかを確かめ、起動し直す |
| `Data from ... does not match the current instrumentation`(記録が今回の計装と違う) | そのサーバーかプロセスの php に、今の ptest の拡張と `ptest.share` を付けて起動し直す。ptest を更新した後なら、拡張を置き直してから起動し直す。コンテナの php なら、そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を実行する。同じマシンの php なら、プロジェクトのルートで `ptest setup` を実行する(ptest-install) |
| `Single-process server: ...`(php -S がプロセス1つで動いている。`ptest mutate` だけ) | `PHP_CLI_SERVER_WORKERS` を 2 以上にしてサーバーを起動し直す |

テストを直すのはエージェントの作業だが、サーバーの起動し直しと拡張の置き直しは、利用者の環境を変えるので、利用者に伝えて確認してから行う。

例(値を作ったのに子プロセスのコマンドラインに付けなかったテスト):

```text
error[process]: No data returned by local PHP started with php_args(). Check that the server or process uses the ptest extension and ptest.share (servers must use php -S, not php-fpm). Restart it and retry. Call php_args() or process_headers() exactly once immediately before each process or request. Running test: Tests\prints_the_header.
```

同じプロジェクトで計装する実行(`--coverage` か `--affected` の `ptest run`、`ptest mutate`、`ptest fuzz`)を2つ同時には動かせない。2つ目は、別の実行が動いていることを示すエラーで終わる。終わるのを待ってから実行し直す。

## `ptest mutate` と `ptest fuzz`

- `ptest mutate` は、値を付けたプロセスとリクエストでも mutant を有効にして判定する。値の無いリクエストでは、mutant は有効にならない。
- mutant を有効にしたリクエストには、php の実行時間の上限(`max_execution_time` と同じ仕組み)が掛かる。Linux では CPU を使った時間で数えるので、`sleep` や I/O の待ちで止まった mutant のリクエストは、この上限では止まらない。
- `ptest fuzz` と PBT のテストは、試行ごとに、別のプロセスで通った行をその試行の記録に入れる。サーバー越しの試行は、同じプロセスで呼ぶ試行より遅い。探索に使う関数は、できるだけ同じプロセスで呼ぶ。
