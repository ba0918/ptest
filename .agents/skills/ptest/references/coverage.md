# カバレッジ

カバレッジは、テストが通った所を示すだけで、検証したかどうかは示さない。検証の強さは `ptest mutate` で見る(`references/mutate-fuzz-pbt.md`)。

## 2つのコマンドの違い

| コマンド | 出すもの | 拡張 | テストの実行 |
|---|---|---|---|
| `ptest run --coverage` | 全体の割合、穴のあるファイルごとの割合、穴の無いファイルの数、通っていない位置を見る `ptest coverage` のコマンド。どの行と分岐かは出さない | 要る | する。テストごとのカバレッジを保存する |
| `ptest coverage <ファイルかディレクトリ>...` | 通っていない行と分岐の側の一覧 | 要らない | しない。保存したカバレッジを読むだけ |

通っていない所を辿るときは、`ptest run --coverage` で記録してから、集計の `Uncovered locations:` の行のコマンド(`ptest coverage src` など)を実行する。テストを足した後は、`ptest run --coverage`(または `--affected`)で記録を新しくしてから、もう一度 `ptest coverage` を見る。

## `ptest run --coverage` の集計

```text
 6 tests  6 passed  0 failed  0 skipped  0 not run   57.3 ms  workers 1
 src/Pricing.php  lines 76.9% (10/13)  branches 64.3% (18/28)
 src/Slug.php  lines 75.0% (6/8)  branches 50.0% (3/6)
 Fully covered files: 1 (no uncovered lines or branches)
 Coverage: lines 77.3% (17/22)  branches 61.8% (21/34)
 Uncovered locations: ptest coverage src
 deprecations: 0  non-fatal warnings and notices: 0
```

- 行は「実行可能な文」の単位、分岐は「分岐の側」の単位で数える(`if` 1つは真と偽の2つの側)。
- ファイルごとの行に出るのは、通っていない行か分岐の側が残るファイル(穴のあるファイル)だけである。`sources` の中の計装したファイルで、ここに出ないファイルは、その実行で行も分岐も全て通った(100%)ファイルか、数える行も分岐も無いファイル(ファイルの最上位の文だけのスクリプトなど)である。その数が `Fully covered files: N` の行に出る(0 個なら行が出ない)。
- 計装しなかったファイル(`declare(ticks=...)` か `__halt_compiler()` があるもの、PHP のコードの外に短い開始タグ `<?` があるもの、php がコンパイルできないもの)は、ファイルごとの行にも、`Fully covered files: N` の数にも、割合の分母にも入らない。短い開始タグで外したファイルがあれば、実行前に標準エラー出力に `ptest: skipped instrumentation for N files with short opening tags <? outside PHP code (first file: ...). ...` が出る。
- `Uncovered locations:` の行は、`ptest.toml` の `sources` のパスを全て並べた `ptest coverage` のコマンドである。穴のあるファイルが無ければ出ない。
- 数は、その実行で通った分である。パスや `--filter` で絞った実行では、実行したテストの分だけになる。保存した全てのテストの記録を合わせた割合は `ptest coverage` で見る。
- 分母には、テストが1回も読み込まなかった `sources` のファイルも入る。
- `--affected` の実行では、割合も、穴の無いファイルの数と `Uncovered locations:` の行も出さない。
- 割合が何%未満なら失敗、という判定は ptest にはない。終了コードはテストの結果だけで決まる。

### 数えないファイルを `sources` から外す

生成したコードや、使っていない古い写しのように、`sources` のディレクトリの中にあるが数えたくないファイルは、`ptest.toml` の `sources_exclude` に書く。書き方は `affected_watch` と同じで、プロジェクトのルートからのファイルかディレクトリのパスか、`*`、`?`、`**` を使うパターンである。

```toml
sources = ["src"]
sources_exclude = ["src/generated", "src/**/*_old.php"]
```

- 外したファイルは、`sources` に入っていないものとして扱う。これまでどおり実行されるが、カバレッジにも `ptest mutate` にも `ptest fuzz` の行の判定にも入らない。機能ごとに分けて外すことはできない。
- `--affected` は、外したファイルの変更でテストを選ばない。変わったら全件を実行したいファイルは、`affected_watch` にも書く。
- テストが足りないことを隠すために使わない。利用者に理由を伝えて、確認してから足す。

## `ptest coverage` の読み方

```text
src/Slug.php  lines 75.0% (6/8)  branches 50.0% (3/6)
     12  coalesce branch not covered: null (column 14)  preg_replace('/[^a-z0-9]+/', '-', $s)  tests covering the other branch (1): Tests\slug_basic
     14  if branch not covered: true (column 13)  $s === ''  tests covering the other branch (1): Tests\slug_basic
     15  uncovered line
     17  if branch not covered: true (column 13)  strlen($s) > $max  tests covering the other branch (1): Tests\slug_basic
     18  uncovered line
```

両方の側とも通っていない分岐には、`tests covering the other branch` が付かない(例: `37  ternary branch not covered: true (column 16)  $region === 'island'`)。

