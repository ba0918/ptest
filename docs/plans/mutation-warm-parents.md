# ptest mutate を、テストを実行し終えた親から fork する形にする実装計画

## 目的

`ptest mutate` を、[mutation の仕様](../spec/mutation.md)の新しい実行の形(親が全てのテストを1回実行し、その親から mutant ごとに子を fork する)で動かし、前の形(テストを実行していない親、単独での実行、ファイル単位の子とテスト1件の子での実行し直し、先読み、開いた接続での中止、`changed` の行)を、コード、設定の項目、出力、テストから無くす。

## 仕様

この計画が根拠にする仕様。どの手順でも、仕様の文を写さずに見出しで参照する。実装する前に、参照された見出しを必ず読むこと。

- [mutation](../spec/mutation.md)(主な仕様)
- [設定](../spec/config.md) の [設定ファイル](../spec/config.md#設定ファイル)(知らない項目は実行前のエラー)と [設定の項目](../spec/config.md#設定の項目)(`preload` と `allow_inherited_connections` の行が無くなった)
- [ptest の拡張](../spec/extension.md) の [役割](../spec/extension.md#役割) の5つ目の項目(演算子の一覧と、テスト1件の間に実行された回数を取り出す)
- [出力](../spec/output.md) の [test の行](../spec/output.md#test-の行)(`status` の値)、[summary の行](../spec/output.md#summary-の行)
- mutation.md から参照される [テストの実行](../spec/test-run.md) の [並列実行](../spec/test-run.md#並列実行)、[ワーカーの起動](../spec/test-run.md#ワーカーの起動)、[テストファイルの読み込みの失敗](../spec/test-run.md#テストファイルの読み込みの失敗)、[実行の中止](../spec/test-run.md#実行の中止)、[テスト1件の実行順](../spec/test-run.md#テスト1件の実行順)、[テストの境界](../spec/test-run.md#テストの境界)、[循環参照の回収を省く場合](../spec/test-run.md#循環参照の回収を省く場合)、[テスト間の状態](../spec/test-run.md#テスト間の状態)、[異常時の動き](../spec/test-run.md#異常時の動き)
- 用語集 [CONTEXT.md](../../CONTEXT.md)(killed、survived、通過記録を取る実行、2回目に失敗するテスト、親、mutant のテスト)
- 方式の根拠にした計測: [実行済みの親から fork する形の計測](../notes/mutation-measurements.md#実行済みの親から-fork-する形の計測)(背景。手順の根拠にはしない。ゲートの比較にだけ使う)

対象にするのは、仕様の変更を承認したコミット `3a5bb9a` が足したか変えた見出しの要求である(`git show 3a5bb9a -- docs/spec` で読める)。mutation.md では、冒頭、[終了コード](../spec/mutation.md#終了コード)、[実行の中止](../spec/mutation.md#実行の中止)、[計装](../spec/mutation.md#計装)、[実行の流れ](../spec/mutation.md#実行の流れ)から[出力](../spec/mutation.md#出力)までの全ての見出し、[速さの基準](../spec/mutation.md#速さの基準)、[作らないもの](../spec/mutation.md#作らないもの)。[mutant の ID](../spec/mutation.md#mutant-の-id)、[確認済みの記録](../spec/mutation.md#確認済みの記録)、[差分の実行](../spec/mutation.md#差分の実行)、[対象と mutant の種類](../spec/mutation.md#対象と-mutant-の種類)は既に実装済みで、作り直さない(新しい流れのために呼び出し方が変わる所だけ合わせる)。[見送った案](../spec/mutation.md#見送った案)、[決めていないこと](../spec/mutation.md#決めていないこと)、[任せたこと](../spec/mutation.md#任せたこと)は作るものを足さないが、選び方を縛る。「任せたこと」のうち、決めた形を書いた行(配り方、`unexecuted` の範囲、mutant なしでの実行の上限、ソケットを比べる時点、`#[CasesFrom]` の関数の呼び方、測る時間の範囲、中止と killed の扱い、JSONL の項目の名前など)は要求として扱い、蒸し返さない。

## 方針と理由

### 今の実装と、試作

- このブランチのコードは、前の仕様を実装している。`crates/ptest-runner/src/mutate.rs` の `run` が、単独での実行(`alone_file`。テストファイルごとに親を起動し、テスト1件ごとに子を fork する)、先読みの事前の実行(`pre_run_file`)、mutant の実行(`run_mutants`。テストファイルごとの、テストを実行していない親から、ファイル単位の子を fork し、失敗したテストと演算子を実行しなかったテストを `run_again` でテスト1件の子で実行し直す)、最後のタイムアウトの実行し直し、の順に行う。
- 残して使える仕組み: 親の起動と読み込み(`start_counting`)、子の fork と結果の受け取り(`Worker::fork_run`、`fork_child`、`read_unit`、`verdict_of`)、テストごとの上限(`limit_of`、`TIMEOUT_FACTOR`、`TIMEOUT_EXTRA`)、判定の記録(`Judged`、`Verdict`、`settle`)、ソケットの数え方(php の `sockets()`、`Command::Sockets`)、拡張の演算子の記録(`Coverage::record()`、`Coverage::operators()`)と回数(`Coverage::executed()`)。拡張(`ext/`)は、新しい形でも変えずに済むはずである(演算子の一覧と回数は既にある)。
- 新しい形の使い捨ての試作が、ブランチ `poc/mutate-warm`(コミット `1ce810d`)にある。`git diff main...poc/mutate-warm` で読める。マージ、cherry-pick、変更はしない。移してよいのは仕組みだけである: 親がテストを自分で実行する指示(`WarmBegin`、`run_in_parent`)、複数のテストファイルを1つの親に順に読み込ませる形(`load_more`)、親を残して mutant の実行で使う形(`kept`)、mutant ごとに子を fork し、失敗を mutant なしで確かめる流れ(`run_mutants_warm` の `PTEST_POC_CONFIRM` の分岐)、最後の実行し直しの下限(`PTEST_POC_FLOOR_MS`)と、上限を超えたテストの mutant なしでの実行(`PTEST_POC_CONFIRM_TIMEOUT`)。
- 試作の次のものは移さない: 環境変数 `PTEST_POC_*` と、それによる切り替え、`POC-*` のログ、`main.rs` の時刻の出力。結果が変わらないテストを省く仕組み(`PTEST_POC_DIFF`、`differed`、`observe`、`ext/ptest.c` の差分の全て。[決めていないこと](../spec/mutation.md#決めていないこと)の1行目)。最後の実行し直しの直前に時間を測り直す形(`PTEST_POC_RECAL`。[見送った案](../spec/mutation.md#見送った案))。親をテストファイルごとに持つ形(試作の既定。見送った案)。
- 試作と仕様の、分かっている違い(どれも仕様に従う。計測の記録の「試作と仕様の違い、確認していないこと」の節にもある): `#[Isolated]` のテストを他のテストと同じ子で実行する。親を起動し直さない。2回目に失敗するテストと、子の中で演算子を実行しなかったテストを出力しない。`load_more` は読み込みの失敗で実行を中止する(仕様は `ptest run` と同じく、そのファイルのテストを失敗にして新しい親で続ける)。`warmed_parent` は、試作で親が無くなったときに、テストを実行し直して親を作る(仕様の起動し直しとは条件と除外が違う)。

### 順番の理由と、速さのゲート

この変更の理由は速さで、余裕は小さい(大きい対象で、試作の決めた形が 30.8〜33.0 秒、上限を超えたテストを mutant なしでも実行する形が 30.4〜36.2 秒に対して、同じ回の Infection が 35.7〜38.6 秒。[実行済みの親から fork する形の計測](../notes/mutation-measurements.md#実行済みの親から-fork-する形の計測)の「Infection との比較」の表)。だから、試作と同じ中心の流れ(親での通過記録を取る実行 → その親から fork する mutant ごとの子 → mutant なしでの実行 → 3 秒の下限と上限超過の確かめを持つ最後の実行し直し)を、最初に端から端まで動かす(手順2〜4)。その直後の手順5をゲートにする: 実装者はそこで止まり、オーケストレーターが大きい対象を測る。試作の範囲から大きく外れたら、作業を止める。

時間を足すだけの仕組み(`#[Isolated]` のテストのための親、親の起動し直し、開いた接続を持つ親の起動し直し、実行中の子を終わらせる仕組み)は、ゲートの後に1つずつ足す(手順6〜9)。それぞれ別のコミットにし、実装者は止まらずに進み、報告に各手順のコミットを書く。オーケストレーターは、そのコミットで大きい対象を測り直す。

前の仕様の機能を消す作業のうち、時間に関わらず、後の書き換えを小さくするもの(先読み、`allow_inherited_connections`、開いた接続での中止)は、最初(手順1)に行う。

### 途中の手順で、仕様と違うまま残すもの

中心の流れを先に通すために、次のものは、決めた手順まで仕様と違う。仕様との矛盾として扱わず、そのまま進むこと。

| 違い | 残る手順 | 直す手順 |
|---|---|---|
| mutant の実行が、前の形(テストファイルごとの、テストを実行していない親から、ファイル単位の子)のまま | 2 | 3 |
| 最後の実行し直しに、3 秒の下限と、上限を超えたテストの mutant なしでの実行が無い | 3 | 4 |
| `#[Isolated]` のテストを、テストを実行した親の中と、他のテストと同じ子で実行する | 2〜5 | 6 |
| 通過記録を取る実行の途中で作り直した親を、起動し直さずにそのまま使う(作り直しの前のテストを実行していない) | 2〜6 | 7 |
| ソケットを比べる時点が前の形のまま。開いた接続を持つ親を、mutant の実行の子が止まっても起動し直さない | 3〜7 | 8 |
| killed が決まったか、タイムアウトになったときに実行中だった他の親の子が、指示した全てのテストを実行してから終わる(killed の後の結果は使わない) | 3〜8 | 9 |

既存のテストのうち、この表の違いだけが理由で通らないものは、直す手順まで通らなくてよい。各手順の終わりの条件の「`cargo test --workspace` が通る」は、そのようなテストを `--skip` で除いて通ることを指す。除いたテストの名前と、どの違いのためかを、その手順の報告に書く。この表の違いと関係なく通らないテストは、除いてはならない。

### 既存のテストの扱い

既存のテストは、検証している決まりが新しい仕様にまだあれば残し(名前と、`tests_failed_alone` などの消える名前の参照だけ直す)、仕様が無くした決まりなら消し、仕様が逆にした決まりなら新しい決まりのテストに書き直す。テストの本文を読んで判断すること。計画を書いたときに読んで決めたものを、手順ごとに挙げる(下の各手順の「示し方」)。挙げていないテストで同じ判断が要るものは、同じ基準で扱い、報告に書く。

### 仕様が決めていないことへの仮の答え

仕様が決めておらず、実装に判断が要るもの。どれも、覆す条件が満たされたら変える。

| 番号 | 仮の答え | 理由と根拠 | 覆す条件 |
|---|---|---|---|
| 仮1 | 通過記録を取る実行のテスト1件の時間は、本体が測る: テストの実行を指示した時(同じ指示の中の2件目からは、前の結果が届いた時)から、そのテストの結果が届くまで。`#[CasesFrom]` のテストでは、指示から組の一覧(`Cases`)が届くまでの時間を、組ごとの時間に足す | [タイムアウト](../spec/mutation.md#タイムアウト)は、測る範囲を「前準備の始まりから、テストの境界を終えて結果を返すまで」とし、子の中では結果が返るたびに上限を数え始める。php が結果に入れる `duration_ns` は前準備、本体、片付けだけで、境界を含まない。本体の時刻で測れば、子の中で上限を当てはめる範囲(`Worker::fork_run` が結果の到着ごとに次の上限を数え始める)と同じになる | 時間を php の側で測りたい、と言われたとき |
| 仮2 | 親に配るテストファイルは、`#[Skip]` でないテストを1件以上持つファイルだけとし、それをパスの順に並べて、先頭から親に順番に配る | 今の `run` の `alone_jobs` と同じ選び方。全てのテストが `#[Skip]` のファイルは、実行するテストが無い。[通過記録を取る実行](../spec/mutation.md#通過記録を取る実行)は「全てのテスト(`#[Skip]` のものを除く)」を実行するとだけ書く | 全てが `#[Skip]` のファイルも配って読み込ませたい、と言われたとき |
| 仮3 | 通過記録を取る実行で、`#[Isolated]` のテスト関数は、ファイルの中の順番の位置で、そのファイルのテストを実行していない親から fork した子で実行する。その間、そのファイルを配られた親はテストを実行せずに待つ | [テスト間の状態](../spec/test-run.md#テスト間の状態)の「`#[Isolated]` のテストは、ファイルの中での順番のとおりに実行する」と、[`#[Isolated]` のテスト](../spec/mutation.md#isolated-のテスト)の「その子は、そのテストファイルを配られた親が子を持っていない間にだけ実行する」(同じ `PTEST_WORKER` で2つのテストが同時に動かない)に合わせた | 通過記録を取る実行の中で、`#[Isolated]` のテストを並行して実行したい、と言われたとき |
| 仮4 | テストを実行していない親は、`#[Isolated]` のテストのあるファイルごとに、初めて要るときに起動し、そのファイルを配られた親を持つ作業のスレッドが、実行の終わり(最後の実行し直しの後)まで持つ | [任せたこと](../spec/mutation.md#任せたこと)が「いつ起動して、いつまで使うか」を任せている。終わりまで持てば、mutant ごとに起動し直す時間がかからない | 同時に残る php の数(メモリ)が問題になったとき |
| 仮5 | テストを実行していない親が、テストファイルの読み込みに失敗した場合: 通過記録を取る実行では、その `#[Isolated]` のテスト(全ての組)だけを読み込みの失敗にし、他のテストは、テストを実行した親での結果に従う。mutant の実行で初めて起動したときの失敗は、ptest の内部の問題として実行を中止する。起動し直し(手順7、8)での失敗は、仕様の[親を起動し直す場合](../spec/mutation.md#親を起動し直す場合)の3つ目の項目に従う(そのファイルの `#[Isolated]` のテストを2回目に失敗するテストにして、もう一度起動し直す) | 前者は [テストファイルの読み込みの失敗](../spec/test-run.md#テストファイルの読み込みの失敗)の `#[Isolated]` のプロセスの決まり。中止は、今の `Parents::get` が「単独での実行で読み込めたテストファイルを、mutant の実行で読み込めませんでした」で中止するのと同じ扱い。起動し直しは仕様が決めている | 初めての起動の失敗でも中止せずに、その mutant の判定に数えずに続けたい、と言われたとき |
| 仮6 | 2回目に失敗するテストの `test` の行の `duration_ms` と `worker` は、mutant なしでの実行(親の起動し直しで見つけたものは、その起動し直しの実行)のものにする | [出力](../spec/mutation.md#出力)は「同じ項目で、`failures` は mutant なしでの実行の失敗の内容」とだけ書く。失敗の内容と同じ実行の値にそろえた | 通過記録を取る実行の値を出したい、と言われたとき |
| 仮7 | 最後の実行し直しでは、mutant 1件の中でも、その mutant のテストを持つ親の子を、親ごとに順に(同時に1つだけ)実行する | [タイムアウト](../spec/mutation.md#タイムアウト)の「1件ずつ順に(並列にせずに)」と、下限 3 秒の理由(他の負荷で遅れただけのテストを killed にしない)から、mutant の中でも並列にしない形を選んだ。試作も、親ごとに順に実行した(`run_mutants_warm` を `number` 1 で順に呼ぶ) | mutant 1件の中では親ごとに並列に実行したい、と言われたとき |
| 仮8 | killed が決まったときに実行中の子を、実行中のテスト1件の終わりで終わらせる方法: 本体が、その子の接続に終わりの指示を書く。子は、結果を1件返すたびに、待たずに接続を調べ、指示があれば次のテストを始めずに終わる | [mutant の実行](../spec/mutation.md#mutant-の実行)の「実行中のテスト1件が終わったところで終わらせる」。結果ごとに本体の返事を待つ形は、テスト1件ごとに往復が1回増えて遅くなる(速さの余裕が小さい) | 子が結果ごとに本体の返事を待つ形にしたい、と言われたとき |
| 仮9 | ある mutant が並列の実行の中でタイムアウトになったとき、他の親で実行中のその mutant の子も、仮8と同じく、実行中のテスト1件の終わりで終わらせる(手順9)。その子が終わる前に返した失敗が、mutant なしでの実行を経て killed になったら、`TimedOut` を killed で置き換える | [タイムアウト](../spec/mutation.md#タイムアウト)の4つ目の項目(他の親の残りのテストは実行しない)と5つ目の項目(実行中だった他の親の子で killed が決まった場合は killed)。止め方は仕様が決めていないので、killed のときと同じにした | 実行中の子を、その場で止めたい、と言われたとき |
| 仮10 | 起動し直した親(手順7、8)がテストを実行するときの、テスト1件の上限は、設定の `timeout` にする | [親を起動し直す場合](../spec/mutation.md#親を起動し直す場合)は上限を決めていない。同じく mutant を無効にして全てのテストを実行する、通過記録を取る実行の上限に合わせた | 通過記録を取る実行で測った時間から上限を作りたい、と言われたとき |

## 作業の決まり

- `git push` はしない。フックを迂回したり無効にしたりしない。
- コミットは、このブランチ(`mutation-warm-parents`)にだけ行う。ファイルは1つずつ `git add <path>` で足し、1つのコミットには1つの関心事だけを入れる。コミットのメッセージは、リポジトリの既存の書き方に合わせて日本語で書く(`git log` を見ること)。
- コミットする内容に、ホームディレクトリから始まる絶対パスを入れない(コミットのフックが拒む)。
- このリポジトリのシェルの実行には制限がある: `sed -i`、glob かシェル変数を使う `rm`、`pkill`、シェル変数で作ったパスへのリダイレクトと切り詰めは拒否される。拒否されたコマンドは、言い換えて再試行したり回避したりしない。ファイルの変更は、ファイルの編集と書き込みのツールで行う。
- 何もインストールしない。ネットワークに接続しない。
- 試作のブランチ `poc/mutate-warm` は読むだけにする。

## 変えてよい範囲

- `crates/ptest-runner/src/mutate.rs`、`protocol.rs`、`worker.rs`、`pool.rs`(`CaseResult` などの網羅の `match` と、`ptest run` のワーカーの処理を共有する場合の切り出し)、`run.rs`(`Status` に値を足す場合)、`lib.rs`
- `php/src/worker.php`
- `crates/ptest-core/src/config.rs`、`crates/ptest-core/src/preload.rs`(削除)、`crates/ptest-core/src/lib.rs`、`crates/ptest-core/src/problem.rs`(使われなくなった `Connection` を消す場合)
- `crates/ptest/src/main.rs`(`MutateReporter` の実装、集計、終了コード)、`crates/ptest/src/output.rs`
- `ext/ptest.c`、`ext/php_ptest.h`(必要になった場合だけ)
- テスト: `crates/ptest/tests/mutate.rs`、`crates/ptest/tests/support/`、`crates/ptest-core/tests/`、`crates/ptest-runner/tests/`、各ファイルの中の単体テスト
- 仕様(`docs/spec/`)、用語集、`docs/notes/` は変えない。

## 手順の順番と前提

手順1 → 2 → 3 → 4 → 5(ゲート)→ 6 → 7 → 8 → 9 → 10。各手順は、前の手順が全て終わっていることを前提にする。各手順は、`cargo build` が通る状態から始め、1つ以上のコミットで終える。テストの支援コードは、C の拡張を `target/tmp/ptest-ext/` に自分でビルドする(最初のビルドは遅い)。

ゲート: 手順5の後、実装者は止まって報告する。オーケストレーターが、[実行済みの親から fork する形の計測](../notes/mutation-measurements.md#実行済みの親から-fork-する形の計測)の「手順」の節のとおりに、Laravel のサンプルの大きい対象を測る(サンプルはリポジトリに無い。オーケストレーターの環境にある)。試作の範囲から大きく外れていたら、作業を止める。続けるかどうかはオーケストレーターが決める。手順6〜9の後は、オーケストレーターが、その手順のコミットで測り直す。

## Step 1 — 先読み、`allow_inherited_connections`、開いた接続での中止を無くす

目的: 仕様が無くした設定の項目と、それに結び付いた仕組みを消し、開いた接続を見つけても実行を中止しないようにする。仕様: [作らないもの](../spec/mutation.md#作らないもの)の最後の項目、[設定ファイル](../spec/config.md#設定ファイル)、[設定の項目](../spec/config.md#設定の項目)、[開いた接続](../spec/mutation.md#開いた接続)の1つ目の項目。

- 設定: `Config` の `preload` と `allow_inherited_connections`、`Key` の2つの値を消し、書かれていたら、他の知らない項目と同じ実行前のエラーにする。
- 先読み: `crates/ptest-core/src/preload.rs` と `lib.rs` のその宣言、`Command::Preload`、`PreloadFile`、`Reply::Preloaded`、`Reply::PreloadFailed`、`Reply::Included`、`ChildRequest::Single` の `included`、php の `preload()` と子の `included` の処理、`mutate.rs` の先読みの全て(`preload`、`pre_run_file`、`declaration_files`、`note_included`、`all_without_preload`、`mark_unpreloadable`、`unpreloadable`、`Shared` の `included`、`preload`、`unpreloadable`、`Parents::preloaded`、`Single::Preloaded`、`Change::DiffersWithPreload`、`Alone::without_preload`)を消す。
- 開いた接続: `check_connections` は中止せず、通知も出さず、増えていた親のテストファイルを覚えるだけにする(今の `allow_inherited_connections = true` の動きから通知を除いたもの)。`restart_if_connected` の起動し直しは、この手順では今のまま残す(手順8で作り直す)。ソケットを調べられない環境の通知(`connection_check_unavailable`)は残す。中止の問題を作る処理と、使われなくなった `ProblemKind::Connection` を消す。

前提: なし。
変えてよい範囲: `crates/ptest-core/src/config.rs`、`preload.rs`、`lib.rs`、`problem.rs`、`crates/ptest-runner/src/mutate.rs`、`protocol.rs`、`worker.rs`、`pool.rs`、`php/src/worker.php`、`crates/ptest/src/main.rs`、`output.rs`、`crates/ptest/tests/mutate.rs`。
終わりの条件: 下のテストが通り、`cargo test --workspace` が通る。`git grep -n -e Key::Preload -e Key::AllowInheritedConnections -e 'config.preload' -e 'allow_inherited_connections:' -e Command::Preload -e PreloadFile -e 'fn preload' -- crates php ext` が何も見つけない(この手順で書く、知らない項目になることを確かめるテストの中の `preload =` と `allow_inherited_connections =` は残ってよい)。
示し方: テスト。
- RED を見てから実装する: `crates/ptest-core/src/config.rs` の単体テストで、`preload = false` と `allow_inherited_connections = true` が、それぞれ知らない項目の実行前のエラーになる。同じファイルの既存の単体テスト `preload_takes_a_boolean` と、2つの項目の既定値を確かめる部分は消す。`crates/ptest/tests/mutate.rs` の既存の `allow_inherited_connections_that_is_not_a_boolean_is_a_config_error` を、`allow_inherited_connections = true` が設定の誤り(`kind` が知らない項目のときと同じ)になる形に書き直す。
- RED を見てから実装する: 確認の16(下の「確かめる対応」の番号)。既存の `a_connection_the_bootstrap_leaves_open_stops_the_run_before_any_mutant` を書き直し、準備ファイルが TCP の接続を開いて残すプロジェクト(`connecting_project`)で、`ptest mutate` が `error` の行を出さずに終わり、終了コードが mutant の状態どおり(このプロジェクトでは 0)で、`notice` の行が無いことを確かめる。
- 消すテスト(仕様が無くした決まり): `a_run_without_preload_is_the_same_as_one_with_preload_set_to_false`、`a_test_that_checks_a_class_is_not_declared_yet_differs_with_preload_only_when_its_file_declares_only`、`a_test_that_requires_a_file_another_test_uses_differs_with_preload_and_keeps_the_statuses`、`mutants_run_in_children_of_a_preloading_parent_so_a_check_on_an_undeclared_class_lets_one_survive`、`a_parent_whose_preload_fails_is_not_used_and_every_test_of_its_file_differs_with_preload`、`a_connection_preloading_leaves_open_stops_the_run_naming_the_preload`、`instrumented_code_deleted_before_preloading_stops_the_run_naming_the_file`、`allowing_inherited_connections_runs_to_the_end_and_tells_about_them`、`allowing_inherited_connections_tells_about_a_connection_only_a_later_parent_opens`、`a_connection_a_test_file_leaves_open_stops_the_run_naming_that_file`、`a_connection_the_bootstrap_leaves_open_only_in_a_parent_running_mutants_stops_the_run`。`ptest-core` の `preload.rs` の単体テストも、モジュールと一緒に消す。
- `a_parent_with_inherited_connections_is_started_again_after_a_child_times_out` と `..._listing_cases_times_out` は、設定から `allow_inherited_connections = true` を除いて残す(手順8で書き直す)。`a_connection_opened_in_setup_and_closed_in_cleanup_does_not_stop_the_run` と `a_file_the_bootstrap_leaves_open_does_not_stop_the_run` は、中止しない決まりと矛盾しないので残す。
任せること: `check_connections` を残すか、覚えるだけの関数に置き換えるか。
止めて戻す条件: なし。

## Step 2 — 通過記録を取る実行を、親自身がテストを実行する形にする

目的: 単独での実行を無くし、`ptest run` と同じ数の親に、テストファイルをパスの順に順番に配り、親が fork せずに全てのテストを1回実行して、通過記録、演算子の記録、時間を取る。仕様: [通過記録を取る実行](../spec/mutation.md#通過記録を取る実行)、[実行の流れ](../spec/mutation.md#実行の流れ)の 1〜2 と後ろの3つの項目、[終了コード](../spec/mutation.md#終了コード)、[出力](../spec/mutation.md#出力)(`test` の行の `"failed"`、集計の `tests_failed`)、[役割](../spec/extension.md#役割)の5つ目、[タイムアウト](../spec/mutation.md#タイムアウト)の2つ目の項目(測る範囲)、[任せたこと](../spec/mutation.md#任せたこと)の `#[CasesFrom]` の関数の呼び方の行。仮1、仮2。

- 親の数は、[並列実行](../spec/test-run.md#並列実行)と同じ(`--workers` か設定の `workers` と、配るファイルの数の小さい方)。配り方は仮2。親1つを、作業のスレッド1つが持つ(`in_threads` のような、手の空いたスレッドが次の仕事を取る形にはしない。配り方が決まっているため)。
- 親は、起動と準備ファイルの読み込み(`start_counting`)の後、配られたファイルを配られた順に、1つ読み込んでは、そのテストをファイルに書いた順に、`ptest run` と同じ `Command::Run` で実行する。演算子の記録をテストごとに結果に入れさせる(試作の `WarmBegin` に当たる指示か、`Init` の項目。形は任せる)。読み込みの間に通った行は、ファイルを読み込むたびに取る(`LoadHits`)。
- テストの上限は設定の `timeout`。テストファイルの読み込みの失敗、異常終了、タイムアウト、テストの境界が求める作り直しでは、`ptest run` のワーカー(`crates/ptest-runner/src/pool.rs`)と同じ失敗の内容で報告し、新しい親を起動して続きから実行する(読み込みの失敗では次のファイルから。組の途中で止まった `#[CasesFrom]` のテストは `CasesRequest::Again` で続ける)。親に配るファイルがもう無くなったら、`ptest run` と同じく、省いた循環参照の回収(`Command::Collect`)を行い、その結果を最後のテストの結果に足す。
- 失敗したテストは、`ptest run` の `test` の行と同じ内容で、分かり次第出力する。失敗したテストは mutant のテストにしない。失敗したテストの通過記録は mutant の状態にだけ使い、タイムアウトか異常終了のものは使わない(今の `Alone::hits` が `None` になる扱いと同じ)。
- 親は、全てのテストを実行したら、演算子の記録を止め、テストを実行した親として、作業のスレッドに残す(この手順では、mutant の実行はまだ前の形なので、残した親は使わずに終わらせてよい。手順3で使う)。
- 消すもの: `alone_file` のテスト1件ごとの fork、`Single::Alone`、`ChildRequest::Single` の `record`、`#[CasesFrom]` の組の一覧だけを返す子(`CasesRequest::Provide`。親が `ptest run` と同じく関数を1回呼ぶので要らなくなる。`Pick` は子で使う)。
- 名前: `MutateReporter::failed_alone`、`MutateSummary::tests_failed_alone`、出力の集計の `tests_failed_alone` を、`tests_failed` に当たる名前にする(JSONL の項目名は `tests_failed`)。終了コードは、`tests_failed` が1以上なら 1。
- この手順の間、`#[Isolated]` のテストは親の中で他のテストと同じに実行し、作り直した親はそのまま使う(上の表)。

前提: 手順1。
変えてよい範囲: `mutate.rs`、`protocol.rs`、`worker.rs`、`pool.rs`、`run.rs`、`php/src/worker.php`、`main.rs`、`output.rs`、`crates/ptest/tests/mutate.rs`、`crates/ptest-runner/tests/`。
終わりの条件: 下のテストが通り(手順4で書く `#[CasesFrom]` の時間のテストを除く)、`cargo test --workspace` が通る(上の表の違いで通らないものを除く)。
示し方: テスト。`crates/ptest/tests/mutate.rs` に次を書き、RED を見てから実装する。
- 既存のテストの多くは、`marked_project()` の、どのテストも届かない mutant だけを持つプロジェクトで、単独での実行の子が1件ごとに fork されることに頼って、子の中の動きを確かめていた。新しい形では、届く mutant が無ければ子は fork されず、テストは親の中だけで動く。次のテストは、テストが届く mutant をプロジェクトに足し、印と検証を子の中でだけ行う(準備ファイルが記録した親の pid と比べて見分ける)形に、この手順で書き直す。検証している決まりは変えない: `shutdown_functions_and_destructors_of_the_parent_never_run_in_a_child_however_it_ends`(`dies` と `exits` は、mutant を有効にした子の中でだけ fatal error と `exit()` を起こすようにし、親を止めない。確認の9)、`a_mutant_that_makes_the_child_die_is_killed_as_a_crash_without_running_parent_shutdown_functions`(確認の9)、`ptest_worker_of_a_child_is_its_parents_and_differs_between_tests_running_at_once`([fork](../spec/mutation.md#fork) の `PTEST_WORKER` の項目)、`a_parent_that_stops_answering_after_a_child_ends_stops_the_run_at_the_timeout`(子が1つ以上 fork されるようにする)、`a_class_the_parent_did_not_use_is_loaded_in_the_child_when_used`、`cleanup_runs_in_the_child_before_the_result_and_its_failure_is_reported`、`the_bootstrap_is_loaded_fewer_times_than_tests_run_with_a_mutant`(確認の10と反例の21。単独での実行の子を数える前提を除き、準備ファイルの読み込みの回数が親の数と同じで、mutant を有効にした子の数より少ないことを確かめる)。書き直したテストは、親の数と読み込みの回数を固定しすぎない(手順7で、止まった親の起動し直しが読み込みを足す)。
- 確認の17: 既存の `a_test_that_reads_what_an_earlier_test_left_fails_alone_in_mutate_and_passes_in_run` を書き直す(仕様が逆にした決まり)。同じファイルの前のテストが静的プロパティに入れた値を読むテストが、失敗として出力されず、集計の `tests_failed` が 0。
- 確認の7: 既存の `tests_that_fail_alone_are_the_tests_that_fail_in_run_when_no_test_depends_on_another` を書き直す。`#[Isolated]` のテストが無く、他のテストファイルに頼るテストも無いが、同じファイルの前のテストに頼るテストと、検証が失敗するテストがあるプロジェクトで、`ptest mutate` が出す失敗したテストの ID が、`ptest run` の失敗したテストの ID と一致する。
- 確認の18、反例の19: 既存の `a_test_failing_alone_does_not_stop_mutants_from_running_and_survived_ones_are_reported` を書き直す。今の失敗するテスト `b_reads` は前のテストの静的プロパティに頼っており、新しい形では成功する(確認の17)。順番によらず失敗するテスト(`fail()` を呼ぶなど)に置き換え、そのテストが失敗として出て、survived の行も出て、終了コード 1 になることを確かめる。
- 配り方([通過記録を取る実行](../spec/mutation.md#通過記録を取る実行)の1つ目の項目。確認の行は無い): パスの順に A、B、C の3つのテストファイルを `--workers 2` で実行すると、A と C のテストは同じ親(テストの中で書いた `getmypid()` と `PTEST_WORKER` が同じ)で、B は別の親で実行される。A のテストを 0.5 秒眠らせる(手の空いた親が次のファイルを取る誤った形では、C が B の親に配られて RED になる)。
- 測る範囲の `#[CasesFrom]` の部分(仮1)のテストは、手順4で書く。手順2では時間の測り方だけを作る。
- 名前だけを直して残すテスト(検証している決まりは新しい仕様にもある): `a_project_whose_mutants_are_all_killed_and_whose_tests_all_pass_alone_ends_with_zero`、`the_summary_counts_tests_failed_alone_and_at_most_the_workers_asked_for`、`text_output_shows_the_survived_mutant_and_the_test_failed_alone`、`a_mutant_only_a_test_failing_alone_in_the_last_file_passes_is_excluded_tests_with_four_workers`、`tests_of_a_file_that_fails_to_load_and_a_test_whose_cases_from_throws_fail_alone`、`filtering_mutants_by_path_or_id_still_runs_every_test_alone`、`a_mutant_whose_line_only_tests_that_fail_alone_pass_is_excluded_tests_even_if_also_run_while_loading`、`tests_of_a_file_whose_loading_does_not_end_fail_alone_at_the_timeout`、`a_test_that_closes_its_connection_and_keeps_running_fails_alone_without_waiting_for_it`。`Run::failed_alone` の支援関数も名前を直す。
- 書き直すテスト: `a_test_that_does_not_end_times_out_alone_and_the_next_test_runs_in_the_same_parent`(次のテストの結果が付き、止まったテストと別の親で実行されたことだけを確かめる。子と準備ファイルの読み込みの回数は固定しない。[異常時の動き](../spec/test-run.md#異常時の動き))。`cases_from_is_called_once_per_case_and_once_more_in_children_and_never_in_the_parent`(組が届く mutant を足し、親はテスト関数1つにつき1回呼び、子は組を1つ実行するたびに1回呼ぶことを確かめる。[任せたこと](../spec/mutation.md#任せたこと)の行)。
- 消すテスト: `a_test_that_checks_a_static_property_is_initial_passes_after_one_that_sets_it`(`#[Isolated]` の無いこの形は、新しい仕様では通過記録を取る実行で失敗する。`#[Isolated]` を付けた形を、手順6で確認の12として書く)。`states_do_not_depend_on_the_number_of_workers`([実行の流れ](../spec/mutation.md#実行の流れ)が、結果が並列の数で変わり得るとした)。
任せること: 親にテストを実行させる処理を `mutate.rs` に書くか、`pool.rs` の処理を切り出して共有するか(どちらでも、失敗の内容と続け方が `ptest run` と同じであること)。演算子の記録を始める指示の形。
止めて戻す条件: 2つ目以降のテストファイルの読み込みの間に通った行を、それまでのテストの通過記録と分けて取れないことが分かった場合(php の `load_hits` の仕組みが、テストを実行した後の読み込みを想定していない場合)。

## Step 3 — mutant の実行を、通過記録を取った親から fork する子で行う

目的: mutant 1件につき、その mutant のテストを持つ親ごとに子を1つ fork し、子の中の失敗を mutant なしでの実行で確かめてから判定に使い、2回目に失敗するテストと、子の中で演算子を実行しなかったテストを出力する。前の形の mutant の実行と `changed` の行を消す。仕様: [fork](../spec/mutation.md#fork)、[mutant の実行](../spec/mutation.md#mutant-の実行)、[mutant なしでの実行](../spec/mutation.md#mutant-なしでの実行)、[子の中で演算子を実行しなかったテスト](../spec/mutation.md#子の中で演算子を実行しなかったテスト)、[余分に survived が出る場合](../spec/mutation.md#余分に-survived-が出る場合)、[mutant の状態](../spec/mutation.md#mutant-の状態)(`unexecuted`)、[タイムアウト](../spec/mutation.md#タイムアウト)の1、3、4、5つ目の項目、[実行の中止](../spec/mutation.md#実行の中止)の3つ目の段落、[出力](../spec/mutation.md#出力)、[終了コード](../spec/mutation.md#終了コード)。仮6。

- 手順2で残した親を、同じ作業のスレッドが使う(全ての親が通過記録を取る実行を終えてから始める)。スレッドは、判定が要る mutant を順に見て、自分の親が mutant のテストを持つものについて、子を1つ fork し、mutant を有効にして、その親が実行した順(ファイルは配られた順、テストはファイルに書いた順)に、mutant のテストを続けて実行させる。テストごとの上限は `limit_of`(手順2の時間から)。子は、テスト1件ごとに結果と、有効な mutant の演算子を実行した回数(`executed`)を返し、失敗したら終わる。他の親で killed が決まった mutant(`decided`)は、それ以上実行しない。
- 子の中の失敗(タイムアウト以外): そのテスト1件を、同じ親から fork した新しい子で、mutant を無効にして、上限を設定の `timeout` にして実行する。成功なら killed(`killed_by` はそのテスト、`killed_kind` は mutant を有効にした子の中での失敗の種別)。失敗(タイムアウトと異常終了を含む)なら、そのテストは2回目に失敗するテストである: 実行全体で1回だけ、`test` の行(`status` は `"fails_when_repeated"`、`failures` は mutant なしでの実行の失敗。仮6)を分かり次第出し、以後どの mutant でも実行せず、他の子の中でのそのテストの失敗も判定に使わない。その mutant の、そのテストより後のテストを、新しい子で続ける。
- 子の中のタイムアウト: 子を止め、その mutant を最後の実行し直しに回す(`Verdict::TimedOut`)。他の親の残りのテストは実行しない。既に killed なら killed のまま。
- テストの境界が作り直しを求めて子が終わったら、残りのテストを、同じ親の新しい子で続ける。
- 子の中で成功し、演算子を1回も実行しなかったテストを、mutant ごとに集め、その mutant が survived か accepted なら、`mutant` の行に `tests_not_reaching`(ID の順で先頭から10件)と `tests_not_reaching_total` を出す。それ以外の状態と、無いときは項目を出さない。
- `unexecuted` は、mutant のテストが1件も無い場合に加えて、mutant のテストが全て2回目に失敗するテストだった場合(実行する前に分かっていたものと、その mutant の実行の中で分かったもの)にも `true` にする。
- 実行の中止: mutant の実行の間に、親が子を fork できなかった場合と、親が(本体が止めたのでなく)終わった場合は、実行を中止する。今の `fork_child` の「親が止まったら1回だけ新しい親で起動し直す」(`retried`、`restart_parent`)を消す。
- 最後のタイムアウトの実行し直しは、この手順では、新しい子の形で、上限の決まりを変えずに行う(手順4で仕上げる)。
- 消すもの: `run_mutants` の前の形、`Parents`、`run_again`、`Settled::Taken` のうち使わなくなるもの、`Change`、`Changed`、`MutateReporter::changed`、`Shared::changes`、出力の `changed_line`、`changed_text`、集計の `tests_changed`。`ChildRequest` は、新しい子の形に合わせて整理する(テスト1件の子とファイル単位の子の区別が要らなければ1つにする)。
- 集計: `tests_fail_when_repeated` を足す。text 形式にも同じ内容を出す(見た目は任せる)。2回目に失敗するテストは、終了コードを変えない。`workers` は、[出力](../spec/mutation.md#出力)の定義どおり「同時に子を持っていた親の数の最大」にする(fork で増やし、回収で減らす共有の数を持ち、その最大を取る)。
- 2回目に失敗するテストの出力の説明は、[mutant なしでの実行](../spec/mutation.md#mutant-なしでの実行)の4つ目の項目のとおり、「mutant が無くても、親が1回実行した後の子の中で失敗した」ことと失敗の内容だけを伝え、原因を断定しない(text 形式の文言。`#[Isolated]` の文言は手順6)。

前提: 手順2。
変えてよい範囲: `mutate.rs`、`protocol.rs`、`worker.rs`、`pool.rs`、`run.rs`、`php/src/worker.php`、`main.rs`、`output.rs`、`crates/ptest/tests/mutate.rs`、`crates/ptest-runner/tests/`。
終わりの条件: 下のテストが通り、`cargo test --workspace` が通る(上の表の違いで通らないものを除く)。`git grep -n -e failed_after_others -e passed_after_others -e tests_changed -e failed_alone -- crates php` が何も見つけない。
示し方: テスト。`crates/ptest/tests/mutate.rs` に次を書き、RED を見てから実装する。
- 確認の22と反例の24: static の配列が空であることを検証してから `twice` の結果を足すテスト(`twice` の結果は検証しない)だけのプロジェクトで、`twice` の `+` を `-` にする mutant が survived、そのテストが `fails_when_repeated` の `test` の行で1回出て、終了コード 1。同じプロジェクトで `ptest run` は成功する。
- 2回目に失敗するテストを1回だけ出力し、以後実行しないこと([mutant なしでの実行](../spec/mutation.md#mutant-なしでの実行)の3つ目の項目)と、実行する前に分かっていた場合の `unexecuted`([mutant の状態](../spec/mutation.md#mutant-の状態)の最後の項目)。どちらも確認の行は無い: 上のプロジェクトの同じテストが、`twice` の2つの mutant(別の関数の `+` など、同じテストだけが届くもの)に届くようにする。`--workers 1` で、`fails_when_repeated` の行が1つだけで、`tests_fail_when_repeated` が 1、どちらの mutant も survived で `unexecuted` が `true`。そのテストの実行回数(ファイルの印で数える)が、通過記録を取る実行、最初の mutant の子、mutant なしでの実行の3回で、2件目の mutant では実行されない。
- 確認の23: 同じプロジェクトのそのテストの後ろに `twice` の結果を検証するテストを足し、`--verbose` で、mutant が killed、`killed_by` が足したテスト。
- 確認の25と反例の26: `cached_twice` が `twice` の結果を static 変数に覚えるプロジェクトで、`cached_twice(4)` が 8 であることを検証するテストについて、`twice` の `+` を `-` にする mutant が survived で、`tests_not_reaching` にそのテストが出る。同じ実行の、演算子に届く別の survived の mutant の行には `tests_not_reaching` が無い。
- 反例の11: 2つのテストの片方だけが mutant の行を通るプロジェクトで、通らない方のテストが実行された回数(テストの中でファイルに印を書いて数える)が、通過記録を取る実行の1回だけである。前の形もこれを満たすので、RED にはならない。後退を防ぐテストとして書く。
- 実行の中止の3つ目の段落(確認の行は無い): mutant を有効にした子の中のテストが、自分の親を止める(テストの支援コードに既にある `/proc/self/stat` から親の pid を読む関数を使い、`exec('kill -9 ' . $pid)` を呼ぶ。mutant が無効なら呼ばない)と、終了コード 2 で、`error` の行が出て終わり、準備ファイルの読み込みの回数が親の数と同じ(親を起動し直していない)。今の `fork_child` は親を1回起動し直すので、読み込みの回数で RED になる。
- 残すテスト: `each_test_in_a_file_unit_child_gets_its_own_time_limit`(子の中で、結果が返るたびに上限を数え始める決まり。手順4で書き直す)、`the_tests_after_one_whose_boundary_asks_for_a_new_worker_still_run_with_the_mutant`、手順2で書き直したテスト、`a_mutant_whose_operator_no_test_runs_is_survived_and_unexecuted_and_not_no_tests`(確認の28と反例の30)。
- 消すテスト: `a_test_that_fails_only_after_another_in_the_same_child_is_run_again_and_reported_as_failed_after_others`、`a_test_that_changes_with_two_mutants_is_reported_once_and_counted_in_the_summary`、`a_test_that_passes_without_running_the_operator_after_another_is_run_again_and_kills_the_mutant`(どれも `changed` の行の決まり)。`a_collection_skipped_in_a_file_unit_child_is_made_at_its_end_and_counts_for_its_last_test`(`changed` の行を確かめている。省いた回収をいつ行うかは[任せたこと](../spec/mutation.md#任せたこと)が任せている)。
- `a_test_after_an_isolated_one_does_not_see_what_a_test_before_it_left_while_mutants_run` は、`changed` の行に頼る部分があれば、この手順では `--skip` で除き(上の表の `#[Isolated]` の行)、手順6で書き直す。
任せること: 作業のスレッドが mutant を見る順。子への指示の形と、`ChildRequest` の整理のしかた。2回目に失敗するテストを覚える場所(スレッドの間で共有すること)。`fails_when_repeated` の text 形式の見た目。
止めて戻す条件: 子の中での失敗と mutant なしでの実行を、同じ親から fork できない(親の状態が、最初の子の後に変わる)ことが分かった場合。

## Step 4 — 最後の実行し直しの、3 秒の下限と、上限を超えたテストの mutant なしでの実行

目的: タイムアウトになった mutant を、他の mutant が全て終わった後に1件ずつ順に、上限の下限を 3 秒にして実行し直し、上限を超えたテストは mutant なしでも同じ上限で実行してから判定に使う。仕様: [タイムアウト](../spec/mutation.md#タイムアウト)の6〜10番目の項目、[mutant なしでの実行](../spec/mutation.md#mutant-なしでの実行)の冒頭、[余分に survived が出る場合](../spec/mutation.md#余分に-survived-が出る場合)の4つ目の項目。

- 実行し直しは、手順3の親をそのまま使い、mutant 1件ごとに、その mutant のテストを持つ親の子を、親ごとに順に(並列にせずに)実行する(仮7)。並列の実行でのその mutant の結果(`tests_not_reaching` を含む)は捨てる。
- 上限は、テストごとに `limit_of` の値と 3 秒の大きい方で、設定の `timeout` を超えない。
- 上限を超えたら、子を止め、そのテスト1件を、同じ親から fork した子で、mutant を無効にして、同じ上限で実行する。上限の中で成功したら killed(`killed_by` はそのテスト、`killed_kind` は `timeout`)。上限を超えたか失敗したら、2回目に失敗するテストとして手順3と同じに扱い、残りのテストを新しい子で続ける。
- タイムアウト以外の失敗は、手順3と同じ(上限は設定の `timeout`)。

前提: 手順3。
変えてよい範囲: `mutate.rs`、`crates/ptest/tests/mutate.rs`。
終わりの条件: 下のテストが通り、`cargo test --workspace` が通る(上の表の違いで通らないものを除く)。`git grep -n PTEST_POC_ -- crates php ext` が何も見つけない。
示し方: テスト。`crates/ptest/tests/mutate.rs` に次を書き、RED を見てから実装する。
- 確認の32: `usleep(($a - $b) * 1000)` を 500 と 499 で呼ぶテストで、`-` を `+` にする mutant が survived。
- 確認の33と反例の35: 同じプロセスでの1回目はすぐ終わり、2回目からは 5 秒待つテスト(`twice` を呼ぶが、結果は検証しない)だけのプロジェクトで、`twice` の `+` を `-` にする mutant が survived、`unexecuted` が `true`、そのテストが `fails_when_repeated` の `test` の行で出て、終了コード 1。同じプロジェクトで `ptest run` は成功する。
- 反例の34: 既存の `a_mutant_that_timed_out_once_is_judged_by_running_it_again` を新しい形に合わせて書き直す。テストが、通過記録を取る実行では速く、並列の実行の子では上限を超えて眠り、最後の実行し直しでは速い(実行の回数をファイルで数える)とき、mutant は survived。回数の想定は新しい形(通過記録を取る実行1回、並列の実行の子1回、最後の実行し直しの子1回)に合わせる。手順3の形でも survived になるので RED にはならない。後退を防ぐテストとして書く。
- 既存の `each_test_in_a_file_unit_child_gets_its_own_time_limit` を、下限 3 秒の後も意味を持つ形に書き直す: mutant を有効にすると後ろのテストだけが 3.5 秒眠るようにし、mutant は killed(`killed_kind` は `timeout`、`killed_by` は後ろのテスト)。テストごとの上限を合計にする誤った形では、前のテストの上限の分だけ後ろのテストが上限を超えず、RED になることを確かめる。
- 測る範囲の `#[CasesFrom]` の部分(仮1。確認の行は無い): `timeout` が 60 秒のプロジェクトで、`#[CasesFrom]` の関数が 3.5 秒眠り、組の本体は mutant の演算子を実行して数ミリ秒で終わり、結果を検証するとき、その mutant が killed(`killed_kind` は `assertion`)で、`fails_when_repeated` の行が無い。関数の時間を組の時間に足さない誤りでは、上限が約 0.1 秒になり、子の中で関数を呼び直すだけで上限を超え、最後の実行し直し(下限 3 秒)でも超え、mutant なしでも超えて、2回目に失敗するテストとして出て survived になる。手順2で作った測り方が正しければ RED にならないので、測り方を一時的に `duration_ns` に替えて RED を見てから戻すか、後退を防ぐテストとして書く。
- 確認の31の既存の `a_mutant_that_makes_a_loop_endless_is_killed_by_timeout_well_before_the_configured_limit` と、`a_mutant_that_makes_a_loop_endless_while_it_keeps_writing_output_is_killed_by_timeout` が通ること。
任せること: なし。
止めて戻す条件: なし。

## Step 5 — ゲート: 中心の流れの検査と、速さの計測

目的: ゲートの前に、中心の流れが検査を全て通る状態にし、オーケストレーターが速さを測れるようにする。仕様: [速さの基準](../spec/mutation.md#速さの基準)、[終了コード](../spec/mutation.md#終了コード)、[出力](../spec/mutation.md#出力)。

前提: 手順4。
変えてよい範囲: 検査の失敗を直すための、手順1〜4の範囲のファイル。
終わりの条件: 下のコマンドが全て成功し(`cargo test --workspace` は、上の表の違いで通らないものを除く)、作業がコミットされている。
示し方: 確認のコマンド。プロジェクトのルートで順に `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`(数分かかる)、`git grep -n PTEST_POC_ -- crates php ext`(何も見つけない)。
任せること: なし。
止めて戻す条件: 必ず、ここで止まって報告する。報告には、最後のコミット、`--skip` で除いたテストとその理由を書く。オーケストレーターが、[実行済みの親から fork する形の計測](../notes/mutation-measurements.md#実行済みの親から-fork-する形の計測)の手順で、大きい対象(mutant 217件)を測り、続けるかどうかを決める。

## Step 6 — `#[Isolated]` のテストを、テストを実行していない親から fork した子で実行する

目的: `#[Isolated]` のテストを、通過記録を取る実行でも mutant の実行でも、そのファイルのテストを実行していない親から fork した子で、テスト関数1つごとに実行する。仕様: [`#[Isolated]` のテスト](../spec/mutation.md#isolated-のテスト)、[fork](../spec/mutation.md#fork) の1つ目の項目(親の2つの形)、[通過記録を取る実行](../spec/mutation.md#通過記録を取る実行)の3つ目の項目、[mutant なしでの実行](../spec/mutation.md#mutant-なしでの実行)の4つ目の項目(`#[Isolated]` のテストの出力の文。「mutant が無くても、子の中で失敗した」)、[テスト間の状態](../spec/test-run.md#テスト間の状態)。仮3、仮4、仮5。

- テストを実行していない親: [ワーカーの起動](../spec/test-run.md#ワーカーの起動)と同じところまで(ライブラリ、準備ファイル、テストファイル1つ)を読み込んで待つ php ワーカー。`PTEST_WORKER` は、そのファイルを配られた親と同じ。起動と持ち方は仮4。
- 通過記録を取る実行: 仮3。テストを実行した親は、`#[Isolated]` のテストを実行しない。
- mutant の実行: その mutant の `#[Isolated]` のテストは、テスト関数1つごとに(組は全てを1つの子で)、テストを実行していない親の子で実行する。テストを実行した親の子とは別の子で、同じ作業のスレッドが順に実行する(同時に実行中の子が、テストを実行した親の数を超えない)。判定の決まりは他のテストと同じで、mutant なしでの実行も、テストを実行していない親から fork する。
- 回収: `#[Isolated]` のテストの子では、`ptest run` の `#[Isolated]` のプロセスと同じく、テストの境界の回収を省かない(今の `isolated` の `Cycles::neverSkip()`)。

前提: 手順5と、オーケストレーターがゲートで続けると決めたこと。
変えてよい範囲: `mutate.rs`、`protocol.rs`、`worker.rs`、`pool.rs`、`php/src/worker.php`、`crates/ptest/src/main.rs`、`output.rs`(`#[Isolated]` のテストの2回目に失敗するテストの文言)、`crates/ptest/tests/mutate.rs`。
終わりの条件: 下のテストが通り、`cargo test --workspace` が通る(上の表の違いで通らないもののうち、この手順で直したもの以外を除く)。この手順のコミットを報告に書く(オーケストレーターがそのコミットで測り直す)。
示し方: テスト。`crates/ptest/tests/mutate.rs` に次を書き、RED を見てから実装する。
- 確認の12: 静的プロパティに値を入れるテストと、その値が初期値であることを検証する `#[Isolated]` のテストが同じファイルにあるとき、`ptest mutate` の通過記録を取る実行で、どちらも失敗として出力されない(`tests_failed` が 0)。
- 反例の13: 既存の `an_isolated_test_does_not_see_what_an_earlier_test_of_its_file_left_while_mutants_run` を、`test` の行が1つも無く `tests_failed` が 0 であること(`#[Isolated]` のテストが通過記録を取る実行で成功し、mutant のテストになったこと)も確かめる形に直す。そうしないと、`#[Isolated]` のテストを親の中で実行する途中の形でも通ってしまう。`changed` の行に頼る部分は、mutant の状態と `fails_when_repeated` の行が無いことで確かめる形に直す。
- 逆の向き([`#[Isolated]` のテスト](../spec/mutation.md#isolated-のテスト)の2つ目の項目「`#[Isolated]` のテストが残した状態は、他のテストに見えず」): 手順3で除いた `a_test_after_an_isolated_one_does_not_see_what_a_test_before_it_left_while_mutants_run` を書き直す。`#[Isolated]` のテストが静的プロパティに値を入れ、その後ろの `#[Isolated]` でないテストが初期値であることを検証するとき、`tests_failed` が 0 で、その後ろのテストが届く mutant の行に `fails_when_repeated` が出ない。
- 既存の `an_isolated_test_runs_in_a_child_without_starting_a_new_process` を書き直す: `#[Isolated]` のテスト関数を2つ置き、どちらも届く mutant を2件置く(`#[Isolated]` のテストの実行が、通過記録を取る実行と mutant の実行を合わせて4回以上ある)。準備ファイルの読み込みの回数が、テストを実行した親の数と、`#[Isolated]` のテストのあるファイルの数の和を超えない(実行ごとに新しいプロセスを起動する形では超える)。
- `PTEST_WORKER`(確認の行は無い): `--workers 2` で2つのファイルを実行し、`#[Isolated]` のテストの子の中の `PTEST_WORKER` が、そのファイルを配られた親(同じファイルの `#[Isolated]` でないテストが書いた値)と同じである。途中の形でも満たすので、後退を防ぐテストとして書く。
任せること: テストを実行していない親を持つデータの形。
止めて戻す条件: なし。

## Step 7 — 通過記録を取る実行の途中で作り直した親を起動し直す

目的: mutant の実行で使う、テストを実行した親が、配られた全てのテストを実行し終えた状態になるように、作り直した親を起動し直す。仕様: [親を起動し直す場合](../spec/mutation.md#親を起動し直す場合)(1つ目の項目と、その後の段落の全て)、[実行の流れ](../spec/mutation.md#実行の流れ)の 2、[mutant の状態](../spec/mutation.md#mutant-の状態)の `unexecuted` の項目。

- 全ての親が通過記録を取る実行を終えた後に、途中で作り直した親を止め、新しい親を起動し直す。起動し直した親は、配られたファイルを最初から順に読み込み(通過記録を取る実行で読み込みに失敗したファイルは読み込まない)、そのテストを、親を止めたテスト(異常終了、タイムアウト、作り直しを求めたテスト)を除いて、mutant を全て無効にして1回実行する。この実行の記録と結果は使わない。
- この実行の途中で親がまた止まったら、止めたテスト(読み込みの失敗では、そのファイルの全てのテスト)を2回目に失敗するテストとして、1回だけ出力し(仮6)、以後どの mutant でも実行せず、起動し直しでも除いて、もう一度起動し直す。終了コード、mutant の状態の条件、既に決まった判定は変えない。
- テストを実行していない親を起動し直すときは、読み込みだけを行う。
- 起動し直しが全て終わってから、mutant の実行に入る。

前提: 手順6。
変えてよい範囲: `mutate.rs`、`crates/ptest/tests/mutate.rs`。
終わりの条件: 下のテストが通り、`cargo test --workspace` が通る(上の表の違いで通らないもののうち、この手順で直したもの以外を除く)。この手順のコミットを報告に書く。
示し方: テスト(仕様の文が決めているが、確認の行は無い)。`crates/ptest/tests/mutate.rs` に次を書き、RED を見てから実装する。
- 1つのファイルに、静的プロパティに値を入れるテスト X、`exit()` を呼ぶテスト Y、その後ろのテスト Z を置く。Z は、mutant の演算子を実行して結果を検証し、静的プロパティが X の入れた値なら、子の中でだけ(親の pid と違うことで見分ける)ファイルに印を書く。`--workers 1` の実行で、その印が書かれる(起動し直した親は X を実行しているので、その子に X の状態が見える)。起動し直しが無いと、作り直した親は X を実行していないので、印が書かれない。
- 通過記録を取る実行では成功し、同じプロセスかどうかにかかわらず2回目に実行されると `exit()` を呼ぶテスト W(1回目に、ファイルに印を書いて覚える)を、Y の後ろに置く。W は、どの mutant の演算子も実行しない(mutant のテストになると、mutant の子の中で2回目に実行され、起動し直しが無くても `fails_when_repeated` で出てしまう)。W が `fails_when_repeated` の `test` の行で1回だけ出て、集計の `tests_fail_when_repeated` が 1 になる。
- 手順2で書き直したテストのうち、親を止めるテスト(`a_test_that_does_not_end_times_out_alone_and_the_next_test_runs_in_the_same_parent`、`shutdown_functions_and_destructors_of_the_parent_never_run_in_a_child_however_it_ends` など)が、起動し直しで増える読み込みのために通らなくなったら、確かめている決まりを変えずに、回数の期待だけを直す。
- 起動し直した親の上限は仮10。
任せること: 起動し直しを、親ごとに並行して行うか。
止めて戻す条件: なし。

## Step 8 — 開いた接続を持つ親の起動し直し

目的: 親が、準備ファイルの読み込みの前と、最初の子を fork する直前とで、開いているソケットを比べ、増えていた親は、子がタイムアウトか異常終了で止まるたびに起動し直す。仕様: [開いた接続](../spec/mutation.md#開いた接続)、[親を起動し直す場合](../spec/mutation.md#親を起動し直す場合)の2つ目の項目、[mutant なしでの実行](../spec/mutation.md#mutant-なしでの実行)の1つ目の項目の後半、[fork](../spec/mutation.md#fork) の「子がタイムアウトか異常終了で止まっても、親は起動し直さない」の項目、[任せたこと](../spec/mutation.md#任せたこと)のソケットを比べる時点とソケットを調べられない環境の行。

- ソケットの比較: 今は準備ファイルとテストファイルの読み込みの前後で比べている(`start_counting` と `LoadHits` の `sockets`)。これを、準備ファイルの読み込みの前と、最初の子を fork する直前(テストを実行した親では、通過記録を取る実行と起動し直しの後。テストを実行していない親では、読み込みの後)の比較に変える。起動し直した親も、その親自身の2つの時点で比べる。
- 開いた接続を持つ親で、子がタイムアウトか異常終了で止まったら、その親を止め、手順7と同じ起動し直しをしてから続ける。その子の中の失敗(異常終了)を mutant なしで確かめるときは、起動し直した親から fork する。正常に終わった子の後は起動し直さない。開いた接続を持たない親は、子が止まっても起動し直さない。
- ソケットを調べられない環境では、通知を1回出し、どの親も開いた接続を持つ親として扱わない(今の通知を残す)。
- 今の `restart_if_connected`(テストファイル1つだけを読み込んだ親を起動する)を、この起動し直しに置き換える。

前提: 手順7。
変えてよい範囲: `mutate.rs`、`php/src/worker.php`、`protocol.rs`、`crates/ptest/tests/mutate.rs`。
終わりの条件: 下のテストが通り、`cargo test --workspace` が通る(上の表の違いで通らないもののうち、この手順で直したもの以外を除く)。この手順のコミットを報告に書く。
示し方: テスト。`crates/ptest/tests/mutate.rs` に次を書き、RED を見てから実装する。親の数は、`--workers 1`、`#[Isolated]` の無いテストファイル1つにして、1にする。
- 確認の14: 準備ファイルが、読み込まれるたびにファイルに1行足し、TCP の接続を開いて変数に残すプロジェクト(既存の `connecting_project` と `Server` を使う)で、`ptest mutate` が最後まで実行され、出力に接続のことが出ない。fatal error を起こす mutant が1件あると、その行数が親の数(1)より多い。
- 確認の15: 同じプロジェクトから接続を開く処理を除くと、行数が親の数(1)と同じ。途中の形でも満たすので、後退を防ぐテストとして書く。
- 準備ファイルでなくテストが開いて残した接続(仕様の「テストのどれが開いたものでも同じ」。確認の行は無い): 接続をテストの中で開いてグローバル変数に残す形でも、fatal error を起こす mutant が1件あると、行数が1より多い。
- 既存の `a_parent_with_inherited_connections_is_started_again_after_a_child_times_out` と `a_parent_with_inherited_connections_is_started_again_after_a_child_listing_cases_times_out` は、通過記録を取る実行の作り直し(`ptest run` と同じ)を確かめる形になっているので、上の3つと重なるなら消し、重ならない決まりを確かめているなら、その決まりに合わせて直す。
- 確認の16の手順1のテストが通ること。
任せること: ソケットの数を取る指示の形。
止めて戻す条件: なし。

## Step 9 — killed が決まったときの、実行中の子

目的: ある mutant の killed が決まったか、並列の実行の中でタイムアウトになったら、他の親で実行中のその mutant の子を、実行中のテスト1件の終わりで終わらせる。仕様: [mutant の実行](../spec/mutation.md#mutant-の実行)の最後の項目、[タイムアウト](../spec/mutation.md#タイムアウト)の4つ目と5つ目の項目、[任せたこと](../spec/mutation.md#任せたこと)の「killed が決まったときに実行中だった他の親の子を…」の行。仮8、仮9。

- killed かタイムアウトを決めた作業のスレッドが、その mutant の子を実行中の他のスレッドに知らせ、そのスレッドが、子の接続に終わりの指示を書く(仮8)。子は、結果を1件返すたびに、待たずに接続を調べ、指示があれば、次のテストを始めずに終わる。killed の後は、本体はその子の結果を判定に使わない。タイムアウトの後は、その子が終わる前に返した失敗を mutant なしでの実行で確かめ、killed になれば `TimedOut` を置き換える(仮9)。実行中のテストを途中で止めない。

前提: 手順8。
変えてよい範囲: `mutate.rs`、`worker.rs`、`php/src/worker.php`、`protocol.rs`、`crates/ptest/tests/mutate.rs`。
終わりの条件: 下のテストが通り、`cargo test --workspace` が通る(上の表の違いは全て直っているので、何も除かない)。この手順のコミットを報告に書く。
示し方: テスト(確認の行は無い)。`--workers 2` で、パスの順に2つのテストファイル A、B を置く(別々の親に配られる)。A のテストは、mutant を有効にすると失敗し、失敗の前にファイルに印 a を書く。B には、mutant のテストを2件置く: 1件目は、mutant を有効にした子の中でだけ(親の pid と違い、mutant の演算子の結果が変わったことで見分ける)、印 a ができるのを上限付き(例えば 10 秒)で待ってから 1 秒眠り、成功する。通過記録を取る実行では待たない。2件目は、実行されたら子の中でだけ印 b を書いて成功する。mutant は killed で、印 b が無い。仮8の仕組みが無いと、B の子が2件目まで実行するので、RED になる。1 秒は、A での mutant なしでの実行が終わって killed が決まるのを待つ余裕である。テストが不安定になる場合は、この余裕を広げる(仕様に確認の行は無いので、止めて戻さない)。
任せること: 他のスレッドへの知らせ方。終わりの指示の形。
止めて戻す条件: なし。

## Step 10 — 最後の検査

目的: 全ての手順の後で、前の形の名残が無く、検査が全て通ることを確かめる。仕様: [出力](../spec/mutation.md#出力)、[作らないもの](../spec/mutation.md#作らないもの)。

- `mutate.rs` の先頭のモジュールの説明など、コードのコメントに残った前の形の説明(単独での実行、ファイル単位の子、先読み、結果が変わったテスト)を、新しい形の説明に直すか消す。

前提: 手順9。
変えてよい範囲: 検査の失敗と名残を直すための、手順1〜9の範囲のファイル。
終わりの条件: 下のコマンドが全て成功する。
示し方: 確認のコマンド。プロジェクトのルートで順に `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`(何も除かない)、`git grep -n PTEST_POC_ -- crates php ext`(何も見つけない)、`git grep -n -e differs_with_preload -e failed_after_others -e passed_after_others -e tests_changed -e failed_alone -e '単独での実行' -e 'ファイル単位の子' -- crates php ext`(何も見つけない)。
任せること: なし。
止めて戻す条件: なし。

## 確かめる対応

番号は、[mutation.md](../spec/mutation.md) の `確認:` と `反例:` の行を、ファイルの先頭から数えた順番(1〜46)である。「残す」は既存のテストがそのまま確かめるもの、「直す」は既存のテストを書き直すもの、「新しい」は新しく書くもの。

| 番号 | 見出しと、その中で何番目の行か | 手順 | 示し方 |
|---|---|---|---|
| 1 | [終了コード](../spec/mutation.md#終了コード) 確認1 | 2 | 残す(名前を直す): `a_project_whose_mutants_are_all_killed_and_whose_tests_all_pass_alone_ends_with_zero` |
| 2 | 終了コード 確認2 | 2 | 残す: `one_survived_mutant_and_two_killed_ones_give_one_mutant_line_and_exit_one` |
| 3 | 終了コード 反例1 | 2 | 残す: `mutants_on_lines_no_test_passes_are_no_tests_and_keep_the_exit_code_zero` |
| 4 | [実行前のエラー](../spec/mutation.md#実行前のエラー) 確認1 | 10 | 残す: `since_outside_a_git_repository_is_a_git_error_while_a_plain_run_works` |
| 5 | [対象と mutant の種類](../spec/mutation.md#対象と-mutant-の種類) 確認1 | 10 | 残す: `crates/ptest-core/tests/mutation.rs` の `a_function_returning_a_sum_has_one_mutant_turning_plus_into_minus` |
| 6 | 対象と mutant の種類 反例1 | 10 | 残す: `crates/ptest-core/tests/mutation.rs` の `constant_expressions_top_level_statements_defaults_attributes_and_assert_have_no_mutant` |
| 7 | [計装](../spec/mutation.md#計装) 確認1 | 2 | 直す: `tests_that_fail_alone_are_the_tests_that_fail_in_run_when_no_test_depends_on_another` |
| 8 | 計装 反例1 | 2 | 残す: `a_failure_after_a_multi_line_expression_is_reported_at_the_same_line_as_in_run`(と `crates/ptest-core/tests/mutation.rs` の `switching_keeps_the_lines_and_compiles`) |
| 9 | [fork](../spec/mutation.md#fork) 確認1 | 2 | 直す(子の中でだけ印を書く形): `shutdown_functions_and_destructors_of_the_parent_never_run_in_a_child_however_it_ends`、`a_mutant_that_makes_the_child_die_is_killed_as_a_crash_without_running_parent_shutdown_functions` |
| 10 | fork 反例1 | 2 | 直す: `the_bootstrap_is_loaded_fewer_times_than_tests_run_with_a_mutant` |
| 11 | fork 反例2 | 3 | 新しい: 行を通らないテストの実行回数が1回 |
| 12 | [`#[Isolated]` のテスト](../spec/mutation.md#isolated-のテスト) 確認1 | 6 | 新しい(手順2で消すテストの `#[Isolated]` の形) |
| 13 | `#[Isolated]` のテスト 反例1 | 6 | 残す: `an_isolated_test_does_not_see_what_an_earlier_test_of_its_file_left_while_mutants_run` |
| 14 | [開いた接続](../spec/mutation.md#開いた接続) 確認1 | 8 | 新しい |
| 15 | 開いた接続 確認2 | 8 | 新しい |
| 16 | 開いた接続 反例1 | 1 | 直す: `a_connection_the_bootstrap_leaves_open_stops_the_run_before_any_mutant` |
| 17 | [通過記録を取る実行](../spec/mutation.md#通過記録を取る実行) 確認1 | 2 | 直す: `a_test_that_reads_what_an_earlier_test_left_fails_alone_in_mutate_and_passes_in_run` |
| 18 | 通過記録を取る実行 確認2 | 2 | 直す(失敗するテストを順番によらないものに置き換える): `a_test_failing_alone_does_not_stop_mutants_from_running_and_survived_ones_are_reported` |
| 19 | 通過記録を取る実行 反例1 | 2 | 18 と同じテスト |
| 20 | [mutant の実行](../spec/mutation.md#mutant-の実行) 確認1 | 3 | 残す: `a_test_in_a_file_outside_the_path_filter_kills_the_mutant`(`killed_by` を確かめる)と、23 の新しいテスト |
| 21 | mutant の実行 反例1 | 2 | 10 と同じテスト(準備ファイルの読み込みの回数が親の数と同じ)と、15 のテスト |
| 22 | [mutant なしでの実行](../spec/mutation.md#mutant-なしでの実行) 確認1 | 3 | 新しい |
| 23 | mutant なしでの実行 確認2 | 3 | 新しい |
| 24 | mutant なしでの実行 反例1 | 3 | 22 と同じテスト |
| 25 | [子の中で演算子を実行しなかったテスト](../spec/mutation.md#子の中で演算子を実行しなかったテスト) 確認1 | 3 | 新しい |
| 26 | 子の中で演算子を実行しなかったテスト 反例1 | 3 | 25 と同じテスト(別の survived の行に `tests_not_reaching` が無い) |
| 27 | [mutant の状態](../spec/mutation.md#mutant-の状態) 確認1 | 2 | 残す: `a_mutant_of_a_function_only_the_bootstrap_calls_is_load_only_and_keeps_the_exit_code` |
| 28 | mutant の状態 確認2 | 3 | 残す: `a_mutant_whose_operator_no_test_runs_is_survived_and_unexecuted_and_not_no_tests` |
| 29 | mutant の状態 反例1 | 2 | 27 と同じテスト |
| 30 | mutant の状態 反例2 | 3 | 28 と同じテスト |
| 31 | [タイムアウト](../spec/mutation.md#タイムアウト) 確認1 | 4 | 残す: `a_mutant_that_makes_a_loop_endless_is_killed_by_timeout_well_before_the_configured_limit` |
| 32 | タイムアウト 確認2 | 4 | 新しい |
| 33 | タイムアウト 確認3 | 4 | 新しい |
| 34 | タイムアウト 反例1 | 4 | 直す: `a_mutant_that_timed_out_once_is_judged_by_running_it_again` |
| 35 | タイムアウト 反例2 | 4 | 33 と同じテスト |
| 36 | [mutant の ID](../spec/mutation.md#mutant-の-id) 確認1 | 10 | 残す: `ids_are_the_same_in_another_directory_and_after_adding_a_function_above` |
| 37 | [確認済みの記録](../spec/mutation.md#確認済みの記録) 確認1 | 10 | 残す: `an_accepted_survived_mutant_counts_as_accepted_and_the_run_ends_with_zero` |
| 38 | 確認済みの記録 確認2 | 10 | 残す: `a_record_becomes_stale_when_another_statement_of_the_function_changes_but_not_for_a_comment` |
| 39 | 確認済みの記録 反例1 | 10 | 残す: `accept_without_a_reason_or_with_an_empty_one_writes_nothing` |
| 40 | 確認済みの記録 反例2 | 10 | 残す: `a_run_filtered_by_id_says_nothing_about_records_of_other_mutants` |
| 41 | [差分の実行](../spec/mutation.md#差分の実行) 確認1 | 10 | 残す: `since_runs_every_mutant_of_a_changed_function_and_none_of_the_others` |
| 42 | 差分の実行 反例1 | 10 | 残す: `since_reports_a_stale_record_of_an_unchanged_line_in_a_changed_function` |
| 43 | [速さの基準](../spec/mutation.md#速さの基準) 確認1 | — | 確認していない。仕様が、人が計測の記録の手順で行うと決めている(下の「確認していないこと」) |
| 44 | 速さの基準 反例1 | — | 43 と同じ |
| 45 | [出力](../spec/mutation.md#出力) 確認1 | 3 | 残す: `one_survived_mutant_and_two_killed_ones_give_one_mutant_line_and_exit_one` |
| 46 | 出力 反例1 | 3 | 45 と同じテスト |

「残す」のテストは、挙げた手順で新しい形でも通ることを確かめ、手順10の `cargo test --workspace` で全てが通ることを確かめる。

### 確認の行の無い要求

仕様の文が決めているが、確認の行の無い要求と、その示し方。

| 要求 | 手順 | 示し方 |
|---|---|---|
| 配り方(パスの順に、先頭から順番に) | 2 | テスト(A、C が同じ親) |
| 上限のための時間に `#[CasesFrom]` の関数の時間を足す | 2、4 | テスト(3.5 秒眠る関数) |
| 2回目に失敗するテストを1回だけ出力し、以後どの mutant でも実行しない | 3 | テスト(同じテストが届く2件の mutant) |
| 実行する前に分かっていた2回目に失敗するテストだけを持つ mutant の `unexecuted` | 3 | 同じテスト |
| 集計の `workers` が、同時に子を持っていた親の数の最大 | 3 | 名前を直す `the_summary_counts_tests_failed_alone_and_at_most_the_workers_asked_for`(`--workers` を超えないこと)。正確な最大の値は、同時に子を持つ時刻を外から作れないので、確認していない |
| 2回目に失敗するテストの出力が、原因を断定せずに、mutant が無くても親が1回実行した後の子(`#[Isolated]` では子)の中で失敗したことを伝える | 3、6 | 確認していない(文言の意味は機械で判定できない)。確かめるなら、人が text 形式と JSONL の出力を読む |
| 上限のための時間にテストの境界の時間を含める | 2 | 確認していない(境界の時間を、利用者のコードで意図して長くする方法が、循環参照のデストラクタで眠ることしか無く、回収を省く仕組みと絡んで結果が実装の細部に依存する)。確かめるなら、循環参照のデストラクタが眠るテストで、`PTEST_COLLECT_LIMITS` で回収を省かない設定にし、境界の時間を足さない誤りで `fails_when_repeated` が出ることを確かめるテストを、仕様の確認の行に足す |
| 子の中で、結果が返るたびに次のテストの上限を数え始める | 4 | テスト(書き直す `each_test_in_a_file_unit_child_gets_its_own_time_limit`) |
| mutant の実行の間に親が終わったら中止 | 3 | テスト(子が親を止める) |
| mutant の実行の間に親が fork できなかったら中止 | 3 | 確認していない。fork を失敗させる方法がテストの中に無い(プロセスの数の上限を下げると、本体や他のテストにも効く)。確かめるなら、拡張の fork の関数を失敗させる試験用の仕組みを仕様で認めて、確認の行を足す |
| 親を起動し直す場合(作り直した親、また止まった場合) | 7 | テスト(X、Y、Z と W) |
| `#[Isolated]` のテストの子の `PTEST_WORKER` | 6 | テスト |
| テストが開いて残した接続も、開いた接続として扱う | 8 | テスト |
| killed が決まったときの実行中の子を、テスト1件の終わりで終わらせる | 9 | テスト |
| 集計の `tests_failed`、`tests_fail_when_repeated`、`test` の行の `fails_when_repeated`、`tests_not_reaching` | 2、3 | 22、25 の新しいテストと、名前を直す `the_summary_counts_tests_failed_alone_and_at_most_the_workers_asked_for` で、項目があることと値を確かめる |
| macOS では、ソケットを調べられない環境として動く([任せたこと](../spec/mutation.md#任せたこと)) | — | 確認していない(この機械は Linux)。確かめるなら、macOS で、14 のプロジェクトに fatal error を起こす mutant を置いて実行し、`connection_check_unavailable` の `notice` の行が1回出て、準備ファイルが足した行数が親の数と同じであることを見る |

### 確認していないこと

- 43、44(速さの基準): 自動の検査にしない(仕様)。手順10の後で、人かオーケストレーターが、[実行済みの親から fork する形の計測](../notes/mutation-measurements.md#実行済みの親から-fork-する形の計測)の「手順」の節のとおりに、Laravel のサンプルの大きい対象(mutant 217件)と小さい対象(mutant 7件)を、`ptest mutate` と Infection で交互に3回ずつ実行して比べる。合格は、どちらの対象でも、`ptest mutate` の3回の時間が全て、Infection の3回の時間のどれよりも短いこと。
- 上の表で「確認していない」としたもの(テストの境界の時間、fork の失敗での中止、`workers` の正確な最大、2回目に失敗するテストの出力の文言、macOS)。

## 実装者に任せること(計画全体)

- 型、関数、やり取りの項目の名前と、ヘルパーの切り出し方。
- text 形式の見た目([出力](../spec/mutation.md#出力)の内容が出ていればよい)。
- 作業のスレッドの組み立て方(親1つをスレッド1つが持つことは守る)。
- 新しいテストのプロジェクトの作り方(上で決めた条件と、確かめる値は変えない)。

## 止める条件

- 仕様と矛盾する判断が要るとき(仕様を直す必要がある)。計画と矛盾するとき。
- 実際の php で、仕様の前提(親がテストを実行した後に fork した子の動き、子の中での上限の数え方、ソケットの比べ方など)が成り立たないことが、実行して分かったとき。推測で仕様と違う形にしない。
- 仮の答えを変えたくなったとき。仮の答えの表の「覆す条件」に当たらない限り、そのまま実装する。
- 手順5に着いたとき(必ず止まる)。

## 検査のコマンド

プロジェクトのルートで: `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。途中の手順では、`cargo test -p ptest --test mutate <名前の一部>` で絞ってよい。

## 対象外

- 見送った案(結果が変わらないテストを省く形、親をテストファイルごとに持つ形、構文解析の使い回し、最後の実行し直しの直前の測り直し、テストどうしの影響を切る形など)と、決めていないこと。
- 仕様、用語集、`docs/notes/` の変更。
- 試作の計測用のログと環境変数。
- `ptest run` の動き(`#[Isolated]` の扱い、回収の省き方)の変更。
- 速さの基準の比較(43、44)を自動の検査にすること。
