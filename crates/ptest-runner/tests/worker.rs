//! 本物の php ワーカーを起動し、やり取りの形式でテストを実行させて、返ってきた結果を確かめる。

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ptest_core::php_version::{inspect, worker_xdebug_mode};
use ptest_runner::protocol::{
    CaseResult, CasesRequest, Command, Failure, FailureKind, Notice, NoticeKind, Reply, TestRequest,
};
use ptest_runner::worker::{CollectedOutput, Ticker, Worker, WorkerConfig, WorkerError};

const HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Test, Throws};\nuse function Ptest\\{assert_eq, assert_no_exception, assert_throws, assert_true, cleanup, context, fail};\n";

struct Project {
    dir: tempfile::TempDir,
    output: Arc<CollectedOutput>,
    /// 返事を待つとき、眠る前にスピン待ちするか(`WorkerConfig::spin`)。
    spin: bool,
}

impl Project {
    fn new() -> Self {
        Project {
            dir: tempfile::tempdir().expect("一時ディレクトリを作れる"),
            output: Arc::new(CollectedOutput::default()),
            spin: false,
        }
    }

    fn spinning() -> Self {
        Project {
            spin: true,
            ..Project::new()
        }
    }

    fn file(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(&path, text).expect("ファイルを書ける");
        path
    }

    /// `test.php` にテストを書いて、ワーカーで読み込む。
    fn tests(&self, body: &str) -> Session {
        self.session(None, true, body)
    }

    fn session(&self, bootstrap: Option<&str>, fail_on_warning: bool, body: &str) -> Session {
        let bootstrap = bootstrap.map(|text| self.file("bootstrap.php", text));
        let test_file = self.file("test.php", &format!("{HEADER}{body}"));
        let mut worker = self.start(1);
        worker
            .send(&Command::Init {
                bootstrap,
                fail_on_warning,
                fail_fast: false,
                isolated: false,
                coverage: None,
                operators: false,
            })
            .expect("指示を送れる");
        let deadline = deadline(&worker);
        let mut session = Session {
            worker,
            notices: Vec::new(),
            _deadline: deadline,
        };
        assert_eq!(session.next(), Reply::Ready);
        session
            .worker
            .send(&Command::Load(test_file))
            .expect("指示を送れる");
        assert_eq!(session.next(), Reply::Loaded);
        session
    }

    fn config(&self) -> WorkerConfig {
        let library =
            ptest_runner::library::export(self.dir.path()).expect("ライブラリを書き出せる");
        WorkerConfig {
            php: "php".to_owned(),
            root: self.dir.path().to_path_buf(),
            library,
            output: Arc::clone(&self.output) as Arc<_>,
            // 本体と同じく、develop モードを外して起動する
            xdebug_mode: worker_xdebug_mode(
                &inspect("php", self.dir.path())
                    .expect("php に問い合わせられる")
                    .xdebug_modes,
            ),
            ticker: Arc::new(Ticker::start().expect("スレッドを作れる")),
            spin: self.spin,
            coverage: None,
        }
    }

    /// ワーカーを起動する。接続を `REPLY_LIMIT` まで待つ。
    fn start(&self, number: usize) -> Worker {
        start_within_limit(&self.config(), number).expect("ワーカーを起動できる")
    }

    /// 実行できるファイルを書く。
    fn executable(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.file(relative, text);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("権限を変えられる");
        path
    }

    fn worker_output(&self) -> String {
        String::from_utf8_lossy(&self.output.of(1)).into_owned()
    }
}

struct Session {
    worker: Worker,
    /// 受け取った deprecation と warning。
    notices: Vec<Notice>,
    _deadline: Deadline,
}

impl Session {
    /// 次の返事。deprecation と warning は取っておいて飛ばす。
    fn next(&mut self) -> Reply {
        loop {
            match self.worker.receive() {
                Ok(Reply::Notice(notice)) => self.notices.push(notice),
                Ok(reply) => return reply,
                Err(error) => panic!("ワーカーが返事をしない: {}", describe(&error)),
            }
        }
    }

    /// テスト関数を実行させ、`Done` までの返事を返す(`Done` は除く)。
    fn run(&mut self, request: TestRequest) -> Vec<Reply> {
        self.worker
            .send(&Command::Run(request))
            .expect("指示を送れる");
        let mut replies = Vec::new();
        loop {
            match self.next() {
                Reply::Done => return replies,
                Reply::Result(result) if result.restart => {
                    panic!("作り直しを求めた(終わりが届かない): {result:?}")
                }
                reply => replies.push(reply),
            }
        }
    }

    /// 組の無いテストを実行させ、その結果を返す。
    fn result(&mut self, request: TestRequest) -> CaseResult {
        let mut replies = self.run(request);
        assert_eq!(replies.len(), 1, "{replies:?}");
        match replies.remove(0) {
            Reply::Result(result) => result,
            reply => panic!("{reply:?}"),
        }
    }

    /// 組の無いテストを実行させ、作り直しを求める結果を返す。ワーカーは、この結果の後に `Done` を
    /// 返さずに、次の指示を待つ。
    fn restarting_result(&mut self, request: TestRequest) -> CaseResult {
        self.worker
            .send(&Command::Run(request))
            .expect("指示を送れる");
        match self.next() {
            Reply::Result(result) => {
                assert!(result.restart, "作り直しを求めていない: {result:?}");
                result
            }
            reply => panic!("{reply:?}"),
        }
    }

    /// テスト関数を実行させ、続けられないことを知らせる返事が届くまで待って、その説明を返す。
    fn run_until_unrecoverable(&mut self, request: TestRequest) -> String {
        self.worker
            .send(&Command::Run(request))
            .expect("指示を送れる");
        loop {
            match self.next() {
                Reply::Unrecoverable { message } => {
                    return String::from_utf8_lossy(&message).into_owned();
                }
                Reply::Done => panic!("続けられないことが知らされなかった"),
                _ => {}
            }
        }
    }

    fn results(&mut self, request: TestRequest) -> Vec<CaseResult> {
        self.run(request)
            .into_iter()
            .filter_map(|reply| match reply {
                Reply::Result(result) => Some(result),
                Reply::Cases { .. } => None,
                reply => panic!("{reply:?}"),
            })
            .collect()
    }

    fn quit(self) {
        self.worker.quit().expect("ワーカーが終了する");
    }

    fn deprecations(&self) -> Vec<&Notice> {
        self.notices
            .iter()
            .filter(|n| n.kind == NoticeKind::Deprecation)
            .collect()
    }

    fn warnings(&self) -> Vec<&Notice> {
        self.notices
            .iter()
            .filter(|n| n.kind == NoticeKind::Warning)
            .collect()
    }
}

/// ワーカーの接続と返事を待つ上限。過ぎたら検査を失敗にする。
const REPLY_LIMIT: Duration = Duration::from_secs(30);

/// `config` でワーカーを起動する。接続を `REPLY_LIMIT` まで待ち、過ぎたら止める。
fn start_within_limit(config: &WorkerConfig, number: usize) -> Result<Worker, WorkerError> {
    let started = Instant::now();
    Worker::start_unless(config, number, &|| started.elapsed() > REPLY_LIMIT)
}

/// `worker` の返事を待つ上限を決める。過ぎたら接続を切るので、返事を待っている側は失敗する。
fn deadline(worker: &Worker) -> Deadline {
    let stopper = worker.stopper().expect("止めるためのものを作れる");
    let (cancel, cancelled) = mpsc::channel::<()>();
    let watcher = std::thread::spawn(move || {
        if cancelled.recv_timeout(REPLY_LIMIT) == Err(mpsc::RecvTimeoutError::Timeout) {
            stopper.stop();
        }
    });
    Deadline {
        cancel: Some(cancel),
        watcher: Some(watcher),
    }
}

/// 返事を待つ上限。手放すと、上限を取り消す。
struct Deadline {
    cancel: Option<mpsc::Sender<()>>,
    watcher: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Deadline {
    fn drop(&mut self) {
        drop(self.cancel.take());
        if let Some(watcher) = self.watcher.take() {
            let _ignored = watcher.join();
        }
    }
}

fn describe(error: &WorkerError) -> String {
    match error {
        WorkerError::Exited { status, output } => {
            format!("{status:?}: {}", String::from_utf8_lossy(output))
        }
        WorkerError::Spawn(e) | WorkerError::Thread(e) | WorkerError::Io(e) => e.to_string(),
        WorkerError::Protocol(e) => e.reason.clone(),
        WorkerError::TimedOut => "timed out".to_owned(),
        WorkerError::Unreadable { output } => {
            format!("unreadable: {}", String::from_utf8_lossy(output))
        }
    }
}

fn test(function: &str) -> TestRequest {
    TestRequest {
        function: format!("T\\{function}"),
        before_each: Vec::new(),
        throws: None,
        cases: CasesRequest::None,
    }
}

fn with_before_each(function: &str, before_each: &[&str]) -> TestRequest {
    TestRequest {
        before_each: before_each.iter().map(|f| format!("T\\{f}")).collect(),
        ..test(function)
    }
}

fn throwing(function: &str, class: &str) -> TestRequest {
    TestRequest {
        throws: Some(class.to_owned()),
        ..test(function)
    }
}

fn listed(function: &str, labels: &[&str], selected: &[usize]) -> TestRequest {
    TestRequest {
        cases: CasesRequest::Listed {
            labels: labels.iter().map(|&l| l.to_owned()).collect(),
            selected: selected.to_vec(),
        },
        ..test(function)
    }
}

fn from(function: &str, provider: &str) -> TestRequest {
    TestRequest {
        cases: CasesRequest::From(provider.to_owned()),
        ..test(function)
    }
}

fn kinds(result: &CaseResult) -> Vec<FailureKind> {
    result.failures.iter().map(|f| f.kind).collect()
}

fn message(failure: &Failure) -> String {
    String::from_utf8_lossy(&failure.message).into_owned()
}

/// ワーカーの中で記録した順序を返すテスト関数 `order` を足す。
const ORDER: &str = "final class Log { public static array $entries = []; }\n\
    #[Test] function order(): void { assert_eq(1, 1); }\n";

#[test]
fn test_that_passes_has_no_failures_and_its_output_is_dropped() {
    let project = Project::new();
    let mut session =
        project.tests("#[Test] function passes(): void { echo 'out'; assert_true(true); }\n");

    let result = session.result(test("passes"));

    assert_eq!(result.failures, Vec::new());
    assert_eq!(result.output, Vec::<u8>::new());
    session.quit();
}

#[test]
fn failing_test_returns_its_output() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function fails(): void { echo 'before'; print ' and '; printf('%s', 'after'); fail('理由'); }\n",
    );

    let result = session.result(test("fails"));

    assert_eq!(kinds(&result), vec![FailureKind::Assertion]);
    assert_eq!(result.output, b"before and after");
    session.quit();
}

#[test]
fn output_buffer_left_open_by_the_test_is_included() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function leaves_buffer(): void { echo 'a'; ob_start(); echo 'b'; ob_start(); echo 'c'; fail('x'); }\n",
    );

    let result = session.result(test("leaves_buffer"));

    assert_eq!(result.output, b"abc");
    session.quit();
}

#[test]
fn direct_writes_and_output_of_child_processes_are_the_output_of_the_failing_test() {
    let project = Project::new();
    // 記述子を渡さない proc_open の子は、ワーカーの標準出力をそのまま使う
    let mut session = project.tests(
        "#[Test] function t(): void { echo 'e'; fwrite(STDOUT, 'f'); $p = proc_open('printf c', [], $pipes); proc_close($p); fail('x'); }\n",
    );

    let result = session.result(test("t"));
    session.quit();

    assert_eq!(result.output, b"efc");
    assert!(!project.worker_output().contains("efc"));
}

#[test]
fn output_is_the_bytes_written_whether_or_not_it_ends_with_a_newline() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function line(): void { echo \"one\\ntwo\\n\"; fail('x'); }\n\
         #[Test] function partial(): void { echo \"one\\ntwo\"; fail('x'); }\n",
    );

    let line = session.result(test("line"));
    let partial = session.result(test("partial"));

    assert_eq!(line.output, b"one\ntwo\n");
    assert_eq!(partial.output, b"one\ntwo");
    session.quit();
}

#[test]
fn output_of_a_failing_test_is_not_in_the_output_of_the_next_failing_test() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function first(): void { echo 'first'; fail('x'); }\n\
         #[Test] function second(): void { echo 'second'; fail('x'); }\n",
    );

    let first = session.result(test("first"));
    let second = session.result(test("second"));

    assert_eq!(first.output, b"first");
    assert_eq!(second.output, b"second");
    session.quit();
}

#[test]
fn test_that_writes_more_than_the_pipe_holds_without_a_newline_finishes_with_its_output() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function large(): void { echo str_repeat('x', 1024 * 1024); fail('x'); }\n\
         #[Test] function direct(): void { fwrite(STDOUT, str_repeat('y', 300 * 1024)); fail('x'); }\n",
    );

    let large = session.result(test("large"));
    let direct = session.result(test("direct"));

    assert_eq!(large.output, vec![b'x'; 1024 * 1024]);
    assert_eq!(direct.output, vec![b'y'; 300 * 1024]);
    session.quit();
}

