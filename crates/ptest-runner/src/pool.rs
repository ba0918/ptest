//! 複数の php ワーカーを起動し、テストファイルを配って、結果を集める。
//!
//! ファイルは1つずつ、手の空いたワーカーに配る。1つのファイルのテストは、同じワーカーで書いた順に
//! 実行する。ワーカーごとのスレッドが、今どのファイルのどのテスト(どの組)を実行しているかを持ち、
//! 結果は届いた時点で呼び出し側に渡す。ワーカーがテスト関数の実行中に終わったら、失われた結果を
//! 失敗にして、同じ番号の新しいワーカーで続ける。どれかのワーカーが続けられなくなったら、全ての
//! ワーカーを止める。

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroUsize;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use ptest_core::config::Spin;

use ptest_core::problem::{bytes_text, path_text};

use crate::paths::Paths;
use crate::protocol::{
    CaseResult, CasesRequest, Command, Failure, FailureKind, Notice, Place, Reply, TestRequest,
};
use crate::watching::{Doing, Watching};
use crate::worker::{Listener, Quit, Stopper, Worker, WorkerConfig, WorkerError};

/// 実行の設定。
#[derive(Clone)]
pub struct PoolConfig {
    pub worker: WorkerConfig,
    /// 準備ファイルの絶対パス。
    pub bootstrap: Option<PathBuf>,
    pub fail_on_warning: bool,
    /// 起動するワーカーの数の上限。配るファイルの数を超えては起動しない。
    pub workers: NonZeroUsize,
    /// 返事を待つとき、眠る前にスピン待ちするか。`worker.spin` は使わず、実際に起動するワーカーの数と
    /// CPU のコア数から、実行ごとに1回決める。
    pub spin: Spin,
    /// テスト1件(組1つ)、準備ファイルの読み込み、テストファイル1つの読み込み、`#[CasesFrom]` の関数の
    /// 呼び出し、持ち越した循環参照の回収の、それぞれの上限時間。
    pub timeout: Duration,
    /// 失敗の結果を1件受け取ったら、どのワーカーにも新しいテストを始めさせないか(`--fail-fast`)。
    pub fail_fast: bool,
    /// テストファイルの全てのテストを終えたことを、`Event::FileDone` で知らせるか。
    pub files_done: bool,
    /// ワーカーごとに、実行しているテストを書く場所(実行中の表示のため)。`None` なら書かない。
    pub watch: Option<Arc<Watching>>,
}

/// 1つのテストファイルで実行するもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileJob {
    /// ワーカーが読み込む絶対パス。
    pub file: PathBuf,
    /// テスト関数。書いた順。
    pub tests: Vec<JobTest>,
}

/// ファイルの中のテスト関数1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobTest {
    Run(TestRequest),
    /// `#[Isolated]` のテスト。そのテスト関数だけのために起動したプロセスで実行する。
    Isolated(TestRequest),
    /// `#[Skip]` のテスト。ワーカーには送らず、その位置に来たら `Event::Skipped` を渡す。`--fail-fast` で
    /// 止まった後に位置に来なかったものを、未実行に数えるため。
    Skip,
}

/// 実行中のテスト。`file` と `test` は、渡した `FileJob` とその `tests` の位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Running {
    pub file: usize,
    pub test: usize,
    /// 組の位置(`CaseResult::case` と同じ数え方)。組の無いテストと、組が分かる前は `None`。
    pub case: Option<usize>,
}

/// 実行中に起きたこと。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// `#[Skip]` のテストの位置に来た。
    Skipped { file: usize, test: usize },
    /// `#[CasesFrom]` のテストの組が分かった。
    Cases {
        file: usize,
        test: usize,
        labels: Vec<Vec<u8>>,
    },
    /// テスト1件の結果。`worker` は実行したワーカーの `PTEST_WORKER` の値。`elapsed` は、本体が測った
    /// そのテストの時間: テスト関数の実行を指示した時(同じ指示の2件目からは、前の結果が届いた時)から、
    /// 結果が届くまで。`#[CasesFrom]` のテストでは、指示から組の一覧が届くまでの時間を足す。
    Result {
        worker: usize,
        file: usize,
        test: usize,
        result: CaseResult,
        elapsed: Duration,
    },
    /// deprecation か、失敗にしなかった warning と notice。`running` は、そのとき実行していたテスト。
    Notice {
        worker: usize,
        running: Option<Running>,
        notice: Notice,
    },
    /// ファイル `file` の全てのテストを終え、その結果を全て渡した(`PoolConfig::files_done` のときだけ)。
    /// `--fail-fast` で途中で止まったファイルと、実行の中止で終わらなかったファイルでは渡さない。
    FileDone { file: usize },
}

/// `run_until` の呼び出し側が、実行を続けるかどうか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    /// 全てのワーカーを止めて、実行を中止する。
    Stop,
}

/// 実行を続けられなくなった。
#[derive(Debug)]
pub struct Stopped {
    /// 続けられなくなったワーカーの `PTEST_WORKER` の値。ワーカーを動かすスレッドを作れなかったときは、
    /// そのワーカーに付けるはずだった値。
    pub worker: usize,
    /// そのとき実行していたテスト。
    pub running: Option<Running>,
    pub reason: StopReason,
    /// そのワーカーが最後に標準出力と標準エラー出力に出した内容。`None` なら、まだ読んでいない(ファイルの
    /// ワーカーの出力を読んで入れる)。`#[Isolated]` のテストのプロセスで止まったときは、そのプロセスの
    /// 出力を入れておく。
    pub output: Option<Vec<u8>>,
}

#[derive(Debug)]
pub enum StopReason {
    /// ワーカーを起動できなかった(ワーカーを動かすスレッドを作れなかったことを含む)、またはワーカーが
    /// テスト関数の外で返事をしないまま終わった。
    Worker(WorkerError),
    /// 準備ファイルの読み込みで、例外か fatal error が起きたか、ワーカーが終わった。`detail` はその説明、
    /// `place` は例外か fatal error の場所。
    BootstrapFailed {
        detail: Vec<u8>,
        place: Option<Place>,
    },
    /// 本体が渡した内容が、ワーカーが読み込んだものと合わない。
    Mismatch(Vec<u8>),
    /// テストの外の処理(`#[CasesFrom]` の関数)が、ワーカーで続けられない状態を残した。
    Unrecoverable(Vec<u8>),
    /// ワーカーが、その場面で来るはずのない返事をした。
    Unexpected(String),
    /// `--coverage` の実行で、ワーカーが計装済みのコードを実行できなくなった(計装済みのコードを読めない、
    /// 内容が違う)。
    Coverage(Vec<u8>),
    /// `run_until` の呼び出し側が、`Flow::Stop` を返した。
    Requested,
}

enum Message {
    Event(Event),
    Failed(Stopped),
}

/// 実行を中止するときに止める、起動中のワーカーと `#[Isolated]` のプロセス。プロセスが終わったら
/// (`Registered` を手放したら)外す。`#[Isolated]` のテストごとにプロセスを起動するので、外さないと、
/// 止めるための接続が溜まり続ける。
#[derive(Default)]
struct Stoppers {
    inner: Mutex<StoppersInner>,
}

#[derive(Default)]
struct StoppersInner {
    /// 実行を中止したか。後から登録したものは、すぐに止める。
    aborted: bool,
    next: u64,
    live: HashMap<u64, Stopper>,
}

impl Stoppers {
    fn lock(&self) -> MutexGuard<'_, StoppersInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn register(self: &Arc<Self>, stopper: Stopper) -> Registered {
        let mut inner = self.lock();
        if inner.aborted {
            stopper.stop();
        }
        let id = inner.next;
        inner.next += 1;
        inner.live.insert(id, stopper);
        Registered {
            stoppers: Arc::clone(self),
            id,
        }
    }

    fn stop_all(&self) {
        let mut inner = self.lock();
        inner.aborted = true;
        for stopper in inner.live.values() {
            stopper.stop();
        }
    }
}

/// `Stoppers` への登録。手放すと外す。
struct Registered {
    stoppers: Arc<Stoppers>,
    id: u64,
}

impl Drop for Registered {
    fn drop(&mut self) {
        self.stoppers.lock().live.remove(&self.id);
    }
}

/// 全てのファイルを実行し、起動したワーカーの数(作り直したワーカーは数えない)を返す。`on_event`
/// には、起きた順に渡す。
pub fn run(
    config: &PoolConfig,
    jobs: Vec<FileJob>,
    on_event: &mut dyn FnMut(Event),
) -> Result<usize, Stopped> {
    run_until(config, jobs, &mut |event| {
        on_event(event);
        Flow::Continue
    })
}

/// [`run`] と同じ。`on_event` が `Flow::Stop` を返したら、実行を中止して、`StopReason::Requested` を返す。
pub fn run_until(
    config: &PoolConfig,
    jobs: Vec<FileJob>,
    on_event: &mut dyn FnMut(Event) -> Flow,
) -> Result<usize, Stopped> {
    run_until_spawning(config, jobs, on_event, &|_| true)
}

