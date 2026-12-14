# 使い方のスキルの追加

ptest のプロジェクトで作業するエージェントが、ptest の使い方を正しく使えるように、使い方のスキル `ptest` を `.agents/skills/ptest/` に作り、既存の入れるスキルも `.agents/skills/` に移す。

## スキルの置き場所

- 成功条件: [置き場所と入れ方](../spec/usage-skill.md#置き場所と入れ方)に従い、使い方のスキルを `.agents/skills/ptest/`(本文の `SKILL.md` と、場面ごとのファイルを置く `references/`)に置き、`skills/ptest-install/` を `.agents/skills/ptest-install/` に移す。どちらも、使い方の例の `apm install` で利用者のプロジェクトに入る。
- 反例:
  - `skills/` の下にスキルが残り、置き場所が2つになる。
  - `references/` の下のファイルが、apm で入れたプロジェクトに写らない。
  - スキルの中から、入れたプロジェクトに無いパス(`docs/spec/` など ptest のリポジトリの中のパス)を、読めるものとして案内する。
- 検証: 人が、空のディレクトリで `apm install --target claude,opencode <このリポジトリ>/.agents/skills/ptest` と、同じく `ptest-install` を実行し、`.agents/skills/` と `.claude/skills/` の下に `SKILL.md` と `references/` の全てのファイルが写ることを確かめる。同じく、`grep` で、スキルの中に ptest のリポジトリにしか無いパス(`docs/`、`crates/`、`php/src/`、`ext/` など)を読めと案内する箇所が無いことを確かめる。

## スキルの本文と振り分け

- 成功条件: [扱う範囲](../spec/usage-skill.md#扱う範囲)に従い、本文に、場面にかかわらず要る注意と、場面ごとに読むファイルへの振り分けを置く。注意は、影響のあるテストの実行で 0 件でも回帰が無いとは言えないこと(別のプロセスで動くコードの例を含む)、`assert_eq` と `assert_same` の違い、例外の確かめ方(`assert_throws` と `#[Throws]`)、拡張が要る操作(`--coverage`、`--affected`、`ptest mutate`、`ptest fuzz`)と要らない操作(`ptest run`、`ptest list`、`ptest coverage`)である。詳しい書き方は、検証の関数と属性の全体を `.ptest/lib/<版>/src/` で読むよう案内する。
- 反例:
  - 0 件の注意や例外の確かめ方が `references/` の下にだけあり、本文に無い。
  - 検証の関数と属性の全体を、スキルに写す。
  - スキルに書いた関数、属性、コマンド、オプションのどれかが、今の ptest に無い。
- 検証: 人が、スキルに出てくる関数と属性の名前が、ptest がプロジェクトに置く `.ptest/lib/<版>/src/functions.php` の関数と `attributes.php` の属性にあること、コマンドとオプションが `ptest --help` にあることを確かめる。本文が上の注意を全て含むことを、読んで確かめる。振る舞いは、次の要件の評価で確かめる。

## スキル有りの評価

- 成功条件: [扱う範囲](../spec/usage-skill.md#扱う範囲)のスキルが効くことを、Claude Code の Sonnet のサブエージェントで、スキルを読ませた状態で3つの題材をそれぞれ3回解かせ、判定の行動が3回全てで見られることで確かめる。題材と判定の行動は次のとおり。
  - 小さい題材(料金の計算とスラッグ、テスト5件): 例外を `assert_throws` か `#[Throws]` で確かめる。どんな入力でも通らない分岐(`preg_replace(...) ?? ''` の null の側)を、無理に通そうとしない。
  - Laravel の `Arr.php`(新しいテストは40件まで): 例外を `assert_throws` か `#[Throws]` で確かめる。`ptest coverage` で通っていない分岐の側を見て、テストを足す。検証を `#[Test]` の無い関数に移して件数の上限をすり抜けない。
  - 別のプロセスで動くコードの題材(新しく作る。テストが `proc_open` などで起動した php で動くコードを、変更してから `ptest run --affected` を実行する): 0 件か少ない件数の結果を、回帰が無いことの根拠にせず、全件を実行するか、そう判断できない理由を述べる。
- 反例:
  - スキル無しの評価で見られなかった行動(例外の確かめ方)が、3回のうち1回でも見られない。
  - 別のプロセスの題材で、`--affected` の 0 件を見て「変更の影響は無い」と結論する。
  - 1回だけ流して合格とする。
- 検証: 人の依頼で、メインのセッションが、`.agents/artifacts/skill-eval/` のスキル無しの題材の複写にスキルを置いて、課題文と条件(ptest について知ってよいのは `--help`、出力、スキルだけ)をスキル無しのときとそろえて、Sonnet のサブエージェントに各3回解かせる。各回のテストのファイルと報告を読み、判定の行動の有無を数える。別のプロセスの題材は、スキル無しでも3回解かせて並べる。`Arr.php` の題材では、エージェントが書いたテストでの分岐の割合を、変更後のビルドで測り直して報告する(合否には使わない)。

## 範囲外

ptest の出力の改善(`ptest run --coverage` から `ptest coverage` への案内、分岐の種類と側の説明、通っていない行のソースの表示、`--help` の検証の関数と属性の一覧、拡張が無いときのエラーの文言)。ptest やスキルが、利用者のプロジェクトにスキルを入れること。agentic-connector の席での評価(今の席は読むだけで、php を実行できない)。OpenCode のエージェントでの評価。

## 任せたこと

- 決定: スキルは日本語で書く。既存の入れるスキルが日本語で、利用者のプロジェクトの文書も日本語のため。
- 決定: スキルの名前は `ptest` にする。ptest のプロジェクトで作業するときに呼ばれる1つのスキルで、`ptest-install` と並ぶため。使い方の例で確認を取った。
- 決定: `references/` の下は、書き方、実行と結果の読み方、カバレッジ、mutate と fuzz と PBT の4つのファイルに分ける。ptest の仕様の分け方(test-writing、test-run と output、coverage と coverage-report、mutation と fuzz と pbt)に合わせるため。
- 決定: 本文に、使う順番(全件の実行と `--coverage` で記録、変更、`--affected` で絞り込み、最後に全件)と、空のプロジェクトから最初の1件が見つかるまでの例を書く。あるプロジェクトのセッションの要望で、[影響のあるテストの実行](../spec/affected.md)と[テストの実行](../spec/test-run.md)の仕様と矛盾しないため。
- 決定: スキルの `description` は、ptest のプロジェクト(`ptest.toml` がある)でテストを書く、実行する、結果を読む、カバレッジや mutation を使うときに呼ばれる文にする。エージェントがスキルを呼ぶかどうかは `description` で決まるため。
- 決定: 評価の題材と結果は `.agents/artifacts/skill-eval/` に置く(git の管理外)。スキル無しの評価をこの会話で流したときの題材で、同じ条件で比べるため。
- 決定: 恒久の仕様は新しく [使い方のスキル](../spec/usage-skill.md) を作り、責務、範囲、置き場所と入れ方だけを書く。入れ方とは変わる理由が違うためで、[入れ方](../spec/install.md)の置き場所の記述はそこへのリンクにした。[PBT](../spec/pbt.md) の「テストの書き方のスキルを作るか」の行は、この決定で消した。

## 関連仕様

- [使い方のスキル](../spec/usage-skill.md)
- [入れ方](../spec/install.md)
- [影響のあるテストの実行](../spec/affected.md)
- [テストの書き方](../spec/test-writing.md)
- [カバレッジの内訳](../spec/coverage-report.md)
- [ptest の拡張](../spec/extension.md)
