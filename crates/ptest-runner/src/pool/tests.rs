use super::*;

use std::cell::Cell;
use std::os::unix::net::UnixDatagram;

#[test]
fn exit_status_is_described_by_its_code_or_its_signal() {
    assert_eq!(
        exit_status_text(Some(ExitStatus::from_raw(3 << 8))),
        "exit code 3"
    );
    assert_eq!(
        exit_status_text(Some(ExitStatus::from_raw(9))),
        "terminated by signal 9"
    );
    assert!(exit_status_text(None).contains("stopped"));
}

/// テスト本体から開始を通知し、中止されずに最後まで進んだら記録を残す。
fn blocking_job(dir: &Path, name: &str) -> FileJob {
    let file = dir.join(format!("{name}.php"));
    std::fs::write(
        &file,
        format!(
            "<?php\nnamespace {name};\nuse Ptest\\Test;\n#[Test] function t(): void {{\n\
                $socket = stream_socket_client('udg://' . __DIR__ . '/started');\n\
                fwrite($socket, '{name}');\n\
                sleep(30);\n\
                touch(__DIR__ . '/finished');\n\
            }}\n"
        ),
    )
    .expect("ファイルを書ける");
    FileJob {
        file,
        tests: vec![JobTest::Run(TestRequest {
            function: format!("{name}\\t"),
            ..test_request()
        })],
    }
}

/// `dir` で、php のコマンド `php` のワーカーを `workers` 個まで起動する設定。
fn config_in(dir: &Path, workers: usize, php: &str) -> PoolConfig {
    let library = crate::library::export(dir).expect("ライブラリを書き出せる");
    PoolConfig {
        worker: WorkerConfig {
            php: php.to_owned(),
            root: dir.to_path_buf(),
            library,
            output: Arc::new(crate::worker::CollectedOutput::default()),
            // 本体と同じく、develop モードを外して起動する
            xdebug_mode: ptest_core::php_version::worker_xdebug_mode(
                &ptest_core::php_version::inspect("php", dir)
                    .expect("php に問い合わせられる")
                    .xdebug_modes,
            ),
            ticker: Arc::new(crate::worker::Ticker::start().expect("スレッドを作れる")),
            spin: false,
            coverage: None,
            processes: Default::default(),
            refuse_after_abort: false,
        },
        bootstrap: None,
        fail_on_warning: true,
        workers: NonZeroUsize::new(workers).expect("1 以上"),
        isolate_files: false,
        spin: Spin::Auto,
        timeout: Duration::from_secs(60),
        fail_fast: false,
        files_done: false,
        outside_hits: false,
        watch: None,
    }
}

fn stopped_for_a_thread(ran: &Result<usize, Stopped>) -> bool {
    matches!(
        ran.as_ref().map_err(|s| &s.reason),
        Err(StopReason::Worker(WorkerError::Thread(_)))
    )
}

#[test]
fn run_whose_first_worker_thread_the_system_refuses_stops_and_says_so() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let jobs = vec![blocking_job(dir.path(), "A"), blocking_job(dir.path(), "B")];

    let ran = run_until_spawning(
        &config_in(dir.path(), 2, "php"),
        jobs,
        &mut |_| Flow::Continue,
        &|_| false,
        None,
    );

    assert!(stopped_for_a_thread(&ran), "{ran:?}");
    assert_eq!(ran.as_ref().err().map(|s| s.worker), Some(1));
}

#[test]
fn run_whose_second_worker_thread_the_system_refuses_stops_the_first_worker_without_leaving_processes()
 {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let pids = dir.path().join("pids");
    // 起動した php の pid を書いてから、php になる
    let php = dir.path().join("php.sh");
    std::fs::write(
        &php,
        format!(
            "#!/bin/sh\necho $$ >> '{}'\nexec php \"$@\"\n",
            pids.display()
        ),
    )
    .expect("ファイルを書ける");
    let mut permissions = std::fs::metadata(&php)
        .expect("ファイルがある")
        .permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&php, permissions).expect("実行できるようにできる");
    let jobs = vec![blocking_job(dir.path(), "A"), blocking_job(dir.path(), "B")];
    // ワーカー 1 がテスト A を実行している途中で、ワーカー 2 のスレッドを作れなかったことにする。
    // php の起動を待つだけでは、ワーカー 1 はまだ接続を待っていて、実行中のテストを止める処理を
    // 通らない。ここで panic すると、ワーカー 1 がテストを眠り終えるまで終わらないので、待ちきれ
    // なくてもスレッドを作れなかったことにし、後で失敗にする
    let started = UnixDatagram::bind(dir.path().join("started")).expect("開始通知を受け取れる");
    started
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("待ち時間に上限を設けられる");
    let running = Cell::new(false);
    let may_spawn = |number: usize| {
        if number == 1 {
            return true;
        }
        let mut name = [0; 1];
        running.set(matches!(started.recv(&mut name), Ok(1)) && name == *b"A");
        false
    };

    let ran = run_until_spawning(
        &config_in(dir.path(), 2, php.to_str().expect("UTF-8")),
        jobs,
        &mut |_| Flow::Continue,
        &may_spawn,
        None,
    );

    assert!(running.get(), "ワーカー 1 がテスト A を始めない");
    assert!(stopped_for_a_thread(&ran), "{ran:?}");
    assert_eq!(ran.as_ref().err().map(|s| s.worker), Some(2));
    assert!(
        !dir.path().join("finished").exists(),
        "実行中のテストが中止されなかった"
    );
    let pids = std::fs::read_to_string(&pids).expect("pid が書かれている");
    // 中止したことをワーカーに知らせないと、止められた php をテストの異常終了とみなし、php を
    // 起動し直して次のファイル B に進む
    assert_eq!(
        pids.lines().count(),
        1,
        "中止した後に php を起動し直した: {pids:?}"
    );
    for pid in pids.lines() {
        assert!(
            !PathBuf::from(format!("/proc/{pid}")).exists(),
            "php のプロセス {pid} が残っている"
        );
    }
}
