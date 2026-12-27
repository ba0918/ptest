use super::*;

/// 上限(`pipe-max-size`)が `PIPE_BYTES` 以上の環境で、ワーカーの標準出力のパイプが広がっていること。
#[cfg(target_os = "linux")]
#[test]
fn stdout_pipe_of_a_worker_is_widened_to_one_mebibyte() {
    let limit: usize = std::fs::read_to_string("/proc/sys/fs/pipe-max-size")
        .expect("read pipe-max-size")
        .trim()
        .parse()
        .expect("pipe-max-size is a number");
    if limit < PIPE_BYTES {
        return;
    }
    let mut child = ProcessCommand::new("true")
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn true");
    let stdout = child.stdout.take().expect("piped stdout");
    let pipe = nonblocking(stdout).expect("set non-blocking");
    child.wait().expect("wait for true");

    assert_eq!(
        rustix::pipe::fcntl_getpipe_size(&pipe).expect("read the pipe size"),
        PIPE_BYTES
    );
}

/// 読むたびに、渡された領域を全て埋める(書き続けるプロセスがパイプを満たし続ける場合)。
struct AlwaysFull;

impl Read for AlwaysFull {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(b'z');
        Ok(buf.len())
    }
}

/// 渡されたものを捨てる。
struct Discard;

impl OutputSink for Discard {
    fn write(&self, _worker: usize, _bytes: &[u8]) {}
}

fn stdout_of(pipe: impl Read + Send + 'static) -> Stdout {
    Stdout {
        pipe: Some(Box::new(pipe)),
        splitter: Splitter::new("n"),
        number: 1,
        output: Arc::new(Discard),
        tail: Arc::new(Mutex::new(Vec::new())),
        buffer: vec![0; PIPE_READ_BYTES],
        discard: false,
    }
}

/// 読まれた回数を数え、読むものは無い(待たずに戻る)パイプ。
struct Counted(Arc<AtomicU64>);

impl Read for Counted {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Err(io::ErrorKind::WouldBlock.into())
    }
}

/// `Ticker` のスレッドを使わずに目を覚まさせる登録と、そのパイプが読まれた回数。
fn watched_once() -> (Registry, Arc<SharedStdout>, Arc<AtomicU64>) {
    let reads = Arc::new(AtomicU64::new(0));
    let stdout = Arc::new(SharedStdout {
        stdout: Mutex::new(stdout_of(Counted(Arc::clone(&reads)))),
        activity: AtomicU64::new(0),
    });
    let registry = Registry::default();
    registry.lock().push(Watch {
        id: 0,
        stdout: Arc::clone(&stdout),
        seen: 0,
    });
    (registry, stdout, reads)
}

#[test]
fn waiting_for_a_worker_to_end_checks_soon_at_first_and_gives_up_after_the_limit() {
    let pauses: Vec<Duration> = exit_wait_pauses(EXIT_WAIT).collect();

    assert!(pauses[0] <= Duration::from_micros(200), "{pauses:?}");
    assert!(pauses.iter().all(|p| *p <= Duration::from_millis(5)));
    let total: Duration = pauses.iter().sum();
    assert!(
        (EXIT_WAIT..EXIT_WAIT + Duration::from_millis(10)).contains(&total),
        "{total:?}"
    );
}