/// 遅いテストと大きく書くテストを交互に実行する回数。
const SLOW_THEN_LARGE_ROUNDS: usize = 10;

/// 大きく書くテストにかかった時間の合計の上限。返事を待つ時間切れ(50 ミリ秒)まで本体がパイプを
/// 読まない作りでは、遅いテストの後の大きく書くテストは、1件ごとに 50 ミリ秒以上止まる(合計で
/// 500 ミリ秒以上)。その半分を上限にして、負荷の高いマシンでの揺れを許す。
const SLOW_THEN_LARGE_LIMIT: Duration = Duration::from_millis(250);

/// 遅いテスト(120 ミリ秒)の直後に、`large` がパイプの容量を大きく超えて書く。`large` の結果が届くまでの
/// 時間の合計を返し、出力がそのテストのものであることを確かめる。
fn slow_then_large(large: &str, byte: u8) -> Duration {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "#[Test] function slow(): void {{ usleep(120000); assert_true(true); }}\n\
         #[Test] function large(): void {{ {large}; fail('x'); }}\n"
    ));
    let mut total = Duration::ZERO;
    for _ in 0..SLOW_THEN_LARGE_ROUNDS {
        session.result(test("slow"));
        let started = Instant::now();
        let result = session.result(test("large"));
        total += started.elapsed();
        assert_eq!(result.output, vec![byte; 300 * 1024]);
    }
    session.quit();
    total
}

#[test]
fn echo_far_beyond_the_pipe_right_after_a_slow_test_does_not_wait_for_the_reply_timeout() {
    let total = slow_then_large("echo str_repeat('e', 300 * 1024)", b'e');

    assert!(total < SLOW_THEN_LARGE_LIMIT, "{total:?}");
}

#[test]
fn direct_write_far_beyond_the_pipe_right_after_a_slow_test_does_not_wait_for_the_reply_timeout() {
    // 中継を通らないので、ワーカーは読むよう頼めない
    let total = slow_then_large("fwrite(STDOUT, str_repeat('d', 300 * 1024))", b'd');

    assert!(total < SLOW_THEN_LARGE_LIMIT, "{total:?}");
}

#[test]
fn tests_that_write_less_than_the_request_threshold_send_no_request_to_read() {
    let project = Project::new();
    // 1件ずつは少なく、合わせると多い。数えるのは結果ごとに始め直す
    let mut session = project.tests(
        "#[Test] function small(): void { for ($i = 0; $i < 8; $i++) { echo str_repeat('s', 1000); } fail('x'); }\n",
    );

    for _ in 0..50 {
        let result = session.result(test("small"));
        assert_eq!(result.output, vec![b's'; 8000]);
    }

    assert_eq!(session.worker.read_requests(), 0);
    session.quit();
}

#[test]
fn test_that_echoes_more_than_the_pipe_holds_asks_the_main_program_to_read() {
    let project = Project::new();
    let mut session = project
        .tests("#[Test] function large(): void { echo str_repeat('x', 300 * 1024); fail('x'); }\n");

    let result = session.result(test("large"));

    assert_eq!(result.output, vec![b'x'; 300 * 1024]);
    // 本体が読まないまま、パイプの容量(64 KiB)を超えて書かない
    assert!(
        session.worker.read_requests() >= 300 / 64,
        "{}",
        session.worker.read_requests()
    );
    session.quit();
}

fn php_has_pcntl() -> bool {
    std::process::Command::new("php")
        .args(["-r", "exit(function_exists('pcntl_fork') ? 0 : 1);"])
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
fn child_forked_by_a_test_that_echoes_a_lot_neither_asks_to_read_nor_is_made_to_exit() {
    if !php_has_pcntl() {
        return;
    }
    let project = Project::new();
    // 子は、書き終えてから印のファイルを作る。途中で終わらされると、ファイルが無い
    let mut session = project.tests(
        "#[Test] function forks(): void { $pid = pcntl_fork(); if ($pid === 0) { echo str_repeat('c', 300 * 1024); file_put_contents('child-done', 'yes'); return; } pcntl_waitpid($pid, $status); fail('x'); }\n\
         #[Test] function after(): void { echo 'after'; fail('x'); }\n",
    );

    let forks = session.result(test("forks"));
    let after = session.result(test("after"));

    assert!(project.dir.path().join("child-done").exists());
    assert_eq!(forks.output, vec![b'c'; 300 * 1024]);
    assert_eq!(after.output, b"after");
    assert_eq!(session.worker.read_requests(), 0);
    session.quit();
}

#[test]
fn process_left_by_a_test_that_keeps_writing_to_the_worker_output_does_not_stop_the_next_tests() {
    let project = Project::new();
    // yes は、ワーカーの標準出力に書き続ける。1行をパイプの容量より長くして、パイプを常に満たす。
    // pid を書いておき、検査の最後に止める
    let mut session = project.tests(
        "#[Test] function leaves(): void { $p = proc_open(['yes', str_repeat('y', 100000)], [], $pipes); file_put_contents('yes-pid', (string) proc_get_status($p)['pid']); fail('x'); }\n\
         #[Test] function next(): void { echo 'next'; fail('x'); }\n",
    );

    let started = Instant::now();
    let leaves = session.result(test("leaves"));
    let next = session.result(test("next"));
    let elapsed = started.elapsed();
    let pid = fs::read_to_string(project.dir.path().join("yes-pid")).unwrap_or_default();
    let _ignored = std::process::Command::new("kill")
        .args(["-9", &pid])
        .status();

    assert_eq!(kinds(&leaves), vec![FailureKind::Assertion]);
    // 残したプロセスの書いた内容は、どのテストの出力になるかを保証しない
    assert!(
        next.output.windows(4).any(|w| w == b"next"),
        "{:?}",
        next.output.len()
    );
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    session.worker.kill();
}

#[test]
fn output_after_an_echo_does_not_make_header_or_session_start_warn_in_the_next_test() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function prints(): void { echo 'printed'; assert_true(!headers_sent()); }\n\
         #[Test] function sends_header(): void { header('X-Test: 1'); assert_true(true); }\n\
         #[Test] function starts_session(): void { session_start(); session_write_close(); assert_true(true); }\n",
    );

    let prints = session.result(test("prints"));
    let header = session.result(test("sends_header"));
    let session_start = session.result(test("starts_session"));

    assert_eq!(prints.failures, Vec::new(), "{prints:?}");
    assert_eq!(header.failures, Vec::new(), "{header:?}");
    assert_eq!(session_start.failures, Vec::new(), "{session_start:?}");
    session.quit();
}

#[test]
fn buffer_left_open_by_the_bootstrap_is_closed_and_its_content_goes_to_the_worker_output() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\nob_start();\necho 'from bootstrap';\n"),
        true,
        "#[Test] function t(): void { echo 'mine'; fail('x'); }\n",
    );

    let result = session.result(test("t"));
    session.quit();

    assert_eq!(result.output, b"mine");
    assert!(project.worker_output().contains("from bootstrap"));
}

#[test]
fn buffer_that_cannot_be_closed_left_by_the_bootstrap_is_a_load_failure() {
    let project = Project::new();
    let bootstrap = project.file("bootstrap.php", "<?php\nob_start(null, 0, 0);\n");
    let mut worker = project.start(1);

    worker
        .send(&Command::Init {
            bootstrap: Some(bootstrap),
            fail_on_warning: true,
            fail_fast: false,
            isolated: false,
            coverage: None,
            operators: false,
        })
        .expect("指示を送れる");
    let reply = worker.receive().expect("返事がある");

    let Reply::LoadFailed {
        failure: Failure { message, .. },
        ..
    } = reply
    else {
        panic!("{reply:?}");
    };
    assert!(
        String::from_utf8_lossy(&message).contains("閉じられない出力バッファ"),
        "{}",
        String::from_utf8_lossy(&message)
    );
    worker.kill();
}

#[test]
fn buffer_left_open_by_a_cases_from_function_is_closed_outside_the_tests() {
    let project = Project::new();
    let mut session = project.tests(
        "function rows(): array { ob_start(); echo 'from provider'; return [[1]]; }\n\
         #[Test, CasesFrom('rows')] function each(int $v): void { echo 'case'; fail('x'); }\n",
    );

    let results = session.results(from("each", "rows"));
    session.quit();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].output, b"case");
    assert!(project.worker_output().contains("from provider"));
}

#[test]
fn buffer_that_cannot_be_closed_left_by_a_cases_from_function_cannot_be_continued() {
    let project = Project::new();
    let mut session = project.tests(
        "function rows(): array { ob_start(null, 0, 0); return [[1]]; }\n\
         #[Test, CasesFrom('rows')] function each(int $v): void { assert_true(true); }\n",
    );

    let replies = session.run_until_unrecoverable(from("each", "rows"));

    assert!(replies.contains("閉じられない出力バッファ"), "{replies}");
    session.worker.kill();
}

#[test]
fn each_case_run_one_after_another_has_its_own_output() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test, Cases(['a' => ['a'], 'b' => ['b'], 'c' => ['c']])] function each(string $v): void { echo $v; fail('x'); }\n",
    );

    let results = session.results(listed("each", &["a", "b", "c"], &[0, 1, 2]));

    let outputs: Vec<&[u8]> = results.iter().map(|r| r.output.as_slice()).collect();
    assert_eq!(outputs, vec![&b"a"[..], b"b", b"c"]);
    session.quit();
}

#[test]
fn before_each_functions_run_in_order_before_the_body_and_cleanups_in_reverse_after() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         #[BeforeEach] function first(): void {{ Log::$entries[] = 'first'; cleanup(static function () {{ Log::$entries[] = 'cleanup first'; }}); }}\n\
         #[BeforeEach] function second(): void {{ Log::$entries[] = 'second'; }}\n\
         #[Test] function body(): void {{ Log::$entries[] = 'body'; cleanup(static function () {{ Log::$entries[] = 'cleanup A'; }}); cleanup(static function () {{ Log::$entries[] = 'cleanup B'; }}); assert_no_exception(); }}\n\
         #[Test] function check(): void {{ assert_eq(['first', 'second', 'body', 'cleanup B', 'cleanup A', 'cleanup first'], Log::$entries); }}\n"
    ));

    let body = session.result(with_before_each("body", &["first", "second"]));
    let check = session.result(test("check"));

    assert_eq!(body.failures, Vec::new());
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    session.quit();
}

#[test]
fn exception_in_before_each_skips_the_rest_and_the_body_but_runs_cleanups() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         #[BeforeEach] function first(): void {{ cleanup(static function () {{ Log::$entries[] = 'cleanup'; }}); throw new \\RuntimeException('前準備'); }}\n\
         #[BeforeEach] function second(): void {{ Log::$entries[] = 'second'; }}\n\
         #[Test] function body(): void {{ Log::$entries[] = 'body'; assert_true(true); }}\n\
         #[Test] function check(): void {{ assert_eq(['cleanup'], Log::$entries); }}\n"
    ));

    let body = session.result(with_before_each("body", &["first", "second"]));
    let check = session.result(test("check"));

    assert_eq!(kinds(&body), vec![FailureKind::Setup]);
    assert!(message(&body.failures[0]).contains("前準備"));
    assert!(body.failures[0].place.is_some());
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    session.quit();
}

#[test]
fn assertion_failure_in_before_each_is_a_setup_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "#[BeforeEach] function setup(): void { assert_eq(1, 2); }\n#[Test] function body(): void { assert_true(true); }\n",
    );

    let result = session.result(with_before_each("body", &["setup"]));

    assert_eq!(kinds(&result), vec![FailureKind::Setup]);
    session.quit();
}

#[test]
fn exception_in_the_body_still_runs_the_cleanups_registered_before_it() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         #[Test] function body(): void {{ cleanup(static function () {{ Log::$entries[] = 'cleanup'; }}); throw new \\LogicException('本体'); }}\n\
         #[Test] function check(): void {{ assert_eq(['cleanup'], Log::$entries); }}\n"
    ));

    let body = session.result(test("body"));
    let check = session.result(test("check"));

    assert_eq!(kinds(&body), vec![FailureKind::Exception]);
    let failure = &body.failures[0];
    assert!(message(failure).contains("LogicException") && message(failure).contains("本体"));
    assert!(failure.trace.is_some());
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    session.quit();
}

#[test]
fn error_thrown_by_the_body_is_an_exception_failure() {
    let project = Project::new();
    let mut session = project.tests("#[Test] function type_error(): void { strlen([]); }\n");

    let result = session.result(test("type_error"));

    assert_eq!(kinds(&result), vec![FailureKind::Exception]);
    assert!(message(&result.failures[0]).contains("TypeError"));
    session.quit();
}

#[test]
fn every_cleanup_runs_even_when_some_throw_and_each_is_a_cleanup_failure() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         #[Test] function body(): void {{\n\
           cleanup(static function () {{ Log::$entries[] = 'A'; }});\n\
           cleanup(static function () {{ throw new \\RuntimeException('B'); }});\n\
           cleanup(static function () {{ assert_eq(1, 2); }});\n\
           assert_true(true);\n\
         }}\n\
         #[Test] function check(): void {{ assert_eq(['A'], Log::$entries); }}\n"
    ));

    let body = session.result(test("body"));
    let check = session.result(test("check"));

    assert_eq!(
        kinds(&body),
        vec![FailureKind::Cleanup, FailureKind::Cleanup]
    );
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    session.quit();
}

