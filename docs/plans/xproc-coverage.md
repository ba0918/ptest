# 別のプロセスのカバレッジの実装計画

## 目的

テストが `\Ptest\php_args()` か `\Ptest\process_headers()` の値を付けた、同じマシンの子プロセス、コンテナの中の1回だけの CLI、`php -S` の常駐のサーバーで通った行と分岐の側が、`ptest run --coverage` と `--affected` ではそのテストに、`ptest mutate` では有効な mutant の実行に、`ptest fuzz` ではその試行に入る。記録が食い違うか返ってこなければ、終了コード 2 と `kind` `"process"` で止まる。

## 仕様

この計画が根拠にする文書。どの手順も、文書の文を写さずに見出しで参照する。実装する前に、参照された見出しを必ず読むこと。

- 変更の合意 [別のプロセスのカバレッジ](../changes/xproc-coverage.md)(承認のコミット `530a65c`)。範囲は、その[要件](../changes/xproc-coverage.md#要件)の全ての見出しと、[任せたこと](../changes/xproc-coverage.md#任せたこと)の `決定:` で始まる全ての行(123〜164行)である。`決定:` の行は承認済みの動きで、要件と同じく実装する。以下、`決定:` の行は「決定(行番号)」と書く。
- [別のプロセスのカバレッジ](../spec/processes.md)(新しい仕様。ファイル全体)
- [ptest の拡張](../spec/extension.md) の [役割](../spec/extension.md#役割)、[読み込ませる条件](../spec/extension.md#読み込ませる条件)、[使えないとき](../spec/extension.md#使えないとき)、[差し替え](../spec/extension.md#差し替え)、[別のプロセスでの動き](../spec/extension.md#別のプロセスでの動き)、[テストから見える違い](../spec/extension.md#テストから見える違い)、[php の他の拡張との関係](../spec/extension.md#php-の他の拡張との関係)
- [設定](../spec/config.md) の [設定の項目](../spec/config.md#設定の項目)、[containers](../spec/config.md#containers)、[ptest が作るファイル](../spec/config.md#ptest-が作るファイル)
- [カバレッジ](../spec/coverage.md) の [保存](../spec/coverage.md#保存)
- [影響のあるテストの実行](../spec/affected.md) の [テストの選び方](../spec/affected.md#テストの選び方)、[出力](../spec/affected.md#出力)
- [テストの実行](../spec/test-run.md) の [実行前のエラー](../spec/test-run.md#実行前のエラー)、[実行の中止](../spec/test-run.md#実行の中止)、[ptest --help](../spec/test-run.md#ptest---help)
- [テストの書き方](../spec/test-writing.md) の [別のプロセスに渡す値](../spec/test-writing.md#別のプロセスに渡す値)
- [出力](../spec/output.md) の [error の行](../spec/output.md#error-の行)
- [mutation](../spec/mutation.md) の [実行の中止](../spec/mutation.md#実行の中止)(mutation 側。`test-run.md` にも同じ名前の見出しがあるので、リンク先を取り違えないこと)、[計装](../spec/mutation.md#計装)、[通過記録を取る実行](../spec/mutation.md#通過記録を取る実行)、[mutant の実行](../spec/mutation.md#mutant-の実行)、[mutant なしでの実行](../spec/mutation.md#mutant-なしでの実行)、[子の中で演算子を実行しなかったテスト](../spec/mutation.md#子の中で演算子を実行しなかったテスト)、[タイムアウト](../spec/mutation.md#タイムアウト)
- [ptest fuzz](../spec/fuzz.md) の [入力の探索と保存](../spec/fuzz.md#入力の探索と保存)
- [入れ方](../spec/install.md) の [入れるスキル](../spec/install.md#入れるスキル)
- [使い方のスキル](../spec/usage-skill.md) の [目的](../spec/usage-skill.md#目的)、[扱う範囲](../spec/usage-skill.md#扱う範囲)
- 用語集 [CONTEXT.md](../../CONTEXT.md)(手順11で「別のプロセス」と「計装する実行」を足す)

## 方針と理由

### 今の実装のどこに足すか

- 拡張は `ext/ptest.c` の1ファイルである。今は `ptest.map` が渡されたときだけ働き、`PHP_MINIT_FUNCTION(ptest)`(1936行付近)で SAPI が `cli` か、`opcache.enable_cli` が無効か、`ptest.records` が正しいかを確かめ、対応表を読み、通過記録の置き場のクラス `Ptest\Internal\Coverage` を登録し、`ptest.mutate` なら演算子のハンドラを入れる。どれもプロセスの起動時に1回だけである。`PHP_RINIT_FUNCTION`(2171行付近)は、リクエストごとに `ptest.records` の長さの置き場(`Coverage::$hits`)を作る。通過記録は、行と分岐の側のどちらも「置き場のキーの位置に `1` を書く」形で、キーの番号は計装で決まる。そのため、同じ計装の計装済みコードを実行した別のプロセスの記録は、キーの集まりとして、ワーカーの置き場にそのまま足せる。
- 本体は、計装済みコードと対応表を `crates/ptest-runner/src/coverage.rs` の `prepare` で `.ptest/instrumented/`(`ptest mutate` は `.ptest/mutate/`)に書き、ワーカーに `-d ptest.map=… -d ptest.records=…` を渡す(140〜148行)。値はプロジェクトのルートからの相対パスで渡している(利用者のディレクトリの名前を php の ini の値に入れないため)。
- ワーカーの PHP 側は `php/src/`。テスト1件の通過記録の始まりと終わりは `php/src/test_function.php` の `beginCounting` と `endCounting`(599〜636行付近)、記録を本体に送るのは `php/src/channel.php` の `Hits::send`、PBT と fuzz の試行は `php/src/property_run.php` の `run` と `shrink`、`ptest mutate` の子は `php/src/worker.php` の `child`、初期化の指示は `Worker::nextFile` の `init` である。テストの外の記録は、`load_hits`、`outside_hits` と、`#[CasesFrom]` の関数の呼び出しの後の `cases` で送っている。新しい PHP のファイルを足すときは、`crates/ptest-runner/src/library.rs` の埋め込みの一覧(42〜62行)にも足す。
- 本体とワーカーのやり取りは `crates/ptest-runner/src/protocol.rs`(と `protocol/encode.rs`、`protocol/decode.rs`)。計装済みコードを読めなかったワーカーの `coverage_unavailable` の返事と、その中止の扱い(`crates/ptest-runner/src/worker.rs` 352〜361行付近、`mutate.rs` の `unavailable_problem`)が、新しい「別のプロセスの問題」の返事の手本になる。
- 問題の種類は `crates/ptest-core/src/problem.rs` の `ProblemKind` で、JSONL の `kind` の文字はその `as_str` が決める。`"process"` と `"locked"` をここに足す。
- `ptest mutate` で、子の中で失敗したテストを mutant なしで実行し直すのは `crates/ptest-runner/src/mutate.rs` の 760〜790行付近である。子への fork の指示(`protocol/encode.rs` の `fork`、`worker/fork.rs` の `fork_run`)は、今はテストごとの上限時間を含まない(上限は本体だけが持つ)。
- `--affected` の注意の文は `crates/ptest/src/affected.rs` 187行、`--help` の文は `crates/ptest/src/args.rs` 43行の `AFFECTED` にある。
- 設定は `crates/ptest-core/src/config.rs`(`Key` と、項目ごとの読み方)と、その単体テスト `crates/ptest-core/src/config/tests.rs`。
- 製品のテストは `crates/ptest/tests/`。拡張は `support/mod.rs` の `extension()` が `cc` でビルドする(`PTEST_PHP_CONFIG` が要る)。`coverage.rs` の `Project` が一時的なプロジェクトの作り方と、`ptest_runner::store` で保存したカバレッジを読む方法の手本である。拡張だけを php に直接読み込ませる検査は `crates/ptest/tests/extension.rs`。

### 試作で分かったこと

この計画の前に、使い捨ての試作で次のことを確かめた(試作のコードは残していない。下の事実だけを使う)。

- 拡張が `XXH64(対応表のファイルのバイト列, seed 0)` で計算した値は、php の `hash('xxh64', …)` と同じだった。対応表を読み直した古いサーバーとの区別に使えた。
- `php -S`(SAPI の名前は `cli-server`)では、`opcache.enable_cli` が Off でも OPcache が効く。リクエストの始めに対応表の `stat`(デバイス、inode、大きさ、更新時刻のナノ秒)が変わったかを見て、変わっていれば読み直し、古い対応表と新しい対応表の全ての元のファイルについて `opcache_invalidate(パス, true)` を呼ぶと、ファイルを書き換えた場合も足した場合も、起動し直したサーバーと同じ割合になった。読み直しだけで `opcache_invalidate` をしないと、ファイルを足したときに古い計装のコンパイル結果が使われ続け、割合がずれた。
- 試作の読み直しは、対応表が見つからないとき、それまでの表を持ち続けた。仕様([別のプロセスでの動き](../spec/extension.md#別のプロセスでの動き)、[計装しない実行](../spec/processes.md#計装しない実行))はその逆で、対応表が消えたら差し替えをやめ、差し替えていたファイルを OPcache から消す。試作のとおりにしないこと。
- 置き場の長さ(`ptest.records`)を起動時に固定すると、後で計装の対象のファイルが増えたとき、長さを超えるキーが捨てられた(決定(124行))。
- 前のリクエストの mutant は、値の無い次のリクエストに残った(決定(128行))。`cli-server` では、リクエストの始めに、有効な mutant と演算子の記録の状態を必ず初期化する必要がある(演算子の記録の表は前のリクエストの php のメモリにあり、リクエストの終わりで解放されている)。
- 演算子のハンドラは、試作ではサーバーの起動時に入れた。php は演算子の命令にハンドラを使うかをコンパイルの時に決めるので、後から入れても、それより前のコンパイル結果(OPcache に残ったものを含む)には効かない。ただし読み直しのときは、新しい対応表の元のファイルを全て OPcache から消すので、mutant のあるファイルは入れた後にコンパイルし直される。一度入れたハンドラは外せない(外すと、入れていた間にコンパイルされて OPcache に残ったコードが、無いハンドラを呼ぶ)。仮9 はこれに基づく。
- 試作は、リクエストの終わり(RSHUTDOWN)に記録を書き出した。1つの ID の記録を `O_APPEND` で1つのファイルに追記したが、これは読む側が書きかけの内容を読み得る形で、計画では使わない(下の「本体と別のプロセスの間で決めておくこと」)。
- プロセスが1つの `php -S` で止まらなくなる mutant 1件のために、以後の 10 件が誤って survived になった。止まらなくなる mutant のリクエストは `max_execution_time`(30 秒)まで回り続け、実行が 3.4 秒から 12.4 秒に延びた。
- あるプロジェクトのイメージの中で、`phpize`、`./configure`、`make` により、ネットワークなしで拡張をビルドできた。
- この環境の php(8.5)は OPcache を組み込みで持つ。`-d zend_extension=opcache` で読み込ませると warning が出るので使わない。`php -S` は、何も付けなければ OPcache が有効(`opcache.enable` の既定が 1 で、`cli-server` には `opcache.enable_cli` が効かない)。無効にするには `-d opcache.enable=0` を付ける。`posix`、`pcntl`、`sockets`、`curl` の拡張がある。Xdebug と PCOV が既定で読み込まれる。

### 本体と別のプロセスの間で決めておくこと

形と名前は実装に任せる([任せたこと](../spec/processes.md#任せたこと))が、どの手順も同じものを前提にするので、次の性質は守ること。

1. 置き場: 本体は、計装する実行の始めに `.ptest/share/<名前>/`(`[[containers]]` の名前ごとと `_local`)に、そのプロセス用の対応表、置き場の長さ、計装済みコード(そのプロセスから見えるパスで対応表に書く)を置く。対応表と置き場の長さは1つのファイルにまとめるか、拡張が同時に読める形にし、識別子(XXH64)はその全体から作る。対応表のファイルは、別の名前で書き終えてから `rename` で置き換える(サーバーが書きかけを読まないように)。計装済みコードは、対応表より先に置く。
2. 書き出し: 別のプロセスの拡張は、値の付いたリクエスト(またはプロセス)1つにつき1つの書き出しを、一時的な名前で書き終えてから `rename` で置く。同じ ID の書き出しが複数あってよい(リダイレクト、fork。名前に pid などを入れて重ならないようにする)。読む側が書きかけの書き出しを見ることがあってはならない。書き出しには、ID、通った置き場のキー、対応表の識別子、拡張のバージョン(`PHP_PTEST_VERSION`)、`cli-server` ではプロセスの数、`ptest mutate` の対応表のときは実行した演算子と有効な mutant の演算子の実行回数を入れる。
3. 集めるのはワーカー: テストを実行したプロセス(php ワーカー、`#[Isolated]` のプロセス、`ptest mutate` の子)が、テスト1件(PBT と fuzz では試行1つと縮小の候補1つ)の終わりに、その間に発行した ID の書き出しを読み、キーを `Coverage::$hits` に足し、演算子と実行回数を拡張の新しいメソッドでワーカーの記録に足してから、今までどおり結果を送る。読んだ書き出しは、その場で消す(長い fuzz で `.ptest/share/` が膨らまないように)。本体は書き出しを読まない。キーは、`Coverage::$hits[$key] = '1'` のようにプロパティを直接1つずつ書いて足す。置き場の文字列を変数に写したり、作り直した文字列を代入したりしない(`ptest mutate` の置き場はファイルに対応付けた領域で、拡張がその場に書く。写すと対応が切れ、ワーカーが止まったときに記録が失われる。`php/src/channel.php` 170〜176行の説明)。
4. 確かめるのもワーカー: 本体は、初期化の指示で、名前ごとの対応表の識別子と、求める拡張のバージョンを渡す。ワーカーは書き出しをそれと比べる。食い違い、記録が返ってこないこと、(`ptest mutate` の通過記録を取る実行での)プロセスの数は、ワーカーが新しい返事で本体に知らせ、本体が `ProblemKind::Process` の問題にする。テストの外で発行した ID の記録は、確かめずに、その時に送る読み込み中の記録(`load_hits`、`outside_hits`、`cases`)に足す。ただし食い違いは、テストの外の記録でも中止にする(仮6)。
5. 初期化の指示に足すもの: `[[containers]]` の名前の一覧(計装しない実行にも。知らない名前で `php_args()` が例外を投げるため)、計装する実行かどうか、各名前の `share`(そのプロセスから見えるパス)、`_local` の書き出し先、子プロセスに付ける `-d extension=` の値(本体がワーカーに付けたときだけ)、実行の ID、上の識別子と版。`ptest mutate` の子への fork の指示には、テストごとの上限時間を足す(別のプロセスに実行時間の上限として渡すため)。
6. ID は、実行の ID、ワーカーのプロセスの ID、プロセスの中の番号を組み合わせ、実行、プロセス、fork をまたいで重ならないようにする(決定(150行))。

### 順番の理由

一番小さく通しで動く形(同じマシンの子プロセス)を先に作り、その上に、リクエストごとに動くサーバー、読み直し、問題の検出、fuzz、mutate、コンテナのパスの書き換えを重ねる。各手順の製品のテストは、C、PHP、Rust の全てが揃わないと通らないので、層ごとではなく、要件ごとに手順を切った。

- 手順1(設定)と手順2(`.ptest/share/` の用意と片付けとロック)は、別のプロセスを使わずに確かめられ、後の全ての手順の前提になる。
- 確かめていない決定のうち一番危ないのは、1つのサーバーでカバレッジと mutate の対応表を読み直しで切り替えること(決定(130行))である。演算子のハンドラを起動時に入れる必要は手順3の拡張の作りに関わるので、手順3で、サーバーの起動時に演算子のハンドラを入れる作りにしておき、手順8で切り替えのテストを書く。手順3の拡張の作りがこれを妨げると分かったら、その時点で止める(手順3の「止めて戻す条件」)。
- 子プロセスへの mutant の伝え方(決定(142行))は手順8で、実行時間の上限(決定(129行)、決定(153行))も手順8で確かめる。
- 文言の手順(手順10)と文書の手順(手順11)は、動きが揃った後にする。スキルの出力の例を、変えた後のビルドで取り直すためである。

各手順の終わりで、下の「テストのコマンド」が全て通る状態を保つ。

### 仕様が決めていないことへの仮の答え

仕様と変更の合意が決めておらず、実装に判断が要るもの。どれも、覆す条件が満たされたら変える。仮の答えの値そのもの(待つ時間など)は、テストで文字や数として固定しない。

| 番号 | 仮の答え | 理由 | 根拠 | 覆す条件 |
|---|---|---|---|---|
| 仮1 | `.ptest/share/` のロックは、`.ptest/share` のディレクトリそのものを開いて OS のアドバイザリロック(`flock` の排他、待たない)で取る。ロック用のファイルは作らない。ディレクトリは close-on-exec で開き、ワーカーやテストが起動するプロセス(サーバーを含む)に引き継がせない。そうすれば、本体のプロセスが終われば(異常終了でも)外れる | [ptest が作るファイル](../spec/config.md#ptest-が作るファイル)は、本体が `.ptest/share/` の下に作るものを名前のディレクトリと `_local/` に限る。pid を書くファイルの形にすると、異常終了の後に残ったロックで、次の計装する実行がずっと `"locked"` になる | `docs/spec/config.md` 107行、`docs/spec/processes.md` 134〜135行 | ロックのファイルを置きたい、またはロックを持つ実行を示したい、と言われたとき |
| 仮2 | 計装する実行の終わり(実行の中止を含む)には、`.ptest/share/<名前>/` の中身(対応表、計装済みコード、残った書き出し)を消し、ディレクトリそのものは残す。始めには、無ければ作り、あれば中身を消してから置く | 決定(159行)で、コンテナの中のユーザーが書き込めるようにするのは利用者とスキルの役目になった。ディレクトリごと消すと、利用者が付けた権限が毎回失われる。仕様が消すと決めているのは対応表と書き出しで、ディレクトリではない | `docs/spec/processes.md` 134行、`docs/changes/xproc-coverage.md` 139行、159行 | 実行の終わりにディレクトリごと消したい、と言われたとき |
| 仮3 | ワーカーは、記録を集めるときに書き出しの無い ID があれば、その ID が揃うか 1 秒が過ぎるまで、短い間隔で読み直してから、返ってこなかったと決める。全ての ID が揃っていれば待たない | `php -S` は、利用者のコードの出力を送った後に、リクエストの終わりの処理(拡張の書き出し)を行う。応答に `Content-Length` が付いていると、HTTP のクライアントは書き出しの前に応答を受け取り終え、テストが先に終わり得る。試作では数千の試行で書き出しの抜けは0件だったが、試作の応答は `Content-Length` を持たなかった。待つのは ID が欠けたときだけなので、正しく動くテストは遅くならない | `docs/spec/processes.md` 79行、98行 | 待たずに決めたい、または待つ時間を変えたい、と言われたとき。待っても抜けが出ると分かったとき |
| 仮4 | `php_args()` が返す `-d ptest.share=` と `-d extension=` の値は、絶対パスにする(ワーカーの `ptest.map` のようにルートからの相対パスにしない)。プロジェクトのルートのパスに、php が `-d` の値で変える文字(`"`、`${`)があると、子プロセスは対応表を見つけられず、記録が返ってこないエラーで止まる。そのための別のエラーは設けない | テストが起動する php は、テストが `chdir` した先で動き得るので、相対パスでは届かない。特別な文字のあるルートは、既に定義された「記録が返ってこない」の中止に入り、黙って誤った結果にはならない | `crates/ptest-runner/src/coverage.rs` 140〜143行、`docs/spec/processes.md` 31行 | 相対パスで渡したい、または特別な文字を別のエラーにしたい、と言われたとき |
| 仮5 | 拡張のバージョン(`ext/php_ptest.h` の `PHP_PTEST_VERSION`)を `0.3.0` から `0.4.0` に上げる | 決定(143行)で、拡張のバージョンの違いを食い違いとして扱う。コンテナ用の拡張は本体と別にビルドされるので、この変更の前の拡張(読み直しも書き出しもしない)を、バージョンで見分けられる必要がある | `docs/changes/xproc-coverage.md` 143行、`crates/ptest-core/src/extension.rs` 78〜90行 | バージョンの付け方を別に決めたい、と言われたとき |
| 仮6 | テストの外(準備ファイル、テストファイルの読み込み、`#[CasesFrom]` の関数)で発行した ID の記録でも、食い違っていれば実行の中止(`kind` `"process"`)にする。どのテストも結果を出さないことにはならない(中止の前に結果が出たテストはそのまま) | 仕様は、テストの外の ID を「確かめない」と書くが、それは記録が返ってこないことについてである([記録が返ってこないとき](../spec/processes.md#記録が返ってこないとき))。食い違った記録をそのまま保存することは、変更の合意の反例である | `docs/spec/processes.md` 103行、`docs/changes/xproc-coverage.md` 34行 | テストの外の食い違った記録は捨てて続けたい、と言われたとき |
| 仮7 | 1つのテストで、食い違いと記録が返ってこないことが両方あれば、食い違いを報告する | どちらも同じ中止だが、食い違いの直し方(起動し直す、ビルドし直す)をすれば、返ってこない方も直ることが多い | `docs/spec/processes.md` 84〜107行 | 両方を報告したい、と言われたとき |
| 仮8 | プロセスの数は、`cli-server` の拡張が起動時に環境変数 `PHP_CLI_SERVER_WORKERS` を php の `cli-server` と同じ読み方で読んだもの(無い、数でない、2 未満なら 1)とする | php は、プロセスの数を、この環境変数でだけ決める。拡張から他に知る方法が無い | `docs/spec/processes.md` 118行 | php が別の決め方をすると分かったとき |
| 仮9 | 演算子のハンドラは、別のプロセスでは、mutate の対応表を初めて読んだときに入れる。CLI では起動時に読んだ対応表が mutate のものなら入れ、そうでなければ入れない。`cli-server` では、起動時か読み直しで初めて mutate の対応表を読んだときに入れ、その後はサーバーが終わるまで入れたままにする。mutant が有効でない間、ハンドラは演算子の結果とエラーを変えずに元の処理に渡す(今の `ptest mutate` の mutant が無効なときと同じ)。そのため、一度 `ptest mutate` に使ったサーバーでは、後の `--coverage` などの実行で、演算子の多い処理が遅くなる(結果は変わらない) | [役割](../spec/extension.md#役割)は、演算子の置き換えを mutate のワーカーと mutant を伝えた別のプロセスでだけ「有効にする」とし、`--coverage` では演算子の実行に関わらないとする。一方、決定(130行)と [サーバーの起動](../spec/processes.md#サーバーの起動)は、起動し直さずにカバレッジと mutate を交互に実行できることを求める。ハンドラは外せない(試作で分かったこと)ので、両方を満たすには、mutate の後のサーバーにハンドラが残ることを、結果を変えない限り「関わらない」と読むしかない。mutate に一度も使わないサーバーと、mutate でない CLI には入らない | `docs/spec/extension.md` 16〜17行、`docs/spec/processes.md` 61行、`docs/changes/xproc-coverage.md` 130行、`ext/ptest.c` 1255〜1290行付近 | ハンドラが残ることも「関わる」に当たる、と言われたとき(その場合は、mutate の後にサーバーを起動し直す決まりが要り、決定(130行)と食い違うので、変更の合意に戻す) |

## 変えてよい範囲

計画全体で変えてよいもの。各手順には、主に変えるものを書く。項目を足したことに合わせて、他のファイルの型の作り方や `match` を直すのは、この範囲の中ならどの手順でもよい。

- `ext/ptest.c`、`ext/php_ptest.h`(`ext/config.m4` は、新しいソースファイルを足すときだけ)
- `php/` の全て(新しいファイルを含む。新しいファイルは `crates/ptest-runner/src/library.rs` の埋め込みの一覧に足す)
- `crates/ptest-core/src/`、`crates/ptest-runner/src/`、`crates/ptest/src/` の全て(新しいモジュールを含む)
- 手順2のロックのために、`crates/ptest-runner/Cargo.toml`(と必要なら `crates/ptest/Cargo.toml`)の `rustix` の features に `fs` を足すこと。新しい crate は足さない。
- テスト: `crates/ptest/tests/`(新しいテストのファイル、`crates/ptest/tests/fixtures/` の新しいスクリプト、`support/` を含む)、`crates/ptest-runner/tests/`、`crates/ptest-core/tests/`、各ファイルの中の単体テスト
- 手順11だけ: `CONTEXT.md`、`.agents/skills/ptest/` と `.agents/skills/ptest-install/` の全て
- 仕様(`docs/spec/`)と変更の合意は変えない。

## 手順の順番と前提

手順1 → 2 → 3 → 4 → 5 → 6 → 7 → 8 → 9 → 10 → 11 → 12。各手順は、前の手順が全て終わっていることを前提にする。ただし手順10は手順1の後ならいつでもよい。

製品のテストで別のプロセスを動かすときの共通の注意(手順3から使う。`crates/ptest/tests/support/` に、名前を決めて1か所にまとめる):

- 製品のテストは Docker を使わない。`php -S` は、検査のコード(Rust)から、`support::extension()` でビルドした拡張を `-d extension=` で、`-d ptest.share=<プロジェクト>/.ptest/share/<名前>` を付けて起動する。`PHP_CLI_SERVER_WORKERS` を環境変数で渡す。空いているポートを使い、起動を待ってから使い、検査の終わりにはプロセスのグループごと止める(`PHP_CLI_SERVER_WORKERS` のサーバーは子のプロセスを持つ)。`XDEBUG_MODE=off` で起動する。
- 検査の中でスクリプトを書いてすぐ実行しない(`support/execution.rs` の `fixture` の説明のとおり、Text file busy で失敗することがある)。起動に包みのスクリプトが要るなら `crates/ptest/tests/fixtures/` に置く。
- 名前付きの `php_args()` は `<share>/ptest.so` を読み込ませるので、そのテストでは `support::extension()` でビルドしたものを、テストのプロジェクトの `.ptest/share/ptest.so` に写す。
- 引数なしの `php_args()` は、ワーカーの拡張の読み込み方に従う。今の検査の多くは、設定の `php` を `fixtures/php-with-ptest`(`-d extension=` を足す包み)にしている。この形では、ワーカーの中の `PHP_BINARY` は包みでなく php そのものなので、子プロセスには拡張が付かない(本体は読み込みの指定を足していないので、`php_args()` も付けない)。子プロセスを動かす検査では、設定の `extension` に拡張を書いて本体に読み込ませる形を使う。利用者の設定で読み込む場合を確かめるときは、`PHP_INI_SCAN_DIR` で ini を渡す(子プロセスにも引き継がれる)。
- テストの中で、サーバーの URL は、検査のコードがプロジェクトのファイルか環境変数で渡す。HTTP のリクエストは php の標準の機能(`file_get_contents` とストリームのコンテキスト、または `curl`)で送り、`process_headers()` の連想配列をヘッダーの行にして付ける。

## 手順1 — `[[containers]]` を読み、誤りを実行前のエラーにする

目的: 設定に `[[containers]]` を足し、名前、`share`、`paths` を読み、誤りを実行前のエラーにする。仕様: [containers](../spec/config.md#containers)、[設定の項目](../spec/config.md#設定の項目)、[実行前のエラー](../spec/test-run.md#実行前のエラー)、変更の合意の [コンテナの中の1回だけの CLI](../changes/xproc-coverage.md#コンテナの中の1回だけの-cli)(`name` の重なり)、決定(137行)、決定(156行)。

- `Config` に、名前、`share`(書かれたまま)、`paths`(ホストの相対パスから中のパスへの対応)の並びを足す。表の配列の読み方、知らない項目の扱いは、今の項目に合わせる。
- `share` の相対パスは、同じマシンのプロセスとして、プロジェクトのルートからのパスにする(手順4で使う)。絶対パスでも相対パスでもない形は無い。
- 値を使うのは手順2以降で、この手順では読んで確かめるだけである。

前提: なし。
変えてよい: `crates/ptest-core/src/config.rs`、`crates/ptest-core/src/config/tests.rs`、`crates/ptest/tests/`(新しいテストのファイル `processes.rs` と、その下の `processes_cases/` を作るならここから)。
完了の条件: [containers](../spec/config.md#containers) の箇条書きの全ての誤りが実行前のエラー(`kind` `"config"`、終了コード 2)になり、正しい `[[containers]]` を書いたプロジェクトで `ptest run` が今までどおり動く。
示し方: テスト — 単体テスト `crates/ptest-core/src/config/tests.rs` に、`name` が無い、`share` が無い、`name` が重なる、`name` に `/` がある、`name` が `_local` の各場合と、正しい場合(`paths` を省いた場合を含む)。製品のテスト `crates/ptest/tests/processes.rs` に、`name` が重なる `ptest.toml` で `ptest run` が終了コード 2 で終わり、JSONL の `error` の行の `kind` が `"config"` であること。RED を見てから実装する。
実装者に任せること: 型と関数の名前、`paths` を持つ型の形、ディレクトリの名前に使えない文字の判定の書き方(`/`、NUL、空、`.`、`..` を含めること)。
止めて戻す条件: なし。

## 手順2 — `.ptest/share/` を計装する実行の間だけ用意し、ロックを持つ

目的: 計装する実行の始めに `.ptest/share/` のロックを取り、名前ごとと `_local` のディレクトリに、そのプロセス用の対応表と計装済みコードを置き、終わりに片付ける。計装しない実行は `.ptest/share/` に触らない。仕様: [サーバーの起動](../spec/processes.md#サーバーの起動)、[パスの対応](../spec/processes.md#パスの対応)(この手順では `paths` の書き換えをしない。手順9)、[計装しない実行](../spec/processes.md#計装しない実行)、[ptest が作るファイル](../spec/config.md#ptest-が作るファイル)、[実行前のエラー](../spec/test-run.md#実行前のエラー)(同時の実行)、[error の行](../spec/output.md#error-の行)、変更の合意の [同時の実行](../changes/xproc-coverage.md#同時の実行)、[計装しない実行](../changes/xproc-coverage.md#計装しない実行)、決定(138行)、決定(139行)、決定(150行)、決定(158行)、決定(159行)、決定(162行)、仮1、仮2。

- `ProblemKind::Locked`(`"locked"`)を足す。ロックが取れなければ、テストを1件も実行せずに実行前のエラーで終わる。text 形式の見出しは他の実行前のエラーと同じ形。
- 計装する実行は、`ptest run --coverage`、`ptest run --affected`、`ptest mutate`、`ptest fuzz` の4つ。それぞれの実行の流れの中で、計装の準備の前にロックを取り、実行の終わり(実行の中止と、準備の失敗を含む)まで持つ。ロックと `.ptest/share/` への配置は、`coverage::prepare` や `prepare_selection` の中に置かない。`ptest accept` もそれらを呼ぶ(`crates/ptest/src/mutation.rs` 31行、72行付近)が、計装する実行ではないので、ロックも取らず、`.ptest/share/` にも触らない。
- 置くものは「本体と別のプロセスの間で決めておくこと」の1のとおり。`[[containers]]` の各名前と `_local` に置く。この手順では、対応表の元のファイルのパスはホストの実体のパスのまま、計装済みコードのパスは `.ptest/share/<名前>/` の下の絶対パスにする。`share` が相対パスの名前は、ルートからのパスにして書く。`share` が絶対パスの名前(コンテナ)は、`share` の下のパスで書く。
- 識別子(対応表のファイル全体の XXH64)を名前ごとに覚えておく(手順3でワーカーに渡す)。
- 始めに、前の実行で残った中身を消す。`.ptest/share/ptest.so` と、`[[containers]]` に無い名前のディレクトリには触らない。
- `--coverage` も `--affected` も付けない `ptest run`、`ptest list`、`ptest coverage` は、`.ptest/share/` を作りも読みもしない。

前提: 手順1。
変えてよい: `crates/ptest-runner/Cargo.toml`(`rustix` の `fs`)、`crates/ptest-runner/src/coverage.rs`(または新しいモジュール)、`crates/ptest-runner/src/run.rs`、`crates/ptest-runner/src/mutate.rs`、`crates/ptest-runner/src/fuzz.rs`、`crates/ptest-core/src/problem.rs`、`crates/ptest/src/`(出力と呼び出し)、テスト。
完了の条件: 2つ目の計装する実行が `"locked"` の実行前のエラーで終わり、計装しない実行は同じ間に動いて `.ptest/share/` を変えない。計装する実行の後(中止を含む)に対応表が残らない。
示し方: テスト — `crates/ptest/tests/processes.rs` に次を書く。(a) `ptest run --coverage` の1つ目を、テストがファイルの出現を待つことで止めておき、その間に `ptest run --coverage`、`ptest mutate`、`ptest fuzz` を実行すると、どれも終了コード 2、`kind` `"locked"`。同じ間に計装しない `ptest run` は成功し、その前後で `.ptest/share/` の中身(ファイルの一覧と内容)が変わらない。1つ目の実行がその間に `.ptest/share/<名前>/` に対応表を持っていること。(b) `[[containers]]` を1つ書いたプロジェクトで `ptest run --coverage`、`ptest mutate`、`ptest fuzz` のそれぞれの後(`ptest run --coverage` は成功と、準備ファイルの例外による実行の中止の両方)、`.ptest/share/` のどこにも対応表が無く、利用者が置いた `.ptest/share/ptest.so` が残っている。(c) 前の実行が残した対応表(手で置く)が、次の計装する実行の後に無い。(d) 1つ目の計装する実行がロックを持つ間に `ptest accept` を実行すると、`"locked"` にならず今までどおりに終わり、`.ptest/share/` の中身が変わらない。
実装者に任せること: 計装済みコードを写すか、ハードリンクにするか(拡張は内容のハッシュを確かめるので、どちらでもよい)。対応表のファイルの名前と形。ロックを取るモジュールの置き場所。
止めて戻す条件: `.ptest/share` に対する `flock` が、この環境(WSL2 の Linux)のファイルシステムで効かないと分かったとき(仮1を変える判断が要る)。

## 手順3 — 同じマシンの子プロセスの記録を、そのテストのカバレッジに入れる

目的: 拡張を別のプロセスの CLI で働かせ、`php_args()` を作り、ワーカーがテストの終わりに子プロセスの記録を集めてテストの記録に足す。仕様: [対象にするプロセス](../spec/processes.md#対象にするプロセス)、[テストが付ける値](../spec/processes.md#テストが付ける値)、[記録の振り分け](../spec/processes.md#記録の振り分け)、[計装しない実行](../spec/processes.md#計装しない実行)、[別のプロセスでの動き](../spec/extension.md#別のプロセスでの動き)、[読み込ませる条件](../spec/extension.md#読み込ませる条件)、[使えないとき](../spec/extension.md#使えないとき)(表の後の段落)、[テストから見える違い](../spec/extension.md#テストから見える違い)、[別のプロセスに渡す値](../spec/test-writing.md#別のプロセスに渡す値)、[保存](../spec/coverage.md#保存)、[テストの選び方](../spec/affected.md#テストの選び方)、変更の合意の [子プロセス](../changes/xproc-coverage.md#子プロセス)、[計装しない実行](../changes/xproc-coverage.md#計装しない実行)(関数の戻り値)、決定(123行)、決定(124行)、決定(125行)、決定(140行)、決定(145行)、決定(146行)、決定(147行)、決定(149行)〜決定(152行)、決定(154行)〜決定(157行)、決定(161行)、仮4、仮5。

拡張(`ext/ptest.c`):

- 新しい設定 `ptest.share`(名前は利用者が書くので、この名前に固定)と、ID と mutant を受け取る設定(名前は任せる)を足す。`ptest.map` の働き(php ワーカー)は変えない。`ptest.map` と `ptest.share` の両方が渡されたら、`ptest.map` だけを使う。
- `ptest.share` のとき、起動時の確かめは `ptest.map` と違う: SAPI は `cli` と `cli-server` で働き、それ以外では何もしない(起動を失敗させない)。`opcache.enable_cli` の確かめはしない。対応表が無くても起動を失敗させない。
- 置き場のクラス: CLI では、起動時に対応表を読めたときだけ登録する。`cli-server` では起動時に登録し、リクエストごとに、対応表があるときだけ見えるようにする(仕様 [テストから見える違い](../spec/extension.md#テストから見える違い))。
- 演算子のハンドラは仮9のとおり(この手順では CLI の分。`cli-server` の分は手順8)。
- 対応表が無いあいだは、ファイルを差し替えず、何も書き出さない。
- CLI では、起動時に `<ptest.share>/` の対応表と置き場の長さを読む。プロセスの終わりに、ID が渡されていれば書き出す(計装の対象の行を1行も通らなくても書き出す。決定(146行))。
- 識別子は、読んだ対応表のファイルの XXH64。
- Coverage クラスに、他のプロセスの演算子の一覧と実行回数を、ワーカーの記録に足すメソッドを足す(手順8で使う)。
- `PHP_PTEST_VERSION` を上げる(仮5)。

PHP のライブラリ:

- `\Ptest\php_args(?string $container = null): array` と `\Ptest\process_headers(): array` を足す。計装しない実行では空の配列。知らない名前は、計装するかどうかに関わらず例外。値の作り方は「本体と別のプロセスの間で決めておくこと」の5と6、引数なしの拡張の読み込みの指定は決定(157行)。`process_headers()` はこの手順では値を返すだけでよい(サーバーの側は手順4)。
- 発行した ID を、テスト(または試行)の中か外かで分けて覚える。テストの終わり(`endCounting` の前)に、その間に発行した ID の書き出しを集めてキーを置き場に足し、読んだ書き出しを消す。返ってこなかった ID の扱いはこの手順では作らない(手順6)が、作り方の邪魔にならないよう、集める関数は「欠けた ID」を返せる形にしておく。
- テストの外で発行した ID は、`load_hits`、`outside_hits`、`cases` を送る直前に集めて足す(確かめない)。

本体:

- 初期化の指示に「本体と別のプロセスの間で決めておくこと」の5を足す(手順2で覚えた識別子を含む)。

前提: 手順2。
変えてよい: `ext/ptest.c`、`ext/php_ptest.h`、`php/src/`(新しいファイルを含む)、`crates/ptest-runner/src/library.rs`、`crates/ptest-runner/src/protocol*`、`crates/ptest-runner/src/worker.rs`、`crates/ptest-runner/src/pool.rs`、`crates/ptest-runner/src/run.rs`、`crates/ptest-core/src/extension.rs`(バージョンの確かめが `PHP_PTEST_VERSION` を読む部分)、テスト。
完了の条件: 変更の合意の [子プロセス](../changes/xproc-coverage.md#子プロセス) の成功条件が成り立ち、反例が起きない。計装しない実行で2つの関数が空の配列を返す。
示し方: テスト — `crates/ptest/tests/processes.rs`(または `processes_cases/child.rs`)に次を書く。(a) テストが `proc_open([PHP_BINARY, ...\Ptest\php_args(), 'bin/tool.php'], …)` で起動した php でだけ通る関数の行と分岐の側が、`ptest run --coverage` の後、保存したそのテストのカバレッジにあり、`ptest coverage` の行と割合に入る。値を付けずに起動した版では保存されない。(b) その関数を変えた `ptest run --affected` がそのテストを選び、JSONL の summary の `affected` の `unreached` にその関数が無い。(c) 2つのテストファイルのテストが、2つのワーカーで同時に(互いの子が起動したことをファイルで待ち合わせて)子プロセスを起動し、それぞれ別の関数を通すと、それぞれのテストのカバレッジに自分の子の関数だけが入る。(d) `--coverage` も `--affected` も付けない `ptest run` で、2つの関数が空の配列を返し、子プロセスの出力が `--coverage` のときと同じ([別のプロセスに渡す値](../spec/test-writing.md#別のプロセスに渡す値)の確認)。(e) `[[containers]]` に無い名前を `php_args()` に渡したテストは、計装する実行と計装しない実行のどちらでも失敗する。(f) テストファイルの読み込みの中で `php_args()` を付けて起動した子でだけ通る関数を変えると、`ptest run --affected` がそのテストファイルのテストを選ぶ([保存](../spec/coverage.md#保存)の、テストの外で付けた値の記録)。各テストの RED を見てから実装する。加えて、今の `crates/ptest/tests/extension.rs` と `coverage.rs` の全てが通る(`ptest.map` の働きを変えていない)。
実装者に任せること: 設定の名前(`ptest.share` を除く)、ID と値の形、書き出しの形と置き方(「本体と別のプロセスの間で決めておくこと」の性質を守る範囲で)、新しい PHP のファイルとクラスの名前、`(c)` の待ち合わせの作り方。
止めて戻す条件: 対応表の無いあいだ置き場のクラスを見えなくする方法が `cli-server` で見つからないとき([テストから見える違い](../spec/extension.md#テストから見える違い)と食い違うので、変更の合意に戻す必要がある)。仮9 のハンドラを読み直しのときに入れても、新しくコンパイルされた mutant のあるファイルで働かないと分かったとき(手順8で分かる場合は手順8で止める)。

## 手順4 — `php -S` のサーバーで、リクエストの記録をそのテストに振り分ける

目的: `cli-server` の拡張が、リクエストごとに値を読み、置き場を作り、書き出す。`process_headers()` の値で、複数のワーカーからのリクエストをそれぞれのテストに振り分ける。仕様: [サーバーの起動](../spec/processes.md#サーバーの起動)、[記録の振り分け](../spec/processes.md#記録の振り分け)、[計装しない実行](../spec/processes.md#計装しない実行)、[別のプロセスでの動き](../spec/extension.md#別のプロセスでの動き)、[テストから見える違い](../spec/extension.md#テストから見える違い)、[php の他の拡張との関係](../spec/extension.md#php-の他の拡張との関係)、変更の合意の [php -S のサーバー](../changes/xproc-coverage.md#php--s-のサーバー)、[対応表の無い拡張](../changes/xproc-coverage.md#対応表の無い拡張)、決定(126行)、決定(128行)、決定(137行)、決定(141行)、決定(151行)、決定(152行)、仮8。

- リクエストの始めに、値のヘッダーを読み、ID(と手順8で mutant)を決める。値の無いリクエストは、何も書き出さず、mutant を無しに戻す。
- リクエストの始めに、対応表の有無を見る。この手順では、起動の後で対応表が現れた場合と消えた場合を扱う(対応表が現れたら読み、消えたら差し替えをやめて、差し替えていたファイルを OPcache から消し、置き場のクラスを見えなくする)。内容が変わった場合の読み直しは手順5。
- 置き場の長さは、対応表と一緒に読んだ値を使う。
- 書き出しは「本体と別のプロセスの間で決めておくこと」の2。プロセスの数を入れる(仮8)。

前提: 手順3。
変えてよい: `ext/ptest.c`、`php/src/`、テスト、`crates/ptest/tests/support/`、`crates/ptest/tests/fixtures/`。
完了の条件: 変更の合意の [php -S のサーバー](../changes/xproc-coverage.md#php--s-のサーバー) と [対応表の無い拡張](../changes/xproc-coverage.md#対応表の無い拡張) の成功条件が成り立ち、反例が起きない。
示し方: テスト — `crates/ptest/tests/processes.rs`(または `processes_cases/server.rs`)に次を書く。サーバーは同じマシンの `php -S` を `PHP_CLI_SERVER_WORKERS=2` 以上で、`[[containers]]` に `paths` なしで書く(`share` はルートからの相対パス)。(a) `process_headers()` の値を付けたリクエストでだけ通るルートの行と分岐の側が、`ptest run --coverage` でそのテストのカバレッジに入る。値を付けない版では、どのテストにも入らない。(b) 2つのワーカーの複数のテストが同時に別々のルートにリクエストを送ると、それぞれのテストに自分のルートだけが入る。(c) サーバー(`php -S` は既定で OPcache が有効なので、この手順のテストは全て OPcache が効いた状態で動く)を起動したまま、`ptest run --coverage` の後に計装しない `ptest run` を実行すると、その間のリクエストは元のコードで動き(計装済みコードでだけ変わる値、たとえば置き場のクラスが見えるかどうかと、その内容が増えないこと)、`.ptest/share/` に書き出しが増えない。(d) 対応表の無いサーバーに値を付けたリクエストを送っても、何も書き出されない。RED を見てから実装する。
実装者に任せること: ヘッダーの名前と値の形、サーバーの起動と停止の補助の作り。
止めて戻す条件: `cli-server` で、リクエストの終わりの書き出しの後でしか応答が終わらない、という前提が崩れて(仮3の待ちを入れても)記録の抜けが出るとき。

## 手順5 — サーバーを起動したまま、計装が変わったら読み直す

目的: リクエストの始めに対応表の変化を見て読み直し、OPcache から古いコンパイル結果を消す。仕様: [別のプロセスでの動き](../spec/extension.md#別のプロセスでの動き)、[サーバーの起動](../spec/processes.md#サーバーの起動)、変更の合意の [サーバーの読み直し](../changes/xproc-coverage.md#サーバーの読み直し)、決定(124行)、決定(126行)。

- 「試作で分かったこと」の読み直しと OPcache の項のとおり、`stat` で変化を見て、識別子が変わったときだけ表を入れ替え、古い表と新しい表の元のファイルを OPcache から消す。対応表を読めない(書きかけでないのに形が誤っている)ときは、差し替えをやめ、次のリクエストで読み直す。
- 置き場の長さも、読み直した値にする。

前提: 手順4。
変えてよい: `ext/ptest.c`、テスト。
完了の条件: 変更の合意の [サーバーの読み直し](../changes/xproc-coverage.md#サーバーの読み直し) の成功条件が成り立つ。
示し方: テスト — `crates/ptest/tests/processes.rs`(または `processes_cases/reload.rs`)に、OPcache を無効にした(`-d opcache.enable=0`)サーバーと、既定のまま(OPcache が有効)のサーバーのそれぞれで、(a) ソースのファイルを書き換えた場合、(b) ファイルを足した場合、(c) その両方、のそれぞれで、起動したままのサーバーでの次の `ptest run --coverage` の割合と保存したカバレッジが、サーバーを起動し直して実行した結果と同じになること。RED を見てから実装する。
実装者に任せること: 変化の見方の細部(`stat` の欄)、OPcache が読み込まれていないときの扱い(呼ばない)。
止めて戻す条件: `opcache_invalidate` をリクエストの始めに呼んでも、足したファイルで古いコンパイル結果が使われ続けるとき。

## 手順6 — 計装の食い違いと、記録が返ってこないことで `ptest run` を止める

目的: ワーカーが食い違いと返ってこない ID を見つけて知らせ、本体が `kind` `"process"` の実行の中止にする。`--coverage` と `--affected` の `ptest run` について作る(fuzz は手順7、mutate は手順8)。仕様: [計装の食い違い](../spec/processes.md#計装の食い違い)、[記録が返ってこないとき](../spec/processes.md#記録が返ってこないとき)、[記録の振り分け](../spec/processes.md#記録の振り分け)、[実行の中止](../spec/test-run.md#実行の中止)、[保存](../spec/coverage.md#保存)、[error の行](../spec/output.md#error-の行)、変更の合意の [計装の食い違い](../changes/xproc-coverage.md#計装の食い違い)、[記録が返ってこないとき](../changes/xproc-coverage.md#記録が返ってこないとき)、決定(131行)、決定(135行)、決定(143行)〜決定(149行)、決定(155行)、決定(163行)、仮3、仮6、仮7。

- `ProblemKind::Process`(`"process"`)を足す。
- ワーカーは、集めた書き出しの識別子と版を、初期化で受け取ったものと比べる。テストの中で発行した ID が揃わなければ、仮3のとおり待ってから、返ってこなかったとする。どちらも新しい返事で知らせ、そのテストの結果を送らない。タイムアウトか異常終了で終わったテストは、ワーカーが集める前に終わるので、何もしない。
- 本体は、その返事を受けたら、計装済みコードを読めなかった場合と同じ形で実行を中止する(そのテストは結果を出さず、保存したカバレッジは残る。中止の前に結果が出たテストの分は保存する)。エラーの文には、どの名前の記録か(`_local` なら同じマシンの子プロセス)、返ってこないときはどのテストか、直し方(決定(163行)の内容を含む)を書く。
- 1つの ID で複数の書き出しがあれば、全てのキーを足す。

前提: 手順5。
変えてよい: `php/src/`、`crates/ptest-runner/src/`、`crates/ptest-core/src/problem.rs`、`crates/ptest/src/`、テスト、`crates/ptest/tests/support/`。
完了の条件: 変更の合意の [計装の食い違い](../changes/xproc-coverage.md#計装の食い違い) と [記録が返ってこないとき](../changes/xproc-coverage.md#記録が返ってこないとき) の、`ptest run`(`--coverage`、`--affected`)についての成功条件が成り立ち、反例が起きない。
示し方: テスト — `crates/ptest/tests/processes.rs`(または `processes_cases/problems.rs`)に次を書く。(a) テストの中で、識別子の違う書き出しを `.ptest/share/<名前>/` に直接書き込む(拡張を通さない。書き出しの形を知るのは `support/` の1つの補助だけにする)と、`ptest run --coverage` と `--affected` が終了コード 2、JSONL の `error` の `kind` が `"process"` で終わり、そのテストの結果が出ず、前回までの保存したカバレッジが残る。版の違う書き出しでも同じ。(b) 拡張を付けずに起動した同じマシンの `php -S` に `process_headers()` の値を付けてリクエストを送るテストで、`ptest run --coverage` と `--affected` が同じく止まる。(c) `php_args()` を呼んだが、起動する php にその値を付けなかったテストで、同じく止まる。(d) 計装の対象の行を通らないリクエストを送るテストと、リダイレクトを返すルートを辿るテスト(1つの値で書き出しが2つになる)では止まらない。(e) サーバーの中で待ち続けてタイムアウトになるテストでは、終了コードと `kind` が今のタイムアウトと同じで、`"process"` のエラーにならない。RED を見てから実装する。
実装者に任せること: 新しい返事の名前と項目、エラーの文面(文面は定めない。テストで文面を固定しない)。
止めて戻す条件: なし。

## 手順7 — `ptest fuzz` と PBT の試行で、別のプロセスの記録を使う

目的: 試行と縮小の候補ごとに記録を集め、新しい行の判定に使い、返ってこなければ止める。仕様: [ptest fuzz](../spec/processes.md#ptest-fuzz)、[記録の振り分け](../spec/processes.md#記録の振り分け)、[記録が返ってこないとき](../spec/processes.md#記録が返ってこないとき)、[入力の探索と保存](../spec/fuzz.md#入力の探索と保存)、変更の合意の [fuzz](../changes/xproc-coverage.md#fuzz)、[計装の食い違い](../changes/xproc-coverage.md#計装の食い違い)(fuzz)、[記録が返ってこないとき](../changes/xproc-coverage.md#記録が返ってこないとき)(fuzz)、決定(160行)、決定(164行)。

- `property_run.php` の試行(`run` の各回)と縮小の候補(`shrink` の `$try`)の終わりに、手順3の集め方と手順6の確かめ方を使う。fuzz では、`next_input` で記録を送る前に足す。PBT の `ptest run --coverage` では、試行ごとに集めて確かめ、テストの記録に足す。
- 手順6の中止を `ptest fuzz` でも行う。

前提: 手順6。
変えてよい: `php/src/`、`crates/ptest-runner/src/fuzz.rs` と関わるところ、`crates/ptest/src/fuzz.rs`、テスト。
完了の条件: 変更の合意の [fuzz](../changes/xproc-coverage.md#fuzz) の成功条件が成り立ち、`ptest fuzz` で食い違いと返ってこないことが `"process"` の中止になる。
示し方: テスト — `crates/ptest/tests/processes.rs`(または `processes_cases/fuzz.rs`)に次を書く。(a) 入力の値で分かれる分岐を持つ関数をサーバーの中にだけ置き、それを `process_headers()` の値を付けて呼ぶ PBT のテストで、`ptest fuzz` を短い `--duration` で実行すると、集計の保存した入力の数が1より多く、`.ptest/fuzz/` の下にそのテストの入力が残る。`process_headers()` を外した版では、新しい行を通ったとして残る入力が無い。失敗を見つける速さと試行の数は比べない。(b) 手順6の(a)、(b)、(c)の題材を PBT のテスト(`Draw` を受け取る)にした版で、`ptest fuzz` が終了コード 2、`kind` `"process"` で止まる(`ptest fuzz` は `Draw` を受け取るテストだけを選ぶ)。RED を見てから実装する。
実装者に任せること: 試行の中で集める関数の呼び方。
止めて戻す条件: なし。

## 手順8 — `ptest mutate` で、別のプロセスでも mutant を有効にする

目的: 子の中のテストが付けた値で、別のプロセスに有効な mutant と実行時間の上限を伝え、演算子と実行回数を記録に足し、記録が返ってこないときとプロセスが1つのサーバーを仕様のとおりに扱う。仕様: [ptest mutate](../spec/processes.md#ptest-mutate)、[記録が返ってこないとき](../spec/processes.md#記録が返ってこないとき)、[計装の食い違い](../spec/processes.md#計装の食い違い)、[サーバーの起動](../spec/processes.md#サーバーの起動)(交互の実行)、[役割](../spec/extension.md#役割)、[別のプロセスでの動き](../spec/extension.md#別のプロセスでの動き)、[実行の中止](../spec/mutation.md#実行の中止)、[計装](../spec/mutation.md#計装)、[通過記録を取る実行](../spec/mutation.md#通過記録を取る実行)、[mutant の実行](../spec/mutation.md#mutant-の実行)、[mutant なしでの実行](../spec/mutation.md#mutant-なしでの実行)、[子の中で演算子を実行しなかったテスト](../spec/mutation.md#子の中で演算子を実行しなかったテスト)、[タイムアウト](../spec/mutation.md#タイムアウト)、変更の合意の [mutate](../changes/xproc-coverage.md#mutate)、[mutate のプロセスの数](../changes/xproc-coverage.md#mutate-のプロセスの数)、[記録が返ってこないとき](../changes/xproc-coverage.md#記録が返ってこないとき)(mutate)、[計装の食い違い](../changes/xproc-coverage.md#計装の食い違い)(mutate)、決定(128行)〜決定(130行)、決定(132行)〜決定(136行)、決定(142行)、決定(153行)。

- `php_args()` と `process_headers()` の値に、子で有効な mutant と、そのテストの上限時間(秒に切り上げ、1 秒以上)を入れる。子へは、本体が fork の指示でテストごとの上限時間を渡す。子プロセスへは `php_args()` の値の中で伝え、環境変数を使わない(決定(142行))。
- 別のプロセスの拡張は、mutate の対応表のとき、値の mutant をそのリクエスト(またはプロセス)の間だけ有効にし、php の実行時間の上限を掛け、実行した演算子と有効な mutant の演算子の実行回数を書き出しに入れる。値の無いリクエストでは mutant を無しにする。
- ワーカーは、集めた演算子と回数を、手順3で足したメソッドで自分の記録に足す。これで、通過記録を取る実行の演算子の記録(mutant のテストの決め方、`tests_not_reaching`)と、子の中の実行回数に入る。
- 通過記録を取る実行: ワーカーは、テストごとに、書き出しの来た名前と、そのプロセスの数と、その名前の書き出しにあった演算子を本体に渡す。本体は、通過記録を取る実行が終わった後、mutant を始める前に、対象の mutant の演算子を実行したサーバーでプロセスの数が 2 未満のものがあれば、mutant を1件も実行せずに `"process"` で止める(集計を出さない)。返ってこない記録と食い違いは、そこで `"process"` で止める。
- mutant の実行: 子のワーカーは、返ってこない ID を、異常終了(`crash`)の失敗として返す(本体が見分けられる印を付ける)。本体は、今の「子の中で失敗したら mutant なしで実行」の流れ(`mutate.rs` 760〜790行付近)に乗せる。mutant なしの実行で記録が返り、テストが成功したら killed(`killed_kind` `crash`)。mutant なしでも返ってこなければ、`"process"` で止め、その mutant を killed にも survived にもしない。食い違いは、どちらの実行でも止める。止めたときは集計を出さず、それまでに出した mutant の行は取り消さない(決定(136行))。

- `cli-server` の演算子のハンドラは仮9のとおり、初めて mutate の対応表を読んだときに入れる。

前提: 手順7。
変えてよい: `ext/ptest.c`、`php/src/`、`crates/ptest-runner/src/mutate.rs` と `mutate/`、`crates/ptest-runner/src/worker/fork.rs`、`crates/ptest-runner/src/protocol*`、`crates/ptest/src/mutation.rs`、テスト。
完了の条件: 変更の合意の [mutate](../changes/xproc-coverage.md#mutate) と [mutate のプロセスの数](../changes/xproc-coverage.md#mutate-のプロセスの数) の成功条件、[記録が返ってこないとき](../changes/xproc-coverage.md#記録が返ってこないとき) と [計装の食い違い](../changes/xproc-coverage.md#計装の食い違い) の mutate についての成功条件が成り立ち、反例が起きない。
示し方: テスト — `crates/ptest/tests/mutate/processes.rs`(`mutate/main.rs` に登録)に次を書く。(a) テストが互いに状態を残さない題材(static な状態もキャッシュも持たない)で、同じ mutant の集まりを、同じプロセスで呼ぶ版、子プロセス越しの版、`php -S` 越しの版(`PHP_CLI_SERVER_WORKERS` 2 以上)の3つのプロジェクトで `ptest mutate` を実行し、killed、survived、`no_tests` の件数と、どの mutant がどれになったかが3つで同じ。題材には止まらなくなる mutant を含め、`php -S` 越しの版でもそれが killed(`timeout`)になる。(b) 同じ `php -S` を起動したまま、`ptest run --coverage`、`ptest mutate`、`ptest run --coverage` の順に実行すると、後の `--coverage` の割合と保存したカバレッジが、起動し直したサーバーでの結果と同じで、`ptest mutate` の判定が(a)の `php -S` 越しの版と同じ([サーバーの起動](../spec/processes.md#サーバーの起動) の交互の実行、決定(130行))。(c) プロセス1つ(`PHP_CLI_SERVER_WORKERS` なし)の `php -S` で、mutant を作る演算子のあるコードをサーバーで実行するテストでは、`ptest mutate` が mutant を1件も実行せずに終了コード 2、`kind` `"process"` で止まり、集計が出ない。サーバーで実行するコードに対象の mutant が無い(パスの絞り込みで外す、または演算子の無いコードだけを実行する)テストでは、止まらず集計が出る。(d) mutant の実行の途中で、テストがサーバーに自分を止めさせるリクエストを送り、サーバーが止まったままになると、`ptest mutate` が集計を出さずに終了コード 2、`kind` `"process"` で止まる。(e) mutant が有効なときだけそのリクエストのプロセスを終わらせるコードを、プロセス2つ以上のサーバーで動かすと、その mutant は killed(`crash`)になり、`ptest mutate` は最後まで実行して集計を出す。プロセスを終わらせるには、プロセスを強制的に終わらせる(`posix_kill(getmypid(), SIGKILL)` など)。`cli-server` の `exit()` はリクエストの終わりの処理を通るので書き出しが残り、記録が返ってこない場合にならないことを、先に確かめておく。(f) 手順6の(a)、(b)、(c)の題材を、サーバーか子プロセスで実行するコードに対象の mutant が1つ以上ある形にした版で、`ptest mutate` が終了コード 2、`kind` `"process"` で止まる。(g) 同じサーバーのプロセス(`PHP_CLI_SERVER_WORKERS` なしのプロセス1つのサーバーを、この確かめのためだけに検査のコードから直接使う)に、mutant の値を付けたリクエストを送った後、値を付けないリクエストを送ると、後のリクエストは元の演算子で計算する(決定(128行)、変更の合意の [mutate](../changes/xproc-coverage.md#mutate) の反例)。(h) サーバーの中でだけ演算子を実行するテストの mutant で、そのテストが行を通るが演算子を実行しない場合と実行する場合が、同じプロセスで呼ぶ版と同じく `tests_not_reaching` と mutant のテストの決め方に表れる(変更の合意の [mutate](../changes/xproc-coverage.md#mutate) の成功条件)。RED を見てから実装する。
加えて、計測(テストではない): (a)の `php -S` 越しの版で、止まらなくなる mutant を含むときの `ptest mutate` の全体の時間を、実行時間の上限を掛ける前と後で、それぞれ 5 回測り、最小値を、この手順のコミットのメッセージに書く(決定(129行)が「実装で確かめる」とした見込み)。
実装者に任せること: 値の中での mutant と上限時間の表し方、本体へ渡すプロセスの数と演算子の形、返ってこない ID の印の形。
止めて戻す条件: 1つのサーバーで、カバレッジの対応表と mutate の対応表を読み直しで切り替えると、(b)が通らないとき(決定(130行)の前提が崩れる)。仮9 のとおり読み直しのときにハンドラを入れても、mutant のあるファイルで働かないとき。`php_args()` の値だけで子プロセスに mutant を伝えると、`docker compose exec` 越しに届かない形しか作れないとき(決定(142行))。

## 手順9 — コンテナの中のパスで動く php の記録を、ホストのパスで入れる

目的: `paths` の対応で、そのコンテナ用の対応表の元のファイルのパスを書き換え、対応に当たらないファイルを外し、名前付きの `php_args()` で動かした php の記録をホストのパスで入れる。仕様: [パスの対応](../spec/processes.md#パスの対応)、[テストが付ける値](../spec/processes.md#テストが付ける値)(名前付き)、[containers](../spec/config.md#containers)、変更の合意の [コンテナの中の1回だけの CLI](../changes/xproc-coverage.md#コンテナの中の1回だけの-cli)、決定(138行)、決定(157行)、決定(162行)。

- 手順2で置く対応表のうち、`paths` のある名前では、元のファイルの実体のパスを、最も長く一致する `paths` の対応で書き換え、どれにも当たらないファイルを外す。当たるファイルが無くても空の対応表を置く。
- 記録はキーなので、本体がワーカーから受け取る記録は、ホストのパスのキーの対応表(`KeyMap`)でそのまま読める。出力と保存にコンテナの中のパスが出ないことを確かめる。

前提: 手順8(手順3の後ならよいが、手順2の書き方を変えるので、他の手順と同時に進めない)。
変えてよい: `crates/ptest-runner/src/`(手順2のモジュール)、テスト。
完了の条件: 変更の合意の [コンテナの中の1回だけの CLI](../changes/xproc-coverage.md#コンテナの中の1回だけの-cli) の成功条件のうち、Docker を使わずに確かめられるものが成り立ち、反例が起きない。
示し方: テスト — `crates/ptest/tests/processes.rs`(または `processes_cases/containers.rs`)に、変更の合意の [コンテナの中の1回だけの CLI](../changes/xproc-coverage.md#コンテナの中の1回だけの-cli) の検証の形で書く。`sources` を同じマシンの別のディレクトリに実体ごと写し(シンボリックリンクにしない)、`paths` にその対応を、`share` にプロジェクトの `.ptest/share` の絶対パスを書き、写した側のファイルを `php_args('<名前>')` の値を付けた php で実行するテストで、(a) 通った行がホストのパスでそのテストのカバレッジに入り、`ptest coverage` の出力、JSONL、保存したカバレッジのどこにも写した側のパスが出ない。(b) `paths` の対応に当たらないファイル(写した側にだけあるファイルと、対応から外したディレクトリのファイル)は差し替えられない(その行は記録に入らない)。(c) `paths` に当たるファイルが1つも無い名前でも、値を付けたプロセスの書き出しが返り、エラーにならない。RED を見てから実装する。
実装者に任せること: 対応の当て方の実装。
止めて戻す条件: なし。

## 手順10 — `--affected` の注意と `--help` の文を直す

目的: 追えないものを「値を付けずに動かした別のプロセスのコード」と「常駐の CLI ワーカーで動くコード」として示す。仕様: [出力](../spec/affected.md#出力)、[テストの選び方](../spec/affected.md#テストの選び方)、[ptest --help](../spec/test-run.md#ptest---help)、変更の合意の [--affected の注意と --help](../changes/xproc-coverage.md#--affected-の注意と---help)。

- 注意を出す条件、`unreached`、選び方、終了コードは変えない。文面は仕様の例を目安にし、固定しない。

前提: 手順1(他の手順と独立。動きを変えないので、いつでもよい)。
変えてよい: `crates/ptest/src/affected.rs`、`crates/ptest/src/args.rs`、テスト。
完了の条件: `--help` の出力と `--affected` の注意の文が、2つの関数と常駐の CLI ワーカーを示す。
示し方: テスト — `crates/ptest/tests/cli.rs`(または今 `--help` を確かめているテスト)で、`ptest --help` の出力に `php_args()` と `process_headers()` の名前が含まれること。値を付けずに起動した子プロセスでだけ動く関数を変えた `--affected` の注意に、関数の名前が出ること(`crates/ptest/tests/affected_cases/unreached.rs` の今のテストのまま通ること)。RED を見てから実装する。
実装者に任せること: 文面。
止めて戻す条件: なし。

## 手順11 — 用語集と2つのスキルを直す

目的: 用語集に2つの用語を足し、使い方のスキルと入れるスキルに、別のプロセスのつなぎ方と入れ方を書く。仕様: [CONTEXT.md](../../CONTEXT.md)、[別のプロセスのカバレッジ](../spec/processes.md) の冒頭、[扱う範囲](../spec/usage-skill.md#扱う範囲)、[入れるスキル](../spec/install.md#入れるスキル)、変更の合意の [用語集](../changes/xproc-coverage.md#用語集)、[使い方のスキル](../changes/xproc-coverage.md#使い方のスキル)、[入れるスキル](../changes/xproc-coverage.md#入れるスキル)、[入れるスキルで変えてよいもの](../changes/xproc-coverage.md#入れるスキルで変えてよいもの)、決定(127行)、決定(138行)、決定(152行)、決定(157行)、決定(159行)。

- `CONTEXT.md` に「別のプロセス」と「計装する実行」を、[別のプロセスのカバレッジ](../spec/processes.md) の冒頭と同じ範囲で足す。
- `.agents/skills/ptest/`: 本文の `--affected` の注意(`SKILL.md` 13〜30行付近)と `references/running.md` の `--affected` の結果の古い説明を直し、変更の合意の [使い方のスキル](../changes/xproc-coverage.md#使い方のスキル) の成功条件の項目を、本文と、場面ごとのファイル(`references/writing.md` か新しいファイル)に分けて書く。出力の例は、変えた後のビルド(`cargo build --release -p ptest`)で取り直す。
- `.agents/skills/ptest-install/`: コンテナのイメージの php で拡張をビルドして `.ptest/share/ptest.so` に置く手順(`build-ext.Dockerfile` の形を使えるか確かめる)、`[[containers]]` の書き方、サーバーの起動の仕方(`.ptest/share` のマウントと `-d extension=… -d ptest.share=…`)、コンテナの中のユーザーが `.ptest/share/<名前>/` に書き込めるようにする手当て(仮2により、ディレクトリは実行をまたいで残る)を、利用者に示してから変える手順として書く。「守ること」(11〜22行)の、変えてよいファイルの決まりを、変更の合意の [入れるスキルで変えてよいもの](../changes/xproc-coverage.md#入れるスキルで変えてよいもの) のとおりに直す。

前提: 手順10。
変えてよい: `CONTEXT.md`、`.agents/skills/ptest/`、`.agents/skills/ptest-install/`。
完了の条件: 3つのファイル群が変更の合意の4つの見出しの成功条件を満たし、反例を含まない。
示し方: 外部 — 人が読んで確かめる(変更の合意が人の確認と決めている)。実装者は、各見出しの成功条件と反例を1つずつ、どのファイルのどこで満たしたかを、作業の報告に並べる。
実装者に任せること: 文の構成、場面ごとのファイルの分け方。
止めて戻す条件: なし。

## 手順12 — 仕上げの確認と、人が行う確認の準備

目的: 全体が通ることを確かめ、人が行う確認(Docker の中のサーバーと CLI、あるプロジェクトの写し、スキルのビルドの手順)の手順を書き出す。仕様: 変更の合意の [コンテナの中の1回だけの CLI](../changes/xproc-coverage.md#コンテナの中の1回だけの-cli)、[php -S のサーバー](../changes/xproc-coverage.md#php--s-のサーバー)、[サーバーの読み直し](../changes/xproc-coverage.md#サーバーの読み直し)、[mutate](../changes/xproc-coverage.md#mutate)、[入れるスキル](../changes/xproc-coverage.md#入れるスキル) の検証のうち、人が行うもの。

前提: 手順1〜11。
変えてよい: なし(見つけた不具合は、その手順の範囲で直す)。
完了の条件: 下の「テストのコマンド」が全て通る。人が行う確認の手順が、作業の報告にある。
示し方: 確認 — 下の「テストのコマンド」を順に実行する。外部 — 人が行う確認として、次を作業の報告に書く(実装者は実行しない。Docker の操作とネットワークは人が行う): あるプロジェクトの写しで、`ptest-install` の手順どおりにコンテナのイメージの php で拡張をビルドして `.ptest/share/ptest.so` に置き、`[[containers]]` を書き、`docker compose` のサーバーを `-d extension=… -d ptest.share=…` で起動して、(1) `ptest run --coverage` の割合と `--affected` の選び方が値を付けたテストで変わること、(2) `docker compose exec … php -r` を `php_args('<名前>')` で動かしたテストの行が入ること、(3) サーバーを起動したままソースを変えた後の割合が起動し直した場合と同じこと、(4) `ptest mutate` の判定が同じプロセスで呼ぶ場合と同じこと、(5) ネットワークなしのイメージの中でビルドできること。
実装者に任せること: なし。
止めて戻す条件: なし。

## 確かめ方の対応

| 仕様の見出し | 手順 |
|---|---|
| 変更の合意 [子プロセス](../changes/xproc-coverage.md#子プロセス) | 3 |
| 変更の合意 [コンテナの中の1回だけの CLI](../changes/xproc-coverage.md#コンテナの中の1回だけの-cli) | 1(`name` の重なり)、3(知らない名前)、9、12(人) |
| 変更の合意 [php -S のサーバー](../changes/xproc-coverage.md#php--s-のサーバー) | 4、12(人) |
| 変更の合意 [サーバーの読み直し](../changes/xproc-coverage.md#サーバーの読み直し) | 5、12(人) |
| 変更の合意 [計装の食い違い](../changes/xproc-coverage.md#計装の食い違い) | 6(run)、7(fuzz)、8(mutate) |
| 変更の合意 [mutate](../changes/xproc-coverage.md#mutate) | 8、12(人) |
| 変更の合意 [mutate のプロセスの数](../changes/xproc-coverage.md#mutate-のプロセスの数) | 8 |
| 変更の合意 [記録が返ってこないとき](../changes/xproc-coverage.md#記録が返ってこないとき) | 6(1、2、4、5 の run)、7(1、2 の fuzz)、8(1、2 の mutate、3、3b) |
| 変更の合意 [fuzz](../changes/xproc-coverage.md#fuzz) | 7 |
| 変更の合意 [--affected の注意と --help](../changes/xproc-coverage.md#--affected-の注意と---help) | 10 |
| 変更の合意 [同時の実行](../changes/xproc-coverage.md#同時の実行) | 2 |
| 変更の合意 [計装しない実行](../changes/xproc-coverage.md#計装しない実行) | 2(`.ptest/share/`)、3(関数の戻り値) |
| 変更の合意 [対応表の無い拡張](../changes/xproc-coverage.md#対応表の無い拡張) | 4 |
| 変更の合意 [入れるスキル](../changes/xproc-coverage.md#入れるスキル)、[入れるスキルで変えてよいもの](../changes/xproc-coverage.md#入れるスキルで変えてよいもの)、[用語集](../changes/xproc-coverage.md#用語集)、[使い方のスキル](../changes/xproc-coverage.md#使い方のスキル) | 11(人)、12(人) |
| [containers](../spec/config.md#containers) | 1 |
| [ptest が作るファイル](../spec/config.md#ptest-が作るファイル) | 2 |
| [テストが付ける値](../spec/processes.md#テストが付ける値) | 3、6、9 |
| [サーバーの起動](../spec/processes.md#サーバーの起動) | 4、5、8 |
| [パスの対応](../spec/processes.md#パスの対応) | 9 |
| [記録の振り分け](../spec/processes.md#記録の振り分け) | 3、4、6、7 |
| [計装の食い違い](../spec/processes.md#計装の食い違い) | 6、7、8 |
| [記録が返ってこないとき](../spec/processes.md#記録が返ってこないとき) | 6、7、8 |
| [ptest mutate](../spec/processes.md#ptest-mutate) | 8 |
| [ptest fuzz](../spec/processes.md#ptest-fuzz) | 7 |
| [計装しない実行](../spec/processes.md#計装しない実行) | 2、3、4 |
| [別のプロセスでの動き](../spec/extension.md#別のプロセスでの動き) | 3、4、5、8 |
| [保存](../spec/coverage.md#保存) | 3、6 |
| [テストの選び方](../spec/affected.md#テストの選び方)、[出力](../spec/affected.md#出力) | 3、10 |
| [実行前のエラー](../spec/test-run.md#実行前のエラー)、[error の行](../spec/output.md#error-の行) | 1、2、6 |
| [実行の中止](../spec/test-run.md#実行の中止) | 6、7 |
| [ptest --help](../spec/test-run.md#ptest---help) | 10 |
| [実行の中止](../spec/mutation.md#実行の中止)(mutation)、[mutant なしでの実行](../spec/mutation.md#mutant-なしでの実行)、[タイムアウト](../spec/mutation.md#タイムアウト) | 8 |
| [入力の探索と保存](../spec/fuzz.md#入力の探索と保存) | 7 |
| [別のプロセスに渡す値](../spec/test-writing.md#別のプロセスに渡す値) | 3 |

確かめるテストの無い条件(人が確かめるか、検査を足す):

- 有効な mutant のあるリクエストと、`php_args()` で起動したプロセスに掛ける実行時間の上限(秒に切り上げ、1 秒以上)が実際に効くこと([ptest mutate](../spec/processes.md#ptest-mutate) の3つ目の項目、決定(153行))。手順8の(a)は、本体の上限で子を止めた結果(`timeout`)を見るので、サーバーの側の上限を確かめない。人は、プロセス2つのサーバーで止まらなくなる mutant を実行した後、そのサーバーのプロセスの CPU 時間が上限の後に増えなくなることを `ps` で確かめられる。
- 上限を掛けると、止まらなくなる mutant を含む実行の時間が短くなるという見込み(決定(129行))。手順8の計測で数を出すが、合否の基準は承認された文書に無い。
- php-fpm、php-cgi など `php -S` 以外の実行方法で拡張が何もしないこと([使えないとき](../spec/extension.md#使えないとき) の表の後の段落)。この環境で php-cgi を使えるなら、人が `php-cgi -d extension=… -d ptest.share=…` で起動して、書き出しが無いことを確かめられる。
- テストが終わって集めた後に書き終えた記録が、どのテストにも入らないこと(決定(144行))。ID が実行の中で重ならない作りから従うが、直接のテストは無い。

## 実装者に任せること

- 型、関数、ファイル、設定(`ptest.share` を除く)、ヘッダーの名前。
- 「本体と別のプロセスの間で決めておくこと」の性質を守る範囲での、対応表、書き出し、やり取りの形。
- 製品のテストを `crates/ptest/tests/processes.rs` 1つにまとめるか、`processes_cases/` に分けるか。

## 止める条件

各手順の「止めて戻す条件」に加えて、次の場合は実装を止めて戻す。

- 承認済みの文書(変更の合意、仕様)と食い違う作りしかできないと分かったとき(変更の合意に戻す)。
- この計画の手順の前提(「本体と別のプロセスの間で決めておくこと」、手順の順番)が崩れたとき(計画に戻す)。
- テストのために Docker やネットワークが要ると分かったとき(製品のテストは Docker を使わない)。

## テストのコマンド

リポジトリのルート(このワークツリー)で、次を順に実行する。拡張のビルドに `php-config` が要る。この環境では `PATH` に無いので、環境変数で渡す。

```sh
export PTEST_PHP_CONFIG=/nix/store/4na235r8xkv3pcg8n60750hi463dvh9i-php-8.5.13-dev/bin/php-config
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p ptest
XDEBUG_MODE=off cargo test --workspace
```

手順の途中では、`cargo test -p ptest --test processes` のように、その手順のテストのファイルだけを先に実行してよい。手順の終わりには、全てを実行する。

## 範囲の外

- 変更の合意の [作るものと作らないもの](../changes/xproc-coverage.md#作るものと作らないもの) の「作らない」の全て(常駐の CLI ワーカー、同じプロセスで呼ぶことの強制、拡張の設定の自動の引き継ぎ、本体によるサーバーの起動と停止、呼んだのに送らなかったテストを誤ったエラーにしない仕組み)。
- 製品のテストでの Docker の使用(手順12の人の確認だけで使う)。
- 仕様、変更の合意の変更。
