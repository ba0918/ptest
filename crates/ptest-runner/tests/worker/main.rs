//! 本物の php ワーカーを起動し、やり取りの形式でテストを実行させて、返ってきた結果を確かめる。

mod cases;
mod cleanup;
mod failures;
mod handlers;
mod lifecycle;
mod startup;
mod stdout;
mod throws;
mod warnings;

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
                processes: Default::default(),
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
            processes: Default::default(),
            refuse_after_abort: false,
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
        property: None,
    }
}

fn with_before_each(function: &str, before_each: &[&str]) -> TestRequest {
    TestRequest {
        before_each: before_each.iter().map(|f| format!("T\\{f}")).collect(),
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

/// 遅いテストと大きく書くテストを交互に実行する回数。
const SLOW_THEN_LARGE_ROUNDS: usize = 10;

/// 大きく書くテストにかかった時間の合計の上限。返事を待つ時間切れ(50 ミリ秒)まで本体がパイプを
/// 読まない作りでは、遅いテストの後の大きく書くテストは、1件ごとに 50 ミリ秒以上止まる(合計で
/// 500 ミリ秒以上)。その半分を上限にして、負荷の高いマシンでの揺れを許す。
const SLOW_THEN_LARGE_LIMIT: Duration = Duration::from_millis(250);

const CASES: &str = "#[Test]\n#[Cases([[1, 1], 'two' => [2, 3], [3, 3]])]\nfunction same(int $a, int $b): void { assert_eq($a, $b); }\n";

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

/// 準備ファイルが設定するハンドラ。受け取ったものを `$GLOBALS['boot_seen']` に残す。
const BOOTSTRAP_HANDLER: &str = "<?php\n$GLOBALS['boot_seen'] = [];\n\
    $GLOBALS['boot'] = static function (int $type, string $message): bool { $GLOBALS['boot_seen'][] = $message; return true; };\n\
    set_error_handler($GLOBALS['boot']);\n";

/// テストの外(`#[CasesFrom]` の関数)で、今のハンドラを残して warning を出す。
const PROBE: &str = "function probe(): array { $GLOBALS['top'] = get_error_handler(); $a = []; $a['probe']; return [[0]]; }\n";

/// 捨てられるときに例外を投げるクラス。
const THROWS_ON_DESTRUCT: &str = "final class Bomb { public function __destruct() { throw new \\RuntimeException('destructor'); } }\n";

/// 呼び出せて、捨てられるときに例外を投げるクラス。エラーハンドラと出力のバッファのコールバックに使う。
const CALLABLE_THROWS_ON_DESTRUCT: &str = "final class Handler { public function __invoke(mixed ...$args): mixed { return is_string($args[0]) ? $args[0] : false; } public function __destruct() { throw new \\RuntimeException('destructor'); } }\n";

/// 捨てられるときに、作るときに渡した名前の例外を投げるクラス。
const NAMED_THROWS_ON_DESTRUCT: &str = "final class Named { public function __construct(public string $name) {} public function __destruct() { throw new \\RuntimeException($this->name); } }\n";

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

/// 捨てられるたびに、自分を指す新しいオブジェクトを作るクラス。循環参照の回収が終わらない。
const BREEDER: &str = "final class Breeder { public ?Breeder $self = null; public function __construct() { $this->self = $this; } public function __destruct() { new Breeder(); } }\n";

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

/// 準備ファイルのハンドラ。受け取ったものを `$GLOBALS['boot_seen']` に残す。
const RECORDING_BOOTSTRAP: &str = "<?php\n$GLOBALS['boot_seen'] = [];\n\
    set_error_handler(static function (int $type, string $message): bool { $GLOBALS['boot_seen'][] = $message; return true; });\n";
