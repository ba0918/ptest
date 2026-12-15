---
name: ptest-install
description: PHP のテストランナー ptest を、利用者のプロジェクトで使える状態にする。ptest のリポジトリから本体を静的リンクのバイナリとしてビルドして置き、ptest の拡張を利用者の php(手元の php か Docker のイメージの php)でビルドしてプロジェクトの .ptest/ext/ptest.so に置き、ptest.toml の extension にそのパスを書き、最後に ptest run --coverage が動くことを確かめる。テストがコンテナの中の php や常駐の php -S のサーバーにつなぐプロジェクトでは、そのイメージの php で拡張をビルドして .ptest/share/ptest.so に置き、ptest.toml の [[containers]] とサーバーの起動の仕方を利用者に示してから変える。Linux だけに対応する。「ptest を入れて」「ptest をこのプロジェクトで使えるようにして」「ptest を Docker のイメージに入れて」と頼まれたときに使う。プロジェクトのテストを書くことは含めない。
---

# ptest を入れる

利用者のプロジェクトで `ptest run` と `ptest run --coverage`、`ptest mutate` を使えるようにする。
この文書は、エージェントが読んで実行する手順書である。エージェントを使わない人は、同じ手順を自分で実行する。

## 守ること

- 対応するのは Linux の x86_64 だけである。`uname -s` が `Linux` でないか、`uname -m` が `x86_64` でなければ、
  そこで止めて利用者に伝える。
- php の拡張のディレクトリ(`php -r 'echo ini_get("extension_dir");'`)と、php の設定ファイル(`php --ini` に出る
  ファイル)には書き込まない。`make install`、`docker-php-ext-enable`、`php.ini` への `extension=` の追記もしない。
  拡張はプロジェクトの中に置き、`ptest.toml` の `extension` で読み込ませる。
- 利用者のプロジェクトのファイルで変えてよいのは、次のものだけである。どれも、変える前に変える内容(足す行と
  書き換える行)を利用者に見せ、利用者が同意してから変える。
  - `ptest.toml` の `extension` の行と、手順 3 の `[[containers]]`
  - Docker の場合の利用者の Dockerfile(本体を入れる行)
  - 手順 3 のサーバーの起動の変更(compose ファイルなどの、`.ptest/share` の
    マウント、`-d extension=… -d ptest.share=…`、`PHP_CLI_SERVER_WORKERS`、コンテナのユーザー)
- イメージの php の設定に ptest の拡張を読み込ませない(`docker-php-ext-enable` も使わない)。コンテナの中の php
  には、サーバーの起動の行と `\Ptest\php_args()` が `-d extension=` で読み込ませる。
- ネットワークに出る操作(`rustup target add`、crate の取得、`docker pull`、イメージのビルドの中の `apt-get`
  など)は、実行する前に利用者に確認する。
- プロジェクトのテストは書かない。

## 最初に利用者に聞くこと

次の値を決める。分からないものは利用者に聞く。括弧の中は、利用者が何も言わないときの既定値である。

| 値 | 内容 |
|---|---|
| 入れる先 | 手元の php か、Docker のイメージか |
| ptest のリポジトリ | ptest のソースのディレクトリ(`Cargo.toml` と `ext/ptest.c` がある)。以下 `$PTEST_REPO` |
| プロジェクト | ptest を使うプロジェクトのルート(`ptest.toml` を置く場所)。以下 `$PROJECT` |
| 拡張の置き場所 | `$PROJECT/.ptest/ext/ptest.so`。プロジェクトのルートからの相対パスで `ptest.toml` に書く |
| 本体の置き場所(手元) | パスの通った、書き込めるディレクトリ(`~/.local/bin` が `PATH` にあればそこ) |
| 本体の置き場所(Docker) | Docker のビルドのコンテキストの中の `.ptest/bin/ptest`。Dockerfile がそれを `/usr/local/bin/ptest` に入れる |
| php のイメージ(Docker) | テストを実行するイメージ。利用者の Dockerfile をビルドしたもの(無ければ、その `FROM` のイメージ) |

`.ptest/` は ptest が自分の作業に使うディレクトリで、ptest は `.ptest/ext/` と `.ptest/bin/` には触らない。
`.ptest/` を丸ごと消すと、置いた拡張と本体も消えるので、この手順をやり直す。

