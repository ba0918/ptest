---
name: ptest
description: PHP のテストランナー ptest の使い方。ptest.toml があるプロジェクトで、テストを書く、テストを実行する、テストの結果を読む、カバレッジ(ptest run --coverage、ptest coverage)、影響のあるテストの実行(ptest run --affected)、ptest mutate、ptest fuzz、PBT を使うときに、最初に読む。検証の関数と属性の選び方、別のプロセス越しのテスト(php_args()、process_headers()、error[process])、--affected の限界、出力の読み方を扱う。ptest をプロジェクトに入れる作業は ptest-install スキルが扱う。
---

# ptest の使い方

ptest は、`#[Test]` を付けた PHP の関数をテストとして実行するテストランナーである。
この本文には、どの場面でも誤りにつながる注意と、使う順番を置く。場面ごとの詳しい内容は、最後の表のファイルを読む。

## 必ず守ること

### `--affected` の件数が 0 件でも、回帰が無いとは言えない

`ptest run --affected` は、保存したカバレッジ(どのテストがどの関数を通ったか)から、変更の影響を受けうるテストだけを選ぶ。次のコードは追えないので、変えても選ばれないことがある。

- テストが `\Ptest\php_args()` か `\Ptest\process_headers()` の値を付けずに動かした別のプロセスのコード(`proc_open`、`exec`、`shell_exec` で、値を付けずに `php src/cli.php` などを起動するテスト、値を付けずにサーバーへ送ったリクエスト)。そのプロセスで通った行は、どのテストのカバレッジにも入らない。値を付ければ追える(`references/processes.md`)
- 常駐の CLI ワーカー(キューのジョブを処理し続ける `php bin/app worker` など)で動くコード
- 文字列や変数でクラスを指すコード(`$name::RATE`、設定ファイルにクラス名を書く DI コンテナなど)
- static プロパティなどで、前のテストが作った状態を使うコード。DB の作成や初期データの投入を、最初に使うテストの中で1回だけ行う作りも当たる(通った行はそのテストにしか入らない)。この準備は `bootstrap` の準備ファイルで行う(`references/writing.md` の「準備ファイル」)
- `sources` とテストのディレクトリの外にあるファイルと、`sources` の中の `.php` 以外のファイル(テンプレート、fixture など)。`ptest.toml` の `affected_watch` に書けば、変わったときに全件を実行する

例: テストが `shell_exec` で、値を付けずに `bin/report.php` を起動して出力を検証するプロジェクトで、`bin/report.php` からだけ呼ばれる関数 `App\Report::header` を変えると、次のように出て終了コード 0 で終わる。それでも全件の `ptest run` では、その出力を検証するテストが失敗する。

```text
 Affected tests: running 0 of 2 (changed functions: 1; files with changes outside functions: 0)
 Warning: changed functions not covered by any test (1): App\Report::header
       Run all tests to check changes in processes without php_args() or process_headers(), long-running CLI workers, and untested code.
```

`Warning:` の行は、変わった関数を、保存したどのテストも通っていないときに出る。この行が出たら、全件の `ptest run` を実行する。行が出なくても、安全とは言えない。文字列や変数で指すクラス、前のテストが作った状態、`.php` 以外のファイルの変更では、この行は出ない。値を付けずに動かした別のプロセスのコードも、ほかのテストが同じ関数を同じプロセスで通っていれば、この行は出ない。

変えたコードがこの形で動く可能性があるとき、または変更が安全だと結論する前には、全件の `ptest run` を実行する。全件を実行できないときは、0 件や少ない件数を根拠にせず、追えていない理由を報告する。

### 別のプロセス越しのテストには値を付ける

`\Ptest\browser()` で ptest の専用サーバーにつなぐ場合は、起動と計装を ptest が行う。以下の値は自分で付けない。

ロジックは、テストから同じプロセスで呼んで確かめるのを基本にする。別のプロセス越し(子プロセスの php、`php -S` や php-fpm へのリクエスト)は、HTTP のルーティング、サーバーの起動時の処理、`php -r` で動かすスクリプトのように、そこでしか動かないコードを確かめるときに使う。

別のプロセス越しにするときは、起動する php のコマンドラインに `\Ptest\php_args()` の値を、リクエストに `\Ptest\process_headers()` の値を付ける。付けないと、そこで通った行はどのテストのカバレッジにも入らず、`--affected` も追えない。関数は、リクエストかプロセス1つにつき、送る直前に1回だけ呼ぶ。呼んだのに送らないと、`error[process]` で実行が止まる。書き方、`error[process]` の直し方、`ptest mutate` での扱いは `references/processes.md` にある。

