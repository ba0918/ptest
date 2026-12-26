# ptest mutate、PBT、ptest fuzz

3つとも、カバレッジより強い確認である。`ptest mutate` と `ptest fuzz` には ptest の拡張が要る。

## ptest mutate

```text
ptest mutate [パス...] [--id <mutant の ID>]... [--since <コミット>]
             [--workers <数>] [--seed <seed> | --random-seed] [--format <text|jsonl>] [--verbose]
ptest accept <mutant の ID>... --reason <理由> [--format <text|jsonl>]
```

`php_args()` か `process_headers()` の値を付けた子プロセスやサーバーへのリクエストでも、mutant は有効になる。そこで止まる場合と `error[process]` は `references/processes.md` にある。

`sources` のコードの算術と比較の二項演算子を1つずつ置き換えた mutant(`+` → `-`、`>` → `>=` と `<=` など)と、条件の mutant を作り、テストがそれを検出する(失敗する)かを調べる。

条件の mutant は、`&&`、`||`、`and`、`or` でつないだ条件(`$a && $b` の `$a` と `$b`)の1つずつを、評価したうえで `true` にするものと `false` にするものである。`&&` などの演算子そのものは置き換えない。`true` にする mutant はその条件が偽の入力で、`false` にする mutant はその条件が真の入力で、その条件だけで結果が変わる組をテストが試し、結果を検証しているときに killed になる。`if ($x)` のような、`&&` などでつないでいない単独の条件には作らない。`ptest.toml` に `mutate_conditions = false` と書くと、条件の mutant を作らない。

- パスは `sources` の中のファイルかディレクトリで、mutant を作る範囲を絞る。テストは絞らない。
- `--since <コミット>` は、そのコミットから変えた行を含む関数の mutant だけを対象にする(コミットしていない変更も含む)。
- `--id` は、出力に出た ID の mutant だけを対象にする。直したテストで、その mutant が killed になったかを確認するときに使う。

### 結果の読み方

```text
 ✗ survived  src/Slug.php:17  Shop\Slug::of
      16 │         }
   -  17 │         if (strlen($s) > $max) {
   +  17 │         if (strlen($s) >= $max) {
      18 │             $s = rtrim(substr($s, 0, $max), '-');
   tests (1): Tests\slug_basic
   ID src/Slug.php#Shop\Slug::of#>>>=#3f9548962616762d#1

 mutants: 3  1 killed  2 survived  0 no_record  0 accepted  0 excluded_tests  0 load_only  0 no_tests
```

| 状態 | 意味 | すること |
|---|---|---|
| `killed` | どれかのテストが失敗した(検出できた) | 何もしない。`--verbose` のときだけ出る |
| `survived` | その行を通るテストがあるのに、どれも失敗しなかった | 置き換え後のコードでは結果が変わる入力を考え、その結果を検証するテストを足す。例: `>` を `<=` にした mutant は、`$max` より長い文字列で結果が変わる。条件の mutant は、下の「条件の mutant が survived のとき」を見る |
| `no_record` | テストは成功したが、リクエストを送ったサーバー(か起動したプロセス)の記録が、mutant が有効なときだけ返らなかった。見つけたかどうかを判定できていない | 下の「`no_record` のとき」を見る |
| `no_tests` | その行を通るテストが無い | 先にその行を通るテストを足す(`references/coverage.md`) |
| `excluded_tests` | その行を通るテストが、全て失敗している | 失敗しているテストを先に直す |
| `load_only` | 準備ファイルかテストファイルの読み込み中にだけ実行される | テストを足しても killed にならない |
| `accepted` | `ptest accept` で確認済みとして記録した survived | 何もしない |

- `tests (N): ...` は、その行を通るテストである。足すテストの元にする。
- 条件の mutant が survived のとき: 置き換え後の行は、条件を `true` か `false` に書き換えた形で出る。

  ```text
   ✗ survived  src/Order.php:12  Shop\Order::canShip
     -  12 │         return $this->paid() && $this->inStock();
     +  12 │         return $this->paid() && true;
     tests (2): Tests\ship_paid, Tests\ship_unpaid
     ID src/Order.php#Shop\Order::canShip#condition>true#9c31225757260064#1
  ```

  `$this->inStock()` を `true` にしても、どのテストも失敗しなかった。この mutant を killed にするのは、その条件が置き換え後の値と逆の値になり、ほかの条件が短絡しない値(その条件の値で結果が決まる値)になる入力の組である。

  | 演算子 | `true` にする mutant | `false` にする mutant |
  |---|---|---|
  | `&&`、`and` | その条件が偽、ほかの条件が真 | その条件が真、ほかの条件が真 |
  | `\|\|`、`or` | その条件が偽、ほかの条件が偽 | その条件が真、ほかの条件が偽 |

  この例では、`paid()` が真で `inStock()` が偽の組である。原因は2つあるので、両方を確認する。
  - その組の入力のテストが無い。その組のテストを足す。
  - その組の入力のテストはある(`tests (N): ...` に出ている)が、結果の検証が弱い(戻り値を確かめていない、など)。そのテストに、結果が変わる値の検証を足す。