/// `path` に pid が書かれるまで(長くても 10 秒)待ち、その pid を返す。
fn pid_written_in(path: &Path) -> String {
    for _ in 0..1000 {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Some(pid) = text.lines().next()
        {
            return pid.to_owned();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{} に pid が書かれない", path.display());
}

#[test]
fn worker_whose_stderr_thread_the_system_refuses_is_ended_and_the_error_says_so() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let pid_file = dir.path().join("pid");
    // php の代わりに、自分の pid を書いてから接続せずに待ち続けるプロセス
    let php = dir.path().join("php.sh");
    std::fs::write(
        &php,
        format!(
            "#!/bin/sh\necho $$ > '{}.tmp'\nmv '{}.tmp' '{}'\nexec sleep 30\n",
            pid_file.display(),
            pid_file.display(),
            pid_file.display()
        ),
    )
    .expect("ファイルを書ける");
    let mut permissions = std::fs::metadata(&php)
        .expect("ファイルがある")
        .permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&php, permissions).expect("実行できるようにできる");
    let config = WorkerConfig {
        php: php.to_str().expect("UTF-8").to_owned(),
        root: dir.path().to_path_buf(),
        library: dir.path().to_path_buf(),
        output: Arc::new(Discard),
        xdebug_mode: None,
        ticker: Arc::new(Ticker::start().expect("スレッドを作れる")),
        spin: false,
        coverage: None,
        processes: Default::default(),
        refuse_after_abort: false,
    };
    let listener = Listener::new().expect("待てる");

    let started = std::time::Instant::now();
    // プロセスが pid を書いてから、スレッドを作れなかったことにする
    let refused = Worker::start_spawning(&listener, &config, 1, &|| false, &|| {
        pid_written_in(&pid_file);
        false
    });

    assert!(
        matches!(refused, Err(WorkerError::Thread(_))),
        "{:?}",
        refused.as_ref().err()
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    let pid = pid_written_in(&pid_file);
    assert!(
        !PathBuf::from(format!("/proc/{pid}")).exists(),
        "プロセス {pid} が残っている"
    );
}

#[test]
fn ticker_whose_thread_the_system_refuses_is_an_error() {
    assert!(Ticker::start_spawning(&|| false).is_err());
}

#[test]
fn ticker_reads_the_pipe_of_a_worker_only_after_a_tick_without_exchanges() {
    let (registry, stdout, reads) = watched_once();

    stdout.active();
    registry.tick();
    let after_exchange = reads.load(Ordering::Relaxed);
    registry.tick();
    let after_quiet_tick = reads.load(Ordering::Relaxed);

    assert_eq!((after_exchange, after_quiet_tick), (0, 1));
}

#[test]
fn ticker_skips_a_pipe_that_the_worker_thread_is_reading() {
    let (registry, stdout, reads) = watched_once();

    let held = stdout.lock();
    registry.tick();
    drop(held);

    assert_eq!(reads.load(Ordering::Relaxed), 0);
}

#[test]
fn reading_a_pipe_that_stays_full_returns() {
    let mut stdout = stdout_of(AlwaysFull);

    assert_eq!(stdout.read_available(), Drained::Some);
}

#[test]
fn output_of_a_result_whose_end_does_not_arrive_in_a_pipe_that_stays_full_is_given_up() {
    let stdout = SharedStdout {
        stdout: Mutex::new(stdout_of(AlwaysFull)),
        activity: AtomicU64::new(0),
    };
    let mut deadlines = [false, true].into_iter();
    let output = stdout.drain_until(Splitter::take_finished, || {
        deadlines.next().expect("期限を過ぎた後も読み続けている")
    });
    assert_eq!(output, None);
    assert_eq!(deadlines.next(), None, "期限の前に読み取りを打ち切った");
}

/// ループバックの TCP でつないだ組。`POLL_INTERVAL` の読み取りの上限時間を、本体と同じく受け取る側に付ける。
fn connected_pair() -> (TcpStream, TcpStream) {
    use std::net::{Ipv4Addr, TcpListener};
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let sender = TcpStream::connect(listener.local_addr().expect("address")).expect("connect");
    let (receiver, _) = listener.accept().expect("accept");
    receiver
        .set_read_timeout(Some(POLL_INTERVAL))
        .expect("set timeout");
    (sender, receiver)
}

#[test]
fn spin_finds_bytes_that_are_already_there() {
    use std::io::Write as _;
    let (mut sender, receiver) = connected_pair();
    sender.write_all(b"x").expect("write");
    let mut byte = [0];
    assert_eq!(receiver.peek(&mut byte).expect("データの到着を待つ"), 1);
    assert!(spin_until_readable(&receiver).expect("spin"));
    assert_eq!(receiver.peek(&mut byte).expect("データが残っている"), 1);
    assert_eq!(byte, *b"x");
}

#[test]
fn spin_gives_up_after_the_limit_when_nothing_arrives() {
    let (_sender, receiver) = connected_pair();

    let started = Instant::now();
    let readable = spin_until_readable(&receiver).expect("spin");

    assert!(!readable);
    assert!(started.elapsed() >= SPIN_LIMIT, "{:?}", started.elapsed());
}

#[test]
fn socket_waits_with_its_timeout_again_after_a_spin() {
    let (_sender, receiver) = connected_pair();
    // カーネルの時計の刻みに丸められた値
    let timeout = receiver.read_timeout().expect("timeout");
    spin_until_readable(&receiver).expect("spin");

    let started = Instant::now();
    let error = (&receiver).read(&mut [0; 1]).expect_err("nothing to read");

    assert!(
        matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ),
        "{error:?}"
    );
    // 待たずに戻るままなら、すぐに戻る
    assert!(
        started.elapsed() >= POLL_INTERVAL / 2,
        "{:?}",
        started.elapsed()
    );
    assert_eq!(receiver.read_timeout().expect("timeout"), timeout);
}
