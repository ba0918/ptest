# 仮説2の追加の計測: 読み込みだけの fork、短い上限、OPcache なし

[レポート](report.md)の「仮説2」で、fork 方式は新プロセス方式と 4件で判定が一致せず、時間の大半をタイムアウトの 8件が占めた。製品の方式を決める前に、次の3つを追加で測った。

1. **読み込みだけの fork 方式**: 計装済みコード(brick/math の `src/` の全ファイル)とテストの定義を読み込んだだけで、テストを1件も実行していない常駐ワーカーから、mutant ごとに fork する。
2. **短い上限**: テストごとの上限を「基準時間の10倍 + 0.1秒」にし、Rust 側が上限を過ぎたプロセスを止める。
3. **OPcache なし**: `opcache.enable_cli=0` の php(製品の php ワーカーと同じ)で測る。

## 結論

- 読み込みだけの fork 方式は、新プロセス方式と、5回とも 394件全部で判定(killed / survived と、その内訳)が一致した。不一致は 0件。上限と OPcache の3つの組み合わせの全てで同じだった。ウォームアップ済みの fork 方式は、これまでと同じ 4件(160、161、162、563)が5回とも一致しなかった。
- 上限を短くしても、判定が変わった mutant は無かった(3方式とも、5回とも、内訳まで同じ)。タイムアウトは同じ 8件のまま。
- 読み込みだけの fork 方式の時間は、OPcache ありの新プロセス方式に対して、全件の合計で 0.627 倍(短い上限)、0.826 倍(元の上限)。タイムアウトの 8件を除くと 0.449 倍(短い上限)。
- 仕様の閾値(新プロセス方式の半分以下)を満たしたのは、OPcache ありで、タイムアウトを除いた値だけだった。製品の php ワーカーと同じ OPcache なしの条件では、全件の合計で 0.766 倍、タイムアウトを除いて 0.619 倍で、どちらも満たさない。
- OPcache を無効にすると、新プロセス方式は速くなり(全件の合計で 0.836 倍、タイムアウトを除いて 0.758 倍)、読み込みだけの fork 方式はほぼ変わらなかった。そのため、OPcache なしどうしで比べた倍率は 0.766 倍(タイムアウトを除いて 0.619 倍)に縮まる。

## 計測の条件

| 項目 | 値 |
|---|---|
| OS | Ubuntu 24.04.5 LTS(WSL2、カーネル 6.18.58.1-microsoft-standard-WSL2) |
| CPU とメモリ | AMD Ryzen 7 9700X(WSL2 から見える論理 CPU は 10)、メモリ約 30 GB |
| PHP | 8.5.13(NTS)。レポートの測定(8.5.12)から上がっている。JIT は既定のまま無効 |
| Rust | rustc 1.100.0 |
| 日時と負荷 | 2026-12-01 16:51〜17:01(JST)。`/proc/loadavg` の1分平均は、開始時 0.93、終了時 1.33。条件ごとの実行の前後の値は生データの `loadavg_before` と `loadavg_after` にある。Docker のコンテナが 2つ動いていた(負荷は確認していない) |
| 対象 | brick/math 1.0.0 のテストが通る行にある mutant の全 394件。計装済みコード(`build/brick-both`)と通過記録の対応(`results/brick-covmap.json`)は、レポートの手順で作り直し、本体の checkout のものとバイト単位で一致することを確かめた |

php のコマンドライン(Nix ストアのパスは `<nix>/` と省略した):

```
OPcache あり  php -n -d opcache.enable=1 -d opcache.enable_cli=1 -d extension=<nix>/php-filter-8.5.13/lib/php/extensions/filter.so -d extension=<nix>/php-pcntl-8.5.13/lib/php/extensions/pcntl.so
OPcache なし  php -n -d opcache.enable=1 -d opcache.enable_cli=0 -d extension=<nix>/php-filter-8.5.13/lib/php/extensions/filter.so -d extension=<nix>/php-pcntl-8.5.13/lib/php/extensions/pcntl.so
```

それぞれ `poc/bin/php-cmd fork` と `poc/bin/php-cmd fork-noopcache` が出力する。OPcache なしの php で `var_dump(opcache_get_status(false))` が `bool(false)`(OPcache が動いていない)を出力することを確かめた。

### 方式と上限

この文書と生データでは、条件を「上限/方式」の名前で呼ぶ。long は元の上限、short は短い上限、short_noopcache は短い上限で OPcache なし。new_process は新プロセス方式、fork_warm はウォームアップ済み(テスト一式を1回実行し終えた状態)の fork 方式、fork_loadonly は読み込みだけの fork 方式を指す。