/// [`run_until`]。`may_spawn(n)` が偽なら、ワーカー n を動かすスレッドを作れなかったものとして扱う
/// (検査のため)。
fn run_until_spawning(
    config: &PoolConfig,
    jobs: Vec<FileJob>,
    on_event: &mut dyn FnMut(Event) -> Flow,
    may_spawn: &dyn Fn(usize) -> bool,
) -> Result<usize, Stopped> {
    let count = config.workers.get().min(jobs.len());
    if count == 0 {
        return Ok(0);
    }
    let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let config = &PoolConfig {
        worker: WorkerConfig {
            spin: config.spin.enabled(count, cores),
            ..config.worker.clone()
        },
        ..config.clone()
    };
    // 全てのワーカーが接続するか起動に失敗すると、どのスレッドも手放しているので、閉じる
    let listener = Arc::new(Listener::new().map_err(|error| Stopped {
        worker: 1,
        running: None,
        reason: StopReason::Worker(WorkerError::Io(error)),
        output: None,
    })?);
    // `#[Isolated]` のテストのプロセスも、この待つソケットに接続させる。待ち始める処理は環境によっては
    // 1回 10 ミリ秒ほどかかり(WSL2 で測った)、同時に作ると直列になるので、プロセスごとに作ると
    // `#[Isolated]` のテスト1件ごとにその分遅れる。`#[Isolated]` のテストが無ければ、全てのワーカーが
    // 接続したら閉じる
    let isolated = jobs
        .iter()
        .any(|job| job.tests.iter().any(|t| matches!(t, JobTest::Isolated(_))));
    let queue = Mutex::new(jobs.into_iter().enumerate().collect::<VecDeque<_>>());
    let stop = AtomicBool::new(false);
    let halt = AtomicBool::new(false);
    let stoppers = Arc::new(Stoppers::default());
    let paths = Paths::new(&config.worker.root);
    std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        let mut first = None;
        for number in 1..=count {
            let sender = sender.clone();
            let listener = Arc::clone(&listener);
            let (queue, stop, halt, paths) = (&queue, &stop, &halt, &paths);
            let registry = Arc::clone(&stoppers);
            let shared = isolated.then(|| Arc::clone(&listener));
            let drive = move || {
                let sink = |message: Message| {
                    let _ignored = sender.send(message);
                };
                let mut driver = Driver {
                    number,
                    sink: &sink,
                    stop,
                    halt,
                    fail_fast: config.fail_fast,
                    paths,
                    stoppers: registry,
                    listener: shared,
                    timeout: config.timeout,
                    held: RefCell::new(None),
                    files_done: config.files_done,
                    watch: config.watch.clone(),
                    done: RefCell::new(Vec::new()),
                    parent: None,
                };
                if let Err(stopped) = driver.drive(config, listener, queue) {
                    sink(Message::Failed(stopped));
                }
            };
            let spawned = if may_spawn(number) {
                std::thread::Builder::new()
                    .spawn_scoped(scope, drive)
                    .map(drop)
            } else {
                Err(std::io::ErrorKind::WouldBlock.into())
            };
            // 作れた分のワーカーでは続けず、実行を中止する。この理由を先に決めておき、止めた
            // ワーカーが返す理由で上書きさせない
            if let Err(error) = spawned {
                first = Some(Stopped {
                    worker: number,
                    running: None,
                    reason: StopReason::Worker(WorkerError::Thread(error)),
                    output: Some(Vec::new()),
                });
                stop.store(true, Ordering::SeqCst);
                stoppers.stop_all();
                break;
            }
        }
        drop(listener);
        drop(sender);
        // 全てのワーカーのスレッドが終わると、受け取りも終わる
        for message in receiver {
            match message {
                Message::Event(event) => {
                    if first.is_none() && on_event(event) == Flow::Stop {
                        first = Some(Stopped {
                            worker: 0,
                            running: None,
                            reason: StopReason::Requested,
                            output: Some(Vec::new()),
                        });
                        stop.store(true, Ordering::SeqCst);
                        stoppers.stop_all();
                    }
                }
                Message::Failed(stopped) => {
                    if first.is_none() {
                        first = Some(stopped);
                        stop.store(true, Ordering::SeqCst);
                        stoppers.stop_all();
                    }
                }
            }
        }
        match first {
            Some(stopped) => Err(stopped),
            None => Ok(count),
        }
    })
}

/// `ptest mutate` の親: 番号 `number` のワーカー1つに、`jobs`((渡すファイルの位置, ファイル) の並び)を順に
/// 実行させる。失敗の内容と続け方は `ptest run` のワーカーと同じである(読み込みの失敗、異常終了、タイムアウト、
/// 作り直しでは、同じ番号の新しいワーカーで続ける)。ワーカーは `hooks` のソケットで接続を待つ。起きたことは
/// 起きた順に `on_event` に渡す。全てのファイルを終えたら、省いた回収を行い、そのときのワーカーを返す
/// (作り直した後に起動していなければ `None`)。`stop` が立ったら、残りを実行せずに `None` を返す。
pub fn serve_parent(
    config: &PoolConfig,
    number: usize,
    jobs: Vec<(usize, FileJob)>,
    hooks: &dyn ParentHooks,
    stop: &AtomicBool,
    on_event: &dyn Fn(Event),
) -> Result<Option<Worker>, Stopped> {
    let halt = AtomicBool::new(false);
    let paths = Paths::new(&config.worker.root);
    let sink = |message: Message| {
        if let Message::Event(event) = message {
            on_event(event);
        }
    };
    let mut driver = Driver {
        number,
        sink: &sink,
        stop,
        halt: &halt,
        fail_fast: false,
        paths: &paths,
        stoppers: Arc::new(Stoppers::default()),
        listener: None,
        timeout: config.timeout,
        held: RefCell::new(None),
        files_done: false,
        watch: config.watch.clone(),
        done: RefCell::new(Vec::new()),
        parent: Some(hooks),
    };
    let queue = Mutex::new(jobs.into_iter().collect::<VecDeque<_>>());
    let started = Worker::start_on(hooks.listener(), &config.worker, number, &|| {
        driver.stopping()
    })
    .map_err(|error| driver.stopped(None, StopReason::Worker(error)))?;
    let mut live = Some(driver.prepare(config, started, false)?);
    let served = match driver.serve(config, &queue, &mut live) {
        Ok(true) => driver.collect(&mut live).map(|()| true),
        other => other,
    };
    driver.release();
    match (served, live) {
        (Ok(true), live) => Ok(live.map(|live| {
            let mut worker = live.worker;
            worker.set_deadline(None);
            worker
        })),
        (Ok(false), live) => {
            if let Some(mut live) = live {
                live.worker.read_outside();
            }
            Ok(None)
        }
        (Err(mut stopped), live) => {
            if let Some(mut live) = live
                && stopped.output.is_none()
            {
                stopped.output = Some(live.worker.last_output());
            }
            Err(stopped)
        }
    }
}

/// ワーカー1つを動かすスレッドの状態。
struct Driver<'a> {
    number: usize,
    /// 呼び出し側に渡すもの。
    sink: &'a dyn Fn(Message),
    stop: &'a AtomicBool,
    /// `--fail-fast` で、新しいテストを始めないことになったか。全てのワーカーで共有する。
    halt: &'a AtomicBool,
    /// `PoolConfig::fail_fast`。
    fail_fast: bool,
    /// 読み込みの失敗の説明に書く場所を、出力の形にする。
    paths: &'a Paths,
    /// 実行を中止するときに止めるもの。
    stoppers: Arc<Stoppers>,
    /// `#[Isolated]` のテストのプロセスが接続する、全てのワーカーで共有する待つソケット。このワーカーに
    /// 配るファイルが無くなったら手放す。
    listener: Option<Arc<Listener>>,
    /// `PoolConfig::timeout`。
    timeout: Duration,
    /// 循環参照の回収を省いたまま返された、このワーカーの最新の結果: (ファイル, テスト, 結果, 時間)。次の
    /// 指示(次のテスト関数、次のファイル)を送る前に渡す。配るファイルがもう無ければ、省いた回収を行わせ、
    /// そこで表に出た失敗と出力を足してから渡す。
    held: RefCell<Option<Held>>,
    /// `PoolConfig::files_done`。
    files_done: bool,
    /// `PoolConfig::watch`。
    watch: Option<Arc<Watching>>,
    /// 全てのテストを終えたが、`held` の結果を渡すまで `Event::FileDone` を待たせているファイル。
    done: RefCell<Vec<usize>>,
    /// `ptest mutate` の親としてワーカーを動かすときの、`ptest run` と違う所。`ptest run` では `None`。
    parent: Option<&'a dyn ParentHooks>,
}

/// 渡すのを待たせている結果: (ファイル, テスト, 結果, 時間)。
type Held = (usize, usize, CaseResult, Duration);

/// `ptest mutate` の親として、ワーカー1つに配ったテストファイルを実行させるときに、`ptest run` のワーカーに
/// 足すこと。ワーカーには、テストごとに、実行した mutant の演算子を結果に入れさせる。
pub trait ParentHooks {
    /// ワーカーを起動するときに接続を待つソケット。ワーカーが fork した子も、ここに接続する。
    fn listener(&self) -> &Listener;
    /// 起動したワーカーに、準備ファイルを読み込ませる前に行う。続けられなければ、その理由。
    fn started(&self, worker: &mut Worker) -> Result<(), StopReason>;
    /// テストファイル `file`(渡したファイルの位置)を読み込ませた後に行う。続けられなければ、その理由。
    fn loaded(&self, file: usize, worker: &mut Worker) -> Result<(), StopReason>;
    /// テストファイル `file` の読み込みに失敗し、まだ返事のできるワーカーを終わらせる前に行う。
    fn load_failed(&self, file: usize, worker: &mut Worker);
    /// テストファイル `file` の読み込みが、ワーカーが返事をしないまま終わった(fatal error、`exit()`、
    /// 上限時間、異常終了、読めない返事)後に行う。ワーカーは、もう使わない。
    fn load_ended(&self, file: usize, worker: &mut Worker);
    /// `#[Isolated]` のテスト関数(ファイル `file` のテスト `test`)を、ワーカーの外で実行する。その間、ワーカー
    /// は何もしない。返したもの(組の一覧と結果)を、起きた順に呼び出し側に渡す。続けられなければ、その理由。
    fn isolated(
        &self,
        file: usize,
        test: usize,
        request: &TestRequest,
    ) -> Result<Vec<Event>, StopReason>;
    /// ワーカーを終わらせて取り替えることにした(次のテストは新しいワーカーで実行する。最後のテストの後なら、
    /// 新しいワーカーは起動しない)。取り替えるたびに1回、その原因 `cause` を渡す。
    fn replaced(&self, cause: Replacement);
    /// ワーカーに、テストの境界の循環参照の回収を省かせないか(`#[Isolated]` のテスト用のプロセスと同じ)。
    fn collects_every_boundary(&self) -> bool;
}

/// `ptest mutate` の親のワーカーを取り替えた原因。
#[derive(Debug, Clone)]
pub enum Replacement {
    /// ファイル `file` のテスト `test` が、ワーカーを止めたか、作り直しを求めた。`case` はその組(組の無い
    /// テストと、`#[CasesFrom]` の関数の呼び出しか呼び直しの途中で止まったテストでは `None`)。`result` は、
    /// そのことを示す、そのテストの結果。
    Test {
        file: usize,
        test: usize,
        case: Option<usize>,
        result: CaseResult,
    },
    /// テストファイル `file` を読み込めなかった。`failure` はその失敗。
    Load { file: usize, failure: Failure },
    /// 原因のテストが無い(テストの指示を受け取る前に、ワーカーが終わった)。
    Unknown,
}

/// 準備ファイルを読み込ませたワーカーと、読み込ませたテストファイル。
struct Live {
    worker: Worker,
    /// 読み込ませたテストファイルの、`FileJob` の位置。
    loaded: Option<usize>,
    /// 実行を中止するときに止めるための登録。
    _registered: Option<Registered>,
}

/// テストファイルを読み込ませた結果。
enum Loaded<'w> {
    Worker(&'w mut Worker),
    /// 読み込みに失敗した。ワーカーは終わらせた。
    Failed(Unloaded),
}

/// テストファイルの読み込みの失敗。そのファイルの残りのテストを、これで失敗にする。
#[derive(Debug, Clone)]
struct Unloaded {
    failure: Failure,
    /// 失敗したワーカーが、循環参照の回収を省いたまま終わったか。省いた回収で動くはずだったデストラクタの
    /// 失敗と出力は、どのテストの結果にもならないので、最初のテストの失敗の説明にそのことを書く。
    deferred: bool,
}

/// ファイルを読み込み直せずに終えたテスト関数の、まだ結果の無い組と、その読み込みの失敗。
type Unfinished = (Vec<Option<usize>>, Unloaded);

