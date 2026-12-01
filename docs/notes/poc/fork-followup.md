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

## DB 接続を持った親からの fork: 子の終わり方ごとの観察

[レポート](report.md)の「DB 接続を持った状態での fork(観察)」では、PostgreSQL で、親が PDO の接続を開いた状態で fork すると、子で接続し直しても、子が `exit(0)` で終わると親の接続が切れた。原因は「子の終了時に受け継いだ PDO オブジェクトが破棄され、共有しているソケットで接続が閉じられた」と推測していたが、確かめていなかった。

ここでは、準備ファイルで DB 接続を開いたワーカーから mutant ごとに fork し、子でテストを実行して終わる方式を採ったときに、親の接続が生き残る終わり方があるかを調べた。合否はつけない。

### 結論

- **PostgreSQL で親の接続が生き残る終わり方はあった。** 子が自分に SIGKILL を送る終わり方と、`pcntl_exec('/bin/true')` で別のプログラムに置き換わる終わり方では、子の使い方 4通りの全てで、100回続けて fork しても親の接続でクエリが成功した。`exit(0)` では、子の使い方にかかわらず、1回目の子が終わった時点で親の接続が切れた。
- **生き残っても安全とは限らない。** SIGKILL と `pcntl_exec` で、記録した項目に問題が見えなかったのは、子が DB に触らない場合、子が新しい接続だけを使う場合、親がトランザクションを使っていないときに子が親の接続で SELECT と自動コミットの INSERT をする場合だった。次の2つでは、子の操作が親のセッションに残った。
  - 子が親の接続でトランザクションを始めてコミットせずに終わると、サーバー側の接続はトランザクションの途中のまま残った。親のその後の INSERT は成功を返したが、1件もコミットされなかった(親がトランザクションを使っていない場合)。
  - 親がトランザクションの途中で fork し、子が親の接続で INSERT すると、子の行が親のトランザクションに入り、親の COMMIT でコミットされた(子がトランザクションを始めようとした場合も、PDO がそれを拒んで同じことになった)。
- **SQLite(ファイル)では、どの終わり方でも親の接続は使えた。** ただし `exit(0)` で、親がトランザクションの途中だった場合、親の COMMIT が `disk I/O error` で失敗した(行はコミットされていた)。SIGKILL と `pcntl_exec` では、この失敗は起きなかった。
- PostgreSQL のサーバー側の接続の数は、どの組み合わせでも増えていかなかった。

### 条件

| 項目 | 値 |
|---|---|
| PHP | 8.5.13(NTS)。pcntl、posix、PDO、pdo_sqlite、pdo_pgsql |
| SQLite | 3.54.0(ファイル。ジャーナルは既定の DELETE) |
| PostgreSQL | Docker の公式イメージ `postgres:17`(サーバー 17.11、`postgres@sha256:67f41722b7a8cbdb868a44a4995c846eddfdc2973bccb291ce937dce88ad5675`)。ポートは 127.0.0.1 にだけ公開し、接続と切断をログに書く設定(`log_connections`、`log_disconnections`)で起動した |
| 日時と負荷 | 2026-12-01 18:05〜18:18(JST)に2回続けて実行した。`/proc/loadavg` の1分平均は、開始時 0.45、終了時 0.50 |

php のコマンドライン(Nix ストアのパスは `<nix>/` と省略した。`poc/bin/php-cmd db-posix` が出力する):

```
php -n -d opcache.enable=1 -d opcache.enable_cli=1 -d extension=<nix>/php-filter-8.5.13/lib/php/extensions/filter.so \
    -d extension=<nix>/php-pcntl-8.5.13/lib/php/extensions/pcntl.so -d extension=<nix>/php-pdo-8.5.13/lib/php/extensions/pdo.so \
    -d extension=<nix>/php-pdo_sqlite-8.5.13/lib/php/extensions/pdo_sqlite.so \
    -d extension=<nix>/php-pdo_pgsql-8.5.13/lib/php/extensions/pdo_pgsql.so -d extension=<nix>/php-posix-8.5.13/lib/php/extensions/posix.so
```

posix は、子が自分に SIGKILL を送るのに使った。仕様の拡張の一覧には無い。

### 試したこと