#[test]
fn failures_of_several_kinds_are_returned_in_the_order_they_happened() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function many(): void {\n\
           cleanup(static function () { throw new \\RuntimeException('片付け'); });\n\
           $a = [];\n\
           $a['missing'];\n\
           try { assert_eq(1, 2); } catch (\\Throwable) {}\n\
           throw new \\LogicException('本体');\n\
         }\n",
    );

    let result = session.result(test("many"));

    assert_eq!(
        kinds(&result),
        vec![
            FailureKind::Warning,
            FailureKind::Assertion,
            FailureKind::Exception,
            FailureKind::Cleanup
        ]
    );
    session.quit();
}

#[test]
fn caught_assertion_failure_makes_the_test_fail() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function swallowed(): void { try { assert_eq(1, 2); } catch (\\Throwable) {} }\n",
    );

    let result = session.result(test("swallowed"));

    assert_eq!(kinds(&result), vec![FailureKind::Assertion]);
    session.quit();
}

#[test]
fn test_without_assertions_is_a_no_assertion_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "#[BeforeEach] function setup(): void { assert_true(true); cleanup(static fn () => assert_true(true)); }\n\
         #[Test] function empty_body(): void {}\n\
         #[Test] function only_no_exception(): void { \\Ptest\\assert_no_exception(); }\n\
         #[Test] function in_a_helper(): void { helper(); }\n\
         function helper(): void { assert_true(true); }\n",
    );

    let empty = session.result(with_before_each("empty_body", &["setup"]));
    let no_exception = session.result(test("only_no_exception"));
    let helper = session.result(test("in_a_helper"));

    assert_eq!(kinds(&empty), vec![FailureKind::NoAssertion]);
    assert_eq!(empty.failures[0].place, None);
    assert_eq!(no_exception.failures, Vec::new());
    assert_eq!(helper.failures, Vec::new());
    session.quit();
}

#[test]
fn no_assertion_is_given_only_when_there_is_no_other_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function warns(): void { $a = []; $a['x']; }\n\
         #[Test] function throws(): void { throw new \\RuntimeException('x'); }\n",
    );

    let warns = session.result(test("warns"));
    let throws = session.result(test("throws"));

    assert_eq!(kinds(&warns), vec![FailureKind::Warning]);
    assert_eq!(kinds(&throws), vec![FailureKind::Exception]);
    session.quit();
}

#[test]
fn warning_fails_the_test_after_it_runs_to_the_end_with_each_warning_reported() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         #[Test] function warns(): void {{ $a = []; $a['x']; $a['y']; Log::$entries[] = 'end'; assert_true(true); }}\n\
         #[Test] function check(): void {{ assert_eq(['end'], Log::$entries); }}\n"
    ));

    let result = session.result(test("warns"));
    let check = session.result(test("check"));

    assert_eq!(
        kinds(&result),
        vec![FailureKind::Warning, FailureKind::Warning]
    );
    let failure = &result.failures[0];
    assert!(
        message(failure).contains("Undefined array key"),
        "{failure:?}"
    );
    assert!(failure.place.is_some());
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    session.quit();
}

#[test]
fn warning_message_is_not_mixed_into_the_test_output() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function warns(): void { echo 'mine'; $a = []; $a['x']; assert_true(true); }\n",
    );

    let result = session.result(test("warns"));

    assert_eq!(result.output, b"mine");
    session.quit();
}

#[test]
fn warning_suppressed_with_at_is_not_counted() {
    let project = Project::new();
    let mut session = project
        .tests("#[Test] function suppressed(): void { $a = []; @$a['x']; assert_true(true); }\n");

    let result = session.result(test("suppressed"));

    assert_eq!(result.failures, Vec::new());
    assert_eq!(session.notices, Vec::new());
    session.quit();
}

#[test]
fn deprecation_is_not_a_failure_but_is_reported_with_its_place() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function deprecated(): void { trigger_error('古い', E_USER_DEPRECATED); assert_true(true); }\n",
    );

    let result = session.result(test("deprecated"));

    assert_eq!(result.failures, Vec::new());
    let deprecations = session.deprecations();
    assert_eq!(deprecations.len(), 1);
    assert!(deprecations[0].in_test);
    assert!(deprecations[0].place.is_some());
    assert!(String::from_utf8_lossy(&deprecations[0].message).contains("古い"));
    session.quit();
}

#[test]
fn warning_does_not_fail_the_test_when_fail_on_warning_is_false() {
    let project = Project::new();
    let mut session = project.session(
        None,
        false,
        "#[Test] function warns(): void { $a = []; $a['x']; assert_true(true); }\n",
    );

    let result = session.result(test("warns"));

    assert_eq!(result.failures, Vec::new());
    let warnings = session.warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].in_test);
    session.quit();
}

#[test]
fn handler_set_by_the_test_receives_warnings_and_deprecations_instead_of_ptest() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function own_handler(): void {\n\
           set_error_handler(static fn () => true);\n\
           $a = [];\n\
           $a['x'];\n\
           trigger_error('古い', E_USER_DEPRECATED);\n\
           assert_true(true);\n\
         }\n\
         #[Test] function after(): void { $a = []; $a['x']; assert_true(true); }\n",
    );

    let own = session.result(test("own_handler"));
    let after = session.result(test("after"));

    assert_eq!(own.failures, Vec::new());
    assert_eq!(session.notices, Vec::new());
    // テストの後は、ptest のハンドラに戻る
    assert_eq!(kinds(&after), vec![FailureKind::Warning]);
    session.quit();
}

#[test]
fn warnings_outside_tests_are_counted_and_not_failures() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\n$a = [];\n$a['in bootstrap'];\ntrigger_error('準備ファイル', E_USER_DEPRECATED);\n"),
        true,
        "$b = [];\n$b['at load'];\n#[Test] function t(): void { assert_true(true); }\n",
    );

    let result = session.result(test("t"));

    assert_eq!(result.failures, Vec::new());
    assert_eq!(session.warnings().len(), 2);
    assert!(session.warnings().iter().all(|n| !n.in_test));
    assert_eq!(session.deprecations().len(), 1);
    assert!(!session.deprecations()[0].in_test);
    session.quit();
}

#[test]
fn handler_set_by_the_bootstrap_receives_what_happens_outside_tests() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\nset_error_handler(static fn () => true);\n"),
        true,
        "$b = [];\n$b['at load'];\n#[Test] function warns(): void { $a = []; $a['x']; assert_true(true); }\n",
    );

    let result = session.result(test("warns"));

    assert_eq!(session.notices, Vec::new());
    // テストの間は ptest のハンドラに置き換わる
    assert_eq!(kinds(&result), vec![FailureKind::Warning]);
    session.quit();
}

#[test]
fn bootstrap_reads_ptest_worker_and_runs_before_the_test_file() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\nconst WORKER_IN_BOOTSTRAP = 'worker ' . PHP_EOL;\n$GLOBALS['worker'] = getenv('PTEST_WORKER');\n"),
        true,
        "#[Test] function reads(): void { assert_eq('1', $GLOBALS['worker']); assert_eq(false, getenv('PTEST_TOKEN')); }\n",
    );

    let result = session.result(test("reads"));

    assert_eq!(result.failures, Vec::new(), "{result:?}");
    session.quit();
}

#[test]
fn spin_setting_is_not_in_the_environment_seen_by_the_test() {
    let project = Project::spinning();
    let mut session = project.tests(
        "#[Test] function reads(): void { assert_eq([false, false, false], [getenv('PTEST_SPIN'), isset($_SERVER['PTEST_SPIN']), isset($_ENV['PTEST_SPIN'])]); }\n",
    );

    let result = session.result(test("reads"));

    assert_eq!(result.failures, Vec::new(), "{result:?}");
    session.quit();
}

#[test]
fn separator_of_the_output_is_not_in_the_environment_seen_by_the_test() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function reads(): void { assert_eq([false, false, false], [getenv('PTEST_SEPARATOR'), isset($_SERVER['PTEST_SEPARATOR']), isset($_ENV['PTEST_SEPARATOR'])]); }\n",
    );

    let result = session.result(test("reads"));

    assert_eq!(result.failures, Vec::new(), "{result:?}");
    session.quit();
}

#[test]
fn standard_input_seen_by_the_test_is_empty() {
    let project = Project::new();
    // 標準入力が /dev/null でなければ、読む前に失敗する(読むと、空でない標準入力では待ち続ける)
    let mut session = project.tests(
        "#[Test] function reads_stdin(): void {\n\
         assert_eq('/dev/null', readlink('/proc/self/fd/0'));\n\
         assert_eq(false, fgets(STDIN));\n\
         assert_true(feof(STDIN));\n\
         assert_eq('', file_get_contents('php://stdin'));\n\
         }\n",
    );

    let result = session.result(test("reads_stdin"));

    assert_eq!(result.failures, Vec::new(), "{result:?}");
    session.quit();
}

#[test]
fn process_started_by_a_test_that_reads_standard_input_does_not_take_the_instructions() {
    let project = Project::new();
    // 標準入力が空でなければ、cat は 5 秒で止められ、読んだものを返す
    let mut session = project.tests(
        "#[Test] function runs_cat(): void { exec('timeout 5 cat', $lines, $code); assert_eq([], $lines); assert_eq(0, $code); }\n\
         #[Test] function next(): void { assert_true(true); }\n",
    );

    let cat = session.result(test("runs_cat"));
    let next = session.result(test("next"));

    assert_eq!(cat.failures, Vec::new(), "{cat:?}");
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn php_that_cannot_be_started_is_a_spawn_error() {
    let project = Project::new();
    let mut config = project.config();
    config.php = project.dir.path().join("no-such-php").display().to_string();

    let started = start_within_limit(&config, 1);

    match started {
        Err(WorkerError::Spawn(_)) => {}
        Err(error) => panic!("{}", describe(&error)),
        Ok(_) => panic!("起動できないはずの php で起動できた"),
    }
}

#[test]
fn worker_that_ends_before_connecting_is_an_exit_with_its_status_and_output() {
    let project = Project::new();
    let mut config = project.config();
    config.php = project
        .executable("php.sh", "#!/bin/sh\necho gone >&2\nexit 3\n")
        .display()
        .to_string();

    let started = start_within_limit(&config, 1);

    match started {
        Err(WorkerError::Exited { status, output }) => {
            assert_eq!(status.and_then(|s| s.code()), Some(3));
            assert_eq!(output, b"gone\n");
        }
        Err(error) => panic!("{}", describe(&error)),
        Ok(_) => panic!("接続しないワーカーを起動できたことになった"),
    }
}

#[test]
fn top_level_code_of_the_test_file_runs_once_in_the_global_scope() {
    let project = Project::new();
    let mut session = project.tests(
        "$loaded = ($loaded ?? 0) + 1;\n\
         #[Test] function first(): void { global $loaded; assert_eq(1, $loaded); }\n\
         #[Test] function second(): void { global $loaded; assert_eq(1, $loaded); }\n",
    );

    let first = session.result(test("first"));
    let second = session.result(test("second"));

    assert_eq!(first.failures, Vec::new(), "{first:?}");
    assert_eq!(second.failures, Vec::new(), "{second:?}");
    session.quit();
}

#[test]
fn static_state_set_by_a_test_is_visible_to_the_next_test_of_the_file() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Counter { public static int $n = 0; }\n\
         #[Test] function sets(): void { Counter::$n = 5; assert_true(true); }\n\
         #[Test] function reads(): void { assert_eq(5, Counter::$n); }\n",
    );

    session.result(test("sets"));
    let reads = session.result(test("reads"));

    assert_eq!(reads.failures, Vec::new(), "{reads:?}");
    session.quit();
}

#[test]
fn context_value_set_in_before_each_is_read_by_the_body_and_not_by_the_next_test() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Box { public int $value = 0; }\n\
         #[BeforeEach] function setup(): void { if (\\Ptest\\context(Box::class)->value === 0) { \\Ptest\\context(Box::class)->value = 7; } }\n\
         #[Test] function reads(): void { assert_eq(7, context(Box::class)->value); context(Box::class)->value = 9; }\n\
         #[Test] function fresh(): void { assert_eq(0, context(Box::class)->value); }\n",
    );

    let reads = session.result(with_before_each("reads", &["setup"]));
    let fresh = session.result(test("fresh"));

    assert_eq!(reads.failures, Vec::new(), "{reads:?}");
    assert_eq!(fresh.failures, Vec::new(), "{fresh:?}");
    session.quit();
}

#[test]
fn duration_is_measured() {
    let project = Project::new();
    let mut session =
        project.tests("#[Test] function sleeps(): void { usleep(20000); assert_true(true); }\n");

    let result = session.result(test("sleeps"));

    assert!(result.duration_ns >= 20_000_000, "{}", result.duration_ns);
    session.quit();
}

#[test]
fn invalid_utf8_in_output_and_exception_message_is_returned_as_bytes() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function bytes(): void { echo \"caf\\xE9\"; throw new \\RuntimeException(\"m\\xE9\"); }\n",
    );

    let result = session.result(test("bytes"));

    assert_eq!(result.output, b"caf\xE9");
    assert!(result.failures[0].message.ends_with(b"m\xE9"));
    session.quit();
}

