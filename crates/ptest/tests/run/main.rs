//! 一時的なプロジェクトで `ptest run` を実行して、出力と終了コードを確かめる。

mod cleanup;
mod collection;
mod crash;
mod environment;
mod fail_fast;
mod handlers;
mod isolated;
mod load;
mod pbt;
mod report;
mod restart;
mod text;
mod timeout;
mod workers;
mod xdebug;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Isolated, Skip, Test};\nuse function Ptest\\{assert_eq, assert_false, assert_true, fail};\n";

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        fs::create_dir(dir.path().join("tests")).expect("tests を作れる");
        Project { dir }
    }

    fn file(self, relative: &str, text: &str) -> Self {
        let path = self.dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("ファイルのパスには親がある"))
            .expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
        self
    }

    /// `tests/{name}.php` に、名前空間 `T\{name}` のテストを書く。
    fn tests(self, name: &str, body: &str) -> Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(&format!("tests/{name}.php"), &format!("{header}{body}"))
    }

    /// `ptest run` を実行する。終わるのを `RUN_LIMIT` まで待つ。
    fn run(&self, args: &[&str]) -> Output {
        bounded(
            Command::new(env!("CARGO_BIN_EXE_ptest"))
                .arg("run")
                .args(args)
                .current_dir(self.dir.path()),
        )
    }

    /// `--format jsonl` で実行し、標準出力の各行と終了コードを返す。
    fn jsonl(&self, args: &[&str]) -> (Vec<Value>, Option<i32>) {
        let (lines, code, _) = self.jsonl_with_stderr(args);
        (lines, code)
    }

    fn jsonl_with_stderr(&self, args: &[&str]) -> (Vec<Value>, Option<i32>, String) {
        self.jsonl_with_env(args, &[])
    }

    /// `jsonl_with_stderr` と同じく実行する。ptest の環境に `env` を足す。
    fn jsonl_with_env(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> (Vec<Value>, Option<i32>, String) {
        let mut all = vec!["--format", "jsonl"];
        all.extend_from_slice(args);
        let output = bounded(
            Command::new(env!("CARGO_BIN_EXE_ptest"))
                .arg("run")
                .args(&all)
                .envs(env.iter().copied())
                .current_dir(self.dir.path()),
        );
        let stdout = String::from_utf8(output.stdout).expect("標準出力は UTF-8");
        let lines = stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (lines, output.status.code(), stderr)
    }
}

fn of_type<'a>(lines: &'a [Value], kind: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l["type"] == kind).collect()
}

fn summary(lines: &[Value]) -> &Value {
    let summaries = of_type(lines, "summary");
    assert_eq!(summaries.len(), 1, "{lines:?}");
    assert_eq!(lines.last(), Some(summaries[0]), "summary は最後の行");
    summaries[0]
}

/// `id` のテストの行。ちょうど1つあること。
fn test_line<'a>(lines: &'a [Value], id: &str) -> &'a Value {
    let found: Vec<&Value> = of_type(lines, "test")
        .into_iter()
        .filter(|l| l["id"] == id)
        .collect();
    assert_eq!(found.len(), 1, "{id}: {lines:?}");
    found[0]
}

