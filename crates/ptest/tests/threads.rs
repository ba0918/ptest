//! テストが php のスレッドを作るプロジェクト(`parallel` 拡張を使う)と、同じ処理をスレッドを作らずに行う
//! プロジェクトを、拡張を読み込ませる実行で比べる。最初のスレッドの記録と mutant の判定が同じになり、
//! スレッドの中だけで実行されたコードは記録に入らず、そのことの通知が実行ごとに1行出ることを確かめる。
//!
//! `parallel` を読み込んでいない php では、検査を飛ばす。環境変数 `PTEST_TEST_REQUIRE_PARALLEL` が `1` のとき
//! (CI のスレッド対応版の php のイメージ)は、飛ばさずに失敗させる。

#[path = "support/execution.rs"]
mod execution;
mod support;
use execution::{HEADER, fixture};

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use ptest_runner::coverage::THREAD_LINE;
use serde_json::Value;

/// 検査の php が `parallel` を読み込んでいるか。読み込んでいなければ、飛ばすことを標準エラー出力に書く
/// (`PTEST_TEST_REQUIRE_PARALLEL` が `1` なら失敗させる)。
fn threads_available() -> bool {
    let output = Command::new("php")
        .args(["-r", "echo extension_loaded('parallel') ? 'yes' : 'no';"])
        .output()
        .expect("php を起動できる");
    if output.stdout == b"yes" {
        return true;
    }
    assert!(
        std::env::var_os("PTEST_TEST_REQUIRE_PARALLEL").is_none_or(|v| v != "1"),
        "PTEST_TEST_REQUIRE_PARALLEL=1 だが、php が parallel 拡張を読み込んでいない: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!("php が parallel 拡張を読み込んでいないので、スレッドを作る検査を飛ばす");
    false
}

/// 最初のスレッドで実行するコード。`unused` はどのテストも通らない(記録の比較に、通っていない行を含める)。
const MAIN: &str = r#"<?php
namespace App;

final class Main
{
    public static function before(int $x): int
    {
        if ($x > 0) {
            return $x + 1;
        }
        return 0;
    }

    public static function during(int $n): int
    {
        $sum = 0;
        for ($i = 0; $i < $n; $i++) {
            $sum += $i % 3 === 0 ? 2 : 1;
        }
        return $sum;
    }

    public static function after(int $x): int
    {
        return $x > 3 && $x < 100 ? $x - 1 : $x * 2;
    }

    public static function unused(int $x): int
    {
        return $x > 0 ? 1 : 2;
    }
}
"#;

/// スレッドの中で実行するコード(スレッドを作らないプロジェクトでは、最初のスレッドで実行する)。`spin` と
/// `job()` が返すクロージャは、`$rounds` が 0 なら `$stop` のファイルができるまで、そうでなければ `$rounds`
/// 回まわる。1回目の後に `$started` のファイルを作る。`job()` 自身は、どちらのプロジェクトでも最初のスレッドで
/// 実行する(クロージャは、最初のスレッドで計装済みコードとしてコンパイルされて、スレッドに写される)。
/// クロージャの `switch` は変数1つを比べるので、計装は判定の始まりを、テストの番号を渡さない文(`s(K);`)にする
/// (拡張が今のテストの番号を読む形)。
const IN_THREAD: &str = r#"<?php
namespace App;

final class InThread
{
    public static function spin(string $started, string $stop, int $rounds): int
    {
        $total = 0;
        for ($round = 1; ; $round = $round + 1) {
            $total = $total + self::work($round);
            if ($round === 1) {
                touch($started);
            }
            if ($rounds > 0 ? $round >= $rounds : is_file($stop)) {
                return $total;
            }
        }
    }

    public static function work(int $n): int
    {
        $sum = 0;
        for ($i = 0; $i < 50; $i++) {
            if (($i + $n) % 2 === 0 && $i > 10) {
                $sum = $sum + $i;
            } else {
                $sum = $sum - 1;
            }
        }
        return $sum;
    }

    public static function job(): \Closure
    {
        return static function (string $started, string $stop, int $rounds): int {
            $total = 0;
            for ($round = 1; ; $round = $round + 1) {
                $total = $total + ($round % 7 > 3 ? 1 : 0);
                $parity = $round & 1;
                switch ($parity) {
                    case 1:
                        $total = $total + 2;
                        break;
                    default:
                        $total = $total - 1;
                }
                if ($round === 1) {
                    touch($started);
                }
                if ($rounds > 0 ? $round >= $rounds : is_file($stop)) {
                    return $total;
                }
            }
        };
    }
}
"#;

/// どちらのプロジェクトのテストファイルにも置くもの。`flags()` は、スレッドの始まりと終わりを伝えるファイルの
/// パス(プロセスと呼び出しごとに別のもの)。プロジェクトの `markers/` の下に置き、プロジェクトと一緒に消す。
const COMMON: &str = r#"
use App\InThread;
use App\Main;

/** @return array{string, string} */
function flags(): array
{
    $base = dirname(__DIR__) . '/markers/' . getmypid() . '-' . uniqid('', true);
    return [$base . '-started', $base . '-stop'];
}

function wait_for(string $file): void
{
    $until = microtime(true) + 30;
    while (!is_file($file)) {
        if (microtime(true) > $until) {
            fail('the thread did not start');
        }
        usleep(1000);
    }
}

#[Test]
function a_before_any_thread(): void
{
    assert_eq(6, Main::before(5));
}
"#;

/// スレッドを作るテスト。b はスレッドが動いている間に最初のスレッドでコードを実行し(mutant で失敗しても、
/// スレッドを終わらせてから失敗する)、c で作ったスレッドは d の間も動き続けて、e で終わる。`ptest mutate` の子(fork した別のプロセス)には、親のスレッドが無いので、e は
/// スレッドを作ったプロセスでだけスレッドを終わらせる。
const WITH_THREADS: &str = r#"
final class Kept
{
    public static ?\parallel\Runtime $runtime = null;
    public static ?\parallel\Future $future = null;
    public static string $stop = '';
    public static int $pid = 0;
}

#[Test]
function b_main_code_runs_while_a_thread_runs(): void
{
    [$started, $stop] = flags();
    $runtime = new \parallel\Runtime(dirname(__DIR__) . '/src/InThread.php');
    $future = $runtime->run(static function (string $started, string $stop): int {
        return \App\InThread::spin($started, $stop, 0);
    }, [$started, $stop]);
    try {
        wait_for($started);
        assert_eq(1334, Main::during(1000));
        assert_eq(0, Main::before(0));
    } finally {
        // 失敗しても、スレッドを終わらせる(動いたままだと、\parallel\Runtime を捨てるときに、その終わりを待ち続ける)
        touch($stop);
        $value = $future->value();
        $runtime->close();
    }
    assert_true(is_int($value));
    assert_eq(3, Main::after(4));
}

#[Test]
function c_starts_a_thread_that_outlives_the_test(): void
{
    [$started, $stop] = flags();
    Kept::$runtime = new \parallel\Runtime();
    Kept::$future = Kept::$runtime->run(InThread::job(), [$started, $stop, 0]);
    Kept::$stop = $stop;
    Kept::$pid = getmypid();
    wait_for($started);
    assert_eq(3, Main::before(2));
}

#[Test]
function d_main_code_runs_while_the_kept_thread_runs(): void
{
    assert_eq(2, Main::after(1));
    assert_eq(14, Main::during(10));
}

#[Test]
function e_stops_the_kept_thread(): void
{
    if (Kept::$future !== null && Kept::$pid === getmypid()) {
        touch(Kept::$stop);
        assert_true(is_int(Kept::$future->value()));
        Kept::$runtime->close();
        Kept::$future = null;
        Kept::$runtime = null;
    }
    assert_eq(5, Main::after(6));
}
"#;

/// [`WITH_THREADS`] と同じ処理を、スレッドを作らずに行うテスト。
const WITHOUT_THREADS: &str = r#"
#[Test]
function b_main_code_runs_while_a_thread_runs(): void
{
    [$started, $stop] = flags();
    touch($stop);
    $value = InThread::spin($started, $stop, 3);
    assert_eq(1334, Main::during(1000));
    assert_eq(0, Main::before(0));
    assert_true(is_int($value));
    assert_eq(3, Main::after(4));
}

#[Test]
function c_starts_a_thread_that_outlives_the_test(): void
{
    [$started, $stop] = flags();
    touch($stop);
    assert_true(is_int((InThread::job())($started, $stop, 3)));
    assert_eq(3, Main::before(2));
}

#[Test]
function d_main_code_runs_while_the_kept_thread_runs(): void
{
    assert_eq(2, Main::after(1));
    assert_eq(14, Main::during(10));
}

#[Test]
function e_stops_the_kept_thread(): void
{
    assert_eq(5, Main::after(6));
}
"#;

struct Project {
    _dir: tempfile::TempDir,
    /// ptest の出力を受けるファイルの置き場。プロジェクトの外に置く。
    logs: tempfile::TempDir,
}

/// 1回の実行の結果。
struct Out {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Project {
    /// `threads` なら [`WITH_THREADS`]、そうでなければ [`WITHOUT_THREADS`] のテストを持つプロジェクト。
    fn new(threads: bool) -> Self {
        let tests = if threads {
            WITH_THREADS
        } else {
            WITHOUT_THREADS
        };
        let project = Project::empty()
            .file("ptest.toml", "")
            .file("src/Main.php", MAIN)
            .file("src/InThread.php", IN_THREAD)
            .file(
                "tests/bootstrap.php",
                "<?php\nrequire __DIR__ . '/../src/Main.php';\nrequire __DIR__ . '/../src/InThread.php';\n",
            )
            .tests("Threads", &format!("{COMMON}{tests}"));
        fs::create_dir(project.root().join("markers")).expect("ディレクトリを作れる");
        project
    }

    fn empty() -> Self {
        Project {
            _dir: tempfile::tempdir().expect("一時ディレクトリを作れる"),
            logs: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        }
    }

    fn root(&self) -> &Path {
        self._dir.path()
    }

    /// `relative` に `text` を書く。`ptest.toml` には、拡張を読み込ませる php と準備ファイルの設定を前に足す。
    fn file(self, relative: &str, text: &str) -> Self {
        let text = if relative == "ptest.toml" {
            format!(
                "php = \"{}\"\nbootstrap = \"tests/bootstrap.php\"\n{text}",
                fixture("php-with-ptest").display()
            )
        } else {
            text.to_owned()
        };
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
        self
    }

    /// `tests/{name}.php` に、名前空間 `T\{name}` のテストを書く。
    fn tests(self, name: &str, body: &str) -> Self {
        let header = HEADER.replace("namespace T;", &format!("namespace T\\{name};"));
        self.file(&format!("tests/{name}.php"), &format!("{header}{body}"))
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command
            .args(args)
            .env("PTEST_TEST_EXTENSION", support::extension())
            .current_dir(self.root());
        command
    }

    /// `ptest <args>` を実行する。
    fn ptest(&self, args: &[&str]) -> Out {
        let (code, stdout, stderr) = execution::capture(&mut self.command(args), self.logs.path());
        Out {
            code,
            stdout,
            stderr,
        }
    }

    /// `ptest <args>` を、標準出力と標準エラー出力を1つのファイルにまとめて実行し、まとめたものを返す。
    fn interleaved(&self, args: &[&str]) -> (Option<i32>, String) {
        let path = self.logs.path().join("both");
        let file = fs::File::create(&path).expect("ファイルを作れる");
        let status = self
            .command(args)
            .stdin(Stdio::null())
            .stdout(file.try_clone().expect("複製できる"))
            .stderr(file)
            .status()
            .expect("ptest を起動できる");
        (
            status.code(),
            fs::read_to_string(&path).expect("出力は UTF-8"),
        )
    }

    /// `ptest coverage --format jsonl <file>` の行。
    fn report(&self, file: &str) -> Vec<Value> {
        let out = self.ptest(&["coverage", "--format", "jsonl", file]);
        assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
        lines(&out.stdout)
    }
}

impl Out {
    /// 標準エラー出力の、スレッドの通知の行の数。
    fn notices(&self) -> usize {
        notices(&self.stderr)
    }
}

fn notices(text: &str) -> usize {
    text.lines()
        .filter(|line| format!("{line}\n") == THREAD_LINE)
        .count()
}

fn lines(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
        .collect()
}

/// `--verbose` を付けた実行の JSONL の `test` の行を、ID ごとに、時間とワーカーと行番号を除いて(行番号は、2つの
/// プロジェクトのテストファイルで違う)。比べる意味が無くならないよう、行が無ければ失敗させる。
fn results(out: &Out) -> BTreeMap<String, Value> {
    let results: BTreeMap<String, Value> = lines(&out.stdout)
        .into_iter()
        .filter(|l| l["type"] == "test")
        .map(|mut l| {
            l["duration_ms"] = Value::Null;
            l["worker"] = Value::Null;
            l["line"] = Value::Null;
            (l["id"].as_str().expect("ID").to_owned(), l)
        })
        .collect();
    assert!(!results.is_empty(), "{}{}", out.stdout, out.stderr);
    results
}

/// JSONL の `summary` の行の、時間、ワーカーの数、カバレッジの割合を除いたもの。
fn summary(out: &Out) -> Value {
    let mut summary = lines(&out.stdout)
        .into_iter()
        .find(|l| l["type"] == "summary")
        .unwrap_or_else(|| panic!("summary が無い: {}{}", out.stdout, out.stderr));
    summary["duration_ms"] = Value::Null;
    summary["workers"] = Value::Null;
    summary["coverage"] = Value::Null;
    summary
}

/// `ptest mutate --format jsonl` の `mutant` の行を、ファイル `file` の分だけ、ID ごとに。
fn mutants(out: &Out, file: &str) -> BTreeMap<String, Value> {
    lines(&out.stdout)
        .into_iter()
        .filter(|l| l["type"] == "mutant" && l["file"] == file)
        .map(|l| (l["id"].as_str().expect("ID").to_owned(), l))
        .collect()
}

/// 1つの `file` の行(割合)。
fn file_line(report: &[Value]) -> &Value {
    let files: Vec<&Value> = report.iter().filter(|l| l["type"] == "file").collect();
    assert_eq!(files.len(), 1, "{report:?}");
    files[0]
}

#[test]
fn coverage_of_the_first_thread_is_the_same_as_without_threads_and_code_run_only_in_threads_is_not_covered()
 {
    if !threads_available() {
        return;
    }
    let without = Project::new(false);
    let plain = without.ptest(&["run", "--coverage", "--verbose", "--format", "jsonl"]);
    assert_eq!(plain.code, Some(0), "{}{}", plain.stdout, plain.stderr);
    let main = without.report("src/Main.php");
    let in_thread = without.report("src/InThread.php");
    let all = file_line(&in_thread);
    assert_eq!(all["lines_covered"], all["lines_total"], "{in_thread:?}");

    let with = Project::new(true);
    for _ in 0..3 {
        let threaded = with.ptest(&["run", "--coverage", "--verbose", "--format", "jsonl"]);

        assert_eq!(
            threaded.code,
            Some(0),
            "{}{}",
            threaded.stdout,
            threaded.stderr
        );
        assert_eq!(results(&threaded), results(&plain));
        assert_eq!(with.report("src/Main.php"), main);
        // スレッドの中だけで実行された行と分岐は、記録に入らない(最初のスレッドで実行される `job()` の
        // `return` の行だけが通っている)
        let report = with.report("src/InThread.php");
        let only_main = file_line(&report);
        assert_eq!(only_main["lines_total"], all["lines_total"], "{report:?}");
        assert_eq!(only_main["lines_covered"], 1, "{report:?}");
        assert_eq!(only_main["branches_covered"], 0, "{report:?}");
    }
}

#[test]
fn mutant_verdicts_of_the_first_thread_are_the_same_as_without_threads_and_mutants_only_in_threads_have_no_tests()
 {
    if !threads_available() {
        return;
    }
    let without = Project::new(false);
    let plain = without.ptest(&["mutate", "--verbose", "--format", "jsonl"]);
    let main = mutants(&plain, "src/Main.php");
    assert!(!main.is_empty(), "{}", plain.stdout);
    let in_thread = mutants(&plain, "src/InThread.php");
    assert!(!in_thread.is_empty(), "{}", plain.stdout);
    assert!(
        in_thread.values().all(|m| m["status"] != "no_tests"),
        "{}",
        plain.stdout
    );

    let with = Project::new(true);
    for _ in 0..2 {
        let threaded = with.ptest(&["mutate", "--verbose", "--format", "jsonl"]);

        assert_eq!(
            threaded.code, plain.code,
            "{}{}",
            threaded.stdout, threaded.stderr
        );
        let first = mutants(&threaded, "src/Main.php");
        let differing: Vec<(&Value, Option<&Value>)> = first
            .iter()
            .filter(|(id, m)| main.get(*id) != Some(*m))
            .map(|(id, m)| (m, main.get(id)))
            .collect();
        assert_eq!(differing, Vec::<(&Value, Option<&Value>)>::new());
        assert_eq!(first.len(), main.len());
        let only_main = mutants(&threaded, "src/InThread.php");
        assert_eq!(
            only_main.keys().collect::<Vec<_>>(),
            in_thread.keys().collect::<Vec<_>>(),
            "{:?}\n{:?}",
            only_main
                .keys()
                .filter(|k| !in_thread.contains_key(*k))
                .collect::<Vec<_>>(),
            in_thread
                .keys()
                .filter(|k| !only_main.contains_key(*k))
                .collect::<Vec<_>>()
        );
        assert!(
            only_main.values().all(|m| m["status"] == "no_tests"),
            "{}",
            threaded.stdout
        );
        let summary = summary(&threaded);
        assert_eq!(
            (
                &summary["tests_failed"],
                &summary["tests_fail_when_repeated"]
            ),
            (&Value::from(0), &Value::from(0)),
            "{}",
            threaded.stdout
        );
    }
}

#[test]
fn a_run_that_loads_the_extension_tells_once_that_a_test_started_a_thread_and_nothing_else_changes()
{
    if !threads_available() {
        return;
    }
    for args in [
        &["run", "--coverage", "--verbose", "--format", "jsonl"][..],
        &["run", "--affected", "--verbose", "--format", "jsonl"][..],
    ] {
        let plain = Project::new(false).ptest(args);
        let threaded = Project::new(true).ptest(args);

        assert_eq!(plain.notices(), 0, "{args:?}: {}", plain.stderr);
        assert_eq!(threaded.notices(), 1, "{args:?}: {}", threaded.stderr);
        assert_eq!(threaded.code, plain.code, "{args:?}");
        assert_eq!(results(&threaded), results(&plain), "{args:?}");
        assert_eq!(summary(&threaded), summary(&plain), "{args:?}");
        assert_eq!(
            threaded.stderr.replace(THREAD_LINE, ""),
            plain.stderr,
            "{args:?}"
        );
    }
}

#[test]
fn a_run_without_the_extension_does_not_tell_of_threads() {
    if !threads_available() {
        return;
    }
    let run = Project::new(true).ptest(&["run", "--format", "jsonl"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(summary(&run)["passed"], 5, "{}", run.stdout);
    assert_eq!(run.notices(), 0, "{}", run.stderr);
}

/// 別のテストファイルでもスレッドを作るテスト。
const MORE_THREADS: &str = r#"
#[Test]
function another_thread(): void
{
    $runtime = new \parallel\Runtime();
    assert_eq(2, $runtime->run(static function (): int { return 1 + 1; })->value());
    $runtime->close();
}
"#;

#[test]
fn threads_in_several_workers_are_told_once() {
    if !threads_available() {
        return;
    }
    let project = Project::new(true).tests("More", MORE_THREADS);

    let run = project.ptest(&["run", "--coverage", "--workers", "2", "--format", "jsonl"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(summary(&run)["passed"], 6, "{}", run.stdout);
    assert_eq!(
        lines(&run.stdout)
            .iter()
            .find(|l| l["type"] == "summary")
            .map(|s| s["workers"].clone()),
        Some(Value::from(2)),
        "{}",
        run.stdout
    );
    assert_eq!(run.notices(), 1, "{}", run.stderr);
}

#[test]
fn mutate_tells_of_threads_once_after_its_report() {
    if !threads_available() {
        return;
    }
    let with = Project::new(true);
    for format in ["text", "jsonl"] {
        let (code, both) = with.interleaved(&["mutate", "--format", format]);

        assert_eq!(code, Some(1), "{both}");
        assert_eq!(notices(&both), 1, "{both}");
        assert!(both.ends_with(THREAD_LINE), "{format}: {both}");
    }
    let (_, both) = Project::new(false).interleaved(&["mutate", "--format", "text"]);
    assert_eq!(notices(&both), 0, "{both}");
}

#[test]
fn mutate_that_ends_with_an_error_still_tells_of_threads_after_the_error() {
    if !threads_available() {
        return;
    }
    let project = Project::new(true).file(
        "tests/bootstrap.php",
        "<?php\nrequire __DIR__ . '/../src/Main.php';\nrequire __DIR__ . '/../src/InThread.php';\n\
         $runtime = new \\parallel\\Runtime();\n\
         $runtime->run(static function (): int { return 1; })->value();\n\
         $runtime->close();\n\
         throw new \\RuntimeException('boot');\n",
    );
    for format in ["text", "jsonl"] {
        let (code, both) = project.interleaved(&["mutate", "--format", format]);

        assert_eq!(code, Some(2), "{both}");
        assert!(both.contains("boot"), "{both}");
        assert_eq!(notices(&both), 1, "{both}");
        assert!(both.ends_with(THREAD_LINE), "{format}: {both}");
    }
}

#[test]
fn fuzz_tells_of_threads_once() {
    if !threads_available() {
        return;
    }
    // 性質は常に成り立たないので、最初の試行で反例が見つかり、縮小を終えると実行が終わる。時間枠は、起動と
    // 最初の試行が遅い環境でも尽きない長さにする
    let fuzzing = |thread: &str| {
        Project::empty()
            .file("ptest.toml", "")
            .file("src/Main.php", MAIN)
            .file("src/InThread.php", IN_THREAD)
            .file(
                "tests/bootstrap.php",
                "<?php\nrequire __DIR__ . '/../src/Main.php';\n",
            )
            .tests(
                "Fuzz",
                &format!(
                    "#[Test]\nfunction draws(\\Ptest\\Draw $d): void\n{{\n    {thread}\n    \
                     assert_true(\\App\\Main::before($d->int(0, 9)) < 0);\n}}\n"
                ),
            )
            .ptest(&["fuzz", "--duration", "10m", "--format", "jsonl"])
    };
    // 試行した回数(反例が見つかったテストの行の)
    let trials = |out: &Out| {
        let failed: Vec<Value> = lines(&out.stdout)
            .into_iter()
            .filter(|l| l["type"] == "test" && l["status"] == "failed")
            .collect();
        assert_eq!(failed.len(), 1, "{}{}", out.stdout, out.stderr);
        failed[0]["trials"].as_u64().expect("試行の回数")
    };

    let threaded = fuzzing(
        "$r = new \\parallel\\Runtime(); $r->run(static function (): int { return 1; })->value(); $r->close();",
    );
    let plain = fuzzing("");

    assert_eq!(
        threaded.code,
        Some(1),
        "{}{}",
        threaded.stdout,
        threaded.stderr
    );
    assert!(trials(&threaded) > 0, "{}", threaded.stdout);
    assert_eq!(threaded.notices(), 1, "{}", threaded.stderr);
    assert_eq!(plain.code, Some(1), "{}{}", plain.stdout, plain.stderr);
    assert!(trials(&plain) > 0, "{}", plain.stdout);
    assert_eq!(plain.notices(), 0, "{}", plain.stderr);
}
