//! テストの前の準備で、ファイルごとの処理を同時に行う。

use std::sync::atomic::{AtomicUsize, Ordering};

/// 新しく作るスレッドのスタックの大きさ(`std::thread::Builder` の既定)。
const THREAD_STACK: u64 = 2 * 1024 * 1024;

/// スタックのほかに、スレッド1つに見込むアドレス空間。glibc の malloc がスレッドごとに確保する arena の大きさ
/// (64 ビットでは 64 MiB)から決めた値で、mimalloc が確保する量ではない。mimalloc でも、スレッドの数を減らさ
/// ないと、同時に解析するソースのメモリで上限に届き、本体が止まる(abort)ことがある。1,898 ファイルのカバレッジ
/// の集計を、144〜1200 MiB の上限を 16 MiB ずつ、3回ずつ測ると、減らさないときだけ、208〜704 MiB の間の 11 個の
/// 上限で止まった(musl のビルド)。
const THREAD_HEAP: u64 = 64 * 1024 * 1024;

/// スレッドのほかに残しておくアドレス空間(読んだソースと計装済みコード、ほかの処理)。
const OTHER_ADDRESS_SPACE: u64 = 128 * 1024 * 1024;

/// スタックが `stack` バイトのスレッドを、`wanted` 個のうち、アドレス空間の上限(`ulimit -v`)の中で同時に
/// 作れる数。少なくとも 1。上限が無いか分からなければ `wanted`。スレッドを作れても、その後にメモリを確保
/// できないと本体が止まる(abort)ので、作る前に減らす。
pub fn threads_within_address_space(wanted: usize, stack: u64) -> usize {
    threads_within(
        wanted,
        stack,
        address_space_limit_of_this_process(),
        address_space_used_by_this_process(),
    )
}

/// スタックが `stack` バイトのスレッドが1つ、アドレス空間の上限の中に収まる見込みか。上限が無いか分からなければ真。
/// [`threads_within_address_space`] は、収まる見込みが無くても 1 を返す。
pub(crate) fn one_thread_fits(stack: u64) -> bool {
    one_thread_fits_within(
        stack,
        address_space_limit_of_this_process(),
        address_space_used_by_this_process(),
    )
}

/// このプロセスのアドレス空間の上限(`ulimit -v` の soft limit、バイト)。無制限か読めなければ `None`。
pub fn address_space_limit_of_this_process() -> Option<u64> {
    std::fs::read_to_string("/proc/self/limits")
        .ok()
        .and_then(|text| address_space_limit(&text))
}

/// このプロセスが今使っているアドレス空間(バイト)。読めなければ 0。
fn address_space_used_by_this_process() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| address_space_used(&text))
        .unwrap_or(0)
}

/// [`threads_within_address_space`]。上限 `limit`(バイト。無ければ `None`)と、今使っている `used` から。
fn threads_within(wanted: usize, stack: u64, limit: Option<u64>, used: u64) -> usize {
    let Some(limit) = limit else {
        return wanted;
    };
    usize::try_from(threads_that_fit(stack, limit, used))
        .unwrap_or(usize::MAX)
        .clamp(1, wanted.max(1))
}

/// [`one_thread_fits`]。上限 `limit` と、今使っている `used` から。
fn one_thread_fits_within(stack: u64, limit: Option<u64>, used: u64) -> bool {
    limit.is_none_or(|limit| threads_that_fit(stack, limit, used) >= 1)
}

/// スタックが `stack` バイトのスレッドが、上限 `limit` の残りに収まる数。
fn threads_that_fit(stack: u64, limit: u64, used: u64) -> u64 {
    let room = limit
        .saturating_sub(used)
        .saturating_sub(OTHER_ADDRESS_SPACE);
    room / (stack + THREAD_HEAP)
}

/// `/proc/self/limits` の内容から、アドレス空間の上限(soft limit、バイト)。無制限か読めなければ `None`。
fn address_space_limit(limits: &str) -> Option<u64> {
    limits
        .lines()
        .find_map(|line| line.strip_prefix("Max address space"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|soft| soft.parse().ok())
}

/// `/proc/self/status` の内容から、今使っているアドレス空間(`VmSize`、バイト)。
fn address_space_used(status: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmSize:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse::<u64>().ok())
        .map(|kib| kib * 1024)
}