#[test]
fn throws_test_passes_when_the_class_or_a_subclass_is_thrown() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function throws_it(): void { throw new \\InvalidArgumentException('x'); }\n",
    );

    let exact = session.result(throwing("throws_it", "InvalidArgumentException"));
    let parent = session.result(throwing("throws_it", "LogicException"));

    assert_eq!(exact.failures, Vec::new());
    assert_eq!(parent.failures, Vec::new());
    session.quit();
}

#[test]
fn throws_test_fails_when_nothing_or_another_class_is_thrown() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function nothing(): void {}\n\
         #[Test] function other(): void { throw new \\RuntimeException('別'); }\n",
    );

    let nothing = session.result(throwing("nothing", "InvalidArgumentException"));
    let other = session.result(throwing("other", "InvalidArgumentException"));

    assert_eq!(kinds(&nothing), vec![FailureKind::Exception]);
    assert_eq!(nothing.failures[0].place, None);
    assert_eq!(kinds(&other), vec![FailureKind::Exception]);
    assert!(other.failures[0].place.is_some());
    session.quit();
}

#[test]
fn assertion_failure_is_not_the_exception_a_throws_test_expects() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function fails(): void { assert_eq(1, 2); }\n\
         #[Test] function caught_then_throws(): void { try { assert_eq(1, 2); } catch (\\Throwable) {} throw new \\RuntimeException('期待'); }\n\
         #[Test] function caught_then_nothing(): void { try { assert_eq(1, 2); } catch (\\Throwable) {} }\n",
    );

    let fails = session.result(throwing("fails", "Throwable"));
    let caught_then_throws = session.result(throwing("caught_then_throws", "RuntimeException"));
    let caught_then_nothing = session.result(throwing("caught_then_nothing", "RuntimeException"));

    assert_eq!(kinds(&fails), vec![FailureKind::Assertion]);
    assert_eq!(kinds(&caught_then_throws), vec![FailureKind::Assertion]);
    assert_eq!(kinds(&caught_then_nothing), vec![FailureKind::Assertion]);
    session.quit();
}

#[test]
fn throws_test_without_assertions_is_not_a_no_assertion_failure() {
    let project = Project::new();
    let mut session =
        project.tests("#[Test] function throws_it(): void { throw new \\RuntimeException(); }\n");

    let result = session.result(throwing("throws_it", "RuntimeException"));

    assert_eq!(result.failures, Vec::new());
    session.quit();
}

const CASES: &str = "#[Test]\n#[Cases([[1, 1], 'two' => [2, 3], [3, 3]])]\nfunction same(int $a, int $b): void { assert_eq($a, $b); }\n";

#[test]
fn listed_cases_run_one_result_per_selected_case() {
    let project = Project::new();
    let mut session = project.tests(CASES);

    let all = session.results(listed("same", &["0", "two", "2"], &[0, 1, 2]));
    let some = session.results(listed("same", &["0", "two", "2"], &[1]));

    let summary: Vec<(Option<usize>, bool)> = all
        .iter()
        .map(|r| (r.case, r.failures.is_empty()))
        .collect();
    assert_eq!(
        summary,
        vec![(Some(0), true), (Some(1), false), (Some(2), true)]
    );
    assert_eq!(some.len(), 1);
    assert_eq!(some[0].case, Some(1));
    session.quit();
}

#[test]
fn listed_cases_whose_keys_do_not_match_the_source_are_a_mismatch() {
    let project = Project::new();
    let mut session = project.tests(CASES);

    let replies = session.run(listed("same", &["0", "other", "2"], &[0]));

    assert!(
        matches!(replies.as_slice(), [Reply::Mismatch { .. }]),
        "{replies:?}"
    );
    session.quit();
}

#[test]
fn listed_cases_whose_values_cannot_be_built_are_each_a_data_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test]\n#[Cases(['a' => [new Missing()], 'b' => [1]])]\nfunction t(mixed $v): void { assert_true(true); }\n",
    );

    let results = session.results(listed("t", &["a", "b"], &[0, 1]));

    let summary: Vec<(Option<usize>, Vec<FailureKind>)> =
        results.iter().map(|r| (r.case, kinds(r))).collect();
    assert_eq!(
        summary,
        vec![
            (Some(0), vec![FailureKind::Data]),
            (Some(1), vec![FailureKind::Data])
        ]
    );
    session.quit();
}

#[test]
fn cases_from_reports_the_cases_before_running_each_of_them() {
    let project = Project::new();
    let mut session = project.tests(
        "function provider(): iterable { yield 'one' => [1, 1]; yield [2, 3]; yield 'three' => [3, 3]; }\n\
         #[Test]\n#[CasesFrom('provider')]\nfunction same(int $a, int $b): void { assert_eq($a, $b); }\n",
    );

    let replies = session.run(from("same", "provider"));

    let Reply::Cases { labels } = &replies[0] else {
        panic!("{replies:?}");
    };
    assert_eq!(
        labels,
        &vec![b"one".to_vec(), b"1".to_vec(), b"three".to_vec()]
    );
    let results: Vec<(Option<usize>, bool)> = replies[1..]
        .iter()
        .map(|reply| match reply {
            Reply::Result(r) => (r.case, r.failures.is_empty()),
            reply => panic!("{reply:?}"),
        })
        .collect();
    assert_eq!(
        results,
        vec![(Some(0), true), (Some(1), false), (Some(2), true)]
    );
    session.quit();
}

#[test]
fn cases_from_function_is_looked_up_in_the_test_namespace_and_then_as_a_qualified_name() {
    let project = Project::new();
    project.file(
        "global.php",
        "<?php\nfunction global_provider(): array { return [[1]]; }\n",
    );
    let mut session = project.tests(
        "require __DIR__ . '/global.php';\n\
         function local(): array { return ['local' => [1]]; }\n\
         #[Test]\n#[CasesFrom('local')]\nfunction a(int $v): void { assert_eq(1, $v); }\n\
         #[Test]\n#[CasesFrom('global_provider')]\nfunction b(int $v): void { assert_eq(1, $v); }\n\
         #[Test]\n#[CasesFrom('\\T\\local')]\nfunction c(int $v): void { assert_eq(1, $v); }\n",
    );

    for (function, provider) in [
        ("a", "local"),
        ("b", "global_provider"),
        ("c", "\\T\\local"),
    ] {
        let results = session.results(from(function, provider));
        assert_eq!(results.len(), 1, "{function}");
        assert_eq!(results[0].failures, Vec::new(), "{function}: {results:?}");
    }
    session.quit();
}

#[test]
fn cases_from_problems_are_one_data_failure_without_a_case() {
    let project = Project::new();
    let mut session = project.tests(
        "function throws(): iterable { throw new \\RuntimeException('データ'); }\n\
         function not_iterable(): int { return 1; }\n\
         function not_an_array(): array { return [[1], 2]; }\n\
         function empty_cases(): array { return []; }\n\
         function duplicated(): iterable { yield 'k' => [1]; yield 'k' => [2]; }\n\
         function throws_while_yielding(): iterable { yield [1]; throw new \\RuntimeException('途中'); }\n\
         #[Test]\n#[CasesFrom('x')]\nfunction t(int $v): void { assert_true(true); }\n",
    );

    for provider in [
        "missing",
        "throws",
        "not_iterable",
        "not_an_array",
        "empty_cases",
        "duplicated",
        "throws_while_yielding",
    ] {
        let replies = session.run(from("t", provider));
        let [Reply::Result(result)] = replies.as_slice() else {
            panic!("{provider}: {replies:?}");
        };
        assert_eq!(result.case, None, "{provider}");
        assert_eq!(kinds(result), vec![FailureKind::Data], "{provider}");
        // 場所を省くのは、関数が見つからない場合だけ
        assert_eq!(
            result.failures[0].place.is_some(),
            provider != "missing",
            "{provider}"
        );
    }
    session.quit();
}

#[test]
fn cases_from_failure_place_is_where_the_exception_was_thrown_or_absent_when_not_found() {
    let project = Project::new();
    let mut session = project.tests(
        "function throws(): iterable { throw new \\RuntimeException('データ'); }\n\
         #[Test]\n#[CasesFrom('x')]\nfunction t(int $v): void { assert_true(true); }\n",
    );

    let thrown = session.results(from("t", "throws"));
    let missing = session.results(from("t", "missing"));

    assert!(thrown[0].failures[0].place.is_some());
    assert_eq!(missing[0].failures[0].place, None);
    session.quit();
}

#[test]
fn cases_from_case_whose_size_does_not_fit_the_parameters_fails_alone() {
    let project = Project::new();
    let mut session = project.tests(
        "function provider(): array { return ['ok' => [1, 1], 'short' => [1], 'long' => [1, 1, 1], 'optional' => [1, 1]]; }\n\
         #[Test]\n#[CasesFrom('provider')]\nfunction t(int $a, int $b, int $c = 0): void { assert_true(true); }\n",
    );

    let results = session.results(from("t", "provider"));

    let summary: Vec<Vec<FailureKind>> = results.iter().map(kinds).collect();
    assert_eq!(
        summary,
        vec![vec![], vec![FailureKind::Data], vec![], vec![]]
    );
    assert!(results[1].failures[0].place.is_some());
    session.quit();
}

#[test]
fn cases_from_generator_is_read_to_the_end_before_the_first_case_and_outside_the_test() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{ORDER}\
         function provider(): iterable {{ Log::$entries[] = 'yield 1'; echo 'from provider'; $a = []; $a['x']; yield [1]; Log::$entries[] = 'yield 2'; yield [2]; }}\n\
         #[Test]\n#[CasesFrom('provider')]\nfunction t(int $v): void {{ Log::$entries[] = \"case {{$v}}\"; assert_true(true); }}\n\
         #[Test] function check(): void {{ assert_eq(['yield 1', 'yield 2', 'case 1', 'case 2'], Log::$entries); }}\n"
    ));

    let results = session.results(from("t", "provider"));
    let check = session.result(test("check"));

    assert!(results.iter().all(|r| r.failures.is_empty()), "{results:?}");
    assert_eq!(check.failures, Vec::new(), "{check:?}");
    assert_eq!(session.warnings().len(), 1);
    assert!(!session.warnings()[0].in_test);
    session.quit();
    assert!(project.worker_output().contains("from provider"));
}

#[test]
fn cases_from_keys_that_are_neither_strings_nor_integers_use_the_position() {
    let project = Project::new();
    let mut session = project.tests(
        "function provider(): iterable { yield 1.5 => [1]; yield new \\stdClass() => [2]; yield 'name' => [3]; }\n\
         #[Test]\n#[CasesFrom('provider')]\nfunction t(int $v): void { assert_true(true); }\n",
    );

    let replies = session.run(from("t", "provider"));

    let Reply::Cases { labels } = &replies[0] else {
        panic!("{replies:?}");
    };
    assert_eq!(
        labels,
        &vec![b"0".to_vec(), b"1".to_vec(), b"name".to_vec()]
    );
    session.quit();
}

#[test]
fn output_outside_tests_goes_to_the_worker_output_and_a_direct_write_in_a_test_to_its_result() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\necho 'from bootstrap';\n"),
        true,
        "echo 'at load';\n#[Test] function t(): void { fwrite(STDOUT, 'direct'); fail('x'); }\n",
    );

    let result = session.result(test("t"));
    session.quit();

    assert_eq!(result.output, b"direct");
    let output = project.worker_output();
    for expected in ["from bootstrap", "at load"] {
        assert!(output.contains(expected), "{expected}: {output}");
    }
    assert!(!output.contains("direct"), "{output}");
}

#[test]
fn worker_without_a_bootstrap_runs_tests() {
    let project = Project::new();
    let mut session = project.tests("#[Test] function t(): void { assert_true(true); }\n");

    let result = session.result(test("t"));

    assert_eq!(result.failures, Vec::new());
    session.quit();
}

#[test]
fn exception_thrown_while_loading_is_reported() {
    let project = Project::new();
    let file = project.file(
        "broken.php",
        "<?php\nthrow new \\RuntimeException('読み込み');\n",
    );
    let mut worker = project.start(1);
    worker
        .send(&Command::Init {
            bootstrap: None,
            fail_on_warning: true,
            fail_fast: false,
            isolated: false,
            coverage: None,
            operators: false,
        })
        .unwrap();
    assert_eq!(worker.receive().unwrap(), Reply::Ready);

    worker.send(&Command::Load(file)).unwrap();
    let reply = worker.receive().unwrap();

    let Reply::LoadFailed {
        failure: Failure { message, .. },
        ..
    } = reply
    else {
        panic!("{reply:?}");
    };
    assert!(String::from_utf8_lossy(&message).contains("読み込み"));
    worker.quit().unwrap();
}

#[test]
fn worker_that_exits_during_a_test_is_reported_with_its_last_output() {
    let project = Project::new();
    let mut session = project
        .tests("#[Test] function exits(): void { fwrite(STDERR, 'last words'); exit(3); }\n");

    session.worker.send(&Command::Run(test("exits"))).unwrap();
    let error = session.worker.receive().unwrap_err();

    let WorkerError::Exited { status, output } = error else {
        panic!("{error:?}");
    };
    assert_eq!(status.and_then(|s| s.code()), Some(3));
    assert!(String::from_utf8_lossy(&output).contains("last words"));
}

