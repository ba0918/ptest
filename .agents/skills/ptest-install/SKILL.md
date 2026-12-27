---
name: ptest-install
description: PHP のテストランナー ptest を、利用者のプロジェクトで使える状態にする。本体(静的リンクのバイナリ)を GitHub Releases か mise で手元の Linux か Docker のイメージに入れ、プロジェクトのルートで ptest setup を実行して ptest の拡張を置き、最後に ptest run --coverage が動くことを確かめる。テストがコンテナの中の php や常駐のサーバー(php -S、php-fpm)につなぐプロジェクトでは、コンテナの php 用の拡張をそのコンテナの中で ptest setup --output .ptest/share/ptest.so を実行して置き(同じマシンのサーバーには ptest setup が置いた拡張を渡す)、ptest.toml の [[containers]] とサーバーの起動の仕方を利用者に示してから変える。Linux の x86_64 と aarch64 に対応する。「ptest を入れて」「ptest をこのプロジェクトで使えるようにして」「ptest を Docker のイメージに入れて」「ptest を更新して」と頼まれたときに使う。プロジェクトのテストを書くことは含めない。
---

# ptest を入れる

利用者のプロジェクトで `ptest run` と `ptest run --coverage`、`ptest mutate` を使えるようにする。
この文書は、エージェントが読んで実行する手順書である。エージェントを使わない人は、同じ手順を自分で実行する。

入れるものは2つである。

- **本体**: `ptest` のコマンド。静的リンクのバイナリで、どの Linux でも、どの Linux のイメージの中でも、そのまま動く。
  PHP 側のライブラリ(検証の関数と属性)は本体に埋め込まれていて、別に入れるものは無い。
- **ptest の拡張**: カバレッジ、`--affected`、`ptest mutate`、`ptest fuzz` が使う、C で書いた PHP の拡張。
  プロジェクトのルートで `ptest setup` を実行すると、本体に埋め込まれたソースを、テストを実行する php に
  合わせてビルドし、プロジェクトの `.ptest/ext/` の下に置く。

## 守ること

- 対応するのは Linux の x86_64 と aarch64 である。`uname -s` が `Linux` でないか、`uname -m` が `x86_64` と
  `aarch64` のどちらでもなければ、そこで止めて利用者に伝える。
- php の拡張のディレクトリ(`php -r 'echo ini_get("extension_dir");'`)と、php の設定ファイル(`php --ini` に出る
  ファイル)には書き込まない。`make install`、`docker-php-ext-enable`、`php.ini` への `extension=` の追記もしない。
  拡張は `ptest setup` がプロジェクトの中に置き、ptest が `-d extension=` で読み込ませる。
- イメージの php の設定に ptest の拡張を読み込ませない(`docker-php-ext-enable` も使わない)。コンテナの中の php
  には、サーバーの起動の行と `\Ptest\php_args()` が `-d extension=` で読み込ませる。手順 3 の php-fpm で、起動の行を
  変えられない利用者が conf.d の ini に書くことを選んだときだけは、例外である。
- 利用者のプロジェクトのファイルで変えてよいのは、次のものだけである。どれも、変える前に変える内容(足す行と
  書き換える行)を利用者に見せ、利用者が同意してから変える。
  - Docker の場合の利用者の Dockerfile(本体を入れる行と、手順 2 の `ptest setup` を実行する `RUN` の行)
  - 手順 2 の、古い入れ方の名残の `ptest.toml` の `extension` の行(消すだけ)
  - 手順 3 の `ptest.toml` の `[[containers]]`
  - 手順 3 のサーバーの起動の変更(compose ファイルなどの、`.ptest/share` のマウント、
    `-d extension=… -d ptest.share=…`、`PHP_CLI_SERVER_WORKERS`、php-fpm のプールの `pm` の設定、コンテナの
    ユーザー)と、`ptest.toml` の `record_wait`
  - 手順 4 の、PHPStan や IDE などの道具の設定(`.ptest/lib/current` を足す行)
- `ptest.toml` に `extension` を書かない。`ptest setup` が置いた拡張を、ptest が自分で探して使う。
- ネットワークに出る操作(本体の取得、`mise install`、`docker pull`、イメージのビルドの中の取得、`apt-get` など)は、
  実行する前に利用者に確認する。
- プロジェクトのテストは書かない。

## 最初に決めること

次の値を決める。分からないものは利用者に聞く。括弧の中は、利用者が何も言わないときの既定値である。

