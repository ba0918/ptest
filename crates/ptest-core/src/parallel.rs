//! テストの前の準備で、ファイルごとの処理を同時に行う。

use std::sync::atomic::{AtomicUsize, Ordering};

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
    let parts: Vec<Vec<(usize, R)>> = std::thread::scope(|scope| {
        let mut helpers = Vec::new();
        // 呼んだスレッドも取り合うので、作るのは1つ少なく
        for n in 1..threads.min(count) {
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

            assert_eq!(done, expected, "作れたスレッド {allowed}");
        }
    }
}