- `no_record` のとき: 応答を返した後の処理(`fastcgi_finish_request()` の後など)を mutant が止まらなくして、mutant の上限時間で打ち切られるまでの間に、記録を待つ時間が過ぎたことが多い。次のどちらかを行う。
  - `ptest.toml` の `record_wait`(秒)を延ばす。上限時間(下のテストの時間の 10 倍と 0.1 秒を、秒に切り上げた値)より長くすると、打ち切られた後の記録が間に合い、判定できることがある。
  - 応答だけでなく、応答の後の処理の結果(DB の行、書き出したファイルなど)も検証するテストを足す。応答の後の処理を、同じプロセスで呼ぶテストでもよい。そのテストが失敗すれば killed になる。

  `no_record` は終了コードを変えず、`ptest accept` で記録しても `accepted` にならない。mutant が無くても記録が返らないときは、`no_record` ではなく `error[process]` で止まる。
- `no usable test results`(JSONL では `"unexecuted":true`)と出た survived は、判定に使えるテストの結果が1件も無いまま survived にしたものである。原因は2つある。
  - その演算子(条件の mutant では条件)を評価したテストが無い(行は通るが、`&&` の短絡などで式まで届いていない)。その式が評価される入力のテストを足す。
  - 演算子を評価したテストが、全て「2回目に失敗するテスト」だった。入力を足しても変わらないので、そのテストを直す(下の「2回目に失敗するテスト」の項目)。
- `tests that did not execute the operator in the child`(JSONL では `tests_not_reaching`)に出たテストは、2回目の実行ではキャッシュなどのために演算子まで届かなかったテストである。
- `failed on repeat` のテスト(2回目に失敗するテスト。JSONL では `"status":"fails_when_repeated"`)が出たら、そのテストは mutant が無くても、同じプロセスでの2回目の実行で失敗した。前の実行が残した状態(static 変数など)に頼っていないかを確認して直す。mutate は、テストが互いに独立していて、2回実行しても成功することを前提にしている。
- `ptest.toml` の `[browser]` の専用ディレクトリ(既定は `tests/Browser`)のテストは実行しない。`browser tests not run: N`(JSONL では `summary` の `browser_tests_not_run`)と出る。ブラウザテストだけが通るコードの mutant は `no_tests` になる。同じプロセスで呼ぶテストを足すと判定できる。
- `ptest.toml` に `isolate_files = true` と書いたプロジェクトでは、テストファイルごとに php のプロセスを1つ起動し、最後まで残す。テストファイルの数だけメモリを使う。開くファイルの数も増えるので、`Too many open files` で止まったら `ulimit -n` を増やす(テストファイル 400 個で約 1,600 個を開いた)。
  - 準備ファイルもテストファイルごとに1回読み込む。準備ファイルが `PTEST_WORKER` の番号ごとの DB を作り直すと、同じ番号を使う前のテストファイルが、読み込みのときやテストの間に入れたデータは消える。そのデータに頼るテストは「2回目に失敗するテスト」になるか、何も見つけないまま成功する。テストに要るデータは、`#[BeforeEach]` かテストの中で入れる。
  - 番号ごとの DB を、接続が残っていると作り直せない作り(他の接続があると失敗する `DROP DATABASE` など)では、2つ目のテストファイルの準備ファイルが失敗して実行が止まることがある。準備ファイルでは DB を無ければ作るだけにして、中身はテストごとに空にする。
- 終了コードは、survived(確認済みを除く)があるか、mutant を有効にしない最初の実行で失敗したテストがあると 1、無ければ 0、実行前のエラーは 2 である。

### どの入力でも結果が変わらない mutant

置き換えても、どの入力でも結果が変わらない mutant は、テストでは killed にできない。出力に出る前後1行だけで判断せず、関数の全体を読んで理由を確認したうえで記録する。