| 値 | 内容 |
|---|---|
| 入れる先 | 手元の php か、Docker のイメージか |
| プロジェクト | ptest を使うプロジェクトのルート(`ptest.toml` を置く場所。テストのディレクトリ `tests/` がある)。以下 `$PROJECT` |
| 本体の入れ方(手元) | mise か、Releases のファイルを直接取得するか(mise が入っていれば mise) |
| 本体の置き場所(手元、直接取得) | パスの通った、書き込めるディレクトリ(`~/.local/bin` が `PATH` にあればそこ) |
| php のイメージ(Docker) | テストを実行するイメージ。利用者の Dockerfile をビルドしたもの |
| バージョン | 入れる ptest のバージョン(Releases の最新)。以下 `$VERSION`(`0.1.0` の形。タグは `v$VERSION`)。最新は https://github.com/ba0918/ptest/releases で分かる。手元とイメージ(手順 1a、1b、3)には、同じ `$VERSION` を入れる |

Releases に置かれるファイルの名前は、次の形である。`<対象>` は `x86_64-unknown-linux-musl` か
`aarch64-unknown-linux-musl` で、`uname -m` の値(`x86_64` か `aarch64`)に `-unknown-linux-musl` を付けたものである。

```text
ptest-<バージョン>-<対象>.tar.gz          # 中身は ptest、LICENSE-MIT、LICENSE-APACHE、README.md(ディレクトリに入っていない)
ptest-<バージョン>-<対象>.tar.gz.sha256   # tar.gz の SHA-256(sha256sum の出力の形)
```

## 1a. 本体を手元に入れる

mise を使うなら:

```sh
mise use -g "github:ba0918/ptest@$VERSION"
command -v ptest   # 入れたものが出ること
```

Releases のファイルを直接取得するなら、ハッシュを確かめてから置く:

```sh
target="$(uname -m)-unknown-linux-musl"
file="ptest-$VERSION-$target.tar.gz"
work="$(mktemp -d)"
cd "$work"
curl -fsSLO "https://github.com/ba0918/ptest/releases/download/v$VERSION/$file"
curl -fsSLO "https://github.com/ba0918/ptest/releases/download/v$VERSION/$file.sha256"
sha256sum -c "$file.sha256" &&
  tar -xzf "$file" ptest &&
  install -m 0755 ptest "<本体の置き場所>/ptest"
command -v ptest   # 置いたものが出ること
ptest --help | head -1
```

`sha256sum -c` が失敗したら、置かずに止めて利用者に伝える。`command -v ptest` が別の `ptest` を指すときは、
`PATH` の順を利用者に伝える。

## 1b. 本体を Docker のイメージに入れる

利用者の Dockerfile の、テストを実行するステージに、次の行を足す。イメージの中で取得するので、イメージに
`curl` が無ければ、取得の方法(`ADD` や、別のステージで取得して `COPY --from=` する、など)を利用者と決める。

```dockerfile
ARG PTEST_VERSION=<$VERSION の値>
RUN target="$(uname -m)-unknown-linux-musl" \
 && file="ptest-${PTEST_VERSION}-${target}.tar.gz" \
 && cd /tmp \
 && curl -fsSLO "https://github.com/ba0918/ptest/releases/download/v${PTEST_VERSION}/${file}" \
 && curl -fsSLO "https://github.com/ba0918/ptest/releases/download/v${PTEST_VERSION}/${file}.sha256" \
 && sha256sum -c "${file}.sha256" \
 && tar -xzf "${file}" -C /usr/local/bin ptest \
 && rm -f "${file}" "${file}.sha256"
```

- `uname -m` は、イメージをビルドする CPU の値になるので、x86_64 と aarch64 のどちらのイメージでも同じ行で動く。
- 利用者がいつも使う方法(`docker build`、`docker compose build` など)でイメージをビルドし直し、
  `docker run --rm <イメージ> ptest --help` で動くことを確かめる。

## 2. 拡張を置く

拡張は、テストを実行する php で、プロジェクトのルートで `ptest setup` を実行して置く。手元の php なら手元で、
Docker のイメージの php ならそのイメージの中で実行する。

`ptest setup` がすること:

- 本体に埋め込んだ拡張のソースを、設定の `php`(`ptest.toml` の `php`。書いていなければ `PATH` の `php`)に
  合わせて、`PATH` の `cc` と `php-config` でビルドし、その php で読み込めることを確かめてから、
  `.ptest/ext/` の下の、php の種類ごとのディレクトリに置く。既に合う拡張があれば、何もしない。