### `assert_eq` と `assert_same` は比べ方が違う

- `assert_eq($expected, $actual)` は中身で比べる。連想配列のキーの並び順は見ない。オブジェクトは、同じクラスで全てのプロパティが等しければ等しい。ただし、日時(`DateTimeInterface`)は PHP の `==` で比べ、`ArrayObject` などの組み込みのクラスは要素などの中身も比べ、クロージャ、enum、中身を外から読めない組み込みのクラス(`DOMDocument` など)は同じインスタンスのときだけ等しい。数値、文字列、真偽値、null は `===` で比べる(`1` と `'1'` は等しくない)。リスト `[1, 2]` と `[2, 1]` は等しくない。
- `assert_same($expected, $actual)` は、オブジェクトでは同じインスタンスかどうか、それ以外では `===` で比べる。配列ではキーの並び順も一致が要る。
- JSON をデコードした配列や連想配列は `assert_eq` で比べる。`ksort` などで並べ直してから比べる必要は無い。`assert_same` は、同じインスタンスであることを確認したいときだけ使う。

### 例外は `assert_throws` か `#[Throws]` で確認する

`try` / `catch` と `fail()` を組み合わせて書かない。

```php
use Ptest\{Test, Throws};
use function Ptest\{assert_eq, assert_throws};

#[Test]
#[Throws(\InvalidArgumentException::class)]   // クラスだけを確認する
function rejects_zero_quantity(): void
{
    Pricing::total(['qty' => 0, 'unit' => 100]);
}

#[Test]
function rejects_zero_quantity_with_message(): void
{
    $e = assert_throws(\InvalidArgumentException::class, fn() => Pricing::total(['qty' => 0, 'unit' => 100]));
    assert_eq('qty must be positive', $e->getMessage());   // メッセージも確認するとき
}
```

検証の関数の失敗は、テストが `try` / `catch` で捕まえても失敗として残る。

### ptest の拡張が要る操作と、要らない操作

| 拡張が要る | 拡張が要らない |
|---|---|
| `ptest run --coverage`、`ptest run --affected`、`ptest mutate`、`ptest fuzz` | `ptest run`、`ptest list`、`ptest coverage`、`ptest dashboard` |

拡張が使えないと、拡張が要る操作は、テストを1件も実行せずに `error[extension]` を出して終了コード 2 で終わる。拡張が入っていないときは、次のように、実行した操作の名前と、拡張の要らない操作が出る。

```text
error[extension]: ptest mutate requires the ptest extension, which is missing from the configured PHP. Run ptest setup. Only ptest run (without --coverage or --affected), ptest list, ptest coverage and ptest dashboard work without the extension.
```

そのときは、利用者に確認してから、プロジェクトのルートで `ptest setup` を実行する。`ptest setup` は、ptest に埋め込まれた拡張のソースを設定の php でビルドして `.ptest/ext/` の下に置く。C のコンパイラと `php-config` が要り、無ければ足りないものを示して止まる。そのときは、出たメッセージを利用者に伝える。ptest を更新した後に、拡張のバージョンが違うというエラーが出たときも、`ptest setup` を実行し直す。ただし、エラーが `ptest setup` を案内していないとき(php の設定で読み込んだ拡張か、`ptest.toml` の `extension` のファイルが古いとき)は、`ptest setup` では直らないので、エラーの内容を利用者に伝える。`ptest coverage` は保存したカバレッジを読むだけなので、拡張が無くても使える。

## 検証の関数と属性の全体

このスキルには、よく使うものだけを書いている。`ptest --help` は、サブコマンドの書式に続けて、属性と関数の名前を一言の説明付きで並べる。引数を含む全体は、プロジェクトの `.ptest/lib/current/src/` の PHP のファイルを読む。`.ptest/lib/current` は、`ptest run` か `ptest setup` を1回実行するとできる(`ptest list` だけでは作られない)。

- `functions.php`: 検証の関数(名前空間 `Ptest`)、`cleanup()`、`context()`
- `attributes.php`: 属性(`#[Test]`、`#[Throws]`、`#[Cases]` など)
- `draw.php`: PBT で値を取る `Draw` の関数

## 使う順番

1. 作業の始めに、全件を `ptest run --coverage` で実行する。全件の結果を知り、`--affected` が比べるカバレッジを記録する。
2. コードやテストを変える。
3. 変えるたびに `ptest run --affected` で、影響のあるテストだけを実行する(上の 0 件の注意を守る)。
4. 最後に、全件を `ptest run` で実行する。次の作業でも `--affected` を使うなら、`ptest run --coverage` で記録を新しくしておく。