例: 上の例の関数は、17 行目より前に `$s = trim($s, '-');` で末尾の `-` を除いている。そのため、長さがちょうど `$max` の文字列を `rtrim(substr($s, 0, $max), '-')` で切り詰めても同じ文字列になり、`>` を `>=` にした mutant は結果を変えない。この `trim` が無ければ、`'ab-'` を `$max` 3 で渡すテストで killed にできる。

```sh
ptest accept '<mutant の ID>' --reason '前で末尾の - を trim 済みなので、max ちょうどの長さでは rtrim しても同じ文字列になる'
```

記録はプロジェクトのルートの `ptest-accepted.toml` に書かれる(バージョン管理に入れるファイル)。関数の中身を変えると、記録は `Accepted mutant record: stale`(JSONL では `"state":"stale"` の `record` の行)と出て、その mutant は survived に戻る。

## PBT のテスト

性質を書き、ptest が入力を作って何回も試すテストである。`Ptest\Draw` の引数を1つだけ受け取る `#[Test]` の関数として書く。

```php
<?php
namespace Tests\Pbt;

use Ptest\{Test, Runs, Draw};
use function Ptest\assert_eq;

#[Test]
#[Runs(500)]                    // 試行の数。省くと ptest.toml の pbt_runs(既定 100)
function total_is_sum_of_lines(Draw $d): void
{
    $qty    = $d->int(1, 10, label: 'qty');
    $prices = $d->list(fn () => $d->int(0, 1000), maxLength: 5);
    $d->assume($prices !== []);   // 条件に合わない試行を捨てる
    assert_eq(array_sum($prices) * $qty, cart_total($qty, $prices));
}
```

- よく使う値の取り方: `int($min, $max)`、`string($minLength, $maxLength)`、`ascii(...)`、`bool()`、`list($item, $minLength, $maxLength)`、`choice([...])`、`assume($condition)`。全体は `.ptest/lib/current/src/draw.php` にある。
- `label:` を渡すと、最小反例の表示にその名前が使われる。
- `#[Cases]` と一緒には使えない。前準備と片付けは試行ごとに実行するので、前準備の重いテストには向かない。
- PBT のテストは、試行の数によらず、1件のテストと数える。

### 失敗の読み方と再現

```text
   Minimal counterexample (trial 1, shrinks: 5)
   a = 499
   Reproduce: ptest run tests/PbtTest.php --filter 'Tests\Pbt\add_small_bug' --seed 0000000000000000
```

- 失敗した入力は、同じ失敗を保ったまま小さくした値(最小反例)で出る。
- `Reproduce:` のコマンドで、同じ入力をもう一度試せる。
- 何も付けない実行は、毎回同じ入力を使う。`--random-seed` で新しい入力を試す。
- 失敗した seed は `.ptest/` に保存され、次からの実行では(`--random-seed` を付けても)、そのテストの全ての試行が成功するまでその seed を使う。`--seed` を付けた実行だけは、保存した seed を使わず、成功しても消さない。

## ptest fuzz

```text
ptest fuzz [パス...] [--filter <文字列>] [--duration <時間>] [--workers <数>] [--format <text|jsonl>]
```

- 既存の PBT のテストを対象に、通った行を手がかりに入力を変えて、決めた時間の中で失敗を探す。`Draw` を受け取らないテストは対象にしない。
- `[browser]` の専用ディレクトリのテストも対象にせず、`Browser tests not run: N`(JSONL では `summary` の `browser_tests_not_run`)と件数を出す。そこの PBT は `ptest run` で実行する。
- `--duration` は `30s`、`2m`、`1h` の形で書く。省くと、対象が1件に絞られていれば 5 秒、それ以外は 30 秒である。
- 失敗すると、最小反例と `Rerun:` の `ptest fuzz ... --filter ...` のコマンドを出す。見つけた入力は `.ptest/fuzz/` に保存し、次の `ptest fuzz` で最初に試す。保存できなかったときはその旨が出て、`Rerun:`で同じ失敗が出るとは限らない。`ptest run` は fuzz の入力を使わない。
- 値を付けた別のプロセスで通った行も、新しい行を通ったかの判定に入る。サーバー越しの試行は遅いので、探索する関数はできるだけ同じプロセスで呼ぶ(`references/processes.md`)。
- 終了コードは、実行前のエラー、実行の中止、または対象があるのに時間内に有効な試行も失敗も1件も無かったときは 2、失敗したテストがあると 1、それ以外は 0 である(スキップだけのときも 0)。
