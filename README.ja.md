# ptest

[English](README.md) | 日本語

> **まだリリースがありません。** 下の入れ方のコマンドは、最初のリリース(v0.1.0)を GitHub Releases に
> 公開した後に動きます。それまでは、このリポジトリから
> `cargo build --release --target x86_64-unknown-linux-musl` でバイナリをビルドしてください。

ptest は PHP のテストランナーです。テストは `#[Test]` を付けた PHP の関数です。ptest はテストを見つけ、
複数の php のワーカーで並列に実行し、結果をテキストか、機械向けの JSONL で出します。

- テストごとの行と分岐のカバレッジ(`ptest run --coverage`)と、ファイルごとの内訳(`ptest coverage`)
- 変更が影響するテストだけの実行(`ptest run --affected`)
- mutation testing(`ptest mutate`)、fuzzing(`ptest fuzz`)、property-based testing
- テストが起動する別の php のプロセス、コンテナの中の php、常駐の `php -S` のサーバーのカバレッジ

検証の関数と属性は ptest に入っていて、composer の依存には何も足しません。
今のところ、ptest の出力は `ptest setup` を除いて日本語です。

## 動く環境

- Linux の x86_64 か aarch64
- PHP 8.5 以降(CLI)
- カバレッジ、`--affected`、`ptest mutate`、`ptest fuzz` を使うには、その php の `php-config` と C のコンパイラ
  (`cc`)。`ptest setup` が ptest の拡張をビルドするのに使います

テストが php のスレッドを作った場合(`parallel` 拡張など)、記録するのは php が起動したスレッドだけです。他の
スレッドで実行されたコードはカバレッジに入らず、そこでだけ実行されるコードの mutant は、通るテストが無い mutant
になります。カバレッジ、`--affected`、`ptest mutate`、`ptest fuzz` の実行でスレッドが作られたときは、そのことを
実行ごとに1回表示します。

## 入れ方

### 本体

ptest は静的リンクのバイナリで、どの Linux でも、どの Linux のコンテナイメージの中でも動きます。

[mise](https://mise.jdx.dev/) で入れる場合:

```sh
mise use -g github:ba0918/ptest
```

GitHub Releases から取得する場合:

```sh
curl -fsSL https://github.com/ba0918/ptest/releases/download/v0.1.0/ptest-0.1.0-x86_64-unknown-linux-musl.tar.gz \
  | tar -xz -C /usr/local/bin ptest
```

aarch64 では `x86_64` を `aarch64` に替えます。各 `tar.gz` の隣に `.sha256` のファイルがあります。Docker の
イメージには、同じ方法でバイナリを置きます。

### ptest の拡張: `ptest setup`

カバレッジ、`--affected`、`ptest mutate`、`ptest fuzz` には、C で書いた PHP の拡張である ptest の拡張が要ります。
プロジェクトのルートで `ptest setup` を実行すると、ptest に埋め込まれた拡張のソースを、テストを実行する php に
合わせてビルドし、`.ptest/ext/` の下に置きます。php の設定と、php の拡張のディレクトリには触りません。
他のコマンドと同じく、始めに設定を読むので、テストのディレクトリ(`ptest.toml` で変えていなければ `tests/`)が
要ります。

```sh
cd your-project
mkdir -p tests
ptest setup
```

`ptest.toml` が無ければ、`ptest setup` は全ての項目をコメントにした `ptest.toml` も作ります。ptest を更新した
後は、`ptest setup` を実行し直してください。

テストがコンテナの中の php を使う場合は、そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を
実行して、その php 用の拡張を置きます。

### コーディングエージェント向けのスキル

スキル `ptest`(テストの書き方、実行の仕方、結果の読み方)と `ptest-install`(Docker のイメージやコンテナの中の
サーバーを含めて、プロジェクトに ptest を入れる手順)は、[APM](https://github.com/microsoft/apm) で入れられます。

```sh
cd your-project
apm install --target claude,opencode ba0918/ptest
```

## 使ってみる

ソースのファイルとテストを1つずつ作ります。

```php
<?php
// src/price.php

function with_tax(int $price): int
{
    return intdiv($price * 110, 100);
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
function adds_ten_percent_tax(): void
{
    assert_eq(110, \with_tax(100));
}
```

テストを実行し、続けてカバレッジを取って実行します。

```sh
ptest setup
ptest run
ptest run --coverage
```

`ptest --help` は、コマンド、属性、検証の関数を並べます。

### PHPStan と IDE

`Ptest\` の関数と属性は `vendor/` にありません。静的解析と補完に見せるには、道具の設定に `.ptest/lib/current` を
書きます。PHPStan なら次のとおりです。

```neon
parameters:
  scanDirectories:
    - .ptest/lib/current
```

## ライセンス

[Apache License, Version 2.0](LICENSE-APACHE) か [MIT license](LICENSE-MIT) の、どちらかを選んで使えます。
