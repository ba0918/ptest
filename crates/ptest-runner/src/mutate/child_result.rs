//! fork した子から届いた結果と終了状態を、テスト単位の判定に変換する。
use crate::failure::{failed_result, simple_failure};
use crate::protocol::{CaseResult, Failure, FailureKind, ProcessProblem, Reply};
use crate::worker::{ChildEnd, ForkRun};
use std::time::Duration;

/// 子1つの実行から、最初のテストの結果を作る。最後のテストの後の、省いた回収の失敗と出力は足す。結果が
/// 届く前のタイムアウトと異常終了は、その失敗にする(時間は、fork を指示してから止めるまで)。
pub(super) fn first_result(ran: &ForkRun, limit: Duration) -> CaseResult {
    let mut result = None;
    for reply in &ran.replies {
        match reply {
            Reply::Result(found) if result.is_none() => result = Some(found.clone()),
            Reply::Collected(collected) => {
                if let Some(result) = result.as_mut() {
                    result.failures.extend(collected.failures.iter().cloned());
                    result.output.extend_from_slice(&collected.output);
                }
            }
            // `#[CasesFrom]` の関数が、ptest の仕組みを元どおりにできない状態を残した。子はこの後使わないので、
            // 実行を中止せずに、データの準備の失敗にする
            Reply::Unrecoverable { message } if result.is_none() => {
                result = Some(failed_result(
                    Failure {
                        kind: FailureKind::Data,
                        message: message.clone(),
                        place: None,
                        expected: None,
                        actual: None,
                        differences: None,
                        trace: None,
                        previous: Vec::new(),
                        previous_stopped: false,
                    },
                    Vec::new(),
                    ran.elapsed,
                ));
            }
            _ => {}
        }
    }
    match (&ran.end, result) {
        (ChildEnd::Done, Some(result)) => result,
        // 結果を返した後に止まった子(省いた回収の途中など)
        (ChildEnd::TimedOut { .. } | ChildEnd::Crashed { .. }, Some(result))
            if !result.failures.is_empty() =>
        {
            result
        }
        (ChildEnd::Done, None) => failed_result(
            simple_failure(
                FailureKind::Crash,
                "Test child process reported completion without a result".to_owned(),
            ),
            Vec::new(),
            ran.elapsed,
        ),
        (ChildEnd::TimedOut { output }, _) => failed_result(
            simple_failure(
                FailureKind::Timeout,
                format!(
                    "Stopped the test child process because the test exceeded the time limit ({})",
                    duration_text(limit)
                ),
            ),
            output.clone(),
            ran.elapsed,
        ),
        (
            ChildEnd::Crashed {
                exited,
                signal,
                output,
            },
            _,
        ) => {
            let status = exit_text(*exited, *signal);
            failed_result(
                simple_failure(
                    FailureKind::Crash,
                    format!("Test child process exited without a result ({status})"),
                ),
                output.clone(),
                ran.elapsed,
            )
        }
    }
}

/// 子の終了の状態の説明。
pub(super) fn exit_text(exited: Option<i64>, signal: Option<i64>) -> String {
    match (exited, signal) {
        (Some(code), _) => format!("exit code {code}"),
        (None, Some(signal)) => format!("terminated by signal {signal}"),
        (None, None) => "unknown exit status".to_owned(),
    }
}

/// 失敗したテストで終わった子([`read_batch`] が `UnitEnd::Failed` を返したもの)の、その失敗の種別(複数あれば
/// 最初のもの)。別のプロセスから記録が返ってこなかったテスト(子は、そのことを結果の前に知らせ、そのテストを
/// 失敗にして終わる)は、テストの失敗によらず異常終了とする(mutant がそのプロセスを止めたのかもしれない)。
/// そのほかに失敗が無かったかは、[`only_record_missing`] で分かる。
pub(super) fn failure_kind(ran: &ForkRun) -> FailureKind {
    for reply in &ran.replies {
        match reply {
            Reply::Process(ProcessProblem::Missing(_)) => return FailureKind::Crash,
            Reply::Result(result) | Reply::Collected(result) => {
                if let Some(failure) = result.failures.first() {
                    return failure.kind;
                }
            }
            Reply::Unrecoverable { .. } => return FailureKind::Data,
            _ => {}
        }
    }
    match ran.end {
        ChildEnd::TimedOut { .. } => FailureKind::Timeout,
        ChildEnd::Done | ChildEnd::Crashed { .. } => FailureKind::Crash,
    }
}

