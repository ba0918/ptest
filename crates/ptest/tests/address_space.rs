//! アドレス空間の上限(`ulimit -v`)の下で `ptest run` と `ptest list` を実行して、上限の値によらず、最後まで
//! 終わることを確かめる。
//!
//! 上限が小さいときは、本体のアロケーター(mimalloc)がまとめて確保するアドレス空間が大きいと、解析のスレッドを
//! 作れずに中止する。`.cargo/config.toml` の設定で、1回に確保する大きさを小さくしている。`ptest list` の検査は、
//! その設定が無いビルドで失敗する(glibc では 152〜184 MiB、musl では 152〜168 MiB の上限で、解析のスレッドを
//! 作れない)。
//!
//! 本体の Rust のコードは mimalloc で割り当てるが、スレッドを作ると、glibc の中の処理が glibc の malloc を使う。
//! glibc の malloc は、スレッドごとにアドレス空間を 64 MiB ずつ確保する(arena)。上限の中で足りなくなると、
//! スレッドを作れずに実行を中止する。どの上限で起きるかは 64 MiB の周期でずれるので、1つの値ではなく、2周期分の
//! 上限を 8 MiB ずつ試す。

#![cfg(target_os = "linux")]

mod support;

use std::fmt::Write as _;
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

/// 試すアドレス空間の上限(MiB)。php だけでも約 130 MiB 要り、それに近いと php が自分で止まるので、十分に
/// 上から始める。
const LIMITS_MIB: std::ops::RangeInclusive<u64> = 384..=512;
const STEP_MIB: usize = 8;

/// `ptest list` で試す、小さい上限(MiB)。どの上限でも、解析のスレッドのスタックは、既定の 64 MiB ではなく、上限が
/// 小さいときの大きさ(glibc では 41 MiB、musl では 32 MiB)になる。そのスタックと、本体のほかの部分は入るが、
/// アロケーターが 128 MiB をまとめて確保すると、小さい方の上限では、スタックの場所が残らない。
const SMALL_LIMITS_MIB: std::ops::RangeInclusive<u64> = 152..=200;

/// ワーカーの数。マシンの CPU の数によらず、同じ数のスレッドを作らせる。
const WORKERS: &str = "8";

/// テストファイルの数。全てのワーカーにファイルを配る。
const FILES: u64 = 8;

/// 1回の実行を待つ上限。
const RUN_LIMIT: Duration = Duration::from_secs(60);

/// 検査のためのコマンド(`tests/fixtures/`)。
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// `FILES` 個のテストファイルに、`src/s.php` の関数を呼ぶテストを1つずつ書いたプロジェクト。
/// `ptest_toml` を `ptest.toml` に書く。
fn project(ptest_toml: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    fs::create_dir(dir.path().join("tests")).expect("tests を作れる");
    fs::create_dir(dir.path().join("src")).expect("src を作れる");
    fs::write(dir.path().join("ptest.toml"), ptest_toml).expect("書ける");
    fs::write(
        dir.path().join("src/s.php"),
        "<?php\nnamespace S;\nfunction yes(): bool { return true; }\n",
    )
    .expect("書ける");
    for i in 1..=FILES {
        fs::write(
            dir.path().join(format!("tests/F{i}.php")),
            format!(
                "<?php\nnamespace T\\F{i};\nuse Ptest\\Test;\nuse function Ptest\\assert_true;\n\
                 #[Test]\nfunction passes(): void {{ require_once __DIR__ . '/../src/s.php'; assert_true(\\S\\yes()); }}\n"
            ),
        )
        .expect("書ける");
    }
    dir
}

