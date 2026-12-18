//! mutant の判定と通過記録のために子プロセスを起動し、返事を検査する。
use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::time::Duration;

use ptest_core::problem::{Problem, bytes_text};

use super::{Judged, Shared, Unit, fork_problem, internal, unavailable_problem};
use crate::coverage::unavailable_in_fatal;
use crate::protocol::{ChildRequest, ProcessProblem, Reply, TestRequest};
use crate::request::Mode;
use crate::worker::{ChildEnd, ForkRun, Worker};

/// `unit` を実行する子への指示。
fn request_of(shared: &Shared<'_>, unit: &Unit) -> TestRequest {
    let test = &shared.files[unit.file].tests[unit.test];
    shared.requests().request(
        test,
        unit.cases.clone(),
        Mode::Mutate {
            executions: unit.executions,
        },
    )
}

/// 親 `worker` に子を fork させて、`kind` の条件で `units` を順に実行させる。`limits`
/// はテストごとの上限時間。子の返事が、テストの結果として扱えないものなら、実行を中止する。親が止まったか、
/// fork できなかったら、実行を中止する。続けられなければ `None`。
pub(super) fn fork_tests(
    shared: &Shared<'_>,
    worker: &mut Worker,
    units: &[&Unit],
    limits: &[Duration],
    kind: Child,
) -> Option<ForkRun> {
    let requests = units.iter().map(|unit| request_of(shared, unit)).collect();
    fork_requests(shared, worker, requests, units, limits, kind)
}

/// 子の種類。
#[derive(Clone, Copy)]
pub(super) enum Child<'j> {
    /// 通過記録を取る `#[Isolated]` のテスト。
    RecordIsolated,
    /// 他の親で判定が決まったら、子に終了を指示する。
    Mutant { isolated: bool, mutant: &'j Judged },
    /// 同じ失敗が mutant なしでも起きるかを確認する。
    Plain { isolated: bool },
}

/// [`fork_tests`]。子への指示を `requests` で渡す(`units` は、問題の説明に書くテスト)。
pub(super) fn fork_requests(
    shared: &Shared<'_>,
    worker: &mut Worker,
    requests: Vec<TestRequest>,
    units: &[&Unit],
    limits: &[Duration],
    kind: Child,
) -> Option<ForkRun> {
    let (isolated, watch) = match kind {
        Child::RecordIsolated => (true, None),
        Child::Mutant { isolated, mutant } => (isolated, Some(mutant)),
        Child::Plain { isolated } => (isolated, None),
    };
    let mutant = watch.map_or(0, |judged| judged.number);
    let child = ChildRequest {
        requests,
        isolated,
        record: matches!(kind, Child::RecordIsolated),
        limits: limits.iter().map(|&limit| whole_seconds(limit)).collect(),
    };
    let number = worker.number();
    // 問題の説明に書く、実行中だったテスト: 結果を返していない最初のテスト
    let running = |ran: &ForkRun| {
        let returned = ran
            .replies
            .iter()
            .filter(|reply| matches!(reply, Reply::Result(_)))
            .count();
        units
            .get(returned.min(units.len().saturating_sub(1)))
            .map(|unit| unit.id.as_str())
            .unwrap_or_default()
    };
    // 親が返事をしないまま動き続ける(準備ファイルが登録したシグナルハンドラの中など)なら、設定の上限時間で
    // 止まったものとする
    let answer = shared.timeout();
    let busy = shared.busy.fetch_add(1, Ordering::Relaxed) + 1;
    shared.peak.fetch_max(busy, Ordering::Relaxed);
    let registered = Cell::new(None);
    let connected = |stream: &std::net::TcpStream| {
        if let Some(judged) = watch {
            registered.set(judged.register(stream));
        }
    };
    let forked = worker.fork_run(&shared.listener, mutant, &child, limits, answer, &connected);
    if let (Some(judged), Some(id)) = (watch, registered.get()) {
        judged.unregister(id);
    }
    shared.busy.fetch_sub(1, Ordering::Relaxed);
    match forked {
        Ok(ran) => {
            if let Some(problem) = process_in_child(&ran, mutant) {
                shared.abort(crate::share::process_problem(
                    problem,
                    &format!(" Running test: {}.", running(&ran)),
                ));
                worker.kill();
                return None;
            }
            if let Some(message) = unavailable_in_child(shared, &ran) {
                shared.abort(unavailable_problem(&shared.paths, &message));
                worker.kill();
                return None;
            }
            let during = running(&ran);
            if let Some(problem) = mismatch_problem(during, &ran)
                .or_else(|| switching_problem(shared, during, mutant, &ran))
            {
                shared.abort(problem);
                worker.kill();
                return None;
            }
            Some(ran)
        }
        Err(error) => {
            if !shared.stopping() {
                shared.abort(fork_problem(number, &error));
            }
            worker.kill();
            None
        }
    }
}