/// テスト関数1つの実行を、1つのワーカーで試みた結果。
enum Attempt {
    /// 全ての結果が届いた。
    Done,
    /// 結果が揃う前にワーカーが終わった。`elapsed` は、テスト関数の指示を送ってから(返事が届いた後なら、
    /// 最後に届いた返事から)終わったと分かるまでの時間。
    Ended {
        status: Option<ExitStatus>,
        elapsed: Duration,
        /// ワーカーが指示を受け取ったことが、標準出力の区切りで分かったか。
        received: bool,
        /// 結果の届かなかったテストの出力。
        output: Vec<u8>,
        /// ワーカーが最後に標準出力と標準エラー出力に出した内容。
        last_output: Vec<u8>,
        /// ワーカーが、前のテストの後の循環参照の回収を省いたまま終わったか。
        deferred: bool,
        /// 上限時間を超えたので、本体が止めたか。
        timed_out: bool,
        /// 返事を読めなかったので、本体が止めたか。
        unreadable: bool,
    },
    /// 結果を受け取ったが、その出力の終わりの区切りが届かなかったか、ワーカーが作り直しを求めた。この
    /// ワーカーでは続けない。
    Restart,
}

impl Driver<'_> {
    fn stopped(&self, running: Option<Running>, reason: StopReason) -> Stopped {
        Stopped {
            worker: self.number,
            running,
            reason,
            output: None,
        }
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// `ptest mutate` の親なら、ワーカーを取り替える原因を知らせる(`ptest run` では何もせず、`cause` も作らない)。
    fn replaced(&self, cause: impl FnOnce() -> Replacement) {
        if let Some(parent) = self.parent {
            parent.replaced(cause());
        }
    }

    /// `--fail-fast` で、新しいテストを始めないことになったか。
    fn halted(&self) -> bool {
        self.halt.load(Ordering::SeqCst)
    }

    /// 受け取った結果 `result` が失敗なら、`--fail-fast` では、どのワーカーにも新しいテストを始めさせない。
    /// 出すのを待たせる結果でも、受け取った時点で失敗を含んでいれば止める。
    fn noticed(&self, result: &CaseResult) {
        if self.fail_fast && !result.failures.is_empty() {
            self.halt.store(true, Ordering::SeqCst);
        }
    }

    fn event(&self, event: Event) {
        if let Event::Result { result, .. } = &event {
            self.noticed(result);
        }
        (self.sink)(Message::Event(event));
    }

    /// テスト1件の結果を呼び出し側に渡す。回収を省いたままの結果は、次の指示を送るまで持っておく。
    /// `elapsed` は、本体が測ったそのテストの時間([`Event::Result`])。
    fn result(&self, file: usize, test: usize, result: CaseResult, elapsed: Duration) {
        self.release();
        self.noticed(&result);
        if result.deferred {
            *self.held.borrow_mut() = Some((file, test, result, elapsed));
        } else {
            self.event(Event::Result {
                worker: self.number,
                file,
                test,
                result,
                elapsed,
            });
        }
    }

    /// テストの外で動いた前のテストのデストラクタの失敗 `failures` を、持っておいた結果に足して渡す。
    /// 持っておいた結果が無ければ(ふつうは無い)、標準エラー出力に出す。
    fn attach(&self, config: &PoolConfig, failures: Vec<Failure>) {
        let held = self.held.borrow_mut().take();
        match held {
            Some((file, test, mut result, elapsed)) => {
                result.failures.extend(failures);
                self.event(Event::Result {
                    worker: self.number,
                    file,
                    test,
                    result,
                    elapsed,
                });
                self.tell_done();
            }
            None => {
                for failure in failures {
                    let line = format!(
                        "ptest: php ワーカー {} で、テストの外で前のテストのデストラクタが失敗しました。どのテストの結果にもなっていません: {}\n",
                        self.number,
                        String::from_utf8_lossy(&failure.message)
                    );
                    config.worker.output.write(self.number, line.as_bytes());
                }
            }
        }
    }

    /// 持っておいた結果があれば、そのまま渡す。
    fn release(&self) {
        let held = self.held.borrow_mut().take();
        if let Some((file, test, result, elapsed)) = held {
            self.event(Event::Result {
                worker: self.number,
                file,
                test,
                result,
                elapsed,
            });
            self.tell_done();
        }
    }

    /// ファイル `file` の全てのテストを終えた。持っておいた結果があれば、それを渡した後に知らせる。
    fn file_done(&self, file: usize) {
        if !self.files_done {
            return;
        }
        self.done.borrow_mut().push(file);
        if self.held.borrow().is_none() {
            self.tell_done();
        }
    }

    /// テスト関数 `request` の、`progress` の今の組を始めたことを書く(`PoolConfig::watch` のときだけ)。
    fn tell_started(&self, request: &TestRequest, progress: &Progress) {
        if let Some(watch) = &self.watch {
            let id = match progress.current().and_then(|case| progress.label(case)) {
                Some(label) => format!("{}[{label}]", request.function),
                None => request.function.clone(),
            };
            watch.start(self.number, Doing::Test(id));
        }
    }

    /// 待たせていた `Event::FileDone` を渡す。
    fn tell_done(&self) {
        if !self.files_done {
            return;
        }
        let done = std::mem::take(&mut *self.done.borrow_mut());
        for file in done {
            self.event(Event::FileDone { file });
        }
    }

    /// 配るファイルがもう無いワーカーに、省いた回収を行わせ、表に出た失敗と出力を、持っておいた結果に
    /// 足してから渡す。ワーカーが作り直しを求めたら、終わらせる。`--coverage` の実行で、ワーカーが計装済みの
    /// コードを実行できなくなったと返したら、持っておいた結果を渡さずに、実行を続けられないことを返す。
    fn collect(&self, live: &mut Option<Live>) -> Result<(), Stopped> {
        let Some((file, test, mut result, elapsed)) = self.held.borrow_mut().take() else {
            return Ok(());
        };
        if let Some(current) = live.as_mut() {
            let running = Some(Running {
                file,
                test,
                case: result.case,
            });
            let worker = &mut current.worker;
            self.limit(worker, Instant::now());
            let collected = worker
                .send(&Command::Collect)
                .and_then(|()| self.receive(worker, running));
            match collected {
                Ok(Reply::Result(collected)) => {
                    result.failures.extend(collected.failures);
                    result.output.extend(collected.output);
                    // 配るファイルが無くなったときの回収で通った行と実行した mutant の演算子は、その回収を
                    // 待っていたテストに入れる
                    result.hits.extend(collected.hits);
                    if let Some(operators) = collected.operators {
                        result
                            .operators
                            .get_or_insert_with(Vec::new)
                            .extend(operators);
                    }
                    if collected.restart
                        && let Some(ended) = live.take()
                    {
                        ended.worker.retire();
                    }
                }
                Ok(Reply::CoverageUnavailable { message }) => {
                    return Err(self.stopped(running, StopReason::Coverage(message)));
                }
                Ok(reply) => {
                    result.failures.push(failure(
                        FailureKind::Crash,
                        format!("php ワーカーが、省いた循環参照の回収の指示に、結果でない返事をしました: {reply:?}"),
                    ));
                    *live = None;
                }
                Err(WorkerError::Exited { status, .. }) => {
                    result.failures.push(crash_failure(status, true));
                    result.output.extend(worker.crash_output());
                    *live = None;
                }
                Err(WorkerError::Unreadable { .. }) => {
                    result.failures.push(unreadable_failure(true));
                    result.output.extend(worker.crash_output());
                    *live = None;
                }
                Err(WorkerError::TimedOut) => {
                    result.failures.push(failure(
                        FailureKind::Timeout,
                        format!(
                            "テストの後に持ち越した循環参照の回収が、上限時間({})を超えたので、php ワーカーを止めました",
                            seconds(self.timeout)
                        ),
                    ));
                    result.output.extend(worker.crash_output());
                    *live = None;
                }
                // スレッドを作れなかったのはテストのせいではないので、テストの失敗にせず実行を中止する
                Err(error @ WorkerError::Thread(_)) => {
                    return Err(self.stopped(running, StopReason::Worker(error)));
                }
                Err(error) => {
                    result.failures.push(failure(
                        FailureKind::Crash,
                        format!("php ワーカーに、省いた循環参照の回収を行わせられませんでした: {error:?}"),
                    ));
                    *live = None;
                }
            }
            // 回収で止まったか、作り直しを求めたワーカーは終わらせた
            if live.is_none() {
                self.replaced(|| Replacement::Test {
                    file,
                    test,
                    case: result.case,
                    result: result.clone(),
                });
            }
        }
        self.event(Event::Result {
            worker: self.number,
            file,
            test,
            result,
            elapsed,
        });
        self.tell_done();
        Ok(())
    }

    /// 次の返事を待つ。deprecation と warning は、実行中のテストと一緒に呼び出し側に渡す。
    fn receive(&self, worker: &mut Worker, running: Option<Running>) -> Result<Reply, WorkerError> {
        loop {
            match worker.receive() {
                Ok(Reply::Notice(notice)) => self.event(Event::Notice {
                    worker: self.number,
                    running,
                    notice,
                }),
                result => return result,
            }
        }
    }

    /// テスト関数の外での指示と返事。ワーカーが終わったら、続けられない。
    fn exchange(&self, worker: &mut Worker, command: &Command) -> Result<Reply, Stopped> {
        self.release();
        worker
            .send(command)
            .and_then(|()| self.receive(worker, None))
            .map_err(|error| self.stopped(None, StopReason::Worker(error)))
    }

    /// `worker` の返事を待つ上限を、`from` から `timeout` の後にする。
    /// 時刻で表せないほど長い上限は、上限なしとする。
    fn limit(&self, worker: &mut Worker, from: Instant) {
        worker.set_deadline(from.checked_add(self.timeout));
    }

    fn unexpected(&self, running: Option<Running>, reply: &Reply) -> Stopped {
        self.stopped(running, StopReason::Unexpected(format!("{reply:?}")))
    }

    fn drive(
        &mut self,
        config: &PoolConfig,
        listener: Arc<Listener>,
        queue: &Mutex<VecDeque<(usize, FileJob)>>,
    ) -> Result<(), Stopped> {
        let started = Worker::start_on(&listener, &config.worker, self.number, &|| self.stopping());
        // テストを実行する間は、待つソケットを開いたままにしない
        drop(listener);
        let worker = started.map_err(|error| self.stopped(None, StopReason::Worker(error)))?;
        let mut live = Some(self.prepare(config, worker, false)?);
        let served = self.serve(config, queue, &mut live);
        self.listener = None;
        let served = match served {
            Ok(true) => self.collect(&mut live).map(|()| true),
            other => other,
        };
        // 実行を中止するときも、受け取った結果は渡す
        self.release();
        match (served, live) {
            (Ok(true), Some(live)) => live
                .worker
                .quit_unless(&|| self.stopping())
                .map_err(|error| self.stopped(None, StopReason::Worker(error))),
            (Ok(true | false), None) => Ok(()),
            // 実行を中止するところ。それまでに書かれたテストの外の出力は流す
            (Ok(false), Some(mut live)) => {
                live.worker.read_outside();
                Ok(())
            }
            (Err(mut stopped), live) => {
                if let Some(mut live) = live
                    && stopped.output.is_none()
                {
                    stopped.output = Some(live.worker.last_output());
                }
                Err(stopped)
            }
        }
    }

    /// 起動したワーカーを止められるようにして、準備ファイルを読み込ませる。`isolated` なら、`#[Isolated]`
    /// のテスト用のプロセスとして扱わせる。
    fn prepare(
        &self,
        config: &PoolConfig,
        mut worker: Worker,
        isolated: bool,
    ) -> Result<Live, Stopped> {
        let registered = worker
            .stopper()
            .ok()
            .map(|stopper| self.stoppers.register(stopper));
        let init = Command::Init {
            bootstrap: config.bootstrap.clone(),
            fail_on_warning: config.fail_on_warning,
            fail_fast: config.fail_fast,
            isolated: isolated || self.parent.is_some_and(|p| p.collects_every_boundary()),
            coverage: config.worker.coverage.as_ref().map(|c| c.records),
            operators: self.parent.is_some(),
        };
        let failed = |mut stopped: Stopped, worker: &mut Worker| {
            stopped.output = Some(worker.last_output());
            stopped
        };
        if let Some(parent) = self.parent
            && let Err(reason) = parent.started(&mut worker)
        {
            return Err(failed(self.stopped(None, reason), &mut worker));
        }
        self.limit(&mut worker, Instant::now());
        match self.exchange(&mut worker, &init) {
            Ok(Reply::Ready) => Ok(Live {
                worker,
                loaded: None,
                _registered: registered,
            }),
            Ok(Reply::CoverageUnavailable { message }) => Err(failed(
                self.stopped(None, StopReason::Coverage(message)),
                &mut worker,
            )),
            Ok(Reply::LoadFailed { failure, fatal, .. }) => {
                let mut stopped = failed(
                    self.stopped(
                        None,
                        StopReason::BootstrapFailed {
                            detail: self.paths.relative_in(&failure.message),
                            place: failure.place,
                        },
                    ),
                    &mut worker,
                );
                // fatal error の内容は説明にある。php が標準出力に出した同じ内容は、出力の形にしていない
                // パスを含むので添えない(標準エラー出力には出ている)
                if fatal {
                    stopped.output = Some(Vec::new());
                }
                Err(stopped)
            }
            Ok(
                reply @ (Reply::Hello { .. }
                | Reply::Loaded
                | Reply::Cases { .. }
                | Reply::Result(_)
                | Reply::Done
                | Reply::Mismatch { .. }
                | Reply::Unrecoverable { .. }
                | Reply::Notice(_)
                | Reply::LoadHits { .. }
                | Reply::Sockets { .. }
                | Reply::Forked { .. }
                | Reply::ForkFailed { .. }
                | Reply::Reaped { .. }
                | Reply::WaitFailed { .. }
                | Reply::SwitchFailed { .. }
                | Reply::Collected(_)),
            ) => Err(failed(self.unexpected(None, &reply), &mut worker)),
            Err(Stopped {
                reason: StopReason::Worker(WorkerError::Exited { status, output }),
                ..
            }) if !self.stopping() => {
                let mut stopped = self.stopped(
                    None,
                    StopReason::BootstrapFailed {
                        detail: format!("php ワーカーが終わりました({})", exit_status_text(status))
                            .into_bytes(),
                        place: None,
                    },
                );
                stopped.output = Some(output);
                Err(stopped)
            }
            Err(Stopped {
                reason: StopReason::Worker(WorkerError::TimedOut),
                ..
            }) if !self.stopping() => Err(failed(
                self.stopped(
                    None,
                    StopReason::BootstrapFailed {
                        detail: format!(
                            "上限時間({})を超えたので、php ワーカーを止めました",
                            seconds(self.timeout)
                        )
                        .into_bytes(),
                        place: None,
                    },
                ),
                &mut worker,
            )),
            Err(stopped) => Err(failed(stopped, &mut worker)),
        }
    }

    /// 配られたファイルを順に実行させる。全てのファイルを終えたら true、止めるよう言われたら false を
    /// 返す。ワーカーが作り直しのために無いときは、`live` は `None`。
    fn serve(
        &mut self,
        config: &PoolConfig,
        queue: &Mutex<VecDeque<(usize, FileJob)>>,
        live: &mut Option<Live>,
    ) -> Result<bool, Stopped> {
        loop {
            if self.stopping() {
                return Ok(false);
            }
            if self.halted() {
                break;
            }
            let next = queue.lock().ok().and_then(|mut q| q.pop_front());
            let Some((index, job)) = next else {
                break;
            };
            if let Loaded::Failed(unloaded) = self.ready(config, live, index, &job.file, false)? {
                self.replaced(|| Replacement::Load {
                    file: index,
                    failure: unloaded.failure.clone(),
                });
                self.unloaded(index, &job.tests, 0, None, &unloaded);
                self.file_done(index);
                continue;
            }
            let mut finished = true;
            for (test, entry) in job.tests.iter().enumerate() {
                if self.stopping() {
                    return Ok(false);
                }
                if self.halted() {
                    finished = false;
                    break;
                }
                let request = match entry {
                    JobTest::Run(request) => request,
                    JobTest::Isolated(request) => {
                        match self.parent {
                            Some(parent) => {
                                // ワーカーが出すのを待たせている結果は、別のプロセスの結果とは影響し合わない
                                let held = self.held.borrow_mut().take();
                                let running = Running {
                                    file: index,
                                    test,
                                    case: None,
                                };
                                let events = parent
                                    .isolated(index, test, request)
                                    .map_err(|reason| self.stopped(Some(running), reason))?;
                                for event in events {
                                    self.event(event);
                                }
                                *self.held.borrow_mut() = held;
                            }
                            None => self.run_isolated(
                                config,
                                (index, &job.file),
                                &job.tests,
                                test,
                                request,
                            )?,
                        }
                        continue;
                    }
                    JobTest::Skip => {
                        self.event(Event::Skipped { file: index, test });
                        continue;
                    }
                };
                if let Some((pending, unloaded)) =
                    self.run_test(config, live, (index, &job.file), test, request, false)?
                {
                    self.unloaded(index, &job.tests, test, Some(pending), &unloaded);
                    break;
                }
            }
            if finished {
                self.file_done(index);
            }
        }
        Ok(true)
    }

    /// 読み込めなかったファイル `file` の、`from` 番目からのテスト関数を、組ごとに読み込みの失敗として渡す。
    /// `pending` は、`from` 番目のテスト関数の、まだ結果の無い組(無ければ、全ての組)。`--fail-fast` で
    /// 止まっても、そのファイルのテストは全て失敗として渡す。
    fn unloaded(
        &self,
        file: usize,
        tests: &[JobTest],
        from: usize,
        pending: Option<Vec<Option<usize>>>,
        unloaded: &Unloaded,
    ) {
        let mut first = Some(unloaded.deferred);
        let mut pending = pending;
        for (test, entry) in tests.iter().enumerate().skip(from) {
            let request = match entry {
                JobTest::Run(request) | JobTest::Isolated(request) => request,
                JobTest::Skip => {
                    self.event(Event::Skipped { file, test });
                    continue;
                }
            };
            let cases = pending
                .take()
                .unwrap_or_else(|| Progress::new(&request.cases).take_pending());
            for case in cases {
                let mut failure = unloaded.failure.clone();
                if first.take() == Some(true) {
                    failure.message.extend_from_slice(SKIPPED_LOST.as_bytes());
                }
                self.result(
                    file,
                    test,
                    CaseResult {
                        case,
                        failures: vec![failure],
                        duration_ns: 0,
                        output: Vec::new(),
                        restart: false,
                        handler: None,
                        deferred: false,
                        hits: Vec::new(),
                        operators: None,
                        executed: None,
                    },
                    Duration::ZERO,
                );
            }
        }
    }

    /// テストファイル `file`(`FileJob` の位置)を読み込ませたワーカーを返す。ワーカーが無ければ、同じ
    /// 番号で起動し直し、準備ファイルから読み込ませる。
    fn ready<'w>(
        &self,
        config: &PoolConfig,
        live: &'w mut Option<Live>,
        file: usize,
        path: &Path,
        isolated: bool,
    ) -> Result<Loaded<'w>, Stopped> {
        let mut reloaded = false;
        loop {
            let mut current = match live.take() {
                Some(current) => current,
                None => {
                    let abandon = || self.stopping();
                    let worker = match (&self.listener, isolated, self.parent) {
                        (Some(listener), true, _) => {
                            Worker::start_on(listener, &config.worker, self.number, &abandon)
                        }
                        // `ptest mutate` の親の子は、親が起動したときの接続先に接続するので、親もそこで待つ
                        (_, _, Some(parent)) => Worker::start_on(
                            parent.listener(),
                            &config.worker,
                            self.number,
                            &abandon,
                        ),
                        _ => Worker::start_unless(&config.worker, self.number, &abandon),
                    }
                    .map_err(|error| self.stopped(None, StopReason::Worker(error)))?;
                    self.prepare(config, worker, isolated)?
                }
            };
            if current.loaded == Some(file) {
                return Ok(Loaded::Worker(&mut live.insert(current).worker));
            }
            // 持っておいた結果は、読み込みの返事の後で渡す(読み込みの間に動いた、前のテストのデストラクタの
            // 失敗を足すことがある)
            self.limit(&mut current.worker, Instant::now());
            let reply = current
                .worker
                .send(&Command::Load(path.to_path_buf()))
                .and_then(|()| self.receive(&mut current.worker, None));
            match reply {
                Ok(Reply::Loaded) => {
                    self.release();
                    current.loaded = Some(file);
                    if let Some(parent) = self.parent
                        && let Err(reason) = parent.loaded(file, &mut current.worker)
                    {
                        *live = Some(current);
                        return Err(self.stopped(None, reason));
                    }
                    return Ok(Loaded::Worker(&mut live.insert(current).worker));
                }
                Ok(Reply::CoverageUnavailable { message }) => {
                    self.release();
                    *live = Some(current);
                    return Err(self.stopped(None, StopReason::Coverage(message)));
                }
                Ok(Reply::LoadFailed { failures, .. }) if !failures.is_empty() && !reloaded => {
                    // 前のテストのデストラクタが読み込みを止めたのかもしれない。その失敗を前の結果に足し、
                    // そのデストラクタの無い新しいワーカーで読み込み直す。取り替えの原因は、その前のテスト
                    self.replaced(|| match &*self.held.borrow() {
                        Some((file, test, result, _)) => {
                            let mut result = result.clone();
                            result.failures.extend(failures.iter().cloned());
                            Replacement::Test {
                                file: *file,
                                test: *test,
                                case: result.case,
                                result,
                            }
                        }
                        None => Replacement::Unknown,
                    });
                    self.attach(config, failures);
                    current.worker.retire();
                    reloaded = true;
                }
                Ok(Reply::LoadFailed { failure, fatal, .. }) => {
                    // 読み込みの間に待たせていた結果は、そのまま渡す
                    self.release();
                    // fatal error のワーカーは、もう返事をしない
                    if let Some(parent) = self.parent
                        && !fatal
                    {
                        parent.load_failed(file, &mut current.worker);
                    }
                    current.worker.read_outside();
                    if let Some(parent) = self.parent
                        && fatal
                    {
                        parent.load_ended(file, &mut current.worker);
                    }
                    let deferred = current.worker.deferred();
                    current.worker.retire();
                    return Ok(Loaded::Failed(Unloaded {
                        failure: self.load_failure(failure, fatal),
                        deferred,
                    }));
                }
                Err(WorkerError::Exited { status, .. }) if !self.stopping() => {
                    self.release();
                    if let Some(parent) = self.parent {
                        parent.load_ended(file, &mut current.worker);
                    }
                    return Ok(Loaded::Failed(Unloaded {
                        failure: failure(
                            FailureKind::Load,
                            format!(
                                "テストファイルの読み込み中に、php ワーカーが終わりました({})",
                                exit_status_text(status)
                            ),
                        ),
                        deferred: current.worker.deferred(),
                    }));
                }
                Err(WorkerError::Unreadable { .. }) if !self.stopping() => {
                    self.release();
                    if let Some(parent) = self.parent {
                        parent.load_ended(file, &mut current.worker);
                    }
                    return Ok(Loaded::Failed(Unloaded {
                        failure: failure(
                            FailureKind::Load,
                            "テストファイルの読み込み中に、php ワーカーの返事を読めなかったので、本体がワーカーを止めました"
                                .to_owned(),
                        ),
                        deferred: current.worker.deferred(),
                    }));
                }
                Err(WorkerError::TimedOut) if !self.stopping() => {
                    self.release();
                    if let Some(parent) = self.parent {
                        parent.load_ended(file, &mut current.worker);
                    }
                    return Ok(Loaded::Failed(Unloaded {
                        failure: failure(
                            FailureKind::Load,
                            format!(
                                "テストファイルの読み込みが、上限時間({})を超えたので、php ワーカーを止めました",
                                seconds(self.timeout)
                            ),
                        ),
                        deferred: current.worker.deferred(),
                    }));
                }
                Ok(
                    reply @ (Reply::Hello { .. }
                    | Reply::Ready
                    | Reply::Cases { .. }
                    | Reply::Result(_)
                    | Reply::Done
                    | Reply::Mismatch { .. }
                    | Reply::Unrecoverable { .. }
                    | Reply::Notice(_)
                    | Reply::LoadHits { .. }
                    | Reply::Sockets { .. }
                    | Reply::Forked { .. }
                    | Reply::ForkFailed { .. }
                    | Reply::Reaped { .. }
                    | Reply::WaitFailed { .. }
                    | Reply::SwitchFailed { .. }
                    | Reply::Collected(_)),
                ) => {
                    self.release();
                    *live = Some(current);
                    return Err(self.unexpected(None, &reply));
                }
                Err(error) => {
                    self.release();
                    *live = Some(current);
                    return Err(self.stopped(None, StopReason::Worker(error)));
                }
            }
        }
    }

    /// テスト関数1つを実行させ、結果を呼び出し側に渡す。途中でワーカーが終わったら、失われた結果を
    /// 失敗として渡し、残りの組があれば新しいワーカーで続ける。新しいワーカーでファイルを読み込めなかったら、
    /// まだ結果の無い組と、その読み込みの失敗を返す。
    fn run_test(
        &self,
        config: &PoolConfig,
        live: &mut Option<Live>,
        (file, path): (usize, &Path),
        test: usize,
        request: &TestRequest,
        isolated: bool,
    ) -> Result<Option<Unfinished>, Stopped> {
        let mut progress = Progress::new(&request.cases);
        loop {
            let worker = match self.ready(config, live, file, path, isolated)? {
                Loaded::Worker(worker) => worker,
                Loaded::Failed(unloaded) => {
                    self.replaced(|| Replacement::Load {
                        file,
                        failure: unloaded.failure.clone(),
                    });
                    return Ok(Some((progress.take_pending(), unloaded)));
                }
            };
            let running = Running {
                file,
                test,
                case: progress.current(),
            };
            let attempt = match self.attempt(worker, file, test, request, &mut progress) {
                Ok(attempt) => attempt,
                Err(stopped) => {
                    // 実行を中止するので、省いた回収は行われない
                    if worker.deferred() {
                        self.lost_skipped(config);
                    }
                    return Err(stopped);
                }
            };
            if let Attempt::Done = attempt {
                return Ok(None);
            }
            // 終わったワーカーは、`receive` が終わるのを待ち、出力を読み終えている。作り直すワーカーは、
            // 終わらせて、最後の区切りの後に書いた内容は捨てる
            let ended = live.take();
            let (
                status,
                elapsed,
                received,
                mut output,
                last_output,
                deferred,
                timed_out,
                unreadable,
            ) = match attempt {
                Attempt::Done => return Ok(None),
                Attempt::Restart => {
                    if let Some(ended) = ended {
                        if ended.worker.deferred() {
                            self.lost_skipped(config);
                        }
                        ended.worker.retire();
                    }
                    progress.restarted();
                    // `--fail-fast` で止まったら、残りの組は始めない(未実行)
                    if progress.finished() || self.halted() {
                        return Ok(None);
                    }
                    continue;
                }
                Attempt::Ended {
                    status,
                    elapsed,
                    received,
                    output,
                    last_output,
                    deferred,
                    timed_out,
                    unreadable,
                } => (
                    status,
                    elapsed,
                    received,
                    output,
                    last_output,
                    deferred,
                    timed_out,
                    unreadable,
                ),
            };
            let lost = match progress.ended(received) {
                AfterEnd::Retry => {
                    self.replaced(|| Replacement::Unknown);
                    if deferred {
                        self.lost_skipped(config);
                    }
                    if self.halted() {
                        return Ok(None);
                    }
                    continue;
                }
                AfterEnd::GiveUp => {
                    let mut stopped = self.stopped(
                        Some(running),
                        StopReason::Worker(WorkerError::Exited {
                            status,
                            output: last_output.clone(),
                        }),
                    );
                    stopped.output = Some(last_output);
                    return Err(stopped);
                }
                AfterEnd::Lost(lost) => lost,
            };
            // 異常終了かタイムアウトの失敗があれば、その説明に書く
            if deferred
                && !lost
                    .iter()
                    .any(|l| matches!(l, Lost::Crash(_) | Lost::Provider))
            {
                self.lost_skipped(config);
            }
            // `#[CasesFrom]` の関数の呼び出しか呼び直しの途中で止まったら、取り替えの原因はテスト関数全体
            let whole = lost
                .iter()
                .any(|l| matches!(l, Lost::Provider | Lost::Data(_)));
            let mut told = false;
            for lost in lost {
                let (case, failure, duration, output) = match lost {
                    Lost::Crash(case) => (
                        case,
                        if timed_out {
                            self.timeout_failure(deferred)
                        } else if unreadable {
                            unreadable_failure(deferred)
                        } else {
                            crash_failure(status, deferred)
                        },
                        elapsed,
                        std::mem::take(&mut output),
                    ),
                    Lost::Provider if timed_out => {
                        let mut failure = provider_timeout_failure(self.timeout);
                        if deferred {
                            failure.message.extend_from_slice(SKIPPED_LOST.as_bytes());
                        }
                        (None, failure, elapsed, Vec::new())
                    }
                    Lost::Provider => (
                        None,
                        crash_failure(status, deferred),
                        elapsed,
                        std::mem::take(&mut output),
                    ),
                    Lost::Data(case) => (
                        Some(case),
                        if timed_out {
                            recall_timeout_failure(self.timeout)
                        } else {
                            recall_failure(status)
                        },
                        Duration::ZERO,
                        Vec::new(),
                    ),
                };
                let result = lost_result(case, failure, duration, output);
                if !told {
                    told = true;
                    self.replaced(|| Replacement::Test {
                        file,
                        test,
                        case: if whole { None } else { case },
                        result: result.clone(),
                    });
                }
                self.result(file, test, result, duration);
            }
            // 全ての組の結果を返した後に終わった。原因は、最後に結果を返した組
            if !told {
                self.replaced(|| {
                    let case = progress.last_case();
                    let failure = if timed_out {
                        self.timeout_failure(deferred)
                    } else {
                        crash_failure(status, deferred)
                    };
                    Replacement::Test {
                        file,
                        test,
                        case,
                        result: lost_result(case, failure, elapsed, Vec::new()),
                    }
                });
            }
            if progress.finished() || self.halted() {
                return Ok(None);
            }
        }
    }

    /// `#[Isolated]` のテスト関数1つを、そのためだけに起動したプロセスで実行させる。プロセスは、準備
    /// ファイルとテストファイルを読み込み、全ての組を実行して終わる(途中で止まったら、残りの組は新しい
    /// プロセスで続ける)。その間、ファイルのワーカーは何もしない。ワーカーが出すのを待たせている結果は、
    /// 別のプロセスの結果とは影響し合わないので、待たせたままにする。
    fn run_isolated(
        &self,
        config: &PoolConfig,
        (file, path): (usize, &Path),
        tests: &[JobTest],
        test: usize,
        request: &TestRequest,
    ) -> Result<(), Stopped> {
        let held = self.held.borrow_mut().take();
        let mut process = None;
        let ran = self
            .run_test(config, &mut process, (file, path), test, request, true)
            .map_err(|mut stopped| {
                if stopped.output.is_none() {
                    stopped.output = Some(
                        process
                            .as_mut()
                            .map(|live| live.worker.last_output())
                            .unwrap_or_default(),
                    );
                }
                stopped
            });
        // 次のテストは、このプロセスが終わってから始める(終わるときの後始末が、次のテストの中で動かない
        // ように)。終わるのを待つのは上限時間までで、過ぎたら止める。テストの結果はそのままにする。
        // 実行を続けられなくなったときは待たない。`--fail-fast` で止まったら、このワーカーは次のテストを
        // 始めないので、実行の終わりのワーカーと同じく、少しだけ待つ
        if let Some(mut process) = process {
            if ran.is_err() {
                process.worker.kill();
            } else {
                let quit = process
                    .worker
                    .quit_within(self.timeout, &|| self.stopping(), &|| self.halted());
                let line = match quit {
                    Ok(Quit::Limit) => Some(format!(
                        "ptest: #[Isolated] のテスト {} のプロセスが、結果を返した後、上限時間({})のうちに終わらなかったので止めました\n",
                        request.function,
                        seconds(self.timeout)
                    )),
                    Ok(Quit::Hurried) => Some(format!(
                        "ptest: --fail-fast で止まった後、#[Isolated] のテスト {} のプロセスが 1 秒のうちに終わらなかったので止めました\n",
                        request.function
                    )),
                    Ok(Quit::Ended | Quit::Abandoned) | Err(_) => None,
                };
                if let Some(line) = line {
                    config.worker.output.write(self.number, line.as_bytes());
                }
            }
        }
        // そのプロセスでだけ読み込めなかったら、そのテストだけを読み込みの失敗にする。待たせている結果を
        // 戻す前に渡す(戻した後に渡すと、待たせている結果が、後の回収の失敗を足されないまま渡される)
        let ran = ran.map(|unfinished| {
            if let Some((pending, unloaded)) = unfinished {
                self.unloaded(file, &tests[..=test], test, Some(pending), &unloaded);
            }
        });
        *self.held.borrow_mut() = held;
        ran
    }

    /// ワーカーが返した読み込みの失敗を、テストの失敗の形にする。fatal error の場所は、例外の場所と違い
    /// 失敗の場所にしないので、説明に書く。
    fn load_failure(&self, mut failure: Failure, fatal: bool) -> Failure {
        let mut message = "テストファイルの読み込みに失敗しました: "
            .as_bytes()
            .to_vec();
        message.append(&mut self.paths.relative_in(&failure.message));
        if fatal && let Some(place) = failure.place.take() {
            message.extend_from_slice(
                format!(
                    " ({}:{})",
                    path_text(&self.paths.display(&place.file)),
                    place.line
                )
                .as_bytes(),
            );
        }
        failure.message = message;
        failure
    }

    /// テスト1件が上限時間を超えた。
    fn timeout_failure(&self, deferred: bool) -> Failure {
        let mut message = format!(
            "テストの実行時間が、上限時間({})を超えたので、php ワーカーを止めました",
            seconds(self.timeout)
        );
        if deferred {
            message.push_str(SKIPPED_LOST);
        }
        failure(FailureKind::Timeout, message)
    }

    /// ワーカーが、テストの後の循環参照の回収を省いたまま、異常終了の失敗を付けずに終わった(本体が
    /// 作り直した)ことを、標準エラー出力に出す。省いた回収で動くはずだったデストラクタは、どのテストの
    /// 結果にもならない。
    fn lost_skipped(&self, config: &PoolConfig) {
        let line = format!(
            "ptest: php ワーカー {} が、テストの後の循環参照の回収を省いたまま終わりました。省いたテストが残した\
             オブジェクトのデストラクタの失敗と出力は、あっても報告されません\n",
            self.number
        );
        config.worker.output.write(self.number, line.as_bytes());
    }

    /// テスト関数1つの、まだ結果の無い組を `worker` に実行させる。
    fn attempt(
        &self,
        worker: &mut Worker,
        file: usize,
        test: usize,
        request: &TestRequest,
        progress: &mut Progress,
    ) -> Result<Attempt, Stopped> {
        let attempt = self.attempt_watched(worker, file, test, request, progress);
        if let Some(watch) = &self.watch {
            watch.stop(self.number);
        }
        attempt
    }

    /// [`Driver::attempt`]。始めた組を、`PoolConfig::watch` に書く。
    fn attempt_watched(
        &self,
        worker: &mut Worker,
        file: usize,
        test: usize,
        request: &TestRequest,
        progress: &mut Progress,
    ) -> Result<Attempt, Stopped> {
        let running = |progress: &Progress| Running {
            file,
            test,
            case: progress.current(),
        };
        let mismatch = |progress: &Progress, reason: String| {
            self.stopped(Some(running(progress)), StopReason::Unexpected(reason))
        };
        let mut mark = Instant::now();
        // `#[CasesFrom]` の関数の呼び出しにかかった時間。組ごとの時間に足す
        let mut provider = Duration::ZERO;
        let mut last_failed = false;
        self.limit(worker, mark);
        self.release();
        self.tell_started(request, progress);
        if let Err(error) = worker.send(&Command::Run(progress.request(request))) {
            return self.after_exit(worker, error, mark, Some(running(progress)));
        }
        loop {
            let reply = match self.receive(worker, Some(running(progress))) {
                Ok(reply) => reply,
                Err(error) => {
                    return self.after_exit(worker, error, mark, Some(running(progress)));
                }
            };
            match reply {
                Reply::Cases { labels } => {
                    provider = mark.elapsed();
                    let first = progress
                        .cases(&labels)
                        .map_err(|reason| mismatch(progress, reason))?;
                    if first {
                        self.event(Event::Cases { file, test, labels });
                    }
                    self.tell_started(request, progress);
                }
                Reply::Result(result) => {
                    let elapsed = mark.elapsed() + provider;
                    progress
                        .result(result.case)
                        .map_err(|reason| mismatch(progress, reason))?;
                    last_failed = !result.failures.is_empty();
                    let restart = worker.needs_restart();
                    if restart {
                        self.replaced(|| Replacement::Test {
                            file,
                            test,
                            case: result.case,
                            result: result.clone(),
                        });
                    }
                    self.result(file, test, result, elapsed);
                    if restart {
                        return Ok(Attempt::Restart);
                    }
                    if progress.has_pending() {
                        self.tell_started(request, progress);
                    }
                }
                // `--fail-fast` では、ワーカーは失敗した組の後の組を始めずに終わる(残りは未実行)
                Reply::Done if self.fail_fast && last_failed => return Ok(Attempt::Done),
                Reply::Done => {
                    progress
                        .done()
                        .map_err(|reason| mismatch(progress, reason))?;
                    return Ok(Attempt::Done);
                }
                Reply::Mismatch { message } => {
                    return Err(
                        self.stopped(Some(running(progress)), StopReason::Mismatch(message))
                    );
                }
                Reply::Unrecoverable { message } => {
                    return Err(
                        self.stopped(Some(running(progress)), StopReason::Unrecoverable(message))
                    );
                }
                Reply::CoverageUnavailable { message } => {
                    return Err(
                        self.stopped(Some(running(progress)), StopReason::Coverage(message))
                    );
                }
                reply @ (Reply::Hello { .. }
                | Reply::Ready
                | Reply::Loaded
                | Reply::LoadFailed { .. }
                | Reply::Notice(_)
                | Reply::LoadHits { .. }
                | Reply::Sockets { .. }
                | Reply::Forked { .. }
                | Reply::ForkFailed { .. }
                | Reply::Reaped { .. }
                | Reply::WaitFailed { .. }
                | Reply::SwitchFailed { .. }
                | Reply::Collected(_)) => {
                    return Err(self.unexpected(Some(running(progress)), &reply));
                }
            }
            // 上限は組ごとに数える。境界の処理(循環参照の回収など)の時間も、その組に含める
            mark = Instant::now();
            self.limit(worker, mark);
        }
    }

    /// テスト関数の実行中にワーカーとのやり取りが切れた。ワーカーが終わったのなら続け、実行を中止する
    /// ところ(止めるために接続を切った)か、通信や返事の誤りなら、続けられない。
    fn after_exit(
        &self,
        worker: &mut Worker,
        error: WorkerError,
        mark: Instant,
        running: Option<Running>,
    ) -> Result<Attempt, Stopped> {
        match error {
            WorkerError::Exited { status, output } if !self.stopping() => Ok(Attempt::Ended {
                status,
                elapsed: mark.elapsed(),
                received: worker.received(),
                output: worker.crash_output(),
                last_output: output,
                deferred: worker.deferred(),
                timed_out: false,
                unreadable: false,
            }),
            WorkerError::Unreadable { output } if !self.stopping() => Ok(Attempt::Ended {
                status: None,
                elapsed: mark.elapsed(),
                received: worker.received(),
                output: worker.crash_output(),
                last_output: output,
                deferred: worker.deferred(),
                timed_out: false,
                unreadable: true,
            }),
            WorkerError::TimedOut if !self.stopping() => Ok(Attempt::Ended {
                status: None,
                elapsed: mark.elapsed(),
                // 止めたのは本体なので、指示の前に終わったのではない
                received: true,
                output: worker.crash_output(),
                last_output: worker.last_output(),
                deferred: worker.deferred(),
                timed_out: true,
                unreadable: false,
            }),
            error => Err(self.stopped(running, StopReason::Worker(error))),
        }
    }
}

