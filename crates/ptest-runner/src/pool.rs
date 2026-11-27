//! 複数の php ワーカーを起動し、テストファイルを配って、結果を集める。
//!
//! ファイルは1つずつ、手の空いたワーカーに配る。1つのファイルのテストは、同じワーカーで書いた順に
//! 実行する。ワーカーごとのスレッドが、今どのファイルのどのテスト(どの組)を実行しているかを持ち、
//! 結果は届いた時点で呼び出し側に渡す。どれかのワーカーが続けられなくなったら、全てのワーカーを止める。

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};

use crate::protocol::{CaseResult, CasesRequest, Command, Notice, Reply, TestRequest};
use crate::worker::{Stopper, Worker, WorkerConfig, WorkerError};

/// 実行の設定。
#[derive(Clone)]
pub struct PoolConfig {
    pub worker: WorkerConfig,
    /// 準備ファイルの絶対パス。
    pub bootstrap: Option<PathBuf>,
    pub fail_on_warning: bool,
    /// 起動するワーカーの数の上限。配るファイルの数を超えては起動しない。
    pub workers: NonZeroUsize,
}

/// 1つのテストファイルで実行するもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileJob {
    /// ワーカーが読み込む絶対パス。
    pub file: PathBuf,
    /// 実行するテスト関数。書いた順。
    pub tests: Vec<TestRequest>,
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
    /// `#[CasesFrom]` のテストの組が分かった。
    Cases {
        file: usize,
        test: usize,
        labels: Vec<Vec<u8>>,
    },
    /// テスト1件の結果。`worker` は実行したワーカーの `PTEST_WORKER` の値。
    Result {
        worker: usize,
        file: usize,
        test: usize,
        result: CaseResult,
    },
    /// deprecation か、失敗にしなかった warning と notice。`running` は、そのとき実行していたテスト。
    Notice {
        worker: usize,
        running: Option<Running>,
        notice: Notice,
    },
}

/// 実行を続けられなくなった。
#[derive(Debug)]
pub struct Stopped {
    /// 続けられなくなったワーカーの `PTEST_WORKER` の値。
    pub worker: usize,
    /// そのとき実行していたテスト。
    pub running: Option<Running>,
    pub reason: StopReason,
    /// そのワーカーが最後に標準出力と標準エラー出力に出した内容。
    pub output: Vec<u8>,
}

#[derive(Debug)]
pub enum StopReason {
    /// ワーカーを起動できなかった、またはワーカーが返事をしないまま終わった。
    Worker(WorkerError),
    /// 準備ファイルの読み込みで例外が投げられた。
    BootstrapFailed(Vec<u8>),
    /// テストファイルの読み込みで例外が投げられた。`file` は `FileJob` の位置。
    LoadFailed { file: usize, message: Vec<u8> },
    /// 本体が渡した内容が、ワーカーが読み込んだものと合わない。
    Mismatch(Vec<u8>),
    /// ワーカーが、その場面で来るはずのない返事をした。
    Unexpected(String),
}

enum Message {
    Started(Stopper),
    Event(Event),
    Failed(Stopped),
}