/// 子が知らせた、別のプロセスの記録の問題のうち、`ptest mutate` を止めるもの。食い違いはいつも止める。記録が
/// 返ってこないことは、mutant が無効な子(通過記録を取る実行と、mutant なしでの実行)でだけ止める。mutant を
/// 有効にした子では、子がそのテストを異常終了の失敗にしているので、mutant なしで確かめる。
fn process_in_child(ran: &ForkRun, mutant: u64) -> Option<&ProcessProblem> {
    ran.replies.iter().find_map(|reply| match reply {
        Reply::Process(ProcessProblem::Missing { .. }) if mutant > 0 => None,
        Reply::Process(problem) => Some(problem),
        _ => None,
    })
}

/// 結果を返さずに終わった子が、計装済みコードを読めずに止まっていたら、その説明。拡張が標準エラー出力に
/// 書いた行は別のスレッドが読むので、まだ届いていないことがある。そのときは、子の出力の fatal error で
/// 見分ける(どちらでも分からなければ、段階の終わりの確認で見つける)。
fn unavailable_in_child(shared: &Shared<'_>, ran: &ForkRun) -> Option<Vec<u8>> {
    let output = match &ran.end {
        ChildEnd::Done => return None,
        ChildEnd::TimedOut { output } | ChildEnd::Crashed { output, .. } => output,
    };
    let reports = &shared.worker.coverage.as_ref()?.reports;
    reports
        .unavailable()
        .or_else(|| unavailable_in_fatal(output))
}

/// 本体と php ワーカーとで、ソースから読んだテストが食い違ったなら、その問題(`ptest run` なら実行を中止
/// するもの)。
fn mismatch_problem(during: &str, ran: &ForkRun) -> Option<Problem> {
    let message = ran.replies.iter().find_map(|reply| match reply {
        Reply::Mismatch { message } => Some(message),
        _ => None,
    })?;
    Some(internal(format!(
        "{}. Running test: {during}.",
        bytes_text(message)
    )))
}

/// 子が、mutant `mutant` を有効にできずに止まった(拡張がその演算子を見つけられなかった)なら、その問題。ptest の
/// 計装か拡張の不具合なので、mutant の判定に数えずに実行を中止する。
fn switching_problem(
    shared: &Shared<'_>,
    during: &str,
    mutant: u64,
    ran: &ForkRun,
) -> Option<Problem> {
    let message = ran.replies.iter().find_map(|reply| match reply {
        Reply::SwitchFailed { message } => Some(message),
        _ => None,
    })?;
    let id = shared
        .options
        .chosen
        .iter()
        .find(|chosen| chosen.number == mutant)
        .and_then(|chosen| {
            let (mutations, _) = shared.options.plan.targets[chosen.target]
                .mutations
                .as_ref()?;
            Some(mutations.mutants[chosen.mutant].id.clone())
        })
        .unwrap_or_else(|| mutant.to_string());
    Some(internal(format!(
        "The extension stopped PHP because it could not find the operator in the child running mutant {id} (ptest bug): {}. Running test: {during}.",
        bytes_text(message)
    )))
}

/// 別のプロセスに掛ける実行時間の上限(秒)。秒に切り上げ、1 秒より短くしない。
fn whole_seconds(limit: Duration) -> u64 {
    let seconds = limit.as_secs() + u64::from(limit.subsec_nanos() > 0);
    seconds.max(1)
}
