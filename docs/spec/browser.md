# ブラウザテスト

`ptest run` で PHP のテストから Chromium を操作し、HTTP 越しに実行した PHP もそのテストの記録に含める。

## 設定

利用者は Node.js を用意し、プロジェクトで `npm install -D playwright`、`npx playwright install chromium` を実行する。
計装する場合は [ptest setup](install.md) も必要になる。通常の PHP テストや一覧の取得だけならブラウザ環境は不要。

```toml
[browser]
directory = "tests/Browser"
public = "public"
router = "router.php"
workers = 2
allow_origins = ["http://127.0.0.1:5173"]
```

- `[browser]` がなければ通常のテストだけとして扱う。`directory` は [tests](config.md) 内の専用ディレクトリで、既定は `tests/Browser`。テストの探索範囲は広げない。
- `public` は公開ディレクトリ(既定 `public`)、`router` は任意の PHP ルーターファイル。パスはプロジェクトルート基準。`workers` は正の整数で既定 1。`allow_origins` は追加で許可する HTTP(S) のオリジンの配列で既定は空。
- 設定の誤り、必要な実行環境の不足や起動不能はテストの検証失敗と区別し、[終了コード 2](test-run.md) とする。
- 不正な `allow_origins` は通常テストを開始する前に拒否する。Playwright がなければプロジェクトで実行する `npm install -D playwright` と `npx playwright install chromium` を、Chromium だけがなければ後者を案内する。自動ではインストールしない。

## 実行と分離