- `ptest.toml` が無ければ、全ての項目をコメントにしたひな形を作る。あれば触らない。
- PHP 側のライブラリを書き出し、`.ptest/lib/current` を向ける(手順 4)。

手元の php なら:

```sh
cd "$PROJECT"
ptest setup
```

Docker のイメージの php なら、プロジェクトをマウントして、イメージの中で実行する。ファイルの持ち主が root に
ならないように、手元のユーザーで実行する。

```sh
docker run --rm --user "$(id -u):$(id -g)" -v "$PROJECT":/app -w /app <イメージ> ptest setup
```

- `.ptest/ext/` の下は php の種類(php のモジュールの API の番号、スレッド対応、デバッグ、CPU、libc)ごとに
  分かれているので、手元の php とイメージの php で同じプロジェクトに `ptest setup` を実行してよい。どちらの
  `ptest run --coverage` も、自分の php に合う拡張を使う。種類が同じ php どうしは、同じ拡張を使う。
- プロジェクトをマウントせず `COPY` するイメージでは、イメージの中で `ptest setup` を実行する(Dockerfile の
  `RUN` に足すか、テストを実行する前に実行する)。どちらにするかは利用者と決める。

`ptest setup` が終了コード 2 で終わったら、出たエラーを読む。

| エラーの内容 | すること |
|---|---|
| `cc` が見つからない | C のコンパイラが要る。入れるかどうか(`apt-get install gcc` など)は利用者が決める。Docker のイメージなら、テストを実行するステージに入れるかを利用者と決める |
| `php-config` が見つからない | php の開発用のファイル(`php-config` とヘッダ)が要る。OS のパッケージの php では、開発用の別のパッケージ(`php-dev` など)に分かれていることがある。入れるかどうかは利用者が決める。nix の php は、`php-config` が別の出力(名前が `-dev` で終わる、`/nix/store` の下のディレクトリの `bin/`)にあるので、そのディレクトリを `PATH` に足して実行する |
| ビルドが失敗した、ビルドした拡張を読み込めない | `PATH` の `php-config` が、設定の php のものかを確かめる(`php-config --version` と `php -r 'echo PHP_VERSION;'` が同じか)。違えば、設定の php の `php-config` が先に見つかるように `PATH` を直す |
| CLI で OPcache が有効(`opcache.enable_cli`) | 利用者の php の設定の問題である。設定ファイルは変えずに、利用者に伝える |
| php の設定で、バージョンの違う拡張が読み込まれている | 利用者の php の設定が、ptest の拡張を読み込んでいる。その拡張を入れ替えるか、読み込みの指定を外すかは利用者が決める |

`ptest setup` の出力に「`ptest.toml` sets extension」とあれば、`ptest.toml` の `extension` に書いたファイルが、
置いた拡張より先に使われる。古い入れ方の名残なら、`extension` の行を消してよいかを利用者に確かめる。

### 確かめる

```sh
cd "$PROJECT"
ptest run --coverage
# Docker のイメージなら
docker run --rm --user "$(id -u):$(id -g)" -v "$PROJECT":/app -w /app <イメージ> ptest run --coverage
```

テストが実行され、終わりにカバレッジの集計が出れば完了である。

`warning[duplicate_source_name]` が出たら、`sources` の中の2つ以上のファイルが、同じ名前のクラスか関数を宣言している。
テストファイルの組み合わせによって結果が変わり得るので、利用者に伝え、`ptest.toml` をどう変えるかを決める。

- 使っていない宣言のファイルなら、`sources_exclude`(`sources` の中で、カバレッジや `ptest mutate` の対象から外すパス)に書く。
- どちらも使うなら、`isolate_files = true`(テストファイルごとに新しい php のプロセスで実行する)と書く。テストファイルごとに
  php の起動と準備ファイルの読み込みをするので、実行は遅くなる。

## ブラウザテストを使う場合

通常の PHP テストと `ptest list` だけなら不要。ブラウザテストも使う場合は、次の手順を利用者に案内する。

1. ptest を実行する環境に Node.js を用意する。プロジェクトのルートで `npm install -D playwright`、
   `npx playwright install chromium` の順に実行する。Chromium だけが無ければ後者だけでよい。
2. `ptest.toml` の末尾に `[browser]` を追加する。既定の公開ディレクトリは `public/`、テストは
   `tests/Browser/`。どちらも作成しておく。ptest が `php -S` を起動するので、このサーバーに
   `[[containers]]` の設定は不要。テスト作成は `ptest` スキルを参照する。
