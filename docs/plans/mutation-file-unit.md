# ptest mutate のファイル単位の子と先読みの実装計画

## 目的

`ptest mutate` の mutant の実行を、テスト1件ごとの子から、ファイル単位の子と実行し直しの形に改め、結果が変わったテストを出力し、設定 `preload` で有効にする先読みを足す。

## 仕様

この計画が根拠にする仕様。どの手順でも、仕様の文を写さずに見出しで参照する。実装する前に、参照された見出しを必ず読むこと。

- [mutation](../spec/mutation.md)(主な仕様)
- [mutation の先読み](../spec/mutation-preload.md)(新しい仕様。ファイル全体)
- [設定](../spec/config.md) の [設定の項目](../spec/config.md#設定の項目) の `preload` の行
- [ptest の拡張](../spec/extension.md) の [役割](../spec/extension.md#役割) の5つ目の項目(演算子が実行されたことを取り出す)
- 用語集 [CONTEXT.md](../../CONTEXT.md)(ファイル単位の子、mutant のテスト、先読み、killed、survived)
- mutation.md から参照される [ptest run](../spec/test-run.md) の [テスト間の状態](../spec/test-run.md#テスト間の状態)、[テストの境界](../spec/test-run.md#テストの境界)、[循環参照の回収を省く場合](../spec/test-run.md#循環参照の回収を省く場合)
- 方式の根拠にした計測: [ファイル単位の子と先読みの計測](../notes/mutation-measurements.md#ファイル単位の子と先読みの計測)(背景。手順の根拠にはしない)

対象にするのは、仕様の変更を承認したコミット `452cd10` が足したか変えた見出しの要求だけである。mutation.md では、冒頭、[終了コード](../spec/mutation.md#終了コード)、[実行の流れ](../spec/mutation.md#実行の流れ)、[fork](../spec/mutation.md#fork)([fork の前に開いた接続](../spec/mutation.md#fork-の前に開いた接続)を含む)、[単独での実行](../spec/mutation.md#単独での実行)、[mutant の実行](../spec/mutation.md#mutant-の実行)、[実行し直し](../spec/mutation.md#実行し直し)、[余分に survived が出る場合](../spec/mutation.md#余分に-survived-が出る場合)、[mutant の状態](../spec/mutation.md#mutant-の状態)、[タイムアウト](../spec/mutation.md#タイムアウト)、[結果が変わったテスト](../spec/mutation.md#結果が変わったテスト)、[出力](../spec/mutation.md#出力)。他の見出しの要求は、このブランチで既に実装済みである。mutation.md の [見送った案](../spec/mutation.md#見送った案)、[決めていないこと](../spec/mutation.md#決めていないこと)、[任せたこと](../spec/mutation.md#任せたこと) は作るものを足さないが、選び方を縛る(特に「任せたこと」の各行は、この計画の判断の前提である)。

## 方針と理由

### 今の実装と、試作

- 今の実装は、mutant の実行でも、テスト1件ごとに子を fork する(`crates/ptest-runner/src/mutate.rs` の `run_mutants`)。親はテストファイルごとに1つで、作業のスレッド(`in_threads`)がテストファイルを1つずつ受け持つ。この骨組み(テストファイルごとの作業、親の起動 `start_counting`、`fork`、`verdict_of`、`Verdict` と最後のタイムアウトの実行し直し)は残し、`run_mutants` の中身と、子とのやり取りを改める。
- 新しい形の使い捨ての試作が、ブランチ `poc/mutant-fork`(コミット `73b540f` まで)にある。`git diff f1bb6c1 poc/mutant-fork` で読める。計測に使ったものであり、仕様ではない。仕様と違うところは仕様に従う。試作から移してよいのは、仕組み(拡張の演算子の記録と回数、子の中でテストを続けて実行するループ、`run_order`、先読みの読み込みの順の決め方)だけである。
- 試作の環境変数(`PTEST_POC_GROUP`、`PTEST_POC_SKIP`、`PTEST_POC_SKIP_STATUS`、`PTEST_POC_PL`、`PTEST_POC_PRELOAD*`、`PTEST_POC_CCACHE*`、`PTEST_POC_GROUP_LOG` など)と、それによる切り替え、ログの書き出しは、製品に1つも入れない。
- 試作と仕様の、分かっている違い(どれも仕様に従う):
  1. ファイル単位の子の上限時間: 試作はテストごとの上限の合計(`timeout` まで)を子1つに使った。仕様は、テスト1件ごとの上限を、結果が返るたびに数え直す([タイムアウト](../spec/mutation.md#タイムアウト))。
  2. `#[Isolated]` のテスト: 試作は他のテストと同じ子で実行した。仕様は、その前後でファイル単位の子を分ける([fork](../spec/mutation.md#fork))。
  3. 省いた循環参照の回収: 試作は子が終わるまで行わなかった。
  4. 結果が変わったテストの出力(`changed` の行、`tests_changed`)と `unexecuted` が、試作には無い。
  5. 構文解析の使い回し(`PTEST_POC_CCACHE`、拡張の `ccache` 関連の約 1,000行)は見送った案である。移さない。
  6. 先読みは、試作では `PTEST_POC_PL=1` で有効になり、データを環境変数のディレクトリのファイル、`posix_getppid()`、`flock` でやり取りした。製品では、設定 `preload`(既定 `false`)で有効にし、データは本体と php ワーカーのやり取り(`crates/ptest-runner/src/protocol.rs`)で渡す([設定](../spec/config.md#ptest-が作るファイル)の「`.ptest/` の外にファイルを作らない」と、[fork](../spec/mutation.md#fork) の「pcntl 拡張と posix 拡張は要らない」のため)。

### 順番の理由

演算子の記録(手順1)が無いと mutant のテストが決まらず、ファイル単位の子(手順2)は失敗したテストの実行し直しが無いと誤った killed を出す。だから、記録 → ファイル単位の子と失敗したテストの実行し直し → 演算子を実行しなかったテストの実行し直し → 子を分ける場合と回収 → 接続の確認、の順にする。各手順の終わりで `cargo test --workspace` が通る状態を保つ。mutation.md の形が全て揃って通った(手順6)後に、先読み(手順7〜9)に入る。先読みは mutation.md の形の上に足すものなので、逆の順では、先読みの有無の比較ができない。

`changed` の行は、[実行し直し](../spec/mutation.md#実行し直し)の確認の行が出力まで含むので、最初に `failed_after_others` が出る手順2で出力の仕組みごと作る。

### 仕様が決めていないことへの仮の答え

仕様が決めておらず、実装に判断が要るもの。どれも、覆す条件が満たされたら変える。

| 番号 | 仮の答え | 理由と根拠 | 覆す条件 |
|---|---|---|---|
| 仮1 | 単独で成功したテストの結果に演算子の記録が無ければ、ptest の不具合として実行を中止する(`ProblemKind::Internal`) | [mutant の実行](../spec/mutation.md#mutant-の実行)が「単独で成功したテストには、必ず演算子の記録がある」と書く。記録が無いのは本体と php ワーカーの食い違いで、今の `protocol_problem`(`mutate.rs` 1169行)と同じ扱いにした | 記録の無いテストを「全ての演算子を実行した」とみなして実行を続けたい、と言われたとき |
| 仮2 | `changed` の行は、実行し直しの結果を判定に使ったときだけ記録する。他のテストファイルで killed が決まった後に終わった実行し直しは、記録しない | [mutant の実行](../spec/mutation.md#mutant-の実行)の「実行中の子の結果は使わない」を、実行し直しのテスト1件の子にも当てはめた | 判定に使わなかった実行し直しで見つけた変化も出したい、と言われたとき |
| 仮3 | ファイル単位の子が、指示した全てのテストの結果を返した後に、終わりを返さずに止まった場合は、最後のテストが失敗したものとして、そのテストを失敗したテストの実行し直しにかける。最後の結果の後に終わりを待つ上限は、最後のテストの上限を、その結果が届いた時から数え直したものとし、超えたら止めて同じ扱いにする | 試作の形(`poc/mutant-fork` の `run_mutants_grouped` の「全ての結果を返した後に止まった子も…最後のテストの失敗にする」)。killed は実行し直しで決めるので、判定を誤らせない。[タイムアウト](../spec/mutation.md#タイムアウト)は、結果が返るたびに次の上限を数え始めると書くだけで、最後の結果の後の上限を決めていない | 止まったことを無視したい、と言われたとき |
| 仮4 | ファイル単位の子の中で回収を省いていたら、子は、終わる前に必ず(指示したテストを全て実行したときも、失敗したテストで終わるときも)、最後に実行したテストの後に、省いた回収を行う。作り直しを求めたテストでは、今の `TestFunction` が境界で既に回収するので、そのままでよい。表に出た失敗と出力は、その最後のテストの結果に入れ、その回収はそのテストの上限時間の中で行う(そのテストの結果は回収の後に返すか、本体が後から足す。上限を数え直さない) | [循環参照の回収を省く場合](../spec/test-run.md#循環参照の回収を省く場合)の「ワーカーに配るファイルがもう無くなったとき…そのワーカーが最後に実行したテストの結果に入る(そのテストの結果は、この回収を終えてから出す)」と「持ち越した回収が上限時間を超えたら…その回収を待っていたテストの結果に、タイムアウトの失敗を足す」を、ファイル単位の子に当てはめた。今の `ptest run` は `Command::Collect`(`crates/ptest-runner/src/pool.rs` 572行)と `TestFunction::collectPending`(`php/src/worker.php` 1691行)で行う | 回収を、子の最後ではなく別の時点で行いたい、と言われたとき |
| 仮5 | `#[Isolated]` のテスト関数だけのファイル単位の子では、`ptest run` の `#[Isolated]` のプロセスと同じく、境界の回収を省かない(`Cycles::neverSkip()`) | `ptest run` は `#[Isolated]` のプロセスに `isolated` を付けて `Cycles::neverSkip()` を呼ぶ(`php/src/worker.php` 587〜588行)。[fork](../spec/mutation.md#fork) の「`ptest run` のワーカーと同じように」に合わせた | 省くかどうかを他の子と同じにしたい、と言われたとき |
| 仮6 | 宣言だけのファイルかどうかと、そのファイルの継承元・実装するインターフェース・使うトレイトは、本体(Rust、`ptest-core` が既に使う `php-rs-parser`)が、実行ごとに1回判定する。判定した一覧(パスと、宣言済みになっている必要がある名前)を、やり取りで先読みする親に渡し、親が読み込む順を決めて読み込む | 判定の方法は [任せたこと](../spec/mutation-preload.md#任せたこと) で任されている。試作は php のトークナイザで親ごとに判定し、結果をファイルに置いて共有した。製品はファイルを置けない(上の違い6)ので、1回の判定で済む本体に置いた。判定の決まりを `ptest-core` の単体テストで確かめられる | 試作と同じく php 側で判定したい、と言われたとき |
| 仮7 | 宣言だけのファイルの判定で、`declare` は文の形(`declare(...);`)なら中身を問わず認める。ブロックの形(`declare(...) { }`、`enddeclare`)と `namespace X { }` の形は、中身が宣言だけなら認める | [先読みするファイル](../spec/mutation-preload.md#先読みするファイル)は `namespace` と `declare` を形を限らずに挙げる。試作の判定は `declare(strict_types=...)` と `namespace X;` だけを認めていて、仕様より狭い。ブロックは中身で判定すれば、仕様の「最上位に…だけがある」と同じ意味になる | 試作と同じ狭い判定にしたい、と言われたとき |
| 仮8 | 先読みの途中の失敗とは、読み込みが例外を投げた、親が止まった(同じ名前のクラスの宣言は fatal error で php が終わる。下の根拠)、先読みが設定の `timeout` を超えた、のどれかである。どれも実行を中止せず、その親を止めて使わない。warning、notice、deprecation は失敗にせず、出力もしない | `class A {}` を持つ2つのファイルを続けて `include` すると、PHP 8.5.13 で `Fatal error: Cannot redeclare class A` になり、`try` で捕まえられずに終了コード 255 で終わった(この計画を書くときに実行して確認)。上限は、テストファイルの読み込みと同じく `timeout` にした(`start_counting` 588行)。warning を失敗にしないのは試作の形で、そのために結果が変わるテストは[事前の実行](../spec/mutation-preload.md#事前の実行)が見つける | 先読みの warning を失敗にしたい、または出力したい、と言われたとき |
| 仮9 | 先読みの途中で失敗した親と、テストファイルを読み込めなかった先読みする親について、「そのファイルの全てのテスト」は、仕様の文のとおり、そのファイルの全てのテストとし、`differs_with_preload` の行も全てに出す。ただし `#[Skip]` のテストは除く | `#[Skip]` のテストは実行されないので、テストとして扱われない([単独での実行](../spec/mutation.md#単独での実行)も除く) | `#[Skip]` のテストも出したい、または mutant の実行で使うテストだけに絞りたい、と言われたとき |
| 仮10 | 単独での実行の子は、`preload = true` の実行でだけ、自分が読み込んだファイル(fork した時点で親が読み込み済みだったものを除く)を返す。本体はそれを全てのテストファイルの分だけ合わせる | [有効にする条件](../spec/mutation-preload.md#有効にする条件)の「`preload` が `false` の実行は、この仕様のどの動きもしない」。試作の `Preload::record` は `get_included_files()` の差で同じものを取った | なし(仕様の文から決まる) |

## 変えてよい範囲

- `ext/ptest.c`、`ext/php_ptest.h`
- `php/src/worker.php`
- `crates/ptest-runner/src/mutate.rs`、`protocol.rs`、`worker.rs`、`pool.rs`(`Reply` の網羅の `match` に新しい返事を足すため)、`lib.rs`
- `crates/ptest-core/src/config.rs`、`crates/ptest-core/src/` の下の新しいモジュール(先読みの判定。仮6)、`crates/ptest-core/src/lib.rs`
- `crates/ptest/src/main.rs`(`MutateReporter` の実装と集計)、`crates/ptest/src/output.rs`
- テスト: `crates/ptest/tests/mutate.rs`、`crates/ptest/tests/support/`、`crates/ptest-core/tests/`、`crates/ptest-runner/tests/`、各ファイルの中の単体テスト
- 仕様(`docs/spec/`)と用語集は変えない。

## 手順の順番と前提

手順1 → 2 → 3 → 4 → 5 → 6(ここまでが mutation.md)→ 7 → 8 → 9(先読み)。各手順は、前の手順が全て終わっていることを前提にする。どの手順も、試す前に `cargo build` が通る状態から始める。テストの支援コードは、C の拡張を `target/tmp/ptest-ext/` に自分でビルドする(最初のビルドは遅い)。

## Step 1 — 単独での実行で演算子を記録し、mutant のテストだけを実行する

目的: 単独での実行で、テストごとに実行した mutant の演算子を記録し、mutant のテストが無い mutant を実行せずに survived(`unexecuted`)にする。仕様: [単独での実行](../spec/mutation.md#単独での実行)、[mutant の実行](../spec/mutation.md#mutant-の実行)(mutant のテストの定義)、[mutant の状態](../spec/mutation.md#mutant-の状態)、[出力](../spec/mutation.md#出力)(`unexecuted`)、[実行の流れ](../spec/mutation.md#実行の流れ)の 2、[役割](../spec/extension.md#役割)の5つ目。

- 拡張: 記録を始める関数と、記録した mutant の番号を取り出して消す関数を足す。試作の `Coverage::record()`、`Coverage::seen()` と、`m()` と `ptest_operator()` の中の `ptest_see()` の呼び方(置き換えが2つある比較は N と N + 1、`&&` と `||` はジャンプの位置で見つけた番号)を移してよい。`ptest.mutate` が設定された php ワーカーでだけ働かせる。
- php: 単独での実行の子(mutant 0 のテスト1件の子)で、通過記録と同じ区間(前準備、本体、片付け)の記録を取り、結果と一緒に返す。
- 本体: `Alone` に記録を持たせ、mutant の行を通る単独で成功したテストを、その mutant の番号を記録に持つものに絞る。絞った後が空なら、実行せずに survived とし、`MutantOutcome` に `unexecuted` を持たせる。仮1。`excluded_tests`、`load_only`、`no_tests` の条件は、記録を使わずに今のまま決める。
- 出力: `MutantLine` に `unexecuted`(常に出す真偽値)を足す。
- この手順では、mutant の実行は今のテスト1件ごとの子のまま、mutant のテストだけを実行する。

前提: なし。
変えてよい範囲: `ext/`、`php/src/worker.php`、`protocol.rs`、`pool.rs`、`mutate.rs`、`main.rs`、`output.rs`、`crates/ptest/tests/mutate.rs`。
終わりの条件: 下のテストが通り、`cargo test --workspace` が通る。
示し方: テスト。`crates/ptest/tests/mutate.rs` に、[mutant の状態](../spec/mutation.md#mutant-の状態) の2つ目の確認(`if ($x > 10 && $y * 2 > 100)` を `$x` が 1 でだけ呼ぶ)のテストを書き、RED を見てから実装する。`*` の mutant が `survived` で `unexecuted` が `true`、終了コード 1、`$x > 10` の mutant の `unexecuted` が `false` であることを確かめる。同じテストで、`*` の mutant が `no_tests` でないこと(同じ見出しの2つ目の反例)も確かめる。
任せること: 記録を結果の項目にするか別の返事にするか。番号の集合の形。
止めて戻す条件: 拡張の記録が、`&&` と `||` の右側で、行を通っても実行されない演算子を記録してしまい、それを拡張の中で区別できない場合。

## Step 2 — ファイル単位の子と、失敗したテストの実行し直し、結果が変わったテストの出力

目的: mutant の実行を、テストファイルごとのファイル単位の子で行い、子の中で失敗したテストをテスト1件の子で実行し直して判定し、`failed_after_others` を `changed` の行で出す。仕様: [fork](../spec/mutation.md#fork)(子の2つの形)、[mutant の実行](../spec/mutation.md#mutant-の実行)、[実行し直し](../spec/mutation.md#実行し直し)の 1、[タイムアウト](../spec/mutation.md#タイムアウト)、[結果が変わったテスト](../spec/mutation.md#結果が変わったテスト)、[出力](../spec/mutation.md#出力)(`changed`、`tests_changed`)、[終了コード](../spec/mutation.md#終了コード)。

- やり取り: fork の指示に、テスト1件の子のための今の形に加えて、続けて実行する複数のテストを渡せるようにする。子は、渡された順に、テストファイルに書いた順(試作の `run_order`)でテストを実行し、テスト1件ごとに結果を返し、失敗したテストがあればそこで終わる。
- 本体の `Worker`(`worker.rs`): ファイル単位の子のために、テスト1件ごとの上限の並びを受け取り、結果(`Reply::Result`)が届くたびに次のテストの上限を数え始める読み方を足す。子がタイムアウトで止まったら、結果を返していない最初のテストのタイムアウトである。試作の「合計を子1つに使う」形にはしない(上の違い1)。上限の値は今と同じ `min(timeout, 単独での時間 × TIMEOUT_FACTOR + TIMEOUT_EXTRA)`。
- 本体の `run_mutants`: mutant ごと、テストファイルごとに、mutant のテストを書いた順に並べてファイル単位の子で実行する。子の中で失敗したテスト(異常終了とタイムアウトでは、結果を返していない最初のテスト)を、同じ mutant を有効にしたテスト1件の子で実行し直す。失敗なら killed(`killed_kind` は実行し直しの種別)。タイムアウトなら `Verdict::TimedOut`(最後の実行し直しの中では killed)。成功なら、そのテストより後のテストを、新しいファイル単位の子で続ける。仮3。killed が決まったら、残りを実行しない。
- 最後のタイムアウトの実行し直し(`run` の `again`)も、同じ流れで mutant の実行を最初から行う。
- 結果が変わったテスト: 実行し直しで成功したテストを、`failed_after_others` として記録する。同じテストの同じ変わり方は1回だけ、起きた mutant のうち1件の ID を添える。仮2。`MutateReporter` に結果が変わったテストを渡す口を足し、JSONL の `changed` の行と text の行を出し、集計に `tests_changed` を足す。終了コードは変えない。
- `#[Isolated]` と、テストの境界の作り直しは、この手順ではまだ扱わない(手順4)。既存の `#[Isolated]` のテストが通らなくなる場合は、手順4の分け方だけをこの手順で先に作ってよい(手順4のテストは手順4で書く)。

前提: 手順1。
変えてよい範囲: `php/src/worker.php`、`protocol.rs`、`worker.rs`、`pool.rs`、`mutate.rs`、`main.rs`、`output.rs`、`crates/ptest/tests/mutate.rs`、`crates/ptest-runner/tests/`。
終わりの条件: 下のテストが通り、既存のタイムアウトのテストを含めて `cargo test --workspace` が通る。
示し方: テスト。`crates/ptest/tests/mutate.rs` に次を書き、RED を見てから実装する。
- [実行し直し](../spec/mutation.md#実行し直し)の1つ目の確認(テスト a1、a2): mutant が `survived` で、a2 の `changed` の行が `change` `failed_after_others` で出る。同じ見出しの反例(子の中の失敗を実行し直さずに killed にしない)も、このテストが確かめる。
- [結果が変わったテスト](../spec/mutation.md#結果が変わったテスト)の確認: 同じプロジェクトに `add` を呼ぶ別の関数の mutant を足し、a2 の `changed` の行が1つであること。集計の `tests_changed` が `changed` の行の数と等しいこと([出力](../spec/mutation.md#出力)の `summary` の行の定義)も確かめる。
- 既存の `a_mutant_that_timed_out_once_is_judged_by_running_it_again` は、新しい形ではファイル単位の子でタイムアウトし、実行し直しで成功して終わるので、最後の実行し直しまで届かない。[タイムアウト](../spec/mutation.md#タイムアウト)の反例(並列の実行の中でタイムアウトになっただけの mutant を、最後に実行し直さずに killed にしない)を確かめるように、ファイル単位の子と実行し直しの両方で眠り、最後の実行し直しでは速く終わるように作り直す。
- テスト1件ごとの上限([タイムアウト](../spec/mutation.md#タイムアウト)の文が決めているが、確認の行は無い): 同じファイルに、単独で約 1 秒かかるテストと約 10 ミリ秒で終わるテストがあり、どちらも mutant の演算子を実行し、mutant を有効にすると後者だけが約 0.5 秒かかるようになるとき、その mutant は `killed`(`killed_kind` は `timeout`)になる。上限を合計にする試作の形では survived になるので、RED になる。
- 既存の `a_mutant_that_makes_a_loop_endless_is_killed_by_timeout_well_before_the_configured_limit`([タイムアウト](../spec/mutation.md#タイムアウト)の確認)が通ること。
任せること: やり取りの項目の名前と形。`Worker` の新しいメソッドの形。`changed` の行を出す時点(見つけ次第でも最後でもよい)と text の行の見た目。実行し直しの子を、ファイル単位の子と同じ親から fork するか。
止めて戻す条件: テスト1件ごとの上限を数え直す読み方が、子の標準出力の読み込み(`talk_to_child` の `result_output`)と両立せず、結果ごとの出力が混ざる場合。

## Step 3 — 演算子を実行しなかったテストの実行し直し

目的: ファイル単位の子の中で、mutant の演算子を1回も実行せずに成功したテストを、テスト1件の子で実行し直す。仕様: [実行し直し](../spec/mutation.md#実行し直し)の 2、[結果が変わったテスト](../spec/mutation.md#結果が変わったテスト)(`passed_after_others`)、[役割](../spec/extension.md#役割)の5つ目。

- 拡張: 有効な mutant の演算子が実行された回数を数え、取り出すと 0 に戻す関数を足す(試作の `Coverage::executed()` と `ptest_executed`)。
- php: ファイル単位の子で、テストごとに数え始め、結果と一緒にそのテストの回数を返す。
- 本体: 回数が 0 で成功したテストを、同じ mutant を有効にしたテスト1件の子で実行し直す。失敗なら killed で、`passed_after_others` を記録する。タイムアウトなら `Verdict::TimedOut`。成功なら何もしない。
- 2つの実行し直しのどちらを先に行うかは、任せる(仕様が定めない)。

前提: 手順2。
変えてよい範囲: 手順2と同じものと、`ext/ptest.c`、`ext/php_ptest.h`。
終わりの条件: 下のテストが通り、`cargo test --workspace` が通る。
示し方: テスト。[実行し直し](../spec/mutation.md#実行し直し)の2つ目の確認(テスト b1、b2): mutant が `killed`、`killed_by` が b2、b2 の `changed` の行が `change` `passed_after_others` で出る。同じテストで、その mutant だけを対象にした実行(`--id`)の終了コードが 0 であることも確かめる([終了コード](../spec/mutation.md#終了コード)の「結果が変わったテストがあったことだけでは、終了コードを変えない」。確認の行は無い)。
任せること: 回数を結果の項目にするか別の返事にするか。
止めて戻す条件: なし。

## Step 4 — `#[Isolated]` の前後で子を分ける、作り直しで続ける、省いた回収

目的: ファイル単位の子の中を、`ptest run` のワーカーと同じテストの境界で動かす。仕様: [fork](../spec/mutation.md#fork)(`#[Isolated]`、テストの境界、作り直し、`#[CasesFrom]`)、[テスト間の状態](../spec/test-run.md#テスト間の状態)、[テストの境界](../spec/test-run.md#テストの境界)、[循環参照の回収を省く場合](../spec/test-run.md#循環参照の回収を省く場合)。

- 本体: `RunTest::isolated` が `Some` のテスト関数の前でファイル単位の子を終え、そのテスト関数の mutant のテスト(全ての組)だけのファイル単位の子で実行し、その後ろのテストを新しいファイル単位の子で続ける。仮5。
- 子: テストの境界が作り直しを求めたら(`TestFunction::run` が false を返したら)、そこで終わる。本体は、結果を返したテストより後のテストを、新しいファイル単位の子で続ける。
- 子: 回収を省いていたら、仮4のとおり、最後のテストの後に行う。

前提: 手順3。
変えてよい範囲: `php/src/worker.php`、`protocol.rs`、`worker.rs`、`pool.rs`、`mutate.rs`、`crates/ptest/tests/mutate.rs`、`crates/ptest-runner/tests/`。
終わりの条件: 下のテストが通り、既存の `an_isolated_test_runs_in_a_child_without_starting_a_new_process`、`cases_from_is_called_once_per_case_and_once_more_in_children_and_never_in_the_parent` を含めて `cargo test --workspace` が通る。
示し方: テスト。[fork](../spec/mutation.md#fork) の2つ目の反例(mutant の実行で、`#[Isolated]` のテストが、同じファイルの前のテストが静的プロパティに入れた値を読めてはならない)を書く。前のテストが静的プロパティに値を入れて関数を呼び、`#[Isolated]` のテストが同じ関数を呼んでから静的プロパティが初期値であることを検証するとき(どちらも関数の結果は検証しない)、その関数の mutant が `survived` で、`#[Isolated]` のテストの `changed` の行が出ないこと。仕様の文が決めているが確認の行の無い次の2つも、テストにする: `#[Isolated]` のテストの後ろのテストが、前のテストの静的プロパティの値を読めない(同じ形で、後ろのテストに `changed` の行が出ない)。テストの境界が作り直しを求めた後も、残りのテストが実行される(既存の `a_mutant_that_makes_cases_from_leave_an_unremovable_output_buffer_is_killed` の外せない出力バッファの作り方を使い、後ろのテストが mutant を killed にする)。省いた回収には、仕様の確認の行が無く、作りやすい形も無いのでテストを足さない。最後の報告に、確認の行の無い要求として書く。
任せること: 分け方を決めるコードの置き場所。
止めて戻す条件: 子の中で省いた回収を最後のテストの結果に入れると、`ptest run` と違う時点でデストラクタが動くことが分かり、[循環参照の回収を省く場合](../spec/test-run.md#循環参照の回収を省く場合)と矛盾する場合。

## Step 5 — どの親も、最初の fork の直前に開いた接続を確かめる

目的: mutant の実行の親と実行し直しの親も、単独での実行の親と同じく、最初の fork の直前に開いた接続を確かめる。仕様: [fork の前に開いた接続](../spec/mutation.md#fork-の前に開いた接続)。

- 今は、単独での実行の親(`alone_file` の `LoadHits` の返事)だけが `check_connections` を呼び、`start_parent` は数を捨てる(`mutate.rs` 541行)。mutant の実行と最後の実行し直しで起動する親も、最初の fork の前に、準備ファイルの読み込みの前、後、テストファイルの読み込みの後のソケットの数を比べて、同じ扱い(中止、または `allow_inherited_connections` での通知と起動し直し)にする。

前提: 手順4。
変えてよい範囲: `mutate.rs`、`php/src/worker.php`、`protocol.rs`、`crates/ptest/tests/mutate.rs`。
終わりの条件: 既存の接続のテスト(`a_connection_the_bootstrap_leaves_open_stops_the_run_before_any_mutant` から `a_parent_with_inherited_connections_is_started_again_after_a_child_listing_cases_times_out` まで)と `cargo test --workspace` が通る。
示し方: テスト。[fork の前に開いた接続](../spec/mutation.md#fork-の前に開いた接続)の1つ目の確認を、mutant の実行の親に当てはめたテストを書き、RED を見てから実装する。準備ファイルが、2回目に読み込まれたときだけ TCP の接続を開いて変数に残す(読み込みの回数は、既存のテストと同じく `MARKS` のファイルで数える)プロジェクトで、テストファイル1つ、`--workers 1` で実行すると、終了コード 2、`error` の行の `kind` が `connection` で終わり、mutant の行が出ない。今は `start_parent` が数を捨てるので、最後まで実行されて RED になる。
任せること: 確認を `start_counting` の中に入れるか、呼び出し側に置くか。
止めて戻す条件: なし。

## Step 6 — mutation.md の形の検査

目的: 先読みに入る前に、mutation.md の形が全て揃って、検査が全て通ることを確かめる。仕様: [終了コード](../spec/mutation.md#終了コード)、[出力](../spec/mutation.md#出力)。

前提: 手順5。
変えてよい範囲: 検査の失敗を直すための、手順1〜5の範囲のファイル。
終わりの条件: 下のコマンドが全て成功する。試作の環境変数の名前が、`git grep PTEST_POC_ -- ext php crates` で1件も見つからない。
示し方: 確認のコマンド。プロジェクトのルートで順に `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`(数分かかる)。
任せること: なし。
止めて戻す条件: 既存のテストの期待が新しい仕様と食い違う場合は、仕様の見出しを根拠にそのテストを直す。ただし、仕様の確認の行に当たるテストの検証している条件を変えないと通らない場合は、止めて戻す。

## Step 7 — 設定 `preload`

目的: 設定の項目 `preload`(真偽値、既定 `false`)を読み、`false` では何も変えない。仕様: [設定の項目](../spec/config.md#設定の項目)、[有効にする条件](../spec/mutation-preload.md#有効にする条件)。

- `Config` に `preload` を足し、`allow_inherited_connections` と同じく真偽値以外は設定の誤りにする。`MutateOptions` から読めるようにする。
- 仮10の、単独での実行の子が読み込んだファイルを返す仕組みは、`preload = true` のときだけ動くように、ここで足してよい(使うのは手順9)。

前提: 手順6。
変えてよい範囲: `crates/ptest-core/src/config.rs`、`mutate.rs`、`main.rs`、`php/src/worker.php`、`protocol.rs`、`pool.rs`、`crates/ptest/tests/mutate.rs`、`crates/ptest-runner/tests/`。
終わりの条件: 下のテストが通り、`cargo test --workspace` が通る。
示し方: テスト。
- `config.rs` の単体テストで、`preload = true` が読めて、`preload = 1` が設定の誤りになること([設定](../spec/config.md#設定の項目)の「型の違う値があれば、実行前のエラー」)。
- [有効にする条件](../spec/mutation-preload.md#有効にする条件)の確認: `preload` を書かないプロジェクトと `preload = false` を書いたプロジェクトで、mutant ごとの `status`、`changed` の行のテストと変わり方の組み合わせ、集計の件数が同じで、`differs_with_preload` の行が無い。手順2のテスト a1、a2 のプロジェクトを使うと、`changed` の行を含めて比べられる。この手順の前は `preload` が知らない項目で設定の誤りになるので、RED になる。
任せること: なし。
止めて戻す条件: なし。

## Step 8 — 宣言だけのファイルの判定

目的: 先読みするファイルを、宣言だけのファイルに限り、読み込む順のための依存を出す。仕様: [先読みするファイル](../spec/mutation-preload.md#先読みするファイル)。仮6、仮7。

- `ptest-core` に、ファイルの内容から「宣言だけか」と「宣言済みになっている必要がある名前(継承元、実装するインターフェース、使うトレイト。同じファイルで宣言するものを除く)」を返す関数を足す。名前の解決(`namespace`、`use` の別名、完全修飾名)は試作の `Preload::judge` を参考にしてよい。

前提: 手順7。
変えてよい範囲: `crates/ptest-core/src/` の新しいモジュールと `lib.rs`、`crates/ptest-core/tests/`。
終わりの条件: 下のテストが通る。
示し方: テスト。`ptest-core` の単体テストで、[先読みするファイル](../spec/mutation-preload.md#先読みするファイル)が挙げる最上位の要素(`namespace`、`use`、`declare`、属性と修飾子、名前のあるクラス・インターフェース・トレイト・enum・関数、`const`)だけのファイルが宣言だけと判定され、最上位に `if`、`return`、関数の呼び出し、`require` があるファイルと、無名クラスや無名関数の式があるファイルが宣言だけでないと判定されること。継承元、インターフェース、トレイトの名前が、`use` の別名を解決して返ること。
任せること: モジュールの名前、返す値の形、構文解析の誤りのあるファイルの扱い(先読みしない側に倒す)。
止めて戻す条件: `php-rs-parser` が、仕様の挙げる要素のどれかを区別できない場合。

## Step 9 — 先読みする親、事前の実行、`differs_with_preload`

目的: `preload = true` の実行で、先読みする親を使い、事前の実行で先読みを使わないテストを見つけて出力する。仕様: [先読みするファイル](../spec/mutation-preload.md#先読みするファイル)、[事前の実行](../spec/mutation-preload.md#事前の実行)、[先読みを使わないテスト](../spec/mutation-preload.md#先読みを使わないテスト)、[余分に survived が出る場合](../spec/mutation-preload.md#余分に-survived-が出る場合)、[実行の流れ](../spec/mutation.md#実行の流れ)の 3、[結果が変わったテスト](../spec/mutation.md#結果が変わったテスト)、[fork の前に開いた接続](../spec/mutation.md#fork-の前に開いた接続)。

- 本体: 単独での実行の後、全てのテストファイルの子が読み込んだファイル(仮10)を合わせ、手順8で判定して、宣言だけのものの一覧を作る。
- 先読みする親: テストファイルを読み込んだ後に、その一覧を、読み込み済みのものを除き、宣言済みにする必要のある名前が全て宣言済み(オートローダーを起こさずに調べる)になったものから順に読み込み、進まなくなったら残りを読み込まない。仮8の失敗では、その親を止めて使わない。先読みの後、最初の fork の前に、手順5と同じ接続の確認を行う。
- 事前の実行: 全てのテストファイルについて事前の実行を終えてから、mutant の実行に入る(テストファイルごとに混ぜると、先読みする親が接続を見つけて中止したときに、他のファイルの mutant が実行済みになり、[fork の前に開いた接続](../spec/mutation.md#fork-の前に開いた接続)の「中止になった実行では、mutant は1件も実行されていない」に反する)。mutant の実行で使うテストを全て、先読みした親から fork したテスト1件の子で、mutant を無効にして、上限 `timeout` で実行する。成功か失敗かが単独での実行と違ったテストと、仮8、仮9の場合のテストを、先読みを使わないテストにし、`changed` の行(`change` `differs_with_preload`、`mutant` なし)で出し、`tests_changed` に数える。
- mutant の実行: 指示するテストに先読みを使わないテストが無いファイル単位の子は、先読みする親から fork する。それ以外のファイル単位の子、実行し直しのテスト1件の子、最後のタイムアウトの実行し直しは、先読みしない親から fork する。同じテストファイルの先読みする親と先読みしない親は、同じ作業のスレッドが持ち(同じ `PTEST_WORKER`)、同時に子を持たせない。

前提: 手順8。
変えてよい範囲: `php/src/worker.php`、`protocol.rs`、`worker.rs`、`pool.rs`、`mutate.rs`、`main.rs`、`output.rs`、`crates/ptest/tests/mutate.rs`。
終わりの条件: 下のテストが通り、手順6と同じ3つのコマンドが全て成功し、`git grep PTEST_POC_ -- ext php crates` が何も見つけない。
示し方: テスト。`crates/ptest/tests/mutate.rs` に次を書き、RED を見てから実装する。
- [先読みするファイル](../spec/mutation-preload.md#先読みするファイル)の確認: 最上位にクラス `Foo` の宣言だけがあるファイルについて、`class_exists(Foo::class, false)` が偽であることを検証するテスト(対象の mutant のテスト)と、`Foo` を使う別のテストがあるとき、`preload = true` で前者が `differs_with_preload` で出る。`Foo` のファイルの最上位に関数の呼び出しを足すと、出ない。
- [先読みを使わないテスト](../spec/mutation-preload.md#先読みを使わないテスト)の確認: 対象の mutant のテストが、他のテストが使うクラスのファイルを `require` で読み込むプロジェクトで、`preload = true` で、そのテストが `differs_with_preload` で出て、mutant ごとの `status` が `preload = false` のときと同じ。
任せること: 先読みする親と先読みしない親をいつ起動し、いつまで使うか([任せたこと](../spec/mutation-preload.md#任せたこと))。一覧を親に渡すやり取りの形。
止めて戻す条件: 先読みで読み込んだ計装済みのファイルの、最上位の `const` の評価などで、親の読み込みの間の通過記録(`load_only` の判定に使うもの)が変わる場合(単独での実行の親は先読みしないので変わらないはずだが、変わったら仕様の「通過記録…は、先読みの有無で変わらない」と矛盾する)。

## 確かめる対応

| 仕様の見出し | 手順 | 確かめるもの |
|---|---|---|
| mutation.md [単独での実行](../spec/mutation.md#単独での実行)、[mutant の状態](../spec/mutation.md#mutant-の状態)、[出力](../spec/mutation.md#出力)(`unexecuted`) | 1 | `unexecuted` の確認のテスト |
| mutation.md [fork](../spec/mutation.md#fork)、[mutant の実行](../spec/mutation.md#mutant-の実行)、[実行し直し](../spec/mutation.md#実行し直し)、[結果が変わったテスト](../spec/mutation.md#結果が変わったテスト)、[出力](../spec/mutation.md#出力)(`changed`、`tests_changed`) | 2、3 | a1/a2、b1/b2、`changed` の行が1つの確認のテスト |
| mutation.md [タイムアウト](../spec/mutation.md#タイムアウト) | 2 | 既存の止まらないループのテストと、作り直したタイムアウトのテスト |
| mutation.md [fork](../spec/mutation.md#fork)(`#[Isolated]`、作り直し) | 4 | `#[Isolated]` の反例のテスト、後ろのテストのテスト、作り直しのテスト |
| mutation.md [fork の前に開いた接続](../spec/mutation.md#fork-の前に開いた接続) | 5、9 | 2回目の読み込みで接続を開く準備ファイルのテスト、既存の接続のテスト |
| mutation.md [終了コード](../spec/mutation.md#終了コード)、全体 | 6 | 検査の3つのコマンド |
| config.md [設定の項目](../spec/config.md#設定の項目)、mutation-preload.md [有効にする条件](../spec/mutation-preload.md#有効にする条件) | 7 | 設定の単体テスト、既定と `false` が同じ結果のテスト |
| mutation-preload.md [先読みするファイル](../spec/mutation-preload.md#先読みするファイル) | 8、9 | 判定の単体テスト、`class_exists` のテスト |
| mutation-preload.md [事前の実行](../spec/mutation-preload.md#事前の実行)、[先読みを使わないテスト](../spec/mutation-preload.md#先読みを使わないテスト) | 9 | `require` のテスト |

## 実装者に任せること(計画全体)

- 型、関数、やり取りの項目の名前と、ヘルパーの切り出し方。
- text 形式の見た目([出力](../spec/mutation.md#出力)の内容が出ていればよい)。
- 拡張の中の記録のデータ構造。
- 既存のテストのうち、テスト1件ごとの子を前提にした数え方(子や準備ファイルの読み込みの回数など)をしているものの作り直し。仕様の確認の行に当たるテストの検証している条件は変えない。

## 止める条件

- 仕様と矛盾する判断が要るとき(仕様を直す必要がある)。計画と矛盾するとき。
- 実際の php で、仕様の前提(子の中の作り直し、`#[Isolated]` の分け方、先読みの順の決め方など)が成り立たないことが、実行して分かったとき。推測で仕様と違う形にしない。
- 仮の答えを変えたくなったとき。仮の答えの表の「覆す条件」に当たらない限り、そのまま実装する。

## 検査のコマンド

プロジェクトのルートで: `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。

## 対象外

- 見送った案(構文解析の使い回し、OPcache の共有、先読みしたクラスを調べたテストの検出、テストファイルごとの先読みの集合、mutant ごとの新しいプロセスなど)。
- 仕様の変更、用語集の変更、`docs/notes/` の更新。
- 試作の計測用のログと環境変数。
- `ptest run` の動き(`#[Isolated]` の扱い、回収の省き方)の変更。