#[test]
fn worker_that_ends_during_a_test_has_received_it_and_keeps_what_the_test_wrote() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function exits(): void { echo 'echoed '; fwrite(STDOUT, 'written'); ob_start(); echo ' buffered'; exit(3); }\n",
    );

    session.worker.send(&Command::Run(test("exits"))).unwrap();
    let error = session.worker.receive().unwrap_err();

    assert!(matches!(error, WorkerError::Exited { .. }), "{error:?}");
    assert!(session.worker.received());
    assert_eq!(session.worker.crash_output(), b"echoed written buffered");
}

/// `pid` のプロセスを止め、終わるまで(長くても `REPLY_LIMIT`)待つ。終わっても、親が待つまでは
/// ゾンビとして残る。
fn kill_and_wait(pid: &str) {
    let killed = std::process::Command::new("kill")
        .args(["-9", pid])
        .status()
        .expect("kill を実行できる");
    assert!(killed.success());
    let started = Instant::now();
    while started.elapsed() < REPLY_LIMIT {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        // 3つ目の項目が状態。Z はゾンビ
        if stat.split(' ').nth(2).is_none_or(|state| state == "Z") {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("php のプロセス {pid} が終わらない");
}

#[test]
fn worker_that_ended_between_tests_has_not_received_the_next_instruction() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function records(): void { file_put_contents('pid', (string) getmypid()); assert_true(true); }\n\
         #[Test] function next(): void { assert_true(true); }\n",
    );
    let result = session.result(test("records"));
    assert_eq!(result.failures, Vec::new());
    let pid = fs::read_to_string(project.dir.path().join("pid")).expect("pid が書かれている");

    // 終わりを返して、次の指示を待っている間に終わる
    kill_and_wait(&pid);
    let sent = session.worker.send(&Command::Run(test("next")));
    let reply = sent.and_then(|()| session.worker.receive());

    assert!(
        matches!(reply, Err(WorkerError::Exited { .. })),
        "{reply:?}"
    );
    assert!(!session.worker.received());
    assert_eq!(session.worker.crash_output(), b"");
}

#[test]
fn assertion_failure_is_recorded_even_when_turning_the_values_into_text_throws() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Odd extends \\DateTimeImmutable { public function format(string $f): string { throw new \\RuntimeException('format'); } }\n\
         #[Test] function t(): void { try { \\Ptest\\assert_same(new Odd('2020-01-01'), new Odd('2020-01-01')); } catch (\\Throwable) {} }\n",
    );

    let result = session.result(test("t"));

    assert_eq!(kinds(&result), vec![FailureKind::Assertion], "{result:?}");
    session.quit();
}

/// 組み込みのクラスとその子クラスの値の組。`different` は中身が違い、`equal` は中身が同じ。
const BUILTIN_PAIRS: &str = r#"
final class MyArray extends \ArrayObject { public function __serialize(): array { return []; } }
final class MyStack extends \SplStack {}
final class MyDate extends \DateTimeImmutable { public int $tag = 0; }
final class MyError extends \RuntimeException { public int $extra = 0; }
function stack(\SplDoublyLinkedList $list, mixed ...$values): \SplDoublyLinkedList { foreach ($values as $v) { $list->push($v); } return $list; }
function heap(\SplHeap $heap, mixed ...$values): \SplHeap { foreach ($values as $v) { $heap->insert($v); } return $heap; }
function queue(mixed $value): \SplPriorityQueue { $q = new \SplPriorityQueue(); $q->insert($value, 1); return $q; }
function storage(mixed $data): \SplObjectStorage { static $key = null; $key ??= new \stdClass(); $s = new \SplObjectStorage(); $s[$key] = $data; return $s; }
function dom(string $xml): \DOMDocument { $d = new \DOMDocument(); $d->loadXML($xml); return $d; }
function weak(mixed $value): \WeakMap { static $key = null; $key ??= new \stdClass(); $m = new \WeakMap(); $m[$key] = $value; return $m; }
function gen(): \Generator { yield 1; }
function period(string $interval): \DatePeriod { return new \DatePeriod(new \DateTimeImmutable('2020-01-01'), new \DateInterval($interval), 2); }
function error(string $message): \Throwable { return new \RuntimeException($message); }
function my_error(int $extra): \Throwable { $e = new MyError('m'); $e->extra = $extra; return $e; }
function tagged(int $tag): MyDate { $d = new MyDate('2020-01-01'); $d->tag = $tag; return $d; }
function looped(int $value): \ArrayObject { $a = new \ArrayObject([$value]); $a['self'] = $a; return $a; }
function different(): array {
    return [
        'ArrayObject int and string' => [new \ArrayObject([1]), new \ArrayObject(['1'])],
        'ArrayObject zero and null' => [new \ArrayObject([0]), new \ArrayObject([null])],
        'ArrayIterator' => [new \ArrayIterator([1]), new \ArrayIterator([2])],
        'SplStack' => [stack(new \SplStack(), 1), stack(new \SplStack(), 2)],
        'SplQueue' => [stack(new \SplQueue(), 1), stack(new \SplQueue(), '1')],
        'SplDoublyLinkedList' => [stack(new \SplDoublyLinkedList(), 1), stack(new \SplDoublyLinkedList(), 1, 2)],
        'SplFixedArray' => [\SplFixedArray::fromArray([1]), \SplFixedArray::fromArray([2])],
        'SplMinHeap' => [heap(new \SplMinHeap(), 1), heap(new \SplMinHeap(), 2)],
        'SplMaxHeap' => [heap(new \SplMaxHeap(), 1), heap(new \SplMaxHeap(), 2)],
        'SplPriorityQueue' => [queue('a'), queue('b')],
        'SplObjectStorage' => [storage(1), storage(2)],
        'DOMDocument' => [dom('<a/>'), dom('<b/>')],
        'WeakMap' => [weak(1), weak(2)],
        'Generator' => [gen(), gen()],
        'DateInterval' => [new \DateInterval('P1D'), new \DateInterval('P2D')],
        'DateTimeZone' => [new \DateTimeZone('UTC'), new \DateTimeZone('+00:00')],
        'DatePeriod' => [period('P1D'), period('P2D')],
        'DatePeriod in a list' => [[period('P1D'), period('P1D')], [period('P1D'), period('P2D')]],
        'exception' => [error('a'), error('b')],
        'ArrayObject subclass overriding __serialize' => [new MyArray([1]), new MyArray([2])],
        'SplStack subclass' => [stack(new MyStack(), 1), stack(new MyStack(), 2)],
        'DateTimeImmutable subclass property' => [tagged(1), tagged(2)],
        'exception subclass property' => [my_error(1), my_error(2)],
        'cycle' => [looped(1), looped(2)],
    ];
}
function equal(): array {
    $weak = weak(1);
    return [
        'ArrayObject' => [new \ArrayObject([1]), new \ArrayObject([1])],
        'SplStack' => [stack(new \SplStack(), 1), stack(new \SplStack(), 1)],
        'SplObjectStorage' => [storage(1), storage(1)],
        'DateInterval' => [new \DateInterval('P1D'), new \DateInterval('P1D')],
        'DateTimeZone' => [new \DateTimeZone('UTC'), new \DateTimeZone('UTC')],
        'DatePeriod' => [period('P1D'), period('P1D')],
        'exception' => [error('a'), error('a')],
        'DateTimeImmutable subclass' => [tagged(1), tagged(1)],
        'same WeakMap' => [$weak, $weak],
        'cycle' => [looped(1), looped(1)],
    ];
}
#[Test]
#[CasesFrom('x')]
function compare(mixed $a, mixed $b): void { assert_eq($a, $b); }
"#;

#[test]
fn builtin_values_with_different_contents_are_not_equal_and_equal_ones_are() {
    let project = Project::new();
    let mut session = project.tests(BUILTIN_PAIRS);

    let different = session.run(from("compare", "different"));
    let equal = session.run(from("compare", "equal"));

    let summary = |replies: &[Reply]| -> Vec<(String, Vec<FailureKind>)> {
        let Some(Reply::Cases { labels }) = replies.first() else {
            panic!("{replies:?}");
        };
        replies[1..]
            .iter()
            .map(|reply| match reply {
                Reply::Result(result) => (
                    String::from_utf8_lossy(&labels[result.case.expect("組がある")]).into_owned(),
                    kinds(result),
                ),
                reply => panic!("{reply:?}"),
            })
            .collect()
    };
    let wrong_different: Vec<_> = summary(&different)
        .into_iter()
        .filter(|(_, kinds)| kinds != &vec![FailureKind::Assertion])
        .collect();
    let wrong_equal: Vec<_> = summary(&equal)
        .into_iter()
        .filter(|(_, kinds)| !kinds.is_empty())
        .collect();
    assert_eq!(wrong_different, Vec::new());
    assert_eq!(wrong_equal, Vec::new());
    assert_eq!(session.warnings(), Vec::<&Notice>::new());
    session.quit();
}

#[test]
fn cases_from_string_key_that_equals_the_position_of_another_case_is_one_data_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "function provider(): iterable { yield [1]; yield [2]; yield '1' => [3]; }\n\
         #[Test]\n#[CasesFrom('provider')]\nfunction t(int $v): void { assert_true(true); }\n",
    );

    let replies = session.run(from("t", "provider"));

    let [Reply::Result(result)] = replies.as_slice() else {
        panic!("{replies:?}");
    };
    assert_eq!(result.case, None);
    assert_eq!(kinds(result), vec![FailureKind::Data]);
    session.quit();
}

#[test]
fn context_returns_the_same_instance_for_a_class_and_its_alias() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Box {}\nclass_alias(Box::class, 'T\\\\Alias');\n\
         #[Test] function t(): void { \\Ptest\\assert_same(context(Box::class), context('T\\\\Alias')); }\n",
    );

    let result = session.result(test("t"));

    assert_eq!(result.failures, Vec::new());
    session.quit();
}

#[test]
fn error_reporting_changed_by_a_test_does_not_hide_warnings_of_the_next_test() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function quiet(): void { error_reporting(0); assert_true(true); }\n\
         #[Test] function warns(): void { $a = []; $a['x']; assert_true(true); }\n",
    );

    let quiet = session.result(test("quiet"));
    let warns = session.result(test("warns"));

    assert_eq!(quiet.failures, Vec::new());
    assert_eq!(kinds(&warns), vec![FailureKind::Warning]);
    session.quit();
}

#[test]
fn warning_after_the_test_removed_the_ptest_handler_still_fails_that_test() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function restores(): void { restore_error_handler(); $a = []; $a['x']; assert_true(true); }\n\
         #[Test] function warns(): void { $a = []; $a['y']; assert_true(true); }\n",
    );

    let restores = session.result(test("restores"));
    let warns = session.result(test("warns"));

    assert_eq!(kinds(&restores), vec![FailureKind::Warning]);
    assert_eq!(kinds(&warns), vec![FailureKind::Warning]);
    assert_eq!(session.warnings(), Vec::<&Notice>::new());
    session.quit();
}

/// 準備ファイルが設定するハンドラ。受け取ったものを `$GLOBALS['boot_seen']` に残す。
const BOOTSTRAP_HANDLER: &str = "<?php\n$GLOBALS['boot_seen'] = [];\n\
    $GLOBALS['boot'] = static function (int $type, string $message): bool { $GLOBALS['boot_seen'][] = $message; return true; };\n\
    set_error_handler($GLOBALS['boot']);\n";

/// テストの外(`#[CasesFrom]` の関数)で、今のハンドラを残して warning を出す。
const PROBE: &str = "function probe(): array { $GLOBALS['top'] = get_error_handler(); $a = []; $a['probe']; return [[0]]; }\n";

#[test]
fn test_that_removes_the_ptest_handler_once_fails_only_by_its_own_warnings_and_restarts_with_a_bootstrap_handler()
 {
    let project = Project::new();
    let mut session = project.session(
        Some(BOOTSTRAP_HANDLER),
        true,
        "#[Test] function restores(): void { restore_error_handler(); $a = []; $a['x']; assert_true(true); }\n",
    );

    let restores = session.restarting_result(test("restores"));

    // 1回余分に外された後の warning も数える。準備ファイルのハンドラがあるので、元どおりにはできない
    assert_eq!(kinds(&restores), vec![FailureKind::Warning]);
    assert!(restores.handler.is_some(), "{restores:?}");
    assert_eq!(session.notices, Vec::new());
    session.quit();
}

#[test]
fn handlers_left_by_a_test_are_removed_down_to_the_bootstrap_handler() {
    let project = Project::new();
    let mut session = project.session(
        Some(BOOTSTRAP_HANDLER),
        true,
        &format!(
            "{PROBE}\
             #[Test] function leaves(): void {{\n\
               set_error_handler($GLOBALS['boot']);\n\
               set_error_handler(null);\n\
               set_error_handler(static fn () => true);\n\
               assert_true(true);\n\
             }}\n\
             #[Test] function warns(): void {{ $a = []; $a['y']; assert_true(true); }}\n\
             #[Test] #[CasesFrom('probe')] function after(int $x): void {{\n\
               assert_true($GLOBALS['top'] === $GLOBALS['boot']);\n\
               assert_eq(1, count($GLOBALS['boot_seen']));\n\
             }}\n"
        ),
    );

    let leaves = session.result(test("leaves"));
    let warns = session.result(test("warns"));
    let after = session.results(from("after", "probe"));

    assert_eq!(leaves.failures, Vec::new());
    assert_eq!(kinds(&warns), vec![FailureKind::Warning]);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].failures, Vec::new(), "{after:?}");
    assert_eq!(session.notices, Vec::new());
    session.quit();
}