組み合わせごとに新しい php を起動し、親で PDO の接続を開いて(エラーは例外にする設定)、テーブルを作って1行入れた状態から fork した。fork の時点で開いている PDO の接続は、観察する親の接続1つだけにした。確認用の接続(行の数、`pg_stat_activity`)は、子の終了を待った後に開いて、次の fork の前に閉じた。

子の終わり方:

| 名前 | 終わり方 |
|---|---|
| exit | `exit(0)`。PHP の終了処理(オブジェクトの破棄、shutdown 関数)を通る |
| sigkill | `posix_kill(posix_getpid(), SIGKILL)`。PHP の終了処理を通らない |
| exec | `pcntl_exec('/bin/true')`。`/bin/true` に置き換わり、それが終了コード 0 で終わる。posix 拡張を使わない終わり方として試した。全ての回で置き換わりに成功した(失敗したら SIGKILL で終わるようにしてあり、親からはシグナルで区別できる) |

PHP の終了処理を通るかどうかは、DB を使わない別のスクリプト(`poc/php/fork-end-check.php`)で確かめた。子で shutdown 関数とデストラクタを登録し、実行されたらファイルを書く。exit では両方が実行され、sigkill と exec ではどちらも実行されなかった。

子での接続の使い方:

| 名前 | 使い方 |
|---|---|
| none | DB に触らない |
| parent | 親の接続をそのまま使って、SELECT と INSERT を実行する |
| new | 新しい接続を開いて、そちらだけで SELECT と INSERT を実行する |
| parent_tx | 親の接続で `beginTransaction()` と INSERT を実行し、コミットせずに終わる |

これに、親のトランザクションの有無と fork の回数(1回、100回)を組み合わせた(2 DB × 3 × 4 × 2 × 2 = 96通り)。

- 親は、子が終わるたびに、同じ接続で SELECT と INSERT を実行する。親がトランザクションを使う場合は、fork の前に `beginTransaction()` と INSERT を実行し、最後の子の後に `commit()` する。使わない場合、親の INSERT は自動コミットである。
- 最後に、別の新しい接続から、行の種類ごとの数(コミットされた行)を数える。親の接続を閉じた後にも数える。
- PostgreSQL では、子が終わるたびに、親の接続のサーバー側の状態(`pg_stat_activity.state`。fork の前に親で `pg_backend_pid()` を取っておく)を記録する。サーバー側の接続の数(`backend_type = 'client backend'` で、確認用の接続自身を除く)は、fork の前、全ての子の後、親の接続を閉じて 0.5秒後に数える。
- SQLite では、ジャーナルのファイル(`-journal`)の有無を、子が終わった直後(親がクエリを実行する前)と、親のクエリの後に記録する。最後に `PRAGMA integrity_check` を実行する。
- SQLite の接続のロック待ちの上限(`PDO::ATTR_TIMEOUT`)は 1秒にした(既定は 60秒)。

### 再現

```
cd poc
POSTGRES_PASSWORD=<PoC 用の値> bin/db-fork-followup-run        # results/db-fork-followup.json
POSTGRES_PASSWORD=<PoC 用の値> bin/db-fork-followup-run -2      # 2回目(results/db-fork-followup-2.json)
bin/php-run db-posix -- php/fork-end-check.php                 # 終わり方ごとの shutdown 関数とデストラクタ
```

コンテナ `ptest-poc-pg-followup` を起動し、終わると削除する。ポートは `PTEST_PG_PORT`(既定 55433)で変えられる。1回に約 6分半かかる。その大半は、SQLite で親がトランザクションの途中のときに、子の新しい接続がロック待ちの上限(1秒)まで待つ時間である。

[db-fork-followup.json](db-fork-followup.json) は1回目の `results/db-fork-followup.json` そのものである。組み合わせごとに、1回目と最後の回の全ての記録、100回の集計(成功の数、最初の失敗、子のエラーの種類と数、サーバー側の状態の種類と数、ジャーナルが残っていた回数)、最後の確認を持つ。

### 結果

2回の実行で、全ての組み合わせの結果(成否、エラーの種類と数、行の数、サーバー側の状態、接続の数、ジャーナルの有無)が同じだった。fork が 1回と 100回でも、回数を除いて同じだった。以下の表は 100回の結果である。

#### PostgreSQL

