//! 実行中の表示のために、ワーカー(`ptest mutate` では親)ごとに、今実行しているものを置く場所。
//!
//! ワーカーを動かすスレッドが、テストを始めたときと終えたときに直接書き、表示する側が一定の間隔で読む。
//! テストごとに本体のスレッドへ知らせると、速いテストが多い実行では、その受け渡しが実行の時間を延ばすため。

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

/// ワーカーが実行しているもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Doing {
    /// テスト1件(組のあるテストでは組1つ)の ID。
    Test(String),
    /// `ptest mutate` の、mutant([`crate::mutate::MutateOptions::chosen`] の位置)を有効にした子。
    Mutant(usize),
}

/// ワーカーの番号ごとの、実行しているものと、それを始めた時。
#[derive(Debug, Default)]
pub struct Watching {
    slots: Mutex<BTreeMap<usize, (Doing, Instant)>>,
}

impl Watching {
    fn slots(&self) -> MutexGuard<'_, BTreeMap<usize, (Doing, Instant)>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// ワーカー `worker` が `doing` を始めた。
    pub fn start(&self, worker: usize, doing: Doing) {
        self.slots().insert(worker, (doing, Instant::now()));
    }

    /// ワーカー `worker` が、実行していたものを終えた。
    pub fn stop(&self, worker: usize) {
        self.slots().remove(&worker);
    }

    /// ワーカーの番号の順に、実行しているものと、それを始めた時。
    pub fn snapshot(&self) -> Vec<(Doing, Instant)> {
        self.slots().values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_snapshot_is_in_the_order_of_the_workers_and_leaves_out_stopped_ones() {
        let watching = Watching::default();
        watching.start(2, Doing::Test("b".to_owned()));
        watching.start(1, Doing::Test("a".to_owned()));
        watching.start(3, Doing::Mutant(0));
        watching.stop(3);
        let doing: Vec<Doing> = watching.snapshot().into_iter().map(|(d, _)| d).collect();
        assert_eq!(
            doing,
            [Doing::Test("a".to_owned()), Doing::Test("b".to_owned())]
        );
    }
}