/// `0..count` のそれぞれに `work` を行い、結果を位置の順に返す。呼んだスレッドと、新しく作るスレッドの
/// 合わせて `threads` 個までで、残っている位置を順に取り合う(どのスレッドがどの位置を行っても、結果の
/// 順は同じ)。OS がスレッドを作らせなければ(プロセスの数の制限など)、作れた分と呼んだスレッドで行う。
pub fn each<R: Send>(threads: usize, count: usize, work: impl Fn(usize) -> R + Sync) -> Vec<R> {
    each_spawning(threads, count, &work, |_| true)
}

/// [`each`]。`may_spawn(n)` が偽なら、n 個目(1 から)のスレッドを作れなかったものとして扱う(検査のため)。
fn each_spawning<R: Send>(
    threads: usize,
    count: usize,
    work: &(impl Fn(usize) -> R + Sync),
    may_spawn: impl Fn(usize) -> bool,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let take = || {
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= count {
                break done;
            }
            done.push((index, work(index)));
        }
    };
    let shared = &take;
    let threads = threads_within_address_space(threads.min(count).max(1), THREAD_STACK);
    let parts: Vec<Vec<(usize, R)>> = std::thread::scope(|scope| {
        let mut helpers = Vec::new();
        // 呼んだスレッドも取り合うので、作るのは1つ少なく
        for n in 1..threads {
            if !may_spawn(n) {
                break;
            }
            match std::thread::Builder::new().spawn_scoped(scope, shared) {
                Ok(helper) => helpers.push(helper),
                Err(_) => break,
            }
        }
        let mut parts = vec![take()];
        for helper in helpers {
            parts.push(
                helper
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            );
        }
        parts
    });
    let mut all: Vec<(usize, R)> = parts.into_iter().flatten().collect();
    all.sort_unstable_by_key(|(index, _)| *index);
    all.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_is_done_whole_and_in_order_whatever_number_of_threads_the_system_gives() {
        let expected: Vec<usize> = (0..50).map(|i| i * i).collect();

        for allowed in [0, 1, 7] {
            let done = each_spawning(8, 50, &|i| i * i, |n| n < allowed);

            assert_eq!(done, expected, "threads created: {allowed}");
        }
    }

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn threads_fit_in_the_address_space_left_and_there_is_always_one() {
        // スレッド1つにスタックと 64 MiB、ほかに 128 MiB を残す
        let stack = 64 * MIB;
        assert_eq!(threads_within(10, stack, None, 900 * MIB), 10);
        assert_eq!(threads_within(10, stack, Some(1000 * MIB), 100 * MIB), 6);
        assert_eq!(threads_within(4, stack, Some(100_000 * MIB), 100 * MIB), 4);
        assert_eq!(threads_within(10, stack, Some(300 * MIB), 100 * MIB), 1);
        assert_eq!(threads_within(10, stack, Some(50 * MIB), 100 * MIB), 1);
        assert_eq!(threads_within(10, 2 * MIB, Some(400 * MIB), 100 * MIB), 2);
    }

    #[test]
    fn whether_one_thread_fits_is_told_apart_from_the_one_thread_that_is_always_made() {
        let stack = 64 * MIB;
        assert!(one_thread_fits_within(stack, None, 900 * MIB));
        assert!(one_thread_fits_within(stack, Some(356 * MIB), 100 * MIB));
        assert!(!one_thread_fits_within(stack, Some(355 * MIB), 100 * MIB));
        assert!(!one_thread_fits_within(stack, Some(50 * MIB), 100 * MIB));
    }

    #[test]
    fn address_space_limit_and_use_are_read_from_what_linux_shows() {
        let limits = "Limit                     Soft Limit           Hard Limit           Units     \n\
                      Max processes             63432                63432                processes \n\
                      Max address space         512000000            unlimited            bytes     \n";
        let unlimited =
            "Max address space         unlimited            unlimited            bytes     \n";
        let status = "Name:\tptest\nVmPeak:\t  2000 kB\nVmSize:\t  1234 kB\nVmLck:\t       0 kB\n";

        assert_eq!(address_space_limit(limits), Some(512_000_000));
        assert_eq!(address_space_limit(unlimited), None);
        assert_eq!(address_space_limit(""), None);
        assert_eq!(address_space_used(status), Some(1234 * 1024));
        assert_eq!(address_space_used(""), None);
    }
}
