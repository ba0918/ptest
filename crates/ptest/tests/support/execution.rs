use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(crate) const HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Isolated, Skip, Test};\nuse function Ptest\\{assert_eq, assert_false, assert_true, fail};\n";

/// 1回の実行を待つ上限。
const RUN_LIMIT: Duration = Duration::from_secs(120);

/// 検査のためのコマンド(`tests/fixtures/`)。検査の中でスクリプトを書いてすぐ実行すると、同時に動く他の検査が
/// 起動したプロセスに書き込みのファイルが引き継がれ、実行に失敗することがある(Text file busy)ので、実行する
/// コマンドは置いてあるものだけにする。
pub(crate) fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

pub(crate) fn capture(command: &mut Command, logs: &Path) -> (Option<i32>, String, String) {
    let stdout = logs.join("stdout");
    let stderr = logs.join("stderr");
    let mut child = command
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).expect("ファイルを作れる"))
        .stderr(fs::File::create(&stderr).expect("ファイルを作れる"))
        .spawn()
        .expect("ptest を起動できる");
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("終了の状態を読める") {
            break status;
        }
        if started.elapsed() > RUN_LIMIT {
            let _ignored = child.kill();
            let _ignored = child.wait();
            panic!("ptest が {RUN_LIMIT:?} で終わらない");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    (
        status.code(),
        fs::read_to_string(&stdout).expect("標準出力は UTF-8"),
        String::from_utf8_lossy(&fs::read(&stderr).expect("読める")).into_owned(),
    )
}
