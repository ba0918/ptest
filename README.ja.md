# ptest

[English](README.md) | 日本語

ptest は PHP のテストランナーです。テストは `#[Test]` を付けた通常の PHP 関数として書き、ptest がテストを見つけて
複数の PHP ワーカーで並列に実行し、結果を英語のテキストまたは機械向けの JSONL(`--format jsonl`)で出力します。

- 配列、オブジェクト、複数行文字列に対する構造化差分と、失敗箇所の前後ソース行の表示
- テストごとの行と分岐のカバレッジ(`ptest run --coverage`)と、ファイルごとの未通過箇所の内訳(`ptest coverage`)
- 変更が影響しうるテストだけの実行(`ptest run --affected`)
- mutation testing(`ptest mutate`)、カバレッジ誘導の fuzzing(`ptest fuzz`)、property-based testing(`Ptest\Draw`)
- カバレッジと mutation testing の結果を、ブラウザーでコードの上に重ねて見るダッシュボード(`ptest dashboard`)
- テストが起動する別の PHP プロセス、コンテナ内の PHP、常駐の `php -S` と php-fpm のサーバーにまたがるカバレッジと mutation testing
- 検証の関数と属性はバイナリに内蔵されており、Composer の依存には何も追加しません

## 動く環境

- Linux の x86_64 または aarch64
- PHP 8.5 以降(CLI。NTS・ZTS の両方に対応)
- カバレッジ、`--affected`、`ptest mutate`、`ptest fuzz` を使うには、その PHP の `php-config` と C コンパイラ(`cc`)。
  `ptest setup` が ptest の拡張をビルドするのに使います

テストが PHP のスレッドを作った場合(`parallel` 拡張など)、記録するのは PHP が起動したスレッドだけです。他の
スレッドで実行されたコードはカバレッジに入らず、そこでだけ実行されるコードの mutant は、通るテストが無い mutant
になります。カバレッジ、`--affected`、`ptest mutate`、`ptest fuzz` の実行でスレッドが作られたときは、そのことを
実行ごとに 1 回表示します。

## 入れ方

### 本体

ptest は静的リンクのバイナリで、どの Linux でも、どの Linux コンテナイメージの中でも動きます。