/// 上限時間の表し方。
fn seconds(limit: Duration) -> String {
    format!("{} 秒", limit.as_secs())
}

/// ワーカーの終了の状態の説明。
fn exit_status_text(status: Option<ExitStatus>) -> String {
    match status.map(|s| (s.code(), s.signal())) {
        Some((Some(code), _)) => format!("終了コード {code}"),
        Some((None, Some(signal))) => format!("シグナル {signal} で終了"),
        Some((None, None)) => "終了の状態は不明".to_owned(),
        None => "接続が切れた後も終わらなかったので、本体が止めました".to_owned(),
    }
}

/// ワーカーが返さなかった、組 `case` の結果(失敗 `failure`)。
fn lost_result(
    case: Option<usize>,
    failure: Failure,
    duration: Duration,
    output: Vec<u8>,
) -> CaseResult {
    CaseResult {
        case,
        failures: vec![failure],
        duration_ns: u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX),
        output,
        restart: false,
        handler: None,
        deferred: false,
        hits: Vec::new(),
        operators: None,
        executed: None,
    }
}

fn failure(kind: FailureKind, message: String) -> Failure {
    Failure {
        kind,
        message: message.into_bytes(),
        place: None,
        expected: None,
        actual: None,
        differences: None,
        trace: None,
    }
}