3. `ptest run tests/Browser` で対象のテストが成功することを確認する。繰り返す場合は
   `--browser-resident` で再利用し、`ptest browser stop` で停止できる。
4. 失敗時の診断には「2. 拡張を置く」の `ptest setup` が必要。
   `ptest run tests/Browser --coverage --format jsonl --diagnostics source` で実行する。
   `--diagnostics source` には `--format jsonl` と `--coverage` または `--affected` が必要。
   `--compare <ID>` と `--source-bytes <数>` は診断時だけ使える。

## 3. コンテナの中の php と常駐のサーバーにつなぐ

テストが、コンテナの中の php を起動する(`docker compose exec api php ...`)か、常駐の `php -S` か php-fpm の
サーバー(コンテナの中か同じマシン)にリクエストを送るプロジェクトで行う。テストが同じマシンの子プロセスの php を
起動するだけなら、この手順は要らない(手順 2 の拡張で足りる)。

対象のサーバーは `php -S` と php-fpm である。php-fpm の前の Web サーバー(nginx など)は問わない。php-cgi や Apache の
mod_php で動くサーバーは、記録が返らないので対象外である。利用者のサーバーがそれらで動いているときは、そのことを
伝え、テスト用に `php -S` か php-fpm で起動するかを利用者が決める。

### 利用者に聞くこと

| 値 | 内容 |
|---|---|
| 名前 | コンテナかサーバーごとの名前(`api` など)。`ptest.toml` の `[[containers]]` の `name` と、`\Ptest\php_args('api')` に渡す名前になる。`_local` は使えない |
| コンテナ | そのコンテナ(compose のサービスの名前など)と、その php のイメージ |
| 起動の仕方 | `php -S` か php-fpm か。サーバーを起動している所(compose ファイルの `command`、起動のスクリプトなど) |
| マウント先 | プロジェクトの `.ptest/share` を、コンテナの中のどこに見せるか(既定値 `/ptest`) |
| パスの対応 | コンテナの中のソースのパスがホストと違うとき、ホストのディレクトリ(プロジェクトのルートからの相対パス)とコンテナの中のパス(`src` を `/app/src` に、など) |
| コンテナのユーザー | コンテナの中の php が動く uid と gid(`docker compose exec api id` で分かる) |

### コンテナの php 用の拡張を置く

同じマシンの `php -S` か php-fpm だけなら、この手順は要らない。サーバーには、手順 2 で `.ptest/ext/` の下に置いた拡張を渡す。

コンテナの中の php 用の拡張は、そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を実行して、
プロジェクトの `.ptest/share/ptest.so` に置く。`--output` を付けると、そのファイルだけを作る(ひな形も、
`.ptest/ext/` の拡張も作らない)。相対パスはプロジェクトのルートからのパスで、親のディレクトリが無ければ作り、
既にあるファイルは置き換える。

1. コンテナの中に本体を入れる(手順 1b。またはプロジェクトの中に置いた本体をマウントする)。
2. プロジェクトのルートがマウントされた場所で、`ptest setup --output` を実行する。ファイルの持ち主が root に
   ならないように、手元のユーザーで実行する。

   ```sh
   docker compose run --rm --no-deps --user "$(id -u):$(id -g)" -w /app api ptest setup --output .ptest/share/ptest.so
   ```

   コンテナの中のプロジェクトのルート(`-w`)は、利用者の compose ファイルに合わせる。
3. そのコンテナの php で読み込めることを確かめる。

   ```sh
   docker compose run --rm --no-deps -w /app api php -d extension=.ptest/share/ptest.so -r 'var_dump(extension_loaded("ptest"));'
   ```

   `bool(true)` が出れば置けている。`ptest setup` が終了コード 2 で終わったら、手順 2 の表のとおりに直す。

`ptest` は `.ptest/share/` の下の、`[[containers]]` の名前のディレクトリと `_local/` の中身だけを消すので、
`ptest.so` は残る。

### `[[containers]]` を書く

利用者に、`ptest.toml` に足す内容を見せてから足す。

```toml
[[containers]]
name = "api"
share = "/ptest"                    # .ptest/share がコンテナの中で見えるパス(絶対パス)
paths = { "src" = "/app/src" }      # コンテナの中のパスがホストと違うときだけ書く
```

