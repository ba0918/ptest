# カバレッジの内訳の実装計画

## 目的

`ptest run --coverage` が行に加えて分岐(C1)の割合と穴のあるファイルの割合を出し、`ptest coverage <パス>...` が、テストを実行せずに、保存したカバレッジから通っていない行と分岐の側(行と桁、片側だけ通っていない分岐には判定に来たテスト)を出す。中身が変わった関数は `stale` の行で知らせ、`ptest run --affected` の後には位置が出る。

## 仕様

この計画が根拠にする文書。どの手順も、文書の文を写さずに見出しで参照する。実装する前に、参照された見出しを必ず読むこと。

- 変更の合意 [カバレッジの内訳の追加](../changes/coverage-report.md)(承認のコミット `0710f88` と `f9ff169`)。範囲は、7つの要件の見出し([分岐の記録](../changes/coverage-report.md#分岐の記録)、[集計の分岐の割合](../changes/coverage-report.md#集計の分岐の割合)、[穴のあるファイルの割合](../changes/coverage-report.md#穴のあるファイルの割合)、[位置を辿る](../changes/coverage-report.md#位置を辿る)、[記録の後に変わった関数](../changes/coverage-report.md#記録の後に変わった関数)、[終了コードとエラー](../changes/coverage-report.md#終了コードとエラー)、[速さの計測](../changes/coverage-report.md#速さの計測))と、[任せたこと](../changes/coverage-report.md#任せたこと)の本文と `決定:` で始まる全ての行(76〜98行)である。`決定:` の行は承認済みの動きで、要件と同じく実装する。
- [カバレッジの内訳](../spec/coverage-report.md)(新しい仕様。ファイル全体)
- [カバレッジ](../spec/coverage.md) の [計装の対象](../spec/coverage.md#計装の対象)、[通過記録](../spec/coverage.md#通過記録)、[パスと行](../spec/coverage.md#パスと行)、[テストの結果への影響](../spec/coverage.md#テストの結果への影響)、[保存](../spec/coverage.md#保存)、[任せたこと](../spec/coverage.md#任せたこと)
- [出力](../spec/output.md) の [JSONL 形式](../spec/output.md#jsonl-形式)、[summary の行](../spec/output.md#summary-の行)、[error の行](../spec/output.md#error-の行)、[集計](../spec/output.md#集計)
- [影響のあるテストの実行](../spec/affected.md) の [比べる基準](../spec/affected.md#比べる基準)、[テストの選び方](../spec/affected.md#テストの選び方)
- [テストの実行](../spec/test-run.md) の [テストの発見](../spec/test-run.md#テストの発見)、[実行前のエラー](../spec/test-run.md#実行前のエラー)
- [ptest の拡張](../spec/extension.md) の [テストから見える違い](../spec/extension.md#テストから見える違い)、[変えないもの](../spec/extension.md#変えないもの)、[使えないとき](../spec/extension.md#使えないとき)
- [mutation](../spec/mutation.md) の [計装](../spec/mutation.md#計装)、[ptest fuzz](../spec/fuzz.md) の [対象と指定](../spec/fuzz.md#対象と指定)(どちらも分岐の記録を埋め込まないことだけ)
- [設定](../spec/config.md) の [ptest が作るファイル](../spec/config.md#ptest-が作るファイル)
- 速さの計測の手順: [Laravel のサンプルでの、テスト1件あたりの時間](../notes/mutation-measurements.md#laravel-のサンプルでのテスト1件あたりの時間)
- 用語: [CONTEXT.md](../../CONTEXT.md)(分岐、分岐の記録、C0〜MCC、穴のあるファイル、計装)

## 方針と理由

### 今の実装のどこに足すか

- **計装**: `crates/ptest-core/src/instrument/walk.rs` の `Walker` が、通過記録を置く所(`in_body` が真で、`in_assert` と `constant` が 0)を既に知っている。分岐を数える所は[分岐](../spec/coverage-report.md#分岐)のとおり通過記録を置く所と同じなので、同じ `Walker` で分岐(種類、位置、属する関数)を集め、記録を埋め込む。アロー関数(`ExprKind::ArrowFunction`)と式だけのプロパティフック(`visit_property_hook` の `PropertyHookBody::Block` 以外)は `function_body` を通らないので、`in_body` が偽のまま歩かれる。分岐の記録を埋め込むかどうかを切り替える引数を足し、`ptest mutate`(`instrument_mutating`)と `ptest fuzz` では埋め込まない。fuzz は `ptest_core::plan_run`(`crates/ptest-core/src/lib.rs`)を `coverage = true` で呼んでいるので、`ptest run` の `--coverage`/`--affected` と fuzz を区別する引数が要る(`crates/ptest/src/fuzz.rs` 35行)。
- **キーと置き場**: 今の通過記録は、拡張が用意する1本のバイト列 `Ptest\Internal\Coverage::$hits` の、キーの位置に `"1"` を書く(`crates/ptest-core/src/instrument.rs` の `record_statement`)。ワーカーからの送り方(`php/src/channel.php` の `Hits::send`)、拡張の置き場(`ext/ptest.c` の `ptest_map_hits`、`ptest_assign_hit`)、本体の受け取り(`crates/ptest-runner/src/saving.rs`)はキーの意味を知らない。分岐の側にもキーを割り当てて同じ置き場に書けば、送り方と置き場は変えずに済む(推奨。置き場の形は[カバレッジの任せたこと](../spec/coverage.md#任せたこと)で任されている)。ただし、次の所は「キー − 基準の番号 = 行」を前提にしているので直す: `FileKeys`、`KeySpace`、`apply`(`instrument.rs`)、`KeyMap::place`、`Places::place`、`records()` と、その上限の文(`crates/ptest-runner/src/coverage.rs`)。また、キーの予約は解析の前に行数だけで行っている(`crates/ptest-core/src/coverage.rs` 171行)ので、側の数を知るには、解析(数える)と埋め込み(キーを決めて書く)を分けるか、側のキーを行のキーの区画の後ろに別に予約する。
- **式の中の記録**: 拡張の `ptest_assign_hit`(`ext/ptest.c` 2105行)が置き場に直接書くのは、結果を使わない代入の文だけである。三項演算子、`??`、`&&` の中のように式の位置で `$hits[K]=1` を使うと、php の通常の処理に回り、置き場の文字列を複製する(同じファイルの 2100〜2104行の説明)。式の位置の記録には、拡張の `Coverage` クラスに静的メソッドを足すか、文の位置に置ける形に組み替える(仮5)。
- **集計**: `Saving` が、テストの結果で届いたキーを `covered` のビット列に立てて数えている(`saving.rs` の `result` と `summary`)。側のキーも同じビット列で数え、`CoverageSummary`(`crates/ptest-runner/src/run.rs` 148行)に分岐の数と、ファイルごとの数を足す。読み込み中に届いたキー(`bootstrap_hits`、`load_hits`、`cases_hits`)の側は数えず、保存もしない。
- **保存**: `crates/ptest-runner/src/store.rs` と `store/codec.rs`。テストごとの `Entry` に進んだ側を足し、形式の版(`codec.rs` の `VERSION`、今は 2)を上げる。古い版のファイルは、今の `decode_compact` と同じく読めないもの(無いもの)として扱う。
- **版**: テストごとの版(`ptest_core::affected::version::Version`)は、ファイルごとに関数の範囲(`first`、`last`)と本体のハッシュ(`body`)を持つ(`crates/ptest-core/src/affected/shape.rs`)。`ptest coverage` は、これと今のソースの形を比べて、位置を移すか `stale` にするかを決める。本体のハッシュは空白とコメントを含めない(`shape.rs` 3行)ので、ハッシュが同じでも関数の中の行の並びが変わっていることがある(仮1)。
- **出力**: JSONL の `summary` は `crates/ptest/src/output/jsonl.rs`(`CoverageLine`)、text の集計は `crates/ptest/src/output.rs` の `summary_text`。`file` の行は新しい行の種類として足す。
- **新しいコマンド**: 引数は `crates/ptest/src/args.rs` の `Command` に `Coverage` を足し、`crates/ptest/src/main.rs` で振り分ける。計画(設定、php の版、テストの発見と検査、今のソースの解析)は `crates/ptest-core/src/lib.rs` に `plan_run` と並べて足す。php の問い合わせは拡張を確かめない `php_version::inspect`(書き込みをしない)を使う。保存したカバレッジは `ptest_runner::store` で読む。実行前のエラーの種類に `no_coverage` を足す(`crates/ptest-core/src/problem.rs` の `ProblemKind`。`filter` と `usage` は既にある)。

### 順番の理由

1. 分岐を数える(解析と分母)を先に作る。分母は `ptest run --coverage` の集計にも `ptest coverage` にも使い、PHP を動かさずに確かめられる。
2. 次に分岐の記録を埋め込む。テストから見える違いを増やさずに全ての構文の両方の側を記録できるかが、この変更で一番不確かな所なので、早く確かめる。できない構文があれば、後の手順に進む前に差し戻す(止めて戻す条件)。この手順では、側に進んだことを `summary` の `branches_covered` で見る(1つの判定だけを持つ関数なら、どの側に進んだかが数で分かる)。
3. ファイルごとの割合(`file` の行)は、手順2の数え方の上に乗る。
4. 保存の形式を変える。`ptest coverage` が読むものなので、その前に置く。
5. `ptest coverage` を作る。変更の合意は、構文ごとの側を `ptest coverage --format jsonl` の `kind` と `side` で確かめるとしているので、構文ごとの側のテストはこの手順に置く。
6. 記録の後に変わった関数は、手順5の出力の上に、版との比べ方を足す。
7. 速さの計測は、全てが揃った後で人が行う。

各手順の終わりで、下の「テストのコマンド」が全て通る状態を保つ。

### 分岐の記録の埋め込みで守ること

[テストの結果への影響](../spec/coverage.md#テストの結果への影響)と[パスと行](../spec/coverage.md#パスと行)の決まりは、分岐の記録にもそのまま当たる。変更の合意の[分岐の記録](../changes/coverage-report.md#分岐の記録)の反例は、試作で実際に見つかった違いである。埋め込みの形は実装に任せるが、次を全て守ること。

- 埋め込むコードに改行を入れない(行番号を変えない)。
- 判定の値を真偽に変換するのは、元の構文の1回だけにする。拡張の中で値を見て側を決めるなら、警告を出さない方法で決める(NAN を真偽に変換すると警告が出る)。
- `??` と `??=` の左側は isset の文脈のまま評価させる(未定義の変数、添字、プロパティで警告を増やさない)。左側を2回評価しない(`ArrayAccess` の `offsetExists` などが2回呼ばれる)。
- 一時変数を置かない(`get_defined_vars()`、`compact()`、`extract()` から見える)。
- `assert()` の引数の中、定数式、ファイルの最上位、アロー関数、式だけのプロパティフックの中には置かない(`Walker` の `in_body` が偽の所)。
- `switch` の `case` の「一致した」は、比べて一致して入ったときだけ記録し、前の `case` の本体から続けて入ったときは記録しない。`default` も同じ。
- `match` の腕は `===` で比べられる。腕の条件の値を真偽で見ない(`match(true)` に `1` を返す条件の腕は一致しない)。php は腕の条件が全て定数なら飛び先の表を使い、条件を順に比べない。
- ジェネレータやファイバーで判定の途中で止まり、後のテストの中で再開されて側が決まったときは、その側を、判定を始めたテストの記録にする(仕様 [分岐](../spec/coverage-report.md#分岐) 50行、`決定:` 80行)。再開した側のテストの記録には入れない。判定を始めたテストの記録はそのテストの終わりに本体へ送り済みなので、例えば、判定の始めにその時のテストの番号を判定の中に持たせ(一時変数は使えないので、拡張の呼び出しの引数などで)、側が決まった時に今のテストと違えば、その側を「判定を始めたテストの番号」と組にして次の送りに添え、本体が、その番号のテストの記録に足す(既に保存したテストファイルなら、保存し直す)。判定を始めたテストの結果が、カバレッジを保存しない結果(タイムアウト、異常終了など)だったときは、その側も保存しない。
- 判定の途中の状態を、全体で1つだけ持たない。2つのジェネレータが判定の途中で止まると、片方の記録がもう片方に混ざる。
- ループの条件は、1回の実行の中のどれかの評価がその側になれば進んだと数える。
- `catch` の「入らなかった」は、`try` の中を実行して、その `catch` に入らなかった全ての場合(正常に終わった、`return`、`break`、`continue`、`goto` で出た、別の `catch` に入った、例外が外に出た)である。
- 拡張の置き場に書く以外のメモリを、判定ごとに増やさない([通過記録](../spec/coverage.md#通過記録)のメモリの決まり)。

手がかり(採らなくてよい): 文の位置に置ける側(`if` の本体の頭、`else` の頭、`case` の本体の頭)は、今の通過記録の文と同じ形で書ける。`elseif` の条件の偽の側は「次の `elseif` の条件を評価した、または `else` に入った、または `if` の文を抜けた」ことなので、次の節の側から本体で導ける。`match` の最後に、定数でない条件(拡張が返す、どの値とも `===` にならない値)を持つ腕を1つ足すと、全ての腕が一致しなかったときにだけ評価されるので、腕ごとの「一致しなかった」と `default` の「一致した」を記録できる(飛び先の表は使われなくなるが、結果と例外の文は変わらない)。

### 承認済みの文書の読み方の注意

- 記録の後に変わった関数は、「中身が変わった関数のうち、記録のときの中身のままの記録が1件でも残っているもの」([記録の後に変わった関数](../spec/coverage-report.md#記録の後に変わった関数) 123行)である。この「記録」は、その関数の中の行か側を通ったテストの記録として読む。関数 h だけを通ったテストの版が古い g を持っていても、g を `stale` にしない。そう読まないと、`ptest run --affected`(中身が変わった関数を通ったテストだけを実行し直す)の後も g が `stale` のまま残り、変更の合意の[記録の後に変わった関数](../changes/coverage-report.md#記録の後に変わった関数)の反例に当たる。g の中を通っていない古い版のテストは、g の分母にも分子にも何も足さない。
- `決定:` の最後の行(98行、`CONTEXT.md` に用語を足す)は、承認のコミット `0710f88` で済んでいる。手順は無い。
- 変更の合意の[任せたこと](../changes/coverage-report.md#任せたこと)の本文は、`決定:` の行ごとに CLI の結合テストを1つ足すとし、`ptest mutate` と `ptest fuzz` に分岐の記録を入れないこと(87行)だけはテストを足さないとしている。下の検証の対応表は、この決まりで行ごとのテストを割り当てる。
- [集計](../spec/coverage-report.md#集計)の割合の決まり(99.9 と 0.1 を含む)は、行と分岐の両方と、`file` の行の `lines_percent` と `branches_percent` に当たる(77行の `決定:`)。今の `CoverageSummary::percent_tenths` を、分母と分子を引数に取る形にして共有するとよい。

### 仕様が決めていないことへの仮の答え

仕様と変更の合意が決めておらず、実装に判断が要るもの。どれも、覆す条件が満たされたら変える。根拠の行番号は、この計画を書いたときのもの。仮の答えは承認済みの文書が決めた動きではないので、仮の答えだけを確かめるテストは足さない(覆したときにテストが壊れないようにする)。

| 番号 | 仮の答え | 理由 | 根拠 | 覆す条件 |
|---|---|---|---|---|
| 仮1 | 「中身が同じ関数」は、版の関数の本体のハッシュ(`--affected` が比べるもの。空白とコメントを含めない)が同じ関数とする。位置は、関数の中の行の並びに頼らずに移す: 分岐は「その関数の中の何番目の分岐か」で今の分岐に対応させ(ハッシュが同じなら構文が同じで、分岐の並びも同じ)、行は「今の通過記録の行の文が、記録のときに置かれていた行」を通ったかで決める。そのために、版の関数ごとに、通過記録を置く文の記録のときの行(関数の先頭からの差)の並びを持たせる。空白とコメントだけを変えた関数は `stale` にしない | 仕様は、中身が同じなら記録の行と桁を今の位置に移して使い、中身が変わった関数だけを `ptest run --affected` で新しくするとする。`--affected` は空白とコメントだけの変更では実行し直さないので、それを「中身が変わった」にすると、整形ツールをかけた関数が全件の `--coverage` まで `stale` のまま残る。関数の範囲の差だけで移すと、関数の中に1行足したときに古い行番号を出す | `docs/spec/coverage-report.md` 120〜125行、`docs/spec/affected.md` 20行・34行、`crates/ptest-core/src/affected/shape.rs` 3行(ハッシュの決め方)、25〜37行(`FunctionShape`) | 空白とコメントの変更も「中身が変わった」として扱いたい、と言われたとき |
| 仮2 | 名前のある関数の外にある、通過記録を置く所(ファイルの最上位のクロージャと、名前のある関数の外の無名クラスのメソッド。`ptest mutate` が `{closure#1}` のような名前を付けるもの)は、ファイルの「関数の本体の外」のハッシュ(版の `outside`)で比べる。それが変わっていて、古いハッシュの版のテストが、記録のときの名前のある関数のどの範囲にも入らない行か側を通っていれば、今のファイルのその種類の所を全て記録の後に変わったものとし、所ごとに `stale` の行を1つ出す(`function` は `ptest mutate` と同じ名前、`line` はその宣言の行)。ハッシュが同じなら、位置は仮1と同じく移す | 版はこれらの所の範囲とハッシュを、関数ごとには持たない(`shape.rs` の `named`)。本体の外が変わると、`--affected` はそのファイルを通ったテストを全て実行し直す([テストの選び方](../spec/affected.md#テストの選び方))ので、その後は `stale` でなくなる | `crates/ptest-core/src/affected/shape.rs` 39〜42行、`crates/ptest-core/src/instrument/walk.rs` の `anonymous_unit`、`docs/spec/affected.md` 35〜38行 | ファイルごとに1行にまとめたい、またはこれらの所ごとにハッシュを持たせたい、と言われたとき |
| 仮3 | `ptest coverage` も、PHP のコードの外に短い開始タグ `<?` があるので計装の対象から外したファイルがあれば、`ptest run` と同じ1行を標準エラー出力に出す(`crates/ptest/src/main.rs` の `tell_short_tag_files` を使う)。対象は、渡したパスの下のファイルに限る。そのファイルを直接渡したときは `filter` のエラーにする | 仕様は `ptest run` と `ptest mutate` が出すとし、`ptest coverage` については決めていない。出さないと、出ていないファイルを 100% と読まれる | `docs/spec/coverage.md` 32行、`docs/spec/coverage-report.md` 74行・142行 | 出さないでよい、と言われたとき |
| 仮4 | 分岐の位置の桁は、その行の先頭から数えた文字(UTF-8 の文字。UTF-8 として正しくないバイトは1バイトを1文字、タブも1文字)の位置で、1 から数える | 仕様は「1 から数える文字の位置」とだけ書く。バイトで数えると、日本語の文字列の後ろの位置がずれる。解析器に渡すテキストは、正しくないバイトを同じ長さの文字に置き換えている | `docs/spec/coverage-report.md` 51行、`crates/ptest-core/src/instrument.rs` の `parsable` | バイトの位置にしたい、またはタブを幅で数えたい、と言われたとき |
| 仮5 | 式の位置の側を記録するために、拡張の `Ptest\Internal\Coverage` クラスに静的メソッドを足してよい。テストから見える違いは増えないものとして扱う | [テストから見える違い](../spec/extension.md#テストから見える違い)は「通過記録の置き場のクラスが1つ、宣言されている」とし、そのクラスは既に `m`、`record` などのメソッドを持つ。クラスのメソッドは、そのクラスの一部である | `docs/spec/extension.md` 125行、`ext/ptest.c` 1278〜1285行 | クラスにメソッドを足すことも新しい違いとして扱いたい、と言われたとき(その場合は文の位置に置ける形だけで作るか、差し戻す) |
| 仮6 | `notice` の件数は、テストの ID(組ごとのテストは組ごと)で数える。`#[Cases]` のテストは今の組ごとに数える。`#[CasesFrom]` のテストは、保存した記録に組の一覧があればその組ごとに、無ければ関数1つを1件と数える | 仕様は「使える記録の無いテスト」とだけ書く。保存の単位はテストの ID(組ごと)である。`#[CasesFrom]` の組は実行するまで分からない | `docs/spec/coverage-report.md` 105行、`docs/spec/coverage.md` 92行、`crates/ptest-core/src/coverage.rs` の `KnownCases` | テスト関数の単位で数えたい、と言われたとき |
| 仮7 | `ptest coverage` が使う「今見つかるテスト」の記録には、`#[Skip]` の付いたテストの、使える記録も含める(`notice` の件数には数えない) | 仕様は、記録を使うテストを「テストの発見で見つかるもの」とし、`#[Skip]` は `notice` の件数からだけ除く。`#[Skip]` のテストもテストの発見で見つかる | `docs/spec/coverage-report.md` 98行・105行 | `#[Skip]` のテストの記録を使わないでほしい、と言われたとき |

## 変えてよい範囲

計画全体で変えてよいもの。各手順には、主に変えるものを書く。項目を足したことに合わせて、他のファイルの型の作り方や `match` を直すのは、この範囲の中ならどの手順でもよい。

- `crates/ptest-core/src/`(`instrument.rs`、`instrument/`、`coverage.rs`、`affected/`、`lib.rs`、`problem.rs`、新しいモジュール)
- `crates/ptest-runner/src/` の全て(新しいモジュールを含む)
- `crates/ptest/src/` の全て(新しいモジュールを含む)
- `ext/ptest.c`、`ext/php_ptest.h`(手順2で、式の位置の記録に拡張の処理が要るとき。拡張のバージョンの扱いは今の決まりに従う)
- `php/src/channel.php` などの `php/` のファイル(手順2で、記録の取り出しに変更が要るときだけ)
- テスト: `crates/ptest/tests/`(新しいテストファイルとモジュールを含む)、`crates/ptest-runner/tests/`、`crates/ptest-core/tests/`、各ファイルの中の単体テスト。集計の形が変わるので、今のテストのうち `coverage` の中身や text の集計の行を丸ごと比べているもの(`crates/ptest/tests/coverage_cases/summary.rs` など)も直す。
- 仕様(`docs/spec/`)、変更の合意、用語集は変えない。

## 手順の順番と前提

手順1 → 2 → 3 → 4 → 5 → 6 → 7。各手順は、前の手順が全て終わっていることを前提にする。統合テストの支援コードは、C の拡張を `target/tmp/ptest-ext/` に自分でビルドする(`crates/ptest/tests/support/mod.rs`。最初のビルドは遅い)。統合テストは、ptest の実行ファイルを `env!("CARGO_BIN_EXE_ptest")` で呼ぶ。`--coverage` の結合テストの一時的なプロジェクトの作り方は `crates/ptest/tests/coverage.rs` の `Project` にあり、新しいテストもこれを使うとよい(`coverage_cases/` にモジュールを足す)。

## Step 1 — 分岐を数え、集計に分岐の分母を出す

目的: 計装の対象のファイルを解析して、[分岐](../spec/coverage-report.md#分岐)の表の全ての構文の分岐(種類、位置、属する関数)を集め、`ptest run --coverage` の JSONL の `summary` の `coverage` に `branches_total`、`branches_covered`、`branches_percent` を足し、text の集計にも分岐の割合を出す。この手順では記録を埋め込まないので、`branches_covered` は 0 のままでよい。
仕様: [分岐](../spec/coverage-report.md#分岐)、[集計](../spec/coverage-report.md#集計)、[summary の coverage](../spec/coverage-report.md#summary-の-coverage)、[計装の対象](../spec/coverage.md#計装の対象)、[集計](../spec/output.md#集計)。変更の合意の[集計の分岐の割合](../changes/coverage-report.md#集計の分岐の割合)と、`決定:` の 77、78、79、81、83、84、85行。

- `Walker` に、分岐の種類(`kind` の値の表のもの)、位置(行と桁。仮4)、属する関数(`Found::units` の位置。名前のある関数の外なら無し)を集める処理を足す。数える所は、通過記録を置く所と同じ(`in_body` が真で、`in_assert` と `constant` が 0)。`else if` は `else` の中の `if`、別の書き方(`if: … endif;` など)は同じ構文、`??=` は `coalesce`、`and`/`or` は `&&`/`||`、`?->` と `xor` は数えない、条件の無い `for(;;)` は数えない、`for` の条件が複数なら最後の式、`default` の無い `match` に一致しない側は無い。
- 分岐ごとの側は2つ。分母は側の数である。
- `CoveragePlan` の `Target` に、分岐の一覧を持たせる。キーの割り当ては手順2で行うので、この手順ではキーを使わずに数えてよい。`declare(ticks=...)`、`__halt_compiler()`、短い開始タグのファイルは、行と同じく分母に入れない(`walk::analyze` がそれらで空の計画を返す)。
- `CoverageSummary` に分岐の分母と分子を足す。割合の丸めは行と同じ決まり。JSONL は今の `lines_total`、`lines_covered`、`percent` を残して3項目を足す。text の集計のカバレッジの行に、行と分岐の両方の割合を出す(文面と桁揃えは[出力](../spec/output.md#色)のとおり定めない。例は[ファイルごとの割合](../spec/coverage-report.md#ファイルごとの割合)の確認の text)。
- 計装の後の `lines` と、今の行の分母は変えない。

前提: なし。
変えてよい範囲: 主に `crates/ptest-core/src/instrument.rs`、`crates/ptest-core/src/instrument/walk.rs`、`crates/ptest-core/src/coverage.rs`、`crates/ptest-runner/src/run.rs`、`crates/ptest-runner/src/saving.rs`、`crates/ptest-runner/src/coverage.rs`、`crates/ptest/src/output.rs`、`crates/ptest/src/output/jsonl.rs`、テスト。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。`crates/ptest/tests/coverage_cases/` に置き、JSONL の `summary` の `coverage` で見る。RED を見てから実装する。
- `summary_coverage_keeps_the_line_fields_and_adds_the_branch_fields`: `if ($a && $b)` を持つ関数1つのプロジェクトで、`coverage` がちょうど6項目(`lines_total`、`lines_covered`、`percent`、`branches_total`、`branches_covered`、`branches_percent`)を持ち、`branches_total` が 4(`決定:` 77行)。
- `branches_are_counted_only_where_line_records_are_placed`: ファイルの最上位、引数の既定値、クラス定数、`assert()` の引数の中のクロージャ、アロー関数、式だけのプロパティフックのそれぞれに分岐を書き、関数の本体に `if` を1つ書いたプロジェクトで、`branches_total` が 2(`決定:` 79行)。
- `every_construct_has_two_sides_and_variants_count_as_their_construct`: 表の全ての構文を1つずつ(`else if`、別の書き方、`??=`、`and`、`or` を含む)と、数えないもの(`?->`、`xor`、`for(;;)`、`default` の無い `match` の一致しない側)を持つ関数のプロジェクトで、`branches_total` が数える構文の数の2倍(`決定:` 81、83、84行)。
- 今のテストのうち、`coverage` の中身を丸ごと比べるもの(`coverage_cases/summary.rs` など)を、6項目の形に直す。

任せること: 分岐の一覧の型と持ち方。`Walker` に足すか、別の走査にするか。text の文面。
止めて戻す条件: `php-rs-parser` の構文木から、表のどれかの構文(`else if` と `elseif` の区別、別の書き方、`??=`、`and`/`or` と `&&`/`||` の区別、`for` の最後の条件、`match` の `default`)を区別して取り出せない場合。

## Step 2 — 分岐の記録を埋め込み、テストの実行中に進んだ側を数える

目的: `--coverage` と `--affected` の計装に分岐の記録を埋め込み、テスト(前準備から片付けまで)の実行中に進んだ側を `branches_covered` に数える。テストから見える違いを増やさない。`ptest mutate` と `ptest fuzz` の計装には埋め込まない。
仕様: [分岐](../spec/coverage-report.md#分岐)、[集計](../spec/coverage-report.md#集計)、[通過記録](../spec/coverage.md#通過記録)、[テストの結果への影響](../spec/coverage.md#テストの結果への影響)、[パスと行](../spec/coverage.md#パスと行)、[テストから見える違い](../spec/extension.md#テストから見える違い)、[計装](../spec/mutation.md#計装)、[対象と指定](../spec/fuzz.md#対象と指定)。変更の合意の[分岐の記録](../changes/coverage-report.md#分岐の記録)(反例と、3つ目と4つ目の検証)、[集計の分岐の割合](../changes/coverage-report.md#集計の分岐の割合)と、`決定:` の 78、80、81、87行。

- 側ごとにキーを割り当てる(「方針と理由」の「キーと置き場」)。`KeyMap` は、キーから「ファイルと行」か「ファイルと側」を引けるようにする。置き場の長さの上限の文は、行と側の合計で言い直す。
- 埋め込みは「分岐の記録の埋め込みで守ること」を全て守る。式の位置の記録に拡張の処理が要るなら、仮5のとおり `Coverage` クラスに静的メソッドを足す。判定がテストをまたいで再開されたときの側は、判定を始めたテストの記録にする(「守ること」の該当の項目。送りの形と、本体の `Saving` で前のテストの記録に足す処理が要る)。
- 進め方: 一番不確かな構文から作り、反例のテストを先に通す。順は `??=`(左側を2回評価しない、警告を増やさない)、`catch` の入らなかった側、`&&`/`||` の短絡した側(NAN)、2つのジェネレータを交互に進める場合、`switch` の続けて入る `case`、`match(true)` と `default` の無い `match`、その後に残りの構文。
- 計装に「分岐の記録を埋め込むか」を渡す。`ptest run --coverage` と `--affected` は埋め込み、`instrument_mutating` と `ptest fuzz` の計画は埋め込まない。
- 読み込み中に届いた側(`bootstrap_hits`、`load_hits`、`cases_hits`)は数えない。

前提: 手順1。
変えてよい範囲: 主に `crates/ptest-core/src/instrument.rs`、`crates/ptest-core/src/instrument/walk.rs`、`crates/ptest-core/src/coverage.rs`、`crates/ptest-core/src/lib.rs`、`crates/ptest-runner/src/coverage.rs`、`crates/ptest-runner/src/saving.rs`、`crates/ptest/src/fuzz.rs`、`ext/ptest.c`、`ext/php_ptest.h`、`php/src/channel.php`、テスト。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。`crates/ptest/tests/coverage_cases/` に置く。違いのテストは、今の `coverage_cases/instrumentation.rs` の「`--coverage` の有無で同じ」のテストと同じ作り(同じプロジェクトを `--coverage` の有無で実行し、結果、失敗の説明、警告を比べる)。RED を見てから実装する。
- `failed_assert_message_with_and_or_is_the_same_with_and_without_coverage`: 関数の本体の中の `assert($a && $b)` が失敗したときの失敗の説明が、`--coverage` の有無で同じ(変更の合意の反例1)。
- `undefined_variable_left_of_coalesce_warns_the_same_with_and_without_coverage`: `??` と `??=` の左側に未定義の変数、未定義の添字、`ArrayAccess` の要素(`offsetExists` と `offsetGet` の呼ばれた回数を数える)を置いたテストの結果、警告の数、呼ばれた回数が、`--coverage` の有無で同じ(反例2)。
- `nan_condition_warns_once_with_and_without_coverage`: NAN を `if`、`while`、三項演算子、短い三項演算子、`&&`、`||` の条件にしたときの、真偽への変換の警告の数が、`--coverage` の有無で同じ(反例3。php が警告を出さない版なら、数が同じことだけを見る)。
- `defined_variables_are_the_same_with_and_without_coverage`: 表の全ての構文を通った後で `get_defined_vars()` のキーを返す関数の結果が、`--coverage` の有無で同じ(反例4)。
- `branch_sides_count_only_the_sides_taken_while_tests_run`: `if ($a && $b)` を持つ関数を、`$a` と `$b` が真の1件だけで呼ぶテストのプロジェクトで、`branches_total` 4、`branches_covered` 2([分岐](../spec/coverage-report.md#分岐)の確認)。同じ関数をテストファイルの読み込み中にだけ偽で呼んでも、`branches_covered` は 2 のまま(`決定:` 80行)。
- `branch_denominator_includes_files_no_test_loads_and_branch_percent_never_fails_the_run`: 分岐を持つファイル2つのうち片方だけを読み込むテストのプロジェクトで、`branches_total` に両方のファイルの側が入り、`branches_percent` が 50.0 以下で、終了コードが 0(変更の合意の[集計の分岐の割合](../changes/coverage-report.md#集計の分岐の割合)の検証。`決定:` 78行)。
- `branch_percent_is_99_9_and_0_1_near_the_ends`: 手順1の `if` 1000個の関数で、1999 の側を通るテストのプロジェクトの `branches_percent` が 99.9、1 の側だけを通るプロジェクトの `branches_percent` が 0.1(`決定:` 77行の丸め)。
- `each_side_of_every_construct_is_counted_once_taken`: 構文ごとに1つの判定だけを持つ関数を作り、片方の側だけに進むテストで `branches_covered` が 1、両方に進むテストで 2 になる(表の全ての構文。`switch` は続けて入った `case` が一致と数えられないこと、`match(true)` は `1` を返す条件の腕が一致と数えられないこと、2つのジェネレータを判定の途中で止めて交互に進めたときに側が混ざらないことを含む。`決定:` 81行)。どの側かは手順5の `ptest coverage` で確かめる。
- 今の `ptest mutate` と `ptest fuzz` のテストが、変えずに通る(分岐の記録を入れないことは、変更の合意のとおりテストを足さない)。

任せること: 埋め込みの形と、拡張に足す処理の形(「守ること」を満たす限り)。側のキーの割り当て方。`KeyMap` の形。
止めて戻す条件: 表のどれかの構文の両方の側を、「分岐の記録の埋め込みで守ること」の違いを1つも出さずに記録する形が見つからない場合(仕様の[分岐](../spec/coverage-report.md#分岐)と[テストの結果への影響](../spec/coverage.md#テストの結果への影響)の両方を満たせないので、どの構文のどの側で、どの違いが出たかを添えて差し戻す)。拡張の変更で、[テストから見える違い](../spec/extension.md#テストから見える違い)にない違いが出る場合も同じ。後のテストで再開された判定の側を、[保存](../spec/coverage.md#保存)の決まりと、[通過記録](../spec/coverage.md#通過記録)と[テストの結果への影響](../spec/coverage.md#テストの結果への影響)のメモリの決まりを守ったまま、判定を始めたテストの記録にできない場合も、何が守れないかを添えて差し戻す。

## Step 3 — `ptest run --coverage` のファイルごとの割合

目的: `--coverage` のとき、穴のあるファイルだけを、JSONL では `summary` の直前に `file` の行で、text では集計の中のカバレッジの割合の行の直前に、パスのバイト列の昇順で1行ずつ出す。`--affected` の実行では出さない。
仕様: [ファイルごとの割合](../spec/coverage-report.md#ファイルごとの割合)、[file の行](../spec/coverage-report.md#file-の行)、[JSONL 形式](../spec/output.md#jsonl-形式)、[集計](../spec/output.md#集計)。変更の合意の[穴のあるファイルの割合](../changes/coverage-report.md#穴のあるファイルの割合)と、`決定:` の 88、89行。

- `Saving` で、ファイルごとの行と側の分母と分子を数える(分母は `KeyMap` のファイルごとの数、分子はその実行のテストの実行中に通った分)。
- 行も側も全て通ったファイルは出さない。分母が 0 のファイル(通過記録も分岐も無い)は通っていない所が無いので出さない。
- `file` の行の `path` は出力に使う形の相対パス。割合は行と同じ丸め。

前提: 手順2。
変えてよい範囲: 主に `crates/ptest-runner/src/saving.rs`、`crates/ptest-runner/src/run.rs`、`crates/ptest/src/output.rs`、`crates/ptest/src/output/jsonl.rs`、`crates/ptest/src/main.rs`、テスト。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。`crates/ptest/tests/coverage_cases/` に置く。
- `only_files_with_holes_get_a_file_line_before_the_summary`: 全て通るファイルと穴のあるファイルを1つずつ持つプロジェクトの `--coverage --format jsonl` で、`file` の行が穴のあるファイルの1行だけで、`summary` の直前にあり、6つの数と `path` が合う(変更の合意の検証)。2つの穴のあるファイルがパスのバイト列の昇順で出ることも同じテストで見る。
- `text_shows_the_file_line_just_before_the_coverage_line`: 同じプロジェクトの text 形式で、そのファイルの行が、件数の行の後、カバレッジの割合の行の直前にある(行の中身は、パスと数が含まれることだけを見る。`決定:` 88行)。
- `affected_run_shows_no_file_line`: 同じプロジェクトで `--coverage` の後に `--affected --format jsonl` を実行すると、`file` の行が出ない(`決定:` 88行)。
- `file_line_counts_only_this_run`: 2件のテストのうち1件だけを `--filter` で `--coverage` 付きで実行すると、`file` の行の数がその1件の分になる(保存した他のテストの記録を合わせない。`決定:` 89行の前半)。

任せること: ファイルごとの数の持ち方。text の文面。
止めて戻す条件: なし。

## Step 4 — 進んだ側を保存する

目的: テストごとのカバレッジに、そのテストの実行中に進んだ分岐の側を、通った行と同じ決まりで保存する。分岐の記録を持たない古い形式は、使える記録が無いものとして扱う。
仕様: [保存](../spec/coverage.md#保存)、[分岐](../spec/coverage-report.md#分岐)(読み込み中の側)。変更の合意の `決定:` の 80、97行。

- `store::Entry` に、進んだ側(ファイルの表の位置と、そのファイルの中で側を特定するもの)を足す。読み込み中の記録(`Outside`、`loads`、`bootstrap.out`)には側を入れない。
- `codec.rs` の `VERSION` を上げる。今の `decode_compact` は版の違うものを `None` にするので、古いファイルは無いものとして扱われ、`--affected` は全件を実行する(今の決まりのまま)。
- `--affected` のテストの選び方は行だけを使い、変えない。保存した行の読み方(`TestFileCoverage`、`load_saved`)も変えない。
- 置き換え、削除、残す、の決まり([保存](../spec/coverage.md#保存))は、行と側に同じく当てる。

前提: 手順3。
変えてよい範囲: 主に `crates/ptest-runner/src/store.rs`、`crates/ptest-runner/src/store/codec.rs`、`crates/ptest-runner/src/saving.rs`、テスト(`crates/ptest-runner` の中の単体テストを含む)。
終わりの条件: 今の保存と `--affected` のテストが全て通り、テストのコマンドが全て通る。保存した側が読めることは、手順5の `ptest coverage` のテストで確かめる。
示し方: チェック。`cargo test --workspace` が通る(保存の形式は定めない([保存](../spec/coverage.md#保存))ので、形式そのものを固定するテストは足さない。保存した側の中身は、手順5のテストが `ptest coverage` の出力で見る)。
任せること: 側の持ち方と符号化。単体テストを足すかどうか。
止めて戻す条件: なし。

## Step 5 — `ptest coverage`

目的: `ptest coverage [--format text|jsonl] <ファイルかディレクトリ>...` で、今見つかるテストの、保存した使える記録を合わせて、ファイルごとの割合の1行と、通っていない行と分岐の側を出す。片側だけ通っていない分岐には判定に来たテストの ID を10件と件数で添える。使える記録の無いテストがあれば `notice` の行を出す。テストは実行せず、`.ptest/` に書かない。実行前のエラーは `ptest run` と同じ出し方で終了コード 2。
仕様: [ptest coverage](../spec/coverage-report.md#ptest-coverage)、[終了コード](../spec/coverage-report.md#終了コード)、[file の行](../spec/coverage-report.md#file-の行)、[ptest coverage の行](../spec/coverage-report.md#ptest-coverage-の行)、[分岐](../spec/coverage-report.md#分岐)、[テストの発見](../spec/test-run.md#テストの発見)、[実行前のエラー](../spec/test-run.md#実行前のエラー)、[error の行](../spec/output.md#error-の行)、[計装の対象](../spec/coverage.md#計装の対象)、[比べる基準](../spec/affected.md#比べる基準)(ptest の版と PHP の minor 版)。変更の合意の[分岐の記録](../changes/coverage-report.md#分岐の記録)(1つ目と2つ目の検証)、[位置を辿る](../changes/coverage-report.md#位置を辿る)、[終了コードとエラー](../changes/coverage-report.md#終了コードとエラー)と、`決定:` の 76、80、81、82、84、85、86、89、90、91、94、95、96行。

- 引数: `coverage` の後に、`--format` と1つ以上のパス。パスが無ければ `usage`。他の引数の誤りは今の引数の誤りと同じ。
- 計画: 設定を読み、`php_version::inspect` で php の版と構文の版を得る(拡張は確かめない)。テストの発見と検査は `ptest run` と同じ(名前の重複、属性の誤りなどは同じ実行前のエラー)。`sources` の構文エラーも同じ。パスを、計装の対象のファイルの集まりにする(存在しない、`sources` の外(ディレクトリも、`sources` のディレクトリそのものか、その下にあるものだけを受け付ける。プロジェクトのルートのように `sources` を含むだけのディレクトリも `sources` の外)、計装の対象でないファイル(仮3の短い開始タグのファイルと、下の php がコンパイルできないファイルを含む)を直接渡した、は `filter`。ディレクトリの下の対象でないファイルは黙って外す)。同じ実体のファイルは1回、直接渡したファイルはファイルの扱い。
- 記録: 今見つかるテスト(絞り込みなし)の ID ごとに、保存した記録を読み、使えるか(読める形式、ptest の版が同じ、PHP の minor 版が同じ)を決める。使える記録が1件も無ければ `no_coverage`。今は見つからないテストの記録と、読み込み中の記録は使わない。`#[Skip]` は仮7。
- 分母は、対象のファイルを今のソースで解析して数える(手順1の解析。書き込みはしない)。[計装の対象](../spec/coverage.md#計装の対象)のとおり、php がコンパイルできないファイルは分母にも出力にも入れない。`ptest run --coverage` は計装済みコードを `.ptest/instrumented/` に書いて確かめるが、`ptest coverage` は書けないので、対象のファイルの元のソースを `php -n -l` でまとめて確かめる(`crates/ptest-runner/src/coverage/lint.rs` の、まとめて渡して失敗したものを1つずつ確かめ直すやり方を使う)。この手順では、全てのテストの版の関数が今と同じ中身であるものとして、記録の行と側をそのまま使う(中身の比べ方と位置の移し方は手順6)。
- 出力: ファイルはパスのバイト列の昇順。ファイルごとに `file` の行、続けて通っていない行(`line`)と通っていない側(`branch`)を行と桁の順。ファイルを渡したときは穴が無くても `file` の行を出す。ディレクトリでは穴のあるファイルだけ(手順6の後は、記録の後に変わった関数のあるファイルも)。片側だけ通っていない分岐だけに `tests`(ID のバイト列の昇順で先頭から10件)と `tests_total`。最後に、使える記録の無いテストがあれば `notice`(仮6)。text は[ptest coverage](../spec/coverage-report.md#ptest-coverage)の確認の例の項目と順(文面は定めない)。
- `.ptest/` の下に何も書かない(`.ptest/` が無ければ作らない)。テストを実行しない(php ワーカーを起動しない)。

前提: 手順4。
変えてよい範囲: 主に `crates/ptest/src/args.rs`、`crates/ptest/src/main.rs`、`crates/ptest/src/output.rs`、`crates/ptest/src/output/jsonl.rs`、`crates/ptest/src/` の新しいモジュール、`crates/ptest-core/src/lib.rs`、`crates/ptest-core/src/problem.rs`、`crates/ptest-core/src/coverage.rs`、`crates/ptest-runner/src/store.rs`、テスト。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。`crates/ptest/tests/coverage_cases/` に置き、`ptest run --coverage` の後に `ptest coverage --format jsonl` を実行して、出力の行の `type`、項目、順と、終了コードで見る(`message` の文面は見ない)。RED を見てから実装する。
- `uncovered_side_of_each_construct_is_shown_with_its_kind_and_side`: 表の構文ごとに、片方の側だけを通るテストを持つプロジェクトで、通っていない側が `kind` と `side` の値の表のとおりに出る(`elseif`、`for`、`do`、`foreach`、`case`、`default`(`switch`)、`match_arm`、`match_default`、`catch`、`short_ternary`、`coalesce`(`??` と `??=`)、`&&`(`and` を含む)、`||`(`or` を含む)を全て含む。変更の合意の[分岐の記録](../changes/coverage-report.md#分岐の記録)の1つ目の検証。`決定:` 81、84、86行)。
- `fallthrough_case_match_true_arm_and_interleaved_generators_record_their_own_sides`: `switch` で前の `case` から続けて入っただけの `case` は `matched` の側が通っていないと出る、`match(true)` に `1` を返す条件の腕は `matched` が通っていないと出る、判定の途中で止めた2つのジェネレータを交互に進めるテストで、それぞれの判定の側が進んだとおりに出る(2つ目の検証)。
- `positions_are_the_line_and_character_column_of_each_construct`: 同じ行に同じ種類の分岐を2つ置いたプロジェクトで、`column` がそれぞれの位置の決まり(条件か値の始まり、`case` と腕と `catch` の始まり、三項演算子と `??` の左側の始まり、`&&` と `||` の右側の始まり、`for` は最後の条件の始まり)になり、2つが区別できる(`決定:` 85行)。
- `side_taken_only_while_loading_is_not_saved`: テストファイルの読み込み中にだけ進んだ側が、`ptest coverage` で通っていない側として出る(`決定:` 80行の前半)。
- `side_decided_after_a_later_test_resumed_the_generator_belongs_to_the_starting_test`: テスト A で判定の途中で止めたジェネレータを static に置き、テスト B で再開して側を決めると、`ptest coverage` で、その側が通った側になり(B を実行し直さない絞り込みの後でも)、その分岐が片側だけ通っているときの `tests` に A が入り B が入らない(`決定:` 80行の後半)。
- `tests_are_those_that_took_either_side_and_not_those_stopped_by_an_earlier_case`: `case 1` に一致するテスト A と、`case 2` に一致しないテスト B があるとき、`case 2` の `tests` に B だけが入る(`決定:` 82行)。
- `half_covered_branch_lists_the_first_ten_test_ids_and_the_total`: 11件のテストが同じ判定の片側だけを通るとき、`tests` が ID のバイト列の昇順の先頭10件で、`tests_total` が 11。両方の側とも通っていない分岐と `line` の行には `tests` と `tests_total` が無い(変更の合意の[位置を辿る](../changes/coverage-report.md#位置を辿る)の検証。`決定:` 91行)。
- `lines_passed_by_tests_not_rerun_after_a_filtered_run_are_still_covered`: 2件のテストのうち1件だけを `--filter` で `--coverage` を付けて取り直した後の `ptest coverage --format jsonl` の `line` と `branch` の行が、取り直さなかったテストが通った所を含まない(変更の合意の検証。`決定:` 89行の後半)。
- `records_of_a_deleted_test_are_not_used`: テストファイルの中でテストを1件消した後の `ptest coverage` で、そのテストだけが通った行が通っていないと出る(`決定:` 89行)。
- `directory_shows_only_files_with_holes_and_a_file_given_twice_once`: ディレクトリを渡すと穴のあるファイルだけが出る、穴の無いファイルを直接渡すとその `file` の行が出る、ファイルとそれを含むディレクトリを渡すと1回だけ出る、2つのファイルがパスのバイト列の昇順で出る(`決定:` 90行)。
- `coverage_command_writes_nothing_under_ptest_and_runs_no_test`: `.ptest/` の下のファイルの一覧と中身が `ptest coverage` の前後で変わらない。テストが実行されない(テストがファイルに書く印が増えない)(変更の合意の検証)。
- `tests_without_usable_records_are_counted_in_a_notice`: 記録を取っていないテスト1件と `#[Skip]` のテスト1件があるとき、最後の行が `notice` で `missing` が 1(`決定:` 94行)。
- `errors_before_output_exit_with_2_and_their_kind`: `.ptest/coverage/` の無いプロジェクト(`no_coverage`)、存在しないパス、`sources` の外のファイル、`.php` でないファイル(どれも `filter`)、パスを渡さない場合(`usage`)で、それぞれ終了コード 2 と、JSONL の `error` の行の `kind`。text 形式では標準エラー出力に出る(変更の合意の[終了コードとエラー](../changes/coverage-report.md#終了コードとエラー)の検証。`決定:` 96行)。
- `coverage_command_needs_no_extension`: 拡張を置かないプロジェクト(設定の `php` が拡張を読み込まない php)で、保存したカバレッジ(拡張のある php で取ったもの)があれば、`ptest coverage` が終了コード 0 で終わり、通っていない行が出る(変更の合意の検証。`決定:` 95行)。
- `uncovered_places_exit_with_0`: 通っていない行のあるファイルを渡した `ptest coverage` が終了コード 0(変更の合意の[終了コードとエラー](../changes/coverage-report.md#終了コードとエラー)の反例)。
- 全てのテストは `ptest coverage` という名前のコマンドで実行する(`決定:` 76行)。

任せること: 新しいモジュールの分け方と名前。text の文面と字下げ。記録を読む順と持ち方。
止めて戻す条件: なし。

## Step 6 — 記録の後に変わった関数

目的: 関数ごとに、今の中身とテストの版の中身を比べ、中身が同じ関数は記録の行と桁を今の位置に移して使い、記録の後に中身が変わった関数は `stale` の行を出してその関数の位置を出さず、そのファイルの `file` の行を出さない。`ptest run --affected` の後は、その関数の位置が出る。
仕様: [記録の後に変わった関数](../spec/coverage-report.md#記録の後に変わった関数)、[ptest coverage の行](../spec/coverage-report.md#ptest-coverage-の行)(`stale`)、[比べる基準](../spec/affected.md#比べる基準)、[テストの選び方](../spec/affected.md#テストの選び方)。変更の合意の[記録の後に変わった関数](../changes/coverage-report.md#記録の後に変わった関数)と、`決定:` の 90、92、93行。読み方は「承認済みの文書の読み方の注意」の1つ目。

- 版の関数(`FunctionShape`)に、仮1の位置の移し方に要るもの(通過記録を置く文の、記録のときの行の並び)を足す。名前のある関数の外の所は仮2。版の形式の版を上げる(手順4と同じく、古い版は使える記録が無いものになる)。
- 関数の対応は、版の関数の名前(`shape.rs` の `name`。同じ名前には `#2` などが付く)で取る。今は無い関数の記録は使わない。テストの版にその関数が無ければ(記録の後に足した関数)、そのテストはその関数に何も足さない。
- 中身が同じなら、そのテストの、その関数の範囲の行と側を、仮1で今の位置に移す。中身が違い、そのテストがその関数の記録のときの範囲の行か側を通っていれば、その関数を記録の後に変わったものとする(読み方の注意)。
- 記録の後に変わった関数ごとに `stale` の行(`path`、`line` は今の宣言の行、`function`、`message`)を、ファイルの中の位置の順に混ぜて出す。そのファイルの `file` の行は出さず、同じファイルの他の関数の位置は出す。ディレクトリを渡したときも、記録の後に変わった関数のあるファイルは出す。
- `--affected` の版の比べ方とテストの選び方は変えない。

前提: 手順5。
変えてよい範囲: 主に `crates/ptest-core/src/affected/shape.rs`、`crates/ptest-core/src/affected/version.rs`、`crates/ptest-core/src/instrument/walk.rs`、`crates/ptest-runner/src/store/codec.rs`、`crates/ptest/src/` の `ptest coverage` のモジュール、テスト。
終わりの条件: 下のテストが通り、今の `--affected` のテスト(`crates/ptest/tests/affected.rs` と `affected_cases/`)が全て通り、テストのコマンドが全て通る。
示し方: テスト。手順5と同じ所に置く。
- `adding_a_line_at_the_top_moves_the_positions`: `--coverage` の後に、穴のあるファイルの先頭に1行足すと、`ptest coverage` の `line` と `branch` の行が、ずれた後の行番号で出る(変更の合意の検証の1つ目)。
- `changed_function_is_stale_until_an_affected_run`: 関数 g と h を持ち、テストが g と h を別々に通るプロジェクトで、`--coverage` の後に g の本体を変えると、g について `stale` の行(`path`、`line` が今の g の宣言の行、`function`、`message` を持つ)が出て、g の中の位置は出ず、h の位置は出て、そのファイルの `file` の行は出ない。続けて `ptest run --affected` を実行すると、`stale` の行が無くなり、g の位置が出る(変更の合意の検証の2つ目。`決定:` 92、93行)。
- `directory_shows_a_file_whose_only_news_is_a_stale_function`: 穴が無く、記録の後に変わった関数だけがあるファイルが、ディレクトリを渡したときに出る(`決定:` 90行の後半)。

任せること: 版に足すものの形と符号化。比べる処理の置き場所。
止めて戻す条件: なし。

## Step 7 — 速さの計測

目的: C1 を足した `ptest run --coverage` と、何も変えない `ptest run --affected` の時間を、変更の前と後で同じ条件で計り、数字を報告する。上限は決めない。
仕様: 変更の合意の[速さの計測](../changes/coverage-report.md#速さの計測)、[Laravel のサンプルでの、テスト1件あたりの時間](../notes/mutation-measurements.md#laravel-のサンプルでのテスト1件あたりの時間)。

- 計るのは人である(変更の合意の検証のとおり)。実装者は、計る手順と、変更の前の ptest(`main` の `b7d4a82` を release でビルドしたもの)と後の ptest(このブランチを release でビルドしたもの)を用意し、手順を報告に書く。
- 条件: 同じ Laravel のサンプル(テスト 900件)、同じ php と同じ php の拡張の状態(PCOV と Xdebug を読み込むかどうかを前後で揃え、報告に書く)、同じワーカーの数。変更の前と後の `ptest run --coverage` を交互に3回ずつ実行して、全体の時間を比べる。`--affected` は、`--coverage` を1回実行した後に何も変えずに `ptest run --affected` を前後で交互に3回ずつ実行する(前後で保存の形式が違うので、それぞれの ptest で取った `.ptest/coverage/` を使う)。

前提: 手順1〜6。
変えてよい範囲: なし(計測のスクリプトを `php/bench/` などに足す場合は、その場所だけ)。
終わりの条件: 前後の時間(3回ずつの値)と条件が、報告に書かれている。
示し方: 外部 — 人が、上の条件で実行し、全体の時間を前後で比べる。合否は無く、数字を報告することが求められる。
任せること: 計測のスクリプトを作るかどうか。
止めて戻す条件: Laravel のサンプルがこの環境に無く、用意の仕方も分からない場合(計測をせずに終えず、そのことを報告して人に任せる)。何も変えない `ptest run --affected` の時間が、変更の前よりはっきり延びた場合(手順6で版に足したものが原因になり得る。上限は決まっていないので、数字を添えて人の判断に任せる)。

## 検証の対応表

| 承認済みの内容 | 手順 | テスト |
|---|---|---|
| [分岐の記録](../changes/coverage-report.md#分岐の記録) の検証1 | 5 | `uncovered_side_of_each_construct_is_shown_with_its_kind_and_side` |
| 同 検証2 | 5 | `fallthrough_case_match_true_arm_and_interleaved_generators_record_their_own_sides` |
| 同 検証3(反例の書き方で違いが出ない) | 2 | `failed_assert_message_with_and_or_is_the_same_with_and_without_coverage`、`undefined_variable_left_of_coalesce_warns_the_same_with_and_without_coverage`、`nan_condition_warns_once_with_and_without_coverage`、`defined_variables_are_the_same_with_and_without_coverage` |
| 同 検証4(判定の途中で止めたジェネレータでメモリの使用量が増えない) | 2 | `generators_suspended_in_a_decision_whose_condition_yields_hold_no_more_memory_with_coverage` |
| [集計の分岐の割合](../changes/coverage-report.md#集計の分岐の割合) | 1、2 | `summary_coverage_keeps_the_line_fields_and_adds_the_branch_fields`、`branch_denominator_includes_files_no_test_loads_and_branch_percent_never_fails_the_run`、`branch_sides_count_only_the_sides_taken_while_tests_run` |
| [穴のあるファイルの割合](../changes/coverage-report.md#穴のあるファイルの割合) | 3 | `only_files_with_holes_get_a_file_line_before_the_summary`、`text_shows_the_file_line_just_before_the_coverage_line`、`affected_run_shows_no_file_line` |
| [位置を辿る](../changes/coverage-report.md#位置を辿る) | 5 | `lines_passed_by_tests_not_rerun_after_a_filtered_run_are_still_covered`、`half_covered_branch_lists_the_first_ten_test_ids_and_the_total`、`directory_shows_only_files_with_holes_and_a_file_given_twice_once`、`records_of_a_deleted_test_are_not_used`、`coverage_command_writes_nothing_under_ptest_and_runs_no_test` |
| [記録の後に変わった関数](../changes/coverage-report.md#記録の後に変わった関数) | 6 | `adding_a_line_at_the_top_moves_the_positions`、`changed_function_is_stale_until_an_affected_run` |
| [終了コードとエラー](../changes/coverage-report.md#終了コードとエラー) | 5 | `errors_before_output_exit_with_2_and_their_kind`、`coverage_command_needs_no_extension`、`uncovered_places_exit_with_0` |
| [速さの計測](../changes/coverage-report.md#速さの計測) | 7 | 外部(人が計る) |
| `決定:` 76行(コマンドの名前) | 5 | 手順5の全てのテスト |
| `決定:` 77行(項目と丸め) | 1、2 | `summary_coverage_keeps_the_line_fields_and_adds_the_branch_fields`、`branch_percent_is_99_9_and_0_1_near_the_ends` |
| `決定:` 78行(分母と分子) | 2 | `branch_denominator_includes_files_no_test_loads_and_branch_percent_never_fails_the_run` |
| `決定:` 79行(数える所) | 1 | `branches_are_counted_only_where_line_records_are_placed` |
| `決定:` 80行(読み込み中、中断した判定) | 2、5 | `branch_sides_count_only_the_sides_taken_while_tests_run`、`side_taken_only_while_loading_is_not_saved`、`side_decided_after_a_later_test_resumed_the_generator_belongs_to_the_starting_test` |
| `決定:` 81行(2つの側) | 1、2、5 | `every_construct_has_two_sides_and_variants_count_as_their_construct`、`each_side_of_every_construct_is_counted_once_taken`、`uncovered_side_of_each_construct_is_shown_with_its_kind_and_side` |
| `決定:` 82行(判定に来たテスト) | 5 | `tests_are_those_that_took_either_side_and_not_those_stopped_by_an_earlier_case` |
| `決定:` 83行(`default` の無い `match`) | 1 | `every_construct_has_two_sides_and_variants_count_as_their_construct` |
| `決定:` 84行(`??=`、`and`/`or`、数えないもの) | 1、5 | `every_construct_has_two_sides_and_variants_count_as_their_construct`、`uncovered_side_of_each_construct_is_shown_with_its_kind_and_side` |
| `決定:` 85行(位置) | 5 | `positions_are_the_line_and_character_column_of_each_construct` |
| `決定:` 86行(`kind` と `side`) | 5 | `uncovered_side_of_each_construct_is_shown_with_its_kind_and_side` |
| `決定:` 87行(mutate と fuzz に入れない) | 2 | テストを足さない(変更の合意のとおり)。未検証として返す |
| `決定:` 88行(`--coverage` のときだけ、text の位置) | 3 | `text_shows_the_file_line_just_before_the_coverage_line`、`affected_run_shows_no_file_line` |
| `決定:` 89行(数え方の元) | 3、5 | `file_line_counts_only_this_run`、`lines_passed_by_tests_not_rerun_after_a_filtered_run_are_still_covered`、`records_of_a_deleted_test_are_not_used` |
| `決定:` 90行(ファイルとディレクトリ、順) | 5、6 | `directory_shows_only_files_with_holes_and_a_file_given_twice_once`、`directory_shows_a_file_whose_only_news_is_a_stale_function` |
| `決定:` 91行(テストの ID の順と件数) | 5 | `half_covered_branch_lists_the_first_ten_test_ids_and_the_total` |
| `決定:` 92行(関数ごとの比べ方) | 6 | `changed_function_is_stale_until_an_affected_run` |
| `決定:` 93行(`stale` の項目) | 6 | `changed_function_is_stale_until_an_affected_run` |
| `決定:` 94行(`notice`) | 5 | `tests_without_usable_records_are_counted_in_a_notice` |
| `決定:` 95行(分母と拡張) | 5 | `coverage_command_needs_no_extension` |
| `決定:` 96行(終了コードとエラー) | 5 | `errors_before_output_exit_with_2_and_their_kind` |
| `決定:` 97行(保存の形式、古い形式) | 4 | 古い形式のファイルを作るテストは、定めていない形式を固定するので足さない。未検証として返す |
| `決定:` 98行(`CONTEXT.md`) | なし | `0710f88` で済んでいる |

## 実装に任せること

- 分岐の記録の埋め込みの形、拡張に足す処理の形、側のキーの割り当て(「分岐の記録の埋め込みで守ること」を全て守る限り)。
- 保存と版の符号化、型の名前、モジュールの分け方。
- text 形式の文面、字下げ、色(仕様が定めない)。
- 新しいテストのファイルとモジュールの置き方(`crates/ptest/tests/coverage.rs` の `Project` を使う限り)。テストの名前は、上の名前を基にしてよいが、検証の対応表との対応が分かるようにする。

## 止めて戻す条件

各手順のものに加えて、計画全体で次の場合は止めて戻す。

- 実装が変更の合意か仕様のどれかの文と食い違うと分かった場合(brainstorm に戻す。食い違う文と、食い違いの内容を添える)。
- 計画の手順の前提(ファイルの場所、関数の名前、今の動き)がこの計画と違っていて、計画どおりに進められない場合(cycle に戻す)。

## テストのコマンド

```text
cargo test --workspace
```

統合テストは C の拡張を自分でビルドするので、`cc` と `php-config`(環境変数 `PTEST_PHP_CONFIG` で指定できる)が要る(`crates/ptest/tests/support/mod.rs` の冒頭)。

## 範囲外

変更の合意の[範囲外](../changes/coverage-report.md#範囲外)のとおり: MC/DC、`ptest mutate` に条件を `true` や `false` に置き換える mutant を足すこと、C2(パス網羅)、しきい値で終了コードを変える仕組み、mutation・PBT・fuzz と合わせて判定するゲート、ダッシュボードと HTML・Clover などのレポート、`ptest fuzz` の探索に分岐の記録を使うこと。加えて、`--affected` のテストの選び方を変えることと、`ptest coverage` に `--filter` などの他の絞り込みを足すことも、この計画では行わない。