| 子の終わり方 | 子の使い方 | 親の トランザクション | 子のクエリ | 子の後の親のクエリ | 親の COMMIT | コミットされた行 | サーバー側の状態(子の後) |
|---|---|---|---|---|---|---|---|
| exit | 4通りとも | なし・あり | parent と parent_tx は 1回目だけ成功(2回目以降は失敗)。new は 100回とも成功 | **1回目から失敗**(100回とも) | 失敗 | fork の後の親の行は 1件も残らない。子の行は、parent で親がトランザクションを使わない場合に 1回目の 1行、new で 100行が残った | 親の接続が無くなっている |
| sigkill・exec | none | なし | ― | 成功 | ― | 親の 100行 | idle |
| sigkill・exec | none | あり | ― | 成功 | 成功 | 親の 100行 + トランザクションの行 | idle in transaction(親のもの) |
| sigkill・exec | parent | なし | 成功 | 成功 | ― | 親の 100行、子の 100行 | idle |
| sigkill・exec | parent | あり | 成功 | 成功 | 成功 | 親の行に加えて、**子の 100行も親の COMMIT でコミットされた** | idle in transaction |
| sigkill・exec | new | なし | 成功 | 成功 | ― | 親の 100行、子の 100行 | idle |
| sigkill・exec | new | あり | 成功 | 成功 | 成功 | 親の行、子の 100行 | idle in transaction |
| sigkill・exec | parent_tx | なし | 1回目は成功。2回目以降は `beginTransaction()` が失敗し、INSERT は成功 | 成功 | ― | **親の 100行が 1件も残らない**(子の行も残らない) | idle in transaction(100回とも) |
| sigkill・exec | parent_tx | あり | `beginTransaction()` が失敗し、INSERT は成功 | 成功 | 成功 | 親の行に加えて、**子の 100行もコミットされた** | idle in transaction |

エラーの内容:

- exit の後の親の最初のクエリ: `SQLSTATE[HY000]: General error: 7 server closed the connection unexpectedly`。以降のクエリと COMMIT は `General error: 7 no connection to the server`。2回目以降の子が親の接続で実行したクエリも、同じ `no connection to the server` で失敗した。
- 子の `beginTransaction()`: `There is already an active transaction`。PDO が返したエラーで、サーバーには何も送られていない(と PDO のメッセージから考える)。

親の `inTransaction()`:

- sigkill・exec の parent_tx で親がトランザクションを使わない場合、親の最初のクエリの後から `true` を返し、最後まで `true` だった。2回目以降の子の `beginTransaction()` の失敗は、これを受け継いだためと考える。
- exit の後、接続が切れた親でも `true` を返した。

サーバー側の接続の数(確認用の接続を除く):

| 子の終わり方 | fork の前 | 全ての子の後 | 親の接続を閉じた後 |
|---|---|---|---|
| exit | 1 | 0 | 0 |
| sigkill・exec | 1 | 1 | 0 |

子の使い方が new の場合も、子が開いた接続は残らなかった(全ての子の後で 1)。

#### SQLite(ファイル)

| 子の終わり方 | 子の使い方 | 親の トランザクション | 子のクエリ | 子の後の親のクエリ | 親の COMMIT | コミットされた行 |
|---|---|---|---|---|---|---|
| 3通りとも | none | なし | ― | 成功 | ― | 親の 100行 |
| exit | none・parent・new・parent_tx | あり | parent は成功。new は INSERT が失敗、parent_tx は `beginTransaction()` が失敗 | 成功 | **失敗**(`disk I/O error`) | 親の行とトランザクションの行。子の行は無い |
| sigkill・exec | none・parent・new・parent_tx | あり | exit と同じ | 成功 | 成功 | 親の行とトランザクションの行。子の行は無い |
| 3通りとも | parent | なし | 成功 | 成功 | ― | 親の 100行、子の 100行 |
| 3通りとも | new | なし | 成功 | 成功 | ― | 親の 100行、子の 100行 |
| 3通りとも | parent_tx | なし | 成功 | 成功 | ― | 親の 100行。子の行は無い |