/// テストの行の失敗の種別。起きた順。
fn kinds(line: &Value) -> Vec<String> {
    line["failures"]
        .as_array()
        .map(|failures| {
            failures
                .iter()
                .map(|f| f["kind"].as_str().expect("kind は文字列").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// 集計の成功、失敗、スキップ、未実行の合計が `total` に等しいことを確かめて、集計を返す。
fn consistent_summary(lines: &[Value]) -> &Value {
    let summary = summary(lines);
    let sum: u64 = ["passed", "failed", "skipped", "not_run"]
        .iter()
        .map(|k| summary[k].as_u64().expect("件数は整数"))
        .sum();
    assert_eq!(Some(sum), summary["total"].as_u64(), "{summary}");
    summary
}

/// 呼ばれた回数を `calls` に書き足してから組を返す `#[CasesFrom]` の関数。
const COUNTING_PROVIDER: &str = "function provider(): array { file_put_contents('calls', 'x', FILE_APPEND); return ['a' => [1], 'b' => [2], 'c' => [3]]; }\n";

/// `ptest` が終わるのを待つ上限。過ぎたら止めて、テストを失敗にする。
const RUN_LIMIT: Duration = Duration::from_secs(60);

/// `command` を、標準入力を空にして実行し、終わるのを `RUN_LIMIT` まで待つ。出力はファイルに受けるので、
/// テストが残したプロセスがパイプを持っていても待ち続けない。
fn bounded(command: &mut Command) -> Output {
    let logs = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let stdout = logs.path().join("stdout");
    let stderr = logs.path().join("stderr");
    let mut child = command
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).expect("ファイルを作れる"))
        .stderr(fs::File::create(&stderr).expect("ファイルを作れる"))
        .spawn()
        .expect("ptest のバイナリを起動できる");
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("終了の状態を読める") {
            break status;
        }
        if started.elapsed() > RUN_LIMIT {
            let _ignored = child.kill();
            let _ignored = child.wait();
            panic!(
                "ptest が {RUN_LIMIT:?} で終わらない: {}",
                String::from_utf8_lossy(&fs::read(&stderr).unwrap_or_default())
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Output {
        status,
        stdout: fs::read(&stdout).expect("出力を読める"),
        stderr: fs::read(&stderr).expect("出力を読める"),
    }
}

/// `ptest run` に渡す引数。
const RUN_ARGS: [&str; 4] = ["run", "--format", "jsonl", "--verbose"];

fn ptest_run(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command.args(RUN_ARGS).current_dir(root);
    command
}

/// 全てのテストが通り、終了コードが 0 であること。
fn assert_passed(output: &Output, passed: usize) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(&format!("\"passed\":{passed},")),
        "{stdout}"
    );
}

/// `root` の下に、設定の `php` にする実行できるスクリプトを書き、`ptest.toml` でそれを指定する。
fn use_php_wrapper(root: &Path, script: &str) {
    let wrapper = root.join("bin/php.sh");
    fs::create_dir_all(wrapper.parent().expect("親がある")).expect("ディレクトリを作れる");
    fs::write(&wrapper, script).expect("ファイルを書ける");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("権限を変えられる");
    fs::write(
        root.join("ptest.toml"),
        format!("php = \"{}\"\n", wrapper.display()),
    )
    .expect("ファイルを書ける");
}

const PASSES: &str = "#[Test] function passes(): void { assert_true(true); }\n";

/// php の起動時に `hook` を読み込ませる。ワーカーの名前空間 `Ptest\Internal` に関数を定義すると、
/// ワーカーが名前空間を付けずに呼ぶ組み込み関数の代わりに呼ばれるので、ワーカーの特定の時点で
/// 起きることを作れる。
fn use_worker_hook(project: &Project, hook: &str) {
    let path = project.dir.path().join("hook.php");
    fs::write(&path, format!("<?php\nnamespace Ptest\\Internal;\n{hook}"))
        .expect("ファイルを書ける");
    use_php_wrapper(
        project.dir.path(),
        &format!(
            "#!/bin/sh\nexec php -d auto_prepend_file='{}' \"$@\"\n",
            path.display()
        ),
    );
}

/// テスト `$test` の実行の指示を受け取った直後(区切りを書く前)に、`$times` 回までワーカーを
/// 終わらせる。回数は、プロジェクトのルートの `deaths` に数える。
fn dies_on_receiving(test: &str, times: usize) -> String {
    format!(
        "function function_exists(string $name): bool {{\n\
           $deaths = (int) @file_get_contents(__DIR__ . '/deaths');\n\
           if (str_ends_with($name, '\\\\{test}') && $deaths < {times}) {{\n\
             file_put_contents(__DIR__ . '/deaths', (string) ($deaths + 1));\n\
             exit(7);\n\
           }}\n\
           return \\function_exists($name);\n\
         }}\n"
    )
}

/// `dir` とその下の全てのディレクトリの権限を `mode` にする。
fn set_directory_modes(dir: &Path, mode: u32) {
    fs::set_permissions(dir, fs::Permissions::from_mode(mode)).expect("権限を変えられる");
    for entry in fs::read_dir(dir).expect("ディレクトリを読める") {
        let entry = entry.expect("ディレクトリを読める");
        if entry.file_type().expect("種類が分かる").is_dir() {
            set_directory_modes(&entry.path(), mode);
        }
    }
}

/// 手放すときに、ディレクトリを書き込めるように戻す。戻さないと一時ディレクトリを消せない。
struct WritableAgain<'a>(&'a Path);

impl Drop for WritableAgain<'_> {
    fn drop(&mut self) {
        set_directory_modes(self.0, 0o755);
    }
}