/// 全てのファイルを実行し、起動したワーカーの数を返す。`on_event` には、起きた順に渡す。
pub fn run(
    config: &PoolConfig,
    jobs: Vec<FileJob>,
    on_event: &mut dyn FnMut(Event),
) -> Result<usize, Stopped> {
    let count = config.workers.get().min(jobs.len());
    if count == 0 {
        return Ok(0);
    }
    let queue = Mutex::new(jobs.into_iter().enumerate().collect::<VecDeque<_>>());
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for number in 1..=count {
            let sender = sender.clone();
            let (queue, stop) = (&queue, &stop);
            scope.spawn(move || {
                let mut driver = Driver {
                    number,
                    sender,
                    stop,
                };
                if let Err(stopped) = driver.drive(config, queue) {
                    let _ignored = driver.sender.send(Message::Failed(stopped));
                }
            });
        }
        drop(sender);
        let mut stoppers = Vec::new();
        let mut first = None;
        // 全てのワーカーのスレッドが終わると、受け取りも終わる
        for message in receiver {
            match message {
                Message::Started(stopper) => {
                    if first.is_some() {
                        stopper.stop();
                    }
                    stoppers.push(stopper);
                }
                Message::Event(event) => {
                    if first.is_none() {
                        on_event(event);
                    }
                }
                Message::Failed(stopped) => {
                    if first.is_none() {
                        first = Some(stopped);
                        stop.store(true, Ordering::SeqCst);
                        for stopper in &stoppers {
                            stopper.stop();
                        }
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

/// ワーカー1つを動かすスレッドの状態。
struct Driver<'a> {
    number: usize,
    sender: mpsc::Sender<Message>,
    stop: &'a AtomicBool,
}

impl Driver<'_> {
    fn stopped(&self, running: Option<Running>, reason: StopReason) -> Stopped {
        Stopped {
            worker: self.number,
            running,
            reason,
            output: Vec::new(),
        }
    }

    fn event(&self, event: Event) {
        let _ignored = self.sender.send(Message::Event(event));
    }

    /// 次の返事を待つ。deprecation と warning は、実行中のテストと一緒に呼び出し側に渡す。
    fn receive(&self, worker: &mut Worker, running: Option<Running>) -> Result<Reply, Stopped> {
        loop {
            match worker.receive() {
                Ok(Reply::Notice(notice)) => self.event(Event::Notice {
                    worker: self.number,
                    running,
                    notice,
                }),
                Ok(reply) => return Ok(reply),
                Err(error) => return Err(self.stopped(running, StopReason::Worker(error))),
            }
        }
    }

    fn send(
        &self,
        worker: &mut Worker,
        command: &Command,
        running: Option<Running>,
    ) -> Result<(), Stopped> {
        worker
            .send(command)
            .map_err(|error| self.stopped(running, StopReason::Worker(error)))
    }

    fn unexpected(&self, running: Option<Running>, reply: &Reply) -> Stopped {
        self.stopped(running, StopReason::Unexpected(format!("{reply:?}")))
    }

    fn drive(
        &mut self,
        config: &PoolConfig,
        queue: &Mutex<VecDeque<(usize, FileJob)>>,
    ) -> Result<(), Stopped> {
        let mut worker = Worker::start(&config.worker, self.number)
            .map_err(|error| self.stopped(None, StopReason::Worker(error)))?;
        if let Ok(stopper) = worker.stopper() {
            let _ignored = self.sender.send(Message::Started(stopper));
        }
        match self.serve(config, queue, &mut worker) {
            Ok(true) => worker
                .quit()
                .map_err(|error| self.stopped(None, StopReason::Worker(error))),
            Ok(false) => Ok(()),
            Err(mut stopped) => {
                stopped.output = worker.last_output();
                Err(stopped)
            }
        }
    }

    /// 準備ファイルを読み込ませ、配られたファイルを順に実行させる。全てのファイルを終えたら true、
    /// 止めるよう言われたら false を返す。
    fn serve(
        &mut self,
        config: &PoolConfig,
        queue: &Mutex<VecDeque<(usize, FileJob)>>,
        worker: &mut Worker,
    ) -> Result<bool, Stopped> {
        let init = Command::Init {
            bootstrap: config.bootstrap.clone(),
            fail_on_warning: config.fail_on_warning,
        };
        self.send(worker, &init, None)?;
        match self.receive(worker, None)? {
            Reply::Ready => {}
            Reply::LoadFailed { message } => {
                return Err(self.stopped(None, StopReason::BootstrapFailed(message)));
            }
            reply @ (Reply::Hello { .. }
            | Reply::Loaded
            | Reply::Cases { .. }
            | Reply::Result(_)
            | Reply::Done
            | Reply::Mismatch { .. }
            | Reply::Notice(_)) => return Err(self.unexpected(None, &reply)),
        }
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return Ok(false);
            }
            let next = queue.lock().ok().and_then(|mut q| q.pop_front());
            let Some((index, job)) = next else {
                break;
            };
            self.send(worker, &Command::Load(job.file.clone()), None)?;
            match self.receive(worker, None)? {
                Reply::Loaded => {}
                Reply::LoadFailed { message } => {
                    return Err(self.stopped(
                        None,
                        StopReason::LoadFailed {
                            file: index,
                            message,
                        },
                    ));
                }
                reply @ (Reply::Hello { .. }
                | Reply::Ready
                | Reply::Cases { .. }
                | Reply::Result(_)
                | Reply::Done
                | Reply::Mismatch { .. }
                | Reply::Notice(_)) => return Err(self.unexpected(None, &reply)),
            }
            for (test, request) in job.tests.iter().enumerate() {
                if self.stop.load(Ordering::SeqCst) {
                    return Ok(false);
                }
                self.run_test(worker, index, test, request)?;
            }
        }
        Ok(true)
    }

    /// テスト関数1つを実行させ、結果を呼び出し側に渡す。
    fn run_test(
        &self,
        worker: &mut Worker,
        file: usize,
        test: usize,
        request: &TestRequest,
    ) -> Result<(), Stopped> {
        // 組の位置: `#[Cases]` では本体が選んだ組の順、`#[CasesFrom]` では組が分かった後の順
        let mut order: Vec<usize> = match &request.cases {
            CasesRequest::None | CasesRequest::From(_) => Vec::new(),
            CasesRequest::Listed { selected, .. } => selected.clone(),
        };
        let mut received = 0;
        let mut running = Running {
            file,
            test,
            case: order.first().copied(),
        };
        self.send(worker, &Command::Run(request.clone()), Some(running))?;
        loop {
            match self.receive(worker, Some(running))? {
                Reply::Cases { labels } => {
                    order = (0..labels.len()).collect();
                    running.case = order.first().copied();
                    self.event(Event::Cases { file, test, labels });
                }
                Reply::Result(result) => {
                    received += 1;
                    running.case = order.get(received).copied();
                    self.event(Event::Result {
                        worker: self.number,
                        file,
                        test,
                        result,
                    });
                }
                Reply::Done => return Ok(()),
                Reply::Mismatch { message } => {
                    return Err(self.stopped(Some(running), StopReason::Mismatch(message)));
                }
                reply @ (Reply::Hello { .. }
                | Reply::Ready
                | Reply::Loaded
                | Reply::LoadFailed { .. }
                | Reply::Notice(_)) => return Err(self.unexpected(Some(running), &reply)),
            }
        }
    }
}
