//! アドレス空間の上限(`ulimit -v`)があるとき、glibc の malloc の arena を1つにして起動し直す。
//!
//! ptest の Rust のコードは mimalloc で割り当てる(`main.rs`)が、glibc の中の処理は glibc の malloc を使う。
//! スレッドを1つ作るたびに、Rust の標準ライブラリが呼ぶ glibc の関数(`pthread_getattr_np` など)が、その
//! スレッドの上で割り当てる。glibc の malloc は、割り当てたスレッドごとに arena としてアドレス空間を 64 MiB
//! ずつ確保するので、割り当てが数十バイトでも、スレッドの数だけ 64 MiB が要る。上限があると、ワーカーの
//! スレッドの arena で上限に届き、スレッドを作れずに実行を中止する。どの上限で起きるかは 64 MiB の周期でずれる
//! ので、スレッドの数を減らすだけでは避けきれない。8 ワーカーで 216〜512 MiB の上限を 8 MiB ずつ測ったところ、
//! 起動し直さないと半分ほどの上限で中止し、arena を1つにすると、どの上限でも起きなかった。
//! 152〜208 MiB では、arena を1つにしても、解析のスレッドを作れずに中止する。
//! arena の数は環境変数 `MALLOC_ARENA_MAX`(`mallopt` の `M_ARENA_MAX` と同じ)で決められるので、設定して
//! 自分を起動し直す。
//!
//! 上限が無ければ起動し直さない。Rust のコードも glibc の malloc で割り当てていたときは、上限が無い実行で
//! arena を1つにすると、カバレッジの実行が遅くなった(中央値で約 2.5%)。mimalloc では、差があるか分かって
//! いない。環境変数は、php のワーカーと、テストが起動するプロセスにも引き継がれる。php は1つのスレッドで動く
//! ので影響しない。テストが起動する複数スレッドのプログラムは、上限がある実行でだけ、arena が1つになる。

use std::os::unix::process::CommandExt;
use std::process::Command;

/// glibc の malloc の arena の数を決める環境変数。
const ARENA_MAX: &str = "MALLOC_ARENA_MAX";

/// 起動し直した後のプロセスに付ける環境変数。setuid や capability の付いた実行ファイルでは、動的リンカが
/// `MALLOC_ARENA_MAX` を環境から取り除くので、それだけを見ると起動し直しを繰り返して終わらなくなる。
const RESTARTED: &str = "PTEST_ARENA_RESTARTED";

/// アドレス空間の上限があれば、arena を1つにして、同じ引数と環境で自分を起動し直す。起動し直せなければ、
/// このまま続ける(上限によっては、スレッドを作れずに中止する)。
pub fn use_one_arena_under_address_space_limit() {
    let arena_max_set = std::env::var_os(ARENA_MAX).is_some();
    let restarted = std::env::var_os(RESTARTED).is_some();
    let limit = ptest_core::parallel::address_space_limit_of_this_process();
    if !restarts_with_one_arena(arena_max_set, restarted, limit) {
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
    let _error = command
        .args(args)
        .env(ARENA_MAX, "1")
        .env(RESTARTED, "1")
        .exec();
}

/// 起動し直すか。`arena_max_set` は `MALLOC_ARENA_MAX` が設定してあるか、`restarted` は起動し直した後の
/// プロセスか、`limit` はアドレス空間の上限(無ければ `None`)。利用者が設定したものは尊重する。
fn restarts_with_one_arena(arena_max_set: bool, restarted: bool, limit: Option<u64>) -> bool {
    !arena_max_set && !restarted && limit.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarts_only_under_an_address_space_limit() {
        assert!(restarts_with_one_arena(
            false,
            false,
            Some(512 * 1024 * 1024)
        ));
        assert!(!restarts_with_one_arena(false, false, None));
    }

    #[test]
    fn arena_count_set_by_the_user_is_left_alone() {
        assert!(!restarts_with_one_arena(
            true,
            false,
            Some(512 * 1024 * 1024)
        ));
        assert!(!restarts_with_one_arena(true, false, None));
    }

    #[test]
    fn process_that_was_already_restarted_does_not_restart_again_even_if_the_arena_count_is_gone() {
        assert!(!restarts_with_one_arena(
            false,
            true,
            Some(512 * 1024 * 1024)
        ));
    }
}
