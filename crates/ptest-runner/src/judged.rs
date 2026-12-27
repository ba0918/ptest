//! `ptest mutate` の結果の保存。読むのは `ptest dashboard` だけである。
//!
//! 実行1回につき1つのファイルを、`.ptest/mutants/` の下に置く。1行目が内容の XXH64、2行目からが JSON である。
//! 前の実行の結果と合わせるのは読むとき([`load`])で、同じ関数は後に保存した方を使う。書くときに合わせると、
//! `ptest mutate` が前の結果を読むことになり、壊れた保存が実行の結果に影響する。
//!
//! ファイルの名前は、判定した関数の並びの XXH64 である。同じ範囲の実行を繰り返しても、ファイルは増えない。

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ptest_core::affected::version::PTEST_VERSION;
use ptest_core::problem::{Problem, ProblemKind, path_text};
use ptest_core::xxh64::{hex, xxh64};
use serde::{Deserialize, Serialize};

use crate::atomic_file::write_atomic;
use crate::library::{PTEST_DIR, reject_link};

/// `.ptest/` の下の、結果を置くディレクトリ。
const DIR: &str = "mutants";

const EXTENSION: &str = "json";

/// 関数の見分け方。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FunctionKey {
    /// 出力に使う形のパス。
    pub file: String,
    pub name: String,
    /// 同じファイルに同じ名前の宣言がいくつもあるときの順番(0 から)。
    pub ordinal: usize,
}

/// 全ての mutant を判定した関数1つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgedFunction {
    #[serde(flatten)]
    pub key: FunctionKey,
    /// 関数の中身のハッシュ(確認済みの記録と同じもの)。
    pub hash: String,
    /// `killed` でない mutant。
    pub mutants: Vec<JudgedMutant>,
}

/// `killed` でない mutant 1件。項目は、`ptest mutate` の JSONL の `mutant` の行と同じ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgedMutant {
    pub id: String,
    /// `accepted` は `survived` にする。
    pub status: String,
    pub line: u32,
    pub original: String,
    pub replacement: String,
    pub tests: Vec<String>,
    pub tests_total: usize,
    pub also_in_load: bool,
    pub unexecuted: bool,
    pub tests_not_reaching: Vec<String>,
    pub tests_not_reaching_total: usize,
}

#[derive(Serialize, Deserialize)]
struct Run {
    ptest: String,
    /// 保存した日時(UNIX 時間のナノ秒)。
    saved_at: u64,
    functions: Vec<JudgedFunction>,
}

/// 保存した全ての結果を合わせたもの。
#[derive(Debug, Default)]
pub struct Saved {
    /// 最後に保存した日時。使える保存が無ければ `None`。
    pub saved_at: Option<SystemTime>,
    pub functions: HashMap<FunctionKey, JudgedFunction>,
}

/// `root` のプロジェクトの、結果を置くディレクトリ。
pub fn dir(root: &Path) -> PathBuf {
    root.join(PTEST_DIR).join(DIR)
}

/// 実行1回の結果を保存する。`everything` は、今の全ての mutant を対象にした実行か。その実行は前の結果を全て
/// 置き換えるので、前のファイルを消す。
pub fn save(root: &Path, functions: Vec<JudgedFunction>, everything: bool) -> Result<(), Problem> {
    let dir = dir(root);
    write(&dir, functions, everything).map_err(|error| {
        Problem::new(
            ProblemKind::Internal,
            format!(
                "Cannot save mutation results to {} ({error}). Check write permissions on {PTEST_DIR}/.",
                path_text(&dir)
            ),
            Vec::new(),
        )
    })
}

fn write(dir: &Path, functions: Vec<JudgedFunction>, everything: bool) -> io::Result<()> {
    reject_link(dir)?;
    fs::create_dir_all(dir)?;
    let keys: Vec<&FunctionKey> = functions.iter().map(|f| &f.key).collect();
    let name = format!("{}.{EXTENSION}", hex(xxh64(&serde_json::to_vec(&keys)?)));
    let since_epoch = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let body = serde_json::to_vec(&Run {
        ptest: PTEST_VERSION.to_owned(),
        saved_at: u64::try_from(since_epoch.as_nanos()).unwrap_or(u64::MAX),
        functions,
    })?;
    let mut bytes = hex(xxh64(&body)).into_bytes();
    bytes.push(b'\n');
    bytes.extend(body);
    write_atomic(&dir.join(&name), &bytes)?;
    if everything {
        for path in files(dir) {
            if path.file_name().is_none_or(|file| file != name.as_str()) {
                // 消せなくても、読むときに今の結果が優先される
                let _ignored = fs::remove_file(path);
            }
        }
    }
    Ok(())
}