| 条件の名前 | 方式 | 上限 | 止め方 | php |
|---|---|---|---|---|
| long/new_process | 新プロセス方式 | 基準時間 × 10 + 1秒 | php の `pcntl_alarm(ceil(上限))` | OPcache あり |
| long/fork_warm | ウォームアップ済みの fork 方式 | 同上 | 同上 | OPcache あり |
| long/fork_loadonly | 読み込みだけの fork 方式 | 同上 | 同上 | OPcache あり |
| short/new_process | 新プロセス方式 | 基準時間 × 10 + 0.1秒 | Rust が SIGKILL | OPcache あり |
| short/fork_warm | ウォームアップ済みの fork 方式 | 同上 | 同上 | OPcache あり |
| short/fork_loadonly | 読み込みだけの fork 方式 | 同上 | 同上 | OPcache あり |
| short_noopcache/new_process | 新プロセス方式 | 同上 | 同上 | OPcache なし |
| short_noopcache/fork_loadonly | 読み込みだけの fork 方式 | 同上 | 同上 | OPcache なし |

- 新プロセス方式とウォームアップ済みの fork 方式は、`bin/h2-run` と同じ動作である(新プロセス方式は対象コードを先に読み込まず、オートロードに任せる)。使い回し方式は測っていない。
- 基準時間は、最初に別の常駐ワーカー(OPcache あり)のウォームアップで1回測り、8条件の全ての回で同じ値を使った。計測に使うワーカーとは別のプロセスなので、読み込みだけの fork 方式の親はテストを1件も実行していない。
- 短い上限の止め方: php はテストごとに、実行の直前と直後に、実行しているプロセスの pid とともに Rust へ知らせる(fork の子も、親と同じ標準出力に書く)。Rust は開始の知らせを受け取ってから「上限 + 0.01秒」経っても終了の知らせが無ければ、そのプロセス(新プロセス方式のプロセス、または fork の子)を SIGKILL で止め、timeout と判定する。`pcntl_alarm` は `ceil(上限) + 3`秒にして、Rust が止められなかったときの予備にした。今回は一度も使われなかった(短い上限の timeout 200回は全て Rust が止めた)。Rust が止めたのは、開始の知らせを受け取ってから 10.08〜10.20 ミリ秒だけ上限を過ぎた時点だった。
- 時間は、方式ごとに 394件を、ワーカー1つで順に実行した。5回それぞれで、8条件を上の表の順に1つずつ実行した。

## 再現

```
cd poc
composer install
mkdir -p results
bin/instrument-all brick
bin/php-run plain -- php/coverage-map.php brick --src build/brick-cover/src --meta build/brick-cover/meta.json \
    --out results/brick-covmap.json --mutants build/brick-both/meta.json
bin/h2-followup-run                                  # 8条件 × 5回、results/h2-followup.json
bin/h2-followup-run --runs 1 --only 160,388,364      # 一部の mutant だけ(results/h2-followup-trial.json)
```

[fork-followup.json](fork-followup.json) は `results/h2-followup.json` から、作業場所の絶対パスを省いたものである(テスト失敗のメッセージの中のパスは、作業場所からの相対パスにした。200バイトで切れて途中までしか無いものは「ホームディレクトリ以下を省略」に置き換えた)。

## 結果

### 判定

5回とも、条件ごとの判定の件数は同じだった。回によって判定が変わった mutant は、どの条件にも無かった。

| 条件 | killed | テスト失敗 | fatal error | タイムアウト | survived |
|---|---|---|---|---|---|
| new_process(3条件とも) | 264 | 254 | 2 | 8 | 130 |
| fork_loadonly(3条件とも) | 264 | 254 | 2 | 8 | 130 |
| fork_warm(2条件とも) | 260 | 250 | 2 | 8 | 134 |

### 判定の不一致(新プロセス方式と比べたもの)

同じ上限と同じ php の新プロセス方式と、5回それぞれで mutant ごとに比べた。

| 比べたもの | 不一致の件数 | mutant |
|---|---|---|
| long/fork_loadonly と long/new_process | 0 | なし |
| short/fork_loadonly と short/new_process | 0 | なし |
| short_noopcache/fork_loadonly と short_noopcache/new_process | 0 | なし |
| long/fork_warm と long/new_process | 4(5回とも) | 160、161、162、563 |
| short/fork_warm と short/new_process | 4(5回とも) | 160、161、162、563 |

4件はどれも、新プロセス方式ではテスト失敗、ウォームアップ済みの fork 方式では survived だった。

### 上限を短くしたことによる判定の変化

同じ方式の元の上限と短い上限を、5回それぞれで、内訳(テスト失敗、fatal error、タイムアウト、survived)まで比べた。