## 1. 本体をビルドする

```sh
cd "$PTEST_REPO"
rustup target list --installed | grep -qx x86_64-unknown-linux-musl \
  || echo "musl のターゲットが無い"
cargo build --release --target x86_64-unknown-linux-musl
```

- musl のターゲットが無ければ、利用者に確認してから `rustup target add x86_64-unknown-linux-musl` を実行する
  (ネットワークに出る)。
- できるのは `$PTEST_REPO/target/x86_64-unknown-linux-musl/release/ptest` である。静的リンクなので、
  手元の Linux でも、どの Linux のイメージの中でも、そのまま動く。

## 2a. 手元の php に入れる

### 本体を置く

```sh
install -m 0755 "$PTEST_REPO/target/x86_64-unknown-linux-musl/release/ptest" "<本体の置き場所>/ptest"
command -v ptest   # 置いたものが出ること
```

`command -v ptest` が別の `ptest` を指すときは、`PATH` の順を利用者に伝える。

### 拡張をビルドする

拡張は、テストを実行する php と同じ php のヘッダでビルドする。ヘッダの場所は `php-config` が知っている。

1. `php-config` を探す。次の順に見て、最初に見つかったものを使う。
   - `php` の実体と同じディレクトリの `php-config`(`dirname "$(readlink -f "$(command -v php)")"`)
   - `PATH` の `php-config`
   - どちらにも無ければ、利用者に聞く。nix の php は、`php-config` が別の出力(名前が `-dev` で終わる、
     `/nix/store` の下のディレクトリの `bin/`)にある。OS のパッケージの php では、`php-config` が開発用の別の
     パッケージに分かれていることがある。入れるかどうかは利用者が決める。
2. その `php-config` が、テストを実行する php のものかを確かめる。2つの出力が同じでなければ、別の php の
   `php-config` なので使わない。

   ```sh
   "$PHP_CONFIG" --version
   php -r 'echo PHP_VERSION, "\n";'
   ```

3. プロジェクトの外の一時ディレクトリでビルドし、テストを実行する php で読み込めたものだけをプロジェクトに
   置く。`cc` が無ければ、利用者に伝えて止める。

   ```sh
   build="$(mktemp -d)"
   cc -shared -fPIC -O2 -DCOMPILE_DL_PTEST=1 -DZEND_COMPILE_DL_EXT=1 \
     $("$PHP_CONFIG" --includes) -o "$build/ptest.so" "$PTEST_REPO/ext/ptest.c" &&
     php -d "extension=$build/ptest.so" -r 'exit(extension_loaded("ptest") ? 0 : 1);' &&
     mkdir -p "$PROJECT/.ptest/ext" &&
     cp "$build/ptest.so" "$PROJECT/.ptest/ext/ptest.so"
   ```

   ビルドか読み込みの確認が失敗すると(終了コードが 0 でない)、`ptest.so` はプロジェクトに置かれない。
   そのときは先に進まず、出たエラーを利用者に伝えて止める。

   `phpize`、`./configure`、`make` でもビルドできる(`ext/config.m4` がある)が、`autoconf` が要るので、
   ここでは `cc` で直接ビルドする。

### ptest.toml に書く

`$PROJECT/ptest.toml` に次の行を足す(ファイルが無ければ、この行だけのファイルを作る)。既に `extension` の
行があれば、その値を書き換える。

```toml
extension = ".ptest/ext/ptest.so"
```

`php` の項目を書いている場合は、その php が手順 2 で確かめた php と同じであること。

### 確かめる

```sh
cd "$PROJECT"
ptest run --coverage
```

テストが実行され、終わりにカバレッジの集計が出れば完了である。

## 2b. Docker のイメージに入れる

利用者の Dockerfile のイメージは、プロジェクトを `/app` などにマウントするか `COPY` して、その中で
`ptest` を実行する形を想定する。

### 本体をイメージに入れる

1. 本体を、Docker のビルドのコンテキストの中に置く。

   ```sh
   mkdir -p "<コンテキスト>/.ptest/bin"
   install -m 0755 "$PTEST_REPO/target/x86_64-unknown-linux-musl/release/ptest" "<コンテキスト>/.ptest/bin/ptest"
   ```

   コンテキストの `.dockerignore` が `.ptest` を除いているなら、コンテキストの中の別の置き場所を利用者と決め、
   次の `COPY` の行のパスもそれに合わせる。
   置いた本体はバージョン管理に入らないので、別の機械や CI でイメージをビルドするときも、この手順で置いてから
   ビルドする。