#[test]
fn test_that_sets_the_same_handler_as_the_bootstrap_is_not_counted_as_a_warning() {
    let project = Project::new();
    let mut session = project.session(
        Some(
            "<?php\n$GLOBALS['boot_seen'] = [];\n\
             function boot_h(int $type, string $message): bool { $GLOBALS['boot_seen'][] = $message; return true; }\n\
             set_error_handler('boot_h');\n",
        ),
        false,
        &format!(
            "{PROBE}\
             #[Test] function same(): void {{ set_error_handler('boot_h'); assert_true(true); }}\n\
             #[Test] #[CasesFrom('probe')] function after(int $x): void {{\n\
               assert_true($GLOBALS['top'] === 'boot_h');\n\
               assert_eq(1, count($GLOBALS['boot_seen']));\n\
             }}\n\
             #[Test] function warns(): void {{ $a = []; $a['y']; assert_true(true); }}\n"
        ),
    );

    let same = session.result(test("same"));
    let after = session.results(from("after", "probe"));
    assert_eq!(same.failures, Vec::new());
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].failures, Vec::new(), "{after:?}");
    assert_eq!(session.notices, Vec::new());

    let warns = session.result(test("warns"));
    assert_eq!(warns.failures, Vec::new());
    let warnings = session.warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].in_test);
    session.quit();
}

#[test]
fn test_that_sets_null_like_the_bootstrap_passes_and_the_next_test_still_fails_by_its_warning() {
    let project = Project::new();
    let mut session = project.session(
        Some("<?php\nset_error_handler(null);\n"),
        true,
        "function probe(): array { $GLOBALS['top'] = get_error_handler(); return [[0]]; }\n\
         #[Test] function same(): void { set_error_handler(null); assert_true(true); }\n\
         #[Test] function warns(): void { $a = []; $a['y']; assert_true(true); }\n\
         #[Test] #[CasesFrom('probe')] function after(int $x): void { assert_true($GLOBALS['top'] === null); }\n",
    );

    let same = session.result(test("same"));
    let warns = session.result(test("warns"));
    let after = session.results(from("after", "probe"));

    assert_eq!(same.failures, Vec::new());
    assert_eq!(kinds(&warns), vec![FailureKind::Warning]);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].failures, Vec::new(), "{after:?}");
    session.quit();
}

#[test]
fn test_that_removes_the_ptest_handler_without_a_warning_passes_when_the_bootstrap_set_none() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function restores(): void { restore_error_handler(); assert_true(true); }\n",
    );

    let restores = session.result(test("restores"));

    assert_eq!(restores.failures, Vec::new());
    session.quit();
}

#[test]
fn buffer_that_cannot_be_closed_left_by_a_test_is_a_harness_failure_with_its_content_in_the_output()
{
    // 閉じられないバッファと、flush はできるが閉じられないバッファ
    for flags in ["0", "PHP_OUTPUT_HANDLER_FLUSHABLE"] {
        let project = Project::new();
        let mut session = project.tests(&format!(
            "#[Test] function leaves(): void {{ ob_start(null, 0, {flags}); echo 'stuck'; assert_true(false); }}\n"
        ));

        let leaves = session.restarting_result(test("leaves"));

        assert_eq!(
            kinds(&leaves),
            vec![FailureKind::Assertion, FailureKind::Harness],
            "{flags}: {leaves:?}"
        );
        assert!(
            message(&leaves.failures[1]).contains("出力バッファ"),
            "{leaves:?}"
        );
        assert_eq!(leaves.output, b"stuck", "{flags}");
        session.quit();
    }
}

#[test]
fn output_written_after_the_test_closes_the_ptest_buffer_is_still_its_output_and_a_harness_failure()
{
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function closes(): void { echo 'before'; ob_end_flush(); echo 'after'; fail('x'); }\n",
    );

    let result = session.restarting_result(test("closes"));
    session.quit();

    // ptest の中継のバッファを通らずに書くと、PHP は「ヘッダーは送信済み」になる
    assert_eq!(
        kinds(&result),
        vec![FailureKind::Assertion, FailureKind::Harness]
    );
    assert!(
        message(&result.failures[1]).contains("ヘッダー"),
        "{result:?}"
    );
    assert_eq!(result.output, b"beforeafter");
    let output = project.worker_output();
    assert!(!output.contains("after"), "{output}");
}

#[test]
fn test_that_closes_the_ptest_buffer_and_writes_nothing_after_passes_and_the_next_test_has_its_own_output()
 {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function closes(): void { echo 'before'; ob_end_clean(); assert_true(true); }\n\
         #[Test] function takes(): void { echo 'g1'; ob_get_clean(); assert_true(true); }\n\
         #[Test] function next(): void { echo 'next'; fail('x'); }\n",
    );

    let closes = session.result(test("closes"));
    let takes = session.result(test("takes"));
    let next = session.result(test("next"));

    assert_eq!(closes.failures, Vec::new(), "{closes:?}");
    assert_eq!(takes.failures, Vec::new(), "{takes:?}");
    assert_eq!(next.output, b"next");
    session.quit();
}

#[test]
fn closing_a_buffer_when_none_is_left_is_a_warning_of_the_test() {
    let project = Project::new();
    // 1回目は ptest のバッファを閉じ、2回目は閉じるバッファが無い
    let mut session = project.tests(
        "#[Test] function closes_twice(): void { ob_end_clean(); ob_end_clean(); assert_true(true); }\n",
    );

    let result = session.result(test("closes_twice"));

    assert_eq!(kinds(&result), vec![FailureKind::Warning]);
    session.quit();
}

#[test]
fn test_that_takes_the_ptest_buffer_with_ob_get_clean_and_writes_after_is_only_a_harness_failure() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function takes(): void { echo 'g1'; ob_get_clean(); echo 'g2'; assert_true(true); }\n",
    );

    let takes = session.restarting_result(test("takes"));

    assert_eq!(kinds(&takes), vec![FailureKind::Harness], "{takes:?}");
    assert_eq!(session.notices, Vec::new());
    session.quit();
}

#[test]
fn clean_and_flush_without_a_buffer_of_the_test_neither_drop_nor_repeat_what_was_written() {
    let project = Project::new();
    // テストが自分のバッファを開いていなければ、ptest のバッファに働く。そこには何も溜まっていない
    let mut session = project.tests(
        "#[Test] function t(): void { echo 'kept'; ob_clean(); echo 'a'; ob_flush(); echo 'b'; fail('x'); }\n",
    );

    let result = session.result(test("t"));

    assert_eq!(kinds(&result), vec![FailureKind::Assertion]);
    assert_eq!(result.output, b"keptab");
    session.quit();
}

#[test]
fn cleaned_output_of_a_buffer_opened_by_the_test_is_dropped() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function t(): void { ob_start(); echo 'gone'; ob_clean(); echo 'a'; ob_flush(); echo 'b'; ob_end_flush(); fail('x'); }\n",
    );

    let result = session.result(test("t"));

    assert_eq!(result.output, b"ab");
    session.quit();
}

#[test]
fn test_that_keeps_closing_buffers_until_none_is_left_ends_and_passes() {
    let project = Project::new();
    // 終わらないときに検査が止まったままにならないよう、回数に上限を付ける
    let drain = "$n = 0; while (ob_get_level() > 0) { if (++$n > 100) { throw new \\RuntimeException('終わらない'); } ob_end_clean(); }";
    let mut session = project.tests(&format!(
        "#[Test] function drains(): void {{ echo 'x'; {drain} assert_true(true); }}\n\
         #[Test] function drains_with_own_handler(): void {{ set_error_handler(static fn () => true); echo 'x'; {drain} assert_true(true); }}\n\
         #[Test] function next(): void {{ echo 'next output'; fail('x'); }}\n",
    ));

    let drains = session.result(test("drains"));
    let own = session.result(test("drains_with_own_handler"));
    let next = session.result(test("next"));

    assert_eq!(drains.failures, Vec::new());
    assert_eq!(own.failures, Vec::new());
    assert_eq!(kinds(&next), vec![FailureKind::Assertion]);
    assert!(String::from_utf8_lossy(&next.output).contains("next output"));
    session.quit();
}

#[test]
fn test_that_closes_every_buffer_and_then_writes_is_a_harness_failure() {
    let project = Project::new();
    let drain = "$n = 0; while (ob_get_level() > 0) { if (++$n > 100) { throw new \\RuntimeException('終わらない'); } ob_end_clean(); }";
    let mut session = project.tests(&format!(
        "#[Test] function drains(): void {{ {drain} echo 'after'; assert_true(true); }}\n",
    ));

    let drains = session.restarting_result(test("drains"));

    assert_eq!(kinds(&drains), vec![FailureKind::Harness], "{drains:?}");
    session.quit();
}

/// 捨てられるときに例外を投げるクラス。
const THROWS_ON_DESTRUCT: &str = "final class Bomb { public function __destruct() { throw new \\RuntimeException('destructor'); } }\n";

#[test]
fn exception_from_the_destructor_of_a_context_value_is_a_cleanup_failure_and_the_next_test_runs() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{THROWS_ON_DESTRUCT}\
         #[Test] function holds(): void {{ context(Bomb::class); assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let holds = session.result(test("holds"));
    let next = session.result(test("next"));

    assert_eq!(kinds(&holds), vec![FailureKind::Cleanup], "{holds:?}");
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn warning_and_output_from_the_destructor_of_a_context_value_belong_to_the_test() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Warns { public function __destruct() { echo 'from destructor'; $a = []; $a['missing']; } }\n\
         #[Test] function holds(): void { context(Warns::class); assert_true(true); }\n",
    );

    let holds = session.result(test("holds"));

    assert_eq!(kinds(&holds), vec![FailureKind::Warning], "{holds:?}");
    assert!(
        String::from_utf8_lossy(&holds.output).contains("from destructor"),
        "{holds:?}"
    );
    assert!(
        session.notices.iter().all(|n| n.in_test),
        "{:?}",
        session.notices
    );
    session.quit();
    assert!(!project.worker_output().contains("from destructor"));
}

#[test]
fn exception_from_the_destructor_of_a_cleanup_closure_or_a_case_value_is_a_cleanup_failure_of_that_test()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{THROWS_ON_DESTRUCT}\
         #[Test] function in_cleanup(): void {{ $held = new Bomb(); cleanup(static function () use ($held): void {{}}); assert_true(true); }}\n\
         function rows(): array {{ return [[new Bomb()], [new Bomb()]]; }}\n\
         #[Test] #[CasesFrom('rows')] function from_rows(Bomb $value): void {{ assert_true(true); }}\n\
         #[Test] #[Cases([[new Bomb()], [new Bomb()]])] function listed_rows(Bomb $value): void {{ assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let in_cleanup = session.result(test("in_cleanup"));
    let from_rows = session.results(from("from_rows", "rows"));
    let listed_rows = session.results(listed("listed_rows", &["0", "1"], &[0, 1]));
    let next = session.result(test("next"));

    assert_eq!(
        kinds(&in_cleanup),
        vec![FailureKind::Cleanup],
        "{in_cleanup:?}"
    );
    for result in from_rows.iter().chain(&listed_rows) {
        assert_eq!(kinds(result), vec![FailureKind::Cleanup], "{result:?}");
    }
    assert_eq!((from_rows.len(), listed_rows.len()), (2, 2));
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn expected_and_actual_of_values_that_are_not_equal_differ() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{BUILTIN_PAIRS}\
         class Base {{ private int $v; public function __construct(int $v) {{ $this->v = $v; }} }}\n\
         final class Kid extends Base {{ private int $v; public function __construct(int $base, int $own) {{ parent::__construct($base); $this->v = $own; }} }}\n\
         function shown(): array {{ return different() + [\n\
             'same private name, parent differs' => [new Kid(1, 5), new Kid(2, 5)],\n\
             'same private name, child differs' => [new Kid(5, 1), new Kid(5, 2)],\n\
             'closures made on the same line' => closures(),\n\
             'resources' => [fopen('php://memory', 'r'), fopen('php://memory', 'r')],\n\
         ]; }}\n\
         function closures(): array {{ $made = []; for ($i = 0; $i < 2; $i++) {{ $made[] = static fn () => $i; }} return $made; }}\n"
    ));

    let replies = session.run(from("compare", "shown"));

    let Some(Reply::Cases { labels }) = replies.first() else {
        panic!("{replies:?}");
    };
    let same_text: Vec<String> = replies[1..]
        .iter()
        .filter_map(|reply| {
            let Reply::Result(result) = reply else {
                panic!("{reply:?}");
            };
            let failure = &result.failures[0];
            // 値の違いがあれば、違いのそれぞれで、両方の値の文字列が違う
            let pairs = match &failure.differences {
                Some(differences) => differences
                    .entries
                    .iter()
                    .map(|d| (d.expected.clone(), d.actual.clone()))
                    .collect(),
                None => vec![(failure.expected.clone(), failure.actual.clone())],
            };
            pairs
                .into_iter()
                .find(|(expected, actual)| expected == actual)
                .map(|(expected, _)| {
                    format!(
                        "{}: {}",
                        String::from_utf8_lossy(&labels[result.case.expect("組がある")]),
                        String::from_utf8_lossy(expected.as_deref().unwrap_or_default())
                    )
                })
        })
        .collect();
    assert_eq!(same_text, Vec::<String>::new());
    session.quit();
}

