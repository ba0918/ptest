use crate::paths::Paths;
use crate::protocol::{CaseResult, Failure, FailureKind};
use ptest_core::problem::path_text;
use std::time::Duration;

/// ワーカーが返した読み込みの失敗を、テストの失敗の形にする。fatal error の場所は、例外の場所と違い
/// 失敗の場所にしないので、説明に書く。
pub(crate) fn load_failure(paths: &Paths, mut failure: Failure, fatal: bool) -> Failure {
    let mut message = "Failed to load test file: ".as_bytes().to_vec();
    message.append(&mut paths.relative_in(&failure.message));
    if fatal && let Some(place) = failure.place.take() {
        message.extend_from_slice(
            format!(
                " ({}:{})",
                path_text(&paths.display(&place.file)),
                place.line
            )
            .as_bytes(),
        );
    }
    failure.message = message;
    for cause in &mut failure.previous {
        cause.message = paths.relative_in(&cause.message);
    }
    failure
}

pub(crate) fn simple_failure(kind: FailureKind, message: String) -> Failure {
    Failure {
        kind,
        message: message.into_bytes(),
        place: None,
        expected: None,
        actual: None,
        differences: None,
        trace: None,
        previous: Vec::new(),
        previous_stopped: false,
    }
}

pub(crate) fn failed_result(failure: Failure, output: Vec<u8>, duration: Duration) -> CaseResult {
    CaseResult {
        browser: None,
        case: None,
        failures: vec![failure],
        duration_ns: u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX),
        output,
        restart: false,
        handler: None,
        deferred: false,
        hits: Vec::new(),
        operators: None,
        executed: None,
        processes: None,
        outputs: None,
        seed: None,
        counterexample: None,
        unrecorded: false,
        epoch: 0,
        late: Vec::new(),
        executions: None,
    }
}
