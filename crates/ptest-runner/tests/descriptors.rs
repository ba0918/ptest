//! ワーカーを起動して止めることを繰り返しても、本体のディスクリプタが増えない。
//!
//! 本体のプロセス全体のディスクリプタを数えるので、ほかの検査と同じプロセスで並べて動かさないよう、
//! このファイルには検査を1つだけ置く。

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ptest_core::php_version::{inspect, worker_xdebug_mode};
use ptest_runner::worker::{CollectedOutput, Worker, WorkerConfig};

/// 1回の起動で、接続を待つ上限。
const START_LIMIT: Duration = Duration::from_secs(30);

fn open_descriptors() -> usize {
    fs::read_dir("/proc/self/fd")
        .expect("ディスクリプタの一覧を読める")
        .count()
}

fn start_and_quit(config: &WorkerConfig) {
    let started = Instant::now();
    let worker = Worker::start_unless(config, 1, &|| started.elapsed() > START_LIMIT)
        .expect("ワーカーを起動できる");
    worker.quit().expect("ワーカーを終われる");
}

#[test]
fn starting_and_stopping_workers_200_times_does_not_increase_the_descriptors() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let config = WorkerConfig {
        php: "php".to_owned(),
        root: dir.path().to_path_buf(),
        library: ptest_runner::library::export(dir.path()).expect("ライブラリを書き出せる"),
        output: Arc::new(CollectedOutput::default()),
        // 本体と同じく、develop モードを外して起動する
        xdebug_mode: worker_xdebug_mode(
            &inspect("php", dir.path())
                .expect("php に問い合わせられる")
                .xdebug_modes,
        ),
    };
    // 最初の起動で一度だけ開くものを数えに入れない
    start_and_quit(&config);
    let before = open_descriptors();

    for _ in 0..200 {
        start_and_quit(&config);
    }

    assert_eq!(open_descriptors(), before);
}
