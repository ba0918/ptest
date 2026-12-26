# 実行と結果の読み方

## コマンド

```text
ptest run [パス...] [--filter <文字列>] [--workers <数>] [--fail-fast]
          [--coverage | --affected] [--seed <seed> | --random-seed]
          [--format <text|jsonl>] [--verbose]
ptest list [パス...] [--filter <文字列>] [--format <text|jsonl>]
```

- コマンドは、`ptest.toml` のあるプロジェクトのルートで実行する。
- パスは、テストのディレクトリの中のファイルかディレクトリである。`--filter` は、テストの ID に含まれる文字列で絞る(大文字と小文字を区別する)。両方を書くと、両方に当たるテストだけを実行する。`#[CasesFrom]` のテストは `[キー]` を除いた ID と照合し、当たれば全ての組を実行する(`references/writing.md`)。
- パスか `--filter` で絞って0件になると、実行前のエラーになる。
- `ptest list` は、テストを実行せずに一覧を出す。テストが見つかっているかの確認に使う。
- `--fail-fast` は、最初の失敗の後に新しいテストを始めない。始めなかったテストは「未実行」に数える。
- `--verbose` は、成功とスキップのテストも1件1行で出す。

## 終了コード

| 終了コード | 意味 |
|---|---|
| 0 | 失敗したテストが無い(スキップがあっても 0) |
| 1 | 失敗したテストがある |
| 2 | 実行前のエラー(設定の誤り、構文エラー、名前の重複、属性の誤り、拡張が使えない、など)で、テストを1件も実行していない。または、実行を中止した |

終了コード 2 のときは、テストの結果ではなく、エラーと、示された場所を読む。エラーは、text 形式では標準エラー出力の `error[<種類>]: ...`、JSONL 形式では標準出力の `error` の行である。`error[process]`(JSONL の `kind` が `"process"`)は、別のプロセスの記録の問題で実行を止めたことを示す。直し方は `references/processes.md` にある。

エラーのほかに、実行の前に `warning[<種類>]: ...` が標準エラー出力に出ることがある(JSONL では標準出力の `notice` の行)。警告では実行は止まらず、終了コードも変わらない。`warning[duplicate_source_name]` は、`sources` の中の2つ以上のファイルが同じ名前のクラスや関数を宣言していることを示す。直し方は `references/writing.md` の「同じ名前のクラスを宣言するファイルがあるプロジェクト」にある。

## text 形式の出力

```text
 ✗ tests/DemoTest.php                          7 tests  ✗ 2

── Failure ──────────────────────────────────────────────

 ✗ Tests\Demo\nested_diff  tests/DemoTest.php:36
   assert_eq: values are not equal
   - Expected
   + Actual
     [
       'x' => [
         'y' => 1,
   -     'z' => 2,
   +     'z' => 3,
       ]
     ]

   at tests/DemoTest.php:38
      ...

   Stack trace
   tests/DemoTest.php:38 Tests\Demo\nested_diff

 7 tests  5 passed  2 failed  0 skipped  0 not run   63.3 ms  workers 1
 deprecations: 0  non-fatal warnings and notices: 0
```

- 失敗かスキップのあるファイルだけを1行ずつ出し、残りは`All tests passed in N other files`とまとめる。
- 失敗したテストごとに、ID、場所、失敗の説明、期待した値と実際の値(`-` が期待、`+` が実際)、失敗した行の前後のコード、呼び出しの履歴を出す。
- 配列とオブジェクトの `assert_eq` の失敗は、違う所だけを差分で出す。キーの並び順だけの違いは、違いとして出さない。複数行の文字列は行ごとの差分で、`/* line 4 */` が文字列の中の行番号である。
- 別の例外を包んだ例外(`getPrevious()` があるもの)の失敗では、原因の例外を `caused by:` の行に、近い順に 10 個まで、投げられた場所と一緒に出す。まだ残っていれば、最後に `caused by: ... (remaining previous exceptions omitted)` と出す。DB や通信の失敗は、ここに元のエラーが出る。
- 失敗したテストが標準出力に書いた内容は、その失敗に添える。成功したテストの出力は捨てる。標準エラー出力は捕まえず、そのまま出る。
- 最後の2行が集計である。

## JSONL 形式(`--format jsonl`)

標準出力に1行1件の JSON を出す。スクリプトや LLM で読むときに使う。

