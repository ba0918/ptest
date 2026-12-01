//! アドレス空間の上限(`ulimit -v`)があるとき、glibc の malloc の arena を1つにして起動し直す。
//!
//! glibc の malloc は、スレッドごとに arena としてアドレス空間を 64 MiB ずつ確保する。上限があると、ワーカーの
//! スレッドの arena で上限に届き、スレッドを作れずに実行を中止するか、メモリを確保できずに本体が止まる
//! (abort)。どの上限で起きるかは本体の大きさで 64 MiB の周期でずれるので、スレッドの数を減らすだけでは
//! 避けきれない。arena を1つにすると、10 ワーカーで測ったところ、136 MiB 以上のどの上限でも起きなかった。
//! arena の数は環境変数 `MALLOC_ARENA_MAX`(`mallopt` の `M_ARENA_MAX` と同じ)で決められるので、設定して
//! 自分を起動し直す。
//!
//! 上限が無ければ起動し直さない。上限が無い実行で arena を1つにすると、カバレッジの実行が遅くなった
//! (中央値で約 2.5%)。php のワーカーにも環境変数が引き継がれるが、php は1つのスレッドで動くので影響しない。

use std::os::unix::process::CommandExt;
use std::process::Command;

/// glibc の malloc の arena の数を決める環境変数。
const ARENA_MAX: &str = "MALLOC_ARENA_MAX";

/// アドレス空間の上限があれば、arena を1つにして、同じ引数と環境で自分を起動し直す。起動し直せなければ、
/// このまま続ける(上限によっては、スレッドを作れずに中止する)。
pub fn use_one_arena_under_address_space_limit() {
    let arena_max_set = std::env::var_os(ARENA_MAX).is_some();
    let limit = ptest_core::parallel::address_space_limit_of_this_process();
    if !restarts_with_one_arena(arena_max_set, limit) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut args = std::env::args_os();
    let mut command = Command::new(exe);
    if let Some(arg0) = args.next() {
        command.arg0(arg0);
    }
    // exec は失敗したときだけ戻る
    let _error = command.args(args).env(ARENA_MAX, "1").exec();
}

/// 起動し直すか。`arena_max_set` は `MALLOC_ARENA_MAX` が設定してあるか、`limit` はアドレス空間の上限
/// (無ければ `None`)。利用者が設定したものは尊重する。起動し直した後も設定してあるので、繰り返さない。
fn restarts_with_one_arena(arena_max_set: bool, limit: Option<u64>) -> bool {
    !arena_max_set && limit.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarts_only_under_an_address_space_limit() {
        assert!(restarts_with_one_arena(false, Some(512 * 1024 * 1024)));
        assert!(!restarts_with_one_arena(false, None));
    }

    #[test]
    fn arena_count_set_by_the_user_is_left_alone() {
        assert!(!restarts_with_one_arena(true, Some(512 * 1024 * 1024)));
        assert!(!restarts_with_one_arena(true, None));
    }
}
