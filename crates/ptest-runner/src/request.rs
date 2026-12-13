//! 検出したテストから、ワーカーに渡す実行の指示を作る。
use std::time::Duration;

use ptest_core::check::{RunCases, RunTest};
use ptest_core::config::Config;

use crate::pool::JobTest;
use crate::protocol::{CasesRequest, PropertyRequest, TestRequest};
use crate::seeds::Seeds;

pub(crate) struct Requests<'a> {
    pub config: &'a Config,
    pub seed: u64,
    /// seed を明示した実行では保存済みの値を使わない。
    pub saved: Option<&'a Seeds>,
}

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Run,
    /// 子と起動し直した親には、通過記録を取ったときの試行回数を渡す。
    Mutate {
        executions: Option<u64>,
    },
}

impl Requests<'_> {
    pub fn job(&self, test: &RunTest, mode: Mode) -> JobTest {
        if test.skip_reason.is_some() {
            return JobTest::Skip;
        }
        let cases = match &test.cases {
            RunCases::None => CasesRequest::None,
            RunCases::Listed { labels, selected } => CasesRequest::Listed {
                labels: labels.clone(),
                selected: selected.clone(),
            },
            RunCases::From(function) => CasesRequest::From(function.clone()),
        };
        let request = self.request(test, cases, mode);
        if test.isolated.is_some() {
            JobTest::Isolated(request)
        } else {
            JobTest::Run(request)
        }
    }

    pub fn request(&self, test: &RunTest, cases: CasesRequest, mode: Mode) -> TestRequest {
        let property = test.property.map(|property| {
            let (shrink, executions) = match mode {
                Mode::Run => (true, None),
                Mode::Mutate { executions } => (false, executions),
            };
            PropertyRequest {
                seed: self
                    .saved
                    .and_then(|s| s.get(&test.id))
                    .unwrap_or(self.seed),
                runs: property.runs.unwrap_or(self.config.pbt_runs.get()),
                timeout: Duration::from_secs(self.config.timeout_secs.get()),
                shrink,
                executions,
            }
        });
        TestRequest {
            function: test.id.clone(),
            before_each: test.before_each.clone(),
            throws: test.throws.clone(),
            cases,
            property,
        }
    }
}