/// 循環参照の回収を省いたまま終わったワーカーの失敗の説明に足す文。
const SKIPPED_LOST: &str = "。このワーカーは、前のテストの後の循環参照の回収を、時間がかかり何も回収しなかったので省いて\
     いました。それらのテストが残したオブジェクトのデストラクタの失敗と出力は、あっても報告されません";

/// テストの実行中にワーカーが終わった。
fn crash_failure(status: Option<ExitStatus>, deferred: bool) -> Failure {
    let mut message = format!(
        "php ワーカーが、結果を返さずに終わりました({})",
        exit_status_text(status)
    );
    if deferred {
        // 省いた回収で動くはずだったデストラクタは、どのテストの結果にもならない
        message.push_str(SKIPPED_LOST);
    }
    failure(FailureKind::Crash, message)
}

/// テストの実行中にワーカーから届いたものを、返事として読めなかったので、本体がワーカーを止めた。
fn unreadable_failure(deferred: bool) -> Failure {
    let mut message =
        "php ワーカーの返事を読めなかったので、本体がワーカーを止めました(テストがワーカーの接続に書いたなど)"
            .to_owned();
    if deferred {
        message.push_str(SKIPPED_LOST);
    }
    failure(FailureKind::Crash, message)
}

/// `#[CasesFrom]` の関数の呼び出しが、上限時間 `limit` を超えたので、ワーカーを止めた(データの準備の失敗)。
pub(crate) fn provider_timeout_failure(limit: Duration) -> Failure {
    failure(
        FailureKind::Data,
        format!(
            "#[CasesFrom] の関数の呼び出しが、上限時間({})を超えたので、php ワーカーを止めました",
            seconds(limit)
        ),
    )
}

