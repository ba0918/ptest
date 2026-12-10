---
name: ptest-install
description: PHP のテストランナー ptest を、利用者のプロジェクトで使える状態にする。ptest のリポジトリから本体を静的リンクのバイナリとしてビルドして置き、ptest の拡張を利用者の php(手元の php か Docker のイメージの php)でビルドしてプロジェクトの .ptest/ext/ptest.so に置き、ptest.toml の extension にそのパスを書き、最後に ptest run --coverage が動くことを確かめる。Linux だけに対応する。「ptest を入れて」「ptest をこのプロジェクトで使えるようにして」「ptest を Docker のイメージに入れて」と頼まれたときに使う。プロジェクトのテストを書くことは含めない。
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
- 利用者のプロジェクトのファイルで変えてよいのは、`ptest.toml`(`extension` の行)と、Docker の場合の利用者の
  Dockerfile(本体を入れる行)だけである。どちらも、変える前に変える内容を利用者に見せる。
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

- 置いたもの: 本体のパス、拡張のパス、`ptest.toml` と Dockerfile に足した行
- ptest をビルドし直したとき(`$PTEST_REPO` を更新したとき)は、本体と拡張の両方をこの手順で置き直すこと
- `.ptest/` をバージョン管理から外すのは利用者が決めること
