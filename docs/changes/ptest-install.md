# 変更の合意: ptest を入れるスキルと、ptest.toml の extension

結果: エージェントにスキルを読ませると、手元の php か Docker のイメージに ptest の本体と拡張が入り、`ptest run --coverage` と `ptest mutate` が使えるようになる。

関わる永続の仕様: [入れ方](../spec/install.md)、[設定](../spec/config.md)、[ptest の拡張](../spec/extension.md)

## 要求

### ptest.toml の extension で拡張を読み込ませる

`ptest.toml` に `extension` を書くと、`--coverage` を付けた実行と `ptest mutate` で、本体がワーカーにそのファイルを拡張として読み込ませる。

- 成功の条件: 拡張を設定で読み込んでいない php で、`extension` にビルドした `ptest.so` のパス(プロジェクトのルートからの相対パスと、絶対パスの両方)を書くと、`ptest run --coverage` でカバレッジが取れ、`ptest mutate` で mutant が判定される。作り直したワーカーと `#[Isolated]` のテストのプロセスにも読み込まれる。
- 反例: `extension` を書いても、`--coverage` を付けない `ptest run` のワーカーに拡張が読み込まれてはならない。
- 確認: `crates/ptest/tests` の検査。検査の補助がビルドする `ptest.so` を `extension` に指定し、php には読み込みの指定を付けずに実行する。

### extension のファイルが無いとき

- 成功の条件: `extension` に指定したファイルが無いと、`ptest run --coverage` と `ptest mutate` は実行前のエラー(終了コード 2)になり、エラーに指定したパスが入る。
- 反例: `extension` のファイルが無くても、`--coverage` を付けない `ptest run` はエラーにならず、テストを実行する。
- 確認: `crates/ptest/tests` の検査。

### 拡張が既に読み込まれているとき

- 成功の条件: 利用者の php の設定で拡張を読み込んでいて、`extension` も書いてある場合、`ptest run --coverage` は php の warning を出さずにカバレッジを取る。
- 反例: 同じ拡張を2回読み込ませて、php の warning を出してはならない。
- 確認: `crates/ptest/tests` の検査。php に拡張の読み込みの指定を付けて起動し、`extension` も書く。

### ptest を入れるスキル

`skills/` の下に、ptest を入れるスキルを置く。[入れ方](../spec/install.md#入れるスキル)の流れのとおりに、本体を静的リンクのバイナリとしてビルドして置き、拡張をビルドして置き、`ptest.toml` に `extension` を書き、`ptest run --coverage` を確かめる。

- 成功の条件: このマシンで、スキルの手順のとおりに、(1) 手元の php に入れる場合と、(2) `php:8.5-cli` をもとにした Docker のイメージに入れる場合の両方で、サンプルのプロジェクトの `ptest run --coverage` が動き、カバレッジが出る。
- 反例: スキルが、php の拡張のディレクトリや php の設定ファイルに書き込めない環境(このマシンの nix の php など)で、そこに書き込もうとしてはならない。
- 確認: 人か、スキルを読んだエージェントが、このマシンで (1) と (2) を実行して見る。ローカルの php は読み取り専用の拡張のディレクトリを持つこのマシンの php を使う。

## 作るもの

- `ptest.toml` の `extension` の項目と、それを読む本体のコードと検査
- `skills/` の下のスキル

## 作らないもの

- 公開(リポジトリの公開、ライセンス、Packagist、リリースの CI)
- ビルド済みのバイナリや拡張を配る仕組み
- macOS の手順

## 任せたこと

- 決定: スキルは Agent Skills の形式(フォルダーと `SKILL.md`)で書く。Agent Skills は agentskills.io で公開されている共通の形式で、Claude Code、Codex CLI、Cursor などが読む。形式を選んでも中身の手順は同じで、後から変えるのも書き直すだけで済む。
- 決定: スキルはリポジトリの `skills/` の下に置き、利用者は自分のエージェントのスキルの置き場にコピーして使う。置き場所は動きを変えず、移すのはファイルの移動だけで済む。
- 決定: スキルの範囲は、本体を置く、拡張をビルドして置く、`ptest.toml` に `extension` を書く、`ptest run --coverage` が動くことを確かめる、まで。プロジェクトのテストを書くことは含めない。
- 決定: `extension` は、他のパスの項目と同じく、プロジェクトのルートからの相対パスでも書ける(`docs/spec/config.md` の「パスはプロジェクトのルートからの相対パス」に揃えた)。
- 決定: 利用者の php の設定で拡張が既に読み込まれていれば、`extension` は使わない。2回読み込ませると php が warning を出すためで、`docs/spec/extension.md` の「既に読み込まれていれば読み込みの指定を足さない」と同じ扱い。
- 決定: `extension` のファイルが無い場合は、`--coverage` を付けたときと `ptest mutate` でだけ実行前のエラーにする(`sources` と同じ扱い)。
- 決定: スキルが拡張を置く場所の既定は、プロジェクトの `.ptest/ext/ptest.so`。ptest は既に `.ptest/` を自分の作業の置き場に使っている。利用者はスキルに頼むときに変えられる。
- 決定: 静的リンク(`x86_64-unknown-linux-musl`)の本体でも速さは落ちない前提で進める。Laravel のサンプルの `ptest run`(900 件、ワーカー 10)を5回ずつ交互に実行し、glibc 版 1117〜1317 ms、musl 版 1034〜1138 ms で、遅くはならなかった。
- 決定: スキルの確認は、自動の検査ではなく、このマシンで手元の php と `php:8.5-cli` のコンテナ(Docker 29.10.1)の両方で、手順を実行して見る。スキルはエージェントへの手順書で、実際に流すのが確かめ方として素直なため。