- 同じマシンで動かすサーバーは、`share = ".ptest/share"`(プロジェクトのルートからの相対パス)と書き、
  `paths` は書かない。`php -S` なら、プロジェクトのルートで
  `php -d extension="$PWD/<手順 2 で置いた拡張>" -d ptest.share="$PWD/.ptest/share/<名前>" -S 127.0.0.1:8080 public/index.php`
  のように、絶対パスを渡して起動する。`<手順 2 で置いた拡張>` は、`ptest setup` の出力に出た
  `.ptest/ext/.../ptest.so` のパスである。同じマシンの php-fpm でも、`php-fpm` に同じ2つの `-d` を渡す。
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
  `ptest mutate` は mutant を実行せずに止まる。`isolate_files = true` のときはテストファイルごとに確かめるので、
  それまでに進めた分の mutant は実行した後で止まる。
- `php -S` でも php-fpm でも、サーバーは一度起動し直せば、その後は `ptest run --coverage` と `ptest mutate` を交互に実行しても、
  ソースを変えても、起動し直さなくてよい。

#### php-fpm の場合

同じ2つの設定を、`php-fpm` のコマンドラインに `-d` で渡す。

```yaml
web:
  command: php-fpm -d extension=/ptest/ptest.so -d ptest.share=/ptest/web
  volumes: [ "./.ptest/share:/ptest" ]
```

- 起動の行を変えられないときは、コンテナの conf.d の ini に `extension=/ptest/ptest.so` と `ptest.share=/ptest/web` を
  書いても動く。書くかどうかは利用者が決める。ini は同じコンテナの CLI の php にも効くので、そのコンテナで
  `php_args('<名前>')` の値を付けて php を起動すると、拡張を2回読み込む warning が出る。
- プールの設定(`www.conf` の `php_admin_value[ptest.share]` など)に書いた `ptest.share` は効かない。拡張が設定を読むのは
  php-fpm の起動時で、プールの設定が効くのはその後だからである。
- `ptest mutate` を使うなら、リクエストを受けたときに、プールのプロセスが 2 つ以上起動しているようにする。
  `pm = static` で `pm.max_children` を 2 以上にするか、`pm = dynamic` で `pm.start_servers` を 2 以上にする。1つだけだと、
  `php -S` のときと同じく、`ptest mutate` は止まる(`isolate_files = true` のときの扱いも同じ)。`pm = ondemand` は、`pm.max_children` が 2 以上でも
  1つしか起動していないことがあるので使わない。`ptest mutate` は起動しているプロセスを php の `fpm_get_status()` で
  数えるので、`disable_functions` に入れない。
- `pm.max_requests` を使うプールで `ptest mutate` を使うなら、`pm = static` にする。プロセスが入れ替わる瞬間には、プロセスが
  1つと数えられることがある。`static` では、同時に 2 つ以上のリクエストを処理したことがあるプールなら止まらないが、
  `dynamic` では止まることがある。
- `ptest run --coverage` と `--affected` では、プールの種類にも `pm.max_requests` にも条件は無い。

### Web サーバーに `.ptest/` を配らせない

Web サーバーのドキュメントルートがプロジェクトのルートなら、`/.ptest/` へのリクエストを拒否する設定にする。計装する
実行の間、`.ptest/share/` には対応表と計装済みコードがあり、そのままでは HTTP で読める。ドキュメントルートが
`public/` のように `.ptest/` を含まないディレクトリなら要らない。利用者に見せてから変える。nginx なら、`server` の中に書く:

```nginx
location ^~ /.ptest/ {
    deny all;
}
```

`^~` は、`location ~ \.php$` のような正規表現の `location` より先に、この設定を使わせる。Apache では、Apache の書き方で
同じ拒否の設定を別に書く。

### 応答の後に続く処理があるとき

記録は、リクエストの処理が全て終わったときに書き出される。`fastcgi_finish_request()` の後や、応答を送り終えた後に
1 秒を超えて処理が続くアプリでは、テストの終わりに待つ時間(既定値は 1 秒)に間に合わず、`error[process]`
(`No data returned by ...`)になる。利用者に見せてから、`ptest.toml` の `record_wait` を、その処理より長い秒数(1 以上の
整数)にする。記録が揃えばすぐに進むので、長くしても、続く処理の無いテストは遅くならない。

```toml
record_wait = 5
```

`ptest.toml` では、`record_wait` を `[[containers]]` などの表より前に書く。

### コンテナのユーザーが書き込めるようにする

記録は、コンテナの中の php が `.ptest/share/<名前>/` に書き出す。そのディレクトリは、計装する実行の始めに
手元の ptest が手元のユーザーで作り、実行をまたいで残る。コンテナの中の php が別のユーザーで動くと
書き込めず、`error[process]`(`No data returned by ...`)になる。次のどれにするかを利用者と決める。