- 親がトランザクションの途中のとき、子の新しい接続の INSERT は `SQLSTATE[HY000]: General error: 5 database is locked`(ロック待ちの上限 1秒)、子の `beginTransaction()` は `There is already an active transaction` で失敗した。
- exit で親がトランザクションを使った場合、COMMIT は `SQLSTATE[HY000]: General error: 10 disk I/O error` で失敗した。それでも、別の接続からは親のトランザクションの行が見え、親の接続を閉じた後も残っていた。`integrity_check` は `ok` だった。
- ジャーナルのファイル:
  - exit で親がトランザクションの途中のとき、子が終わった直後にジャーナルのファイルが無かった(100回とも)。sigkill と exec では、親のトランザクションのジャーナルが残っていた(100回とも)。
  - sigkill と exec の parent_tx で親がトランザクションを使わない場合、子が終わった直後にジャーナルのファイルが残っていて(100回とも)、親のクエリの後には無くなっていた。子の行はコミットされなかった。
- `integrity_check` は、全ての組み合わせで `ok` だった。

### 分かったこと

観察した事実:

- PostgreSQL で親の接続が切れるかどうかは、子の接続の使い方ではなく、子の終わり方で決まった。PHP の終了処理を通る `exit(0)` では 4通りの使い方の全てで切れ、通らない SIGKILL と `pcntl_exec` では 4通りの全てで切れなかった。子が DB に触らない場合も、`exit(0)` で切れた。
- SIGKILL と `pcntl_exec` の結果は、全ての組み合わせで同じだった。
- 子が親の接続を使う場合、子の操作はサーバー側の同じセッションの操作として扱われた。子が始めたトランザクションは子が終わっても続き、親がトランザクションの途中なら、子の書き込みは親のトランザクションに入った。
- SQLite でも、`exit(0)` は親に影響した。親のトランザクションの途中で子が `exit(0)` すると、子が終わった直後に親のジャーナルのファイルが無くなり、親の COMMIT がエラーを返した。

推測(確かめていない):

- PostgreSQL の親の接続が切れるのは、子の終了処理で受け継いだ PDO オブジェクトが破棄され、libpq が接続を閉じる処理(サーバーへの終了の通知)を共有しているソケットで送るためと考える。終了処理を通るかどうかで結果が分かれたことはこれと合うが、子が何を送ったかは観察していない。サーバーのログ(`results/db-fork-followup-pg.log`。リポジトリには置いていない)の切断の行は、セッションの時間と接続元だけを記録していて、通知の有無は区別できなかった。
- SQLite の `disk I/O error` は、子の終了処理で受け継いだ接続が閉じられるときに、親のトランザクションを巻き戻すつもりでジャーナルのファイルを消し、親の COMMIT がそのジャーナルを消そうとして失敗したためと考える。巻き戻しの間に親が異常終了していたら、親のトランザクションの途中の書き込みを戻せなかったはずである。
- `pcntl_exec` の後、`/bin/true` が受け継いだソケットをどう扱ったか(close-on-exec で閉じられたかどうか)は確かめていない。どちらでも、ソケットはカーネルが閉じるだけで、サーバーへの通知は送られないと考える。

mutation テストの方式への意味(推測を含む):

- 準備ファイルで DB 接続を開いたワーカーから mutant ごとに fork するなら、子は PHP の終了処理を通らずに終わる(SIGKILL か `pcntl_exec`)必要がある。shutdown 関数も実行されないので、テストの後始末を shutdown 関数に頼るコードは動かない。
- 子の操作は親のセッションに残りうる。子が親の接続を使わない場合(DB に触らない、または子で接続し直す)は、記録した項目に問題が見えなかった。子が親の接続を使う場合、問題が見えなかったのは、親がトランザクションを使わず、子もトランザクションを使わない場合だけだった。テストを1件ずつトランザクションで囲んで巻き戻す書き方では、子がトランザクションを残したまま終わると、親のその後の書き込みがコミットされない。子が自分でトランザクションを巻き戻してから終わる場合と、子がクエリの途中で終わる場合は試していない。

### 仮の答え