## 空のプロジェクトから最初の1件まで

composer に ptest を足す必要は無い。PHP 側のライブラリは ptest の本体に入っている。

```toml
# ptest.toml
tests = ["tests"]
sources = ["src"]
bootstrap = "bootstrap.php"   # 書かないと vendor/autoload.php(無ければ準備ファイルなし)
```

```php
<?php
// src/Calc.php(テストする対象)
namespace App;

final class Calc
{
    public static function add(int $a, int $b): int
    {
        return $a + $b;
    }
}
```

```php
<?php
// bootstrap.php(php ワーカーが起動時に1回読み込む)
require __DIR__ . '/src/Calc.php';
```

```php
<?php
// tests/CalcTest.php(tests の下ならファイル名は自由)
namespace Tests;

use App\Calc;
use Ptest\Test;
use function Ptest\assert_eq;

#[Test]
function adds_two_numbers(): void
{
    assert_eq(3, Calc::add(1, 2));
}
```

`ptest list` で `Tests\adds_two_numbers  (tests/CalcTest.php:10)` のように出れば、テストが見つかっている。`ptest run` で実行する。

## ブラウザテストと失敗時の診断

Node.js を用意し、プロジェクトのルートで `npm install -D playwright`、`npx playwright install chromium`
の順に導入する。未導入なら `ptest-install` の手順を案内する。`ptest.toml` の `[browser]` で有効にすると、
既定では ptest が `public/` を `php -S` で配信する。通常のテストと `ptest list` にブラウザ環境は要らない。
`public/index.php` が `<h1>Welcome</h1>` を表示する場合、`tests/Browser/Home.php` に次のように書く。

```php
<?php
#[\Ptest\Test]
function home_page(): void
{
    $page = \Ptest\browser();
    $page->visit('/');
    $page->expectText('h1', 'Welcome');
}
```

`ptest run tests/Browser` で実行する。`--browser-resident` で再利用し、`ptest browser stop` で停止する。
`expectText` は表示まで再試行する。即時検証は `$page->locator('h1')->assertText('Welcome')`。
`text()`、`waitForTextChange()`、テキストの検証は、指定した HTML 要素の `innerText` を使う。
親には `opacity:0` の子の文字も含まれ得る。子の表示を待つときは、親の `expectTextContains` や変更待ちで代用せず、
`$page->locator('h1 .status')->expectText('Ready')` のように変化する要素を直接指定する。
更新前と同じ値になり得る画面では、更新番号などが変わるのを待ってから検証する。

失敗時は元の失敗と HTTP 4xx・5xx の要約を読み、5xx があればアプリのログを確認する。
`ptest setup` 後、`ptest run tests/Browser --coverage --format jsonl --diagnostics source` で
失敗行の `diagnostics.functions` と `diagnostics.browser` (操作、パス、通信、画面抜粋) を読む。
`--diagnostics source` には `--format jsonl` と `--coverage` または `--affected` が必要。
`--compare <ID>` と `--source-bytes <数>` は診断時だけ使える。

## 人が結果を画面で見るとき

`ptest dashboard` は、保存したカバレッジと `ptest mutate` の結果を、人がブラウザーでコードの上に重ねて見るためのコマンドである。利用者が画面で見たいときに案内する。

- `ptest run --coverage` と `ptest mutate` の後に起動する。`ptest mutate` の結果が無ければ、カバレッジだけが出る。
- 出力の `Dashboard:` の行の URL を開く。ポートは `--port <番号>` で決められる。
- 見るだけで、テストは実行しない。記録し直した後は、ページを読み込み直す。
- 起動したまま動き続け、Ctrl-C で止まる。

エージェントが通っていない位置を調べるときは、ダッシュボードではなく `ptest coverage` を使う。

## 場面ごとに読むファイル

| 場面 | 読むファイル |
|---|---|
| テストを書く、直す(検証の選び方、前準備と片付け、データを変えて繰り返すテスト、warning と検証なしの失敗) | `references/writing.md` |
| テストを実行する、失敗の出力や JSONL を読む、`--affected` の結果を読む、終了コード | `references/running.md` |
| カバレッジの割合を読む、`ptest coverage` で通っていない行と分岐を辿ってテストを足す | `references/coverage.md` |
| `ptest mutate` の結果を読む、PBT のテストを書く、`ptest fuzz` を使う | `references/mutate-fuzz-pbt.md` |
| 子プロセスの php やサーバーへのリクエストを通すテストを書く、`error[process]` を直す | `references/processes.md` |