- コンテナの php を手元のユーザーで動かす(compose の `user: "${UID}:${GID}"` など)。サーバーの起動の
  変更に含めて、利用者に見せる。
- php-fpm では、書き込むのはプールの実行ユーザー(`www.conf` の `user`。公式のイメージでは `www-data`)で、コンテナを
  root で動かしていても root ではない。上のようにコンテナごと手元のユーザーで動かすと、プールも手元のユーザーで動く。
- 一度 `ptest run --coverage` を実行してディレクトリを作ってから、そのディレクトリにコンテナのユーザーが
  書き込めるように、グループか権限を利用者が設定する。

### 確かめる

サーバーを起動し直してから、テストのリクエストに `\Ptest\process_headers()` を付けたテスト(またはコンテナの
中の php に `\Ptest\php_args('<名前>')` を付けたテスト)を、`ptest run --coverage` で実行する。テストの
書き方は ptest スキルの `references/processes.md` にある。

- テストが成功し、サーバーで動くファイルの行が集計に入れば完了である。
- php-fpm が、`ptest.share` をプールの設定にだけ書いているか、共有のディレクトリに書き込めないときは、php のログ
  (`docker compose logs web` など。Web サーバーのログに出ることもある)に `ptest:` を含む行が、プロセスごとに1回出る。
  `catch_workers_output = no` で `fastcgi.logging = Off` の設定では、どこにも出ない。
- `error[process]` が `The ptest extension could not write its data to ...` なら、`.ptest/share/` のファイルシステムに空きが
  無いなどで、拡張が記録を書き込めなかった。空きを作ってから実行し直す。
- `error[process]` で止まったら、そのメッセージのとおりに直す。記録が返ってこないときは、サーバーの
  起動の行、マウント、書き込みの権限と、サーバーに渡した拡張(コンテナなら `.ptest/share/ptest.so`、同じ
  マシンのサーバーなら手順 2 で置いた `.ptest/ext/.../ptest.so`)が今の本体で置いたものかを見直す(古い
  拡張は記録を書き出さない)。記録が今回の計装と違うときは、拡張を置き直して、サーバーを起動し直す。
  コンテナの php なら、そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を実行し直す。同じ
  マシンのサーバーなら、プロジェクトのルートで `ptest setup` を実行し直す。

## 4. PHPStan と IDE

`Ptest\` の関数と属性は、プロジェクトの `vendor/` に無い。静的解析や補完に見せるには、道具の設定に
`.ptest/lib/current` を書く。`.ptest/lib/current` は、`ptest setup` か `ptest run` が、今の本体の PHP 側の
ライブラリを指すように向ける。PHPStan なら次のとおりである。

```neon
parameters:
  scanDirectories:
    - .ptest/lib/current
```

道具の設定は利用者のファイルなので、書くかどうかを利用者に確かめ、内容を見せてから書く。

## 本体を更新したとき

本体は、拡張のバージョンが自分と同じであることを求める。本体を新しいバージョンにしたら(手順 1 をやり直す)、
次のことも行う。

- プロジェクトのルートで `ptest setup` を実行し直す(Docker のイメージの php なら、そのイメージの中で)。
  `.ptest/ext/` の拡張を作り直す。
- 手順 3 を行ったプロジェクトでは、サーバーの拡張も置き直して、サーバーを起動し直す。コンテナの php なら、
  そのコンテナの中で `ptest setup --output .ptest/share/ptest.so` を実行し直す。同じマシンのサーバーなら、
  上の `ptest setup` で置き直した拡張を使う(`ptest setup` の出力のパスが、起動の行に渡したパスと違えば、
  起動の行も直す)。
- スキル(このスキルと ptest スキル)は、本体を上げても古いまま残る。利用者が apm で入れ替える。

## 最後に伝えること

- 入れたもの: 本体のパス(またはイメージの名前)、`ptest setup` が置いた拡張のパス(手順 3 でコンテナの php 用に
  置いたなら `.ptest/share/ptest.so` も)、`ptest setup` が `ptest.toml` のひな形を作ったか、Dockerfile に足した行、
  変えたサーバーの起動の行
- 本体を更新したときは、「本体を更新したとき」の手順を行うこと
- `.ptest/` を消すと、置いた拡張も消えるので、`ptest setup` をやり直すこと
- `.ptest/` をバージョン管理から外すのは利用者が決めること