1. **posix 拡張を読み込む条件 `db-posix` を足した。** 子が自分に SIGKILL を送るのに要るため。既存の `db` 条件は変えていない。場所: `poc/bin/php-cmd`。(「仕様の拡張だけで観察する」と言われたら、sigkill の組み合わせを外し、exec だけにする)
2. **posix を使わない終わり方は `pcntl_exec('/bin/true')` にした。** 終了処理を通らない方法として、pcntl だけで書けるのはこれだった。
3. **子の使い方 parent_tx は、PDO の `beginTransaction()` を使う。** 親がトランザクションの途中だと PDO が失敗を返すが、そのまま INSERT を実行して記録した。SQL の `BEGIN` を直接送る場合は試していない。
4. **SQLite のロック待ちの上限を 1秒にした。** 既定の 60秒では、親がトランザクションの途中で子が新しい接続から書き込む組み合わせが、100回で 100分かかるため。
5. **fork は 1回と 100回を別の親で実行した。** 1回の場合で COMMIT まで確かめ、100回の場合で繰り返しの影響を見るため。結果は回数を除いて同じだった。
6. **観察は2回実行し、全ての組み合わせで結果が同じことを確かめた。** 生データとして置いたのは1回目。

### 測定していないこと

- 子が親の接続でトランザクションを巻き戻してから(またはコミットしてから)SIGKILL で終わる場合。
- MySQL など、他の DB。PDO の永続的な接続(`PDO::ATTR_PERSISTENT`)。
- SQLite の WAL モード。
- 子が親の接続でクエリの途中(結果を読み切る前)に終わる場合。
- `exit(0)` の子がソケットで送ったデータ(パケットの取得)。

## fork の手段:pcntl と ptest の拡張

mutation テストのワーカーは ptest の拡張を必ず読み込む。fork、子の終了、回収を ptest の拡張に足した関数で行えば、ptest は pcntl と posix の拡張を要らなくなる。そこで、拡張に関数を足したものを作り、pcntl と posix を使う場合と同じように動くかを比べた。

### 結論

- 拡張に足した関数(手段 B)だけで、pcntl と posix を読み込まない php から、fork、子の終了、親の回収、子を止めることができた。比べた項目の全てで、pcntl と posix を使う場合(手段 A)と同じ結果だった。違いは、子の終わり方が親から見て「シグナル 9」か「終了コード 0」かだけである(A は子が自分に SIGKILL を送り、B は `_exit(0)` で終わるため)。
- 1回の時間(fork から、子の計算、子からの1行の受け取り、回収まで)の中央値は、5回の中央値で A が 667.0 マイクロ秒、B が 560.4 マイクロ秒だった。B は A より約 16% 短い。
- この差は、子の終わり方でも読み込む拡張でもなく、fork の関数の違いに対応していた。`pcntl_fork()` は子で `php_child_init()` を呼ぶ(下の「pcntl_fork が fork() の他にすること」)。B の fork に `php_child_init()` を足すと、A と同じ時間になった。
- 子で Fatal error が起きると、A でも B でも、親が登録した shutdown 関数が子で実行された。捕まえない例外では、デストラクタも実行され、親の出力バッファが子からも出力された。手段によらず、子の終わり方の関数を通らない終わり方では、PHP の終了処理を避けられない。

### 計測の条件

| 項目 | 値 |
|---|---|
| OS | WSL2 の Linux 6.18.58.1-microsoft-standard-WSL2(x86_64)。CPU とメモリは上の「計測の条件」と同じ |
| PHP | 8.5.13(NTS)。OPcache は `opcache.enable_cli=0`(製品の php ワーカーと同じ) |
| C コンパイラ | cc(Ubuntu 13.3.0-6ubuntu2~24.04.1) |
| 日時と負荷 | 2026-12-01 21:12:54〜21:12:58(JST)。`/proc/loadavg` の1分平均は開始時 0.74、終了時 0.84 |
| 親が読み込んだコード | brick/math 1.0.0 の `src/` の全 23 ファイル(全クラスを読み込んでから fork する) |

php のコマンドライン(Nix ストアのパスは `<nix>/`、リポジトリの場所は `<repo>` と省略した):

```
A、C、D  php -n -d opcache.enable=1 -d opcache.enable_cli=0 -d display_errors=stderr -d memory_limit=128M
         -d extension=<nix>/php-filter-8.5.13/lib/php/extensions/filter.so
         -d extension=<repo>/poc/build/ext-fork/ptest.so
         -d extension=<nix>/php-pcntl-8.5.13/lib/php/extensions/pcntl.so
         -d extension=<nix>/php-posix-8.5.13/lib/php/extensions/posix.so
B、E     A から pcntl と posix の2行を除いたもの
```