#[test]
fn exception_thrown_by_a_cleanup_whose_release_throws_is_a_cleanup_failure_and_the_next_test_runs()
{
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{THROWS_ON_DESTRUCT}\
         final class Carrying extends \\RuntimeException {{ public ?Bomb $bomb = null; }}\n\
         #[Test] function throws_in_cleanup(): void {{ cleanup(static function (): void {{ $e = new Carrying('cleanup'); $e->bomb = new Bomb(); throw $e; }}); assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let throws = session.result(test("throws_in_cleanup"));
    let next = session.result(test("next"));

    assert!(
        !kinds(&throws).is_empty() && kinds(&throws).iter().all(|k| *k == FailureKind::Cleanup),
        "{throws:?}"
    );
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn cleanup_registered_while_the_test_state_is_released_is_a_cleanup_failure_and_the_next_test_runs()
{
    let project = Project::new();
    let mut session = project.tests(
        "final class Registers { public function __destruct() { cleanup(static function (): void {}); } }\n\
         #[Test] function from_context(): void { context(Registers::class); assert_true(true); }\n\
         #[Test] #[Cases([[new Registers()]])] function from_case(Registers $value): void { assert_true(true); }\n\
         #[Test] function next(): void { assert_true(true); }\n",
    );

    let from_context = session.result(test("from_context"));
    let from_case = session.results(listed("from_case", &["0"], &[0]));
    let next = session.result(test("next"));

    assert_eq!(
        kinds(&from_context),
        vec![FailureKind::Cleanup],
        "{from_context:?}"
    );
    assert_eq!(from_case.len(), 1, "{from_case:?}");
    assert_eq!(
        kinds(&from_case[0]),
        vec![FailureKind::Cleanup],
        "{from_case:?}"
    );
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn context_requested_while_the_test_state_is_released_is_a_cleanup_failure_and_creates_nothing() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Late { public static int $made = 0; public function __construct() { self::$made++; } public function __destruct() { throw new \\RuntimeException('destructor'); } }\n\
         final class Requests { public function __destruct() { context(Late::class); } }\n\
         #[Test] function requests(): void { context(Requests::class); assert_true(true); }\n\
         #[Test] function none_made(): void { assert_eq(0, Late::$made); }\n",
    );

    let requests = session.result(test("requests"));
    let none_made = session.result(test("none_made"));

    assert_eq!(kinds(&requests), vec![FailureKind::Cleanup], "{requests:?}");
    assert_eq!(none_made.failures, Vec::new(), "{none_made:?}");
    session.quit();
}

#[test]
fn cleanup_and_context_called_from_a_registered_cleanup_still_work() {
    let project = Project::new();
    let mut session = project.tests(
        "final class Box { public int $value = 0; }\n\
         final class Log { public static array $entries = []; }\n\
         #[Test] function registers(): void { context(Box::class)->value = 7; cleanup(static function (): void { Log::$entries[] = context(Box::class)->value; cleanup(static function (): void { Log::$entries[] = 'nested'; }); }); assert_true(true); }\n\
         #[Test] function order(): void { assert_eq([7, 'nested'], Log::$entries); }\n",
    );

    let registers = session.result(test("registers"));
    let order = session.result(test("order"));

    assert_eq!(registers.failures, Vec::new(), "{registers:?}");
    assert_eq!(order.failures, Vec::new(), "{order:?}");
    session.quit();
}

/// 呼び出せて、捨てられるときに例外を投げるクラス。エラーハンドラと出力のバッファのコールバックに使う。
const CALLABLE_THROWS_ON_DESTRUCT: &str = "final class Handler { public function __invoke(mixed ...$args): mixed { return is_string($args[0]) ? $args[0] : false; } public function __destruct() { throw new \\RuntimeException('destructor'); } }\n";

#[test]
fn exception_from_the_destructor_of_an_error_handler_left_by_the_test_is_a_failure_of_that_test() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{CALLABLE_THROWS_ON_DESTRUCT}\
         #[Test] function leaves_handler(): void {{ set_error_handler(new Handler()); assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let leaves = session.result(test("leaves_handler"));
    let next = session.result(test("next"));

    assert_eq!(kinds(&leaves), vec![FailureKind::Cleanup], "{leaves:?}");
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

#[test]
fn exception_from_the_destructor_of_an_output_callback_left_by_the_test_is_a_failure_of_that_test()
{
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{CALLABLE_THROWS_ON_DESTRUCT}\
         #[Test] function leaves_buffer(): void {{ ob_start(new Handler()); assert_true(true); }}\n\
         #[Test] function next(): void {{ echo 'next output'; fail('x'); }}\n"
    ));

    let leaves = session.result(test("leaves_buffer"));
    let next = session.result(test("next"));

    assert_eq!(kinds(&leaves), vec![FailureKind::Cleanup], "{leaves:?}");
    assert_eq!(kinds(&next), vec![FailureKind::Assertion], "{next:?}");
    assert_eq!(next.output, b"next output", "{next:?}");
    session.quit();
}

/// 捨てられるときに、作るときに渡した名前の例外を投げるクラス。
const NAMED_THROWS_ON_DESTRUCT: &str = "final class Named { public function __construct(public string $name) {} public function __destruct() { throw new \\RuntimeException($this->name); } }\n";

#[test]
fn exception_from_the_destructor_of_a_case_not_selected_is_reported_outside_the_test_and_the_run_continues()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{NAMED_THROWS_ON_DESTRUCT}\
         #[Test] #[Cases(['a' => [1], 'b' => [new Named('not selected')]])] function listed_rows(mixed $value): void {{ assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let listed_rows = session.results(listed("listed_rows", &["a", "b"], &[0]));
    let next = session.result(test("next"));

    assert_eq!(listed_rows.len(), 1, "{listed_rows:?}");
    assert_eq!(listed_rows[0].failures, Vec::new(), "{listed_rows:?}");
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
    assert!(
        project.worker_output().contains("not selected"),
        "{}",
        project.worker_output()
    );
}

#[test]
fn exception_from_the_destructor_of_a_case_whose_size_does_not_fit_is_reported_outside_the_test_and_the_run_continues()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{NAMED_THROWS_ON_DESTRUCT}\
         function rows(): array {{ return [[1], [new Named('does not fit'), 2]]; }}\n\
         #[Test] #[CasesFrom('rows')] function from_rows(mixed $value): void {{ assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let from_rows = session.results(from("from_rows", "rows"));
    let next = session.result(test("next"));

    assert_eq!(
        from_rows.iter().map(kinds).collect::<Vec<_>>(),
        vec![vec![], vec![FailureKind::Data]],
        "{from_rows:?}"
    );
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
    assert!(
        project.worker_output().contains("does not fit"),
        "{}",
        project.worker_output()
    );
}

#[test]
fn exception_from_the_destructor_of_cases_read_before_a_wrong_one_is_reported_outside_the_test_and_the_run_continues()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{NAMED_THROWS_ON_DESTRUCT}\
         function rows(): array {{ return [[new Named('read before')], 'not a case']; }}\n\
         #[Test] #[CasesFrom('rows')] function from_rows(mixed $value): void {{ assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let from_rows = session.results(from("from_rows", "rows"));
    let next = session.result(test("next"));

    assert_eq!(
        from_rows.iter().map(kinds).collect::<Vec<_>>(),
        vec![vec![FailureKind::Data]],
        "{from_rows:?}"
    );
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
    assert!(
        project.worker_output().contains("read before"),
        "{}",
        project.worker_output()
    );
}

#[test]
fn exception_from_the_destructor_of_values_a_generator_yielded_before_a_wrong_case_is_reported_outside_the_test_and_the_run_continues()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{NAMED_THROWS_ON_DESTRUCT}\
         function rows(): \\Generator {{ yield [new Named('read before')]; yield new Named('not a case'); }}\n\
         #[Test] #[CasesFrom('rows')] function from_rows(mixed $value): void {{ assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let from_rows = session.results(from("from_rows", "rows"));
    let next = session.result(test("next"));

    assert_eq!(
        from_rows.iter().map(kinds).collect::<Vec<_>>(),
        vec![vec![FailureKind::Data]],
        "{from_rows:?}"
    );
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
    assert!(
        project.worker_output().contains("not a case"),
        "{}",
        project.worker_output()
    );
}

fn again(function: &str, provider: &str, labels: &[&str], remaining: &[usize]) -> TestRequest {
    TestRequest {
        cases: CasesRequest::Again {
            function: provider.to_owned(),
            labels: labels.iter().map(|l| l.as_bytes().to_vec()).collect(),
            remaining: remaining.to_vec(),
        },
        ..test(function)
    }
}

#[test]
fn cases_from_continued_runs_only_the_remaining_cases_after_the_same_keys() {
    let project = Project::new();
    let mut session = project.tests(
        "function rows(): array { return ['a' => [1], 'b' => [2], 'c' => [3]]; }\n\
         #[Test] #[CasesFrom('rows')] function each(int $v): void { file_put_contents('ran', (string) $v, FILE_APPEND); assert_true(true); }\n",
    );

    let replies = session.run(again("each", "rows", &["a", "b", "c"], &[2]));

    let Reply::Cases { labels } = &replies[0] else {
        panic!("{replies:?}");
    };
    assert_eq!(labels, &vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);
    let results: Vec<&CaseResult> = replies[1..]
        .iter()
        .map(|reply| match reply {
            Reply::Result(result) => result,
            reply => panic!("{reply:?}"),
        })
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].case, Some(2));
    assert_eq!(results[0].failures, Vec::new());
    assert_eq!(
        fs::read_to_string(project.dir.path().join("ran")).unwrap(),
        "3"
    );
    session.quit();
}

#[test]
fn cases_from_continued_after_other_keys_fails_the_remaining_cases_without_running_them() {
    let project = Project::new();
    let mut session = project.tests(
        "function rows(): array { return ['x' => [1], 'y' => [2], 'z' => [3]]; }\n\
         #[Test] #[CasesFrom('rows')] function each(int $v): void { touch('ran'); assert_true(true); }\n",
    );

    let replies = session.run(again("each", "rows", &["a", "b", "c"], &[1, 2]));

    let results: Vec<&CaseResult> = replies
        .iter()
        .map(|reply| match reply {
            Reply::Result(result) => result,
            reply => panic!("{reply:?}"),
        })
        .collect();
    assert_eq!(
        results.iter().map(|r| r.case).collect::<Vec<_>>(),
        vec![Some(1), Some(2)]
    );
    for result in &results {
        assert_eq!(kinds(result), vec![FailureKind::Data], "{result:?}");
        assert!(result.failures[0].place.is_some(), "{result:?}");
    }
    assert!(!project.dir.path().join("ran").exists());
    session.quit();
}

/// 自分自身を指すオブジェクト。捨てられても、循環参照の回収までデストラクタが動かない。デストラクタは
/// 作るときに渡した動き(`fail`、`throw`、`warn`、`echo`)をする。呼び出せるので、エラーハンドラと
/// 出力のバッファのコールバックにも使える。
const SELF_LOOP: &str = "final class Loop {\n\
    public ?Loop $self = null;\n\
    public function __construct(public string $action) { $this->self = $this; }\n\
    public function __invoke(mixed ...$args): mixed { return is_string($args[0]) ? $args[0] : false; }\n\
    public function __destruct() {\n\
      match ($this->action) {\n\
        'fail' => fail('from destructor'),\n\
        'throw' => throw new \\RuntimeException('from destructor'),\n\
        'warn' => trigger_error('from destructor', E_USER_WARNING),\n\
        'echo' => print('from destructor'),\n\
      };\n\
    }\n\
  }\n";

/// デストラクタの動きごとに、`holder`(`Loop` を残す文。`%` を動きに置き換える)を実行するテストの結果と、
/// その次のテストの結果。`echo` のテストは、出力を見るために本体で失敗させる。
fn left_loops(holder: &str) -> Vec<(&'static str, CaseResult, CaseResult)> {
    ["fail", "throw", "warn", "echo"]
        .into_iter()
        .map(|action| {
            let project = Project::new();
            let leave = holder.replace('%', action);
            let end = if action == "echo" {
                "fail('body');"
            } else {
                "assert_true(true);"
            };
            let mut session = project.tests(&format!(
                "{SELF_LOOP}\
                 #[Test] function leaves(): void {{ {leave} {end} }}\n\
                 #[Test] function next(): void {{ assert_true(true); }}\n"
            ));
            let leaves = session.result(test("leaves"));
            let next = session.result(test("next"));
            session.quit();
            (action, leaves, next)
        })
        .collect()
}

