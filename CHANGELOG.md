# 変更履歴

ptest の利用者に見える変更を、リリースごとに書く。まだリリースしていない変更は「Unreleased」の節にある。

## [Unreleased]

最初のリリースで届けるもの。

### テストの実行

- `#[Test]` を付けた PHP の関数をテストとして実行する `ptest run` と、対象のテストを一覧にする `ptest list`。PHP 8.5 以降(PHP 8.6 を含む)の CLI に対応し、スレッド対応版(ZTS)の php でも使える。
- テストは複数の php ワーカーで並べて実行する。データを変えて繰り返すテスト(`#[Cases]`、`#[CasesFrom]`)、別のプロセスで実行するテスト(`#[Isolated]`)、PBT のテスト(値を引数 `Ptest\Draw` から取るテスト)を書ける。
- 検証の関数(`assert_eq`、`assert_same`、`assert_throws` など)と属性は、本体に埋め込んだ PHP 側のライブラリが持つ。プロジェクトの composer に足すものは無い。
- 出力は text 形式と、機械が読む JSONL 形式(`--format jsonl`)から選べる。

### カバレッジ、mutation、fuzz

- `ptest run --coverage` で、テストごとの行と分岐のカバレッジを取る。`ptest coverage` で、保存したカバレッジの内訳をファイルごとに出す。
- `ptest run --affected` で、変更の影響を受けうるテストだけを実行する。
- `ptest mutate` で mutation テストを、`ptest fuzz` で通過記録を使った入力の探索を行う。
- テストが起動した別の php のプロセスや、コンテナの中の php、常駐の `php -S` のサーバーで通った行も、テストの記録に入れられる(`\Ptest\php_args()`、`\Ptest\process_headers()`)。
- これらの機能は ptest の拡張を使う。拡張は `ptest setup` で置く。テストが php のスレッドを作った場合、そのスレッドの中で実行されたコードは、カバレッジと mutant の判定に入らない(そのことを実行ごとに1回知らせる)。

### 入れ方

- 本体は、静的リンクのバイナリとして GitHub Releases で配る。対象は Linux の `x86_64-unknown-linux-musl` と `aarch64-unknown-linux-musl` である。
- `ptest setup` は、本体に埋め込んだ拡張のソースを、プロジェクトの php に合わせてビルドし、`.ptest/ext/` の下に置く。`ptest.toml` が無ければ、全ての項目をコメントにしたひな形を作る。php の設定ファイルと php の拡張のディレクトリには書き込まない。
- コンテナの中の php 用の拡張は、そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を実行して置く。
- PHPStan や IDE に `Ptest\` の関数と属性を見せるには、道具の設定に `.ptest/lib/current` を書く。
- エージェント(LLM)が読むスキル(使い方の `ptest` と、入れ方の `ptest-install`)は、`apm install ba0918/ptest` で入れる。