B と E の php で `extension_loaded('pcntl')` と `extension_loaded('posix')` が false であることを、実行のたびに記録した(生データの `extensions`)。A の php にも同じ `ptest.so` を読み込み、読み込む拡張の違いを pcntl と posix だけにした。

### 拡張に足した関数

`ext/` を `poc/build/ext-fork/` に写し(リポジトリには置いていない)、`ptest.c` にモジュールの関数として次を足した。`Ptest\Internal\Coverage` の静的メソッドにしなかったのは、`ptest.map` が無いときはクラスが登録されないためである。

| 関数 | 中身 |
|---|---|
| `ptest_fork(): int` | `fork()` をそのまま呼ぶ。親では子の pid、子では 0、失敗で -1 |
| `ptest_wait(int $pid): array\|int` | `waitpid($pid, &status, 0)`。`EINTR` なら繰り返す。`['pid', 'raw', 'exited', 'code', 'signaled', 'signal']` を返し、失敗で -1 |
| `ptest_exit_now(int $code): never` | `_exit(code & 0xff)`。PHP の終了処理を通らない |
| `ptest_kill(int $pid, int $signal): bool` | `kill()`。PHP の親が子を止める場合に要る(B の php には posix が無く、`posix_kill` を使えない)。上の「短い上限」のように Rust が pid で子を止めるなら要らない |
| `ptest_errno(): int` | 上の関数が最後に失敗したときの errno |
| `ptest_fork_child_init(): int` | 比べるためだけのもの。`fork()` の後、子で `php_child_init()`(`main/php_main.h` の PHPAPI)を呼ぶ |

B の php には `SIGKILL` の定数が無い(pcntl が定義する)ので、シグナルの番号は 9 と書いた。拡張を製品にするときは、定数も拡張で定義することになる。

ビルドのコマンド(`phpize` は PATH に無い。Nix ストアの php-8.5.13-dev の `php-config` でヘッダの場所を得て、`crates/ptest/tests/support/mod.rs` と同じ引数で `cc` を呼ぶ):

```
cd poc/build/ext-fork
cc -shared -fPIC -O2 -Wall -Wextra -Werror -DCOMPILE_DL_PTEST=1 -DZEND_COMPILE_DL_EXT=1 \
   $(<nix>/php-8.5.13-dev/bin/php-config --includes) -o ptest.so ptest.c
```

足したコードの要点(全体は `poc/build/ext-fork/ptest.c`。ビルドした `ptest.so` の SHA-256 は生データの `ptest_so_sha256`):

```c
PHP_FUNCTION(ptest_fork)
{
	pid_t pid;

	ZEND_PARSE_PARAMETERS_NONE();
	pid = fork();
	if (pid < 0) {
		ptest_last_errno = errno;
	}
	RETURN_LONG((zend_long) pid);
}

PHP_FUNCTION(ptest_wait)
{
	/* 引数の解析は省略 */
	do {
		got = waitpid((pid_t) pid, &status, 0);
	} while (got < 0 && errno == EINTR);
	/* 失敗なら -1。成功なら WIFEXITED / WEXITSTATUS / WIFSIGNALED / WTERMSIG を配列にして返す */
}

PHP_FUNCTION(ptest_exit_now)
{
	/* 引数の解析は省略 */
	_exit((int) (code & 0xff));
}

PHP_FUNCTION(ptest_kill)
{
	/* 引数の解析は省略 */
	if (kill((pid_t) pid, (int) sig) < 0) {
		ptest_last_errno = errno;
		RETURN_FALSE;
	}
	RETURN_TRUE;
}

static const zend_function_entry ptest_functions[] = { /* 上の関数 */ };
/* ptest_module_entry の関数の表(これまで NULL)に ptest_functions を置く */
```

### 方法

`poc/php/ext-fork-check.php` で比べた。手段は次の5つ。C、D、E は、A と B の時間の差がどこから来るかを分けるための補助で、時間だけを比べた。