専用ディレクトリに属するかは[テストの発見](test-run.md#テストの発見)で採用したパスで判断する。ファイルへのリンクを解決した先で分類し直さない。
対象を選んだ後、通常テストの片付けが済んでから専用ディレクトリのファイルを[ワーカーに配る](test-run.md#並列実行)。
並列数は `browser.workers`、全体のワーカー数、対象ファイル数の最小値。テストの準備から片付けまでこの制限に含める。
`--fail-fast` で停止したら次の段階も開始しない。

ワーカーごとに `php -S` を分け、ループバックの空きポートで起動する。E2E ワーカーは準備ファイルの読み込み前から、担当サーバーと同じ `PTEST_BROWSER_ID` を持つ。
値はプロジェクトルートの実パスに由来する小文字16進16桁、`_`、`PTEST_WORKER` の番号を連結する。同じ場所と番号なら再起動や `#[Isolated]` でも変えない。通常ワーカーには渡さない。

別の worktree との間で実行を直列化しない。アプリ側はこの ID で DB 名やキャッシュの接頭辞を分ける。
同じ接続先を固定したままでは分離できない。DB の作成、移行、テストデータの初期化と削除はプロジェクトが担い、ptest は `.env` を書き換えない。

## PHP からの操作

専用ディレクトリのテストで `\Ptest\browser()` を呼ぶと同じテスト内では同じページを返す。ほかのテストでは使えない。
Playwright のブラウザコンテキストをテストごとに作り、失敗時も破棄する。Cookie やローカルストレージを引き継がない。

```php
$page = \Ptest\browser();
$page->visit('/checkout');
$page->select('Product', 'bag');
$page->fill('Quantity', '2');
$page->fill('Coupon', 'STACK');
$page->click('Estimate');
$page->expectText('#total', '4886');
$page->expectPath('/checkout');
```

`visit` は管理下のサイト内のパスに移動する。`select` はラベルで選択欄を探して値を選び、`fill` はラベルで入力欄を探して入力する。
`click` はボタンのアクセシブルな名前で指定する。ラベルと名前は完全一致で一意に特定する。
`expectText` は CSS セレクタで指定した要素の表示テキスト、`expectPath` は現在の URL のパスを期待値と照合する。
ページの `back()`、`forward()`、`reload()` は履歴の前後への移動と再読み込みを行う。

### 操作対象を絞る

ページと検索結果のどちらにも、次のメソッドがある。検索結果は要素そのものではなく、テスト内で再利用できる検索条件である。
検索条件を作るときには待たない。条件を連結すると、直前の条件に一致した範囲の中を探す。
操作、取得、検証、待機のたびに現在の画面で検索し直す。再試行中に要素が置き換わった場合も同じである。

| メソッド | 探す対象 |
|---|---|
| `getByRole($role, $name = null)` | ロールとアクセシブルな名前。名前を省けばロールだけで探す |
| `getByLabel($label)` | ラベルに対応するフォーム要素 |
| `getByText($text)` | 表示テキスト |
| `getByTestId($id)` | `data-testid` の値 |
| `locator($css)` | CSS セレクタ |

名前・ラベル・テキストは完全一致。単一の対象が必要なときは複数一致を失敗とし、先頭を勝手に選ばない。
検索結果の `click()` でボタンやリンクを押し、`fill($value)` で入力、`select($value)` で選択する。
`check()` はチェックボックスとラジオボタンを選択し、`uncheck()` はチェックボックスの選択を解除する。`press($key)` は対象にキー入力を送る。

```php
$row = $page->getByTestId('order-42');
$row->getByRole('link', '編集')->click();
$page->expectPath('/orders/42/edit');
$page->getByLabel('通知する')->check();
$page->getByLabel('通知する')->assertChecked();
$memo = $page->getByLabel('備考');
$memo->fill('午前中');
$memo->press('Tab');
$memo->expectValue('午前中');
```

### 待機と検証

検索結果の `text()` は表示テキスト、`value()` は入力欄や選択欄の値を文字列で返す。
`attribute($name)` は属性値を文字列で返し、対象にその属性がなければ `null` を返す。`count()` は現在の一致数を整数で返す。
単一要素の取得は対象が現れるまで待つが、値が変わるのは待たない。`text()` はテキストを表示できる状態まで待つ。

`text()`、`waitForTextChange()`、`Text`・`TextContains` の待機と検証は、指定した要素を単位に表示を判定する。
対象自身や祖先の `display:none`、`opacity:0` などで対象が非表示なら、DOM に文字列があっても成功しない。
HTML 要素の値はブラウザの `innerText` を使う。子孫の文字を個別に取り除かないため、透明な子の文字も含まれることがある。
例えば `<div>old<span style="opacity:0">new</span></div>` では、`div` の値は `oldnew` になる。
`new` の表示を待つには、親の変更を待つ代わりに `$page->locator('div span')->expectText('new')` のように子を直接指定する。

対象の幅と高さが正なら、子孫の表示状態を追加で調べない。空文字もそのまま取得できる。
幅か高さがゼロで値が空文字でない場合だけ、対象の枠外に文字を表示できるかを調べる。
寸法がゼロの方向に `overflow:visible` があり、表示可能な文字に描画領域があれば、同じ `innerText` を使う。
`display:contents` の子は自身の枠を持たなくても文字の描画領域を使える。
値が空白だけなら `white-space:pre` などで保持された空白も判定に使う。空白以外の文字がある場合は、空白の描画領域だけでは成功しない。

次の条件に `expect`、`assert`、`waitFor` のいずれかを付けて呼び分ける。
`expect` は条件を満たすまで再試行する検証、`assert` は現在の状態を一度だけ判定する検証、`waitFor` は条件を満たすまでの待機である。
単一対象の `expect` と `waitFor` は再描画中の複数一致が解消するまで上限内で再検索する。`assert` やクリックなどの操作では複数一致を直ちに失敗とする。

| 対象 | 条件 |
|---|---|
| 検索結果 | `Visible()`、`Hidden()`、`Enabled()`、`Disabled()`、`Checked()`、`Unchecked()` |
| 検索結果 | `Text($text)`、`TextContains($part)`、`Value($value)`、`Attribute($name, $value)`、`Count($count)` |
| ページ | `Path($path)` |

`Text` は表示テキストの完全一致、`TextContains` は部分一致。対象がない場合、`Hidden` と `Count(0)` は成立するが、`Unchecked` や `Disabled` は成立しない。
`Count` は複数要素を扱う。即時検証は対象が現れるのも待たない。

```php
$page->click('Estimate');
$result = $page->locator('output');
$result->waitForVisible(timeoutMs: 2000);
$result->assertText('6000 / 1558 / 0 / 444 / 4886');
```

表示待ちだけで更新が分かるのは、結果が初めて現れる場合である。古い結果が残る画面では今回の処理が終わったことを別に確認する。
検索結果の `waitForTextChange($before)`、`waitForValueChange($before)`、`waitForAttributeChange($name, $before)` は、対象が存在し、取得値が指定した変更前の値と異なるまで待つ。待機開始時に変化済みでも成功する。

```php
// 結果の描画と一緒に更新番号を変えるアプリでは、金額が前回と同じでも確認できる。
$before = $result->attribute('data-revision');
$page->click('Estimate');
$result->waitForAttributeChange('data-revision', $before);
$result->assertTextContains('4886');
```

操作は実行可能になるまで待つ。待機を伴う呼び出しはそれぞれ既定で最大5秒待ち、末尾の任意引数 `timeoutMs` に正の整数でミリ秒を指定して上書きできる。
[テスト全体のタイムアウト](config.md) は延長しない。操作・待機・検証は値を返さない。
`expect` と `assert` で始まる検証は再試行回数によらず各1回の[検証](test-writing.md#検証)と数える。操作・取得・待機は数えない。
画面の検証の不一致は `assertion` とし、[失敗情報](output.md#失敗の内容)に操作、対象、期待値、実際値を含める。失敗後に画面を再取得して判定時の値を置き換えない。
対象なし、属性なし、表示テキストの検証での非表示は失敗の説明で区別し、実際値は文字列化した `null` とする。実際にある文字列は空文字や文字列の `null` も引用符付きで示す。
操作・取得・待機の時間切れは操作と対象を示す例外とする。

### HTTP ステータスの検証

```php
$page->expectHttpStatus(
    'POST', '/orders', 201,
    fn () => $page->getByRole('button', '保存')->click(),
    headers: ['X-Action' => 'save'],
    timeoutMs: 3000,
);
$page->getByRole('status')->expectText('保存しました');
```

`expectHttpStatus($method, $path, $status, $trigger, headers: [], timeoutMs: 5000)` は通信を1回検証する。
監視を開始してから引数なしの `$trigger` を1回だけ呼び出す。監視開始前に始まった通信、別の配信元は対象外。
管理下のサーバーへの新規リクエストを HTTP メソッドとパスで照合する。任意の `headers` はアプリが送るヘッダーの条件で、名前は大文字小文字を区別せず、指定した値が全て完全一致するものを選ぶ。リクエストに追加しない。

監視の期限は監視開始から数え、操作が戻り、一致した通信のステータスが判明したら監視を終える。期待値と違っても次の通信を待たない。
期限で監視を打ち切り、実行中の `$trigger` は中断しない。期限後に操作が成功しても監視の時間切れとする。操作自体の失敗は監視の失敗より優先する。
監視中の複数一致は失敗。終了後の通信は判定できないので、定期通信と区別できない場合は画面の更新番号などを使う。
通信の検証失敗は `assertion` とし、ステータスが確定した不一致だけに `expected` と `actual` を付ける。[失敗理由](diagnostics.md#ブラウザの情報)を示し、失敗時も監視を解除して後続の操作に持ち越さない。
通信の検証に成功しても描画完了は保証しない。固定時間や一定数の描画フレームの経過を、更新完了とはみなさない。

## 通信と計装

管理下のオリジンと明示的に許可した配信元だけにブラウザから接続できる。スキーム、ホスト、実効ポートで判定する。
転送の各段階、フレームや非同期通信にも適用する。許可した別オリジンにも計装ヘッダーを送らない。
最初の URL だけで判断すると、転送先にヘッダーが届くためである。

`ptest mutate` は[ブラウザテストを実行しない](mutation.md#通過記録を取る実行)。`ptest fuzz` も[ブラウザテストを対象にしない](fuzz.md#対象と指定)。
`--coverage` と `--affected` では ptest が専用サーバーに拡張を読み込ませ、初期表示から非同期更新まで、管理下で処理した全 PHP リクエストの [sources](coverage.md) の記録を発行元のテストにまとめる。
静的ファイルだけの配信に PHP の記録を要求しない。ルーターが動いたかどうかは URL の拡張子だけで判定しない。
終了時は新しい通信を止め、処理中の記録を回収してから結果を確定する。
中断された通信を成功とみなしたり、遅れた記録を次のテストに入れたりしない。発行済み ID の記録欠落や版の不一致は[実行中止](processes.md#記録が返ってこないとき)とする。
ただしテスト自体のタイムアウト・異常終了は既存の例外に従い、記録を集めず ID も確認しない。ブラウザ操作ごとの待機切れとは区別する。

## 常駐

通常は実行終了時にサーバーとブラウザを停止する。`--browser-resident` を付けた実行は必要時に自動起動し、その worktree で再利用する。
接続情報は `.ptest/browser/` に所有者だけが使える形で置き、停止済みの接続先は再利用しない。
使用中は再起動も自動停止もしない。同じ常駐環境を要求する別の実行や停止には、使用中と示して直ちに終了コード 2 を返す。
起動設定が変われば次の利用前に再起動する。専用サーバーでは OPcache を無効にし、編集直後のファイルとその実行の計装を使う。
起動設定にはサーバーが継承する環境変数も含む。追加・変更・削除を次の実行に反映し、同じ設定なら常駐環境を再利用する。

最後の利用終了から5分で停止する。`ptest browser stop` は現在の worktree の常駐環境を全ワーカー分停止し、停止済みを含め成功時は 0 を返す。
