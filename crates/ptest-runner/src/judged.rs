//! `ptest mutate` の結果の保存。読むのは `ptest dashboard` だけである。
//!
//! 実行1回につき1つのファイルを、`.ptest/mutants/` の下に置く。1行目が内容の XXH64、2行目からが JSON である。
//! 前の実行の結果と合わせるのは読むとき([`load`])で、同じ関数は後に保存した方を使う。書くときに合わせると、
//! `ptest mutate` が前の結果を読むことになり、壊れた保存が実行の結果に影響する。
//!
//! ファイルの名前([`Name`])は、保存した日時と、判定した範囲の XXH64 である。同じ範囲の前の実行のファイルと、どの
//! 関数の結果も要らなくなったファイルは、保存した実行が消す([`save`])。それを結果を読まずに決めるため、どの関数を
//! 判定したかだけを、範囲ごとに `.ptest/mutants-index/` の下にも置く。範囲が同じなら一覧の内容も同じなので、一覧を
//! 先に書けば、一覧と結果のどちらを書けなくても、前の結果は元のまま残る。

use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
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

/// `.ptest/` の下の、判定した関数の一覧を置くディレクトリ。
const INDEX_DIR: &str = "mutants-index";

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

/// 全ての mutant を判定した関数1つ。保存するときは、mutant の一覧と判定の結果を借りて、写しを作らない。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgedFunction<'a> {
    #[serde(flatten)]
    pub key: FunctionKey,
    /// 関数の中身のハッシュ(確認済みの記録と同じもの)。
    pub hash: String,
    /// 条件の mutant も判定したか(設定の `mutate_conditions`)。中身と ptest の版が同じなら、これだけで、どの
    /// mutant を判定したかが決まる。
    pub conditions: bool,
    /// `killed` でない mutant。
    pub mutants: Vec<JudgedMutant<'a>>,
}

/// `killed` でない mutant 1件。項目は、`ptest mutate` の JSONL の `mutant` の行と同じ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgedMutant<'a> {
    pub id: Cow<'a, str>,
    /// `accepted` は `survived` にする。
    pub status: Cow<'a, str>,
    pub line: u32,
    pub original: Cow<'a, str>,
    pub replacement: Cow<'a, str>,
    pub tests: Cow<'a, [String]>,
    pub tests_total: usize,
    pub also_in_load: bool,
    pub unexecuted: bool,
    pub tests_not_reaching: Cow<'a, [String]>,
    pub tests_not_reaching_total: usize,
}

#[derive(Serialize, Deserialize)]
struct Run<'a> {
    ptest: String,
    /// 保存した日時(UNIX 時間のナノ秒)。
    saved_at: u64,
    functions: Vec<JudgedFunction<'a>>,
}

/// 実行1回が判定した範囲。
#[derive(Serialize, Deserialize)]
struct Index {
    /// [`JudgedFunction::conditions`] の関数があるか。
    conditions: bool,
    functions: Vec<FunctionKey>,
}

/// 結果のファイルの名前。
struct Name {
    /// 保存した日時([`Run::saved_at`])。
    saved_at: u64,
    /// 範囲([`Index`])の XXH64。[`INDEX_DIR`] の下の名前でもある。
    scope: String,
}

impl Name {
    fn of(path: &Path) -> Option<Name> {
        let (saved_at, scope) = path.file_stem()?.to_str()?.split_once('-')?;
        Some(Name {
            saved_at: saved_at.parse().ok()?,
            scope: scope.to_owned(),
        })
    }

    fn file(&self) -> String {
        format!("{}-{}.{EXTENSION}", self.saved_at, self.scope)
    }

    fn index(&self) -> String {
        format!("{}.{EXTENSION}", self.scope)
    }
}

/// 保存した全ての結果を合わせたもの。
#[derive(Debug, Default)]
pub struct Saved {
    /// 使える保存を最後に保存した日時。使える保存が無ければ `None`。
    pub saved_at: Option<SystemTime>,
    pub functions: HashMap<FunctionKey, JudgedFunction<'static>>,
}

/// `root` のプロジェクトの、結果を置くディレクトリ。
pub fn dir(root: &Path) -> PathBuf {
    root.join(PTEST_DIR).join(DIR)
}