| 手段 | fork | 子の終わり方 | 回収 | php |
|---|---|---|---|---|
| A | `pcntl_fork()` | `posix_kill(getmypid(), SIGKILL)` | `pcntl_waitpid()` | pcntl と posix あり |
| B | `ptest_fork()` | `ptest_exit_now(0)` | `ptest_wait()` | pcntl と posix なし |
| C | `pcntl_fork()` | `ptest_exit_now(0)` | `pcntl_waitpid()` | A と同じ |
| D | `ptest_fork()` | `ptest_exit_now(0)` | `ptest_wait()` | A と同じ |
| E | `ptest_fork_child_init()` | `ptest_exit_now(0)` | `ptest_wait()` | B と同じ |

1回の php の実行(ケース cycles)では、親が brick/math を読み込み、shutdown 関数とデストラクタを持つオブジェクトを登録し、ファイルを開き、`ob_start()` で `BUFFERED-<手段>` をバッファに溜めてから、次を 200回繰り返す。

1. `stream_socket_pair()` を作り、fork する。
2. 子は `BigInteger::of('123456789012345678901234567890')->multipliedBy($i + 1)` を計算し、結果を1行ソケットに書き、手段の終わり方で終わる。
3. 親は1行を読み、子を回収し、行の中身を確かめ、カウンタと配列に足し、開いたファイルに1行書く。

1回の時間は、手順 1 の前から手順 3 の回収までを `hrtime()` で測った。200回の後、親はカウンタ、配列、ファイル(先頭から読み直した行の数と、続けて書けること)を確かめ、バッファを出力する。

shutdown 関数とデストラクタは、実行したプロセスの pid の名前でファイルを書く。親の pid 以外の名前のファイルがあれば、子で実行されたことになる。標準出力に `BUFFERED-<手段>` が何回出たかで、子が親のバッファを出力したかを見る。どちらの確かめ方も、子を `exit(0)` で終える対照(ケース exit)で、ファイルができ、2回出力されることを確かめた。

5回それぞれで、A と B の順を入れ替え(1回目は A→B、2回目は B→A …)、その後に C、D、E を順を回して実行した。手段ごとに、200回の中央値と平均(全体の時間 ÷ 200)を回ごとに出し、5回の中央値を取った。

ケース cycles とは別に、手段 A と B で、子が1回だけ次のように終わる場合を見た。

- uncaught: 子で捕まえない例外を投げる(`Fatal error: Uncaught LogicException`)。
- oom: 子で `memory_limit` を 16M にして超える(`Fatal error: Allowed memory size ... exhausted`)。
- loop: 子が無限ループし、親が 100 ミリ秒後に SIGKILL を送る(A は `posix_kill`、B は `ptest_kill`)。

再現:

```
cd poc
php php/ext-fork-check.php --drive --runs 5 --cycles 200 --out ../docs/notes/poc/ext-fork-check.json
```

`--drive` を実行する php は、pcntl、posix、filter を読み込む設定のもの(この環境の `php`)で、拡張のパスをその設定から読み取る。生データ: [ext-fork-check.json](ext-fork-check.json)。

### 結果

1回の時間(マイクロ秒。5回の中央値。括弧の中は5回の値の範囲):

| 手段 | 1回の中央値 | 1回の平均 |
|---|---|---|
| A(pcntl_fork + SIGKILL) | 667.0(656.4〜724.4) | 738.6(732.3〜819.7) |
| B(ptest_fork + `_exit`) | 560.4(545.4〜608.8) | 637.6(623.4〜694.8) |
| C(pcntl_fork + `_exit`) | 660.0(629.6〜680.0) | 741.6(707.0〜773.7) |
| D(ptest_fork + `_exit`、pcntl と posix あり) | 556.7(534.0〜557.6) | 632.6(620.2〜637.8) |
| E(ptest_fork + `php_child_init()` + `_exit`) | 652.0(646.6〜696.3) | 736.6(729.3〜777.8) |

B の中央値は A の 0.84 倍。どの回でも、B と D は A、C、E より短かった。

ケース cycles の確かめた項目(A と B の 5回ずつ、補助の C、D、E も含めた全 25回で同じ):

| 項目 | 結果 |
|---|---|
| 子から受け取った行 | 200回とも期待どおり |
| 子の終わり方(親が回収で得たもの) | A は 200回ともシグナル 9。B、C、D、E は 200回とも終了コード 0 |
| 子で shutdown 関数とデストラクタが実行されたか | 実行されなかった(親の pid 以外のファイルは無い。親が終わった後も増えていない) |
| 親の状態 | カウンタ 200、配列 200件で中身も正しい。fork の前に開いたファイルに、子を回収するたびに1行ずつ書き、最後に先頭から読み直して 200行あった |
| 親のバッファの出力 | 標準出力に1回だけ出た |
| 親自身の終了処理 | 親が終わったとき、親の pid の名前で shutdown とデストラクタのファイルができた |