/// `mib` MiB の上限の下で、`root` で `ptest` に `args` を付けて、環境に `env` を足して実行する。終了の状態、
/// 標準出力、標準エラー出力を返す。
fn ptest_under_limit(
    root: &Path,
    mib: u64,
    args: &[&str],
    env: &[(&str, &Path)],
) -> (ExitStatus, String, String) {
    let logs = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let stdout = logs.path().join("stdout");
    let stderr = logs.path().join("stderr");
    let mut child = Command::new("sh")
        .arg("-c")
        // 止まったときの core を残さない
        .arg("ulimit -c 0; ulimit -v \"$1\" && shift && exec \"$@\"")
        .arg("sh")
        .arg((mib * 1024).to_string())
        .arg(env!("CARGO_BIN_EXE_ptest"))
        .args(args)
        .envs(env.iter().copied())
        // 検査を実行する環境に設定があると、本体が設定しなくても通ってしまう
        .env_remove("MALLOC_ARENA_MAX")
        .env_remove("PTEST_ARENA_RESTARTED")
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).expect("ファイルを作れる"))
        .stderr(fs::File::create(&stderr).expect("ファイルを作れる"))
        .spawn()
        .expect("sh を起動できる");
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("終了の状態を読める") {
            break status;
        }
        if started.elapsed() > RUN_LIMIT {
            let _ignored = child.kill();
            let _ignored = child.wait();
            panic!("{mib} MiB の上限で、ptest が {RUN_LIMIT:?} で終わらない");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let out = fs::read_to_string(&stdout).unwrap_or_default();
    let err = String::from_utf8_lossy(&fs::read(&stderr).unwrap_or_default()).into_owned();
    (status, out, err)
}

/// 上限ごとに `ptest run --format jsonl --workers WORKERS` に `args` を付けて、環境に `env` を足して実行し、
/// 全てのテストが通ったことを `check` で確かめる。うまくいかなかった上限を全て集めて、まとめて失敗にする。
fn sweep(root: &Path, args: &[&str], env: &[(&str, &Path)], check: impl Fn(&Value) -> bool) {
    let args = [
        &["run", "--format", "jsonl", "--workers", WORKERS][..],
        args,
    ]
    .concat();
    let mut failures = String::new();
    for mib in LIMITS_MIB.step_by(STEP_MIB) {
        let (status, out, err) = ptest_under_limit(root, mib, &args, env);
        let summary = out
            .lines()
            .last()
            .and_then(|line| serde_json::from_str::<Value>(line).ok());
        let passed = status.code() == Some(0)
            && summary.as_ref().is_some_and(|s| {
                s["type"] == "summary" && s["passed"] == FILES && s["failed"] == 0 && check(s)
            });
        if !passed {
            let _ = writeln!(
                failures,
                "{mib} MiB: 終了コード {:?}、シグナル {:?}、最後の行 {:?}、標準エラー出力 {:?}",
                status.code(),
                status.signal(),
                out.lines().last().unwrap_or_default(),
                err.trim().lines().last().unwrap_or_default(),
            );
        }
    }
    assert!(failures.is_empty(), "\n{failures}");
}

#[test]
fn run_finishes_under_any_address_space_limit_with_many_workers() {
    let project = project("");

    sweep(project.path(), &[], &[], |_| true);
}

#[test]
fn coverage_run_finishes_under_any_address_space_limit_with_many_workers() {
    let project = project(&format!(
        "php = \"{}\"\n",
        fixture("php-with-ptest").display()
    ));

    sweep(
        project.path(),
        &["--coverage"],
        &[("PTEST_TEST_EXTENSION", support::extension())],
        |summary| summary["coverage"]["lines_covered"] == 1,
    );
}

#[test]
fn list_finishes_under_a_small_address_space_limit() {
    let project = project("");
    let mut failures = String::new();

    for mib in SMALL_LIMITS_MIB.step_by(STEP_MIB) {
        let (status, out, err) =
            ptest_under_limit(project.path(), mib, &["list", "--format", "jsonl"], &[]);

        let listed = out.lines().count() as u64;
        if status.code() != Some(0) || listed != FILES {
            let _ = writeln!(
                failures,
                "{mib} MiB: 終了コード {:?}、シグナル {:?}、テスト {listed} 件、標準エラー出力 {:?}",
                status.code(),
                status.signal(),
                err.trim(),
            );
        }
    }

    assert!(failures.is_empty(), "\n{failures}");
}