fn files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == EXTENSION))
}

/// `root` のプロジェクトに保存してある結果。ptest の版が違うものと、読めないものは、無いものとして扱う。
pub fn load(root: &Path) -> Saved {
    let mut runs: Vec<Run> = files(&dir(root)).filter_map(|path| read(&path)).collect();
    runs.sort_by_key(|run| run.saved_at);
    let mut saved = Saved {
        saved_at: runs
            .last()
            .map(|run| SystemTime::UNIX_EPOCH + Duration::from_nanos(run.saved_at)),
        functions: HashMap::new(),
    };
    for run in runs {
        for function in run.functions {
            saved.functions.insert(function.key.clone(), function);
        }
    }
    saved
}

fn read(path: &Path) -> Option<Run> {
    // FIFO などは、開くと止まることがある
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let split = bytes.iter().position(|&b| b == b'\n')?;
    let (hash, body) = (&bytes[..split], &bytes[split + 1..]);
    if hash != hex(xxh64(body)).as_bytes() {
        return None;
    }
    serde_json::from_slice(body)
        .ok()
        .filter(|run: &Run| run.ptest == PTEST_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn judged(file: &str, name: &str, hash: &str) -> JudgedFunction {
        JudgedFunction {
            key: FunctionKey {
                file: file.to_owned(),
                name: name.to_owned(),
                ordinal: 0,
            },
            hash: hash.to_owned(),
            mutants: Vec::new(),
        }
    }

    fn hashes(saved: &Saved) -> Vec<(&str, &str)> {
        let mut all: Vec<_> = saved
            .functions
            .values()
            .map(|f| (f.key.name.as_str(), f.hash.as_str()))
            .collect();
        all.sort_unstable();
        all
    }

    #[test]
    fn the_later_of_two_partial_runs_wins_for_a_shared_function_and_the_rest_is_kept() {
        let root = tempfile::tempdir().unwrap();
        save(
            root.path(),
            vec![judged("a.php", "f", "1"), judged("a.php", "g", "1")],
            false,
        )
        .unwrap();
        save(root.path(), vec![judged("a.php", "g", "2")], false).unwrap();

        let saved = load(root.path());

        assert_eq!(hashes(&saved), [("f", "1"), ("g", "2")]);
        assert!(saved.saved_at.is_some());
    }

    #[test]
    fn repeating_a_scope_and_running_everything_leave_one_file() {
        let root = tempfile::tempdir().unwrap();
        for hash in ["1", "2"] {
            save(root.path(), vec![judged("a.php", "f", hash)], false).unwrap();
        }
        assert_eq!(files(&dir(root.path())).count(), 1);
        save(root.path(), vec![judged("b.php", "g", "3")], true).unwrap();

        assert_eq!(files(&dir(root.path())).count(), 1);
        assert_eq!(hashes(&load(root.path())), [("g", "3")]);
    }

    #[test]
    fn a_damaged_file_and_another_version_are_treated_as_absent() {
        let root = tempfile::tempdir().unwrap();
        save(root.path(), vec![judged("a.php", "f", "1")], true).unwrap();
        let path = files(&dir(root.path())).next().unwrap();
        let good = fs::read(&path).unwrap();

        let mut flipped = good.clone();
        let at = flipped.len() - 10;
        flipped[at] ^= 1;
        let old = String::from_utf8(good.clone())
            .unwrap()
            .split_once('\n')
            .unwrap()
            .1
            .replace(PTEST_VERSION, "0.0.1");
        let old = format!("{}\n{old}", hex(xxh64(old.as_bytes())));
        for bad in [flipped, good[..good.len() / 2].to_vec(), old.into_bytes()] {
            fs::write(&path, bad).unwrap();
            let saved = load(root.path());
            assert!(saved.functions.is_empty());
            assert_eq!(saved.saved_at, None);
        }
    }
}