2. 利用者の Dockerfile の、テストを実行するステージに次の行を足す。

   ```dockerfile
   COPY --chmod=0755 .ptest/bin/ptest /usr/local/bin/ptest
   ```

3. 利用者がいつも使う方法(`docker build`、`docker compose build` など)でイメージをビルドし直す。

### 拡張をビルドする

拡張は、テストを実行するイメージの php でビルドする。このスキルの `build-ext.Dockerfile` を使う。ビルドの
道具(gcc)はこのビルドの中にだけ入り、利用者のイメージは変わらない。できた `ptest.so` だけが、プロジェクトの
`.ptest/ext/` に書き出される。

```sh
docker build -f "<このスキルのディレクトリ>/build-ext.Dockerfile" \
  --build-arg PHP_IMAGE="<php のイメージ>" \
  --output type=local,dest="$PROJECT/.ptest/ext" \
  "$PTEST_REPO/ext"
ls -l "$PROJECT/.ptest/ext/ptest.so"
```

- `<php のイメージ>` は、本体を入れた後の利用者のイメージを使う(テストを実行する php と同じ php にするため)。
  `PHP_IMAGE` には既定値を置いていないので(渡し忘れたときに別の php でビルドしないため)、docker が
  `InvalidDefaultArgInFrom` の warning を出す。値を渡していれば問題ない。
- イメージのビルドの中で、`apt-get` で gcc を取ってくる。ネットワークに出るので、実行する前に利用者に確認する。
  確かめたのは Debian 系の公式の php イメージ(`php:8.5-cli`)だけである。`apt-get` の無いイメージ(Alpine など)
  では、ビルドがエラーで止まるので、gcc と C のヘッダを入れる行を利用者と決めて書き換える。
- プロジェクトをマウントせず `COPY` するイメージでは、`.ptest/ext/ptest.so` もコンテキストに入るように、
  拡張をビルドしてからイメージをビルドし直す。

### ptest.toml に書く

手元の php の場合と同じく、`$PROJECT/ptest.toml` に `extension = ".ptest/ext/ptest.so"` を書く。手元の php と
イメージの php で同じ `ptest.toml` を使うと、`extension` は1つしか書けないので、手元の php の `--coverage` には
使えない(イメージの php でビルドした拡張を指すため)。両方で使いたいと言われたら、そのことを利用者に伝える。

### 確かめる

プロジェクトをマウントして、イメージの中で実行する。ファイルの持ち主が root にならないように、手元の
ユーザーで実行する。

```sh
docker run --rm --user "$(id -u):$(id -g)" -v "$PROJECT":/app -w /app "<イメージ>" ptest run --coverage
```

テストが実行され、終わりにカバレッジの集計が出れば完了である。

## 3. コンテナの中の php と常駐のサーバーにつなぐ

テストが、コンテナの中の php を起動する(`docker compose exec api php ...`)か、常駐の `php -S` のサーバー
(コンテナの中か同じマシン)にリクエストを送るプロジェクトで行う。テストが同じマシンの子プロセスの php を
起動するだけなら、この手順は要らない(手順 2 の `extension` で足りる)。

対象は `php -S` だけである。php-fpm や Apache の mod_php などで動くサーバーは、記録が返らないので対象外である。
利用者のサーバーがそれらで動いているときは、そのことを伝え、テスト用に `php -S` で起動するかを利用者が決める。

### 利用者に聞くこと

| 値 | 内容 |
|---|---|
| 名前 | コンテナかサーバーごとの名前(`api` など)。`ptest.toml` の `[[containers]]` の `name` と、`\Ptest\php_args('api')` に渡す名前になる。`_local` は使えない |
| イメージ | そのコンテナの php のイメージ(compose ファイルの `image`、または `build` でできるイメージ) |
| 起動の仕方 | サーバーを起動している所(compose ファイルの `command`、起動のスクリプトなど) |
| マウント先 | プロジェクトの `.ptest/share` を、コンテナの中のどこに見せるか(既定値 `/ptest`) |
| パスの対応 | コンテナの中のソースのパスがホストと違うとき、ホストのディレクトリ(プロジェクトのルートからの相対パス)とコンテナの中のパス(`src` を `/app/src` に、など) |
| コンテナのユーザー | コンテナの中の php が動く uid と gid(`docker compose exec api id` で分かる) |

