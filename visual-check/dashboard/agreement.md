# ダッシュボードの画面の合意

`ptest dashboard` の2つの画面の、配置と見た目の合意。何を出すかは [ダッシュボードの仕様](../../docs/spec/dashboard.md) に、この変更の成功の条件は [変更の合意](../../docs/changes/dashboard.md) にある。

画面のサンプルは、`sample/` の HTML と `style.css` で描いたもので、画像は 1440 x 900 のウィンドウを写したものである。ダークの画像は `sample/` の直下、ライトの画像は `sample/light/` にあり、同じ名前が同じ状態を指す。HTML はダークで開き、右上の切り替えでライトになる。

どの画像でも、次は仮の内容である: ファイルのパス、ソースの文字列、割合と件数、テストの ID、記録した日時。`list-huge.png` と `list-huge-dir.png` は合成のデータで、上のバーの `Synthetic data` の札は、サンプルにだけある(製品には出さない)。

表の見出しの `▴` と `▾` は、決まった並びを示すだけで、並べ替える操作は無い。

`check/` は、実装のときに、製品の画面を写した画像と比べた結果を置く場所で、今は無い。

比べるときは、サンプルと同じ形の内容を出すプロジェクト(同じ行数の表、同じ状態の行と分岐と mutant、同じ長さのパス)を用意して、製品の画面を同じ大きさで写す。

## 一覧の画面

Level: appearance
Screen sample:

| 状態 | ダーク | ライト |
|---|---|---|
| 最初に開いた一覧(`app/` を開いた状態) | sample/list-dir.png | sample/light/list-dir.png |
| サブディレクトリ(`app/Services/`)を開いた | sample/list-top.png | sample/light/list-top.png |
| パスで絞った | sample/list-filter.png | sample/light/list-filter.png |
| ディレクトリが 40 あるプロジェクト | sample/list-huge.png | sample/light/list-huge.png |
| 3,000 ファイルのディレクトリ(ページ送り) | sample/list-huge-dir.png | sample/light/list-huge-dir.png |

(全て 1440 x 900)
Placeholder content: 上に挙げた仮の内容と、`Synthetic data` の札

- Success condition: 作った一覧の画面を、サンプルと同じ形の内容で写した画像が、上の 10 枚と合う。違う所は全て、比べる担当が合意の外と判断している
- Counter-example: 余白、文字の大きさ、色、バーの形の違いを、判断しないまま確認済みにする
- Counter-example: ダークだけを比べて、ライトを比べない
- Verification: `check/` の比べる確認と、比べる担当

## ファイルの画面

Level: appearance
Screen sample:

| 状態 | ダーク | ライト |
|---|---|---|
| 開いた直後(何も選んでいない) | sample/file-nothing-selected.png | sample/light/file-nothing-selected.png |
| mutant を出して、survived の mutant を選んだ | sample/file-mutants-on.png | sample/light/file-mutants-on.png |
| mutant を隠した | sample/file-mutants-off.png | sample/light/file-mutants-off.png |
| 通った行を選んだ | sample/file-line-selected.png | sample/light/file-line-selected.png |
| 記録の後に変わった関数がある | sample/file-stale.png | sample/light/file-stale.png |

(全て 1440 x 900)
Placeholder content: 上に挙げた仮の内容

- Success condition: 作ったファイルの画面を、サンプルと同じ形の内容で写した画像が、上の 10 枚と合う。違う所は全て、比べる担当が合意の外と判断している
- Counter-example: 通っていない行の背景、記号、`uncovered line` の文言、右の帯のどれかが、サンプルと違う形のまま確認済みにする
- Counter-example: 構文の色を、行の状態や mutant の記号と同じ色にする
- Verification: `check/` の比べる確認と、比べる担当

## サンプルに描いていない状態

次の状態はサンプルに無い。同じ見た目の決まり(色、文字、余白、記号)で作る。比べる対象にはしない。

- パスで絞った結果が、1ページの上限を超えるとき
- サブディレクトリとファイルの両方を持つディレクトリ
- 記録の後に変わった関数のあるファイルの、一覧での表示と、そのファイルを除いたディレクトリでの表示
- `ptest mutate` を実行し直す案内だけが出る関数(カバレッジは新しく、mutant の結果が古いか無い)
- 使える記録の無いテストがあるときの案内
- 起動した後のエラーの文面を出すページ
- 通っていない行などを選んだときの、テストの無い詳細
- `ptest mutate` の結果が無いときの案内
- 最初に OS の設定に合わせてテーマを選ぶ動き(サンプルの HTML は、いつもダークで開く)

## 分かっている点

- ライトの、通過記録を置かない行の行番号は、背景とのコントラストが 4.19:1 で、目安の 4.5:1 を下回る。合意した見た目なので、そのまま作る。
- 色覚の違いでの見分けやすさは、形でも区別できるようにしてあるが、シミュレーターでは確認していない。