/// ワーカーを作り直した後の `#[CasesFrom]` の関数の呼び直しが、上限時間 `limit` を超えたので、ワーカーを
/// 止めた(残りの組のデータの準備の失敗)。
pub(crate) fn recall_timeout_failure(limit: Duration) -> Failure {
    failure(
        FailureKind::Data,
        format!(
            "ワーカーを作り直した後の #[CasesFrom] の関数の呼び直しが、上限時間({})を超えたので、php ワーカーを止めました",
            seconds(limit)
        ),
    )
}

/// 作り直したワーカーで `#[CasesFrom]` の関数を呼び直している間に、ワーカーが終わった。
fn recall_failure(status: Option<ExitStatus>) -> Failure {
    failure(
        FailureKind::Data,
        format!(
            "ワーカーを作り直した後に #[CasesFrom] の関数を呼び直している間に、php ワーカーが終わりました({})",
            exit_status_text(status)
        ),
    )
}

/// テスト関数1つの進み具合。届いた返事が頼んだ内容と合うかを確かめ(合わない返事をそのまま数えると、
/// 別のテストの結果として報告したり、集計が対象の件数と合わなくなったりする)、ワーカーが終わったときに
/// どの組の結果が失われたかを決める。ワーカーを作り直しても引き継ぐ。
#[derive(Debug)]
struct Progress {
    source: Source,
    /// まだ結果の無い組の位置。結果が届く順。組の無いテストと、組が分かる前の `#[CasesFrom]` の
    /// テストは、`None` の1つ。
    pending: VecDeque<Option<usize>>,
    phase: Phase,
    /// 直前に終わったワーカーが、指示を受け取る前に終わっていたか。
    retried: bool,
    /// 最後に結果が届いた組。
    last: Option<usize>,
}