- 失敗したテスト1件につき `{"type":"test", ...}` の行を1つ出す。成功とスキップの行は `--verbose` のときだけ出す。
- 最後に `{"type":"summary", "total":..., "passed":..., "failed":..., "skipped":..., "not_run":..., ...}` の行を1つ出す。
- 実行前のエラーでは、`{"type":"error","kind":...,"message":...,"locations":[...]}` を出し、`summary` は出さない。実行を中止したときも、それまでの `test` の行に続けて `error` の行を出し、`summary` は出さない。
- `test` の行の `failures` は、起きた順の失敗の内容である。`kind` が失敗の種別、`message` が説明、`file` と `line` が場所である。`assert_eq` の失敗で、両方が配列かオブジェクト、または両方が改行を含む文字列のときは、違う所が `differences`(`path` は `['x']['z']` のような PHP の書き方)に入る。それ以外の `assert_eq` の失敗と、`assert_ne`、`assert_same` の失敗では、`expected` と `actual` に入る。例外に原因の例外があれば、`previous`(近い順に 10 個まで。要素は `message`、`file`、`line` で、場所を示せなければ `file` と `line` は無い)に入る。まだ残っていれば `previous_stopped` が `true` になる。

失敗の種別(`kind`)。text 形式では、失敗の説明の先頭に `no_assertion:`、`exception:`、`warning:` のように出る(検証の失敗では、`assert_eq:` のように検証の関数の名前が出る)。

| `kind` | 起きたこと |
|---|---|
| `assertion` | 検証の関数が失敗した |
| `exception` | テスト本体から例外が出た。`#[Throws]` のテストでは、期待した例外が出なかった、または別の例外が出た |
| `no_assertion` | 検証の関数を1回も呼ばずに終わった |
| `warning` | warning か notice が出た |
| `setup` | `#[BeforeEach]` の中で失敗した |
| `cleanup` | 片付けの中で失敗した |
| `data` | `#[CasesFrom]` の関数が失敗した、組の引数の数が合わない、など |
| `load` | テストファイルの読み込み中に例外や fatal error が出た(そのファイルの全てのテストがこの失敗になる) |
| `timeout` | テスト1件が `ptest.toml` の `timeout`(既定 60 秒)を超えた |
| `crash` | fatal error、`exit()`、メモリ不足などで、php ワーカーが結果を返さずに終わった |
| `harness` | テストが、出力バッファなどを元に戻せない状態で残した |

## `--affected` の結果

```text
 Affected tests: running 0 of 2 (changed functions: 1; files with changes outside functions: 0)
 Warning: changed functions not covered by any test (1): App\Report::header
       Run all tests to check changes in processes without php_args() or process_headers(), long-running CLI workers, and untested code.
```

- `running 0 of 2` の 2 はパスと `--filter` で絞った後の件数、0 は選んだ件数である(`--fail-fast` で実行しなかったテストも含む)。集計も、選んだテストだけを数える。
- `Warning:` の行は、変わった関数のうち、保存したどのテストも通っていない関数があるときだけ出る。名前は先頭から 10 個と、その数である。メソッドは `クラス::メソッド`、関数は関数名で、クロージャや無名クラスの中の変更は、それを含む関数の名前で出る。この行が出ても、選ぶテストと終了コードは変わらない。全件の `ptest run` で確かめる。
- 計装する行が1行も無い関数(昇格プロパティだけのコンストラクタなど)の変更は、`Warning:` の行に数えない。関数の外の変更として扱う。
- 選ぶのは、中身が変わった関数を通ったテスト、関数の外(定数、プロパティ、クラスの宣言、`use` など)が変わったファイルのクラスを使うテスト、準備ファイルかテストファイルの読み込み中に通った関数が変わったときの全てのテストかそのファイルのテスト、前回の `ptest run` で失敗したテストなどである。
- 本文の注意のとおり、値を付けずに動かした別のプロセスのコード、常駐の CLI ワーカーのコードなどは追えない。0 件や少ない件数は、回帰が無いことの根拠にならない。`php_args()` か `process_headers()` の値を付けたプロセスで通った関数は、そのテストが通った関数として選ばれる(`references/processes.md`)。
- 次の場合は、保存したカバレッジを使わずに全件を実行し、1行目に `running all tests: <理由>` と出す。保存したカバレッジが無い、カバレッジを取ったときと ptest の版か PHP の minor 版が違う、見張るファイルが変わった。
- 見張るファイルは、準備ファイル、`ptest.toml`、`composer.lock`、テストのディレクトリの中のテストファイル以外のファイル、`ptest.toml` の `affected_watch` に書いたものである。
- JSONL 形式では、`summary` の行に `affected` が付く。`candidates`(絞った後の件数)、`selected`(選んだ件数)、`full_reason`(全件に戻った理由。戻らなければ null)、`unreached`(`Warning:` の行の関数の名前の全て。無いときと全件に戻ったときは `[]`)である。
- `--affected` は、選んだテストのカバレッジを記録し直す。`--coverage` と一緒には使えない。
- `--affected` の実行では、ファイルごとのカバレッジの割合は出さない。割合と通っていない所は `ptest coverage` で見る(`references/coverage.md`)。

## PBT の seed

`--seed` と `--random-seed` は PBT のテストの入力を決める。`references/mutate-fuzz-pbt.md` にある。