| 比べたもの | 判定が変わった mutant |
|---|---|
| long/new_process と short/new_process | 0件 |
| long/fork_warm と short/fork_warm | 0件 |
| long/fork_loadonly と short/fork_loadonly | 0件 |

### OPcache を無効にしたことによる判定の変化

同じく、短い上限の OPcache ありと OPcache なしを比べた。

| 比べたもの | 判定が変わった mutant |
|---|---|
| short/new_process と short_noopcache/new_process | 0件 |
| short/fork_loadonly と short_noopcache/fork_loadonly | 0件 |

タイムアウトになった mutant は、全ての条件で同じ 8件(388、395、411、426、460、461、468、498)。

上限に対する余裕: タイムアウトにならなかったテストの実行時間は、重いテスト(「modPow: 大きい数」、基準時間 0.108 秒、短い上限 1.178 秒)が最大 0.159 秒、それ以外(基準時間は最大 0.16 ミリ秒、短い上限は約 0.1 秒)が最大 0.017 秒だった。0.017 秒は新プロセス方式の値で、fork 方式では最大 0.002 秒だった。

### 時間

(a) は、方式ごとの全件の合計(fork 方式は親の起動、読み込み、ウォームアップを含む)。(b) は、タイムアウトになった 8件を除いた 386件の、mutant ごとの時間の合計(fork 方式の親の起動、読み込み、ウォームアップを含まない)。どちらも5回の中央値で、1件あたりは (a) を 394、(b) を 386 で割った。倍率は、同じ上限と同じ php の新プロセス方式に対するもの。

| 条件 | (a) 合計(秒) | (a) 5回の範囲 | (a) 1件あたり | (a) 倍率 | (b) 合計(秒) | (b) 1件あたり | (b) 倍率 |
|---|---|---|---|---|---|---|---|
| long/new_process | 27.61 | 27.53〜27.78 | 0.0701 | 1 | 8.530 | 0.02210 | 1 |
| long/fork_warm | 23.00 | 22.94〜23.07 | 0.0584 | 0.833 | 3.862 | 0.01001 | 0.453 |
| long/fork_loadonly | 22.80 | 22.74〜22.84 | 0.0579 | 0.826 | 3.763 | 0.00975 | 0.441 |
| short/new_process | 12.71 | 12.44〜13.24 | 0.0323 | 1 | 8.514 | 0.02206 | 1 |
| short/fork_warm | 8.15 | 8.10〜8.21 | 0.0207 | 0.641 | 3.894 | 0.01009 | 0.457 |
| short/fork_loadonly | 7.97 | 7.90〜8.00 | 0.0202 | 0.627 | 3.821 | 0.00990 | 0.449 |
| short_noopcache/new_process | 10.62 | 10.53〜10.89 | 0.0270 | 1 | 6.451 | 0.01671 | 1 |
| short_noopcache/fork_loadonly | 8.13 | 8.11〜8.20 | 0.0206 | 0.766 | 3.994 | 0.01035 | 0.619 |

OPcache なしの条件を、OPcache ありの短い上限の新プロセス方式(short/new_process)と比べると、short_noopcache/new_process は (a) 0.836 倍、(b) 0.758 倍、short_noopcache/fork_loadonly は (a) 0.640 倍、(b) 0.469 倍だった。上限を短くした新プロセス方式は、元の上限に対して (a) 0.460 倍、(b) 0.998 倍だった。

fork 方式の親の起動と読み込み(5回の中央値。親は回ごとに1回起動し、止まったことは無かった):

| 条件 | 起動と読み込み(秒) | ウォームアップ(秒) |
|---|---|---|
| long/fork_warm、short/fork_warm | 0.0165、0.0168 | 0.105、0.105 |
| long/fork_loadonly、short/fork_loadonly | 0.0169、0.0167 | なし |
| short_noopcache/fork_loadonly | 0.0090 | なし |

タイムアウトの 8件にかかった時間(1回目、mutant 1件あたり):

| 上限 | 5件(388、395、426、461、498) | 3件(411、460、468) | 8件の合計 |
|---|---|---|---|
| 元の上限 | 約 2.0 秒 | 約 3.0 秒 | 約 19 秒 |
| 短い上限 | 約 0.11〜0.12 秒 | 約 1.19〜1.20 秒 | 約 4.1〜4.2 秒 |

3件(411、460、468)は、重いテスト(基準時間 0.108 秒)で止まらなくなる mutant で、上限が元は 2.08 秒(`pcntl_alarm` は切り上げて 3 秒)、短くして 1.178 秒になる。短い上限でも、タイムアウトの 8件が (a) の約半分(fork 方式で 8.0 秒のうち約 4.1 秒)を占める。