/// `left_loops` の結果が、デストラクタの動きをそのテストの結果と出力にし、次のテストを成功させていること。
fn assert_destructors_belong_to_the_test(results: &[(&str, CaseResult, CaseResult)]) {
    for (action, leaves, next) in results {
        let expected = match *action {
            "fail" | "throw" => vec![FailureKind::Cleanup],
            "warn" => vec![FailureKind::Warning],
            _ => vec![FailureKind::Assertion],
        };
        assert_eq!(kinds(leaves), expected, "{action}: {leaves:?}");
        if *action == "echo" {
            assert_eq!(leaves.output, b"from destructor", "{action}: {leaves:?}");
        }
        assert_eq!(next.failures, Vec::new(), "{action}: {next:?}");
    }
}

#[test]
fn destructor_of_an_object_pointing_to_itself_left_by_a_test_belongs_to_that_test() {
    assert_destructors_belong_to_the_test(&left_loops("new Loop('%');"));
}

#[test]
fn destructor_of_an_object_pointing_to_itself_held_only_by_an_error_handler_left_by_a_test_belongs_to_that_test()
 {
    assert_destructors_belong_to_the_test(&left_loops("set_error_handler(new Loop('%'));"));
}

#[test]
fn destructor_of_an_object_pointing_to_itself_held_only_by_an_output_callback_left_by_a_test_belongs_to_that_test()
 {
    assert_destructors_belong_to_the_test(&left_loops("ob_start(new Loop('%'));"));
}

#[test]
fn two_destructors_that_throw_in_one_collection_are_one_cleanup_failure() {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{SELF_LOOP}\
         #[Test] function leaves(): void {{ new Loop('throw'); new Loop('throw'); assert_true(true); }}\n\
         #[Test] function next(): void {{ assert_true(true); }}\n"
    ));

    let leaves = session.result(test("leaves"));
    let next = session.result(test("next"));

    assert_eq!(kinds(&leaves), vec![FailureKind::Cleanup], "{leaves:?}");
    assert_eq!(next.failures, Vec::new(), "{next:?}");
    session.quit();
}

/// 捨てられるたびに、自分を指す新しいオブジェクトを作るクラス。循環参照の回収が終わらない。
const BREEDER: &str = "final class Breeder { public ?Breeder $self = null; public function __construct() { $this->self = $this; } public function __destruct() { new Breeder(); } }\n";

#[test]
fn destructor_that_makes_a_new_cycle_on_every_collection_is_a_harness_failure_that_asks_for_a_restart()
 {
    let project = Project::new();
    let mut session = project.tests(&format!(
        "{BREEDER}\
         #[Test] function breeds(): void {{ new Breeder(); fail('body'); }}\n"
    ));

    let breeds = session.restarting_result(test("breeds"));

    assert_eq!(
        kinds(&breeds),
        vec![FailureKind::Assertion, FailureKind::Harness],
        "{breeds:?}"
    );
    let harness = &breeds.failures[1];
    assert_eq!(harness.place, None, "{harness:?}");
    assert!(message(harness).contains("循環参照の回収"), "{harness:?}");
    session.quit();
}

#[test]
fn test_that_closes_stdout_or_replaces_it_with_a_file_is_a_harness_failure_with_its_output_kept() {
    for leave in [
        "fclose(STDOUT);",
        "fclose(STDOUT); $GLOBALS['f'] = fopen('replaced', 'w');",
    ] {
        let project = Project::new();
        let mut session = project.tests(&format!(
            "#[Test] function closes(): void {{ echo 'before'; {leave} echo ' after'; assert_true(true); }}\n"
        ));

        let closes = session.restarting_result(test("closes"));

        assert_eq!(
            kinds(&closes),
            vec![FailureKind::Harness],
            "{leave}: {closes:?}"
        );
        assert!(
            message(&closes.failures[0]).contains("標準出力"),
            "{closes:?}"
        );
        assert_eq!(closes.output, b"before after", "{leave}");
        session.quit();
    }
}

#[test]
fn test_that_closes_its_own_copies_of_stdout_passes_and_the_next_test_has_its_own_output() {
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function copies(): void { fclose(fopen('php://stdout', 'w')); fclose(fopen('php://fd/1', 'w')); assert_true(true); }\n\
         #[Test] function next(): void { echo 'next'; fwrite(STDOUT, ' direct'); fail('x'); }\n",
    );

    let copies = session.result(test("copies"));
    let next = session.result(test("next"));

    assert_eq!(copies.failures, Vec::new(), "{copies:?}");
    assert_eq!(next.output, b"next direct");
    session.quit();
}

/// テストの中でエラーハンドラを操作する文。どれも、ptest のハンドラを外すか、テストのハンドラを残す。
const HANDLER_OPERATIONS: [(&str, &str); 9] = [
    ("restores once more", "restore_error_handler();"),
    (
        "restores twice more",
        "restore_error_handler(); restore_error_handler();",
    ),
    (
        "restores three times more",
        "restore_error_handler(); restore_error_handler(); restore_error_handler();",
    ),
    (
        "removes every handler",
        "while (get_error_handler() !== null) { restore_error_handler(); }",
    ),
    (
        "removes every handler and sets its own",
        "while (get_error_handler() !== null) { restore_error_handler(); } set_error_handler(static fn () => true);",
    ),
    ("leaves its own", "set_error_handler(static fn () => true);"),
    (
        "leaves a hundred",
        "for ($i = 0; $i < 100; $i++) { set_error_handler(static fn () => true); }",
    ),
    (
        "keeps the previous handler in a static variable",
        "static $kept = null; $kept = set_error_handler(static fn () => true); restore_error_handler();",
    ),
    (
        "sets the previous handler again",
        "$previous = set_error_handler(static fn () => true); set_error_handler($previous);",
    ),
];

/// `operation` をするテスト、warning を出す次のテスト、テストの外(`#[CasesFrom]` の関数)で warning を
/// 出すテストを、準備ファイル `bootstrap` で実行する。操作をするテストと次のテストの結果、テストの外の
/// テストの結果を返す。ワーカーを作り直すことになったら、操作をするテストの結果だけを返す。
fn after_handler_operation(
    bootstrap: Option<&str>,
    operation: &str,
) -> (Session, CaseResult, Option<(CaseResult, CaseResult)>) {
    let project = Project::new();
    let mut session = project.session(
        bootstrap,
        true,
        &format!(
            "function probe(): array {{ trigger_error('outside', E_USER_WARNING); return [[0]]; }}\n\
             #[Test] function operates(): void {{ {operation} assert_true(true); }}\n\
             #[Test] function warns(): void {{ $a = []; $a['y']; assert_true(true); }}\n\
             #[Test] #[CasesFrom('probe')] function after(int $x): void {{ assert_eq([], $GLOBALS['boot_seen'] ?? []); }}\n"
        ),
    );
    session
        .worker
        .send(&Command::Run(test("operates")))
        .expect("指示を送れる");
    let operates = match session.next() {
        Reply::Result(result) => result,
        reply => panic!("{reply:?}"),
    };
    if operates.restart {
        return (session, operates, None);
    }
    assert_eq!(session.next(), Reply::Done);
    let warns = session.result(test("warns"));
    let after = session.results(from("after", "probe"));
    assert_eq!(after.len(), 1);
    let after = after.into_iter().next().expect("1件ある");
    (session, operates, Some((warns, after)))
}

#[test]
fn handler_operations_of_a_test_without_a_bootstrap_handler_fail_nothing_and_keep_the_worker() {
    for (name, operation) in HANDLER_OPERATIONS {
        let (session, operates, rest) = after_handler_operation(None, operation);

        assert_eq!(operates.failures, Vec::new(), "{name}: {operates:?}");
        let (warns, after) = rest.unwrap_or_else(|| panic!("{name}: ワーカーの作り直しを求めた"));
        assert_eq!(
            kinds(&warns),
            vec![FailureKind::Warning],
            "{name}: {warns:?}"
        );
        assert_eq!(after.failures, Vec::new(), "{name}: {after:?}");
        // テストの外の warning は ptest が受け取って数える
        let outside: Vec<&Notice> = session
            .warnings()
            .into_iter()
            .filter(|n| !n.in_test)
            .collect();
        assert_eq!(outside.len(), 1, "{name}: {:?}", session.notices);
        session.quit();
    }
}

/// 準備ファイルのハンドラ。受け取ったものを `$GLOBALS['boot_seen']` に残す。
const RECORDING_BOOTSTRAP: &str = "<?php\n$GLOBALS['boot_seen'] = [];\n\
    set_error_handler(static function (int $type, string $message): bool { $GLOBALS['boot_seen'][] = $message; return true; });\n";

#[test]
fn handler_operations_that_keep_the_ptest_handlers_with_a_bootstrap_handler_fail_nothing_and_keep_the_worker()
 {
    for (name, operation) in &HANDLER_OPERATIONS[5..] {
        let (session, operates, rest) =
            after_handler_operation(Some(RECORDING_BOOTSTRAP), operation);

        assert_eq!(operates.failures, Vec::new(), "{name}: {operates:?}");
        let (warns, after) = rest.unwrap_or_else(|| panic!("{name}: ワーカーの作り直しを求めた"));
        assert_eq!(
            kinds(&warns),
            vec![FailureKind::Warning],
            "{name}: {warns:?}"
        );
        // テストの外の warning は準備ファイルのハンドラが受け取る
        assert_eq!(
            kinds(&after),
            vec![FailureKind::Assertion],
            "{name}: {after:?}"
        );
        let actual = after.failures[0]
            .differences
            .as_ref()
            .and_then(|d| d.entries.first())
            .and_then(|d| d.actual.as_deref());
        assert!(
            actual.is_some_and(|a| String::from_utf8_lossy(a).contains("outside")),
            "{name}: {after:?}"
        );
        assert_eq!(session.notices, Vec::new(), "{name}");
        session.quit();
    }
}

#[test]
fn handler_operations_that_remove_a_ptest_handler_with_a_bootstrap_handler_restart_the_worker_without_failing()
 {
    for (name, operation) in &HANDLER_OPERATIONS[..5] {
        let (session, operates, rest) =
            after_handler_operation(Some(RECORDING_BOOTSTRAP), operation);

        assert!(rest.is_none(), "{name}: 作り直しを求めなかった");
        assert_eq!(operates.failures, Vec::new(), "{name}: {operates:?}");
        let reason = operates.handler.as_deref().map(String::from_utf8_lossy);
        assert!(
            reason
                .as_deref()
                .is_some_and(|r| r.contains("エラーハンドラ")),
            "{name}: {operates:?}"
        );
        session.quit();
    }
}

#[test]
fn warning_after_one_extra_removal_and_in_the_test_after_one_that_removed_every_handler_is_counted()
{
    let project = Project::new();
    let mut session = project.tests(
        "#[Test] function once(): void { restore_error_handler(); $a = []; $a['x']; assert_true(true); }\n\
         #[Test] function drains(): void { while (get_error_handler() !== null) { restore_error_handler(); } assert_true(true); }\n\
         #[Test] function next(): void { $a = []; $a['y']; assert_true(true); }\n",
    );

    let once = session.result(test("once"));
    let drains = session.result(test("drains"));
    let next = session.result(test("next"));

    assert_eq!(kinds(&once), vec![FailureKind::Warning]);
    assert_eq!(drains.failures, Vec::new(), "{drains:?}");
    assert_eq!(kinds(&next), vec![FailureKind::Warning]);
    session.quit();
}

#[test]
fn filter_of_the_bootstrap_handler_stays_after_a_test() {
    let project = Project::new();
    let mut session = project.session(
        Some(
            "<?php\n$GLOBALS['boot_seen'] = [];\n\
             set_error_handler(static function (int $type, string $message): bool { $GLOBALS['boot_seen'][] = $message; return true; }, E_USER_WARNING);\n",
        ),
        true,
        "function probe(): array { trigger_error('warning outside', E_USER_WARNING); @trigger_error('notice outside', E_USER_NOTICE); return [[0]]; }\n\
         #[Test] function leaves(): void { set_error_handler(static fn () => true); assert_true(true); }\n\
         #[Test] #[CasesFrom('probe')] function after(int $x): void { assert_eq(['warning outside'], $GLOBALS['boot_seen']); }\n",
    );

    let leaves = session.result(test("leaves"));
    let after = session.results(from("after", "probe"));

    assert_eq!(leaves.failures, Vec::new());
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].failures, Vec::new(), "{after:?}");
    session.quit();
}

#[test]
fn destructor_warning_during_the_collection_belongs_to_the_test_with_a_bootstrap_handler() {
    let project = Project::new();
    let mut session = project.session(
        Some(RECORDING_BOOTSTRAP),
        true,
        &format!(
            "{SELF_LOOP}\
             #[Test] function leaves(): void {{ new Loop('warn'); assert_true(true); }}\n\
             #[Test] function handler(): void {{ set_error_handler(new Loop('warn')); assert_true(true); }}\n\
             #[Test] function seen(): void {{ assert_eq([], $GLOBALS['boot_seen']); }}\n"
        ),
    );

    let leaves = session.result(test("leaves"));
    let handler = session.result(test("handler"));
    let seen = session.result(test("seen"));

    assert_eq!(kinds(&leaves), vec![FailureKind::Warning], "{leaves:?}");
    assert_eq!(kinds(&handler), vec![FailureKind::Warning], "{handler:?}");
    assert_eq!(seen.failures, Vec::new(), "{seen:?}");
    session.quit();
}
