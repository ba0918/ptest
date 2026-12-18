//! 循環参照の回収を待つ結果と、その結果に続くファイル完了通知。
use std::time::{Duration, Instant};

use super::{
    Driver, Event, Live, PoolConfig, Replacement, Running, StopReason, Stopped, crash_failure,
    seconds, unreadable_failure,
};
use crate::failure::simple_failure;
use crate::protocol::{CaseResult, Command, Failure, FailureKind, Reply};
use crate::worker::WorkerError;

impl Driver<'_> {
    /// テスト1件の結果を呼び出し側に渡す。回収を省いたままの結果は、次の指示を送るまで持っておく。
    /// `elapsed` は、本体が測ったそのテストの時間([`Event::Result`])。
    pub(super) fn result(&self, file: usize, test: usize, result: CaseResult, elapsed: Duration) {
        self.release();
        if result.deferred {
            self.noticed(&result);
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
    pub(super) fn attach(&self, config: &PoolConfig, failures: Vec<Failure>) {
        let held = self.held.borrow_mut().take();
        match held {
            Some((file, test, mut result, elapsed)) => {
                result.failures.extend(failures);
                self.deliver(file, test, result, elapsed);
            }
            None => {
                for failure in failures {
                    let line = format!(
                        "ptest: a destructor from a previous test failed outside a test in PHP worker {}. No test result includes this failure: {}\n",
                        self.number,
                        String::from_utf8_lossy(&failure.message)
                    );
                    config.worker.output.write(self.number, line.as_bytes());
                }
            }
        }
    }

    /// 保留していた結果を、同じファイルの完了通知より先に渡す。
    fn deliver(&self, file: usize, test: usize, result: CaseResult, elapsed: Duration) {
        self.event(Event::Result {
            worker: self.number,
            file,
            test,
            result,
            elapsed,
        });
        self.tell_done();
    }

    /// 持っておいた結果があれば、そのまま渡す。
    pub(super) fn release(&self) {
        let held = self.held.borrow_mut().take();
        if let Some((file, test, result, elapsed)) = held {
            self.deliver(file, test, result, elapsed);
        }
    }

    /// ファイル `file` の全てのテストを終えた。持っておいた結果があれば、それを渡した後に知らせる。
    pub(super) fn file_done(&self, file: usize) {
        if !self.files_done {
            return;
        }
        self.done.borrow_mut().push(file);
        if self.held.borrow().is_none() {
            self.tell_done();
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
    pub(super) fn collect(&self, live: &mut Option<Live>) -> Result<(), Stopped> {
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
                    let restart = collected.restart;
                    merge_collection(&mut result, collected);
                    if restart && let Some(ended) = live.take() {
                        ended.worker.retire();
                    }
                }
                Ok(Reply::CoverageUnavailable { message }) => {
                    return Err(self.stopped(running, StopReason::Coverage(message)));
                }
                Ok(Reply::Process(problem)) => {
                    return Err(self.stopped(running, StopReason::Process(problem)));
                }
                Ok(reply) => {
                    result.failures.push(simple_failure(
                        FailureKind::Crash,
                        format!(
                            "Unexpected PHP worker reply to deferred cycle collection: {reply:?}"
                        ),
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
                    result.failures.push(simple_failure(
                        FailureKind::Timeout,
                        format!(
                            "Stopped the PHP worker because deferred cycle collection exceeded the time limit ({})",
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
                    result.failures.push(simple_failure(
                        FailureKind::Crash,
                        format!(
                            "Cannot run deferred cycle collection in the PHP worker: {error:?}"
                        ),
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
        self.deliver(file, test, result, elapsed);
        Ok(())
    }
}

fn merge_collection(result: &mut CaseResult, collected: CaseResult) {
    result.failures.extend(collected.failures);
    result.output.extend(collected.output);
    // 配るファイルが無くなったときの回収で通った行と実行した mutant の演算子は、その回収を
    // 待っていたテストに入れる
    result.hits.extend(collected.hits);
    // その回収で決まった、前に始まった分岐の側も(回収を待っていたテストの側を含む)
    result.late.extend(collected.late);
    if let Some(operators) = collected.operators {
        result
            .operators
            .get_or_insert_with(Vec::new)
            .extend(operators);
    }
}