- 1行目はファイルの割合である。数え方は、今見つかる全てのテストの、保存した最新の記録を合わせたものである。
- 続く行は、行番号の順に、通っていない行(`uncovered line`)と、通っていない分岐の側である。`column` は行の中の文字の位置(1 から)である。
- `<種類> branch not covered: <側>` の<側>は、**まだどのテストも進んでいない側**である。例: `if branch not covered: true` は、条件が真になるテストが無い。
- 側の後ろの文字列は、その分岐を決めるソースである(`if` なら条件の式、`&&` なら右側の式。種類ごとの切り出し方は下の表)。同じ行に分岐がいくつもあっても、どの条件や項かが分かる。空白と改行は1つの空白にまとめ、60 文字を超えると切って `…` を付ける。
- `tests covering the other branch (N): ...` は、その分岐の判定まで来て、通っていない側の反対の側に進んだテスト(ID の順に最大 10 件)である。通っていない側を通ったテストではない。足すテストは、このどれかを写して、入力を変え、通っていない側に進むようにすればよい。
- `tests covering the other branch` が無い分岐は、両方の側とも通っていない(判定まで来たテストが無い)。まずその行まで届くテストが要る。
- ファイルを渡すと、穴が無くても割合の1行を出す。ディレクトリを渡すと、穴のあるファイルだけを出す。何も出なければ、その下に穴は無い。
- 終了コードは、出力できれば、穴があっても 0 である。使える保存したカバレッジが1件も無いと、`error[no_coverage]` を出して 2 で終わる(先に `ptest run --coverage` を実行する)。

### 種類と側

| 種類 | 構文 | 側(text) | 側(JSONL の `side`) | 添えるソース(JSONL の `code`) |
|---|---|---|---|---|
| `if`、`elseif`、`while`、`for`、`do` | `if` などの条件 | `true` / `false` | `true` / `false` | 条件の式 |
| `foreach` | `foreach` | `entered`(1回以上回った)/ `not entered`(1回も回らなかった) | `entered` / `not_entered` | 回す式 |
| `case`、`default` | `switch` の `case` と `default` | `matched` / `not matched` | `matched` / `not_matched` | `case` の値、`default` |
| `match_arm`、`match_default` | `match` の腕と `default` | `matched` / `not matched` | `matched` / `not_matched` | その腕の条件(`,` で並ぶときは全て)、`default` |
| `catch` | `catch` 1つ | `entered` / `not entered` | `entered` / `not_entered` | 捕まえるクラス(`\|` で並ぶときは全て) |
| `ternary`、`short_ternary` | `$c ? $a : $b`、`$a ?: $b` | `true` / `false` | `true` / `false` | 条件の式 |
| `coalesce` | `??`、`??=` の左側 | `non-null` / `null` | `not_null` / `null` | 左側の式 |
| `&&`、`\|\|` | `&&`、`and`、`\|\|`、`or` の右側 | `right operand evaluated` / `right operand not evaluated`(短絡した) | `evaluated` / `short_circuit` | 右側の式 |

- `default` の `matched` の側は、どの `case` や腕にも一致せずに `default` が選ばれた側である。`match_default branch not covered: matched` は、どの腕にも当たらない値で呼ぶテストが無いということである。
- `catch branch not covered: entered` は、その例外が出る場合を試すテストが無いということである。
- `|| branch not covered: right operand evaluated` は、左側が偽になる入力のテストが無い(いつも左側だけで決まっている)ということである。`&&` では、左側が真になる入力が無い。
- `?->`、`xor`、例外が投げられたかどうかは、分岐として数えない。
- ファイルの最上位の文、定数式、アロー関数(`fn() =>`)の中は、行にも分岐にも数えない。

### 通せない側

どんな入力でも通らない側がある。例: `preg_replace('/[^a-z0-9]+/', '-', $s) ?? ''` の null の側は、正規表現が正しい限り通らない。このような側は、無理に通そうとしない(リフレクションで中を差し替える、組み込みの関数の動きを変える、などをしない)。通せない理由を報告に書いて残す。

### 記録が古いときの行

- `Locations omitted because <関数> changed since coverage was recorded. ...` が出た関数は、記録の後にコードが変わっている。古い行番号は今のファイルの別の行を指すので、その関数の位置は出ない。`ptest run --affected` で記録を新しくしてから、もう一度 `ptest coverage` を実行する。このファイルの割合の1行は出ない。
- `Tests without usable saved coverage: N. ...` が出たら、そのテストの通った所は数えていない。`ptest run --coverage` で取り直す。

## JSONL(`ptest coverage --format jsonl`)

```json
{"type":"file","path":"src/Slug.php","lines_total":8,"lines_covered":6,"lines_percent":75.0,"branches_total":6,"branches_covered":3,"branches_percent":50.0}
{"code":"preg_replace('/[^a-z0-9]+/', '-', $s)","column":14,"kind":"coalesce","line":12,"path":"src/Slug.php","side":"null","tests":["Tests\\slug_basic"],"tests_total":1,"type":"branch"}
{"line":15,"path":"src/Slug.php","type":"line"}
```

- `branch` の `side` は、通っていない側である。`code` は、その分岐を決めるソース(text 形式の側の後ろの文字列と同じ)である。`tests` と `tests_total` は、片側だけ通っていないときだけ付き、通っていない側の反対の側に進んだテストである。
- 記録が古い関数は `{"type":"stale",...}`、記録の無いテストがあるときは最後に `{"type":"notice","missing":N,...}` が出る。
- `ptest run --coverage --format jsonl` では、穴のあるファイルごとに `file` の行を出し、`summary` の `coverage` に全体の数(`lines_total`、`lines_covered`、`percent`、`branches_total`、`branches_covered`、`branches_percent`)を出す。穴の無いファイルの数と `ptest coverage` のコマンドは出さない。`file` の行が無い `sources` のファイルは、計装しなかったファイルを除いて 100% と読み、通っていない位置は `ptest coverage --format jsonl` で取る。