/// 例外を投げた関数に渡したオブジェクトを捨てたら、テストの中でデストラクタが動いたことを確かめる。
const FREED_AFTER_THROW: &str = "\
    final class Probe { public static bool $freed = false; public function __destruct() { self::$freed = true; } }\n\
    function throws(Probe $probe): void { throw new \\RuntimeException('投げる'); }\n\
    #[Test] function freed(): void {\n\
      $probe = new Probe();\n\
      try { throws($probe); } catch (\\RuntimeException $e) {}\n\
      unset($e, $probe);\n\
      assert_true(Probe::$freed, 'デストラクタが動いた');\n\
    }\n";

/// ループバックを有効にし、その IPv6 を止める。ネットワークの名前空間の中で実行する。
const WITHOUT_IPV6_LOOPBACK: &str =
    "ip link set lo up && sysctl -qw net.ipv6.conf.lo.disable_ipv6=1";

/// 本体(php の親プロセス)が持つソケットのうち、接続を待っているものの、ローカルのアドレスの一覧を
/// `$listening` に、持つソケットの数を `$sockets` に入れる PHP。接続先のアドレスに接続してみる
/// 確かめ方は、ほかの検査と同じプロセスで動かすと、閉じた後のアドレスへの接続がときどき成功した
/// (原因は特定していない)ので、本体のプロセス自身のソケットを見る。
const MAIN_LISTENING_PHP: &str = "\
    $stat = file_get_contents('/proc/self/stat');\n\
    $ppid = (int) explode(' ', substr($stat, strrpos($stat, ')') + 2))[1];\n\
    $inodes = [];\n\
    foreach (scandir(\"/proc/{$ppid}/fd\") as $fd) {\n\
      $link = @readlink(\"/proc/{$ppid}/fd/{$fd}\");\n\
      if ($link !== false && preg_match('/^socket:\\[(\\d+)\\]$/', $link, $m) === 1) { $inodes[$m[1]] = true; }\n\
    }\n\
    $sockets = count($inodes);\n\
    $listening = [];\n\
    foreach (['/proc/net/tcp', '/proc/net/tcp6'] as $table) {\n\
      foreach (array_slice(file($table), 1) as $row) {\n\
        $columns = preg_split('/\\s+/', trim($row));\n\
        if ($columns[3] === '0A' && isset($inodes[$columns[9]])) { $listening[] = $columns[1]; }\n\
      }\n\
    }\n";

/// text 形式(既定)で実行し、標準出力、標準エラー出力、終了コードを返す。
fn text(project: &Project, args: &[&str]) -> (String, String, Option<i32>) {
    let output = project.run(args);
    (
        String::from_utf8(output.stdout).expect("標準出力は UTF-8"),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code(),
    )
}

const TEXT_TESTS: &str = "#[Test] function passes(): void { assert_true(true); }\n\
     #[Test('合計が合う')] function fails(): void { echo 'printed by test'; assert_eq(100, 250); }\n\
     #[Test, Skip('後で')] function skipped(): void {}\n";

