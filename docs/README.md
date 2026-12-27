# ドキュメント

ptest のドキュメントの入口。ディレクトリごとの役割と、現在有効な文書を示す。

| ディレクトリ | 役割 |
|---|---|
| `spec/` | 仕様。何を作り、何を満たせば完了かを書く |
| `plans/` | 実装計画 |
| `changes/` | 作業ブランチで実装する変更と確認方法 |
| `notes/` | 調査や PoC の結果。内容が仕様に取り込まれたら削除する |

## 現在有効な文書

### 製品の仕様(テスト実行の核)

- [テストの書き方](spec/test-writing.md):属性、検証、前準備と片付け、データを変えて繰り返すテスト
- [PBT のテスト](spec/pbt.md):値を取る関数、縮小、seed の保存と再現、`ptest mutate` での扱い
- [ptest fuzz](spec/fuzz.md):通過記録を使った入力の探索と再実行
- [テストの実行](spec/test-run.md):テストの発見、並列実行、異常時の動き、`ptest run` と `ptest list`
- [出力](spec/output.md):失敗の種別、JSONL 形式、text 形式、集計
- [ブラウザテスト](spec/browser.md):Chromium の操作、サーバー、並列実行と常駐
- [失敗時の診断](spec/diagnostics.md):通過した PHP の抜粋、成功例との比較、画面と通信
- [設定](spec/config.md):`ptest.toml`、準備ファイル、ptest が作るファイル
- [カバレッジ](spec/coverage.md):`--coverage` での計装と保存
- [カバレッジの内訳](spec/coverage-report.md):行と分岐の割合、穴のあるファイル、`ptest coverage` で通っていない位置を辿る
- [ダッシュボード](spec/dashboard.md):`ptest dashboard` で、通っていない行と分岐、残っている mutant を、ブラウザーでコードの上に見る
- [影響のあるテストの実行](spec/affected.md):`ptest run --affected` での、保存したカバレッジを使ったテストの選択
- [ptest の拡張](spec/extension.md):計装済みのコードを php に読み込ませる拡張
- [入れ方](spec/install.md):本体の入れ方、`ptest setup`、スキル、PHPStan と IDE
- [使い方のスキル](spec/usage-skill.md):ptest を使うエージェント向けのスキルの範囲と置き場所
- [リリース](spec/release.md):版、変更履歴、リリースの手順と配るもの、CI、ライセンス
- [別のプロセスのカバレッジ](spec/processes.md):子プロセス、コンテナの中の CLI、`php -S` と php-fpm のサーバーで通った行を、テスト、mutant、fuzz の試行の記録に入れる
- [mutation](spec/mutation.md):`ptest mutate` での mutant の実行と判定、確認済みの記録、差分の実行、速さの基準

### PoC

- [PoC の仕様](spec/poc.md):設計の前提になっている4つの仮説を、試作と測定で確認する
- [PoC のレポート](notes/poc/report.md):4つの仮説の合否と測定値。生データは [measurements.json](notes/poc/measurements.json)
- [mutation の仕様を決めるときに取った計測](notes/mutation-measurements.md):Laravel のサンプルでの時間、開いたソケットの検知、子の終了処理、行数を変えない切り替え、ファイル単位の子と先読みの計測、実行済みの親から fork する形の計測
- [用語集](../CONTEXT.md)