/// 失敗したテストで終わった子の、そのテストの失敗が、別のプロセスから記録が返ってこなかったことだけか。
pub(super) fn only_record_missing(ran: &ForkRun) -> bool {
    let missing = ran.replies.iter().any(
        |reply| matches!(reply, Reply::Process(ProcessProblem::Missing(found)) if found.passed),
    );
    // 記録が返ってこなかったことによる失敗は1件だけ。`passed` の後で結果に足した失敗(テストの外で受け止めた
    // デストラクタの失敗など)も、そのテストの失敗である
    let failed_besides = ran
        .replies
        .iter()
        .any(|reply| matches!(reply, Reply::Result(result) if result.failures.len() > 1));
    // テストの後の、省いた回収の失敗や異常終了は、そのテストの失敗である
    let failed_later = ran
        .replies
        .iter()
        .any(|reply| matches!(reply, Reply::Collected(result) if !result.failures.is_empty()));
    missing && !failed_besides && !failed_later && matches!(ran.end, ChildEnd::Done)
}

pub(super) fn duration_text(limit: Duration) -> String {
    if limit.subsec_millis() == 0 {
        format!("{}s", limit.as_secs())
    } else {
        format!("{:.3}s", limit.as_secs_f64())
    }
}

/// 子の終わり方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UnitEnd {
    /// 指示した全てのテストが成功した。
    Passed,
    /// `at` 番目のテストが失敗した(子が異常終了かタイムアウトで止まったときは、結果を返していない最初の
    /// テスト。全ての結果を返した後に止まったときは、最後のテスト。作り直しを求める結果を返した後に止まった
    /// ときは、その結果を返したテスト)。
    Failed { at: usize },
    /// `next` 番目より前のテストが成功し、その最後のテストの境界が作り直しを求めた。
    Restart { next: usize },
    /// `next` 番目より前のテストが成功し、本体の指示で、子が次のテストを始めずに終わった。
    Stopped { next: usize },
}