### 拡張をそのイメージの php でビルドする

同じマシンの `php -S` だけなら、この手順は要らない。手順 2a の `.ptest/ext/ptest.so` を使う。

コンテナの中の php 用の拡張は、そのイメージの php でビルドし、`$PROJECT/.ptest/share/ptest.so` に置く。手元の php 用の
`.ptest/ext/ptest.so` とは別のファイルである。`ptest` は `.ptest/share/` の下の、`[[containers]]` の名前の
ディレクトリと `_local/` の中身だけを消すので、`ptest.so` は残る。

1. イメージに C のコンパイラと `php-config` があるかを確かめる。

   ```sh
   docker run --rm --entrypoint sh "<イメージ>" -c 'command -v cc && command -v php-config && php -r "echo PHP_VERSION, PHP_EOL;"'
   ```

2. 両方あれば、そのイメージの中で、ネットワークに出ずにビルドする。ファイルの持ち主が root にならないように、
   手元のユーザーで実行する。

   ```sh
   build="$(mktemp -d)"
   docker run --rm --network none --user "$(id -u):$(id -g)"      -v "$PTEST_REPO/ext":/ptest-ext:ro -v "$build":/out --entrypoint sh "<イメージ>" -c '
       cc -shared -fPIC -O2 -DCOMPILE_DL_PTEST=1 -DZEND_COMPILE_DL_EXT=1          $(php-config --includes) -o /out/ptest.so /ptest-ext/ptest.c &&
       php -d extension=/out/ptest.so -r "exit(extension_loaded(\"ptest\") ? 0 : 1);"' &&
     mkdir -p "$PROJECT/.ptest/share" &&
     cp "$build/ptest.so" "$PROJECT/.ptest/share/ptest.so"
   ```

   `cc` が無く `phpize` があるイメージでは、同じ `docker run` の中で `phpize && ./configure && make` でもビルド
   できる(`$PTEST_REPO/ext` を書き込める場所に写してから行う)。
3. コンパイラが無ければ、手順 2b と同じ `build-ext.Dockerfile` を使い、書き出し先だけを変える。イメージの
   ビルドの中で `apt-get` で gcc を取ってくるので、ネットワークに出る。実行する前に利用者に確認する。

   ```sh
   docker build -f "<このスキルのディレクトリ>/build-ext.Dockerfile"      --build-arg PHP_IMAGE="<イメージ>"      --output type=local,dest="$PROJECT/.ptest/share"      "$PTEST_REPO/ext"
   ```

ビルドか読み込みの確認が失敗したら、`ptest.so` を置かずに、出たエラーを利用者に伝えて止める。ptest を
ビルドし直したとき(`$PTEST_REPO` を更新したとき)は、この拡張もビルドし直す。古いままだと、
`ptest run --coverage` が `エラー[process]` で止まる。拡張のバージョンが本体と違えば「今回の計装と
違います」と出る。記録を書き出す仕組みを持たないほど古い拡張では、「記録が返ってきませんでした」と出る。

### `[[containers]]` を書く

利用者に、`ptest.toml` に足す内容を見せてから足す。

```toml
[[containers]]
name = "api"
share = "/ptest"                    # .ptest/share がコンテナの中で見えるパス(絶対パス)
paths = { "src" = "/app/src" }      # コンテナの中のパスがホストと違うときだけ書く
```

- 同じマシンで動かす `php -S` は、`share = ".ptest/share"`(プロジェクトのルートからの相対パス)と書き、
  `paths` は書かない。そのサーバーは、プロジェクトのルートで
  `php -d extension="$PWD/.ptest/ext/ptest.so" -d ptest.share="$PWD/.ptest/share/<名前>" -S 127.0.0.1:8080 public/index.php`
  のように、絶対パスを渡して起動する。
- `paths` は、計装の対象(`sources`)のうち、コンテナの中で動くディレクトリを全て書く。対応に当たらない
  ファイルは、そのコンテナでは差し替えられず、通った行が入らない。

### サーバーの起動の仕方を変える

