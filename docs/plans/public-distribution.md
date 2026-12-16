# 公開に向けた配布と入れ方の実装計画

## 目的

利用者が、配られたバイナリを入れて `ptest setup` を実行するだけで拡張を使える状態になり、スキルは `apm install ba0918/ptest` で入り、リリースは手動で起動するワークフローがチェックの後にタグとバイナリを作る。

## 仕様

この計画が根拠にする文書。どの手順も、文書の文を写さずに見出しで参照する。実装する前に、参照された見出しを必ず読むこと。

- 変更の合意 [公開に向けて、配布と入れ方を整える](../changes/public-distribution.md)(承認のコミット `5b0e642`)。範囲は、その[要求](../changes/public-distribution.md#要求)の全ての見出しと、[任せたこと](../changes/public-distribution.md#任せたこと)の `決定:` で始まる全ての行(141〜169行)である。`決定:` の行は承認済みの動きで、要求と同じく実装する。
- [入れ方](../spec/install.md)(ファイル全体)
- [ptest の拡張](../spec/extension.md) の [読み込ませる条件](../spec/extension.md#読み込ませる条件)、[入れ方](../spec/extension.md#入れ方)、[使えないとき](../spec/extension.md#使えないとき)
- [設定](../spec/config.md) の [設定の項目](../spec/config.md#設定の項目)、[PHP 側のライブラリ](../spec/config.md#php-側のライブラリ)、[ptest が作るファイル](../spec/config.md#ptest-が作るファイル)、[動かせる範囲](../spec/config.md#動かせる範囲)
- [別のプロセスのカバレッジ](../spec/processes.md) の [サーバーの起動](../spec/processes.md#サーバーの起動)
- [使い方のスキル](../spec/usage-skill.md) の [扱う範囲](../spec/usage-skill.md#扱う範囲)、[置き場所と入れ方](../spec/usage-skill.md#置き場所と入れ方)
- [リリース](../spec/release.md)(ファイル全体)
- [テストの実行](../spec/test-run.md) の [実行前のエラー](../spec/test-run.md#実行前のエラー)、[ptest --help](../spec/test-run.md#ptest---help)
- [出力](../spec/output.md) の [setup の行](../spec/output.md#setup-の行)、[error の行](../spec/output.md#error-の行)

ワークフローのファイルは、ba0918-ci スキル(`SKILL.md` と `references/github-actions.md`)の規則で書く(`決定:` 166行)。手順14と15の前に読むこと。

## 方針と理由

### 今の実装のどこに足すか

- 拡張を使えるかの確認は `crates/ptest-core/src/extension.rs` にある。`check_with` が、php の設定で読み込み済みか、設定の `extension` のファイル、php の拡張のディレクトリの `ptest` の順に見ている。ここに既定の置き場所を足し、どこから読み込んだかを結果に持たせて、エラーの案内を変える。
- 拡張のバージョンは `ext/php_ptest.h` の `PHP_PTEST_VERSION`(今は `0.4.0`)で、`extension.rs` が `include_str!` で読んでいる。同じ形で `ext/ptest.c` と `ext/php_ptest.h` を本体に埋め込めば、`ptest setup` がビルドするソースになる(`ext/config.m4` は `cc` でのビルドに要らない)。
- PHP 側のライブラリの書き出しは `crates/ptest-runner/src/library.rs` の `export` で、本体のコードから呼ぶのは `crates/ptest-runner/src/run.rs` の1か所である。`.ptest/lib/current` は、この書き出しの後に向ける。
- サブコマンドの読み取りは `crates/ptest/src/args.rs`、振り分けは `crates/ptest/src/main.rs` にある。実行前のエラーの種別は `crates/ptest-core/src/problem.rs` の `ProblemKind`、text 形式のエラーは `crates/ptest/src/output.rs` の `error_text`(行頭が `エラー[種別]:`)である。
- 統合テストは `crates/ptest/tests/` にあり、拡張は `crates/ptest/tests/support/mod.rs` が `cc` と `php-config`(環境変数 `PTEST_PHP_CONFIG` か `PATH`)でビルドしている。php の設定で拡張を読み込んでいる php は `crates/ptest/tests/fixtures/php-with-ptest`、問い合わせに決まった答えを返す php は `crates/ptest-core/tests/fixtures/php/answering` で作っている。
- リポジトリには、ワークフロー、スクリプトのディレクトリ、`README.md`、`CHANGELOG.md`、ライセンスのファイル、`apm.yml` がまだ無い。

### 順番の理由

1. 先に、動きを変えないファイル(`apm.yml`、ライセンス、変更履歴)を置き、バージョンを1つにして一致のテストを通す。後の手順が全て `0.1.0` の上で進む。
2. 次に `ptest setup` の既定の動き(ビルドして置く)を作り、その後で本体が拡張を探す順と案内を変える。既定の置き場所のディレクトリの名前は定めていないので、探す順のテストは `ptest setup` が置いた拡張を使う。そのため `ptest setup` が先である。
3. ビルドできないとき、ひな形、`.ptest/lib/current`、`--output`、拡張が別の所から読み込まれるとき、の順に足す。どれも手順4と5の上に乗る。
4. コンテナと2つの php での1回の確認、スキルの書き直し、README は、`ptest setup` が全て動いてから行う。スキルと README に書くコマンドを、実際に動かして確かめるためである。
5. CI、配るファイルを作るスクリプト、リリースのワークフローは、チェックの対象(バージョンのテストを含む)が揃ってから作る。配るファイルを作るスクリプトは、リリースのワークフローより先に作る。
6. 履歴の調査は最後に行う。作業ブランチのコミットも調べる対象だからである。

### 承認済みの文書の読み方の注意

- `ptest setup` に固有の出力は英語、他のコマンドと共通の実行前のエラー(設定、php、引数、拡張を使えない php)は今の日本語の文のままである(`決定:` 149行)。この計画で文を変える日本語のエラーは、拡張の入れ方を案内している文だけである(手順5)。
- 出力とエラーの文面は、どの文書も定めていない。テストは、合意の確認が挙げたもの(終了コード、`ptest setup` を含むか含まないか、日本語の文字が無いこと、JSONL の `type`、`action`、`kind`)だけを見る。
- 公開するリポジトリなので、コード、コメント、テスト、文書、コミットメッセージに、開発機のパス(ホームディレクトリ、パッケージの置き場の絶対パス)、利用者名、他のプロジェクトの名前を書かない。

### 仕様が決めていないことへの仮の答え

仕様と変更の合意が決めていない判断。根拠の一番強い答えを選んで計画に入れた。人が覆すときの言い方を「覆す条件」に書く。

| 番号 | 選んだ答え | 理由と根拠 | 覆す条件 |
|---|---|---|---|
| 仮1 | php の種類は、`決定:` 143行の5つ(モジュールの API の番号、スレッド対応、デバッグ、CPU、libc)だけで分け、libc は glibc か musl かで分ける。条件を足さない。その結果、5つが同じ php どうし(この開発機の php と `php:8.5-cli` のコンテナの php がそうである)は、同じディレクトリの拡張を使う | 6つ目の条件を足すと `決定:` 143行と食い違う。測った結果、2つの php は API の番号が同じ `20250925`、どちらもスレッド対応でなくデバッグでもない x86_64 の glibc で、開発機の php でビルドした拡張を `php:8.5-cli` の php が読み込め、`php:8.5-cli` の中でビルドした拡張を開発機の php が読み込めた(どちらも `php -d extension=<ファイル> -r 'var_dump(extension_loaded("ptest"));'` が `true`)。合意と[入れ方](../spec/extension.md#入れ方)は、この2つを「種類の違う php」の例に挙げているが、決めた5つの条件では同じ種類になる。成功の条件(どちらの php でも `ptest run --coverage` が動く)は、同じディレクトリを使っても成り立つ | 「手元の php とコンテナの php の拡張は、必ず別のディレクトリに並べる」 |
| 仮2 | 既定の置き場所の拡張が「合う」とは、そのファイルを設定の `php` に読み込ませて、読み込めて、バージョンが本体と同じことである。ソースの内容は比べない | [すること](../spec/install.md#すること)は「この本体とその php に合う」とだけ書く。本体と拡張の対応はバージョンで確かめる約束である([バージョン](../spec/release.md#バージョン))。仮1で同じディレクトリを使う php が、読み込めない拡張を「合う」としないためにも、読み込みで確かめる | 「バージョンが同じでも、ソースの内容が違えば作り直す」 |
| 仮3 | `ptest setup` は、C のコンパイラを `PATH` の `cc`、`php-config` を `PATH` の `php-config` として探す。環境変数での指定と、設定の `php` の隣を探すことはしない | 合意の確認が「`PATH` からコンパイラを外した実行と、`php-config` を外した実行」である。新しい入力(環境変数)を足さない。別の php の `php-config` でビルドした拡張は、置く前の読み込みの確認で止まる(`決定:` 145行) | 「設定の php と同じディレクトリの php-config を先に探す」「環境変数で php-config を指定できるようにする」 |
| 仮4 | `ptest setup` は、設定を `ptest list` と同じ条件で読む。`tests` のディレクトリが無い、書いてある `bootstrap` が無い、は設定の誤りになる。`extension` に書いたファイルが無いことは誤りにしない | [終わり方と出力](../spec/install.md#終わり方と出力)が「設定の誤りは他のコマンドと同じ」と書き、[設定の項目](../spec/config.md#設定の項目)が `tests` の無いことを条件なしで実行前のエラーにしている。`extension` のファイルが無いことは「拡張を読み込ませる実行でだけ」の誤りである(同じ節)。今の区別は `crates/ptest-core/src/config.rs` の `Purpose::Plain` | 「`tests/` がまだ無いプロジェクトでも `ptest setup` は通す」 |
| 仮5 | php の設定で拡張が読み込み済みで、バージョンが同じとき、JSONL の `setup` の行の `extension` は、`path` が `null`、`action` が `"unchanged"` である | [setup の行](../spec/output.md#setup-の行)の `path` は「拡張を置いたファイル」で、この場合は置いたファイルが無い。`"unchanged"` は「合うものがあって何もしなかった」に当たる | 「`path` の項目を省く」「既定の置き場所のパスを書く」 |
| 仮6 | 案内の文(`extension` の指定が優先されること、php の設定で読み込み済みであること)は、text 形式では標準出力に、`--format jsonl` では標準エラー出力に出す | `--format jsonl` の成功の出力は `setup` の行1つである(`決定:` 148行)。案内を標準出力に足すと行が増える | 「JSONL では案内を出さない」「`setup` の行に項目を足して入れる」 |
| 仮7 | `ptest setup` に固有のエラー(種別 `build` と、php の設定で読み込み済みの拡張のバージョンが違うときのエラー)は、text 形式の行頭を `error[種別]:` にする。他のエラーの行頭(`エラー[種別]:`)は変えない | 合意の確認が、コンパイラが無い場合の出力に日本語の文字が無いことを見る。今の行頭は `crates/ptest/src/output.rs` の `error_text` が全てのエラーに付ける `エラー` である | 「行頭は全てのエラーで同じにする」 |
| 仮8 | 拡張を読み込ませる実行で、既定の置き場所の拡張を設定の `php` が読み込めないときは、バージョンが違うときと同じく `ptest setup` の実行を案内する(種別は `extension`) | [使えないとき](../spec/extension.md#使えないとき)は、既定の置き場所の拡張の直し方を `ptest setup` としている。仮2で、読み込めない拡張は `ptest setup` が作り直す | 「読み込めないときは別の案内にする」 |
| 仮9 | `--output` を付けたときも、php の設定で拡張が読み込み済みならビルドしない。バージョンが同じなら何も作らずに終了コード 0、違えば終了コード 2。JSONL の `setup` の行は仮5の形である | `決定:` 151行は `--output` の有無を分けていない。読み込み済みの php で読み込みの確認をすると、同じ拡張を2回読み込んで warning が出る([読み込ませる条件](../spec/extension.md#読み込ませる条件))。[--output](../spec/install.md#--output) の「そのファイルに置く」は、読み込み済みの場合を書いておらず、この場合だけ `決定:` 151行を優先した | 「`--output` のときは、読み込み済みでもビルドして置く」 |
| 仮10 | `ptest.toml` のひな形の説明は英語で書く | ひな形は `ptest setup` に固有の出力である(合意の [ptest setup の出力は英語で、--format に従う](../changes/public-distribution.md#ptest-setup-の出力は英語で--format-に従う)) | 「ひな形の説明は日本語にする」 |
| 仮11 | `.sha256` の中身は、`sha256sum <tar.gz の名前>` の出力の形(64 桁の16進、空白2つ、ディレクトリを含まないファイルの名前、改行)にする | [リリースで配るもの](../spec/release.md#リリースで配るもの)は「`tar.gz` の SHA-256」とだけ書く。この形なら、取得した利用者が `sha256sum -c` で確かめられる。mise がこのファイルを読むかどうかは確かめていない | 「16進の値だけにする」 |
| 仮12 | チェック(ビルド、lint、テスト)は、実行する機械の CPU の musl のターゲット(`x86_64-unknown-linux-musl`、`aarch64-unknown-linux-musl`)で行う。lint は `cargo fmt --all --check` と、warning を失敗にした `cargo clippy --workspace --all-targets` である | [リリースの手順](../spec/release.md#リリースの手順)が「配る全ての対象で実行する」と書く。配るのは musl のバイナリで、glibc 向けにだけ入るコード(`crates/ptest/src/main.rs` の `arena`)がある。x86_64 の開発機で `cargo test --workspace --target x86_64-unknown-linux-musl` が全件通り(ビルドを含めて約2分15秒)、同じターゲットの clippy(`-D warnings`)と `cargo fmt --all --check` も指摘が無かった | 「チェックは glibc のターゲットで行う」「lint に別の道具を足す」 |
| 仮13 | CI は、リポジトリに置く Dockerfile のイメージの中でチェックを実行する。イメージは、ダイジェストで指定した公式の `php:8.5-cli` に、php の pcntl 拡張と Rust のツールチェインを足したものである。php を入れる action は使わない | テストは `pcntl_fork` を使うが、公式の `php:8.5-cli` には pcntl が無い(`docker run --rm php:8.5-cli php -m` に出ない)。`cc`、`php-config`、`php-cgi` はある。イメージなら、ダイジェストで固定でき、同じチェックを開発機の docker で実行できる。`php:8.5-cli` のタグが指す索引(x86_64 と aarch64 を含む)のダイジェストは `docker buildx imagetools inspect php:8.5-cli` で得られる | 「php は setup-php の action で入れる」 |
| 仮14 | チェックは、依存のキャッシュを使わない | リリースのワークフローが同じチェックを呼ぶ([CI](../spec/release.md#ci))。ba0918-ci は、リリースするワークフローでキャッシュを復元しないことを求める | 「CI だけはキャッシュを使う」 |
| 仮15 | リリースのワークフローは、`main` 以外の ref で起動されたら、何も作らずに失敗する | [リリースの手順](../spec/release.md#リリースの手順)は、`main` に入れたコミットを `--ref main` でリリースする手順である。他の ref のコミットにタグを付ける経路を残さない | 「どの ref からでもリリースできるようにする」 |
| 仮16 | GitHub の Release の本文は、そのタグの `CHANGELOG.md` へのリンク1行にする | Release の本文は決めていない。変更履歴を2か所に持たない([変更履歴](../spec/release.md#変更履歴)) | 「本文に、そのバージョンの変更履歴の節を写す」 |
| 仮17 | 履歴の調査の対象は、リポジトリの全ての ref(ブランチ、タグ、リモートの ref)から届く全てのコミットである(`git rev-list --branches --tags --remotes`。`--all` は stash の ref も含むので使わない)。stash と、どの ref からも届かないコミットは対象にしない | 合意は「全てのコミット」と書く。公開されるのは ref から届くコミットである | 「`main` と作業ブランチだけを調べる」「どの ref からも届かないコミットも調べる」 |
| 仮18 | `ptest setup` がエラーで終わるとき(設定の誤り、php が使えない、拡張を使えない php、ビルドできない、読み込み済みの拡張のバージョンが違う)は、`ptest.toml` のひな形も、PHP 側のライブラリと `current` も作らない | 承認済みの文は「拡張を置かない」「何も作らずに」とだけ書く(合意の要求、[拡張が別の所から読み込まれるとき](../spec/install.md#拡張が別の所から読み込まれるとき))。失敗した実行が、プロジェクトにファイルを残さないほうに揃えた | 「ビルドできないときも、ひな形とライブラリは作る」 |
| 仮19 | php の設定で読み込み済みの拡張のバージョンが違うときの `ptest setup` のエラーは、種別を `extension` にする | ビルドを試みていないので `build` ではない。[使えないとき](../spec/extension.md#使えないとき)の「バージョンが違う」と同じ条件である。[実行前のエラー](../spec/test-run.md#実行前のエラー)の表は、この場合の種別を書いていない | 「種別を `build` にする」 |
| 仮20 | 設定の `php` が拡張を使えない php(スレッド対応版、CLI で OPcache が有効、CLI 以外)のときの `ptest setup` のエラーは、他のコマンドと同じ文(今の日本語の文)と種別 `extension` で出す | `決定:` 150行が「他のコマンドと同じ php の確認」と書き、[終わり方と出力](../spec/install.md#終わり方と出力)が実行前のエラーにすると書く。同じエラーを2つの言語で持たない(`決定:` 149行の理由)。今の文は `--coverage` に触れていて、`ptest setup` から出ると不自然である(`crates/ptest-core/src/extension.rs` の `check_with`) | 「`ptest setup` では英語の文にする」 |
| 仮21 | ひな形の `bootstrap` は、値を書いた行(`vendor/autoload.php`)にする。「コメントを外すと既定値と同じ設定」は、`vendor/autoload.php` があるプロジェクトで比べる | [設定の項目](../spec/config.md#設定の項目)の既定値は `vendor/autoload.php` で、合意が値で書けない項目に挙げたのは `workers`、`extension`、`containers` だけである。書いた `bootstrap` のファイルが無いと設定の誤りになる違いは、同じ節が定めている | 「`bootstrap` は名前と説明だけにする」 |
| 仮22 | `CHANGELOG.md` のバージョンの見出しは `## [x.y.z]` で始まる行(後ろに日付などが続いてよい)、未リリースの節の見出しは `## [Unreleased]` にする。一致のテストは、`## ` で始まる行のうち、この2つのどちらの形でもないものがあれば失敗する | 見出しの形は入力の形である。テストが読めない形の見出しを「見出しが無い」と数えると、一致の確認が素通りになる([バージョン](../spec/release.md#バージョン)の「不一致を通してはならない」)。形は Keep a Changelog のものである | 「見出しの形を変える」「未リリースの節の見出しを日本語にする」 |
| 仮23 | `ptest setup` にオプションでない引数(`ptest setup foo`)があれば、引数の誤りにする | [ptest setup](../spec/install.md#ptest-setup) の書式に、パスの引数が無い | 「余分な引数は無視する」 |
| 仮24 | `ptest setup` が、拡張を置く先(既定の置き場所、`--output` のファイルと親のディレクトリ)かビルド用の一時ディレクトリに書けないときは、種別 `build` の英語のエラーにする。`ptest.toml` のひな形を書けないときは、種別 `internal` の英語のエラーにする。PHP 側のライブラリを書き出せないときは、他のコマンドと同じエラー(種別 `internal`、今の文)である。どれも終了コード 2 | 拡張を置けないのは「拡張をビルドできない」の結果と同じである([実行前のエラー](../spec/test-run.md#実行前のエラー))。`internal` は本体が続けられなくなった場合の種別で、ライブラリの書き出しの失敗が今これである(`crates/ptest-runner/src/library.rs` の `ExportError::problem`) | 「書き込みの失敗に別の種別を作る」 |
| 仮25 | php の種類の条件のうち libc が glibc とも musl とも分からないとき(php が `/proc/self/maps` を読めないなど)は、エラーにせず、「分からない」という1つの種類として扱う。置く前と使う前の読み込みの確認は変わらない | 読み込めるかどうかは、種類の名前でなく読み込みの確認が決める(仮2)。分からないことを理由に、ビルドできる環境で止めない | 「libc が分からないときはエラーにする」 |

## 変えてよい範囲

- `Cargo.toml`、`Cargo.lock`、`crates/` 以下(3つの crate の `Cargo.toml`、ソース、テスト、テストの支援コードと fixture)
- `ext/php_ptest.h`(バージョンと、その説明のコメントだけ。`ext/ptest.c` の動きは変えない)
- `.agents/skills/ptest/`、`.agents/skills/ptest-install/`(`build-ext.Dockerfile` の削除を含む)
- 新しく作るもの: `apm.yml`、`.apm/skills/`、`CHANGELOG.md`、`LICENSE-MIT`、`LICENSE-APACHE`、`README.md`、`README.ja.md`、`.github/`(ワークフローと dependabot の設定)、CI のイメージの Dockerfile、スクリプトのディレクトリ
- `.gitignore`(新しく作るものに要る行だけ)

各手順の「変えてよい範囲」が「主に」で始まるときは、挙げたファイルが中心で、この節の範囲の中なら、その手順に要る他のファイル(出力の `crates/ptest/src/output.rs` と `output/`、`main.rs` など)も変えてよい。

`docs/spec/` と `docs/changes/` は変えない。`php/` と `examples/` は変えない(サンプルのプロジェクトでの確認は、リポジトリの外に作った写しで行う)。

## 手順の順番と前提

手順1 → 2 → 3 → … → 16 → 17。手順17は、オーケストレーターか人が行う。各手順は、前の手順が全て終わっていることを前提にする。

- 統合テストは、ptest の実行ファイルを `env!("CARGO_BIN_EXE_ptest")` で呼ぶ。拡張は、支援コードが `target/` の下に自分でビルドする。
- `php-config` が `PATH` に無い開発環境では、今のテストは環境変数 `PTEST_PHP_CONFIG` で `php-config` を受け取る。`ptest setup` のテストは、起動する ptest の `PATH` を組み立てて渡す(仮3)。`PTEST_PHP_CONFIG` があるときは、それを指す `php-config` という名前のリンクを置いたディレクトリを、その `PATH` に足す。手で `ptest setup` を実行する確認でも、同じように `php-config` を `PATH` に足す。
- コミットは、手順ごとに、意味のまとまりで分ける。push と、リポジトリの設定の変更はしない。
- `php:8.5-cli` のコンテナでの確認は、プロジェクトの写しをマウントし、手元の利用者の uid と gid で実行する(ファイルの持ち主を root にしないため)。本体は、`cargo build --release --target x86_64-unknown-linux-musl` でビルドしたバイナリをマウントして使う。

## Step 1 — `apm.yml` と `.apm/skills/` のシンボリックリンク

目的: スキルを、リポジトリの名前だけの指定で apm から入れられるようにする。仕様: [置き場所と入れ方](../spec/usage-skill.md#置き場所と入れ方)、[スキル](../spec/install.md#スキル)、[ライセンス](../spec/release.md#ライセンス)。変更の合意の [スキルを、リポジトリの名前だけの指定で入れられる](../changes/public-distribution.md#スキルをリポジトリの名前だけの指定で入れられる)。

- リポジトリのルートに `apm.yml` を置く。`name` は `ptest`、`version` は `0.1.0`、`license` は `MIT OR Apache-2.0`、他に `description` と `author`(`ba0918`)を書く。
- `.apm/skills/ptest` と `.apm/skills/ptest-install` を、`../../.agents/skills/<名前>` への相対パスのシンボリックリンクとして作り、リンクのままコミットする。
- この形(上の5項目の `apm.yml` と相対パスのリンク)で、apm 0.40.0 がローカルのパスの指定から2つのスキルを配置することは、計画の時点で試して確かめてある。

前提: なし。
変えてよい範囲: `apm.yml`、`.apm/skills/`。
終わりの条件: `git ls-files -s .apm/skills` の2行がどちらもモード `120000` である。リポジトリの外の空のディレクトリで `apm install --target claude <作業ブランチの worktree のパス>` を実行すると、`.claude/skills/ptest/SKILL.md` と `.claude/skills/ptest-install/SKILL.md` ができる。
示し方: チェック。順に、`git ls-files -s .apm/skills`、リポジトリの外に作った空のディレクトリでの `apm install --target claude <worktree のパス>`、できたファイルの一覧。apm の実行結果(配置されたスキルの数)は、終了の報告に書くので控えておく。手順12でスキルを書き直した後に、もう一度実行して結果を控える(`build-ext.Dockerfile` が配置されないことを含む)。
任せること: `description` の文。
止めて戻す条件: apm が、リンクの先を辿らずにスキルを 0 件と報告する場合(apm のバージョンが違うなど)。

## Step 2 — ライセンスと変更履歴

目的: ライセンスのファイルと、未リリースの節を持つ変更履歴を置く。仕様: [ライセンス](../spec/release.md#ライセンス)、[変更履歴](../spec/release.md#変更履歴)。変更の合意の [ライセンスを置く](../changes/public-distribution.md#ライセンスを置く)、[変更履歴を置く](../changes/public-distribution.md#変更履歴を置く)と、`決定:` の 164、165行。

- `LICENSE-MIT`(著作権者は `ba0918`)と `LICENSE-APACHE`(Apache License 2.0 の全文)を置く。
- `Cargo.toml` の `[workspace.package]` に `license = "MIT OR Apache-2.0"` を書き、3つの crate がそれを継ぐ(`license.workspace = true`)。
- `CHANGELOG.md` を日本語で置く。未リリースの節(見出しは仮22)だけを持ち、バージョンの見出しは作らない。未リリースの節には、最初のリリースが利用者に届けるもの(ptest でできること、`ptest setup`、スキルの入れ方、配るバイナリの対象)を、作業の経緯を知らない利用者が読める形で書く。作る途中の経緯(直した不具合、変えた名前、前の入れ方との違い)は書かない。

前提: 手順1。
変えてよい範囲: `LICENSE-MIT`、`LICENSE-APACHE`、`CHANGELOG.md`、`Cargo.toml`、3つの crate の `Cargo.toml`。
終わりの条件: `LICENSE-MIT`、`LICENSE-APACHE`、`CHANGELOG.md` があり、`Cargo.toml` と `apm.yml` のライセンスの表記が `MIT OR Apache-2.0` で、`cargo metadata --no-deps` の3つの crate の `license` が同じ値である。
示し方: 成果物。`LICENSE-MIT`、`LICENSE-APACHE`、`CHANGELOG.md`。合意の確認は、人が読むことである。
任せること: 変更履歴の節の見出しの名前と項目の分け方。MIT の著作権の行の年。
止めて戻す条件: なし。

## Step 3 — バージョンを1つにして、一致をテストで確かめる

目的: バージョンの正本を `Cargo.toml` の `[workspace.package]` の `version` にし、他の場所が同じ値であることをリポジトリのテストで確かめる。仕様: [バージョン](../spec/release.md#バージョン)、[入れ方](../spec/extension.md#入れ方)(拡張のバージョン)。変更の合意の [バージョンを1つにして、一致を確かめる](../changes/public-distribution.md#バージョンを1つにして一致を確かめる)と、`決定:` の 157、163行。

- `[workspace.package]` に `version = "0.1.0"` を書き、3つの crate を `version.workspace = true` にする。crate どうしの依存(`ptest-core = { version = "0.1.0", path = … }` など)から `version` を外す。手で書くバージョンを残さないためである(crate は `publish = false`)。
- `ext/php_ptest.h` の `PHP_PTEST_VERSION` を `0.1.0` にする。ヘッダと `crates/ptest-core/src/extension.rs` の「バージョンを書く場所はここだけ」という説明を、正本が `Cargo.toml` であることに合わせて直す。
- テストは、実際のファイルを読んで正本と比べる: 3つの crate のバージョン、`ext/php_ptest.h` の `PHP_PTEST_VERSION`、`apm.yml` の `version`、`CHANGELOG.md` のバージョンの見出しのうち一番新しいもの(見出しが1つも無ければ比べない)。

前提: 手順1、2。
変えてよい範囲: `Cargo.toml`、`Cargo.lock`、3つの crate の `Cargo.toml`、`ext/php_ptest.h`、`crates/ptest-core/src/extension.rs` のコメント、新しいテストのファイル(`crates/ptest/tests/` に置く)。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。RED を見てから直す(今はヘッダが `0.4.0` なので失敗する)。
- 正本、3つの crate、拡張のヘッダ、`apm.yml` のバージョンが、全て同じ値である。
- `CHANGELOG.md` にバージョンの見出しがあれば、一番新しい見出しが正本と同じ値である。見出しが無ければ通る。この判定は、変更履歴の文を受け取る関数にして、見出しが無い文、正本と同じ見出しが先頭にある文、違う見出しが先頭にある文、形の違う見出し(仮22)がある文の4つで確かめる(実際のファイルは見出しが無いので、それだけでは比べる経路を通らない)。
任せること: テストのファイルの名前。ファイルの読み方(TOML の解析器を dev-dependency に足すか、行で読むか)。
止めて戻す条件: なし。

## Step 4 — `ptest setup` が拡張をビルドして、既定の置き場所に置く

目的: `ptest setup` を足し、本体に埋め込んだ拡張のソースを設定の `php` に合わせてビルドして、既定の置き場所に置く。合う拡張があれば何もせず、合わなければ作り直す。仕様: [ptest setup](../spec/install.md#ptest-setup)、[すること](../spec/install.md#すること)、[終わり方と出力](../spec/install.md#終わり方と出力)、[入れ方](../spec/extension.md#入れ方)、[ptest が作るファイル](../spec/config.md#ptest-が作るファイル)、[setup の行](../spec/output.md#setup-の行)、[ptest --help](../spec/test-run.md#ptest---help)。変更の合意の [ptest setup が拡張をビルドして置く](../changes/public-distribution.md#ptest-setup-が拡張をビルドして置く)、[合っている拡張があれば何もせず、合わなければ作り直す](../changes/public-distribution.md#合っている拡張があれば何もせず合わなければ作り直す)、[ptest setup の出力は英語で、--format に従う](../changes/public-distribution.md#ptest-setup-の出力は英語で--format-に従う)と、`決定:` の 143、144、145、148、149、150行。

- 引数: サブコマンド `setup` と `--format` を読む。`USAGE` に書式を足す。知らないオプションは、他のコマンドと同じ引数の誤りである。オプションでない引数も引数の誤りにする(仮23)。
- 設定と php の確認: 設定を仮4の条件で読み、設定の `php` について、他のコマンドと同じ確認(php が使える、バージョン)を行う。
- ソースの埋め込み: `ext/ptest.c` と `ext/php_ptest.h` を本体に埋め込む。
- php の種類: 拡張を読み込めるかどうかを分ける5つの条件(仮1)から、既定の置き場所のディレクトリを決める。値は、設定の `php` への問い合わせだけから得る(`ptest run` は `cc` も `php-config` も使わないので、`ptest setup` と `ptest run` が同じ関数で同じディレクトリを得られるようにする)。モジュールの API の番号は `phpinfo(INFO_GENERAL)` の `PHP Extension` の行から、libc は php のプロセスが読み込んでいる libc のパス(`/proc/self/maps`)から得られることを、計画の時点で確かめてある。問い合わせの答えの欄を増やすので、答えを作っている fixture とテスト(`crates/ptest-core/tests/fixtures/php/`、`extension.rs` の単体テスト、`crates/ptest/tests/coverage_cases/extension.rs` など)も合わせて直す。
- 合うかの確認(仮2): 既定の置き場所にファイルがあれば、設定の `php` に読み込ませて、読み込めてバージョンが同じなら、何も書き換えない。
- ビルド: プロジェクトの外の一時ディレクトリにソースを書き出し、`cc` と `php-config --includes` でビルドする(コンパイラに渡す指定は、今の `ptest-install` スキルの手順と `crates/ptest/tests/support/mod.rs` が使っているものである)。設定の `php` で読み込めることと、バージョンを確かめてから、既定の置き場所に置く。置くときは、同じディレクトリに別の名前で書いてから名前を変える(その拡張を読み込んでいる最中の php を壊さないため)。一時ディレクトリは、成功しても失敗しても消す。
- 出力: text 形式では、拡張のパスと、ビルドして置いたか何もしなかったかを、英語で標準出力に出す。`--format jsonl` では、`setup` の行を1つ出す(この手順では `extension` だけ。`config` は手順7)。
- この手順では、ビルドの失敗は終了コード 2 で終わればよい(エラーの種別と文は手順6)。

前提: 手順3。
変えてよい範囲: 主に `crates/ptest/src/`(`args.rs`、`main.rs`、`output/`、新しいモジュール)、`crates/ptest-core/src/extension.rs` と新しいモジュール、テスト、テストの支援コードと fixture。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。`crates/ptest/tests/` に `ptest setup` のテストのファイルを作り、RED を見てから実装する。プロジェクトは `tests/` を持つ一時ディレクトリに作る。
- 拡張を置いていないプロジェクトで `ptest setup` を実行すると、終了コード 0 で、`.ptest/ext/` の下に拡張のファイルが1つできる。そのファイルを `php -d extension=<ファイル>` で読み込めて、`phpversion('ptest')` が正本のバージョンである。
- 終了コード 0 で終わった実行の前後で、php の拡張のディレクトリ(`ini_get('extension_dir')`)のファイルの一覧と、`php --ini` が示す設定ファイルの内容が同じである。`extension` を書いた `ptest.toml` を置いたプロジェクトでは、実行の後も `ptest.toml` の内容が同じである。
- 2回続けて実行すると、2回目も終了コード 0 で、拡張のファイルの更新時刻が1回目の後と同じである。
- 置かれた拡張を、バージョンの違う拡張(支援コードが、ヘッダのバージョンを書き換えた `ext/` の写しからビルドする)で上書きしてから実行すると、終了コード 0 で、そのファイルの `phpversion('ptest')` が正本のバージョンに戻る。
- 成功したときの標準出力と標準エラー出力に、日本語の文字(ひらがな、カタカナ、漢字)が無い。
- `--format jsonl` の標準出力は1行で、`type` が `"setup"`、`extension.action` が、1回目は `"built"`、2回目は `"unchanged"`、`extension.path` がプロジェクトのルートからの相対パスで、そのファイルがある。
任せること: 既定の置き場所のディレクトリとファイルの名前(libc が分からないときは仮25)。コードを置く crate とモジュールの分け方。問い合わせの回数とまとめ方。text 形式の文。コンパイラに渡す最適化と warning の指定。
止めて戻す条件: 5つの条件のどれかを、設定の `php` への問い合わせだけからは得られない場合。

## Step 5 — 本体が拡張を探す順と、拡張が無いとき・バージョンが違うときの案内

目的: 拡張を読み込ませる実行が、既定の置き場所の拡張を使うようにし、エラーの案内を `ptest setup` にする。仕様: [入れ方](../spec/extension.md#入れ方)、[使えないとき](../spec/extension.md#使えないとき)、[読み込ませる条件](../spec/extension.md#読み込ませる条件)、[設定の項目](../spec/config.md#設定の項目)、[実行前のエラー](../spec/test-run.md#実行前のエラー)。変更の合意の [拡張を探す順と、php の種類ごとの置き場所](../changes/public-distribution.md#拡張を探す順とphp-の種類ごとの置き場所)、[拡張が無いときとバージョンが違うときの案内を、ptest setup にする](../changes/public-distribution.md#拡張が無いときとバージョンが違うときの案内をptest-setup-にする)、[ptest setup が拡張をビルドして置く](../changes/public-distribution.md#ptest-setup-が拡張をビルドして置く)(`ptest run --coverage` が動くことと、ビルドを始めないこと)と、`決定:` の 142、153、162行。

- 探す順: php の設定で読み込み済み、設定の `extension` のファイル、既定の置き場所のファイル、php の拡張のディレクトリの `ptest`。最初に当てはまったものを使い、それが使えないときに後ろのものを代わりに使わない。`extension` は、書いてあれば、ファイルが無くても当てはまる(今までどおり設定の誤りになる)。既定の置き場所は、手順4と同じ関数で決めたディレクトリのファイルがあれば当てはまる。
- 結果に、どこから読み込んだかを持たせ、案内を変える。
  - 拡張が入っていない: 操作の名前、`ptest setup` を実行すること、拡張の要らない操作を書く。スキルでのビルドと、`ptest.toml` の `extension` に書くことは案内しない。
  - バージョンが違う: 既定の置き場所の拡張なら `ptest setup` を実行すること。php の設定で読み込まれた拡張、`extension` のファイル、php の拡張のディレクトリの拡張なら、その拡張を今の本体のものに入れ替えるか、読み込みの指定を外すこと(`ptest setup` は書かない)。
  - 既定の置き場所の拡張を読み込めない: 仮8。
- 拡張の入れ方に触れている他の文から、ptest のリポジトリの `ext/` をビルドする案内を外す。`crates/ptest-core/src/extension.rs` の「`extension` のファイルを読み込めません」の文と、`crates/ptest-core/src/config.rs` の「拡張のファイルがありません」の文である。どちらも `extension` のファイルの問題で、`ptest setup` では直らないので、`ptest setup` は書かない。別のプロセスの記録の食い違いの文(`crates/ptest-runner/src/share.rs`。「その php で拡張をビルドし直してください」)は、スキルにもリポジトリのソースにも触れていないので変えない。
- これらの文は、他のコマンドと共通のエラーなので、日本語のままである。
- 本体が、拡張が無いことを理由にビルドを始める経路を作らない。

前提: 手順4。
変えてよい範囲: 主に `crates/ptest-core/src/`(`extension.rs`、`config.rs`、`lib.rs`)、文を見ている既存のテスト(`extension.rs` の単体テスト、`crates/ptest/tests/coverage_cases/extension.rs`、`crates/ptest/tests/mutate/extension.rs`)、手順4のテストのファイルと支援コード。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。RED を見てから実装する。
- `ptest setup` の後、`ptest.toml` に `extension` を書いていないプロジェクトで、`ptest run --coverage` が終了コード 0 で終わり、カバレッジが取れている。
- 拡張を置いていないプロジェクトで `ptest run --coverage` を実行すると、終了コード 2 で、エラーに `ptest setup` が含まれる。実行の後に `.ptest/ext/` の下に拡張のファイルが無い。
- 既定の置き場所の拡張をバージョンの違う拡張で上書きしてから `ptest run --coverage` を実行すると、終了コード 2 で、エラーに `ptest setup` が含まれる。続けて `ptest setup` を実行すると、`ptest run --coverage` が終了コード 0 になる。
- `ptest setup` の後(既定の置き場所に合う拡張がある状態で)、`ptest.toml` の `extension` にバージョンの違う拡張を指定すると、`ptest run --coverage` が終了コード 2 で、エラーに `ptest setup` が含まれない。`extension` に無いファイルを指定すると、今までどおり設定の誤りになる。この2つは、既定の置き場所を足した後で初めて、`extension` が優先されることを示す(足す前は、今の動きのまま通る)。
- バージョンの違う拡張を php の設定で読み込んでいる php(`crates/ptest/tests/fixtures/php-with-ptest` と同じ作り方)で `ptest run --coverage` を実行すると、終了コード 2 で、エラーに `ptest setup` が含まれない([使えないとき](../spec/extension.md#使えないとき)が、この場合に `ptest setup` では直らないと定めている)。
任せること: 読み込んだ場所の持ち方(型の形)。エラーの文。単体テストを足すかどうか。
止めて戻す条件: なし。

## Step 6 — ビルドできないときは、足りないものを示して止まる

目的: C のコンパイラか `php-config` が無い、コンパイルに失敗した、ビルドした拡張を読み込めない、のどれでも、英語で理由を示して終了コード 2 で終わり、拡張を置かない。拡張を使えない php では、ビルドせずに実行前のエラーにする。仕様: [終わり方と出力](../spec/install.md#終わり方と出力)、[使えないとき](../spec/extension.md#使えないとき)、[実行前のエラー](../spec/test-run.md#実行前のエラー)(拡張をビルドできない)、[error の行](../spec/output.md#error-の行)。変更の合意の [ビルドできないときは、足りないものを示して止まる](../changes/public-distribution.md#ビルドできないときは足りないものを示して止まる)、[ptest setup の出力は英語で、--format に従う](../changes/public-distribution.md#ptest-setup-の出力は英語で--format-に従う)と、`決定:` の 147、149、150、161行。

- エラーの種別 `build` を足す(JSONL の `kind` は `"build"`)。text 形式の行頭は仮7。
- `cc` が見つからない、`php-config` が見つからない(仮3)、`php-config` が失敗した、コンパイルが失敗した(コンパイラの出力を付ける)、ビルドした拡張を設定の `php` が読み込めないかバージョンが違う、のそれぞれを `build` のエラーにする。書き込めないときは仮24。文は英語で、足りないものか失敗の内容を書く。どの場合も、既定の置き場所に新しいファイルを置かず、前からあったファイルも変えない。
- 設定の `php` がスレッド対応版、CLI で OPcache が有効、CLI 以外、のときは、ビルドの前に、他のコマンドと同じ「拡張が使えない」の実行前のエラー(種別 `extension`、今の日本語の文。仮20)にする。`cc` と `php-config` は起動しない。
- 「ビルドは成功したが読み込めない拡張を残さない」ことは、テストにしない(`決定:` 161行)。読み込めることを確かめてから置く、という手順で守る。

前提: 手順5。
変えてよい範囲: 主に `crates/ptest-core/src/problem.rs`、`crates/ptest/src/output.rs` と `output/`、手順4で作ったモジュール、テストと fixture。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。RED を見てから実装する。`PATH` は、要るコマンド(`php`、`cc`、`php-config` と、それらが呼ぶもの)だけを置いたディレクトリから組み立てる。
- `cc` を外した `PATH` で `ptest setup` を実行すると、終了コード 2 で、`.ptest/ext/` の下に拡張のファイルが無い。標準出力と標準エラー出力に日本語の文字が無い。`--format jsonl` では、標準出力が `type` が `"error"`、`kind` が `"build"` の行である。
- `php-config` を外した `PATH` で実行すると、終了コード 2 で、拡張のファイルが無い。`--format jsonl` の `kind` が `"build"` で、text 形式の出力に日本語の文字が無い。
- `opcache.enable_cli` を有効にした php(`crates/ptest/tests/coverage_cases/opcache.rs` と同じ作り方)で実行すると、終了コード 2 で、`--format jsonl` の `kind` が `"extension"` で、拡張のファイルが無い。
任せること: エラーの文。`cc` と `php-config` を探す実装。コンパイラの出力をどこまで付けるか。
止めて戻す条件: `cc` が無い `PATH` で、設定の `php` 自体が起動できなくなる環境で、テストを作れない場合(php がシェルのラッパーで、外したディレクトリのコマンドに頼っているなど)。

## Step 7 — `ptest.toml` のひな形

目的: `ptest.toml` が無いプロジェクトで、`ptest setup` が、全ての行がコメントのひな形を作る。仕様: [すること](../spec/install.md#すること)、[設定の項目](../spec/config.md#設定の項目)、[ptest が作るファイル](../spec/config.md#ptest-が作るファイル)、[setup の行](../spec/output.md#setup-の行)。変更の合意の [ptest.toml のひな形を作る](../changes/public-distribution.md#ptesttoml-のひな形を作る)と、`決定:` の 146、148行。

- ひな形は、全ての行がコメントである。[設定の項目](../spec/config.md#設定の項目)の表の全ての項目を持ち、値で書ける既定値の項目は「コメントを外すと既定値になる行」を、値で書けない項目(`workers`、`extension`、`containers`)は名前と説明だけを書く。説明は英語(仮10)。
- `bootstrap` の既定値は、[設定の項目](../spec/config.md#設定の項目)のとおり、書かないときと書いたときで動きが違う(書くと、ファイルが無いときに設定の誤りになる)。下のテストの「何も書かない場合の設定と同じ」は、読み取った設定の値で比べる。
- `ptest.toml` があれば、内容も更新時刻も変えない。リンク切れのリンクなど、読めない `ptest.toml` も「ある」として触らない(設定の読み取りが、設定の誤りにする)。
- JSONL の `setup` の行に `config` を足す。text 形式でも、作ったか触らなかったかを英語で出す。
- ひな形を作るのは、拡張を置けたときと、拡張が合っていて何もしなかったときである。エラーで終わるときは作らない(仮18。php の設定で読み込み済みの場合は手順10)。

前提: 手順6。
変えてよい範囲: 主に手順4で作ったモジュール、`crates/ptest-core/src/config.rs`(ひな形の文と、既定値を取り出すための変更)、テスト。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。RED を見てから実装する。
- `ptest.toml` が無いプロジェクトで `ptest setup` を実行すると、`ptest.toml` ができ、空でない全ての行が `#` で始まる。`--format jsonl` の `config.path` が `"ptest.toml"`、`config.action` が `"created"` である。
- ひな形の、値を書いた行のコメントを外したものを本体の設定の読み取りに通すと、設定のファイルが無い場合の設定と同じになる(`vendor/autoload.php` がある状態で比べる)。値を書いた行は、[設定の項目](../spec/config.md#設定の項目)の表の、値で書ける既定値の項目の全てである。
- `ptest.toml` があるプロジェクトで実行すると、内容が変わらず、`config.action` が `"unchanged"` である。
任せること: ひな形の文と並び。値を書いた行と説明の行を見分ける書き方(テストがコメントを外す行を決められる形にする)。ひな形の文を置く crate。
止めて戻す条件: なし。

## Step 8 — `.ptest/lib/current` を、実行のたびに今のライブラリに向ける

目的: 本体がライブラリを使う実行の後、`.ptest/lib/current` が、その本体のライブラリのディレクトリへの相対パスのシンボリックリンクになっている。`ptest setup` もライブラリを書き出して向ける。仕様: [PHP 側のライブラリ](../spec/config.md#php-側のライブラリ)、[ptest が作るファイル](../spec/config.md#ptest-が作るファイル)、[すること](../spec/install.md#すること)、[PHPStan と IDE](../spec/install.md#phpstan-と-ide)。変更の合意の [.ptest/lib/current を、実行のたびに今のライブラリに向ける](../changes/public-distribution.md#ptestlibcurrent-を実行のたびに今のライブラリに向ける)と、`決定:` の 141、155、156行。

- ライブラリを書き出した後(ディレクトリが既にあって書き出しを省いたときも)、`.ptest/lib/current` を、ライブラリのディレクトリの名前だけを指すリンクにする。リンクが無ければ作り、別の所を指すリンクなら向け直す。向け直しは、別の名前でリンクを作ってから名前を変える(同時に動いた別の ptest が、リンクの無い瞬間を見ないため)。
- `current` がシンボリックリンクでないもの(ファイル、ディレクトリ)なら触らない。リンクを作れなくても、エラーにせず実行を続ける。
- php ワーカーは、今までどおり、リンクを通さずにライブラリのディレクトリから読み込む。
- `ptest setup` は、拡張とひな形の後に、ライブラリを書き出してリンクを向ける。エラーで終わるときは書き出さない(仮18)。
- ライブラリを書き出す全ての経路(`ptest run`、`ptest mutate`、`ptest fuzz` など)でリンクが向くように、書き出しと同じ所で行う。

前提: 手順7。
変えてよい範囲: 主に `crates/ptest-runner/src/library.rs`、`crates/ptest-runner/src/run.rs`、手順4で作ったモジュール、テスト。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。RED を見てから実装する。
- `.ptest/lib/current` が無い状態、別のディレクトリを指すリンクである状態、普通のファイルである状態のそれぞれから `ptest run` を実行すると、テストの結果(終了コードと集計)が3つとも同じである。前の2つでは、`current` が相対パスのリンクで、辿った先に `ptest.php` があり、リンクの先の名前が今のライブラリのディレクトリである。最後の1つでは、ファイルが内容ごと残っている。
- `ptest setup` の後、`current` が同じ条件のリンクになっている。
任せること: リンクを向ける関数の置き場所と、失敗したときに何も出さないか。
止めて戻す条件: なし。

## Step 9 — `--output` で指定したファイルに置く

目的: `ptest setup --output <ファイル>` が、そのファイルに拡張をビルドして置き、他には何も作らない。仕様: [--output](../spec/install.md#--output)、[サーバーの起動](../spec/processes.md#サーバーの起動)、[ptest が作るファイル](../spec/config.md#ptest-が作るファイル)、[setup の行](../spec/output.md#setup-の行)。変更の合意の [--output で指定したファイルに置く](../changes/public-distribution.md#--output-で指定したファイルに置く)と、`決定:` の 146、154行。

- 相対パスはプロジェクトのルートからのパスにする。親のディレクトリが無ければ作る。ファイルが既にあっても、合うかどうかを見ずにビルドして置き換える。
- 作るのは、そのファイルと親のディレクトリだけである。`ptest.toml` のひな形、既定の置き場所の拡張、PHP 側のライブラリと `current` は作らない(`.ptest/` も、`--output` の先が `.ptest/` の下でなければ作らない)。
- php の確認、ビルド、置く前の読み込みの確認、ビルドできないときのエラーは、`--output` が無いときと同じである。
- JSONL の `setup` の行は `extension` だけで、`path` は `--output` に渡した値、`action` は `"built"` である。`config` は付けない。
- `--output` に値が無いときと、2回書かれたときは、今の `--format` と同じ扱いにする(`crates/ptest/src/args.rs`)。

前提: 手順8。
変えてよい範囲: 主に `crates/ptest/src/args.rs`、手順4で作ったモジュール、テスト。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。RED を見てから実装する。
- `ptest.toml` も `.ptest/` も無いプロジェクトで `ptest setup --output .ptest/share/ptest.so` を実行すると、終了コード 0 で、実行の前後のプロジェクトのファイルの一覧の差が、`.ptest/`、`.ptest/share/`、`.ptest/share/ptest.so` だけである。
- できたファイルを、設定の `php` に `-d extension=<ファイル>` を付けて読み込めて、バージョンが正本と同じである。
- そのファイルに別の内容を書いてから実行すると、読み込める拡張に置き換わる。
- `--format jsonl` の行に `config` が無く、`extension.path` が渡した値、`extension.action` が `"built"` である。
任せること: text 形式の文。
止めて戻す条件: なし。

## Step 10 — 拡張が別の所から読み込まれるとき

目的: `ptest setup` が置く拡張が使われない場合(php の設定で読み込み済み、`ptest.toml` に `extension` がある)に、そのことを英語で示す。仕様: [拡張が別の所から読み込まれるとき](../spec/install.md#拡張が別の所から読み込まれるとき)、[終わり方と出力](../spec/install.md#終わり方と出力)、[入れ方](../spec/extension.md#入れ方)、[読み込ませる条件](../spec/extension.md#読み込ませる条件)。変更の合意の [ptest setup の出力は英語で、--format に従う](../changes/public-distribution.md#ptest-setup-の出力は英語で--format-に従う)と、`決定:` の 151、152行。

- php の設定で拡張が読み込み済みのときは、ビルドしない(`cc` も `php-config` も起動しない)。
  - バージョンが同じ: そのことを出力し(仮6)、ひな形とライブラリは作って、終了コード 0。JSONL の `setup` の行は仮5。
  - バージョンが違う: 何も作らずに、php の設定で読み込んでいる拡張を入れ替えるか、読み込みの指定を外すよう英語で示して、終了コード 2。種別は `extension`(仮19)、text 形式の行頭は仮7。`ptest setup` の再実行は案内しない。
  - `--output` を付けたときは仮9。
  - 設定の `php` が拡張を使えない php でもあるときは、手順6の確認が先で、そのエラーだけで終わる。
- `ptest.toml` に `extension` が書いてあるときは、既定の置き場所に拡張を置いた(または合っていて何もしなかった)上で、`extension` の指定が優先されることを出力する(仮6)。終了コードは 0。`extension` のファイルが無くても、エラーにしない(仮4)。

前提: 手順9。
変えてよい範囲: 主に手順4で作ったモジュール、テストと fixture。
終わりの条件: 下のテストが通り、テストのコマンドが全て通る。
示し方: テスト。RED を見てから実装する。合意はこの動きの確認を挙げていないが、[拡張が別の所から読み込まれるとき](../spec/install.md#拡張が別の所から読み込まれるとき)が動きを定めていて、php の設定で拡張を読み込んでいる php は、今のテストが使っている作り方(`crates/ptest/tests/fixtures/php-with-ptest`)で用意できる。
- 同じバージョンの拡張を読み込んでいる php で `ptest setup` を実行すると、終了コード 0 で、`.ptest/ext/` の下に拡張のファイルが無く、`ptest.toml` のひな形と `.ptest/lib/current` ができている。出力に日本語の文字が無い。`--format jsonl` の標準出力は `setup` の行1つである。
- バージョンの違う拡張を読み込んでいる php で実行すると、終了コード 2 で、`ptest.toml`、`.ptest/ext/`、`.ptest/lib/` のどれもできていない。出力に日本語の文字が無い。
- `ptest.toml` に `extension` を書いたプロジェクトで `--format jsonl` を付けて実行すると、終了コード 0 で、既定の置き場所に拡張ができ、標準出力は `setup` の行1つで、標準エラー出力が空でなく日本語の文字が無い(仮6)。`extension` を書いていないプロジェクトでは、標準エラー出力が空である。
任せること: 案内の文。
止めて戻す条件: なし。

## Step 11 — サンプルのプロジェクト、コンテナ、2つの php での1回の確認

目的: 合意が「1回実行し、結果を終了の報告に書く」とした確認を行い、結果を控える。仕様: [ptest setup](../spec/install.md#ptest-setup)、[--output](../spec/install.md#--output)、[入れ方](../spec/extension.md#入れ方)、[PHPStan と IDE](../spec/install.md#phpstan-と-ide)、[動かせる範囲](../spec/config.md#動かせる範囲)。変更の合意の [ptest setup が拡張をビルドして置く](../changes/public-distribution.md#ptest-setup-が拡張をビルドして置く)、[--output で指定したファイルに置く](../changes/public-distribution.md#--output-で指定したファイルに置く)、[拡張を探す順と、php の種類ごとの置き場所](../changes/public-distribution.md#拡張を探す順とphp-の種類ごとの置き場所)、[.ptest/lib/current を、実行のたびに今のライブラリに向ける](../changes/public-distribution.md#ptestlibcurrent-を実行のたびに今のライブラリに向ける)の確認。

どれも、リポジトリの外に作った `examples/basic` の写しで行う。コマンドと、終了コード、出力の要点を控える。

1. 手元: 写しで `ptest setup`、続けて `ptest run --coverage`。両方が終了コード 0 で、カバレッジの集計が出る。
2. `php:8.5-cli` のコンテナ: 新しい写しをマウントして、同じ手順を実行する。
3. `php:8.5-cli` のコンテナ: `ptest setup --output .ptest/share/ptest.so` を実行し、そのコンテナの php で `php -d extension=.ptest/share/ptest.so -r 'var_dump(extension_loaded("ptest"));'` が `true` になる。
4. 2つの php: 1つの写しに対して、手元で `ptest setup`、コンテナで `ptest setup`、手元で `ptest run --coverage`、コンテナで `ptest run --coverage` の順に実行し、4つとも終了コード 0 である。コンテナの `ptest setup` が、ビルドして置いたか、何もしなかったか、`.ptest/ext/` の下のディレクトリがいくつあるかも控える(仮1のとおりなら、何もせず、ディレクトリは1つである)。
5. PHPStan: 写しで、PHPStan の設定の `scanDirectories` に `.ptest/lib/current` を書いて、テストのディレクトリを解析し、`Ptest` を含むエラーが出ない。PHPStan は、リポジトリの外に取得する(取得にはネットワークを使う)。

前提: 手順10。
変えてよい範囲: なし(リポジトリのファイルは変えない。確認で見つけた不具合を直すときは、該当する手順の範囲で直し、その手順のテストに足す)。
終わりの条件: 5つの確認の結果(コマンド、終了コード、出力の要点)が控えてあり、どれも上の条件を満たす。
示し方: 外部の確認。上の 1 から 5 を、開発機と `php:8.5-cli` のコンテナで実行する。危険な操作は無く、エージェントが行う。結果は、終了の報告に書く。
任せること: 写しの置き場所。PHPStan の取得の仕方(phar、コンテナのイメージなど)と解析のレベル。
止めて戻す条件: 4 で、どちらかの `ptest run --coverage` が失敗する場合(仮1の前提が崩れている。同じディレクトリを使う2つの php が、互いの拡張を読み込めない)。5 で、PHPStan を取得できない場合は、止めずに、確かめられなかったこととして控える。

## Step 12 — スキルを、`ptest setup` を使う手順に書き直す

目的: `ptest-install` スキルを、本体を Releases か mise で入れて拡張を `ptest setup` で置く手順にし、`ptest` スキルの案内を合わせる。仕様: [スキル](../spec/install.md#スキル)、[本体](../spec/install.md#本体)、[ptest setup](../spec/install.md#ptest-setup)、[PHPStan と IDE](../spec/install.md#phpstan-と-ide)、[サーバーの起動](../spec/processes.md#サーバーの起動)、[リリースで配るもの](../spec/release.md#リリースで配るもの)、[扱う範囲](../spec/usage-skill.md#扱う範囲)、[使えないとき](../spec/extension.md#使えないとき)。変更の合意の [スキルを、ptest setup を使う手順に書き直す](../changes/public-distribution.md#スキルをptest-setup-を使う手順に書き直す)。

- `.agents/skills/ptest-install/SKILL.md` を書き直す。
  - 本体は、Releases のファイルか mise の `github:ba0918/ptest` で入れる。Docker のイメージには、取得したバイナリを置く。ptest のリポジトリのソースが手元にあることを前提にしない。対応する環境は Linux の x86_64 と aarch64 である。
  - 拡張は `ptest setup` で置く。コンテナの中の php 用の拡張は、そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を実行して置く。`cc` で直接ビルドする手順と、`ptest.toml` に `extension` を書く手順は残さない。
  - `[[containers]]`、サーバーの起動の仕方、コンテナの中の利用者が `.ptest/share/<名前>/` に書き込めるようにする手当ては残す。利用者のファイルを変える前に内容を示すこと、イメージの php の設定で拡張を読み込ませないことも残す。
  - 本体を上げた後は `ptest setup`(コンテナ用は `--output`)をやり直すこと、うまくいかないときの表を、新しいエラーに合わせる。
  - スキルの先頭の `description` も、新しい手順に合わせる。
- `.agents/skills/ptest-install/build-ext.Dockerfile` を消す。
- `.agents/skills/ptest/SKILL.md` の、拡張が無いときの案内(エラーの例と、その後の指示)と、`.agents/skills/ptest/references/processes.md` の準備と拡張の入れ直しの記述を、`ptest setup` に合わせる。エラーの例は、手順5の後の実際の出力から取る。
- `.agents/skills/ptest/` の中で、検証の関数と属性の全体の場所を `.ptest/lib/<版>/src/` と書いている所(`SKILL.md`、`references/writing.md`、`references/mutate-fuzz-pbt.md`)を、`.ptest/lib/current/src/` に直す([扱う範囲](../spec/usage-skill.md#扱う範囲))。`ptest --help` の文は変えない([ptest --help](../spec/test-run.md#ptest---help)は `<版>` のままである)。
- スキルは日本語のままである。

前提: 手順11。
変えてよい範囲: `.agents/skills/ptest/`、`.agents/skills/ptest-install/`。
終わりの条件: スキルに、`cc` で拡張をビルドする手順、`ptest.toml` に `extension` を書く手順、`build-ext.Dockerfile` への参照、ptest のリポジトリのソースの場所を聞く項目、`.ptest/lib/<版>/src/` の案内が無い。下の確認が通る。
示し方: 外部の確認。`php:8.5-cli` のコンテナで、書き直した手順のとおりに(本体は、Releases からの取得の代わりに、手元でビルドした musl のバイナリを置く)実行し、`ptest run --coverage` が終了コード 0 で終わることを1回確かめて、結果を控える。エージェントが行う。スキルの差分は、合意の確認のとおり、人が読む。手順1の apm の確認を、ここでもう一度実行して結果を控える。
任せること: 手順の並びと文。
止めて戻す条件: なし。

## Step 13 — README を英語と日本語で置く

目的: リポジトリの入口の文書を置く。仕様: [リポジトリの入口の文書](../spec/release.md#リポジトリの入口の文書)、[入れ方](../spec/install.md)(本体、`ptest setup`、スキル)、[リリースで配るもの](../spec/release.md#リリースで配るもの)、[置き場所と入れ方](../spec/usage-skill.md#置き場所と入れ方)。変更の合意の [README を英語と日本語で置く](../changes/public-distribution.md#readme-を英語と日本語で置く)と、`決定:` の 160行。

- `README.md`(英語)と `README.ja.md`(日本語)を、同じ構成と内容で書く: ptest が何か、入れ方(本体、`ptest setup`、スキル)、最小の使い方(テストを1つ書いて `ptest run` と `ptest run --coverage` を実行するまで)。互いへのリンクを置く。
- 入れ方は、最初のリリースの後に動くコマンドで書く。冒頭に、まだリリースが無いことを書く(この注記は、最初のリリースのコミットで人が外す)。
- `ptest setup` 以降のコマンドと、最小の使い方のテストは、この作業ブランチの本体で実際に実行して、書いたとおりに動くことを確かめる。
- ライセンスの節を置く。`README.md` は配る `tar.gz` に入る(手順15)。

前提: 手順12。
変えてよい範囲: `README.md`、`README.ja.md`。
終わりの条件: 2つのファイルがあり、構成(見出しとコマンド)が対応している。冒頭にリリースが無いことの注記がある。README の手順を、空のディレクトリから順に実行して、書いたとおりに動く(本体の取得だけは、手元でビルドしたバイナリで代える)。`ptest setup` は `tests/` が無いと設定の誤りになるので(仮4)、README の順番は、テストのディレクトリを作ってから `ptest setup` を実行する形にする。
示し方: 成果物。`README.md` と `README.ja.md`。合意の確認は、人が読むことである。コマンドを実行して確かめるのは、書く人の作業で、控えは要らない。
任せること: 文と節の分け方。最小の使い方の例。
止めて戻す条件: なし。

## Step 14 — CI: チェックのスクリプト、イメージ、ワークフロー、dependabot

目的: `main` への push と pull request で、ビルド、lint、テスト、バージョンの一致のチェックを、x86_64 と aarch64 の Linux で実行する。仕様: [CI](../spec/release.md#ci)、[リリースの手順](../spec/release.md#リリースの手順)(同じチェックを呼ぶ)。変更の合意の [push と pull request でチェックを実行する](../changes/public-distribution.md#push-と-pull-request-でチェックを実行する)と、`決定:` の 166、167行。

- チェックのスクリプト(仮12): `cargo fmt --all --check`、clippy(warning を失敗にする)、ビルド、`cargo test --workspace` を、その機械の CPU の musl のターゲットで、`--locked` を付けて実行する。バージョンの一致は、手順3のテストとして `cargo test` に入っている。
- CI のイメージの Dockerfile(仮13): `FROM` は、`php:8.5-cli` の、x86_64 と aarch64 を含む索引のダイジェスト(バージョンをコメントに書く)。pcntl 拡張を足す(公式のイメージの `docker-php-ext-install` は、イメージの中のソースからビルドする)。Rust は `rust-toolchain.toml` のバージョンと musl のターゲットを入れる。外から取得するものは、ダイジェストか、バージョンとチェックサムの組で指定する。
- イメージをビルドして、その中でチェックのスクリプトを実行するスクリプトを置く。コンテナの中のチェックは root でない利用者で実行する(読めないファイルを作るテストが、root では成り立たないため)。同じスクリプトを、開発機でも CI でも使う。
- 呼び出されるワークフロー(`on: workflow_call`): x86_64(`ubuntu-24.04`)と aarch64(`ubuntu-24.04-arm`)のジョブが、チェックアウトの後に上のスクリプトを呼ぶ。キャッシュは使わない(仮14)。
- CI のワークフロー: `main` への push と `pull_request` で、上のワークフローを呼ぶ。`pull_request_target` は使わない。
- どのワークフローも、先頭の `permissions` は `contents: read`、全てのジョブに `timeout-minutes`(呼び出されるワークフローを `uses:` で呼ぶだけのジョブには書けないので、呼び出される側のジョブに付ける)、`defaults.run.shell: bash`、ワークフロー・ジョブ・ステップに `name`。CI は、同じブランチか pull request の古い実行を取り消す `concurrency` を持つ。チェックアウトは `persist-credentials: false`。action は、40 桁のコミットのハッシュで指定し、バージョンをコメントに書く。分岐のある処理は、ワークフローに書かずにスクリプトに置く。
- `.github/dependabot.yml`: `github-actions` と、CI のイメージの Dockerfile(`docker`)の参照を更新する。公開から数日たったものだけを提案させる設定(cooldown)を付ける。
- `actionlint` と `zizmor` は、この開発機では mise の shim だけでは版が決まらず失敗する。`mise x actionlint@<版> -- actionlint` と、同じ形の zizmor で実行する(版は、shim のエラーが示すものを使う。`mise use` の実行と、mise の設定ファイルの追加はしない)。

前提: 手順13。
変えてよい範囲: `.github/`、スクリプトのディレクトリ、CI のイメージの Dockerfile、`.gitignore`。
終わりの条件: 下のチェックが全て通る。
示し方: チェック。順に実行する。
1. 開発機(x86_64)で、イメージをビルドしてチェックを実行するスクリプトが、終了コード 0 で終わる。
2. `actionlint` が、指摘なしで終わる。
3. `zizmor .github/workflows/` が、指摘なしで終わる。
4. ワークフローの `uses:` のうち、リポジトリの中(`./`)でないものが、全て 40 桁のハッシュである(検索で確かめる)。Dockerfile の `FROM` が、全てダイジェストである。

実際の実行(GitHub の上での x86_64 と aarch64 のジョブの結果)は、この手順では確かめられない。手順17で確かめる。
任せること: スクリプトと Dockerfile の名前と置き場所。ジョブの分け方と制限時間の値。Rust をイメージに入れる方法。イメージに xdebug を入れるかどうか(無ければ、Xdebug のテストは今の作りのとおり飛ばされる)。
止めて戻す条件: イメージの中で、開発機では通るテストが失敗し、原因がイメージに足せないもの(名前空間を作れない、など、テストが自分で飛ばさない環境の制約)である場合。pcntl の他に php の拡張が要ると分かった場合は、止めずにイメージに足す。

## Step 15 — 配るファイルを作るスクリプトと、リリースのワークフロー

目的: 手動で起動するワークフローが、CI と同じチェックを呼び、全て通ったときだけ、対象ごとの `tar.gz` と `.sha256` を全て作り、揃ってから `v<バージョン>` のタグと Release を公開する。仕様: [リリースの手順](../spec/release.md#リリースの手順)、[リリースで配るもの](../spec/release.md#リリースで配るもの)、[CI](../spec/release.md#ci)、[バージョン](../spec/release.md#バージョン)、[本体](../spec/install.md#本体)。変更の合意の [リリースのワークフロー](../changes/public-distribution.md#リリースのワークフロー)と、`決定:` の 158、159、166、167行。

- 配るファイルを作るスクリプト: 対象(`x86_64-unknown-linux-musl` か `aarch64-unknown-linux-musl`)と出力先を受け取り、リリースのビルドをして、`ptest-<バージョン>-<対象>.tar.gz` と `.sha256` を作る。バージョンは正本から読む。`tar.gz` の中身は、`ptest`、`LICENSE-MIT`、`LICENSE-APACHE`、`README.md` の4つで、ディレクトリに入れずに直下に置く。`.sha256` は仮11の形。手元で実行できる。
- その検査: スクリプトを x86_64 の対象で実行し、ファイルの名前、`tar.gz` の中身の一覧(4つだけで、直下にあること)、`.sha256` の値が `tar.gz` の SHA-256 と同じであることを見るスクリプトを、リポジトリに置く。
- リリースのワークフロー(`workflow_dispatch`、入力なし):
  1. 始めに、バージョンを正本から読み、ref が `main` でなければ失敗し(仮15)、`v<バージョン>` のタグがリモートにあれば失敗する。この判定はスクリプトに置く。
  2. 手順14の呼び出されるワークフローで、チェックを実行する。
  3. チェックが通った後、対象ごとのジョブ(x86_64 と aarch64 のランナー)が、配るファイルを作るスクリプトを実行し、ジョブの間の受け渡し(artifact)に置く。ビルドは、手順14のイメージの中で行う。
  4. 全ての対象のファイルが揃った後、1つのジョブが、タグと Release を公開する。このジョブだけが `contents: write` を持つ(理由をコメントに書く)。公開の直前に、4つのファイルが揃っていることと、タグが無いことを確かめる。配るファイルを全て置いてから公開される方法にする(下書きの Release にファイルを置いてから公開する、など)。公開の前に失敗したら、タグが残らないようにする。本文は仮16。
- リリースのワークフローは、実行を取り消さない `concurrency`(`cancel-in-progress: false`)にし、キャッシュを使わない。手順14の規則(権限、制限時間、ハッシュでの指定、スクリプトに置く)に従う。
- ワークフローの起動(`gh workflow run`)はしない。最初のリリースで人が行う。

前提: 手順14。
変えてよい範囲: `.github/workflows/`、スクリプトのディレクトリ、`.gitignore`。
終わりの条件: 下のチェックが全て通る。
示し方: チェック。順に実行する。
1. 配るファイルを作るスクリプトの検査が、開発機(x86_64)で終了コード 0 で終わる。
2. `actionlint` が、指摘なしで終わる。
3. `zizmor .github/workflows/` が、指摘なしで終わる。
4. `contents: write` を持つジョブが、タグと Release を公開するジョブだけである(ワークフローを読んで確かめる)。

ワークフローの実際の実行は、最初のリリースで人が行う。今回は実行しない。確かめられていないこととして、終了の報告に書く。
任せること: スクリプトの名前。配るファイルを作る検査を手順14のチェックに入れるかどうか。タグと Release を公開する方法(`gh release create` など)。ジョブの間の受け渡しの action。
止めて戻す条件: 開発機で、musl のリリースのビルドができない場合。

## Step 16 — 公開の前に、履歴を調べて報告する

目的: 全てのコミットの中身とメッセージから、公開の前に人が判断するものを探し、見つかった場所の一覧を終了の報告に書く。仕様: [リリース](../spec/release.md)の「決めていないこと」(履歴を書き換えるかどうかは、人が報告を見てから決める)。変更の合意の [公開の前に、履歴を調べて報告する](../changes/public-distribution.md#公開の前に履歴を調べて報告する)と、`決定:` の 168行。

- 対象は仮17。この作業ブランチのコミット(この計画と、計画のコミットを含む)も対象である。
- 探すもの: 秘密情報(鍵、トークン、パスワード)、ホームディレクトリなどのローカルのパス(`/home/<名前>`、`/Users/<名前>`、パッケージの置き場の絶対パスなど)、メールアドレス、非公開と思われるホスト名や URL、他のプロジェクトの名前と思われる語。コミットの中身(差分で足された行と消された行の両方)と、コミットメッセージを調べる。
- 他のプロジェクトの名前は、パスの中のディレクトリの名前、URL のリポジトリの名前、文書とメッセージの中の固有名詞から候補を拾う。当たるかどうかの判断は人がするので、迷うものは候補として一覧に入れる。
- 作者と committer のメールアドレスが全てのコミットにあることを、アドレスごとのコミットの数と一緒に報告に入れる。
- 一覧は、見つかったものごとに、種類、コミット、ファイル(メッセージなら「メッセージ」)、行の内容の要点を書く。秘密情報の値そのものは、報告に写さない(場所と種類だけを書く)。
- 作業の途中のファイルは、リポジトリの外に置く。報告を、リポジトリのファイルとして置かない。履歴を書き換えない(`git filter-repo`、`git rebase`、`git commit --amend`、ref の削除をしない)。
- この後に作業ブランチにコミットが足されたら、足された分を同じ方法で調べ直して、一覧に足す。

前提: 手順15(作業ブランチの他の変更が全てコミットされている)。
変えてよい範囲: なし(リポジトリのファイルも履歴も変えない)。
終わりの条件: 一覧と、調べた範囲(コミットの数、ref)、使った方法(コマンドと検索の語)が、終了の報告に書ける形でまとまっている。`git status` に、この手順で作ったファイルが出ない。
示し方: 成果物。終了の報告に書く一覧(リポジトリの外に置いた控え)。合意の確認は、人が終了の報告で読むことである。
任せること: 検索の道具と語(`git log --all -p` の検索、秘密情報を探す道具など)。一覧の並べ方。
止めて戻す条件: 今も有効と思われる秘密情報が見つかった場合は、他の一覧を待たずに、すぐに呼び出し元に知らせる(値は写さない)。

## Step 17 — 作業ブランチを push した後の、CI の実際の実行の確認

目的: 手順14のワークフローが、GitHub の上で x86_64 と aarch64 のジョブとして実際に通ることを確かめる。仕様: [CI](../spec/release.md#ci)。変更の合意の [push と pull request でチェックを実行する](../changes/public-distribution.md#push-と-pull-request-でチェックを実行する)の確認。

この手順は、実装する人(エージェント)は行わない。push と pull request の作成が要るので、オーケストレーターか人が、行うかどうかを決めて行う。

- 作業ブランチを push し、`main` への pull request を作る(CI は、`main` への push と pull request でだけ動く)。
- 実行のリンクと結論を、終了の報告に書く。aarch64 のランナーが private のリポジトリで使えなかったときは、そのことと、確かめられていない範囲(aarch64 でのビルドとテスト)を書く。
- 行わなかったときは、CI の実際の実行を、確かめられていないこととして終了の報告に書く。

前提: 手順16。
変えてよい範囲: なし。失敗したジョブを直すときは、手順14の範囲で直す。
終わりの条件: 実行のリンクと、ジョブごとの結論が控えてある。または、行わなかったことが控えてある。
示し方: 外部の確認。GitHub の Actions の、その pull request の実行で、x86_64 と aarch64 のジョブの結論が成功であることを見る。push は外に出る操作なので、オーケストレーターか人が行う。
任せること: なし。
止めて戻す条件: なし。

## 検証の対応

| 変更の合意の要求 | 示す手順 | 示し方 |
|---|---|---|
| ptest setup が拡張をビルドして置く | 4、5、11 | テスト(手順4、5)。サンプルの写しとコンテナでの1回の確認(手順11) |
| 合っている拡張があれば何もせず、合わなければ作り直す | 4、5 | テスト |
| ptest.toml のひな形を作る | 7 | テスト |
| --output で指定したファイルに置く | 9、11 | テスト。コンテナでの1回の確認 |
| ビルドできないときは、足りないものを示して止まる | 6 | テスト |
| 拡張を探す順と、php の種類ごとの置き場所 | 5、11 | `extension` の優先はテスト。2つの php は1回の確認 |
| 拡張が無いときとバージョンが違うときの案内を、ptest setup にする | 5 | テスト |
| .ptest/lib/current を、実行のたびに今のライブラリに向ける | 8、11 | テスト。PHPStan は1回の確認 |
| ptest setup の出力は英語で、--format に従う | 4、6、7、10 | テスト |
| スキルを、リポジトリの名前だけの指定で入れられる | 1、12 | `git ls-files -s` と apm の1回の実行 |
| スキルを、ptest setup を使う手順に書き直す | 12 | 人が差分を読む。コンテナでの1回の確認 |
| バージョンを1つにして、一致を確かめる | 3 | テスト |
| 変更履歴を置く | 2 | 人が読む |
| ライセンスを置く | 2 | 人が読む |
| push と pull request でチェックを実行する | 14、17 | `actionlint` と `zizmor`(手順14)。実際の実行は手順17 |
| リリースのワークフロー | 15 | `actionlint` と `zizmor`、配るファイルの検査。実際の実行は最初のリリースで人が行う |
| README を英語と日本語で置く | 13 | 人が読む |
| 公開の前に、履歴を調べて報告する | 16 | 人が終了の報告で読む |

仕様の節との対応: [入れ方](../spec/install.md)の `ptest setup` は手順4、6、7、8、9、10、スキルは手順1と12、PHPStan と IDE は手順8と11。[拡張の入れ方](../spec/extension.md#入れ方)と[使えないとき](../spec/extension.md#使えないとき)は手順4と5。[設定](../spec/config.md)の3つの節は手順5、7、8、9。[サーバーの起動](../spec/processes.md#サーバーの起動)は手順9と12。[使い方のスキル](../spec/usage-skill.md)は手順1と12。[リリース](../spec/release.md)は、バージョンが手順3、変更履歴とライセンスが手順2、入口の文書が手順13、CI が手順14、手順と配るものが手順15。[実行前のエラー](../spec/test-run.md#実行前のエラー)と[error の行](../spec/output.md#error-の行)は手順5と6、[setup の行](../spec/output.md#setup-の行)は手順4、7、9、10。

### 確認の手段が決まっていないもの

合意が確認の方法を挙げておらず、この計画でも確認を作らないもの。終了の報告に、確かめられていないこととして書く。

| 成功の条件 | 人が確かめる方法、または足せる検査 |
|---|---|
| リリースのワークフローが、そのバージョンのタグが既にあれば、何も作らずに失敗する | 最初のリリースの後に、同じバージョンのままワークフローをもう一度起動して、失敗することと、Release が変わらないことを見る。足せる検査: タグの有無を判定するスクリプトを、手元に作った空のリポジトリとタグのあるリポジトリに対して実行する検査 |
| リリースのワークフローが、チェックか配るファイルを作る処理の失敗の後に、タグも Release も公開しない | ワークフローのジョブの依存(`needs`)を人が読む。実際の失敗での確認は、リリースの実行でしかできない |
| dependabot の設定が、GitHub に受け付けられる | push の後に、リポジトリの Insights の Dependency graph の Dependabot の欄で、設定の誤りが出ていないことを見る |
| CI のイメージの Dockerfile とスクリプトが外から取得するものが、全て動かせない参照である(action と `FROM` の他) | 人が、Dockerfile とスクリプトの取得の行を読む。`zizmor` が見るのはワークフローだけである |
| `ptest setup` が、コンパイルに失敗したとき、`php-config` が失敗したとき、ビルドした拡張を読み込めないときに、終了コード 2 で拡張を置かない(合意の確認は、`cc` か `php-config` が無い場合だけを挙げている) | 人が、php の開発用のヘッダを外した環境(`php-config --includes` の指すディレクトリが無い環境)で `ptest setup` を実行して見る。足せる検査: 失敗する `cc` と `php-config` の代わりのコマンドを `PATH` に置いて実行する検査 |

| 種類の違う php の拡張が、既定の置き場所に並んで置かれる(合意の確認の2つの php は、仮1のとおり同じ種類なので、並ぶことは確かめられない) | 人が、種類の違う php(musl の `php:8.5-cli-alpine` など)のコンテナで `ptest setup` を実行し、`.ptest/ext/` の下にディレクトリが2つでき、どちらの php でも `ptest run --coverage` が動くことを見る |
| 設定の `php` がスレッド対応版のとき、`ptest setup` がビルドせずに実行前のエラーで終わる(合意の確認は、`opcache.enable_cli` の場合だけを挙げている) | 人が、スレッド対応版の php(`php:8.5-zts` のイメージなど)で `ptest setup` を実行して見る。足せる検査: 問い合わせに決まった答えを返す php(`crates/ptest-core/tests/fixtures/php/answering`)での検査 |

コンパイルの失敗などを検査にしないのは、失敗するコンパイラを検査のために作ることになるからである。

「ビルドは成功したが読み込めない拡張を残さない」ことは、合意が確認の対象にしないと決めている(`決定:` 161行)。

## 任せること(計画全体)

- 型、関数、モジュール、ファイルの名前と分け方。内部の構造と、補助の関数の切り出し。
- エラーと出力の文(英語と日本語の別、含めるものと含めないものは、各手順のとおり)。
- テストの支援コードの形(`PATH` の組み立て、バージョンの違う拡張のビルド、php の設定で拡張を読み込んでいる php の用意)。
- コミットの分け方(手順をまたいで1つにしない)。

入力の形、エラーにする条件、終了コード、作るファイルと作らないファイル、JSONL の項目は、任せない。計画と仕様のとおりにする。

## 止める条件(計画全体)

- 手順のとおりに作ると、変更の合意か仕様の文と食い違うと分かった場合(呼び出し元に戻す)。
- 計画の手順どうしが食い違うと分かった場合(呼び出し元に戻す)。
- push、タグの作成、ワークフローの起動、リポジトリの設定の変更、履歴の書き換えが要ると思われた場合(どれも行わずに、呼び出し元に戻す)。
- ネットワークから新しい道具を取得する必要がある場合のうち、手順が挙げていないもの(手順が挙げているのは、crate の取得、コンテナのイメージの取得、PHPStan の取得、Rust の musl のターゲットである)。

計画が決めていない判断は、止めずに、根拠の一番強い答えを仮の答えとして選び、覆す条件と一緒に呼び出し元に返す。

## テストのコマンド

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- 手順ごとに、その手順のテストだけを先に実行し(`cargo test -p ptest --test <名前>` など)、手順の終わりに上の3つを全て実行する。
- `php-config` が `PATH` に無い環境では、`PTEST_PHP_CONFIG` に `php-config` のパスを渡して実行する(手順の順番と前提)。
- 手順14の後は、イメージの中でチェックを実行するスクリプトも、手順の終わりに実行する。

## 作らないもの

変更の合意の[作らないもの](../changes/public-distribution.md#作らないもの)のとおり。この計画で特に注意するもの:

- `ptest setup` 以外のコマンドの出力の英語化。共通のエラーの行頭と文は、手順5で案内を直す文の他は変えない。
- リポジトリを public にする操作、push、タグ、最初のリリースの実行、履歴の書き換え。
- `.ptest/lib/` に残る古いバージョンのライブラリのディレクトリの掃除(`current` の向け直しのときにも消さない)。
- php の種類を分ける条件を、5つより増やすこと(仮1)。
- 拡張のソース(`ext/ptest.c`)の動きの変更。
