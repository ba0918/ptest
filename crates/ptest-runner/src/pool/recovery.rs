//! ワーカーが途中で終了したとき、届かなかった結果を組ごとの失敗に変換する。
use super::progress::{Lost, Progress};
use super::{
    Driver, PoolConfig, Replacement, Running, SKIPPED_LOST, crash_failure, exit_status_text,
    provider_timeout_failure, recall_timeout_failure, seconds, unreadable_failure,
};
use crate::failure::simple_failure;
use crate::protocol::{CaseResult, Counterexample, Failure, FailureKind, TestRequest};
use std::process::ExitStatus;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum EndReason {
    Exited(Option<ExitStatus>),
    Timeout,
    Unreadable,
}

impl EndReason {
    pub(super) fn status(self) -> Option<ExitStatus> {
        match self {
            Self::Exited(status) => status,
            Self::Timeout | Self::Unreadable => None,
        }
    }
}

pub(super) struct Ended {
    pub reason: EndReason,
    /// 指示の送信か最後の返事から終了が分かるまで。
    pub elapsed: Duration,
    pub received: bool,
    /// 結果の届かなかったテストの出力。
    pub output: Vec<u8>,
    /// ワーカーの標準出力と標準エラー出力の末尾。
    pub last_output: Vec<u8>,
    pub deferred: bool,
}

impl Driver<'_> {
    pub(super) fn report_lost(
        &self,
        config: &PoolConfig,
        running: Running,
        request: &TestRequest,
        progress: &mut Progress,
        mut ended: Ended,
        lost: Vec<Lost>,
    ) {
        let Running { file, test, .. } = running;
        let Ended {
            reason,
            elapsed,
            deferred,
            ..
        } = ended;
        let status = reason.status();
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
        let no_loss = lost.is_empty();
        for (index, lost) in lost.into_iter().enumerate() {
            let (mut result, duration) = self.missing_result(&mut ended, lost);
            let case = result.case;
            if let Some(property) = &request.property {
                match progress.take_counterexample() {
                    // 縮小の候補の途中で止まったら、それまでで一番小さい反例で元の失敗を報告する
                    Some(mut best) => {
                        best.duration_ns = result.duration_ns;
                        best.unrecorded = true;
                        result = best;
                    }
                    // 試行の途中で止まったら、何件目の試行かと seed を添える(最小反例は無い)
                    None => {
                        result.seed = Some(property.seed);
                        result.counterexample = Some(Box::new(Counterexample::without_values(
                            progress.trial_run().unwrap_or(1),
                        )));
                    }
                }
            }
            if index == 0 {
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
        if no_loss {
            self.replaced(|| {
                let case = progress.last_case();
                let failure = if matches!(reason, EndReason::Timeout) {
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
    }

    fn missing_result(&self, ended: &mut Ended, lost: Lost) -> (CaseResult, Duration) {
        let Ended {
            reason,
            elapsed,
            deferred,
            ..
        } = *ended;
        let status = reason.status();
        let (case, failure, duration, output) = match lost {
            Lost::Crash(case) => (
                case,
                match reason {
                    EndReason::Timeout => self.timeout_failure(deferred),
                    EndReason::Unreadable => unreadable_failure(deferred),
                    EndReason::Exited(status) => crash_failure(status, deferred),
                },
                elapsed,
                std::mem::take(&mut ended.output),
            ),
            Lost::Provider if matches!(reason, EndReason::Timeout) => {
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
                std::mem::take(&mut ended.output),
            ),
            Lost::Data(case) => (
                Some(case),
                if matches!(reason, EndReason::Timeout) {
                    recall_timeout_failure(self.timeout)
                } else {
                    recall_failure(status)
                },
                Duration::ZERO,
                Vec::new(),
            ),
        };
        (lost_result(case, failure, duration, output), duration)
    }

    /// テスト1件が上限時間を超えた。
    fn timeout_failure(&self, deferred: bool) -> Failure {
        let mut message = format!(
            "Stopped the PHP worker because the test exceeded the time limit ({})",
            seconds(self.timeout)
        );
        if deferred {
            message.push_str(SKIPPED_LOST);
        }
        simple_failure(FailureKind::Timeout, message)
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
        ..crate::failure::failed_result(failure, output, duration)
    }
}

/// 作り直したワーカーで `#[CasesFrom]` の関数を呼び直している間に、ワーカーが終わった。
fn recall_failure(status: Option<ExitStatus>) -> Failure {
    simple_failure(
        FailureKind::Data,
        format!(
            "PHP worker exited while calling the #[CasesFrom] provider again after restart ({})",
            exit_status_text(status)
        ),
    )
}
