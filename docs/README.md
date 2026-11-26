# ドキュメント

ptest のドキュメントの入口。ディレクトリごとの役割と、現在有効な文書を示す。

| ディレクトリ | 役割 |
|---|---|
| `spec/` | 仕様。何を作り、何を満たせば完了かを書く |
| `plans/` | 実装計画。ブランチがマージされたら削除する |
| `notes/` | 調査や PoC の結果。内容が仕様に取り込まれたら削除する |

## 現在有効な文書

- [PoC の仕様](spec/poc.md):設計の前提になっている4つの仮説を、試作と測定で確認する
- [PoC の実装計画](plans/poc.md)
- [PoC のレポート](notes/poc/report.md):4つの仮説の合否と測定値。生データは [measurements.json](notes/poc/measurements.json)
- [用語集](../CONTEXT.md)