/// ワーカーが終わったときに、テスト関数をどう続けるか。
#[derive(Debug, PartialEq, Eq)]
enum AfterEnd {
    /// 指示を受け取る前に終わった。何も失われていないので、新しいワーカーで同じ指示をやり直す。
    Retry,
    /// やり直した先でも、指示を受け取る前に終わった。続けられない。
    GiveUp,
    /// 失われた結果。残りの組があれば、新しいワーカーで続ける。
    Lost(Vec<Lost>),
}

#[derive(Debug)]
enum Source {
    None,
    Listed {
        labels: Arc<[String]>,
    },
    /// `#[CasesFrom]`。`labels` は、組が分かった後だけある。
    From {
        function: String,
        labels: Option<Vec<Vec<u8>>>,
    },
}

/// 今のワーカーが、テスト関数のどこを実行しているか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// 指示を送った後、まだ何も届いていない(`#[CasesFrom]` では、関数を呼んでいる)。
    Requested,
    /// 作り直したワーカーが、`#[CasesFrom]` の関数を呼び直している。
    Recalling,
    /// 組の一覧か、組の結果が届いた後(次の組を実行している間、使わなかった組の値を捨てている間)。
    Between,
}

/// ワーカーが終わって失われた結果。
#[derive(Debug, PartialEq, Eq)]
enum Lost {
    /// その組(組の無いテストでは `None`)は、異常終了(本体が止めたなら、タイムアウト)。
    Crash(Option<usize>),
    /// `#[CasesFrom]` の関数を呼んでいる間、または組の一覧を知らせる前に終わった。組の無いテストの
    /// 異常終了(本体が止めたなら、データの準備の失敗)。
    Provider,
    /// `#[CasesFrom]` の関数の呼び直しの途中で終わったので、その組は、データの準備の失敗。
    Data(usize),
}

impl Progress {
    fn new(cases: &CasesRequest) -> Progress {
        let (source, pending, phase) = match cases {
            // `Pick` は `ptest mutate` の子だけに送るもので、ここには来ない
            CasesRequest::None | CasesRequest::Pick { .. } => {
                (Source::None, VecDeque::from([None]), Phase::Requested)
            }
            CasesRequest::Listed { labels, selected } => (
                Source::Listed {
                    labels: labels.clone(),
                },
                selected.iter().copied().map(Some).collect(),
                Phase::Requested,
            ),
            CasesRequest::From(function) => (
                Source::From {
                    function: function.clone(),
                    labels: None,
                },
                VecDeque::from([None]),
                Phase::Requested,
            ),
            CasesRequest::Again {
                function,
                labels,
                remaining,
            } => (
                Source::From {
                    function: function.clone(),
                    labels: Some(labels.clone()),
                },
                remaining.iter().copied().map(Some).collect(),
                Phase::Recalling,
            ),
        };
        Progress {
            source,
            pending,
            phase,
            retried: false,
            last: None,
        }
    }

    /// まだ結果の無い組を実行させる指示。
    fn request(&self, base: &TestRequest) -> TestRequest {
        let positions = || self.pending.iter().flatten().copied().collect();
        let cases = match &self.source {
            Source::None => CasesRequest::None,
            Source::Listed { labels } => CasesRequest::Listed {
                labels: labels.clone(),
                selected: positions(),
            },
            Source::From {
                function,
                labels: None,
            } => CasesRequest::From(function.clone()),
            Source::From {
                function,
                labels: Some(labels),
            } => CasesRequest::Again {
                function: function.clone(),
                labels: labels.clone(),
                remaining: positions(),
            },
        };
        TestRequest {
            cases,
            ..base.clone()
        }
    }

    /// まだ結果の無い組があるか。
    fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// 組 `case` の `[キー]` の中身。組が分かる前は `None`。
    fn label(&self, case: usize) -> Option<String> {
        match &self.source {
            Source::None => None,
            Source::Listed { labels } => labels.get(case).cloned(),
            Source::From { labels, .. } => labels.as_ref()?.get(case).map(|l| bytes_text(l)),
        }
    }

    /// 実行中か、次に実行する組。
    fn current(&self) -> Option<usize> {
        self.pending.front().copied().flatten()
    }

    /// 組の一覧が届いた。初めて分かったときは true を返す(呼び直しで同じ組が分かったときは false)。
    fn cases(&mut self, labels: &[Vec<u8>]) -> Result<bool, String> {
        match (&mut self.source, self.phase) {
            (
                Source::From {
                    labels: known @ None,
                    ..
                },
                Phase::Requested,
            ) => {
                *known = Some(labels.to_vec());
                self.pending = (0..labels.len()).map(Some).collect();
                self.phase = Phase::Between;
                Ok(true)
            }
            (
                Source::From {
                    labels: Some(known),
                    ..
                },
                Phase::Recalling,
            ) if known == labels => {
                self.phase = Phase::Between;
                Ok(false)
            }
            (Source::None | Source::Listed { .. } | Source::From { .. }, _) => {
                Err("組の一覧が、来るはずのない場面で届きました".to_owned())
            }
        }
    }

    /// 組 `case` の結果が届いた。
    fn result(&mut self, case: Option<usize>) -> Result<(), String> {
        if self.pending.front() != Some(&case) {
            return Err(format!(
                "頼んだ内容と合わない結果が届きました(組: {case:?}、まだ結果の無い組: {:?})",
                self.pending
            ));
        }
        self.pending.pop_front();
        self.phase = Phase::Between;
        self.last = case;
        Ok(())
    }

    /// 最後に結果が届いた組。
    fn last_case(&self) -> Option<usize> {
        self.last
    }