/// 子(`count` 件のテストを指示した)の返事を読む。終わり方と、成功したテストごとの、有効な mutant の演算子が
/// 実行された回数(子の中で失敗にしたテストのものは含めない)を返す。`told` は、子に終わりを指示したことが
/// あるか。テストの結果として扱えなければ、その説明。
pub(super) fn read_batch(
    ran: &ForkRun,
    count: usize,
    told: bool,
) -> Result<(UnitEnd, Vec<Option<u64>>), &'static str> {
    let mut executed = Vec::new();
    // 作り直しを求めた結果を返した(子は、次のテストを始めずに終わる)
    let mut restart = false;
    for reply in &ran.replies {
        match reply {
            Reply::Result(_) | Reply::Unrecoverable { .. } if executed.len() >= count => {
                return Err("returned more results than requested");
            }
            Reply::Result(result) => {
                if !result.failures.is_empty() {
                    let at = executed.len();
                    return Ok((UnitEnd::Failed { at }, executed));
                }
                executed.push(result.executed);
                if result.restart {
                    restart = true;
                    break;
                }
            }
            // `#[CasesFrom]` の関数が、続けられない状態を残した(データの準備の失敗)
            Reply::Unrecoverable { .. } => {
                let at = executed.len();
                return Ok((UnitEnd::Failed { at }, executed));
            }
            // 最後のテストの後の、省いた回収の失敗は、最後のテストの失敗にする
            Reply::Collected(result) if !result.failures.is_empty() => {
                let at = executed.len().saturating_sub(1);
                executed.truncate(at);
                return Ok((UnitEnd::Failed { at }, executed));
            }
            _ => {}
        }
    }
    match ran.end {
        ChildEnd::Done if executed.len() == count => Ok((UnitEnd::Passed, executed)),
        ChildEnd::Done if restart => Ok((
            UnitEnd::Restart {
                next: executed.len(),
            },
            executed,
        )),
        ChildEnd::Done if told => Ok((
            UnitEnd::Stopped {
                next: executed.len(),
            },
            executed,
        )),
        ChildEnd::Done => Err("reported completion without a test result"),
        ChildEnd::TimedOut { .. } | ChildEnd::Crashed { .. } => {
            // 作り直しを求めた後に止まったなら、その結果を返したテスト(次のテストは始まっていない)
            let at = if restart {
                executed.len() - 1
            } else {
                executed.len().min(count.saturating_sub(1))
            };
            executed.truncate(at);
            Ok((UnitEnd::Failed { at }, executed))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::MissingRecords;

    fn success(restart: bool) -> Reply {
        Reply::Result(CaseResult {
            failures: Vec::new(),
            restart,
            ..failed_result(
                simple_failure(FailureKind::Assertion, String::new()),
                Vec::new(),
                Duration::ZERO,
            )
        })
    }

    fn ran(replies: Vec<Reply>, end: ChildEnd) -> ForkRun {
        ForkRun {
            arrivals: vec![Duration::ZERO; replies.len()],
            replies,
            end,
            elapsed: Duration::ZERO,
        }
    }

    fn crashed() -> ChildEnd {
        ChildEnd::Crashed {
            exited: Some(255),
            signal: None,
            output: Vec::new(),
        }
    }

    #[test]
    fn a_provider_failure_after_all_results_cannot_be_assigned_to_another_test() {
        let run = ran(
            vec![
                success(false),
                Reply::Unrecoverable {
                    message: b"provider".to_vec(),
                },
            ],
            ChildEnd::Done,
        );
        assert!(read_batch(&run, 1, false).is_err());
    }

    #[test]
    fn a_child_that_stops_after_all_results_fails_its_last_test() {
        let run = ran(vec![success(false), success(false)], crashed());

        assert_eq!(
            read_batch(&run, 2, false).map(|r| r.0),
            Ok(UnitEnd::Failed { at: 1 })
        );
    }

    #[test]
    fn a_child_that_stops_before_a_result_fails_the_first_test_without_one() {
        let run = ran(
            vec![success(false)],
            ChildEnd::TimedOut { output: Vec::new() },
        );

        assert_eq!(
            read_batch(&run, 3, false).map(|r| r.0),
            Ok(UnitEnd::Failed { at: 1 })
        );
    }

    #[test]
    fn a_passing_result_that_asks_for_a_new_worker_continues_after_it() {
        let run = ran(vec![success(false), success(true)], ChildEnd::Done);

        assert_eq!(
            read_batch(&run, 3, false).map(|r| r.0),
            Ok(UnitEnd::Restart { next: 2 })
        );
        assert_eq!(read_batch(&run, 2, false).map(|r| r.0), Ok(UnitEnd::Passed));
    }

    #[test]
    fn a_child_that_ends_without_all_results_and_without_asking_for_a_new_worker_is_a_problem() {
        let run = ran(vec![success(false)], ChildEnd::Done);

        assert!(read_batch(&run, 2, false).is_err());
    }

    #[test]
    fn a_child_told_to_stop_that_ends_without_all_results_stops_after_its_last_result() {
        let run = ran(vec![success(false)], ChildEnd::Done);

        assert_eq!(
            read_batch(&run, 2, true).map(|r| r.0),
            Ok(UnitEnd::Stopped { next: 1 })
        );
    }

    #[test]
    fn a_test_whose_record_did_not_come_back_fails_as_a_crash_before_its_own_failures() {
        let failed = Reply::Result(CaseResult {
            failures: vec![
                simple_failure(FailureKind::Assertion, String::new()),
                simple_failure(FailureKind::Harness, String::new()),
            ],
            ..failed_result(
                simple_failure(FailureKind::Assertion, String::new()),
                Vec::new(),
                Duration::ZERO,
            )
        });
        let run = ran(
            vec![
                success(false),
                Reply::Process(ProcessProblem::Missing(Box::default())),
                failed,
            ],
            ChildEnd::Done,
        );

        assert_eq!(
            read_batch(&run, 2, false).map(|r| r.0),
            Ok(UnitEnd::Failed { at: 1 })
        );
        assert_eq!(failure_kind(&run), FailureKind::Crash);
        assert!(!only_record_missing(&run));
    }

    #[test]
    fn only_a_missing_record_of_a_test_that_failed_neither_before_nor_after_it_is_told_apart() {
        let missing = || {
            Reply::Process(ProcessProblem::Missing(Box::new(MissingRecords {
                passed: true,
                ..MissingRecords::default()
            })))
        };
        let harness = || {
            failed_result(
                simple_failure(FailureKind::Harness, String::new()),
                Vec::new(),
                Duration::ZERO,
            )
        };
        let replies = || vec![missing(), Reply::Result(harness())];

        assert!(only_record_missing(&ran(replies(), ChildEnd::Done)));
        // 前のテストのデストラクタの失敗は、テストの外で受け止めると、記録の知らせの後で結果の先頭に入る
        let mut sunk = harness();
        sunk.failures
            .insert(0, simple_failure(FailureKind::Cleanup, String::new()));
        assert!(!only_record_missing(&ran(
            vec![missing(), Reply::Result(sunk)],
            ChildEnd::Done
        )));
        assert!(!only_record_missing(&ran(replies(), crashed())));
        let mut collected = replies();
        collected.push(Reply::Collected(harness()));
        assert!(!only_record_missing(&ran(collected, ChildEnd::Done)));
    }
}