/// 実行1回の結果を保存し、前の実行のファイルのうち、どの関数の結果も要らなくなったものを消す。要らないのは、後の
/// 実行が判定し直した関数と、`gone` の関数の結果である。`gone` には、条件の mutant も判定した実行のものかも渡す。
/// `whole` は、対象の全てのファイルを判定した実行か。判定した関数の一覧が壊れたか無くなった前のファイルは、そのときに
/// 消す。失敗したときは、保存してある結果を変えない。
pub fn save(
    root: &Path,
    functions: Vec<JudgedFunction<'_>>,
    whole: bool,
    gone: impl Fn(&FunctionKey, bool) -> bool,
) -> Result<(), Problem> {
    let dir = dir(root);
    let index_dir = root.join(PTEST_DIR).join(INDEX_DIR);
    let failed = |place: &Path, error: &io::Error| {
        Problem::new(
            ProblemKind::Internal,
            format!(
                "Cannot save mutation results to {} ({error}). Check write permissions on {PTEST_DIR}/.",
                path_text(place)
            ),
            Vec::new(),
        )
    };
    let index = Index {
        conditions: functions.iter().any(|f| f.conditions),
        functions: functions.iter().map(|f| f.key.clone()).collect(),
    };
    let since_epoch = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let saved_at = u64::try_from(since_epoch.as_nanos()).unwrap_or(u64::MAX);
    let name = write_index(&index_dir, &index, saved_at).map_err(|e| failed(&index_dir, &e))?;
    write_results(&dir, &name, functions).map_err(|e| failed(&dir, &e))?;
    remove_unneeded(&dir, &index_dir, &name, index, whole, gone);
    Ok(())
}

fn write_index(dir: &Path, index: &Index, saved_at: u64) -> io::Result<Name> {
    let bytes = serde_json::to_vec(index)?;
    let name = Name {
        saved_at,
        scope: hex(xxh64(&bytes)),
    };
    prepare(dir)?;
    write_atomic(&dir.join(name.index()), &bytes)?;
    Ok(name)
}

fn write_results(dir: &Path, name: &Name, functions: Vec<JudgedFunction<'_>>) -> io::Result<()> {
    prepare(dir)?;
    // 後から書く XXH64 の場所を先に取り、内容を1回だけ作る
    let mut bytes = hex(0).into_bytes();
    let hash = 0..bytes.len();
    bytes.push(b'\n');
    let body = bytes.len();
    let run = Run {
        ptest: PTEST_VERSION.to_owned(),
        saved_at: name.saved_at,
        functions,
    };
    serde_json::to_writer(&mut bytes, &run)?;
    drop(run);
    let sum = hex(xxh64(&bytes[body..]));
    bytes[hash].copy_from_slice(sum.as_bytes());
    write_atomic(&dir.join(name.file()), &bytes)
}

fn prepare(dir: &Path) -> io::Result<()> {
    reject_link(dir)?;
    fs::create_dir_all(dir)
}

/// `latest`(範囲は `index`)より前の実行のファイルのうち、どの関数の結果も要らなくなったものを消す。消せなくても、
/// 読むときに後の結果が優先されるので、失敗にしない。
fn remove_unneeded(
    dir: &Path,
    index_dir: &Path,
    latest: &Name,
    index: Index,
    whole: bool,
    gone: impl Fn(&FunctionKey, bool) -> bool,
) {
    let mut runs: Vec<(PathBuf, Name)> = files(dir)
        .filter_map(|path| Name::of(&path).map(|name| (path, name)))
        .collect();
    runs.sort_by_key(|(_, name)| std::cmp::Reverse(name.saved_at));
    // 残すファイルの範囲と、その関数。後に保存したものから順に足す
    let mut scopes = HashSet::from([latest.scope.clone()]);
    let mut later: HashSet<FunctionKey> = index.functions.into_iter().collect();
    for (path, name) in runs {
        // 同時に終わった別の実行のファイルは、古くなっていない
        let newer = name.saved_at >= latest.saved_at;
        let index_path = index_dir.join(name.index());
        let needed = newer
            || !scopes.contains(&name.scope)
                && match read_index(&index_path) {
                    Some(index) => {
                        let needed = (index.functions.iter())
                            .any(|key| !later.contains(key) && !gone(key, index.conditions));
                        if needed {
                            later.extend(index.functions);
                        }
                        needed
                    }
                    None => !whole,
                };
        if needed {
            scopes.insert(name.scope);
            continue;
        }
        // 結果が残ったら、次の実行が消せるように、一覧も残す
        if fs::remove_file(&path).is_ok() && !scopes.contains(&name.scope) {
            let _ignored = fs::remove_file(&index_path);
        }
    }
}