    fn done(&self) -> Result<(), String> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "結果が揃わないまま、テストの終わりが届きました(まだ結果の無い組: {:?})",
                self.pending
            ))
        }
    }

    /// ワーカーが終わった。`received` は、最後の指示をワーカーが受け取ったことが、標準出力の区切りで
    /// 分かったか。受け取る前に終わったなら、何も失われていないので、同じ指示をやり直す(テストと
    /// テストの間で終わったワーカー)。2回続けてそうなったら、続けられない。それ以外は、失われた結果を
    /// 返し、残りの組を新しいワーカーで続けられるようにする。
    fn ended(&mut self, received: bool) -> AfterEnd {
        let waiting = matches!(self.phase, Phase::Requested | Phase::Recalling);
        if waiting && !received {
            let again = self.retried;
            self.retried = true;
            return if again {
                AfterEnd::GiveUp
            } else {
                AfterEnd::Retry
            };
        }
        self.retried = false;
        let lost = match (&self.source, self.phase) {
            // 呼び直しの途中で終わったら、もう呼び直さない
            (_, Phase::Recalling) => self.pending.drain(..).flatten().map(Lost::Data).collect(),
            // 関数を呼んでいる間、または組の一覧を知らせる前に終わったら、組の無いテストの異常終了
            (Source::From { labels: None, .. }, Phase::Requested) => {
                self.pending.clear();
                vec![Lost::Provider]
            }
            // それ以外は、まだ結果の無い次の組の異常終了。組の実行中(開始の区切りの後)と、組と組の
            // 間(組の値を作っている間、使わなかった組の値を捨てている間)を分けない
            (Source::None | Source::Listed { .. } | Source::From { .. }, _) => self
                .pending
                .pop_front()
                .map(Lost::Crash)
                .into_iter()
                .collect(),
        };
        self.restarted();
        AfterEnd::Lost(lost)
    }

    /// ワーカーを作り直す。残りの組を、新しいワーカーで続けられるようにする。
    fn restarted(&mut self) {
        self.phase = match self.source {
            Source::From {
                labels: Some(_), ..
            } => Phase::Recalling,
            Source::None | Source::Listed { .. } | Source::From { labels: None, .. } => {
                Phase::Requested
            }
        };
    }

    /// まだ結果の無い組を取り出す。
    fn take_pending(&mut self) -> Vec<Option<usize>> {
        self.pending.drain(..).collect()
    }

    /// 全ての組の結果が届いたか、失われた。
    fn finished(&self) -> bool {
        self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn listed(selected: &[usize]) -> CasesRequest {
        CasesRequest::Listed {
            labels: ["a".to_owned(), "b".to_owned(), "c".to_owned()].into(),
            selected: selected.to_vec(),
        }
    }

    fn from() -> CasesRequest {
        CasesRequest::From("provider".to_owned())
    }

    fn labels(count: usize) -> Vec<Vec<u8>> {
        (0..count).map(|i| i.to_string().into_bytes()).collect()
    }

    fn base() -> TestRequest {
        TestRequest {
            function: "T\\t".to_owned(),
            before_each: Vec::new(),
            throws: None,
            cases: CasesRequest::None,
        }
    }

    #[test]
    fn test_without_cases_has_exactly_one_result() {
        let mut once = Progress::new(&CasesRequest::None);
        assert!(once.result(None).is_ok());
        assert!(once.done().is_ok());

        let mut twice = Progress::new(&CasesRequest::None);
        assert!(twice.result(None).is_ok());
        assert!(twice.result(None).is_err());

        assert!(Progress::new(&CasesRequest::None).done().is_err());
        assert!(Progress::new(&CasesRequest::None).result(Some(0)).is_err());
        assert!(
            Progress::new(&CasesRequest::None)
                .cases(&labels(1))
                .is_err()
        );
    }

    #[test]
    fn listed_cases_have_one_result_per_selected_case_in_order() {
        let mut check = Progress::new(&listed(&[0, 2]));
        assert!(check.result(Some(0)).is_ok());
        assert!(check.result(Some(2)).is_ok());
        assert!(check.done().is_ok());

        let mut extra = Progress::new(&listed(&[0]));
        assert!(extra.result(Some(0)).is_ok());
        assert!(extra.result(Some(0)).is_err());

        assert!(Progress::new(&listed(&[0, 2])).result(Some(2)).is_err());
        assert!(Progress::new(&listed(&[0])).result(None).is_err());
        let mut missing = Progress::new(&listed(&[0, 2]));
        assert!(missing.result(Some(0)).is_ok());
        assert!(missing.done().is_err());
    }

    #[test]
    fn cases_from_results_follow_the_reported_cases_in_order() {
        let mut check = Progress::new(&from());
        assert_eq!(check.cases(&labels(2)), Ok(true));
        assert!(check.result(Some(0)).is_ok());
        assert!(check.result(Some(1)).is_ok());
        assert!(check.done().is_ok());

        let mut skipped = Progress::new(&from());
        assert_eq!(skipped.cases(&labels(2)), Ok(true));
        assert!(skipped.result(Some(1)).is_err());

        let mut again = Progress::new(&from());
        assert_eq!(again.cases(&labels(2)), Ok(true));
        assert!(again.cases(&labels(2)).is_err());

        let mut missing = Progress::new(&from());
        assert_eq!(missing.cases(&labels(2)), Ok(true));
        assert!(missing.result(Some(0)).is_ok());
        assert!(missing.done().is_err());
    }

    #[test]
    fn cases_from_that_failed_before_its_cases_were_known_has_one_result_without_a_case() {
        let mut failed = Progress::new(&from());
        assert!(failed.result(None).is_ok());
        assert!(failed.done().is_ok());

        let mut then_cases = Progress::new(&from());
        assert!(then_cases.result(None).is_ok());
        assert!(then_cases.cases(&labels(1)).is_err());

        assert!(Progress::new(&from()).result(Some(0)).is_err());
    }

    #[test]
    fn worker_that_ends_after_a_result_loses_the_next_case_and_the_rest_continue() {
        let mut progress = Progress::new(&listed(&[0, 1, 2]));
        assert!(progress.result(Some(0)).is_ok());

        let lost = progress.ended(true);

        assert_eq!(lost, AfterEnd::Lost(vec![Lost::Crash(Some(1))]));
        assert!(!progress.finished());
        assert_eq!(progress.request(&base()).cases, listed(&[2]));
        assert!(progress.result(Some(2)).is_ok());
        assert!(progress.done().is_ok());
    }

    #[test]
    fn worker_that_ends_during_a_test_without_cases_loses_that_test() {
        let mut progress = Progress::new(&CasesRequest::None);

        assert_eq!(
            progress.ended(true),
            AfterEnd::Lost(vec![Lost::Crash(None)])
        );
        assert!(progress.finished());
    }

    #[test]
    fn worker_that_ends_before_the_first_result_loses_the_first_case() {
        let mut progress = Progress::new(&listed(&[0, 2]));

        assert_eq!(
            progress.ended(true),
            AfterEnd::Lost(vec![Lost::Crash(Some(0))])
        );
        assert_eq!(progress.request(&base()).cases, listed(&[2]));
    }

    #[test]
    fn worker_that_ends_after_the_last_result_loses_nothing() {
        let mut progress = Progress::new(&listed(&[0]));
        assert!(progress.result(Some(0)).is_ok());

        assert_eq!(progress.ended(true), AfterEnd::Lost(Vec::new()));
        assert!(progress.finished());
    }

    #[test]
    fn worker_that_ends_in_the_cases_from_function_loses_the_test_without_a_key_only() {
        let mut progress = Progress::new(&from());

        assert_eq!(progress.ended(true), AfterEnd::Lost(vec![Lost::Provider]));
        assert!(progress.finished());
    }

    #[test]
    fn worker_that_ends_in_a_case_of_cases_from_continues_with_the_function_called_again() {
        let mut progress = Progress::new(&from());
        assert_eq!(progress.cases(&labels(3)), Ok(true));
        assert!(progress.result(Some(0)).is_ok());

        assert_eq!(
            progress.ended(true),
            AfterEnd::Lost(vec![Lost::Crash(Some(1))])
        );

        assert_eq!(
            progress.request(&base()).cases,
            CasesRequest::Again {
                function: "provider".to_owned(),
                labels: labels(3),
                remaining: vec![2],
            }
        );
        assert!(progress.cases(&labels(2)).is_err(), "違う組で続けた");
        assert_eq!(progress.cases(&labels(3)), Ok(false));
        assert!(progress.result(Some(2)).is_ok());
        assert!(progress.done().is_ok());
    }

    #[test]
    fn worker_that_ends_while_calling_the_function_again_loses_the_remaining_cases_as_data() {
        let mut progress = Progress::new(&from());
        assert_eq!(progress.cases(&labels(3)), Ok(true));
        assert_eq!(
            progress.ended(true),
            AfterEnd::Lost(vec![Lost::Crash(Some(0))])
        );

        let lost = progress.ended(true);

        assert_eq!(lost, AfterEnd::Lost(vec![Lost::Data(1), Lost::Data(2)]));
        assert!(progress.finished());
    }

    #[test]
    fn worker_that_ends_before_receiving_the_instruction_loses_nothing_and_it_is_sent_again() {
        for cases in [CasesRequest::None, listed(&[0, 2]), from()] {
            let mut progress = Progress::new(&cases);
            let request = progress.request(&base());

            assert_eq!(progress.ended(false), AfterEnd::Retry, "{cases:?}");
            assert!(!progress.finished());
            assert_eq!(progress.request(&base()), request, "{cases:?}");
        }
    }

    #[test]
    fn worker_that_ends_twice_in_a_row_before_receiving_the_instruction_cannot_go_on() {
        let mut progress = Progress::new(&listed(&[0, 2]));
        assert_eq!(progress.ended(false), AfterEnd::Retry);

        assert_eq!(progress.ended(false), AfterEnd::GiveUp);
    }

    #[test]
    fn worker_that_ends_before_receiving_the_instruction_again_after_a_lost_case_is_retried_once_more()
     {
        let mut progress = Progress::new(&listed(&[0, 1, 2]));
        assert_eq!(progress.ended(false), AfterEnd::Retry);
        assert_eq!(
            progress.ended(true),
            AfterEnd::Lost(vec![Lost::Crash(Some(0))])
        );

        assert_eq!(progress.ended(false), AfterEnd::Retry);
        assert!(progress.result(Some(1)).is_ok());
        assert_eq!(
            progress.ended(false),
            AfterEnd::Lost(vec![Lost::Crash(Some(2))])
        );
    }

    #[test]
    fn worker_that_ends_before_receiving_the_call_of_the_function_again_is_retried() {
        let mut progress = Progress::new(&from());
        assert_eq!(progress.cases(&labels(3)), Ok(true));
        assert_eq!(
            progress.ended(true),
            AfterEnd::Lost(vec![Lost::Crash(Some(0))])
        );

        assert_eq!(progress.ended(false), AfterEnd::Retry);
        assert_eq!(
            progress.ended(true),
            AfterEnd::Lost(vec![Lost::Data(1), Lost::Data(2)])
        );
    }

    #[test]
    fn worker_started_again_after_a_result_whose_output_did_not_end_continues_with_the_rest() {
        let mut listed_cases = Progress::new(&listed(&[0, 1, 2]));
        assert!(listed_cases.result(Some(0)).is_ok());
        listed_cases.restarted();
        assert_eq!(listed_cases.request(&base()).cases, listed(&[1, 2]));

        let mut from_cases = Progress::new(&from());
        assert_eq!(from_cases.cases(&labels(2)), Ok(true));
        assert!(from_cases.result(Some(0)).is_ok());
        from_cases.restarted();
        assert_eq!(
            from_cases.request(&base()).cases,
            CasesRequest::Again {
                function: "provider".to_owned(),
                labels: labels(2),
                remaining: vec![1],
            }
        );
        assert_eq!(from_cases.cases(&labels(2)), Ok(false));
        assert!(from_cases.result(Some(1)).is_ok());
        assert!(from_cases.done().is_ok());
    }

    #[test]
    fn remaining_cases_failed_by_the_worker_after_calling_the_function_again_are_accepted() {
        // 呼び直した結果のキーが違うと、ワーカーは組の一覧を返さずに、残りの組を失敗にする
        let mut progress = Progress::new(&CasesRequest::Again {
            function: "provider".to_owned(),
            labels: labels(3),
            remaining: vec![1, 2],
        });

        assert!(progress.result(Some(1)).is_ok());
        assert!(progress.result(Some(2)).is_ok());
        assert!(progress.done().is_ok());
    }

    #[test]
    fn exit_status_is_described_by_its_code_or_its_signal() {
        assert_eq!(
            exit_status_text(Some(ExitStatus::from_raw(3 << 8))),
            "終了コード 3"
        );
        assert_eq!(
            exit_status_text(Some(ExitStatus::from_raw(9))),
            "シグナル 9 で終了"
        );
        assert!(exit_status_text(None).contains("止めました"));
    }

    /// `dir` に、テスト関数 `t`(`dir` にファイル `{name}.started` を書き、30 秒眠ってから成功する)を
    /// 持つテストファイル `name` を書き、その実行の内容を返す。
    fn sleeping_job(dir: &Path, name: &str) -> FileJob {
        let file = dir.join(format!("{name}.php"));
        std::fs::write(
            &file,
            format!(
                "<?php\nnamespace {name};\nuse Ptest\\Test;\n#[Test] function t(): void {{ file_put_contents(__DIR__ . '/{name}.started', ''); sleep(30); }}\n"
            ),
        )
        .expect("ファイルを書ける");
        FileJob {
            file,
            tests: vec![JobTest::Run(TestRequest {
                function: format!("{name}\\t"),
                ..base()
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
            },
            bootstrap: None,
            fail_on_warning: true,
            workers: NonZeroUsize::new(workers).expect("1 以上"),
            spin: Spin::Auto,
            timeout: Duration::from_secs(60),
            fail_fast: false,
            files_done: false,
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
        let jobs = vec![sleeping_job(dir.path(), "A"), sleeping_job(dir.path(), "B")];

        let started = Instant::now();
        let ran = run_until_spawning(
            &config_in(dir.path(), 2, "php"),
            jobs,
            &mut |_| Flow::Continue,
            &|_| false,
        );

        assert!(stopped_for_a_thread(&ran), "{ran:?}");
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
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
        let jobs = vec![sleeping_job(dir.path(), "A"), sleeping_job(dir.path(), "B")];
        // ワーカー 1 がテスト A を実行している途中で、ワーカー 2 のスレッドを作れなかったことにする。
        // php の起動を待つだけでは、ワーカー 1 はまだ接続を待っていて、実行中のテストを止める処理を
        // 通らない。ここで panic すると、ワーカー 1 がテストを眠り終えるまで終わらないので、待ちきれ
        // なくてもスレッドを作れなかったことにし、後で失敗にする
        let marker = dir.path().join("A.started");
        let running = Cell::new(false);
        let may_spawn = |number: usize| {
            if number == 1 {
                return true;
            }
            for _ in 0..1000 {
                if marker.exists() {
                    running.set(true);
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };

        let started = Instant::now();
        let ran = run_until_spawning(
            &config_in(dir.path(), 2, php.to_str().expect("UTF-8")),
            jobs,
            &mut |_| Flow::Continue,
            &may_spawn,
        );

        assert!(running.get(), "ワーカー 1 がテスト A を始めない");
        assert!(stopped_for_a_thread(&ran), "{ran:?}");
        assert_eq!(ran.as_ref().err().map(|s| s.worker), Some(2));
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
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
}
