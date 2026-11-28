//! 複数の php ワーカーを起動し、テストファイルを配って、結果を集める。
//!
//! ファイルは1つずつ、手の空いたワーカーに配る。1つのファイルのテストは、同じワーカーで書いた順に
//! 実行する。ワーカーごとのスレッドが、今どのファイルのどのテスト(どの組)を実行しているかを持ち、
//! 結果は届いた時点で呼び出し側に渡す。どれかのワーカーが続けられなくなったら、全てのワーカーを止める。

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use crate::protocol::{CaseResult, CasesRequest, Command, Notice, Reply, TestRequest};
use crate::worker::{Listener, Stopper, Worker, WorkerConfig, WorkerError};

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
    // 全てのワーカーが接続するか起動に失敗すると、どのスレッドも手放しているので、閉じる
    let listener = Arc::new(Listener::new().map_err(|error| Stopped {
        worker: 1,
        running: None,
        reason: StopReason::Worker(WorkerError::Io(error)),
        output: Vec::new(),
    })?);
    let queue = Mutex::new(jobs.into_iter().enumerate().collect::<VecDeque<_>>());
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for number in 1..=count {
            let sender = sender.clone();
            let listener = Arc::clone(&listener);
            let (queue, stop) = (&queue, &stop);
            scope.spawn(move || {
                let mut driver = Driver {
                    number,
                    sender,
                    stop,
                };
                if let Err(stopped) = driver.drive(config, listener, queue) {
                    let _ignored = driver.sender.send(Message::Failed(stopped));
                }
            });
        }
        drop(listener);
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
        listener: Arc<Listener>,
        queue: &Mutex<VecDeque<(usize, FileJob)>>,
    ) -> Result<(), Stopped> {
        let started = Worker::start_on(&listener, &config.worker, self.number, &|| {
            self.stop.load(Ordering::SeqCst)
        });
        // テストを実行する間は、待つソケットを開いたままにしない
        drop(listener);
        let mut worker = started.map_err(|error| self.stopped(None, StopReason::Worker(error)))?;
        if let Ok(stopper) = worker.stopper() {
            let _ignored = self.sender.send(Message::Started(stopper));
        }
        match self.serve(config, queue, &mut worker) {
            Ok(true) => worker
                .quit_unless(&|| self.stop.load(Ordering::SeqCst))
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
        let mut check = ReplyCheck::new(&request.cases);
        let mut running = Running {
            file,
            test,
            case: order.first().copied(),
        };
        self.send(worker, &Command::Run(request.clone()), Some(running))?;
        let mismatch =
            |running, reason: String| self.stopped(Some(running), StopReason::Unexpected(reason));
        loop {
            match self.receive(worker, Some(running))? {
                Reply::Cases { labels } => {
                    check
                        .cases(labels.len())
                        .map_err(|reason| mismatch(running, reason))?;
                    order = (0..labels.len()).collect();
                    running.case = order.first().copied();
                    self.event(Event::Cases { file, test, labels });
                }
                Reply::Result(result) => {
                    check
                        .result(result.case)
                        .map_err(|reason| mismatch(running, reason))?;
                    received += 1;
                    running.case = order.get(received).copied();
                    self.event(Event::Result {
                        worker: self.number,
                        file,
                        test,
                        result,
                    });
                }
                Reply::Done => {
                    check.done().map_err(|reason| mismatch(running, reason))?;
                    return Ok(());
                }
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

/// テスト関数1つへの返事が、頼んだ内容と合うかを確かめる。合わない返事(同じテストの結果が2回届く
/// など)をそのまま数えると、別のテストの結果として報告したり、集計が対象の件数と合わなくなったりする。
#[derive(Debug)]
struct ReplyCheck {
    expected: Expected,
    /// 届いた結果の数。
    received: usize,
}

#[derive(Debug)]
enum Expected {
    /// 組の無いテスト: `case` の無い結果がちょうど1件。
    Single,
    /// `#[Cases]`: 本体が選んだ組の位置の順に1件ずつ。
    Listed(Vec<usize>),
    /// `#[CasesFrom]` で組が分かる前: 組の一覧か、組が分かる前の失敗の結果1件。
    FromUnknown,
    /// `#[CasesFrom]` で組が分かった後: 組ごとに1件ずつ。要素は、その組の結果が届いたか。
    FromKnown(Vec<bool>),
}

impl ReplyCheck {
    fn new(cases: &CasesRequest) -> ReplyCheck {
        let expected = match cases {
            CasesRequest::None => Expected::Single,
            CasesRequest::Listed { selected, .. } => Expected::Listed(selected.clone()),
            CasesRequest::From(_) => Expected::FromUnknown,
        };
        ReplyCheck {
            expected,
            received: 0,
        }
    }

    fn cases(&mut self, count: usize) -> Result<(), String> {
        match self.expected {
            Expected::FromUnknown if self.received == 0 => {
                self.expected = Expected::FromKnown(vec![false; count]);
                Ok(())
            }
            Expected::Single
            | Expected::Listed(_)
            | Expected::FromUnknown
            | Expected::FromKnown(_) => {
                Err("組の一覧が、来るはずのない場面で届きました".to_owned())
            }
        }
    }

    fn result(&mut self, case: Option<usize>) -> Result<(), String> {
        let fits = match (&mut self.expected, case) {
            (Expected::Single | Expected::FromUnknown, None) => self.received == 0,
            (Expected::Listed(selected), Some(case)) => selected.get(self.received) == Some(&case),
            (Expected::FromKnown(seen), Some(case)) => match seen.get_mut(case) {
                Some(seen @ false) => {
                    *seen = true;
                    true
                }
                Some(true) | None => false,
            },
            (Expected::Single | Expected::FromUnknown, Some(_))
            | (Expected::Listed(_) | Expected::FromKnown(_), None) => false,
        };
        if !fits {
            return Err(format!(
                "頼んだ内容と合わない結果が届きました(組: {case:?}、それまでに届いた結果: {} 件)",
                self.received
            ));
        }
        self.received += 1;
        Ok(())
    }

    fn done(&self) -> Result<(), String> {
        let complete = match &self.expected {
            Expected::Single | Expected::FromUnknown => self.received == 1,
            Expected::Listed(selected) => self.received == selected.len(),
            Expected::FromKnown(seen) => seen.iter().all(|&s| s),
        };
        if complete {
            Ok(())
        } else {
            Err(format!(
                "結果が揃わないまま、テストの終わりが届きました(届いた結果: {} 件)",
                self.received
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(selected: &[usize]) -> CasesRequest {
        CasesRequest::Listed {
            labels: vec!["a".to_owned(), "b".to_owned(), "c".to_owned()],
            selected: selected.to_vec(),
        }
    }

    fn from() -> CasesRequest {
        CasesRequest::From("provider".to_owned())
    }

    #[test]
    fn test_without_cases_has_exactly_one_result() {
        let mut once = ReplyCheck::new(&CasesRequest::None);
        assert!(once.result(None).is_ok());
        assert!(once.done().is_ok());

        let mut twice = ReplyCheck::new(&CasesRequest::None);
        assert!(twice.result(None).is_ok());
        assert!(twice.result(None).is_err());

        assert!(ReplyCheck::new(&CasesRequest::None).done().is_err());
        assert!(
            ReplyCheck::new(&CasesRequest::None)
                .result(Some(0))
                .is_err()
        );
        assert!(ReplyCheck::new(&CasesRequest::None).cases(1).is_err());
    }

    #[test]
    fn listed_cases_have_one_result_per_selected_case_in_order() {
        let mut check = ReplyCheck::new(&listed(&[0, 2]));
        assert!(check.result(Some(0)).is_ok());
        assert!(check.result(Some(2)).is_ok());
        assert!(check.done().is_ok());

        let mut extra = ReplyCheck::new(&listed(&[0]));
        assert!(extra.result(Some(0)).is_ok());
        assert!(extra.result(Some(0)).is_err());

        assert!(ReplyCheck::new(&listed(&[0, 2])).result(Some(2)).is_err());
        assert!(ReplyCheck::new(&listed(&[0])).result(None).is_err());
        let mut missing = ReplyCheck::new(&listed(&[0, 2]));
        assert!(missing.result(Some(0)).is_ok());
        assert!(missing.done().is_err());
    }

    #[test]
    fn cases_from_results_are_within_the_reported_cases_without_duplicates() {
        let mut check = ReplyCheck::new(&from());
        assert!(check.cases(2).is_ok());
        assert!(check.result(Some(1)).is_ok());
        assert!(check.result(Some(0)).is_ok());
        assert!(check.done().is_ok());

        let mut duplicate = ReplyCheck::new(&from());
        assert!(duplicate.cases(2).is_ok());
        assert!(duplicate.result(Some(0)).is_ok());
        assert!(duplicate.result(Some(0)).is_err());

        let mut outside = ReplyCheck::new(&from());
        assert!(outside.cases(2).is_ok());
        assert!(outside.result(Some(2)).is_err());

        let mut again = ReplyCheck::new(&from());
        assert!(again.cases(2).is_ok());
        assert!(again.cases(2).is_err());

        let mut missing = ReplyCheck::new(&from());
        assert!(missing.cases(2).is_ok());
        assert!(missing.result(Some(0)).is_ok());
        assert!(missing.done().is_err());
    }

    #[test]
    fn cases_from_that_failed_before_its_cases_were_known_has_one_result_without_a_case() {
        let mut failed = ReplyCheck::new(&from());
        assert!(failed.result(None).is_ok());
        assert!(failed.done().is_ok());

        let mut then_cases = ReplyCheck::new(&from());
        assert!(then_cases.result(None).is_ok());
        assert!(then_cases.cases(1).is_err());

        let mut twice = ReplyCheck::new(&from());
        assert!(twice.result(None).is_ok());
        assert!(twice.result(None).is_err());

        assert!(ReplyCheck::new(&from()).result(Some(0)).is_err());
    }
}
