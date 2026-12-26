# テストの書き方

本文の注意(`assert_eq` と `assert_same`、例外の確認の仕方)に加えて、テストを書くときに知っておくこと。
検証の関数と属性の全体は `.ptest/lib/current/src/functions.php` と `attributes.php` にある。

## テストの形

```php
<?php
namespace Tests\Cart;

use Ptest\Test;
use function Ptest\assert_eq;

#[Test]                       // #[Test('説明')] と書くと、その文字列を表示名にする
function empty_cart_total_is_zero(): void
{
    assert_eq(0, (new Cart())->total());
}
```

- テストは、`#[Test]` を付けた、名前空間かグローバルの関数である。クラスのメソッドやクロージャには付けられない(付けると実行前のエラー)。
- `ptest.toml` の `tests`(既定は `tests`)の下の `.php` ファイルなら、ファイル名は自由である。`#[Test]` の関数が1つも無いファイル(ヘルパーだけのファイル)は、テストファイルとして読み込まれない。
- テストの ID は名前空間込みの関数名(`Tests\Cart\empty_cart_total_is_zero`)である。`--filter` はこの ID の一部で絞る。
- テストのディレクトリと `sources` の中で、名前空間込みで同じ名前の関数やクラスが2つあると、実行前のエラー(終了コード 2)になる。ヘルパー関数も対象なので、テストファイルごとに名前空間を分ける。
- `use Ptest\Test;` を書き忘れた `#[Test]` は、実行前のエラーになる。
- 検証の関数(`assert_eq` など)は `use function Ptest\...;` で取り込むか、`\Ptest\assert_eq()` と書く。
- テストする対象のクラスは、[準備ファイル](#準備ファイル)で読み込む(オートローダーなど)。

## よく使う検証

比べる検証の引数は、期待した値、実際の値の順である。`assert_` で始まる検証の関数は、`assert_no_exception()` を除き、最後の引数に失敗時のメッセージを渡せる。

| 書き方 | 使う場面 |
|---|---|
| `assert_eq($expected, $actual)` | 値を中身で比べる。配列、連想配列、値オブジェクト、JSON をデコードしたもの |
| `assert_same($expected, $actual)` | 同じインスタンスであること。スカラーなら `===` |
| `assert_true($value)`、`assert_false($value)` | 値が `true`、`false` そのものであること(`1` や `'yes'` は失敗) |
| `assert_throws(クラス::class, fn() => ...)` | 例外が投げられること。投げられた例外を返すので、メッセージも確認できる |
| `#[Throws(クラス::class)]` | テスト本体が、そのクラスか子クラスの例外を投げること。メッセージは照合しない |
| `assert_no_exception()` | 例外が出ないことだけを確認するテストで、意図を示すために呼ぶ |
| `fail('理由')` | 常に失敗する |

つなげて書く形(`expect($x)->toBe(...)`)は無い。

## テストが失敗になる条件で、気づきにくいもの

- **検証なし**: 検証の関数を1回も呼ばずに終わったテストは失敗する。例外が出ないことだけを確認するなら `assert_no_exception()` を呼ぶ。`#[Throws]` のテストは対象外である。
- **warning と notice**: テストの間に PHP の warning か notice が出たら、検証が全て通っても失敗する(未定義の配列キーを読んだ、など)。`@` で抑えたものは数えない。deprecation は失敗にせず、件数だけ出す。`ptest.toml` で `fail_on_warning = false` にすると、warning と notice も件数だけになる。
- **検証の失敗を捕まえても消えない**: 検証の関数は、失敗した時点で ptest に記録してから例外を投げる。`try` / `catch` で捕まえても、そのテストは失敗のままである。

## 前準備と片付け

```php
use Ptest\BeforeEach;
use function Ptest\cleanup;

#[BeforeEach]
function setup(): void
{
    $db = open_test_db();
    cleanup(fn() => $db->rollBack());   // テストが成功しても失敗しても、後で実行する
}
```

- `#[BeforeEach]` の関数は、同じファイルのテストの前に、テスト1件ごとに実行する。他のファイルのテストには掛からない。全てのテストに掛ける前準備の仕組みは無い。
- `cleanup($fn)` で登録した処理は、テストの後に、登録の逆順で実行する。`#[BeforeEach]`、テスト本体、そこから呼ばれた関数の中で呼べる。
- 前準備で作った値をテストに渡す入れ物は `context()` にある(`functions.php` を読む)。static 変数やグローバル変数で渡さない。

## データを変えて繰り返すテスト

```php
use Ptest\{Test, Cases, CasesFrom};

#[Test]
#[Cases([[1, 100, 100], 'bulk' => [10, 100, 1000]])]
function total_is_quantity_times_price(int $qty, int $price, int $expected): void
{
    assert_eq($expected, total($qty, $price));
}

function price_cases(): iterable
{
    yield 'tax included' => [1, 100, 110];
}

#[Test]
#[CasesFrom('price_cases')]
function total_with_tax(int $qty, int $price, int $expected): void { /* ... */ }
```

- 組ごとに1件のテストとして実行し、結果も組ごとに出す。ID は `...total_is_quantity_times_price[0]`、`...[bulk]` のように、文字列のキーか位置が付く。
- `--filter` で組を1つだけ選べるのは `#[Cases]` のテストである。`#[CasesFrom]` の組は実行するまで分からないので、`--filter` は `[キー]` を除いた ID と照合し、当たれば全ての組を実行する。
- `#[Cases]` の引数は、配列をそのまま書く(定数や展開は使えない)。組の中の値には、`new Money(100)` のような式も書ける。計算で作るデータは `#[CasesFrom]` の関数で返す。
- `#[Test]`、`#[Skip]` の理由、`#[CasesFrom]` の関数名は、文字列をそのまま書く。`#[Throws]` は `クラス::class` で書く。

## スキップ

`#[Skip('理由')]` を付けたテストは実行せず、スキップに数える。理由は必須である。

## 準備ファイル

`ptest.toml` の `bootstrap`(既定は `vendor/autoload.php`。書かずにそのファイルも無ければ、準備ファイルなし)は、php ワーカーが起動時に1回読み込む。オートローダーの読み込みなど、ワーカーごとに1回で足りる準備を書く。テストごとの準備は書けない(テストファイルの `#[BeforeEach]` に書く)。

`sources` のコードで DB を作り、初期データを入れる準備も、準備ファイルで行う。準備ファイルの読み込み中に通った関数が変わると、`--affected` は、変更より前にカバレッジを保存したテストを全て選ぶ。最初に使うテストの中で1回だけ行うと、通った行はそのテストにしか入らず、変えても他のテストが選ばれない。

```php
<?php
// tests/bootstrap.php
require __DIR__ . '/../vendor/autoload.php';

Tests\Support\Database::$connection = new PDO('sqlite::memory:');   // 外の DB なら PTEST_WORKER で名前を分ける
App\Database::migrate(Tests\Support\Database::$connection);   // sources のコード
App\Database::seed(Tests\Support\Database::$connection);
```

## テストの間で残る状態

- 1つのテストファイルのテストは、同じ php ワーカーで、書いた順に実行する。static 変数、静的プロパティ、グローバル変数は、次のテストに残る。他のテストが残した状態に頼るテストは書かない。
- テストファイルどうしも、同じ php ワーカーで実行することがある(1つのワーカーが、複数のテストファイルを順に実行する)。テストファイルごとに新しいワーカーで実行するには、下の `isolate_files` を使う。
- 新しいプロセスで実行したいテスト関数には、`#[Isolated]` を付ける。プロセスはテスト関数ごとに1つで、データを変えて繰り返すテストの組は、全て同じプロセスで実行する(PBT のテストの試行も同じ)。
- テストの標準出力(`echo` など)は、失敗したテストでだけ結果に添える。

## 同じ名前のクラスを宣言するファイルがあるプロジェクト

`sources` の中の2つ以上のファイルが、同じ名前のクラス(インターフェース、トレイト、enum、関数も同じ)を宣言していると、`ptest run` と `ptest mutate` は、実行の前に次の警告を出す(JSONL では `kind` が `"duplicate_source_name"` の `notice` の行)。警告だけで、終了コードは変わらない。

```text
warning[duplicate_source_name]: class, interface, trait or enum name Foo is declared in 2 places in sources. Test files that run in the same php worker can load only one of them, so results can depend on the order of the test files. Set isolate_files = true to run each test file in its own worker, or leave out the unused declarations with sources_exclude.
  --> src/Foo.php:2
  --> src/old/Foo.php:2
```

php は、同じ名前のクラスを1つのプロセスに1つしか読み込めない。別々の宣言を読み込むテストファイルが同じワーカーで動くと、後のファイルが `Cannot redeclare class` で失敗するか、先に読み込まれた方のクラスを使う。どのファイルが同じワーカーになるかは実行ごとに変わるので、結果も変わり得る。直し方は次のどちらかである。

- 使っていない宣言(古い写し、生成したファイルなど)がある: `ptest.toml` の `sources_exclude` に書いて外す(`references/coverage.md`)。
- どちらの宣言も使っていて、テストしたい: `ptest.toml` に `isolate_files = true` と書く。テストファイルごとに新しいワーカーで実行するので、テストファイルごとに別の宣言を読み込める。1つのテストファイルの中で、両方の宣言を使い分けることはできない。別々のテストファイルに分ける。

`isolate_files = true` にすると、次のことも変わる。

- テストファイルごとにワーカーを起動して準備ファイルを読み込むので、遅くなる。必要なプロジェクトだけで使う。
- `workers` は、同時に実行するテストファイルの数の上限になる。`PTEST_WORKER` は 1 から `workers` までで、同時に実行しているテストどうしで重ならない。前のファイルのワーカーが終わった後に、次のファイルのワーカーが同じ番号を使う。
- ブラウザテストの専用ディレクトリのファイルと `ptest fuzz` には効かない。
- `ptest mutate` での注意は `references/mutate-fuzz-pbt.md` にある。