/// 準備ファイル `tests/bootstrap.php` の中身が `$bootstrap` のプロジェクト。テストは、実行されると
/// `ran` を作る。
fn project_with_bootstrap(bootstrap: &str) -> Project {
    Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file("tests/bootstrap.php", &format!("<?php\n{bootstrap}\n"))
        .tests(
            "A",
            "#[Test] function a(): void { touch('ran'); fail('実行されない'); }\n",
        )
}

fn php_has_pcntl() -> bool {
    Command::new("php")
        .args(["-r", "exit(function_exists('pcntl_fork') ? 0 : 1);"])
        .status()
        .is_ok_and(|status| status.success())
}

/// 捨てられるたびに、自分を指す新しいオブジェクトを作るクラス。循環参照の回収が終わらない。php が
/// 終わるときにも作り続け、メモリ不足の fatal error を標準出力に出す。
const BREEDER: &str = "final class Breeder { public ?Breeder $self = null; public function __construct() { $this->self = $this; } public function __destruct() { new Breeder(); } }\n";

/// 何も回収しなかった回収は全て時間がかかったとみなし、1回でもあれば、それ以降の境界の回収を省く設定。
const SKIP_COLLECTIONS: [(&str, &str); 1] = [("PTEST_COLLECT_LIMITS", "0:0:1")];

/// 境界の回収を省き始めるための、何も残さないテスト。
const WARM: &str = "#[Test] function warm(): void { assert_true(true); }\n";

/// 自分自身を指すオブジェクトを残すテスト `leaves`。デストラクタは `$destructor` を実行する。
fn leaves_loop(destructor: &str) -> String {
    format!(
        "final class Loop {{ public ?Loop $self = null; public function __construct() {{ $this->self = $this; }} public function __destruct() {{ {destructor} }} }}\n\
         #[Test] function leaves(): void {{ new Loop(); assert_true(true); }}\n"
    )
}

/// 出力の行のどこにも、プロジェクトのルートの絶対パスが無いこと。
fn assert_no_absolute_root(project: &Project, lines: &[Value]) {
    let roots = [
        project.dir.path().to_path_buf(),
        fs::canonicalize(project.dir.path()).expect("ルートを解決できる"),
    ];
    for line in lines {
        let text = line.to_string();
        for root in &roots {
            let root = root.to_str().expect("UTF-8");
            assert!(!text.contains(root), "{text}");
        }
    }
}

/// 省いた回収の後に表に出た失敗の説明に、省いたことと、省いた範囲の最初のテストが書かれていること。
fn assert_names_skipped_range(message: &Value, first: &str) {
    let message = message.as_str().expect("message は文字列");
    assert!(message.contains("deferred"), "{message}");
    assert!(message.contains(first), "{message}");
}

/// テスト本体が、フレームワークの後始末と同じく、積まれているエラーハンドラを全て外す。
const REMOVES_EVERY_HANDLER: &str =
    "while (get_error_handler() !== null) { restore_error_handler(); }";

/// 外されたら warning を出すオブジェクト。
const NOISY: &str =
    "final class Noisy { public function __destruct() { $a = []; $b = $a['in destructor']; } }\n";

/// 上限時間を 1 秒にした設定。
const ONE_SECOND: &str = "timeout = 1\n";

/// 実行されると、プロジェクトのルートに `ran-{name}` を作って成功するテスト `name`。
fn marks(name: &str) -> String {
    format!("#[Test] function {name}(): void {{ touch('ran-{name}'); assert_true(true); }}\n")
}

fn ran(project: &Project, name: &str) -> bool {
    project.dir.path().join(format!("ran-{name}")).exists()
}

/// 未実行の件数を確かめる。
fn assert_counts(lines: &[Value], passed: u64, failed: u64, skipped: u64, not_run: u64) {
    let summary = consistent_summary(lines);
    assert_eq!(
        [
            &summary["passed"],
            &summary["failed"],
            &summary["skipped"],
            &summary["not_run"]
        ],
        [passed, failed, skipped, not_run],
        "{summary}"
    );
}
