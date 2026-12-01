# ptest mutate の実装計画

## 目的

`ptest mutate` と `ptest accept` を使えるようにする。利用者は、演算子を置き換えた mutant をテストが killed にするかを、テスト1件ごとに fork した子での判定で知る。survived の mutant、通るテストの無い mutant、単独で失敗するテストが出力に出る。確認済みの記録と `--since` での絞り込みも使える。

## 仕様

手順が依る仕様は次のとおり。仕様の文章はこの計画に写していない。各手順では、リンク先の節を読むこと。

- [mutation](../spec/mutation.md)(主な仕様。この計画の範囲は、この文書の全ての節)
- [設定](../spec/config.md):[設定の項目](../spec/config.md#設定の項目)、[ptest が作るファイル](../spec/config.md#ptest-が作るファイル)、[動かせる範囲](../spec/config.md#動かせる範囲)
- [カバレッジ](../spec/coverage.md):[取る条件](../spec/coverage.md#取る条件)、[計装の対象](../spec/coverage.md#計装の対象)、[通過記録](../spec/coverage.md#通過記録)、[読み込み](../spec/coverage.md#読み込み)、[パスと行](../spec/coverage.md#パスと行)、[テストの結果への影響](../spec/coverage.md#テストの結果への影響)
- [ptest の拡張](../spec/extension.md):[役割](../spec/extension.md#役割)、[読み込ませる条件](../spec/extension.md#読み込ませる条件)、[使えないとき](../spec/extension.md#使えないとき)、[差し替え](../spec/extension.md#差し替え)、[テストから見える違い](../spec/extension.md#テストから見える違い)
- [出力](../spec/output.md):[失敗の種別](../spec/output.md#失敗の種別)、[test の行](../spec/output.md#test-の行)、[error の行](../spec/output.md#error-の行)
- [テストの実行](../spec/test-run.md):[実行前のエラー](../spec/test-run.md#実行前のエラー)、[ワーカーの起動](../spec/test-run.md#ワーカーの起動)、[実行の中止](../spec/test-run.md#実行の中止)、[テスト1件の実行順](../spec/test-run.md#テスト1件の実行順)、[テストの境界](../spec/test-run.md#テストの境界)、[テスト間の状態](../spec/test-run.md#テスト間の状態)、[異常時の動き](../spec/test-run.md#異常時の動き)
- 用語: [CONTEXT.md](../../CONTEXT.md)(親、子、単独で失敗するテスト、確認済み、killed、survived)
- 計測の記録: [仕様を決めるときに取った計測](../notes/mutation-measurements.md)

mutation.md の冒頭からリンクされている `docs/notes/poc/fork-followup.md` は、このブランチに無い。中身は `git show poc/fork-followup:docs/notes/poc/fork-followup.md` で読める。手順で要る事実は、この計画の中に書いた。

## 方式と理由

### 全体の形

`ptest run --coverage` の仕組みをそのまま使って、上に3つ足す。

1. **計装**:今の計装(`crates/ptest-core/src/instrument.rs` の `Walker`)は、通過記録を置く文を決めている。mutant の行は「通過記録のある一番内側の文の開始行」なので、mutant を見つける処理と切り替えの埋め込みは、同じ `Walker` の判断(本体の中か、`assert()` の引数の中か、記録を置く文か)を使う。別の歩き方を作ると、通過記録と mutant の行が食い違う。`--coverage` の計装済みコードは、1バイトも変えない(今のテストが守る)。
2. **ワーカー**:`php/src/worker.php` の php ワーカーに、親として振る舞う動き方を足す。準備ファイルとテストファイル1つを読み込み、本体からテスト1件ずつの指示を受けて fork する。子は、今の `TestFunction` でテストを1件実行して結果を返し、PHP の終了処理を通らずに終わる。fork、回収、終了は ptest の拡張(`ext/ptest.c`)に足す関数で行う。
3. **本体**:`crates/ptest-runner` に、単独での実行、mutant の実行、タイムアウトの実行し直しを行う部分を足す。ワーカーの起動、やり取り(`protocol.rs`、`wire.rs`)、計装済みコードの書き出しと php での構文の確認(`coverage.rs` の `prepare`)、拡張の知らせの読み取り(`coverage.rs` の `MarkFilter` と `Reports`)は、今のものを使う。`crates/ptest` にサブコマンドと出力を足す。

### 手順の順番の理由

仕様には、確かめていない前提が3つある。どれかが成り立たないと、後の手順の作りが変わる。そのため、最初の3手順で確かめる。

- 行数を変えない切り替えの形が、比較の演算子と、演算子自身が出すエラーでも成り立つか([任せたこと](../spec/mutation.md#任せたこと)の1行目)。成り立たなければ、[計装](../spec/mutation.md#計装)を満たせないので、仕様に戻す。手順 1。
- 拡張の fork の関数が、計装済みコードを読み込んだ状態で動くか。失敗したときに何を返すか。子が fatal error や `exit()` で止まるときに、利用者の `auto_prepend_file` が登録した shutdown 関数も含めて、終了処理を通らないか([任せたこと](../spec/mutation.md#任せたこと)の最後の2行)。手順 2。
- テスト1件ごとに fork した判定が、新しいプロセスでの判定と合うか。計測([計測の出どころ](#計測の出どころ))は、mutant 1件ごとに fork して、その子で全てのテストを順に実行した形だけである。手順 3。

並列の負荷の下でのタイムアウトの倍率と定数は、mutant の実行が並列に動いてからでないと測れない。手順 9 の直後(手順 10)に測る。macOS での開いたソケットの調べ方は、ここでは確かめられない。仕様のとおり、調べられない環境は「検知ができない環境」として動かす(手順 8)。

手順 4 から先は、作るものの依存の順である。本体のサブコマンド(手順 6)を、実行の部分(手順 7)より先に作る。拡張を使う検査は全て `crates/ptest/tests/` にあり(拡張をビルドする補助 `crates/ptest/tests/support/mod.rs` がそこにある)、仕様の「確認」の多くは `ptest mutate` の出力で確かめるためである。

### 計測の出どころ

- PoC の拡張(fork の関数を足したもの):ブランチ `poc/fork-followup` の worktree(この worktree から見て `../poc-fork-followup/`。`git worktree list` で場所が分かる)の `poc/build/ext-fork/ptest.c` の 873〜1001 行。git では無視されているファイルで、その worktree にしか無い。要点は次のとおり。
  - `ptest_fork()`:`fork()` をそのまま呼び、親で子の pid、子で 0、失敗で -1。
  - `ptest_fork_child_init()`:`fork()` の後、子で `php_child_init()`(`main/php_main.h`)を呼ぶ。`pcntl_fork()` と同じ。仕様はこちらを求める。
  - `ptest_wait(int $pid)`:`waitpid` を `EINTR` で繰り返す。`['pid', 'raw', 'exited', 'code', 'signaled', 'signal']` を返し、失敗で -1。
  - `ptest_exit_now(int $code)`:`_exit()`。PHP の終了処理を通らない。
  - `ptest_kill(int $pid, int $signal)`:`kill()`。PHP の親が子を止める場合のためのもの。この計画では本体が子を止める(仮の答え 4)ので、製品には足さない。
  - `ptest_errno()`:上の関数が最後に失敗したときの errno。手順 2 の失敗の確認に使える。
  - これらは `Ptest\Internal\Coverage` のメソッドではなく、モジュールの関数にしてあった。`ptest.map` が無いと、そのクラスは登録されないためである。
- fork の手段の比較の結果(`git show poc/fork-followup:docs/notes/poc/fork-followup.md` の「fork の手段:pcntl と ptest の拡張」の節)。
  - pcntl と posix を読み込まない php で、拡張の関数だけで fork、終了、回収ができた。
  - 子で fatal error(捕まえない例外、メモリ不足)が起きると、どちらの手段でも、親が登録した shutdown 関数が子で実行された。
  - 計装済みコードに差し替える状態(`ptest.map` を指定した状態)と、関数が失敗する場合は、試していない。
- 読み込みだけの fork と新しいプロセスの比較(同じ文書の「結論」の節):brick/math の 394件で、5回とも判定が一致した。この比較では、mutant 1件ごとに fork し、その子で通るテストを順に実行した。
- 子の終了処理(`docs/notes/mutation-measurements.md` の「子が fatal error で止まるときの終了処理」):親が最初に登録した shutdown 関数の中で子を止めると、後から登録された shutdown 関数とデストラクタは実行されなかった。pcntl と posix を使った形だけで確かめている。

### 仮の答え

仕様が決めていない判断のうち、この計画で決めたもの。括弧の中は、こう言われたら変える、という条件である。

1. **確かめた結果の置き場所。** 手順 1、2、3、10 の結果は、`docs/notes/mutation-measurements.md` に節を足して書く。冒頭の「壁打ちの中で」という範囲の書き方も、実装の前と途中の確認を含むように直す。理由:同じ論点(切り替えの形、子の終了処理、タイムアウト)の前の計測がこのファイルにあり、並べて読めるため。(別のファイルにすべきと言われたら、そこで作業を止めて、置き場所と `docs/README.md` の一覧の扱いを確認する)
2. **mutant を有効にする状態の置き場所。** 有効な mutant の番号(と、切り替えの形が要るなら補助のもの)は、通過記録の置き場のクラス `Ptest\Internal\Coverage` に置く。新しいクラスや関数を宣言しない。理由:[テストから見える違い](../spec/extension.md#テストから見える違い)は、クラスが1つ宣言されることと fork の関数だけを挙げていて、それ以外の違いは不具合と定めている。計装済みコードは利用者の `auto_prepend_file` の中でも動くので、PHP 側のライブラリより前にあるもの(拡張が用意するクラス)でなければならない([役割](../spec/extension.md#役割)の2つめ)。(新しいクラスを宣言してよいと言われたら、そちらに分ける)
3. **fork の関数の名前。** 名前空間 `Ptest\Internal` の中の関数にする(例:`Ptest\Internal\fork`)。理由:仕様は関数が宣言されることだけを定め、名前を定めていない。利用者の関数と名前がぶつからないようにするため。(グローバルの名前にと言われたら変える)
4. **タイムアウトした子を止める手段。** 本体が子を止めることは、仕様が決めている([タイムアウト](../spec/mutation.md#タイムアウト)、拡張の[役割](../spec/extension.md#役割)の関数の一覧に子を止める関数が無い)。決めたのは手段である。
   - 本体が、子の pid に SIGKILL を送る。pid は、子が本体への最初のメッセージで送る(今の `hello` は pid を含む)。親は回収だけを行い、子の終わり方を本体に知らせる。
   - そのために、`rustix` を unix 全体の依存にして、プロセスにシグナルを送る機能を足す。今は Linux だけの依存で、機能は `pipe` だけである。ワークスペースは `unsafe_code = "forbid"` なので、libc の `kill` を直接は呼べない。今の `Worker::kill` は `std::process::Child::kill` で、本体が起動したプロセス(親)しか止められない。rustix 1.x のどの関数と機能で送るかは、`cargo doc -p rustix` で確かめる。
   - 親が回収した後に、本体が同じ pid に送る隙間を無くすため、親は、本体が「止めた」か「止めない」と返すまで回収を待つ。または、本体は、子の接続が切れた後には送らない。どちらにするかは実装者に任せる。

   (親が子を止める形にと言われたら、拡張に止める関数を足すことになり、仕様の役割の一覧を直す必要があるので、仕様に戻す)
5. **子と本体の接続。** 子は、親から受け継いだ接続には書かない。fork の直後に、本体へ自分の接続を新しく開き、結果をそこに送る。理由:本体がタイムアウトで子を止めると、書きかけのメッセージが残る。親の接続に残ると、親とのやり取りが壊れる。子の接続なら、捨てればよい。子が接続を1つ開くので、子の中のリソースの番号は、`ptest run` で同じテストを実行したときと1つずれる。リポジトリは、リソースの番号を `--coverage` の有無で変えないように気を付けている(`php/src/worker.php` の `Hits` のクラスの説明)。この形は、テストから見える違いを1つ足す。(リソースの番号を `ptest run` と揃えるべきと言われたら、親の接続を使い、止めた後に途中のメッセージを捨てられる区切り方を設ける)
6. **fork か回収が失敗したとき。** 本体が続けられなくなった場合として[実行の中止](../spec/test-run.md#実行の中止)にする(`internal`、終了コード 2)。エラーには、資源の制限の確認を勧める文(`ptest_core::problem::RESOURCE_LIMIT_HINT`)を付ける。理由:テストの失敗として数えると、mutant を誤って killed にする。黙って飛ばすと、調べていない mutant が出力から消える。(やり直す、またはテストの失敗として扱うと言われたら変える)
7. **親そのものが止まったとき。** 親が、読み込みの後、テストの指示を待つ間や子を回収する前に止まった場合の扱い。止まる理由は、外から止められた、メモリ不足など。
   - 親を起動し直し、そのとき実行中だった1件(テストか、mutant とテストの組)を、新しい親で1回だけやり直す。子の結果が既に届いていれば、それを使い、やり直さない。
   - やり直しでも親が止まったら、本体が続けられなくなった場合として実行を中止する(`internal`、終了コード 2)。
   - 読み込みの間に止まった場合は、今の[異常時の動き](../spec/test-run.md#異常時の動き)と[実行の中止](../spec/test-run.md#実行の中止)のとおりにする。準備ファイルなら中止、テストファイルなら読み込みの失敗である。

   理由:mutant が効くのは子の中だけなので、親が止まったことを mutant の判定に数えない。(テストの失敗として数えると言われたら変える)
8. **mutant の ID の中の「被演算子のコード」。** 空白とコメントを除いたトークンを、区切りの文字を挟んで並べ、そのハッシュ(短い16進)を ID に入れる。被演算子のコードそのものは入れない。文字列リテラルの中の空白は、トークンの中身として残る。理由:確認済みの記録の「関数の中身のハッシュ」は、空白とコメントで変わらない([確認済みの記録](../spec/mutation.md#確認済みの記録))。ID だけが整形で変わると、整形しただけで記録が「該当する mutant が無い」になる。コードそのものを入れると、長い連鎖の式で ID が際限なく長くなる。(書かれたままのテキストで比べる、またはコードを読める形で入れると言われたら変える)
9. **関数の中身のハッシュの「コメントと空白」。** 空白と、全ての種類のコメント(doc コメントを含む)のトークンを除いて、残りのトークンを区切りの文字を挟んで並べ、ハッシュを取る。範囲は、[差分の実行](../spec/mutation.md#差分の実行)と同じ「宣言の先頭(属性を含む)から本体の終わりまで」。(doc コメントの変更で古くなるべきと言われたら、doc コメントを残す)
10. **出力の `original` と `replacement`。** `original` は、その二項演算子の式のソースのテキストで、空白の並び(改行を含む)を空白1つにまとめたもの。`replacement` は、その演算子だけを置き換え後の演算子にしたもの。200 バイトを超えるときは、演算子とその両側それぞれ 80 バイトまでを残し、削った側に `…` を付ける。(演算子だけを出す、または切り詰めないと言われたら変える)
11. **`ptest accept` が php を使うか。** 使う。設定の読み込み、php のバージョンの確認(構文のバージョンを決めるため)、`sources` の解析、php での計装済みコードの構文の確認(`coverage.rs` の `prepare` の確認)までは、`ptest mutate` と同じものを行う。拡張の確認は行わない。理由:ID は、`ptest mutate` と同じ構文のバージョンで解析しないと一致しない。構文の確認で外れたファイルには mutant を作らない([対象と mutant の種類](../spec/mutation.md#対象と-mutant-の種類)の「計装しないファイルには mutant を作らない」)ので、同じ確認をしないと、`ptest accept` と `ptest mutate --id` で「今のソースにある」の意味が変わる。`ptest accept` のエラーには、仕様が挙げる4つ(`usage`、`filter`、`accepted`、`syntax`)に加えて、`config` と `php` が `ptest run` と同じ形で出る。[実行前のエラー](../spec/mutation.md#実行前のエラー)と同じ形で出す、という仕様の決まりに依る。(php なしで動くべきと言われたら、構文のバージョンを最新に固定する案を検討する)
12. **記録のファイルが無いとき。** `ptest mutate` は、記録が0件として扱う(エラーにしない)。`ptest accept` は、ファイルを作る。読めない(権限など)ときと、形が正しくないときだけを `accepted` のエラーにする。(無いことをエラーにと言われたら変える)
13. **`ptest accept` のファイルの書き方。**
    - ファイル全体を、ptest の形で書き直す。利用者がファイルに書いたコメントは残さない。
    - 記録は ID のバイトの昇順に並べる。バージョン管理の差分が、足した記録の分だけになるようにするためである。
    - 同じディレクトリの一時ファイルに書いてから、名前を変えて置き換える。途中で止まっても、ファイルが半端にならない。
    - 同じ ID を2回渡したときは、記録は1件にし、出力も1行にする。

    (コメントを残す、または足した順に並べると言われたら変える)
14. **`--since` の、行を削除しただけの位置。** git が「今のファイルの `c` 行目の後ろで削除した」と示す位置について、今のファイルの `c + 1` 行目を含む関数を、変更した関数とする。`c + 1` 行目がファイルの外なら、`c` 行目を含む関数とする。理由:削除した位置の直後の行が、その位置を含む関数の中にある。関数の最初の行や属性の行を消した場合も、その関数が対象に入る。関数と関数の間の空行を消しただけなら、どの関数も対象にならない。根拠:git 2.43 で、関数 `b` の中の4行目(ファイルの8行目)を消したとき、`--unified=0` の出力は `@@ -8 +7,0 @@` だった(今のファイルの7行目の後ろで削除。8行目は `b` の中に残る `return $x;`)。(前後の両方の関数を含めると言われたら変える)
15. **`--since` での git の呼び方。** 利用者の git の設定で、出力の形が変わらないようにする。
    - コミットは `git rev-parse --verify --quiet --end-of-options <コミット>^{commit}` で確かめ、得たハッシュを以後に使う。
    - 差分は `git -c core.quotepath=false diff --no-ext-diff --no-textconv --no-color --no-relative --src-prefix=a/ --dst-prefix=b/ --unified=0 -M <ハッシュ> --` で取る。名前の変更の検出(`-M`)は明示する。
    - 追跡していないファイルは、リポジトリのルートで `git ls-files -z --others --exclude-standard` を実行して得る。
    - パスは、`git rev-parse --show-toplevel` を基準にして、プロジェクトのルートからの相対パスに直す。

    理由:[差分の実行](../spec/mutation.md#差分の実行)は「git が差分として出した行」と書く。外部の diff、textconv、色、パスの書き方の設定で出力の形が変わると、行を読み違える。

    根拠:2026-12-01 に git 2.43.0 の一時的なリポジトリで、上の3つのコマンドをこのとおりに実行した。
    - `rev-parse` は、`--end-of-options` を受け付け、`HEAD^{commit}` でハッシュを返して終了コード 0、無い名前で何も出さずに終了コード 1 だった。
    - `diff` は、`--no-relative` を含めて受け付けられた。サブディレクトリから実行しても、パスはリポジトリのルートからの相対パスで出た。
    - `git mv` で名前だけを変えたファイルは、`rename from` と `rename to` だけが出て、`@@` の行は出なかった。
    - `ls-files` は、リポジトリのルートからの相対パスで、追跡していないファイルを出した。

    (利用者の git の設定に従うべきと言われたら変える)
16. **出力の `tests` の「ID の順」。** テストの ID の文字列を、バイトの昇順に並べる。(別の順と言われたら変える)
17. **出力の `tests` と `tests_total` に入れるテスト。** 単独での実行で、使える通過記録(タイムアウトと異常終了以外)がその行を含むテストを全て入れる。単独で失敗するテストも入れる(`excluded_tests` の判定にはそれが要る)。killed と survived の mutant でも同じ数え方にする。(実行したテストだけにと言われたら、killed と survived の mutant だけ数え方を変える)
18. **タイムアウトの上限の倍率と定数。** 手順 10 で測るまでは、10倍 + 0.1 秒にする(`docs/notes/mutation-measurements.md` に引かれた PoC の計測で、1件ずつ順に実行して判定の変化が 0件だった値)。手順 10 の決め方は、その手順に書いた。タイムアウトの検査は、この数値に頼らない作りにする(手順 9)。(手順 10 の結果で変える)
19. **拡張のバージョン。** `ext/php_ptest.h` の `PHP_PTEST_VERSION` を、最初に拡張を変える手順(手順 7)で 1 回上げる(`0.1.0` → `0.2.0`)。理由:本体は、自分と同じバージョンの拡張しか受け付けない(`crates/ptest-core/src/extension.rs` の `required_version`)。関数とクラスの中身が変わるので、古い拡張は、実行の途中で失敗せずに、実行前のエラーになるべきである。(リリースの手順で上げると言われたら、その手順に任せる)
20. **計装済みコードの置き場所。** `ptest mutate` と `ptest accept` の計装済みコードと対応表は、`.ptest/` の下の、`--coverage` とは別のディレクトリに置く。理由:`ptest run --coverage` は実行のたびにそのディレクトリを消して作り直すので、同時に動くと互いのファイルを壊す。(同じ場所でよいと言われたら変える)
21. **「fork ができない OS」の範囲。** unix 以外の OS とする(Rust の `cfg(unix)` で分ける)。理由:unix の OS は `fork()` と `waitpid()` を持つ。(unix の中にも除くものがあると言われたら足す)
22. **開いた接続を調べられない環境。** `/proc/self/fd` を読めない環境とする。Linux 以外の OS は、全てこれに当たる。Linux でも、`/proc` が無い環境はこれに当たる。理由:仕様は「検知ができない環境」と書き、OS では分けていない。(OS で分けると言われたら変える)

### 守ること(仕様から導いたもので、判断ではない)

- 子の中では、ワーカーが「自分の pid と違うプロセスは ptest の処理に戻らずに終わる」と判断する仕組み(`Channel::leaveIfForked`、`Worker::$pid`)を、子の pid に合わせて直す。直さないと、ptest の子が自分自身を「テストが fork したプロセス」とみなして終わる。テストが自分で fork した孫は、今と同じく終わらせる。
- 子の中では、利用者の `auto_prepend_file`、準備ファイル、テストが登録した shutdown 関数を1つも実行させない([fork](../spec/mutation.md#fork))。
  - `Worker::connect` が最初に登録する shutdown 関数で子を終わらせるだけでは足りない。利用者の `auto_prepend_file` は `php/worker.php` より先に動き、そこで登録された shutdown 関数が先に動くためである。
  - 手順 2 で確かめた方法を使う。たとえば、子で fork の直後に、拡張が登録済みの shutdown 関数を外し、ptest の終わり方の関数だけを登録し直す方法である。
- 親は、fork の前に、出力のバッファに溜まったものを出し切る。残すと、子ごとに同じ出力が重なる。
- 子は、テストを始める前に、通過記録の置き場を空にする。親が読み込みの間に通った行が残っていると、全てのテストの通過記録に読み込みの行が入り、`load_only` と `no_tests` の mutant が実行される側に入ってしまう。親が読み込みの間に通った行は、fork の前に親が本体に送る。
- 単独での実行で `#[CasesFrom]` の関数を呼ぶ子では、その呼び出しの間に通った行を、テストの通過記録に入れない。通過記録は「前準備、本体、片付けの間に通った行」([単独での実行](../spec/mutation.md#単独での実行))だからである。
- 子は、テストの片付けと[テストの境界](../spec/test-run.md#テストの境界)を、結果を返す前に実行する。
- 子では、`pcntl_fork()` と同じ初期化(`php_child_init()`)を呼ぶ([任せたこと](../spec/mutation.md#任せたこと)の「拡張の fork の関数の形」が決めている)。検査では見えない([返す未確認の要件](#返す未確認の要件)の 4)。
- 単独での実行が全てのテストファイルについて終わるまで、mutant を1件も実行しない([実行の流れ](../spec/mutation.md#実行の流れ)の 2)。

## 変える範囲

- `crates/ptest-core/src/`:
  - `instrument.rs`(切り替えの埋め込み)
  - mutant と関数の一覧と ID とハッシュを作る新しいモジュール
  - `coverage.rs`(計装の計画を mutate でも使う)
  - `config.rs`(`allow_inherited_connections`)
  - `problem.rs`(エラーの種類)
  - `lib.rs`(`ptest mutate` と `ptest accept` の計画)
  - git の差分を読む新しいモジュール
  - 確認済みの記録のファイルを読み書きする新しいモジュール
- `crates/ptest-runner/src/` の全体
- `crates/ptest/src/`:`args.rs`、`main.rs`、`output.rs`
- `crates/*/Cargo.toml`:`rustix` の対象と機能(仮の答え 4)。TOML を書くのに要るなら、`toml` の機能
- `php/src/worker.php`、`php/worker.php`
- `ext/ptest.c`、`ext/php_ptest.h`
- 検査:`crates/ptest-core/tests/`、`crates/ptest/tests/`(新しく `mutate.rs`、`accept.rs` など)、`crates/ptest-runner/tests/`
- `docs/notes/mutation-measurements.md`(手順 1、2、3、10 の結果)

仕様の文書(`docs/spec/`)、`CONTEXT.md`、`docs/README.md`、`examples/` は変えない。

## 手順の順番と前提

| 手順 | 中身 | 前提 |
|---|---|---|
| 1 | 確認:行数を変えない切り替えの形 | なし |
| 2 | 確認:拡張の fork の関数と、子の終了処理 | なし |
| 3 | 確認:テスト1件ごとの fork での判定 | なし |
| 4 | mutant、関数、ID、関数の中身のハッシュ | 1 |
| 5 | 切り替えを埋め込む計装 | 1、4 |
| 6 | `ptest mutate` のコマンド、計画、実行前のエラー | 4、5 |
| 7 | fork での実行と単独での実行 | 2、3、6 |
| 8 | fork の前に開いた接続 | 9 |
| 9 | mutant の実行、状態、タイムアウト | 7 |
| 10 | 確認:並列の負荷の下でのタイムアウトの倍率と定数 | 9 |
| 11 | 確認済みの記録と `ptest accept` | 9 |
| 12 | 差分の実行(`--since`) | 9 |
| 13 | 全体の確認 | 1〜12 |

手順 1、2、3 は互いに独立で、どの順でもよい。手順 8、10、11、12 は、どれも手順 9 の後で、互いに独立である。

## 手順

### 手順 1 — 行数を変えない切り替えの形を決める

目的:mutant の切り替えを埋め込む形を、[計装](../spec/mutation.md#計装)を満たすものに決め、その根拠を記録する。仕様:[計装](../spec/mutation.md#計装)、[対象と mutant の種類](../spec/mutation.md#対象と-mutant-の種類)、[パスと行](../spec/coverage.md#パスと行)、[テストの結果への影響](../spec/coverage.md#テストの結果への影響)、[テストから見える違い](../spec/extension.md#テストから見える違い)、[任せたこと](../spec/mutation.md#任せたこと)。

前提:なし。拡張に手を入れる形を試すなら、`ext/` を作業用のディレクトリに写して、手を入れてビルドする。ビルドのコマンドは `crates/ptest/tests/support/mod.rs` と同じ引数で `cc` を呼び、ヘッダの場所は `/nix/store/4na235r8xkv3pcg8n60750hi463dvh9i-php-8.5.13-dev/bin/php-config --includes` で得る(`phpize` と `php-config` は PATH に無い)。

変えてよいもの:`docs/notes/mutation-measurements.md` だけ。確かめるためのスクリプトと拡張の写しは、リポジトリの外(作業用のディレクトリ)に置き、コミットしない。

満たす条件:算術、比較、論理の各演算子について、次の全てを満たす形が1つ決まり、`docs/notes/mutation-measurements.md` に、形、試した例、結果、条件(php のバージョン、`pcov.enabled` の値、OPcache)が書かれている。1〜8 は、mutant が無効の場合と、有効の場合(置き換え後の演算子として働くこと以外が同じ)の両方で確かめる。

1. 計装済みコードの行数と、各文の開始行が、元と同じ。演算子と被演算子が別の行にある式(複数行の式)でも同じ。
2. 被演算子の中の呼び出しの行番号(スタックトレース)が、元と同じ。
3. 被演算子が評価される回数と順番が、元と同じ。少なくとも次の場合で確かめる。
   - `&&`、`||`、`and`、`or` の短絡(4 通りの入力の全て)
   - 被演算子が同じ関数を呼ぶ場合(再帰。その中でも同じ式の切り替えが動く)
   - 被演算子の中の `yield`(ジェネレータ)と `Fiber::suspend()`(ファイバー。止まっている間に、別の処理が同じ式を実行する)
   - 2つめの被演算子が例外を投げる場合(その後の同じ式の実行が、前の値を引き継がない)
4. 演算子自身が出すエラー、警告、deprecation は、ファイル、行、`getTrace()` が元の演算子の場合と同じになる。少なくとも次の例で比べる。
   - `/` と `%` の 0 での除算(`DivisionByZeroError`)
   - 配列と整数の算術(`TypeError`)
   - 先頭だけ数字の文字列の算術(警告)
   - 小数部のある float の `%`(deprecation)
   - 有効にした置き換え後の演算子が出すエラー(`*` を `/` にした mutant で、0 で割る)
   - ptest がテストの失敗として出す場所と、トレースの行
5. 元の関数の中に、新しいローカル変数ができない(`get_defined_vars()` が元と同じ)。
6. 被演算子の値(オブジェクト)が、元より長く生き残らない(デストラクタが元と同じ時点で動く)。上の 3 の例外の場合も含む。
7. 次の場所で、php がコンパイルでき、上の 1〜6 が成り立つ。
   - `assert()` の引数の中(ここには mutant を作らないが、周りの式の切り替えがあっても、`assert()` の説明が変わらない)
   - 文字列の中の式(`"{$a[$i + 1]}"`)
   - 長い連鎖(数千項の `+` や `||`)
   - 代入と並んだ `and`、`or`(`$x = a and b`。`=` が先に結び付く)
8. 同じ演算子に置き換えが2つある比較(`<` を `<=` と `>=` に)を、どちらか一方だけ有効にできる。

あわせて、元のコード、通過記録だけの計装、決めた形の3つで、同じ処理の時間を測って記録する(判定の条件ではない。[任せたこと](../spec/mutation.md#任せたこと)で「確認していない」とされた点である)。

候補の例(決めるのは確かめた結果である):

- 拡張に C で書いた補助のメソッドを `Ptest\Internal\Coverage` に置き、`a + b` を、改行の位置を変えずに `\Ptest\Internal\Coverage::<補助>(<番号>, a , b)` にする形。計測の記録にある形である。ただし、内部のメソッドの中で投げられた例外の `getTrace()` には、そのメソッドの呼び出しが入るので、4 は満たせない見込みが高い。最初に 4 を確かめ、満たせなければ時間を使わずに次に移る。
- 被演算子の値を、そのクラスの静的プロパティに一時的に移し、元の演算子そのものを、元と同じ行の利用者のコードの中で実行させる形。4 は満たしやすいが、1、3(再帰、ジェネレータ、ファイバー、例外)、6 で壊れやすい。

示し方:確認。

1. 作業用のディレクトリで、上の例を元のコードと各候補の形で実行する php のスクリプトを書き、`php -n -d extension=<写した拡張> <スクリプト>` で実行して、結果を突き合わせる。
2. 決めた形の結果を `docs/notes/mutation-measurements.md` に書く。

実装者に任せること:候補の選び方、確かめるスクリプトの作り方、記録の書き方。

止めて戻す条件:上の 1〜8 を全て満たす形が見つからない場合は、作業を止める。試した形と、満たせなかった条件と例を書いて戻す。仕様の[計装](../spec/mutation.md#計装)を満たせないことになるので、仕様に戻す判断になる。

### 手順 2 — 拡張の fork の関数と、子の終了処理を確かめる

目的:拡張に足す fork、回収、子の終了の関数が、`ptest mutate` の条件で動くことを確かめ、作りを決める。仕様:[fork](../spec/mutation.md#fork)、[役割](../spec/extension.md#役割)、[差し替え](../spec/extension.md#差し替え)、[テストから見える違い](../spec/extension.md#テストから見える違い)、[任せたこと](../spec/mutation.md#任せたこと)。

前提:なし。PoC の拡張のソース(上の[計測の出どころ](#計測の出どころ))を読める。

変えてよいもの:`docs/notes/mutation-measurements.md` だけ。確かめるための拡張の写しとスクリプトは、リポジトリの外に置き、コミットしない。

満たす条件:`docs/notes/mutation-measurements.md` に、次の結果と条件が書かれている。

1. 拡張に、PoC と同じ形の関数(fork の後に子で `php_child_init()` を呼ぶもの、回収、`_exit()` で終わるもの)を足したものを、`-n` で pcntl と posix を読み込まない php(`extension_loaded('pcntl')` と `extension_loaded('posix')` が false であることを記録する)に読み込ませる。`ptest.map` で計装済みコードに差し替える状態で、次を確かめる。
   - 親が計装済みのファイルを読み込んだ後に fork した子が、その計装済みコードを実行でき、通過記録の置き場に書ける。
   - 子が初めて読み込む計装の対象のファイルも、子の中で差し替えられる。
2. 子で shutdown 関数を1つも実行させずに終わる方法。次の全てで、shutdown 関数とデストラクタが子で動かず、親の出力バッファが子から出力されない。
   - shutdown 関数を登録する場所:利用者の `auto_prepend_file`(`-d auto_prepend_file=...`)、ワーカーより後に読み込むファイル(準備ファイルに当たる)、子の中で実行するテスト
   - 子の終わり方:捕まえない例外、メモリ不足、未定義の関数の呼び出し、`exit()`
3. fork が失敗したときの戻り値と errno。
   - 例えば `sh -c 'ulimit -u 1; exec php ...'` のように、プロセスの数の上限で fork を失敗させる。
   - 失敗させられなかった場合は、その方法と結果を書き、「確かめていない」と記録する。

示し方:確認。作業用のディレクトリで拡張をビルドし(手順 1 と同じコマンド)、確かめる php のスクリプトを実行し、結果を記録する。

実装者に任せること:確かめるスクリプトの作り方。2 の方法(拡張が登録済みの shutdown 関数を外す、など)の選び方。

止めて戻す条件:

- 1 で、子の中で計装済みコードを実行できない場合。
- 2 で、`auto_prepend_file` の場合を含めて、shutdown 関数を実行させずに終わる方法が無い場合。

どちらも、[fork](../spec/mutation.md#fork) の作りが成り立たないので、結果を書いて戻す。3 が確かめられないことは、止める理由にならない。

### 手順 3 — テスト1件ごとの fork での判定を、新しいプロセスでの判定と比べる

目的:テストを1件も実行していない親から、テスト1件ごとに fork する形で、mutant の判定が新しいプロセスでの判定と合うことを確かめる。仕様:[fork](../spec/mutation.md#fork)、[mutant の実行](../spec/mutation.md#mutant-の実行)、[単独での実行](../spec/mutation.md#単独での実行)。

前提:なし。ブランチ `poc/fork-followup` の worktree(この worktree から見て `../poc-fork-followup/`)の `poc/` に、PoC の道具が揃っている。

- `vendor/`(brick/math)
- `build/brick-both/`(計装済みコード)
- 計測の道具 `rust/src/bin/h2_followup.rs` と `php/` の下のスクリプト

比べる相手の判定は、ブランチ `poc/fork-followup` の `docs/notes/poc/fork-followup.json` の `results["long/new_process"]` にある(`git show poc/fork-followup:docs/notes/poc/fork-followup.json`)。

変えてよいもの:`docs/notes/mutation-measurements.md` だけ。PoC の道具は、作業用のディレクトリに写して手を入れる。`poc-fork-followup` の worktree の中は書き換えない。

満たす条件:brick/math の 394件について、mutant ごとに、通るテストを1件ずつ、読み込みだけの親から fork した子で実行した判定(killed か survived か)と、新しいプロセスの判定を比べた結果が、`docs/notes/mutation-measurements.md` に書かれている。合わなかった mutant には、その原因を書く。前のテストに頼るテストがあれば、そのテストが、読み込みだけの状態から1件だけ実行して失敗する(仕様では単独で失敗するテストとして除かれる)ことを示す。

示し方:確認。

1. 写した道具に、テスト1件ごとに fork する方式を足す。
2. 1 回実行して、判定の一覧を `fork-followup.json` の判定と突き合わせる。
3. 結果と条件(php のコマンドライン、OPcache、`pcov.enabled`、上限)を記録する。

実装者に任せること:道具の直し方。

止めて戻す条件:合わない mutant があり、その原因が「単独で失敗するテスト」で説明できない場合は、作業を止める。その mutant と観察を書いて戻す。仕様の[fork](../spec/mutation.md#fork)の前提が崩れるので、仕様に戻す判断になる。PoC の道具が上の場所に無い場合も戻す。

### 手順 4 — mutant、関数、ID、関数の中身のハッシュを作る

目的:ソースから、mutant の一覧(種類、元と置き換え後の演算子、行、関数、ID、出力のための `original` と `replacement`)と、関数の一覧(名前、範囲、中身のハッシュ)を作る。PHP は実行しない。仕様:[対象と mutant の種類](../spec/mutation.md#対象と-mutant-の種類)、[mutant の ID](../spec/mutation.md#mutant-の-id)、[確認済みの記録](../spec/mutation.md#確認済みの記録)(ハッシュ)、[差分の実行](../spec/mutation.md#差分の実行)(関数の範囲)、[計装の対象](../spec/coverage.md#計装の対象)、[通過記録](../spec/coverage.md#通過記録)。

前提:手順 1(切り替えの形によって、1つの演算子に付ける番号の持ち方が決まる)。

変えてよいもの:`crates/ptest-core/src/`(新しいモジュールと `instrument.rs`、`lib.rs`)、`crates/ptest-core/tests/`。

満たす条件:`crates/ptest-core` の公開の関数で、ソース1つから mutant と関数の一覧が得られる。次が検査で示されている。

- `return $a + $b;` だけを本体に持つ関数から、`-` への置き換えの mutant が1件だけできる。
- 置き換えの表の全ての演算子で、表のとおりの置き換えの mutant が、表のとおりの数だけできる(`<` からは `<=` と `>=` の2件、など)。表に無い二項演算子(`.`、`??`、`<=>`、ビット演算、`xor` など)からは、mutant ができない。
- クラス定数の式、ファイルの最上位の文、引数とプロパティの既定値、属性の引数、`assert()` の引数の中には、mutant ができない。
- mutant の行は、その演算子を含む、通過記録のある一番内側の文の開始行で、通過記録の行(`instrument` の `lines`)のどれかに等しい。
- 関数の名前の決まりは、[mutant の ID](../spec/mutation.md#mutant-の-id) のとおり。対象はクロージャ、アロー関数、無名クラスのメソッド、プロパティフック、名前のある関数の外のものである。
- 関数の上に別の関数を足しても、ID は変わらない。ファイルの名前、関数の名前、式のコードのどれかを変えると、別の ID になる。同じ関数の中の同じ式の2つめは、別の ID になる。名前のある関数の外にあるものだけは、前に同じ種類のものを足すと ID が変わる。
- 関数の中身のハッシュは、空白とコメントの違いでは変わらず、文を書き換えると変わる(仮の答え 9)。
- 関数の範囲は、属性の行から本体の終わりまでである。
- `declare(ticks=...)` と `__halt_compiler()` のあるファイルには、mutant ができない(通過記録だけの計装と同じく、計装しないため)。

示し方:検査。RED → GREEN → REFACTOR で書く。`crates/ptest-core/tests/` に、上の項目ごとの検査を書く(名前は、検査する決まりを表すものにする)。ID の文字列の形は検査で固定しない(仕様は形を定めていない)。同じかどうか、違うかどうか、長さの上限だけを比べる。

実装者に任せること:

- モジュールの分け方。
- ID の文字列の形。[mutant の ID](../spec/mutation.md#mutant-の-id) の決まりと仮の答え 8 を守り、`--id` と `ptest accept` にそのまま渡せて、TOML の文字列に書けること。プロジェクトのルートからの相対パスを、復元できる形で含むこと(手順 11 の「該当する mutant が無い」で、記録が指すファイルを知るため)。
- ハッシュの関数(リポジトリには `xxh64` がある)。
- トークンを得る方法(依存に `php-lexer` がある)。

止めて戻す条件:`php-ast` の範囲(span)に属性が入らず、他の方法でも属性の行を得られない場合。

### 手順 5 — 切り替えを埋め込む計装

目的:`ptest mutate` のための計装済みコード(通過記録と mutant の切り替えの両方)を作る。仕様:[計装](../spec/mutation.md#計装)、[パスと行](../spec/coverage.md#パスと行)、[読み込み](../spec/coverage.md#読み込み)。

前提:手順 1 で決めた形。手順 4 の mutant の一覧。

変えてよいもの:`crates/ptest-core/src/instrument.rs`、`crates/ptest-core/src/coverage.rs`、手順 4 で作ったモジュール、`crates/ptest-core/tests/`。拡張は変えない(有効な mutant の置き場は手順 7 で足す)。

満たす条件:

- 切り替えを含む計装済みコードの行数と、各文の開始行が、元と同じである。複数行の式と、入れ子の演算子(被演算子の中に別の mutant がある)を含む。
- 計装済みコードを、php がコンパイルできる。
- `--coverage` の計装済みコードは変わらない。今の `crates/ptest-core/tests/instrument.rs` と `crates/ptest/tests/coverage.rs` が通る。
- 計装済みコードの中の mutant の番号と、手順 4 の mutant が、1対1に対応している。

示し方:検査。RED → GREEN → REFACTOR。

- `crates/ptest-core/tests/` に、行の保存(行数、文の開始行、複数行の式、入れ子)の検査を書く。
- php のコンパイルは、今の `crates/ptest-core/tests/php_lint_agreement.rs` と同じ方法で検査する。
- mutant を有効にしたときと無効のときの動き(仕様の[計装](../spec/mutation.md#計装)の確認と反例)は、`ptest mutate` を通して手順 7 と 9 で確かめる。この手順では、拡張の内部の名前を固定する検査を書かない。

実装者に任せること:`Walker` に足すか、別の歩き方を作るかの選び方(ただし、mutant の行と通過記録の行の決め方は1か所にする)。番号の振り方(実行ごとに決まった順で振ること)。

止めて戻す条件:手順 1 で決めた形が、計装の中で他の埋め込み(波括弧の無い本体を囲む `{`、通過記録の文)と重なって、行を保てない場合。

### 手順 6 — `ptest mutate` のコマンド、計画、実行前のエラー

目的:`ptest mutate` が、引数と設定を読み、実行前のエラーを確かめ、計装済みコードを書き、対象の mutant を決める。対象が0件なら、集計を出して終わる。テストはまだ実行しない。仕様:[コマンド](../spec/mutation.md#コマンド)、[終了コード](../spec/mutation.md#終了コード)、[実行前のエラー](../spec/mutation.md#実行前のエラー)、[実行の流れ](../spec/mutation.md#実行の流れ)、[出力](../spec/mutation.md#出力)(`summary` の行)、[設定の項目](../spec/config.md#設定の項目)(`sources` が無いときのエラー)、[動かせる範囲](../spec/config.md#動かせる範囲)、[取る条件](../spec/coverage.md#取る条件)、[使えないとき](../spec/extension.md#使えないとき)、[実行前のエラー](../spec/test-run.md#実行前のエラー)、[error の行](../spec/output.md#error-の行)。

前提:手順 4、5。

変えてよいもの:

- `crates/ptest/src/args.rs`、`main.rs`、`output.rs`
- `crates/ptest-core/src/lib.rs`、`config.rs`、`problem.rs`、`coverage.rs`
- `crates/ptest-runner/src/coverage.rs`(計装済みコードの書き出しを mutate でも使う。仮の答え 20)
- `crates/ptest/tests/` に新しい `mutate.rs`

満たす条件:

- `ptest mutate [パス...] [--id ...]... [--workers] [--format] [--verbose]` を読む。`--since` は手順 12 で足す。
- `ptest run` と同じ実行前のエラーになる。「絞り込みの誤り」を除き、`sources` のディレクトリが無いこと、拡張が使えないこと、`sources` の構文エラーを含む。
- パスが存在しないか `sources` の外にあるとき、`--id` の mutant が無いときは、`filter` で終了コード 2 になる。`--id` は、php での構文の確認で外れたファイルの mutant を含めない(仮の答え 11)。
- パスと `--id` を組み合わせると、全てを満たす mutant だけが対象になる。
- 対象が0件なら、テストを1件も実行せずに、`mutants` が 0 の集計を出して、終了コード 0 で終わる。
- fork ができない OS(仮の答え 21)では、`usage` のエラーになる。
- `ptest mutate` は、`ptest run --coverage` が保存したカバレッジを読まず、書き換えない。

示し方:検査。RED → GREEN → REFACTOR。`crates/ptest/tests/mutate.rs` に次の検査を書く。プロジェクトは一時ディレクトリに作り、php は拡張を読み込ませるスクリプトにする(`crates/ptest/tests/coverage.rs` と同じ作り)。

- 存在しないパス、`sources` の外のパス、無い `--id` が、それぞれ終了コード 2 と `filter` になる。
- `sources` のディレクトリが無いと、終了コード 2 と `config` になる。`sources` に解析できないファイルがあると、終了コード 2 と `syntax` になる。
- 拡張が入っていない php で、終了コード 2 と `extension` になる。
- 対象が0件の実行が、テストを実行せずに(準備ファイルが目印のファイルを作らない)、終了コード 0 で終わる。
- `ptest run --coverage` の後に `ptest mutate` を実行しても、保存したカバレッジのファイル(`.ptest/` の下)のバイトが変わらない。保存の場所は、`crates/ptest-runner/src/store.rs` の `dir` が返すディレクトリである。

unix 以外の OS のエラーは、ここでは検査できない([返す未確認の要件](#返す未確認の要件)の 1)。

実装者に任せること:

- 計画の関数の形(`plan_run` に倣う)。
- `ProblemKind` に足す種類の名前。JSONL の値は仕様のとおり `git`、`accepted`、`connection`。

止めて戻す条件:なし。

### 手順 7 — fork での実行と単独での実行

目的:親と子の仕組みを作り、全てのテストを1件ずつ fork した子で実行する(単独での実行)。単独で失敗するテストと、テストで判定しない mutant の状態(`excluded_tests`、`load_only`、`no_tests`)を出力する。仕様:[fork](../spec/mutation.md#fork)、[単独での実行](../spec/mutation.md#単独での実行)、[mutant の状態](../spec/mutation.md#mutant-の状態)、[実行の流れ](../spec/mutation.md#実行の流れ)、[実行の中止](../spec/mutation.md#実行の中止)、[計装](../spec/mutation.md#計装)、[コマンド](../spec/mutation.md#コマンド)、[出力](../spec/mutation.md#出力)、[役割](../spec/extension.md#役割)、[読み込ませる条件](../spec/extension.md#読み込ませる条件)、[テストから見える違い](../spec/extension.md#テストから見える違い)、[ワーカーの起動](../spec/test-run.md#ワーカーの起動)、[テスト1件の実行順](../spec/test-run.md#テスト1件の実行順)、[テストの境界](../spec/test-run.md#テストの境界)、[テスト間の状態](../spec/test-run.md#テスト間の状態)、[異常時の動き](../spec/test-run.md#異常時の動き)、[実行の中止](../spec/test-run.md#実行の中止)、[test の行](../spec/output.md#test-の行)、[失敗の種別](../spec/output.md#失敗の種別)。

前提:

- 手順 2 と 3 の確認が済み、止めて戻す条件に当たっていない。
- 手順 6。

変えてよいもの:

- `ext/ptest.c`、`ext/php_ptest.h`(仮の答え 19 のバージョンもここで上げる)
- `php/src/worker.php`、`php/worker.php`
- `crates/ptest-runner/src/` の全体
- `crates/*/Cargo.toml`(仮の答え 4)
- `crates/ptest/src/`
- `crates/ptest/tests/mutate.rs`

満たす条件:

- 親は、準備ファイルとテストファイル1つを読み込み、テストを実行しない。本体の指示ごとに fork する。
  - 子は、テスト1件を実行し、結果と通過記録を、自分の接続で本体に返して終わる(仮の答え 5)。
  - 親は子を回収し、子の終わり方を本体に知らせる。
- この手順で、拡張に次を足す。
  - fork、回収、子の終了の関数(仮の答え 3)
  - 手順 2 で決めた、子で shutdown 関数を実行させない方法
  - 有効な mutant の置き場(仮の答え 2。手順 1 で決めた形に合わせる。使うのは手順 9)
- 親1つが同時に持つ子は1つである。親の数は `--workers` と設定の `workers` で決まる。
- `#[Skip]` のテストは、子で実行せず、単独で失敗するテストにも数えず、通過記録も持たない。
- `#[Isolated]` のテストも fork した子で実行する。
- `#[CasesFrom]` の関数は、親では呼ばない。組の一覧を得る子と、組ごとの子が呼ぶ。
- パスと `--id` で mutant を絞り込んでも、テストは絞り込まない。全てのテストを単独で実行する。
- テスト1件の上限は、設定の `timeout` である。超えたら本体が子を止め(仮の答え 4)、そのテストはタイムアウトの失敗になる。
- 子がタイムアウトか異常終了で止まっても、親は起動し直さない。親そのものが止まったときは、仮の答え 7 のとおりにする。
- fork か回収が失敗したら、実行を中止する(仮の答え 6)。
- 準備ファイルの読み込みが失敗したら、`ptest run` と同じく `bootstrap` で実行を中止する。
- 子が計装済みコードを読めなかったら、`ptest run --coverage` と同じく実行を中止する。
- 単独で失敗するテストは、`ptest run` の `test` の行と同じ内容で、分かり次第出力し、終了コードを 1 にする。読み込みに失敗したテストファイルのテストと、データの準備に失敗したテストを含む。
- 親が読み込みの間に通った行を記録する。それを使って、`excluded_tests`、`load_only`、`no_tests` の mutant を、[mutant の状態](../spec/mutation.md#mutant-の状態)の表の順で決めて出力する。どれも終了コードを変えない。
- 判定が要る mutant(手順 9 で実行するもの)は、この手順ではまだ出力しなくてよい。その間、集計の状態ごとの件数の合計が `mutants` に一致しなくてよい。手順 9 で一致させる。

示し方:検査。RED → GREEN → REFACTOR。`crates/ptest/tests/mutate.rs` に次の検査を書く。目印のファイルは、実行したプロセスの pid を名前か中身に持たせ、親と子を見分ける。

- [fork](../spec/mutation.md#fork) の確認:準備ファイルが `register_shutdown_function()` で登録した関数が、子の中で1回も実行されない。
  - テストが成功する子、fatal error で止まる子、`exit()` を呼ぶ子の3つで確かめる。
  - 同じ検査に、終了時まで残るオブジェクト(準備ファイルとテストで作る)のデストラクタが子で動かないことも入れる。
  - 利用者の `auto_prepend_file` で登録した shutdown 関数でも、同じく子で実行されない。
- [fork](../spec/mutation.md#fork) の確認:静的プロパティに値を入れるテストと、それが初期値であることを検証するテストが同じファイルにあるとき、どちらも単独で成功する。
- [fork](../spec/mutation.md#fork):親が読み込みの間に使わなかったクラスは、テストの始めに `class_exists(<名前>, false)` が false で、使うと読み込まれる。
- [fork](../spec/mutation.md#fork):テストの片付けが、子の中で、結果より前に実行される。片付けが失敗するテストが、片付けの失敗として出る。
- [fork](../spec/mutation.md#fork):`#[Isolated]` のテストが、新しいプロセスを起動せずに実行される。準備ファイルが読み込まれた回数を目印のファイルで数え、`#[Isolated]` の無い場合と同じであることで確かめる。
- [fork](../spec/mutation.md#fork):`#[CasesFrom]` の関数が親で呼ばれない。組の数が n なら、子で n + 1 回呼ばれる。関数が pid と回数を目印に書く。
- [fork](../spec/mutation.md#fork):子の `PTEST_WORKER` が親と同じで、同時に実行中のテストどうしで重ならない。
- [fork](../spec/mutation.md#fork):設定の `php` を、`-n` で pcntl と posix を読み込まず、拡張だけを読み込む php にしても、実行できる。
- [単独での実行](../spec/mutation.md#単独での実行)の確認の前半:前のテストが静的プロパティに入れた値を読むテストは、`ptest run` では成功する。`ptest mutate` では単独で失敗するテストとして出て、終了コードは 1 になる。後半(survived も同じ実行で出る)は手順 9 で確かめる。
- [単独での実行](../spec/mutation.md#単独での実行):読み込みに失敗するテストファイルのテストと、`#[CasesFrom]` の関数が例外を投げるテストが、単独で失敗するテストとして出て、終了コードは 1 になる。
- [単独での実行](../spec/mutation.md#単独での実行):`#[Skip]` のテストは実行されず(目印を作らない)、単独で失敗するテストにも出ない。
- [コマンド](../spec/mutation.md#コマンド)の「テストは絞り込まない」:パスか `--id` で絞り込んだ実行でも、絞り込んだ外のファイルのテストが単独で実行される(目印で確かめる)。
- [計装](../spec/mutation.md#計装)の確認:前のテストに頼るテストが無いプロジェクトで、単独で失敗するテストの ID が、`ptest run` で失敗するテストの ID と一致する。失敗の種別が異なる複数のテストを含める。
- [計装](../spec/mutation.md#計装)の反例:複数行の式の後ろの文で失敗するテストの、失敗の行が `ptest run` と同じである。
- [計装](../spec/mutation.md#計装):被演算子に副作用のある関数を持つ `&&` と `||` を通るテスト(呼び出しの順と回数を検証する)が、`ptest run` と同じく単独で成功する。
- [mutant の状態](../spec/mutation.md#mutant-の状態)の確認と反例:準備ファイルからだけ呼ばれる関数の mutant は `load_only` で出て(`no_tests` ではない)、終了コードを変えない。
- [mutant の状態](../spec/mutation.md#mutant-の状態):単独で失敗するテストだけが通る行の mutant は `excluded_tests` で出る。その行が読み込みの間にも通る場合も `excluded_tests` である(表の順)。
- [終了コード](../spec/mutation.md#終了コード)の反例:テストが1件も通らない行の mutant だけがあるプロジェクトで、`no_tests` が出て、終了コードは 0 である。
- [異常時の動き](../spec/test-run.md#異常時の動き)と同じ扱い:`timeout` を 1 秒にして、終わらないテストがタイムアウトの失敗として単独で失敗するテストに出て、同じファイルの次のテストが実行される。準備ファイルが読み込まれた回数は増えない(親を起動し直さない)。
- [実行の中止](../spec/mutation.md#実行の中止):例外を投げる準備ファイルで、テストは1件も実行されず、`bootstrap` で終了コード 2 になる。
- [実行の中止](../spec/mutation.md#実行の中止):実行の途中で計装済みコードが読めなくなる(`PTEST_BREAK_INSTRUMENTED` のような、今ある検査の仕組みに倣う)と、終了コード 2 になる。
- [テストから見える違い](../spec/extension.md#テストから見える違い):利用者の設定で拡張を読み込んでいる場合の今の検査(`crates/ptest/tests/extension.rs`、`crates/ptest/tests/coverage.rs`)が通る。fork の関数が宣言されても、`ptest run` の動きは変わらない。

実装者に任せること:

- 親をいつ起動して、いつまで使うか。ワーカーへの配り方(仕様の[任せたこと](../spec/mutation.md#任せたこと))。
- 本体とワーカーの間、本体と子の間の指示と返事の形。子の接続の受け付け方(今の `Listener` と合言葉の仕組みを使う)。
- 拡張の関数の引数と戻り値の形。手順 2 の記録に合わせる。

止めて戻す条件:

- 手順 2 の記録と違う動きが、拡張の関数に見つかった場合。
- 今の `ptest run` の検査(`crates/ptest/tests/run.rs` など)が、ワーカーの変更で通らなくなり、`ptest run` の動きを変えずには直せない場合。

### 手順 8 — fork の前に開いた接続

目的:親が fork の前に開いたままにしているソケットを見つけ、仕様のとおりに中止するか、許可されていれば続けて通知する。仕様:[fork の前に開いた接続](../spec/mutation.md#fork-の前に開いた接続)、[実行の中止](../spec/mutation.md#実行の中止)、[出力](../spec/mutation.md#出力)(`notice` の行)、[設定の項目](../spec/config.md#設定の項目)(`allow_inherited_connections`)。

前提:手順 9(確認 1 の「mutant は1件も実行されない」は、mutant を実行する仕組みがあって初めて意味を持つ)。

変えてよいもの:`php/src/worker.php`、`crates/ptest-core/src/config.rs`、`crates/ptest-runner/src/`、`crates/ptest/src/`、`crates/ptest/tests/mutate.rs`。

満たす条件:

- 親が `/proc/self/fd` で、次の3つの時点のソケットの数を比べる。どのファイルの読み込みで増えたかと、その数が分かる。
  - 準備ファイルの読み込みの前
  - 読み込みの後
  - テストファイルの読み込みの後(最初の fork の前)
- 増えていて設定が `false`(既定)なら、`connection` で実行を中止する。この確認は単独での実行の中で行い、mutant を1件も実行しない。
- 設定が `true` なら、`inherited_connections` の通知を出して最後まで実行し、終了コードは変えない。開いた接続のある親は、子がタイムアウトか異常終了で止まるたびに、起動し直す。
- ソケット以外のもの(SQLite のファイルなど)は、数えない。
- `/proc/self/fd` を読めない環境(仮の答え 22)では、`connection_check_unavailable` の通知を出して実行する。

示し方:検査。RED → GREEN → REFACTOR。`crates/ptest/tests/mutate.rs` に次の検査を書く。

- 確認 1:準備ファイルが TCP の接続を開いて変数に残すと、準備ファイルの名前と接続の数を示して終了コード 2 で終わり、mutant は実行されない。
  - 接続先は、検査の中で `stream_socket_server()` で開く。
  - mutant が実行されないことは、`--verbose` でも `killed` と `survived` の `mutant` の行が無いことで確かめる。
- 確認 2:同じプロジェクトで `allow_inherited_connections = true` にすると、最後まで実行され、通知が出る。
- 確認 3:前準備の中で接続を開いて、片付けで閉じるプロジェクトでは、中止にならない。
- テストファイルの読み込みで接続を開いた場合も、全体が中止になり、そのテストファイルの名前が出る。
- 準備ファイルが SQLite のファイルを開いたままにしても、中止にならない。
- `allow_inherited_connections = true` で接続を開いたままのプロジェクトで、終わらないテスト(`timeout` 1 秒)の後に、準備ファイルが読み込まれた回数が増える(親を起動し直した)。
- `allow_inherited_connections` に真偽値以外を書くと、設定の誤りになる。

`/proc/self/fd` を読めない環境の動きは、ここでは検査できない([返す未確認の要件](#返す未確認の要件)の 2)。

実装者に任せること:ソケットの見分け方(`readlink` の結果が `socket:` で始まるもの)。エラーと通知の文言。

止めて戻す条件:本体との通信用のソケット以外に、ワーカー自身が開くソケットがあり、利用者のものと区別できない場合。

### 手順 9 — mutant の実行、状態、タイムアウト

目的:判定が要る mutant を、その行を通るテストで1件ずつ fork して実行し、killed、survived を決める。タイムアウトした mutant を、最後に1件ずつ実行し直す。仕様:[mutant の実行](../spec/mutation.md#mutant-の実行)、[mutant の状態](../spec/mutation.md#mutant-の状態)、[タイムアウト](../spec/mutation.md#タイムアウト)、[実行の流れ](../spec/mutation.md#実行の流れ)、[終了コード](../spec/mutation.md#終了コード)、[出力](../spec/mutation.md#出力)、[計装](../spec/mutation.md#計装)、[mutant の ID](../spec/mutation.md#mutant-の-id)、[読み込ませる条件](../spec/extension.md#読み込ませる条件)。

前提:手順 7。

変えてよいもの:`crates/ptest-runner/src/`、`crates/ptest/src/`、`php/src/worker.php`、`ext/ptest.c`(有効な mutant の置き場の直しが要るときだけ)、`crates/ptest/tests/mutate.rs`。

満たす条件:

- 単独での実行が全て終わってから、mutant の実行を始める。
- 子は、指示された mutant を有効にしてテストを実行する。
- 通るテストのどれかが失敗したら killed になり、そのテストの ID と失敗の種別を `killed_by` と `killed_kind` に出す。残りのテストは実行しない。全て成功したら survived になる。
- mutant を有効にしたテスト1件の上限は、単独での実行の時間 × 倍率 + 定数で、設定の `timeout` を超えない(仮の答え 18)。
  - タイムアウトした mutant は、他の全てが終わった後に、1件ずつ順に、最初から実行し直す。
  - もう一度タイムアウトしたら killed(`timeout`)、しなければ実行し直した結果で決める。
- 読み込みの間にも通る行の mutant は、`also_in_load` を `true` にする。
- `mutant` の行は、[出力](../spec/mutation.md#出力)の表の全ての項目を持つ(仮の答え 10、16、17)。`summary` の行は、`tests_failed_alone`、`duration_ms`、`workers` を含む全ての項目を持ち、状態ごとの件数の合計が `mutants` に等しい。
- `survived` が1件でもあれば、終了コード 1 になる。
- 既定では `killed` の行を出さず、`--verbose` で出す。単独での実行で成功したテストの行と deprecation の行は、`--verbose` でも出さない。
- text 形式にも、jsonl と同じ内容(mutant、単独で失敗するテスト、通知、集計)が出る。
- mutant の状態は、`--workers` の数で変わらない。
- テストが別のプロセスとして起動した php では、mutant は有効にならない。

示し方:検査。RED → GREEN → REFACTOR。`crates/ptest/tests/mutate.rs` に次の検査を書く。

- [終了コード](../spec/mutation.md#終了コード)の確認 1:全ての mutant が killed で、どのテストも単独で成功するプロジェクトで、終了コード 0。
- [終了コード](../spec/mutation.md#終了コード)の確認 2:survived が1件あり、記録が無いと、終了コード 1。
- [出力](../spec/mutation.md#出力)の確認:survived 1件と killed 2件の実行を `--format jsonl` で行うと、`mutant` の行は1つで、集計は `mutants` 3、`killed` 2、`survived` 1。
- [出力](../spec/mutation.md#出力)の反例:`--verbose` なしでは killed の行が出ない。`--verbose` では出て、`killed_by` と `killed_kind` を持つ。どちらでも、単独で成功したテストの `test` の行と deprecation の行は出ない(deprecation を出すテストを含める)。
- [出力](../spec/mutation.md#出力):11件のテストが通る行の mutant で、`tests` が10件で、`tests_total` が 11 である。テストの名前は英小文字と数字だけにし、どの並べ方でも同じ順になるもの(`t01`〜`t11`)にして、`tests` が `t01`〜`t10` であることを確かめる。`function`、`file`、`line` がソースのとおりで、`original` と `replacement` が文字列として出る(中身は仮の答え 10 なので検査で固定しない)。
- [出力](../spec/mutation.md#出力):集計の `tests_failed_alone` が単独で失敗するテストの数に等しく、`workers` が `--workers` 以下である。
- [出力](../spec/mutation.md#出力):text 形式の出力に、survived の mutant の ID、単独で失敗するテストの ID、集計の件数が出る(見た目は固定しない。ID と数が含まれることだけを確かめる)。
- [実行の流れ](../spec/mutation.md#実行の流れ)の 2:`--workers 4` で、最後に読み込まれるテストファイルにある単独で失敗するテストだけが通る行の mutant が、`excluded_tests` になる(実行されない)。
- [単独での実行](../spec/mutation.md#単独での実行)の確認の後半と反例:単独で失敗するテストが1件あっても、残りのテストで mutant が実行され、survived の一覧も同じ実行で出る。
- [コマンド](../spec/mutation.md#コマンド)の「テストは絞り込まない」:パスで絞り込んだ実行で、絞り込んだ外のテストファイルのテストが、その mutant を killed にする。
- [計装](../spec/mutation.md#計装):有効にした `&&` → `||` の mutant で、被演算子が `||` と同じ順と回数で評価される(副作用のある関数で検証するテストが、それを示す)。`<` → `<=` と `<` → `>=` の2件が、別々の結果になる(境界の値で検証するテストと、大小を逆にしたテストで、片方だけが killed になる)。
- [fork](../spec/mutation.md#fork)の確認(mutant が fatal error を起こした子):mutant を有効にすると fatal error になる子でも、準備ファイルの shutdown 関数が子で実行されない。その mutant は killed(`crash`)になる。
- [fork](../spec/mutation.md#fork)の反例:準備ファイルが読み込まれた回数が、mutant を有効にしてテストを実行した回数より少ない。目印のファイルで数える(親の使い方は実装者に任せているので、数そのものは固定しない)。
- [タイムアウト](../spec/mutation.md#タイムアウト)の確認:mutant を有効にするとループの条件で止まらなくなるテスト(無効なら速く終わる)を、`timeout` 60 秒のプロジェクトで実行すると、その mutant は killed(`timeout`)になり、実行全体は 60 秒より前に終わる。倍率と定数の値に頼らないよう、無効のときの時間と 60 秒の間に十分な開きを持たせる。
- [タイムアウト](../spec/mutation.md#タイムアウト)の反例:実行し直した結果で決まる場合。
  - テストは、プロジェクトの外の目印のファイルで、自分が何回目に実行されたかを知る。単独での実行も1回に数える。
  - 単独での実行(1回目)では速く終わる。mutant を有効にした最初の実行(2回目)では、設定の `timeout`(例:2 秒)より長く眠る。倍率によらず、必ず上限を超える。実行し直し(3回目)では速く成功する。
  - そのテストだけが通る行の mutant は、survived になる。
- [mutant の状態](../spec/mutation.md#mutant-の状態):読み込みの間にもテストの中でも通る行の mutant が、実行されて、`also_in_load` が `true` で出る。
- [実行の流れ](../spec/mutation.md#実行の流れ):`--workers 1` と `--workers 4` で、全ての mutant の `id` と `status` が一致する。
- [mutant の ID](../spec/mutation.md#mutant-の-id):同じプロジェクトを2つの異なるディレクトリに写して実行すると、全ての mutant の `id` が一致する。関数の上に別の関数を足す前と後で、同じ mutant の `id` が一致する。
- [計装](../spec/mutation.md#計装)と[読み込ませる条件](../spec/extension.md#読み込ませる条件):テストが `php` を別のプロセスとして起動して、計装の対象のファイルの関数を呼ぶ。そのテストだけが通る行の mutant を有効にしても、別のプロセスの結果は変わらない(その mutant は survived)。

実装者に任せること:mutant とテストの組の配り方。親をまたいだ「killed になったら残りを実行しない」の伝え方。ただし、状態が並列の数と順番で変わらないこと。

止めて戻す条件:並列の負荷で、無効のときの時間 × 10 + 0.1 秒を超えるテストが多く、実行し直しが全体の時間の大半を占める場合。仮の答え 18 の値のままでは使えないので、手順 10 の計測の結果を待たずに戻す。

### 手順 10 — 並列の負荷の下でのタイムアウトの倍率と定数を決める

目的:タイムアウトの上限の倍率と定数を、並列の実行で測って決め、コードの値をそれに合わせる([任せたこと](../spec/mutation.md#任せたこと)の2行目)。仕様:[タイムアウト](../spec/mutation.md#タイムアウト)、[任せたこと](../spec/mutation.md#任せたこと)。

前提:手順 9。

変えてよいもの:

- `docs/notes/mutation-measurements.md`
- 倍率と定数を持つ定数の値(`crates/ptest-runner/src/` の中)

計測に使うプロジェクトは、リポジトリの外に作る。

満たす条件:決めた倍率と定数、その根拠になる計測、計測の条件が `docs/notes/mutation-measurements.md` に書かれ、コードの値がそれと同じで、検査が全て通る。計測の条件は、CPU の数、`--workers`、php のコマンドライン、`pcov.enabled`、負荷(`/proc/loadavg`)である。

決め方:

- 計測するプロジェクトは、次のどちらかにする。作り方を記録に書く。
  - 生成したもの:数百件以上の mutant と、実行時間が数ミリ秒から数十ミリ秒に散らばるテストを持ち、止まらなくなる mutant を数件含む。
  - 手元の実在するプロジェクト。
- 基準の判定は、`--workers 1` で、候補の中で一番大きい値(20倍 + 0.5 秒)を使った実行の、mutant の状態とする。
- 次の組み合わせを、それぞれ 3 回以上実行する。
  - 候補の値:10倍 + 0.1 秒、10倍 + 0.5 秒、20倍 + 0.5 秒。必要なら、これ以外も足す。
  - `--workers`:CPU の数と、CPU の数の 2 倍。
- 選ぶ値は、全ての回と全ての `--workers` で mutant の状態が基準と一致するもののうち、全体の時間が最も短いもの。
- 1回目の実行でタイムアウトし、実行し直しで killed にならなかった mutant の数も記録する。

示し方:確認。

1. 計測用のプロジェクトで `ptest mutate --format jsonl` を、上の組み合わせで実行する。値を変えるには、実装者が一時的にコードの値を変えてビルドする。
2. 状態の一致と時間を集計する。
3. 記録を書き、コードの値を決めたものにする。
4. 下の[検査のコマンド](#検査のコマンド)が通ることを確かめる。

実装者に任せること:計測するプロジェクトの作り方、集計の仕方。

止めて戻す条件:どの候補の値でも、基準と状態が一致しない回がある場合。実行し直しで正せない判定の揺れになるので、結果を書いて戻す。

### 手順 11 — 確認済みの記録と `ptest accept`

目的:survived の mutant を理由付きで記録し、`ptest mutate` が記録を数え、記録の古さを知らせる。仕様:[確認済みの記録](../spec/mutation.md#確認済みの記録)、[コマンド](../spec/mutation.md#コマンド)、[実行前のエラー](../spec/mutation.md#実行前のエラー)、[終了コード](../spec/mutation.md#終了コード)、[出力](../spec/mutation.md#出力)(`record` の行、`accepted` の状態)、[ptest が作るファイル](../spec/config.md#ptest-が作るファイル)。

前提:手順 9。

変えてよいもの:

- `crates/ptest-core/src/`(記録のファイルの読み書き、`lib.rs`)
- `crates/ptest-runner/src/coverage.rs`(`ptest accept` の構文の確認。仮の答え 11)
- `crates/ptest/src/`
- `crates/*/Cargo.toml`(`toml` の機能。要る場合だけ)
- `crates/ptest/tests/` に新しい `accept.rs`(または `mutate.rs` に足す)

満たす条件:

- `ptest accept <ID>... --reason <理由>` は、ID の mutant が今のソースにあることを確かめて、記録をプロジェクトのルートの `ptest-accepted.toml` に足すか、同じ ID の記録を置き換える(仮の答え 11、12、13)。記録した ID を1件1行で出し、終了コード 0 で終わる。`--format jsonl` では、`state` が `"recorded"` の `record` の行を出す。
- 次の場合、何も書かずに終了コード 2 で終わる。
  - `--reason` が無いか空(`usage`)
  - ID の mutant が1つでも無い(`filter`)
  - 記録のファイルを読めないか形が正しくない(`accepted`)
  - `sources` を解析できない(`syntax`)
- `ptest mutate` は、記録の状態の表のとおりに、確認済み、`stale`、`unneeded` を扱う。
  - 絞り込みが無い実行と、パスだけの実行では、`missing` を出す。記録が指すファイルが無くなった場合は、絞り込みの無い実行で出す。
  - `--id` か `--since` のある実行では、対象外の記録について何も出さない。
- `--verbose` では、`accepted` の mutant の行も出る。
- `ptest mutate` は、記録のファイルを書き換えない。記録のファイルが読めないか形が正しくなければ、`accepted` で終了コード 2 になる。
- 記録のファイルは、利用者が記録を1件ずつ消せる形である。

示し方:検査。RED → GREEN → REFACTOR。次の検査を書く。

- 確認 1:survived の mutant を `ptest accept` で記録した後の `ptest mutate` は、確認済みに数え、終了コード 0。`--verbose` では、その mutant の行が `accepted` で出る。
- 確認 2:その後、同じ関数の別の文を書き換えると、記録を「古い」と出して終了コード 1。コメントを足しただけなら、確認済みのまま。
- 反例 1:`--reason` の無い `ptest accept` と、`--reason ""` の `ptest accept` は、記録のファイルを作らない、または変えない(バイトで比べる)。
- 反例 2:`ptest mutate --id <ある ID>` が、他の mutant の記録を `missing` と出さない。
- 同じ ID を別の理由で2回 `ptest accept` すると、記録は1件で、理由は後のものになる。その mutant を killed にするテストを足した後の `ptest mutate --format jsonl` で、`unneeded` の `record` の行が1つだけ出て、その `reason` が後の理由であることで確かめる。
- killed の mutant の記録と、`no_tests` の mutant の記録は、どちらも `unneeded` と出て、終了コードを変えない。
- ID の mutant を消した後の、絞り込みの無い実行と、そのファイルのパスだけで絞り込んだ実行で、その記録が `missing` と出て、終了コードを変えない。ファイルごと消した場合は、絞り込みの無い実行で出る。
- 記録のファイルの形が正しくないと、`ptest mutate` と `ptest accept` が `accepted` で終了コード 2 になり、ファイルは変わらない。
- 記録のある通常の `ptest mutate` の前後で、記録のファイルのバイトが変わらない。
- `ptest accept` に、存在しない ID と存在する ID を一緒に渡すと、`filter` で終了コード 2 になり、ファイルは変わらない。

ファイルの中の形は、検査で固定しない(仕様は形を定めていない)。「利用者が記録を1件ずつ消せる形」は、検査で示せない([返す未確認の要件](#返す未確認の要件)の 5)。

実装者に任せること:`ptest-accepted.toml` の中の形(仕様の[任せたこと](../spec/mutation.md#任せたこと))。TOML を書く方法(`toml` の機能を足すか、手で書くか。仮の答え 13 を守る)。

止めて戻す条件:なし。

### 手順 12 — 差分の実行(`--since`)

目的:`--since <コミット>` で、変更に関係する関数の mutant だけを対象にする。仕様:[差分の実行](../spec/mutation.md#差分の実行)、[コマンド](../spec/mutation.md#コマンド)、[実行前のエラー](../spec/mutation.md#実行前のエラー)、[確認済みの記録](../spec/mutation.md#確認済みの記録)。

前提:手順 9。手順 11 が済んでいれば、記録の古さの反例もここで確かめる。済んでいなければ、手順 11 の後に足す。

変えてよいもの:`crates/ptest-core/src/`(git の差分を読む新しいモジュール、`lib.rs`)、`crates/ptest/src/args.rs`、`main.rs`、`crates/ptest/tests/mutate.rs`。

満たす条件:

- 仮の答え 14 と 15 の方法で、渡したコミットと作業ツリーの差分を取る。差分に入っている行を1行でも含む関数かメソッドの mutant を、全て対象にする。
- 追跡していないファイル(無視しているものを除く)は、全体を変更したものとして扱う。名前を変えたファイルは、git が差分として出した行で判断する。
- パスと `--id` と組み合わせると、全てを満たす mutant だけが対象になる。
- 次の場合は、`git` で終了コード 2 になる。
  - `git` を実行できない
  - プロジェクトのルートが git のリポジトリの中に無い
  - コミットが無い
- 単独での実行は、全てのテストについて行う。対象の mutant が0件なら行わない。

示し方:検査。RED → GREEN → REFACTOR。検査の中で `git init` したリポジトリを使う。次の検査を書く。

- [実行前のエラー](../spec/mutation.md#実行前のエラー)の確認:git のリポジトリの外で `ptest mutate --since HEAD` を実行すると、理由を示して終了コード 2 で終わる。同じ場所で `ptest mutate` は実行できる。
- 無いコミットを渡すと、終了コード 2 と `git` になる。
- `PATH` に `git` が無い環境変数で `ptest mutate --since HEAD` を実行すると(php は絶対パスで指定する)、終了コード 2 と `git` になる。
- [差分の実行](../spec/mutation.md#差分の実行)の確認:関数の中の1行を書き換えて `ptest mutate --since HEAD --verbose` を実行すると、その関数の全ての mutant が実行され(killed か survived の行が出る)、他の関数の mutant は出ない。
- [差分の実行](../spec/mutation.md#差分の実行)の反例:書き換えた行と同じ関数の、書き換えていない行にある mutant の記録が古くなったことを、`--since` の実行が `stale` と出す。
- 行を削除しただけの変更で、その位置を含む関数が対象になる(仮の答え 14)。
- 追跡していないファイルの全ての mutant が対象になる。
- 中身を変えずに名前だけを変えたファイル(`git mv` の後、コミットしない)の mutant は、対象にならない。
- `--since` とパスを組み合わせると、両方を満たす mutant だけが対象になる。
- 変更が無いときは、対象が0件で、テストが1件も実行されない(準備ファイルの目印で確かめる)。

実装者に任せること:git の出力の読み方。

止めて戻す条件:検査の環境の git(2.43)で、仮の答え 15 の引数が使えない場合。

### 手順 13 — 全体の確認

目的:全ての手順が揃った状態で、検査、lint、仕様の確認と反例の全てが満たされていることを確かめる。仕様:この計画の[仕様](#仕様)の全て。

前提:手順 1〜12。

変えてよいもの:直す必要が見つかったコードと検査だけ。

満たす条件:

- 下の[検査のコマンド](#検査のコマンド)が全て通る。
- `examples/basic` で `ptest mutate` と `ptest mutate --format jsonl` が終わり、出力の `summary` の件数の合計が `mutants` に等しい。
- 下の[確認の対応](#確認の対応)の全ての行に、通っている検査か、手順 1、2、3、10 の記録がある。

示し方:確認。

1. 検査のコマンドを順に実行する。
2. `examples/basic` で `ptest mutate` を実行する。設定の `php` は、拡張を読み込ませる形にする。
3. 確認の対応の表の行ごとに、検査の名前を `cargo test -- --list` の出力で突き合わせる。

実装者に任せること:なし。

止めて戻す条件:なし。

## 確認の対応

どの手順が、どの仕様の節を示すか。手順 1、2、3、10 は確認の手順で、示すものは `docs/notes/mutation-measurements.md` の記録である。

| 仕様の節 | 手順 |
|---|---|
| [mutation: コマンド](../spec/mutation.md#コマンド)、[終了コード](../spec/mutation.md#終了コード) | 6、7、9、11、12 |
| [mutation: 実行前のエラー](../spec/mutation.md#実行前のエラー) | 6、11、12 |
| [mutation: 実行の中止](../spec/mutation.md#実行の中止) | 7、8 |
| [mutation: 対象と mutant の種類](../spec/mutation.md#対象と-mutant-の種類) | 4 |
| [mutation: 計装](../spec/mutation.md#計装) | 1(記録)、5、7、9 |
| [mutation: 実行の流れ](../spec/mutation.md#実行の流れ) | 6、7、9 |
| [mutation: fork](../spec/mutation.md#fork) | 2、3(記録)、7、9 |
| [mutation: fork の前に開いた接続](../spec/mutation.md#fork-の前に開いた接続) | 8 |
| [mutation: 単独での実行](../spec/mutation.md#単独での実行) | 7、9 |
| [mutation: mutant の実行](../spec/mutation.md#mutant-の実行)、[mutant の状態](../spec/mutation.md#mutant-の状態) | 7、9 |
| [mutation: タイムアウト](../spec/mutation.md#タイムアウト) | 9、10(記録) |
| [mutation: mutant の ID](../spec/mutation.md#mutant-の-id) | 4、9 |
| [mutation: 確認済みの記録](../spec/mutation.md#確認済みの記録) | 4(ハッシュ)、11、12 |
| [mutation: 差分の実行](../spec/mutation.md#差分の実行) | 4、12 |
| [mutation: 出力](../spec/mutation.md#出力) | 6、7、8、9、11 |
| [設定: 設定の項目](../spec/config.md#設定の項目) | 6、8 |
| [設定: ptest が作るファイル](../spec/config.md#ptest-が作るファイル) | 11 |
| [設定: 動かせる範囲](../spec/config.md#動かせる範囲) | 6(拡張の無い php) |
| [カバレッジ: 取る条件](../spec/coverage.md#取る条件) | 6(保存したカバレッジを使わない)。`ptest run` の確認は今の検査のまま |
| [カバレッジ: 計装の対象](../spec/coverage.md#計装の対象)、[通過記録](../spec/coverage.md#通過記録) | 4、5 |
| [カバレッジ: 読み込み](../spec/coverage.md#読み込み)、[パスと行](../spec/coverage.md#パスと行) | 5、7 |
| [カバレッジ: テストの結果への影響](../spec/coverage.md#テストの結果への影響) | 1(記録)、7(単独で失敗するテストが `ptest run` と一致) |
| [拡張: 役割](../spec/extension.md#役割)、[テストから見える違い](../spec/extension.md#テストから見える違い) | 2(記録)、7 |
| [拡張: 読み込ませる条件](../spec/extension.md#読み込ませる条件)、[使えないとき](../spec/extension.md#使えないとき) | 6、9(別のプロセスで mutant が有効にならない) |
| [拡張: 差し替え](../spec/extension.md#差し替え) | 2(記録)、7(計装済みコードを読めないときの中止) |
| [出力: 失敗の種別](../spec/output.md#失敗の種別)、[test の行](../spec/output.md#test-の行) | 7、9 |
| [出力: error の行](../spec/output.md#error-の行) | 6、7、8、11、12 |
| [テストの実行: 実行前のエラー](../spec/test-run.md#実行前のエラー)、[ワーカーの起動](../spec/test-run.md#ワーカーの起動)、[実行の中止](../spec/test-run.md#実行の中止) | 6、7 |
| [テストの実行: テスト1件の実行順](../spec/test-run.md#テスト1件の実行順)、[テストの境界](../spec/test-run.md#テストの境界)、[テスト間の状態](../spec/test-run.md#テスト間の状態)、[異常時の動き](../spec/test-run.md#異常時の動き) | 7 |

仕様の「確認」と「反例」の行ごとの検査は、各手順の「示し方」に書いた。

## 返す未確認の要件

この環境(Linux、PHP 8.5.13)では、要件を満たすことを示す検査が書けず、仕様も人や環境での確かめを定めていないもの。実装は仕様のとおりに行い、終わりの報告で、未確認として挙げる。

1. **fork ができない OS で `usage` のエラーになること**([実行前のエラー](../spec/mutation.md#実行前のエラー))。この環境は Linux だけである。仕様に足す確かめ方の案:「unix 以外の OS(Windows)の CI で `ptest mutate` を実行し、`usage` のエラーで終了コード 2 になることを確かめる」。
2. **開いた接続を調べられない環境で、`connection_check_unavailable` の通知を出して実行すること**([fork の前に開いた接続](../spec/mutation.md#fork-の前に開いた接続))。この環境では `/proc/self/fd` が読めるので、その道筋を通らない。仕様に足す確かめ方の案:「macOS の CI で `ptest mutate` を実行し、通知が出て、最後まで実行されることを確かめる」。
3. **同じソースからは、どの環境でも同じ ID が作られること**([mutant の ID](../spec/mutation.md#mutant-の-id))の「どの環境でも」のうち、OS と php の構成が違う場合。手順 9 で確かめるのは、置き場所の違いと実行の繰り返しだけである。仕様に足す確かめ方の案:「Linux と macOS の CI で同じプロジェクトの `ptest mutate --format jsonl` を実行し、`id` の集合が一致することを確かめる」。

4. **子で `pcntl_fork()` と同じ初期化(`php_child_init()`)を呼ぶこと**([任せたこと](../spec/mutation.md#任せたこと)の「拡張の fork の関数の形」)。テストから見える違いが無い。仕様に足す確かめ方の案:「レビューで `ext/ptest.c` の fork の関数を読んで確かめる」と、人が確かめるものとして定める。
5. **記録のファイルが、利用者が記録を1件ずつ消せる形であること**([任せたこと](../spec/mutation.md#任せたこと)の `ptest-accepted.toml` の行)。ファイルの形は仕様が定めていないので、検査で消し方を固定できない。仕様に足す確かめ方の案:「レビューで、`ptest accept` が2件書いたファイルを読み、1件分を消せることを確かめる」と、人が確かめるものとして定める。

fork と回収が失敗したときの中止(仮の答え 6)と、親そのものが止まったときの動き(仮の答え 7)は、仕様が定めていない動きなので、検査を名指ししていない。実装は仮の答えのとおりに行う。

## 実装者に任せること(計画全体)

- 型、関数、モジュール、検査の名前と分け方。
- 本体とワーカーの間、本体と子の間の指示と返事の形。
- 親の起動と使い終わりの時点、テストと mutant の組の配り方。仕様の[任せたこと](../spec/mutation.md#任せたこと)のとおりで、[fork](../spec/mutation.md#fork) と[実行の流れ](../spec/mutation.md#実行の流れ)を守ること。
- text 形式の見た目。[出力](../spec/mutation.md#出力)の内容が出ていればよい。
- ID の文字列の形と、`ptest-accepted.toml` の中の形。手順 4 と 11、仮の答え 8 と 13 の条件を守ること。
- エラーと通知の文言。[error の行](../spec/output.md#error-の行)のとおり、問題と直し方を書く。

## 止める条件

各手順の「止めて戻す条件」に加えて、次の場合は作業を止めて戻す。

- 仕様の文書どうしが食い違う箇所が見つかった場合。仕様に戻す。
- この計画と仕様が食い違う箇所が見つかった場合。計画を直すために戻す。
- 新しい crate が要る場合。`rustix` の対象と機能の変更(仮の答え 4)と、`toml` の機能の追加は、ここで認めたものなので戻さなくてよい。
- 今の `ptest run`、`ptest run --coverage`、`ptest list` の検査が通らなくなり、それらの動きを変えずには直せない場合。

## 検査のコマンド

リポジトリに検査のコマンドを定めたファイルは無いので、ここで決める。`php-config` は PATH に無く、拡張をビルドする検査は環境変数 `PTEST_PHP_CONFIG` を要る(2026-12-01 に、下の 1 つめの形で `cargo test -p ptest --test extension` の 40件が通ることを確かめた)。

```
PTEST_PHP_CONFIG=/nix/store/4na235r8xkv3pcg8n60750hi463dvh9i-php-8.5.13-dev/bin/php-config cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

この環境の php は 8.5.13 で、pcntl、posix、PCOV(既定で有効)、OPcache(CLI では無効)を読み込んでいる。

- pcntl と posix が要らないことを示すには、`-n` で起動した php を使う(手順 2、7)。`php -n -m` には pcntl と posix が無いことを確かめてある。
- 時間を測るときは、`pcov.enabled` の値を条件に書く(手順 1、10)。

## 作業の環境の制限

計画を実行する環境では、シェルのフックが次の操作を拒む。

- `sed -i`
- グロブや変数を含む `rm`
- `pkill`
- 相対パスか変数のパスへのリダイレクト

ファイルの書き換えは編集の道具で行う。消すときは、パスを1つずつ書く。出力は絶対パスに書く。

コミットは、関心ごとに1つにする。ファイルを1つずつ `git add <パス>` する(`-A` は使わない)。メッセージは `<type>: <件名>` の形で、日本語で、変えたことと理由を書く。この計画の手順の番号や作業の進め方には触れない。フックは飛ばさない。

## 範囲の外

- 仕様の[作らないもの](../spec/mutation.md#作らないもの)と[決めていないこと](../spec/mutation.md#決めていないこと)の全て。たとえば、文の削除の mutant、宣言だけのファイルの先読み、前回の通過記録の使い回し、`ptest run` のテスト間の状態の見直し。
- macOS で、開いたソケットを調べる方法を確かめること。
- unix 以外の OS で動かすこと。そこでの `ptest mutate` は `usage` のエラーにするだけである。
- 拡張の配り方とインストール。
- 仕様の文書、`CONTEXT.md`、`docs/README.md` の変更。