## 観察できた原因

観察した事実:

- 不一致の 4件で、新プロセス方式と読み込みだけの fork 方式は同じメッセージで失敗した。160 は `BigInteger::zero(): Return value must be of type Brick\Math\BigInteger, null returned`、563 は `CalculatorRegistry::get(): Return value must be of type ...`。ウォームアップ済みの fork 方式では survived だった。
- 読み込みだけの fork 方式の親は、全ての対象ファイルを `require` したが、テストは実行していない。
- OPcache なしの基準時間を参考として別に測ると、テスト一式の合計が 0.109 秒から 0.130 秒になった(重いテストが 0.108 秒から 0.129 秒)。上限には OPcache ありの基準時間を使ったので、OPcache なしの条件では上限に対する余裕が少し減っているが、判定は変わらなかった。

これは、レポートの「不一致の原因として観察できたこと」(4件はどれも、一度作った値を覚えておく処理の `=== null` を `!==` に置き換えた mutant で、関数内の static 変数と静的プロパティにウォームアップで値が入る)と合う。ファイルを読み込むだけでは static 変数と静的プロパティに値が入らないので、読み込みだけの親から fork した子は、新しいプロセスと同じ状態でテストを始める。

推測(確かめていない):

- 読み込みだけの fork 方式が判定を新プロセス方式と揃えられるのは、対象コードがファイルの読み込みだけで状態を作らない場合に限られると考える。ファイルの最上位で関数を呼んだり静的プロパティに代入したりするコードがあると、読み込みの時点で状態ができうる。brick/math 以外のコードでは確かめていない。
- OPcache なしで新プロセス方式が速くなったのは、プロセスごとに OPcache の共有メモリを用意する費用が、394回の起動で積み重なったためと考える。OPcache の初期化の時間を、単独では測っていない。読み込みだけの fork 方式の親の読み込みが OPcache なしで速かった(0.0169 秒 → 0.0090 秒)ことも、同じ理由と考える。
- 短い上限でも判定が変わらなかったのは、brick/math のテストが、重いテスト1件を除いて 1ミリ秒未満で終わり、0.1 秒の余裕に対して十分短いためと考える。テストが上限の近くまでかかるコードでは、短い上限で判定が変わりうる。

## 仮の答え

計測の途中で決めたこと。括弧内は、こう言われたら変える、という条件。

1. **poc/rust を独立したワークスペースにした。** `poc/rust/Cargo.toml` に空の `[workspace]` を足した。リポジトリの中の worktree に置くと、cargo が外側の checkout の `Cargo.toml` を見つけ、その `exclude`(`poc`)に入らないとしてビルドを拒んだため。(「worktree の外でビルドする」と言われたら戻す)
2. **基準時間は、OPcache なしの条件にも OPcache ありの値を使う。** 8条件で上限を同じにするため。OPcache なしの基準時間は参考として記録した。(「条件ごとの基準時間で上限を決めるべき」と言われたら変える)
3. **短い上限の止め方。** Rust がテストの開始の知らせから「上限 + 0.01秒」で SIGKILL を送る。0.01 秒は、テストが上限の直前に終わったときに、終了の知らせが届く前に止めてしまうことを避けるための余裕。SIGKILL は、Rust の標準ライブラリに任意の pid を止める関数が無いため、libc の `kill` を直接宣言して呼んだ(crate は足していない)。場所: `poc/rust/src/bin/h2_followup.rs`。(「上限ちょうどで止めるべき」と言われたら余裕を 0 にする)
4. **短い上限でも `pcntl_alarm` を予備に残す。** Rust が止められなかったときに、止まらない子が残らないようにするため。秒数は `ceil(上限) + 3`。今回は使われなかった。
5. **判定の比較は5回全てで、内訳まで行う。** レポートの仮の答え4(1回目どうし、killed / survived だけ)より厳しくした。
6. **(b) で除く mutant は、全ての条件と全ての回で一度でもタイムアウトになったものの和集合。** 結果は全ての条件で同じ 8件だった。
7. **使い回し方式は測らない。** 依頼の範囲外のため。
8. **元の上限の 3方式も、この計測の中で測り直した。** 短い上限と同じ時間帯で比べるため。レポートの値(新プロセス方式 28.02 秒、fork 方式 23.27 秒)とほぼ同じだった。

## 測定していないこと

- brick/math 以外のコード。読み込みの時点で状態を作るコード。
- OPcache なしで、ウォームアップ済みの fork 方式と元の上限。
- OPcache の初期化の時間を単独で測ること。
- 測定中のマシンの負荷の内訳(他のコンテナの負荷)。