[mise](https://mise.jdx.dev/) で入れる場合:

```sh
mise use -g github:ba0918/ptest
```

GitHub Releases から取得する場合:

```sh
curl -fsSL https://github.com/ba0918/ptest/releases/download/v0.2.1/ptest-0.2.1-x86_64-unknown-linux-musl.tar.gz \
  | tar -xz -C /usr/local/bin ptest
```

aarch64 では `x86_64` を `aarch64` に替えます。各 `tar.gz` の隣に `.sha256` のファイルがあります。Docker の
イメージには、同じ方法でバイナリを置きます。

下の ptest の拡張とコーディングエージェント向けスキルの導入は任意であり、通常の `ptest run` には不要です。そのまま[使ってみる](#使ってみる)へ進めます。

### ptest の拡張: `ptest setup`

カバレッジ、`--affected`、`ptest mutate`、`ptest fuzz` には、C で書いた PHP 拡張である ptest の拡張が必要です。
プロジェクトのルートで `ptest setup` を実行すると、ptest に埋め込まれた拡張のソースをテスト実行用の PHP に合わせて
ビルドし、`.ptest/ext/` の下に置きます。PHP の設定と PHP の拡張ディレクトリには触りません。
他のコマンドと同じく始めに設定を読むため、テストのディレクトリ(`ptest.toml` で変えていなければ `tests/`)が
必要です。

```sh
cd your-project
mkdir -p tests
ptest setup
```

`ptest.toml` が無ければ、`ptest setup` は全ての項目をコメントにした `ptest.toml` も作ります。ptest を更新した
後は、`ptest setup` を実行し直してください。

テストがコンテナ内の PHP を使う場合は、そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を
実行して、その PHP 用の拡張を置きます。

### コーディングエージェント向けのスキル

スキル `ptest`(テストの書き方、実行の仕方、結果の読み方)と `ptest-install`(Docker イメージやコンテナ内の
サーバーを含めてプロジェクトに ptest を入れる手順)は、[APM](https://github.com/microsoft/apm) で入れられます。

```sh
cd your-project
apm install --target claude,opencode ba0918/ptest
```

## 使ってみる

ソースファイルとテストファイルを 1 つずつ作ります。

```php
<?php
// src/price.php

function invoice(int $subtotal): array
{
    $tax = intdiv($subtotal * 10, 100);
    return [
        'subtotal' => $subtotal,
        'tax' => $tax,
        'total' => $subtotal + $tax,
    ];
}
```

```php
<?php
// tests/PriceTest.php

namespace Tests;

use Ptest\Test;

use function Ptest\assert_eq;

require_once __DIR__ . '/../src/price.php';

#[Test]
function calculates_invoice_with_ten_percent_tax(): void
{
    assert_eq(['subtotal' => 100, 'tax' => 10, 'total' => 110], \invoice(100));
}
```

テストを実行します。

```sh
ptest run
```

```text
 All tests passed in 1 file

 1 test  1 passed  0 failed  0 skipped  0 not run   12.4 ms  workers 1
 deprecations: 0  non-fatal warnings and notices: 0
```

カバレッジも取る場合は、最初に 1 回 `ptest setup` で拡張をビルドしてから `--coverage` を付けて実行します。

```sh
ptest setup
ptest run --coverage
```

`src/price.php` が 10% ではなく 8% の税額を返した場合、`ptest run` は値の構造化差分と失敗箇所のソース行を表示します。

```text
 ✗ tests/PriceTest.php                         1 test  ✗ 1

── Failure ──────────────────────────────────────────────

 ✗ Tests\calculates_invoice_with_ten_percent_tax  tests/PriceTest.php:13
   assert_eq: values are not equal
   - Expected
   + Actual
     [
       'subtotal' => 100,
   -   'tax' => 10,
   -   'total' => 110,
   +   'tax' => 8,
   +   'total' => 108,
     ]

   at tests/PriceTest.php:15
      13 │ function calculates_invoice_with_ten_percent_tax(): void
      14 │ {
   ➜  15 │     assert_eq(['subtotal' => 100, 'tax' => 10, 'total' => 110], \invoice(100));
      16 │ }

   Stack trace
   tests/PriceTest.php:15 Tests\calculates_invoice_with_ten_percent_tax

 1 test  0 passed  1 failed  0 skipped  0 not run   14.2 ms  workers 1
 deprecations: 0  non-fatal warnings and notices: 0
```

`ptest --help` は、コマンド、属性、検証の関数を一覧表示します。

### 結果をブラウザーで見る

結果を記録してから、ダッシュボードを起動します。

```sh
ptest run --coverage
ptest mutate
ptest dashboard
```

`ptest dashboard` は `http://127.0.0.1:<ポート>/` の URL を表示します。開くと、ディレクトリとファイルを辿りながら、通っていない行、
通っていない分岐の側、テストが検出しなかった mutant を、コードの上で確認できます。行を選ぶと、その行を通ったテストが出ます。
`ptest mutate` を実行していなければ、カバレッジだけを表示します。

ダッシュボードは保存した結果を表示するだけで、テストは実行しません。新しい結果を見るには、`ptest run --coverage` や `ptest mutate` を
実行し直して、ページを読み込み直します。接続できるのは同じマシンからだけです。ポートは `--port <番号>` で指定でき、Ctrl-C で終了します。

### PHPStan と IDE

`Ptest\` の関数と属性は `vendor/` にありません。静的解析と補完に見せるには、ツールの設定に `.ptest/lib/current` を
追加します。PHPStan なら次のとおりです。

```neon
parameters:
  scanDirectories:
    - .ptest/lib/current
```

## ブラウザテスト

PHP から Chromium を操作するには、Node.js を用意し、プロジェクトのルートで次を実行します。
通常の PHP テストと `ptest list` にはブラウザ環境は不要です。

```sh
npm install -D playwright
npx playwright install chromium
mkdir -p public tests/Browser src
```

`ptest.toml` の末尾に `[browser]` を 1 行追加します。既定では ptest が `php -S` で `public/` を配信し、
通常テストの後に `tests/Browser/` のテストを実行します。新規プロジェクトなら次の 2 ファイルを作成します。

```php
<?php
// public/index.php
echo '<h1>Welcome</h1>';
```

```php
<?php
// tests/Browser/Home.php
#[\Ptest\Test]
function home_page(): void
{
    $page = \Ptest\browser();
    $page->visit('/');
    $page->expectText('h1', 'Welcome');
}
```

テキストの検証には、指定した HTML 要素の `innerText` を使います。親を指定すると、`opacity:0` の子の文字も含まれることがあります。
見出し内のラベルが表示されるのを待つには、`$page->locator('h1 .status')->expectText('Ready')` のようにラベルを直接指定します。

`ptest run tests/Browser` で成功を確認したら、期待値を `Hello` に変えてもう一度実行します。
失敗すると実際の表示テキストが出ます。HTTP 4xx・5xx の応答があれば、その要約も出ます。
画面の抜粋、通信の一覧、実行した PHP 関数を調べるには、次を実行します。

```sh
ptest setup
ptest run tests/Browser --coverage --format jsonl --diagnostics source
```

`--diagnostics source` には `--format jsonl` と、`--coverage` または `--affected` が必要です。
`--compare <ID>` と `--source-bytes <数>` は診断時だけ使えます。
`--browser-resident` を付けると Chromium と PHP サーバーを再利用し、`ptest browser stop` で停止できます。
要素の検索、待機、HTTP の検証、ワーカーの分離は[ブラウザテスト](docs/spec/browser.md)を参照してください。

## PHPUnit との使い方の違い

ptest は既存の PHPUnit テストスイートとの互換性を目的としていません。日々の使い方での主な違いは次のとおりです。

| 項目 | PHPUnit | ptest |
|---|---|---|
| テストの形 | `TestCase` を継承したクラスのメソッド | `#[Ptest\Test]` を付けた通常の関数 |
| テストの発見 | ファイル名やメソッド名の規約、または `#[Test]` メソッド属性 | `tests/` 配下の `.php` を静的解析し、`#[Test]` 関数を収集 |
| 依存と設定 | Composer パッケージまたは PHAR。任意の `phpunit.xml` | バイナリ単体(`Ptest\` ライブラリ内蔵)。任意の `ptest.toml` と `bootstrap`(既定は存在すれば `vendor/autoload.php`) |
| 検証 | `$this->assert*()` メソッド | `Ptest\assert_*()` 関数(`assert_eq`、`assert_same`、`assert_throws` など) |
| 前準備と片付け | `setUp()` / `tearDown()` と `$this` のプロパティ | 同じファイルの各テストの前に実行される `#[BeforeEach]`、`Ptest\cleanup()`、テスト単位の型付き `Ptest\context(ClassName::class)` |
| データ駆動と分離 | `#[DataProvider]` とプロセス分離の属性 | `#[Cases]`、`#[CasesFrom]`、`#[Isolated]` |
| カバレッジと解析 | カバレッジに Xdebug や PCOV。mutation / fuzzing は別ツール | ptest 独自の C 拡張(`ptest setup`)で `--coverage`、`--affected`、`ptest mutate`、`ptest fuzz` を実行 |
| 実行と出力 | 既定は単一プロセス。text / JUnit 等 | 複数の PHP ワーカーによる並列実行を内蔵。text 形式と `--format jsonl` 形式 |

PHPUnit から移るときに押さえておきたい既定の挙動は次のとおりです。

- `assert_eq` はスカラーを厳密比較(`===`)し、連想配列のキー順は無視し、オブジェクトはクラスとプロパティの値で比べます。
  同一インスタンスの確認(`===`)には `assert_same` を使います。
- 検証を 1 回も呼ばずに終わったテスト(`#[Throws]` が付いたものを除く)は `no_assertion` として失敗します。
- 既定では PHP の warning と notice もテストの失敗になります(`ptest.toml` の `fail_on_warning = true`)。
- テスト用 DB などワーカーごとの準備は、最初に使うテストの中ではなく `bootstrap` のファイルで行います。1 回だけ動くコードの
  カバレッジは、それを動かしたテストにしか記録されないため、その準備に頼る他のテストを `--affected` が選べません。
  `bootstrap` の間に動いたコードが変わると、`--affected` は、変更より前にカバレッジを保存したテストを全て選びます。
- property-based testing は `Ptest\Draw` 引数を受け取る通常の `#[Test]` 関数として書き、`ptest fuzz` も同じテストをそのまま使います。

## ライセンス

[Apache License, Version 2.0](LICENSE-APACHE) か [MIT license](LICENSE-MIT) の、どちらかを選んで使えます。
