# 設定

ptest の設定と、ptest がプロジェクトの中に作るファイルの仕様。

用語は [CONTEXT.md](../../CONTEXT.md) に定義がある。

## 設定の置き場所

設定は、読み手で2つに分ける。

- 本体(Rust)が使う値は、静的な設定ファイル `ptest.toml` に書く。本体は、php を起動する前にこれを読む。
- php 側で必要な準備は、[準備ファイル](#準備ファイル)に PHP で書く。php ワーカーが起動時に読み込む。

## 設定ファイル

設定ファイルは、プロジェクトのルートの `ptest.toml` である。形式は TOML。

- 設定ファイルが無ければ、全ての項目が既定値で動く。
- 設定ファイルに書いた項目だけが、既定値を上書きする。
- 知らない項目や、型の違う値があれば、[実行前のエラー](test-run.md#実行前のエラー)になる。`workers`、`timeout`、`pbt_runs`、`record_wait` が 1 未満の場合も同じである。

### 設定の項目

ブラウザテストを使う場合は [設定表 `[browser]`](browser.md#設定) を追加する。

| 項目 | 型 | 既定値 | 内容 |
|---|---|---|---|
| `tests` | 文字列の配列 | `["tests"]` | テストのディレクトリ |
| `sources` | 文字列の配列 | `["src"]` | [カバレッジ](coverage.md)、[mutation](mutation.md)、[fuzz](fuzz.md) で計装の対象にするディレクトリ。テストのディレクトリとの[名前の重複](test-run.md#実行前のエラー)の検査にも使う |
| `sources_exclude` | 文字列の配列 | `[]` | `sources` の中で、[計装の対象](coverage.md#計装の対象)から外すファイルとディレクトリ。書式は [`affected_watch`](affected.md#見張るファイル) と同じで、ワイルドカードを使える |
| `php` | 文字列 | `"php"` | php ワーカーの起動に使うコマンド |
| `bootstrap` | 文字列 | `"vendor/autoload.php"` | [準備ファイル](#準備ファイル) |
| `extension` | 文字列 | なし | 計装済みコードを実行するときにワーカーに読み込ませる [ptest の拡張](extension.md#入れ方)のファイル。書かなければ、[`ptest setup`](install.md#ptest-setup) が置いた既定の置き場所のものを使う |
| `workers` | 整数 | CPU のコア数 | php ワーカーの数 |
| `isolate_files` | 真偽値 | `false` | [テストファイルごとに php ワーカーを分ける](test-run.md#テストファイルごとのプロセス)かどうか |
| `timeout` | 整数 | `60` | テスト1件の上限時間(秒)。準備ファイルの読み込み、テストファイルの読み込み、`#[CasesFrom]` の関数にも使う([異常時の動き](test-run.md#異常時の動き)) |
| `record_wait` | 整数 | `1` | [別のプロセス](processes.md)の記録が書き出されるのを、テストの終わりに待つ時間の上限(秒)。[記録が返ってこないとき](processes.md#記録が返ってこないとき)にある |
| `pbt_runs` | 整数 | `100` | [PBT のテスト](pbt.md#書き方)1件で試す試行の数。`#[Runs]` を付けたテストでは使わない |
| `fail_on_warning` | 真偽値 | `true` | [warning と notice でテストを失敗にする](test-writing.md#warning-と-notice)かどうか |
| `mutate_conditions` | 真偽値 | `true` | `ptest mutate` で[条件の mutant](mutation.md#条件の-mutant)を作るかどうか |
| `affected_watch` | 文字列の配列 | `[]` | [影響のあるテストの実行](affected.md#見張るファイル)で、変わったら全件を実行するファイルとディレクトリ。ワイルドカードを使える |
| `containers` | 表の配列 | なし | [別のプロセス](processes.md)のうち、コンテナの中の php と常駐のサーバー。[containers](#containers) にある |
| `spin` | 文字列 | `"auto"` | 本体と php ワーカーが返事を待つとき、眠る前に最大 100 マイクロ秒スピン待ちするかどうか。`"on"` はスピン待ちし、`"off"` はすぐ眠る。`"auto"` は、実際に起動するワーカーの数(`isolate_files` が `true` のときは[テストファイルごとのプロセス](test-run.md#テストファイルごとのプロセス)の数え方)の 2 倍が CPU のコア数以下ならスピン待ちする |

- パスは、プロジェクトのルートからの相対パスで書く。
- `tests` に指定したディレクトリが無ければ、実行前のエラーになる。
- `sources` に指定したディレクトリが無い場合は、`--coverage` か `--affected` を付けたとき、`ptest mutate`、`ptest fuzz` で実行前のエラーになる。
- `sources_exclude` に、`sources` の外のパスや、当たるファイルの無いパスを書いても、エラーにしない。
- `spin` に `"auto"`、`"on"`、`"off"` 以外を書くと、実行前のエラーになる。
- `spin` は速さだけを変え、テストの結果は変えない。スピン待ちすると、中身の小さいテストが多いときに速くなる。CPU のコアがワーカーの数に対して足りないと、スピン待ちするプロセスが他のプロセスの CPU を奪い、遅くなる。起動するワーカーの数は、テストファイルが少なければ `workers` より少なく、`"auto"` はその数で、実行ごとに1回決める。
- `extension` に指定したファイルが無い場合は、[拡張を読み込ませる実行](extension.md#読み込ませる条件)でだけ実行前のエラーになる。利用者の php の設定で拡張が既に読み込まれていれば、`extension` は使わない。
- `bootstrap` を設定ファイルに書いていて、そのファイルが無ければ、実行前のエラーになる。書いておらず、既定値の `vendor/autoload.php` が無い場合は、準備ファイルなしで動く。

```toml
tests = ["tests"]
sources = ["src"]
php = "php"
bootstrap = "tests/bootstrap.php"
workers = 8
timeout = 30
```

### containers

`[[containers]]` は、テストがつなぐ[別のプロセス](processes.md)のうち、コンテナの中で動く php と、常駐のサーバー(同じマシンのものを含む)を、1つにつき1つ書く。

```toml
[[containers]]
name = "api"
share = "/ptest"
paths = { "src" = "/app/src" }
```

| 項目 | 型 | 既定値 | 内容 |
|---|---|---|---|
| `name` | 文字列 | なし(必須) | 名前。`\Ptest\php_args()` に渡す名前と、`.ptest/share/` の下のディレクトリの名前に使う |
| `share` | 文字列 | なし(必須) | プロジェクトの `.ptest/share/` が、そのプロセスから見えるパス。絶対パスで書く。同じマシンのプロセスでは、プロジェクトのルートからの相対パスでも書ける |
| `paths` | 表 | `{}` | ホストのパス(プロジェクトのルートからの相対パス)から、そのプロセスの中のパス(絶対パス)への対応。書かなければ書き換えない([パスの対応](processes.md#パスの対応)) |

- `name` が無い、`share` が無い、`name` が重なる、`name` にディレクトリの名前として使えない文字(`/` など)がある、`name` が予約した名前 `_local`(同じマシンの子プロセスの書き出しに使う)である場合は、実行前のエラーになる。

確認: 設定ファイルの無いプロジェクトで、`tests/` にテストがあれば、`ptest run` はそれを実行する。
反例: `ptest.toml` に `test = ["tests"]`(項目名の誤り)と書いたとき、黙って既定値で動いてはならない。

## 準備ファイル

準備ファイルは、php ワーカーが起動時に1回読み込む PHP のファイルである。

- オートローダーの読み込み、エラーの扱いの設定、ワーカーごとの DB の用意など、ワーカーごとに1回で足りる準備を書く。
- [`#[Isolated]`](test-run.md#テスト間の状態) のテスト用のプロセスと、[作り直したワーカー](test-run.md#異常時の動き)でも、起動時に読み込む。
- 設定の [`isolate_files`](test-run.md#テストファイルごとのプロセス) が `true` のときは、テストファイルごとに起動する php ワーカーのそれぞれで読み込む。
- 準備ファイルの中では、`PTEST_WORKER` を読める。
- 準備ファイルの読み込みに失敗したら、[実行全体を中止](test-run.md#実行の中止)する。

テストごとに実行する処理を、準備ファイルで登録する仕組みは無い([前準備](test-writing.md#前準備)はテストファイルに書く)。

## PHP 側のライブラリ

ptest の PHP 側のライブラリ(属性のクラス、検証の関数、php ワーカー)は、本体のバイナリに埋め込まれている。

- 本体は、実行時にライブラリを [`.ptest/`](#ptest-が作るファイル) の下に書き出し、php ワーカーはそこから読み込む。
- プロジェクトの composer に、ptest のパッケージを足す必要は無い。
- 書き出されるライブラリは、常に実行中の本体と同じバージョンのものである。
- 本体は、ライブラリを使う実行のたびに(ライブラリのディレクトリが既にあって書き出しを省いたときも)、`.ptest/lib/current` を、そのディレクトリへの相対パスのシンボリックリンクにする。`current` がシンボリックリンクでないもの(利用者が置いたファイルやディレクトリ)なら触らない。リンクを作れなくても、実行は続ける。利用者が PHPStan や IDE に `Ptest\` の関数と属性を見せるための、本体のバージョンで変わらないパスである([PHPStan と IDE](install.md#phpstan-と-ide))。php ワーカーは、このリンクを通さずにライブラリを読み込む。バージョンの違う本体を同じプロジェクトで交互に実行すると、リンクの先は最後に実行した本体のものになる。

確認: composer に ptest のパッケージが無いプロジェクトで、`use Ptest\Test;` と `Ptest\assert_eq()` を使うテストが実行できる。
反例: 古いバージョンの本体が書き出したライブラリが `.ptest/` に残っていても、新しい本体はそれを使ってはならない。

## ptest が作るファイル

ptest が作るファイルは、この節の終わりに挙げる例外を除いて、プロジェクトのルートの `.ptest/` の下に置く。

- 置くのは、PHP 側のライブラリ、[`ptest setup`](install.md#ptest-setup) がビルドした拡張、計装済みコードとその対応表、カバレッジ、[`ptest mutate` の結果](dashboard.md#ptest-mutate-の結果の保存)、キャッシュ、[PBT の失敗した seed](pbt.md#seed-の保存と再現) である。
- `.ptest/` を削除しても、次の実行で必要なものは作り直される。ただし、保存した PBT の seed と [fuzz の入力](fuzz.md#入力の探索と保存)は失われ、その失敗は次の実行で見つかるとは限らない。前回失敗したテストの記録と[保存したカバレッジ](coverage.md#保存)も失われ、次の `--affected` は全件を実行する。[保存した `ptest mutate` の結果](dashboard.md#ptest-mutate-の結果の保存)も失われ、ダッシュボードは、`ptest mutate` を実行し直すまで mutant を出さない。[`ptest setup`](install.md#ptest-setup) が置いた拡張(既定の置き場所のものと、`.ptest/share/ptest.so` に置いたコンテナ用のもの)も失われるので、`ptest setup` をやり直す。
- `.ptest/` の中の構成とファイルの形式は定めない。例外は、CI に持ち込む[保存したカバレッジ](affected.md#ci-への持ち込み)の置き場の `.ptest/coverage/`、利用者がコンテナにマウントする[別のプロセス](processes.md#サーバーの起動)のための `.ptest/share/`、利用者が道具の設定に書く [`.ptest/lib/current`](#php-側のライブラリ)、拡張の[既定の置き場所](extension.md#入れ方)の `.ptest/ext/`、[常駐ブラウザの接続情報](browser.md#常駐)の `.ptest/browser/` である(置き場だけを定め、形式は定めない)。
- `.ptest/share/` の下で計装する実行が作り、消すのは、`[[containers]]` の名前のディレクトリと `_local/` だけである。作るのは計装する実行(`--coverage` か `--affected` を付けた `ptest run`、`ptest mutate`、`ptest fuzz`)の始めで、計装しない実行は `.ptest/share/` に触らない。`.ptest/share/ptest.so`(利用者が [`ptest setup --output`](install.md#ptest-setup) で置くか、自分で置いた、コンテナ用の拡張)には、計装する実行は触らない。
- ptest は `.ptest/` の外にファイルを作らず、プロジェクトのファイルを書き換えない。例外は、`ptest accept` が書く[確認済みの記録](mutation.md#確認済みの記録)のファイルと、[`ptest setup`](install.md#ptest-setup) が作る `ptest.toml` のひな形(`ptest.toml` が無いときだけ)、`ptest setup --output` に指定したファイルである。`.ptest/` をバージョン管理の対象から外すのは、利用者が行う。

## 動かせる範囲

[配ったバイナリ](install.md#本体)と、このリポジトリをビルドして得たバイナリを、次の2つで動かせる。

- リポジトリの `examples/` 以下のサンプルのプロジェクト。unit のテストと、SQLite を使う integration のテストを含む。
- カレントディレクトリにした手元の任意のプロジェクト。

`--coverage`、`--affected`、`ptest mutate`、`ptest fuzz` を使うには、[`ptest setup`](install.md#ptest-setup) を実行して [ptest の拡張](extension.md#入れ方)を置く。

入れ方は[入れ方](install.md)にある。

## リポジトリの構成

リポジトリの直下に Cargo のワークスペースを置く。Rust のコードは `crates/` 以下、PHP 側のライブラリは `php/` 以下、[ptest の拡張](extension.md)のソースは `ext/` 以下、サンプルのプロジェクトは `examples/` 以下に置く。

## 作らないもの

- PHP で組み立てる設定(Configuration オブジェクト)
- 設定ファイルを対話で組み立てるコマンド(ひな形は [`ptest setup`](install.md#ptest-setup) が作る)
- composer のパッケージとしての PHP 側のライブラリの提供

## 見送った案

| 案 | 見送った理由 |
|---|---|
| 設定を PHP の Configuration オブジェクトで書く / 静的なファイルだけにする | 本体が php を起動せずに設定を読めるようにし、php 側の準備は PHP で書けるようにする |
| 設定ファイルが無ければエラーにする | よくある配置なら設定を書かずに動くようにする |
| 設定ファイルを JSON にする | コメントを書けるようにする |
| PHP 側のライブラリの場所を設定で指定する | 本体とライブラリのバージョンが必ず一致するようにする |
| ptest が作るファイルを利用者のキャッシュディレクトリに置く | プロジェクトごとに分かれ、消せば初期状態に戻るようにする |
| `sources` の中に `!` で除外を書く | `affected_watch` は `!` を使えないので、同じ設定ファイルに2種類の書式ができる |
| `sources_exclude` を `ptest mutate` だけに効かせる | 「`sources` の対象から外す」という意味から外れる |
| 除外を、カバレッジや mutation などの機能ごとに書けるようにする | 設定の項目が増える。必要になれば、後から足せる |
| `packages/` に Rust と PHP を並べる | 言語ごとにディレクトリを分ける |

## 任せたこと

| 内容 | 理由 |
|---|---|
| `.ptest/` の中の構成とファイルの形式 | 外から見える動きがこの仕様どおりなら、何でもよい |
| `crates/` の中のクレートの分け方 | 動きに影響しない |