サーバーの php に、拡張と、その名前の記録の置き場所を付けて起動する。利用者に、変える前の行と変えた後の行を
見せてから変える。compose ファイルの例:

```yaml
api:
  command: php -d extension=/ptest/ptest.so -d ptest.share=/ptest/api -S 0.0.0.0:8080 public/index.php
  volumes: [ "./.ptest/share:/ptest" ]
  environment:
    PHP_CLI_SERVER_WORKERS: "4"
```

- `-d extension=` には `<share>/ptest.so`、`-d ptest.share=` には `<share>/<名前>` を渡す。
- `.ptest/share` を、`[[containers]]` の `share` のパスにマウントする。`docker compose exec` で1回だけ php を
  起動するコンテナにも、同じマウントが要る(拡張は `php_args('<名前>')` が付ける)。
- `ptest mutate` を使うなら、`PHP_CLI_SERVER_WORKERS` を 2 以上にする。1つだと、mutate の対象の
  mutant のある演算子をそのサーバーが実行したとき(テストのリクエストが、そのコードを通ったとき)に、
  `ptest mutate` は mutant を実行せずに止まる。
- サーバーは一度起動し直せば、その後は `ptest run --coverage` と `ptest mutate` を交互に実行しても、
  ソースを変えても、起動し直さなくてよい。

### コンテナのユーザーが書き込めるようにする

記録は、コンテナの中の php が `.ptest/share/<名前>/` に書き出す。そのディレクトリは、計装する実行の始めに
手元の ptest が手元のユーザーで作り、実行をまたいで残る。コンテナの中の php が別のユーザーで動くと
書き込めず、`エラー[process]`(記録が返ってきませんでした)になる。次のどれにするかを利用者と決める。

- コンテナの php を手元のユーザーで動かす(compose の `user: "${UID}:${GID}"` など)。サーバーの起動の
  変更に含めて、利用者に見せる。
- 一度 `ptest run --coverage` を実行してディレクトリを作ってから、そのディレクトリにコンテナのユーザーが
  書き込めるように、グループか権限を利用者が設定する。

### 確かめる

サーバーを起動し直してから、テストのリクエストに `\Ptest\process_headers()` を付けたテスト(またはコンテナの
中の php に `\Ptest\php_args('<名前>')` を付けたテスト)を、`ptest run --coverage` で実行する。テストの
書き方は ptest スキルの `references/processes.md` にある。

- テストが成功し、サーバーで動くファイルの行が集計に入れば完了である。
- `エラー[process]` で止まったら、そのメッセージのとおりに直す。記録が返ってこないときは、サーバーの
  起動の行、マウント、書き込みの権限と、`.ptest/share/ptest.so` が今の `$PTEST_REPO` でビルドしたものかを
  見直す(古い拡張は記録を書き出さない)。食い違うときは拡張のビルドを見直す。

## うまくいかないとき

`ptest run --coverage` が、テストを実行せずに終了コード 2 で終わったら、出たエラーを読む。

| エラーの内容 | すること |
|---|---|
| `extension` のファイルが無い | `ptest.toml` のパスと、`.ptest/ext/ptest.so` があるかを確かめる |
| `extension` のファイルを読み込めない | 拡張を、テストを実行する php の `php-config`(Docker ならそのイメージ)でビルドし直す |
| 拡張のバージョンが違う | 使っている本体と同じ `$PTEST_REPO` の `ext/` で、拡張をビルドし直す。php の設定で古い拡張を読み込んでいるなら、それが使われている(`php -m` に `ptest` が出る)ので、利用者に伝える |
| CLI で OPcache が有効 | 利用者の php の設定(`opcache.enable_cli`)の問題である。設定ファイルは変えずに、利用者に伝える |
| スレッド対応版(ZTS)の php | ptest の `--coverage` は対応していない。利用者に伝える |

最後に、利用者に次のことを伝える。

- 置いたもの: 本体のパス、拡張のパス(手順 3 を行ったなら `.ptest/share/ptest.so` も)、`ptest.toml` と
  Dockerfile に足した行、変えたサーバーの起動の行
- ptest をビルドし直したとき(`$PTEST_REPO` を更新したとき)は、本体と拡張(`.ptest/share/ptest.so` を含む)を
  この手順で置き直し、サーバーを起動し直すこと
- `.ptest/` をバージョン管理から外すのは利用者が決めること
