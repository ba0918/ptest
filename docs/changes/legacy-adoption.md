# 同名のクラスや除外したいコードがあるプロジェクトで ptest を使えるようにする

同名のクラスがあるコード、計装したくないコード、`pm.max_requests` を使う php-fpm、応答の後に処理が続くサーバーがあるプロジェクトで、`ptest run` と `ptest mutate` が、誤った結果を出したり、止まる必要の無い所で止まったりしないようにする。
[設定](../spec/config.md#設定の項目)、[テストの実行](../spec/test-run.md)、[別のプロセスのカバレッジ](../spec/processes.md)、[mutation](../spec/mutation.md)、[計装の対象](../spec/coverage.md#計装の対象)、[見張るファイル](../spec/affected.md#見張るファイル)、[ptest の拡張](../spec/extension.md#別のプロセスでの動き)に従う。

php-fpm を使うテストは、これまでと同じく、テストが自分で `php-fpm` を起動し、FastCGI のリクエストを直接送る。

## テストファイルごとのプロセス

[テストファイルごとのプロセス](../spec/test-run.md#テストファイルごとのプロセス)に従う。

確認に使うプロジェクト: `legacy/a/Foo.php` と `legacy/b/Foo.php` が同じ名前の `class Foo` を、違う計算で宣言する。`sources = ["legacy"]` で、テストファイル2つが、それぞれ先頭で片方を `require_once` し、その計算の結果を検証する。

成功の条件:

- `isolate_files = true` で `ptest run --workers 1` を実行すると、全てのテストが成功し、終了コード 0 で終わる。
- 同じ設定の `ptest run --coverage --workers 1` で、2つのファイルのどちらにも、それを読み込んだテストの通った行が記録される。その後に片方の `Foo` のメソッドの本体だけを変えて `ptest run --affected --workers 1` を実行すると、その `Foo` を通ったテストだけが選ばれて成功する。
- 同じ設定の `ptest mutate --workers 1` で、2つのファイルの mutant が、どちらも、そのファイルを読み込んだテストで判定される。
- 先頭の `require_once` を、`class_exists()` で読み込みを避ける形にした場合と、テストファイルがそれぞれ自分のオートローダーを登録して読み込む形にした場合でも、`isolate_files = true` の `ptest run --workers 1` で、テストは自分のファイルが読み込んだ方の `Foo` で動く。

反例:

- `isolate_files = true` の `ptest run --workers 1` で、あるテストファイルが静的プロパティに入れた値が、別のテストファイルのテストから読めてはならない。
- `isolate_files` を書かないプロジェクトで、起動する php ワーカーの数が、[並列実行](../spec/test-run.md#並列実行)の決める数(`workers` と対象のテストファイルの数の小さい方)を超えてはならない。
- `isolate_files = true` で、テストファイルの数が `workers` より多いとき、`ptest run` でも `ptest mutate` でも、テストから見える `PTEST_WORKER` が 1 から `workers` までの範囲を出てはならない。同時に実行している2つのテストから、同じ `PTEST_WORKER` が見えてはならない。
- `isolate_files` に真偽値以外を書いたとき、黙って既定値で動いてはならない。実行前のエラーになる。

確認: 上のプロジェクトを実行するテスト。設定が無い状態では、`ptest run --workers 1` で後のファイルのテストが `load` の失敗になり(実測で 13 回中 13 回。ptest 0.2.1、PHP 8.5.13 NTS)、`ptest mutate --workers 1` で片方のファイルの mutant が全て `no_tests` になった。同じテストの中で、設定の有無を比べる。有効にしたときの時間とメモリの増え方は未計測なので、有効にしたときの `ptest run` と `ptest mutate` の時間とメモリを1回測り、設定の無い場合と比べて報告する(合格の基準は置かない)。`ptest mutate` では、同時に存在した php のプロセスの数の最大も報告する。

## 同名の宣言の警告

[`sources` の中の同名の宣言](../spec/test-run.md#sources-の中の同名の宣言)に従う。

成功の条件:

- `sources` の2つのファイルが同じ名前のクラスを宣言し、どのテストも両方は読み込まないプロジェクトで、`ptest run` と `ptest mutate` が `warning[duplicate_source_name]` と両方の場所を出す。テストの結果と終了コードは、片方の宣言の名前を変えて警告が出ないようにした場合と同じである。
- インターフェース、トレイト、enum、関数の重複でも同じ警告が出る。大文字と小文字だけが違う名前も重複として扱う。
- `--format jsonl` では、`kind` が `"duplicate_source_name"` の `notice` の行で出る。
- 重複があっても、`ptest fuzz`、`ptest list`、`ptest coverage` は警告を出さない。
- `isolate_files = true` のときと、重複する宣言の片方を `sources_exclude` で除外したときは、警告が出ない。

反例:

- テストのディレクトリの中の宣言と、除外していない `sources` の宣言の重複が、警告だけで実行されてはならない。今までどおり `error[duplicate_name]` で終了コード 2 になる。
- `--format jsonl` の標準出力に、JSON でない行が出てはならない。

確認: 上の組み合わせのプロジェクトを実行し、出力と終了コードを見るテスト。

## sources の除外

[計装の対象](../spec/coverage.md#計装の対象)と[見張るファイル](../spec/affected.md#見張るファイル)に従う。

確認に使うプロジェクト: `sources = ["src"]`、`sources_exclude = ["src/controllers", "src/**/legacy_*.php"]` で、除外したファイルと除外していないファイルの両方をテストが通る。

成功の条件:

- `ptest run --coverage` の割合の分母、ファイルごとの割合、その実行で保存するカバレッジに、除外したファイルが入らない。
- 除外する前に保存したカバレッジが残っていても、`ptest coverage` の割合と位置に、除外したファイルが出ない。
- `ptest mutate` が、除外したファイルの mutant を1件も作らない。
- `ptest fuzz` で、除外したファイルの行だけを新しく通った入力が、コーパスに入らない。
- 除外したファイルだけを変えた後の `ptest run --affected` は、テストを選ばない(前回失敗したテストが無い場合)。同じパスを `affected_watch` に書いてカバレッジを取り直してから変えると、全件を実行する。
- `*`、`?`、`**`、ファイルのパス、ディレクトリのパスが、`affected_watch` と同じファイルに当たる。
- 当たるファイルの無いパスと、`sources` の外のパスを書いても、エラーにならない。
- 除外したファイルに構文エラーがあっても、計装する実行が止まらない。
- 除外したファイルの宣言とテストのディレクトリの宣言が同じ名前でも、`error[duplicate_name]` にならない。
- 除外する前に `ptest accept` で記録した、除外したファイルの mutant は、絞り込みの無い `ptest mutate` で「該当する mutant が無い」(`missing`)と出力される。
- 除外したファイルだけを指すパスを `ptest mutate` と `ptest coverage` に渡すと、`sources` の外のパスを渡したときと同じ結果になる。

反例:

- 除外したファイルのコードが、計装する実行でテストから使えなくなってはならない。計装されないまま、元のコードが実行される。
- 除外していないファイルの割合、mutant、選ばれるテストが、除外の有無で変わってはならない(`--affected` で、クラスの名前をたどって除外したファイルを経由していた分を除く)。

確認: 上のプロジェクトで4つのコマンドを実行するテストと、ワイルドカードの当たり方を `affected_watch` と比べるテスト。

## php-fpm のプロセスの数

[ptest mutate](../spec/processes.md#ptest-mutate) のプロセスの数の決まりに従う。

成功の条件:

- `static` のプールの記録が、プロセスの数 1、`max-active-processes` 2 以上を示すとき、`ptest mutate` は止まらずに mutant を判定する。
- `pm = static`、`pm.max_children = 2`、`pm.max_requests` を設定した php-fpm で、同時に2つのリクエストを処理したことがあるプールに `ptest mutate` を実行すると、最後まで終わる。入れ替わりの瞬間に 1 と読んだ場合の判定は、上の条件を、組み合わせを直接与えるテストで確認する。こちらの実行で分かるのは、最後まで終わることだけである。

反例:

- 上限が 1 のプール(`static`、`dynamic`、`ondemand`)で、mutant の判定を1件でも出してはならない。`error[process]` で終了コード 2 になる。
- `dynamic` と `ondemand` のプールは、プロセスの数が 1 と読めたら、`max-active-processes` が 2 以上でも止まる。
- `disable_functions` に `fpm_get_status` がある php-fpm で対象の mutant の演算子を実行したときに、止まらずに進んではならない。プロセスの数を読めないときの扱いは、[ptest mutate](../spec/processes.md#ptest-mutate) にある。

限界: 同時に2つのリクエストを処理したことが無い `static` のプールは、`max-active-processes` が 1 のままなので、プロセスの数が 1 と読めたら今までどおり止まる。1つのクライアントが順にリクエストを送る場合は測っていない。

確認: 起動した `php-fpm` に対するテスト。入れ替わりの瞬間に当たるのはまれなので(実測で、上限 2 の `static`、`pm.max_requests = 20`、3 クライアントのとき、3 万リクエスト中 25 回。PHP 8.5.14 と 8.6.1 で同じ)、判定そのものは、プールの種類、プロセスの数、`max-active-processes` の組み合わせを直接与えるテストで確認する。

## 記録が返らない mutant

[ptest mutate](../spec/processes.md#ptest-mutate) と [mutant の状態](../spec/mutation.md#mutant-の状態)に従う。

確認に使うプロジェクト: エンドポイントが `fastcgi_finish_request()` で応答を返した後にループを実行し、mutant がそのループを止まらなくする。テストは応答だけを検証する。テストの時間を調整して、mutant の上限時間を 2 秒にする。

成功の条件:

- `record_wait` が既定値の 1 のとき、その mutant は `no_record` になり、`--verbose` なしで1件1行で出る。JSONL の `status` は `"no_record"` で、`killed_by` と `killed_kind` は無い。
- `summary` に `no_record` の件数があり、状態ごとの件数の合計が `mutants` に等しい。
- `survived` が 0 件で、通過記録を取る実行で失敗したテストも無ければ、`no_record` があっても終了コード 0 で終わる。
- `ptest accept` でその mutant の ID を記録しても、次の `ptest mutate` で `accepted` にならず、その記録は「要らない」(`unneeded`)とも出力されない。
- 記録が返らなかったテストの後に、その mutant で失敗するテストがあると、その mutant は後のテストによって `killed` になる。
- text 形式の出力に、応答の後の処理が上限時間で打ち切られた可能性と、`record_wait` を延ばすことの案内が出る。
- `record_wait = 5` にすると、同じ mutant が `survived` になる。これは CPU に負荷の無いマシンで成り立つ条件で、負荷によって変わるので、自動テストにはしない。

反例:

- 記録が返らなかったが成功し、mutant なしの再実行で記録が返って成功したテストだけを理由に、mutant が `killed` になってはならない。
- mutant なしの再実行でも記録が返らないとき、`no_record` として続けてはならない。今までどおり `error[process]` で終了コード 2 になる。
- 応答の検証に失敗するテストがあり、記録も返る mutant が、`no_record` になってはならない。`killed` のままである。

確認: 上のエンドポイントを持つ php-fpm(プロセス 2 つ以上)に対する `ptest mutate` のテスト。今の判定では、上限時間 2 秒、`record_wait = 1`、負荷なしで、PHP 8.5.14(NTS)と 8.6.1(ZTS)のどちらでも 10 回中 10 回 killed(`crash`)になり、`record_wait = 5` では 10 回中 10 回 survived になった(実測)。上限時間 1 秒では結果が揺れるので、テストに使わない。

## 記録の書き込みの失敗

[記録が返ってこないとき](../spec/processes.md#記録が返ってこないとき)と[別のプロセスでの動き](../spec/extension.md#別のプロセスでの動き)に従う。

成功の条件: `ptest.share` のディレクトリが満杯の tmpfs にある常駐のサーバーへリクエストを送るテストで、`ptest run --coverage` が `error[process]` で終了コード 2 になり、エラーが、記録の書き込みに失敗したことを原因として示す。php-fpm の `catch_workers_output = no` で、`fastcgi_finish_request()` の後に書き込みに失敗したときも同じである。

反例:

- 書き込みの途中で切れた記録を、正しい記録として読んではならない。
- 前の実行の目印や、別のリクエストかテストの目印のせいで、書き込みに失敗していない記録についてのエラーが、書き込みの失敗を原因として示してはならない。
- 書き込みの失敗のために、HTTP の応答が変わってはならない。

確認: 小さい tmpfs を満杯にして、起動した `php-fpm` にリクエストを送るテスト。エラーの文面で、記録が返らず目印がある場合と、記録が返らず目印が無い場合を区別して確かめる。文面そのものは任せる。

## 案内

次の案内を、変えた動きに合わせる。

- 配布するスキル(`ptest-install`、`ptest` とその参考資料): `isolate_files`、`sources_exclude`、`warning[duplicate_source_name]` の直し方、`no_record` の意味とすること、php-fpm のプロセスの数の条件と `pm.max_requests`、実行時間の上限が CPU 時間か実時間か、記録の書き込みの失敗。
- 変更履歴。

確認: 人が読んで確認する。

## 作るもの、作らないもの

作るもの: 設定 `isolate_files` と `sources_exclude`、`ptest run` と `ptest mutate` でのテストファイルごとのプロセス、同名の宣言の警告、php-fpm の記録へのプールの種類と `max-active-processes` の追加と `static` の判定、mutant の状態 `no_record`、記録の書き込みに失敗したときの目印と案内、スキルと変更履歴。

作らないもの:

- カバレッジの内訳の C2 と MCC(品質が上がる根拠が無い)
- ダッシュボード(別に扱う)
- 1つのテストファイルの中で、同名の別々の宣言を使い分ける仕組み
- 除外を、カバレッジや mutation などの機能ごとに分ける設定
- `dynamic` と `ondemand` のプールの、プロセスの数の決まりの変更
- mutant が有効な間だけ、記録を待つ時間を延ばすこと

## 実装側で決めたこと

- 決定: 記録の書き込みに失敗したとき、拡張は目印のファイルを置き、本体が「書き込みに失敗した」と原因を案内する。php のログには頼らない。実測で、`fastcgi_finish_request()` の後のログは、`catch_workers_output = no`(php-fpm の既定)だとどこにも出なかった。満杯の tmpfs でも、空のファイルの作成と rename はできた(tmpfs 以外は測っていない。inode を使い切った状態では、空のファイルも作れなかった)。案内の文面と目印の形は、後から変えても利用者の設定に影響しない。
- 決定: 仕様の「実行時間の上限は Linux では CPU 時間で数える」を、「スレッド非対応の PHP では CPU 時間、スレッド対応の PHP では実時間」に直す。実測で、上限 1 秒のとき、3 秒 sleep するリクエストが、PHP 8.5.14(NTS)では打ち切られず、PHP 8.6.1 の公式のイメージ(ZTS)では 1 秒で打ち切られた。事実の訂正で、動きは変えない。
- 決定: `isolate_files` は `ptest fuzz` には効かせない。`ptest fuzz` は、今もテスト1件ごとに新しいプロセスで実行している(`crates/ptest-runner/src/pool.rs` の `drive` を読んだ)。
- 決定: `static` の判定に使うため、記録にプールの種類と `max-active-processes` を足す。値を読めないときは、今までどおり止める。読めないまま通すと、上限が 1 のプールで誤った survived が出る。「プロセスの数を読めないときは 1 として扱う」という決まり([ptest mutate](../spec/processes.md#ptest-mutate))と同じ向きにした。実測で、`max-active-processes` は、入れ替わりの瞬間に 1 と読めた 1,258 回の全てで 2、上限が 1 のプールでは常に 1 だった(PHP 8.5.14 と 8.6.1、3 クライアントで同時にリクエストを送った場合)。
- 決定: `no_record` の mutant は終了コードを変えず、`ptest accept` の対象にもしない。「survived 以外の状態の mutant は、終了コードを変えない」という今の決まり([終了コード](../spec/mutation.md#終了コード))に合わせた。確認済みにできるのは survived だけ、という決まりも変えない。
- 決定: 記録が返らなかったが成功したテストの後も、その mutant の残りのテストを続ける。`no_record` になるのは、他のテストで killed にならなかったときだけである。[2回目に失敗するテスト](../spec/mutation.md#mutant-なしでの実行)の後の扱いと同じにした。そこで止めると、後のテストが見つける mutant まで `no_record` になる。
- 決定: `sources_exclude` で除外したファイルの中の宣言は、`error[duplicate_name]` でも `warning[duplicate_source_name]` でも数えない。除外したファイルは `sources` に入っていないものとして扱うと決めていて、`sources` の外のファイルは今も調べていない。
- 決定: `warning[duplicate_source_name]` を出すのは、`ptest run`(`--coverage` と `--affected` を含む)と `ptest mutate` だけにする。複数のテストファイルが同じプロセスで動くのは、この2つだけである。`ptest fuzz` はテスト1件ごとに新しいプロセスを使い、`ptest list` と `ptest coverage` はテストを実行しない。text 形式では他の実行前の通知と同じく標準エラー出力に、JSONL 形式では既にある `notice` の行に `kind` を足して出す。標準出力を JSON だけに保つためである。
- 決定: 確認済みの記録がある mutant が `no_record` になった実行では、その記録を「要らない」(`unneeded`)と出力しない。その実行では判定できておらず、「要らない」と出すと、有効な記録を消すことにつながる。
- 決定: `ptest mutate` と `ptest coverage` に、除外したファイルだけを指すパスを渡したときは、`sources` の外のパスを渡したときと同じに扱う。除外したファイルは `sources` に入っていないものとして扱うという決まりに合わせ、新しいエラーは作らない。
- 決定: `isolate_files` が `true` のとき、`workers` は、同時に実行するテストファイルの数の上限とする。`workers` が並列の数を決めるという今の意味を変えない。
- 決定: mutant を有効にしたテストが失敗し、記録も返らず、mutant なしの再実行が成功したときは、今までどおり killed とし、`killed_kind` も今までどおり、テストの失敗の種別によらず `crash` とする(`crates/ptest-runner/src/mutate/child_result.rs` の `failure_kind` を読んだ)。変えると決めたのは、テストが成功した場合だけである。
- 決定: 前に保存したカバレッジのうち、計装の対象から外れたファイルの行と分岐の側は使わない。`ptest coverage` は、今も、今の計装の対象のファイルで数えている。
- 決定: 記録の書き込みの失敗を示す目印は、計装する実行の始めに、`.ptest/share/` の下の他の書き出しと一緒に消す。目印は、失敗したリクエストの ID に結び付け、別のリクエストやテストの記録が返らない原因としては示さない。前の実行や別のリクエストの目印で、誤った原因を案内しないためである。
- 決定: `isolate_files` が `true` のとき、`PTEST_WORKER` は `ptest run` でも `ptest mutate` でも 1 から `workers` までとし、同時にテストを実行しているプロセスどうしで番号を重ねない。`ptest mutate` で、テストを実行せずに待っている親は、実行中のプロセスと同じ番号を持ってよく、同時に残る親の数には上限を置かない。ワーカーごとに DB を用意する[準備ファイル](../spec/config.md#準備ファイル)が、番号の範囲に頼っているためである。今も、1つのワーカーが複数のテストファイルを同じ番号で順に実行しているので、別々のテストファイルが1つの番号を順に使うことは新しくない。残る親の数を制限すると、各ファイルのテストを少なくとも2回実行することになる。
- 決定: `isolate_files` が `true` のとき、`spin = "auto"` の判定と JSONL の `summary.workers` には、同時に実行するテストファイルの数を使う。起動したプロセスの総数は、同時に CPU を使うプロセスの数を表さない。
- 決定: `isolate_files` は、ブラウザテストの専用ディレクトリのファイルには効かせない。[ブラウザテスト](../spec/browser.md#実行と分離)は、サーバーと `PTEST_BROWSER_ID` をワーカーに結び付けていて、`ptest mutate` はブラウザテストを実行しない。
- 決定: `sources_exclude` で除外したファイルの mutant の確認済みの記録は、ファイルが無くなった場合と同じく「該当する mutant が無い」(`missing`)と出力する。除外したファイルは `sources` に入っていないものとして扱うと決めていて、その mutant は作られない。
- 決定: 除外したファイルの構文エラーでは、計装する実行を止めない。構文エラーを調べるのは計装の対象のファイルで、除外したファイルは対象に入らない。
- 決定: `isolate_files` を有効にしたときの時間とメモリと、`ptest mutate` で同時に存在した php のプロセスの数の最大は、1回測って報告し、合格の基準は置かない。増え方が未計測で、基準にする値が無い。
- 除外したファイルだけを指すパスの判定の仕方は、上の決まりの範囲で任せる。
- 警告、案内、エラーの文面、目印のファイルの名前と形、記録に足す値の書き方は任せる。
- `isolate_files` が `true` のときの、プロセスを起動して終わらせる時点、`ptest mutate` でテストファイルごとの親を最後まで残すか、止めて起動し直すかは、上の番号の決まりの範囲で任せる。
- 満杯の tmpfs の用意の仕方と、php-fpm で同時に2つのリクエストを処理させるテストの作り方は任せる。
