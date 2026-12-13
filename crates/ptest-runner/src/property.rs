//! PBT のテストの seed。

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};

/// 何も付けない実行の seed。各テストの入力は seed とテストの ID から決まるので、値そのものに意味は無い。
pub const DEFAULT_SEED: u64 = 0;

/// `--random-seed` の実行の、新しい seed。実行のたびに変わる。
pub fn random_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    hasher.finish()
}
