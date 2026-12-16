use crate::protocol::{CaseResult, CasesRequest, TestRequest};
use ptest_core::problem::bytes_text;
use std::collections::VecDeque;
use std::sync::Arc;

/// テスト関数1つの進み具合。届いた返事が頼んだ内容と合うかを確かめ(合わない返事をそのまま数えると、
/// 別のテストの結果として報告したり、集計が対象の件数と合わなくなったりする)、ワーカーが終わったときに
/// どの組の結果が失われたかを決める。ワーカーを作り直しても引き継ぐ。
#[derive(Debug)]
pub(super) struct Progress {
    source: Source,
    /// まだ結果の無い組の位置。結果が届く順。組の無いテストと、組が分かる前の `#[CasesFrom]` の
    /// テストは、`None` の1つ。
    pending: VecDeque<Option<usize>>,
    phase: Phase,
    /// 直前に終わったワーカーが、指示を受け取る前に終わっていたか。
    retried: bool,
    /// 最後に結果が届いた組。
    last: Option<usize>,
    /// PBT のテストで、最後に始めた試行が何件目か。
    trial: Option<u64>,
    /// PBT のテストの縮小で、最後に受け取った(今までで一番小さい)反例。
    counterexample: Option<CaseResult>,
}

/// ワーカーが終わったときに、テスト関数をどう続けるか。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum AfterEnd {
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lost {
    /// その組(組の無いテストでは `None`)は、異常終了(本体が止めたなら、タイムアウト)。
    Crash(Option<usize>),
    /// `#[CasesFrom]` の関数を呼んでいる間、または組の一覧を知らせる前に終わった。組の無いテストの
    /// 異常終了(本体が止めたなら、データの準備の失敗)。
    Provider,
    /// `#[CasesFrom]` の関数の呼び直しの途中で終わったので、その組は、データの準備の失敗。
    Data(usize),
}

impl Progress {
    pub(super) fn new(cases: &CasesRequest) -> Progress {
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
            trial: None,
            counterexample: None,
        }
    }

    /// まだ結果の無い組を実行させる指示。
    pub(super) fn request(&self, base: &TestRequest) -> TestRequest {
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

    /// 組 `case` の `[キー]` の中身。組が分かる前は `None`。
    pub(super) fn label(&self, case: usize) -> Option<String> {
        match &self.source {
            Source::None => None,
            Source::Listed { labels } => labels.get(case).cloned(),
            Source::From { labels, .. } => labels.as_ref()?.get(case).map(|l| bytes_text(l)),
        }
    }

    /// 実行中か、次に実行する組。
    pub(super) fn current(&self) -> Option<usize> {
        self.pending.front().copied().flatten()
    }

    /// 組の一覧が届いた。初めて分かったときは true を返す(呼び直しで同じ組が分かったときは false)。
    pub(super) fn cases(&mut self, labels: &[Vec<u8>]) -> Result<bool, String> {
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
                Err("unexpected case list".to_owned())
            }
        }
    }

    /// 組 `case` の結果が届いた。
    pub(super) fn result(&mut self, case: Option<usize>) -> Result<(), String> {
        if self.pending.front() != Some(&case) {
            return Err(format!(
                "result does not match request (case: {case:?}, pending cases: {:?})",
                self.pending
            ));
        }
        self.pending.pop_front();
        self.phase = Phase::Between;
        self.last = case;
        Ok(())
    }

    /// PBT のテストの `run` 件目の試行を始めた。
    pub(super) fn trial(&mut self, run: u64) {
        self.trial = Some(run);
    }

    /// PBT のテストの縮小で、今までで一番小さい反例が届いた。
    pub(super) fn counterexample(&mut self, result: CaseResult) {
        self.counterexample = Some(result);
    }

    /// 最後に受け取った反例。取り出した後は持たない。
    pub(super) fn take_counterexample(&mut self) -> Option<CaseResult> {
        self.counterexample.take()
    }

    /// PBT のテストで、最後に始めた試行が何件目か。
    pub(super) fn trial_run(&self) -> Option<u64> {
        self.trial
    }

    /// 最後に結果が届いた組。
    pub(super) fn last_case(&self) -> Option<usize> {
        self.last
    }

    pub(super) fn done(&self) -> Result<(), String> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "test completed with missing results (pending cases: {:?})",
                self.pending
            ))
        }
    }

    /// ワーカーが終わった。`received` は、最後の指示をワーカーが受け取ったことが、標準出力の区切りで
    /// 分かったか。受け取る前に終わったなら、何も失われていないので、同じ指示をやり直す(テストと
    /// テストの間で終わったワーカー)。2回続けてそうなったら、続けられない。それ以外は、失われた結果を
    /// 返し、残りの組を新しいワーカーで続けられるようにする。
    pub(super) fn ended(&mut self, received: bool) -> AfterEnd {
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
    pub(super) fn restarted(&mut self) {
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
    pub(super) fn take_pending(&mut self) -> Vec<Option<usize>> {
        self.pending.drain(..).collect()
    }

    /// 全ての組の結果が届いたか、失われた。
    pub(super) fn finished(&self) -> bool {
        self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_request;
    use super::*;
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
        assert_eq!(progress.request(&test_request()).cases, listed(&[2]));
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
        assert_eq!(progress.request(&test_request()).cases, listed(&[2]));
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
            progress.request(&test_request()).cases,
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
            let request = progress.request(&test_request());

            assert_eq!(progress.ended(false), AfterEnd::Retry, "{cases:?}");
            assert!(!progress.finished());
            assert_eq!(progress.request(&test_request()), request, "{cases:?}");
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
        assert_eq!(listed_cases.request(&test_request()).cases, listed(&[1, 2]));

        let mut from_cases = Progress::new(&from());
        assert_eq!(from_cases.cases(&labels(2)), Ok(true));
        assert!(from_cases.result(Some(0)).is_ok());
        from_cases.restarted();
        assert_eq!(
            from_cases.request(&test_request()).cases,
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
}