子が1回だけ終わる場合(A と B で同じ結果):

| ケース | 回収で得たもの(A、B とも) | 子で shutdown 関数 | 子でデストラクタ | 親のバッファの出力の回数 |
|---|---|---|---|---|
| exit(対照) | 終了コード 0 | 実行された | 実行された | 2 |
| uncaught | 終了コード 255 | 実行された | 実行された | 2 |
| oom | 終了コード 255 | 実行された | 実行されなかった | 1 |
| loop(親が SIGKILL) | シグナル 9 | 実行されなかった | 実行されなかった | 1 |

loop で `ptest_kill` と `posix_kill` はどちらも true を返した。`ptest_wait` の結果は `['raw' => 9, 'exited' => false, 'code' => null, 'signaled' => true, 'signal' => 9]` で、`pcntl_waitpid` と `pcntl_wif*` から作った値と同じだった。

### pcntl_fork が fork() の他にすること

php-src のソースは Nix ストアに無く、読んでいない。代わりに、計測で読み込んだ `pcntl.so`(`<nix>/php-pcntl-8.5.13/lib/php/extensions/pcntl.so`)と、計測で動いた php 本体(`php` のラッパーが実行する `.php-wrapped` のリンク先の `<nix>/php-8.5.13/bin/php`)を `objdump -d` で逆アセンブルした。

観察したこと:

- `zif_pcntl_fork` は、引数が無いことを確かめ、`fork()` を呼ぶ。戻り値が 0(子)なら `php_child_init()` を呼ぶ。-1 なら別の場所で errno を pcntl のグローバル変数(`pcntl_get_last_error()` が返すもの)に入れ、errno の値(11、12、38 など)ごとに警告(`php_error_docref`、E_WARNING)を出す。その他は pid を返す。
- `php_child_init()` は `refresh_memory_manager()` を呼び、続けて `php_clear_stat_cache()` を呼ぶ。`refresh_memory_manager()` は `zend_mm_refresh_key_child()` を呼ぶだけである。

推測(確かめていない):

- `zend_mm_refresh_key_child()` は、名前から、PHP のメモリ管理が使う鍵(解放済みの領域の管理に使う値の保護)を子で作り直すものと考える。中身は逆アセンブルしていない。
- A と B の時間の差(中央値で約 100 マイクロ秒)は、この `php_child_init()` の分と考える。E(B の fork に `php_child_init()` を足したもの)が A と同じ時間になり、C(A の終わり方を `_exit` にしたもの)と D(B を pcntl と posix ありの php で実行したもの)は差を変えなかったことと合う。ただし、`php_child_init()` の中のどれに時間がかかるかは測っていない。
- B の子は `php_child_init()` を呼ばないので、親と同じメモリ管理の鍵と、親の stat のキャッシュを持ったままになる。今回の確かめた項目では違いが見えなかった。鍵は、メモリを壊す不具合を突かれにくくするためのものと考えるので、子がすぐ終わるなら影響は小さいと考えるが、確かめていない。製品で ptest の拡張から fork するなら、`php_child_init()` を呼ぶかどうかは、この約 100 マイクロ秒と引き換えに決めることになる。

### 測定していないこと

- `php_child_init()` を呼ばない子で、メモリ管理の鍵と stat のキャッシュを親から受け継ぐことの影響。
- `ptest.map` を指定した(計装済みのコードに差し替える)状態での B。今回は `ptest.map` を指定しておらず、拡張のファイルの読み込みのフックは入っていない。
- ZTS の php。
- 足した関数の失敗の場合: `ptest_fork()` と `ptest_wait()` が -1 を返す場合、`ptest_kill()` が false を返す場合、そのときの `ptest_errno()`。
- 子で Fatal error が起きたときに PHP の終了処理を避ける方法(例えば、子で親の shutdown 関数を外す関数を拡張に足すこと)。
- DB 接続を持った親(上の節)での B。