fn read_index(path: &Path) -> Option<Index> {
    serde_json::from_slice(&read_regular(path)?).ok()
}

fn files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == EXTENSION))
}

/// `root` のプロジェクトに保存してある結果のうち、`wanted` のファイル(出力に使う形のパス)のもの。ptest の版が
/// 違うものと、読めないものは、無いものとして扱う。ファイルは1つずつ読んで合わせ、全てを同時にメモリに置かない。
pub fn load(root: &Path, wanted: impl Fn(&str) -> bool) -> Saved {
    let mut last = None;
    let mut functions: HashMap<FunctionKey, (u64, JudgedFunction<'static>)> = HashMap::new();
    for run in files(&dir(root)).filter_map(|path| read(&path)) {
        // mutant の無いプロジェクトの実行は、判定した関数を持たない
        let mut used = run.functions.is_empty();
        for function in run.functions {
            if !wanted(&function.key.file) {
                continue;
            }
            used = true;
            match functions.entry(function.key.clone()) {
                Entry::Occupied(mut kept) if kept.get().0 < run.saved_at => {
                    kept.insert((run.saved_at, function));
                }
                Entry::Occupied(_) => {}
                Entry::Vacant(place) => {
                    place.insert((run.saved_at, function));
                }
            }
        }
        if used {
            last = last.max(Some(run.saved_at));
        }
    }
    Saved {
        saved_at: last.map(|at| SystemTime::UNIX_EPOCH + Duration::from_nanos(at)),
        functions: functions
            .into_iter()
            .map(|(key, (_, function))| (key, function))
            .collect(),
    }
}

/// `path` の内容。FIFO などは、開くと止まることがあるので読まない。
fn read_regular(path: &Path) -> Option<Vec<u8>> {
    fs::metadata(path).ok()?.is_file().then_some(())?;
    fs::read(path).ok()
}

fn read(path: &Path) -> Option<Run<'static>> {
    let bytes = read_regular(path)?;
    let split = bytes.iter().position(|&b| b == b'\n')?;
    let (hash, body) = (&bytes[..split], &bytes[split + 1..]);
    if hash != hex(xxh64(body)).as_bytes() {
        return None;
    }
    serde_json::from_slice(body)
        .ok()
        .filter(|run: &Run<'_>| run.ptest == PTEST_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn judged(file: &str, name: &str, hash: &str) -> JudgedFunction<'static> {
        JudgedFunction {
            key: FunctionKey {
                file: file.to_owned(),
                name: name.to_owned(),
                ordinal: 0,
            },
            hash: hash.to_owned(),
            conditions: false,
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
            |_, _| false,
        )
        .unwrap();
        save(
            root.path(),
            vec![judged("a.php", "g", "2")],
            false,
            |_, _| false,
        )
        .unwrap();

        let saved = load(root.path(), |_| true);

        assert_eq!(hashes(&saved), [("f", "1"), ("g", "2")]);
        assert!(saved.saved_at.is_some());
    }

    #[test]
    fn a_file_is_removed_once_none_of_its_results_is_needed() {
        let root = tempfile::tempdir().unwrap();
        let save = |functions: &[(&str, &str)], gone: &[&str]| {
            let functions = functions
                .iter()
                .map(|(name, hash)| judged("a.php", name, hash))
                .collect();
            super::save(root.path(), functions, false, |key, _| {
                gone.contains(&key.name.as_str())
            })
            .unwrap();
            let count = files(&dir(root.path())).count();
            let index = root.path().join(PTEST_DIR).join(INDEX_DIR);
            assert_eq!(files(&index).count(), count);
            count
        };
        assert_eq!(save(&[("f", "1"), ("g", "1"), ("h", "1")], &[]), 1);
        assert_eq!(save(&[("f", "2")], &[]), 2);
        assert_eq!(save(&[("f", "3")], &[]), 2, "同じ範囲");
        assert_eq!(save(&[("g", "4")], &[]), 3, "h は最初の実行にしか無い");
        assert_eq!(
            hashes(&load(root.path(), |_| true)),
            [("f", "3"), ("g", "4"), ("h", "1")]
        );

        assert_eq!(save(&[("g", "5")], &["h"]), 2);
        assert_eq!(save(&[("f", "6"), ("g", "6")], &[]), 1);
        assert_eq!(
            hashes(&load(root.path(), |_| true)),
            [("f", "6"), ("g", "6")]
        );
    }

    #[test]
    fn a_save_that_fails_leaves_the_saved_results_as_they_were() {
        let contents = |root: &Path| {
            let mut all: Vec<_> = files(&dir(root))
                .map(|path| (fs::read(&path).unwrap(), path))
                .collect();
            all.sort();
            all
        };
        for blocked in [DIR, INDEX_DIR] {
            let root = tempfile::tempdir().unwrap();
            let save = |hash| {
                save(
                    root.path(),
                    vec![judged("a.php", "f", hash)],
                    false,
                    |_, _| false,
                )
            };
            save("1").unwrap();
            let before = contents(root.path());
            let blocked = root.path().join(PTEST_DIR).join(blocked);
            let aside = root.path().join("aside");
            fs::rename(&blocked, &aside).unwrap();
            fs::write(&blocked, "").unwrap();

            let error = save("2").unwrap_err();

            assert!(error.message.contains(&*path_text(&blocked)), "{error:?}");
            fs::remove_file(&blocked).unwrap();
            fs::rename(&aside, &blocked).unwrap();
            assert_eq!(contents(root.path()), before);

            for index in files(&root.path().join(PTEST_DIR).join(INDEX_DIR)) {
                fs::remove_file(&index).unwrap();
                fs::create_dir(&index).unwrap();
            }
            save("2").unwrap_err();
            assert_eq!(contents(root.path()), before);
        }
    }

    #[test]
    fn a_file_whose_functions_are_not_known_is_kept_until_the_same_or_the_whole_scope_is_judged() {
        let root = tempfile::tempdir().unwrap();
        let save = |functions: &[(&str, &str)], whole: bool| {
            let functions = functions
                .iter()
                .map(|(name, hash)| judged("a.php", name, hash))
                .collect();
            super::save(root.path(), functions, whole, |_, _| false).unwrap();
            hashes(&load(root.path(), |_| true))
                .into_iter()
                .map(|(name, hash)| format!("{name}{hash}"))
                .collect::<Vec<_>>()
        };
        let count = || files(&dir(root.path())).count();
        let lose_indexes = |damage: fn(&Path)| {
            files(&root.path().join(PTEST_DIR).join(INDEX_DIR)).for_each(|path| damage(&path));
        };
        save(&[("f", "1"), ("g", "1")], false);
        save(&[("f", "2")], false);
        lose_indexes(|path| fs::remove_file(path).unwrap());

        assert_eq!(save(&[("f", "3")], false), ["f3", "g1"]);
        assert_eq!(count(), 2, "同じ範囲の前の結果は要らない");
        lose_indexes(|path| fs::write(path, "{").unwrap());
        assert_eq!(save(&[("h", "4")], false), ["f3", "g1", "h4"]);

        assert_eq!(save(&[("f", "5"), ("h", "5")], true), ["f5", "h5"]);
        assert_eq!(count(), 1);
    }

    #[test]
    fn results_of_files_that_are_not_wanted_are_neither_kept_nor_dated() {
        let root = tempfile::tempdir().unwrap();
        save(
            root.path(),
            vec![judged("a.php", "f", "1")],
            false,
            |_, _| false,
        )
        .unwrap();

        let saved = load(root.path(), |file| file == "b.php");

        assert!(saved.functions.is_empty());
        assert_eq!(saved.saved_at, None);
    }

    #[test]
    fn a_damaged_file_and_another_version_are_treated_as_absent() {
        let root = tempfile::tempdir().unwrap();
        save(
            root.path(),
            vec![judged("a.php", "f", "1")],
            false,
            |_, _| false,
        )
        .unwrap();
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
            let saved = load(root.path(), |_| true);
            assert!(saved.functions.is_empty());
            assert_eq!(saved.saved_at, None);
        }
    }
}
