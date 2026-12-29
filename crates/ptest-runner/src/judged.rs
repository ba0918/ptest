//! `ptest mutate` の結果の保存。読むのは `ptest dashboard` だけである。
//!
//! 実行1回につき1つのファイルを、`.ptest/mutants/` の下に置く。1行目が内容の XXH64、2行目からが JSON である。
//! 前の実行の結果と合わせるのは読むとき([`Saved`])で、同じ関数は後に保存した方を使う。書くときに合わせると、
//! `ptest mutate` が前の結果を読むことになり、壊れた保存が実行の結果に影響する。
//!
//! ファイルの名前([`Name`])は、保存した日時と、判定した範囲の XXH64 である。同じ範囲の前の実行のファイルと、どの
//! 関数の結果も要らなくなったファイルは、保存した実行が消す([`save`])。それを結果を読まずに決めるため、どの関数を
//! 判定したかだけを、範囲ごとに `.ptest/mutants-index/` の下にも置く。範囲が同じなら一覧の内容も同じなので、一覧を
//! 先に書けば、一覧と結果のどちらを書けなくても、前の結果は元のまま残る。

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use ptest_core::affected::version::PTEST_VERSION;
use ptest_core::problem::{Problem, ProblemKind, path_text};
use ptest_core::unchanged::Look;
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

/// 保存した全ての結果を、ファイルごとに合わせたもの。同じ関数は、後に保存した方だけを持つ。
#[derive(Debug, Default)]
pub struct Saved {
    runs: HashMap<OsString, SavedRun>,
    /// 出力に使う形のパスごと。
    files: HashMap<String, Vec<Kept>>,
    /// 実行を読んだ回数。
    reads: u64,
}

/// 保存した実行1回。
#[derive(Debug)]
struct SavedRun {
    /// 読む前に見た状態。
    look: Look,
    /// 読めないか、ptest の版が違えば `None`。
    read: Option<Judged>,
}

#[derive(Debug)]
struct Judged {
    order: Order,
    /// 判定した関数のあるファイルのパスの XXH64。
    files: Vec<u64>,
}

/// 保存した日時([`Run::saved_at`])と、同じ日時のものの順を決めるファイルの名前と、何回目に読んだものか(同じファイルを
/// 読み直す前のものと見分ける)。
type Order = Arc<(u64, OsString, u64)>;

#[derive(Debug)]
struct Kept {
    /// この結果を持つ実行。
    run: Order,
    function: JudgedFunction<'static>,
}

impl Saved {
    /// 保存した結果を、`root` に今あるものに合わせる。変わった実行のファイルだけを読む。結果の変わったかもしれない
    /// ファイルを返す。ファイルは1つずつ読んで合わせ、全てを同時にメモリに置かない。
    pub fn refresh(&mut self, root: &Path) -> HashSet<String> {
        let dir = dir(root);
        let now = looks(&dir);
        let mut gone: HashSet<Order> = HashSet::new();
        self.runs.retain(|name, run| {
            let still = now.get(name).is_some_and(|look| run.look.still_as(look));
            if !still {
                gone.extend(run.read.take().map(|read| read.order));
            }
            still
        });
        let mut changed = HashSet::new();
        let old: Vec<Order> = (self.runs.values())
            .filter_map(|run| Some(Arc::clone(&run.read.as_ref()?.order)))
            .collect();
        // 無くなった実行の結果を置き換えたものより新しい結果が、変わっていない実行にあるかもしれないか
        let mut lost = false;
        for (name, look) in now {
            if !self.runs.contains_key(&name) {
                let read = read(&dir.join(&name)).map(|run| {
                    self.reads += 1;
                    let order = Arc::new((run.saved_at, name.clone(), self.reads));
                    self.add(order, run, &gone, &mut changed, &mut lost)
                });
                self.runs.insert(name, SavedRun { look, read });
            }
        }
        if gone.is_empty() {
            return changed;
        }
        self.files.retain(|file, kept| {
            let before = kept.len();
            kept.retain(|kept| !gone.contains(&kept.run));
            if kept.len() < before {
                lost = true;
                changed.insert(file.clone());
            }
            !kept.is_empty()
        });
        if lost {
            // 無くなった結果に負けたものは持っていないので、読み直す
            for order in old {
                if let Some(run) = read(&dir.join(&order.1)) {
                    // 変わっていない実行なので、前に読んだときと同じものとして足す
                    self.add(order, run, &gone, &mut changed, &mut lost);
                }
            }
        }
        changed
    }

    /// 今ある結果が、最後の [`Saved::refresh`] のときのままか。
    pub fn is_current(&self, root: &Path) -> bool {
        let now = looks(&dir(root));
        now.len() == self.runs.len()
            && (self.runs.iter())
                .all(|(name, run)| now.get(name).is_some_and(|look| run.look.still_as(look)))
    }

    /// 実行 `run`(順は `order`)の結果を足す。`gone` の実行の結果は、日時によらず置き換えて、それが `run` より新しければ
    /// `lost` を真にする。
    fn add(
        &mut self,
        order: Order,
        run: Run<'static>,
        gone: &HashSet<Order>,
        changed: &mut HashSet<String>,
        lost: &mut bool,
    ) -> Judged {
        let mut files = Vec::new();
        for function in run.functions {
            let file = function.key.file.as_str();
            files.push(xxh64(file.as_bytes()));
            if !self.files.contains_key(file) {
                self.files.insert(file.to_owned(), Vec::new());
            }
            let Some(kept) = self.files.get_mut(file) else {
                continue;
            };
            let same = kept
                .iter_mut()
                .find(|kept| kept.function.key == function.key);
            let new = match &same {
                Some(kept) => {
                    if kept.run >= order {
                        if !gone.contains(&kept.run) {
                            continue;
                        }
                        *lost = true;
                    }
                    kept.function != function
                }
                None => true,
            };
            if new && !changed.contains(file) {
                changed.insert(file.to_owned());
            }
            let run = Arc::clone(&order);
            match same {
                Some(kept) => *kept = Kept { run, function },
                None => kept.push(Kept { run, function }),
            }
        }
        files.sort_unstable();
        files.dedup();
        Judged { order, files }
    }

    /// ファイル `file`(出力に使う形のパス)の関数の結果。
    pub fn of(&self, file: &str) -> impl Iterator<Item = &JudgedFunction<'static>> {
        let kept = self.files.get(file).map_or(&[][..], Vec::as_slice);
        kept.iter().map(|kept| &kept.function)
    }

    /// 結果のある全てのファイル。
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// 使える保存を最後に保存した日時。`wanted` のファイル(パスの XXH64)の結果を持つか、判定した関数を1つも持たない
    /// 保存(mutant の無いプロジェクトの実行)を、使えるものとする。無ければ `None`。
    pub fn saved_at(&self, wanted: impl Fn(u64) -> bool) -> Option<SystemTime> {
        let runs = self.runs.values().filter_map(|run| run.read.as_ref());
        runs.filter(|run| run.files.is_empty() || run.files.iter().any(|&file| wanted(file)))
            .map(|run| SystemTime::UNIX_EPOCH + Duration::from_nanos(run.order.0))
            .max()
    }
}

/// `dir` の結果のファイルの、名前と今の状態。
fn looks(dir: &Path) -> HashMap<OsString, Look> {
    files(dir)
        .filter_map(|path| Some((path.file_name()?.to_owned(), Look::at(&path))))
        .collect()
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

    fn load(root: &Path) -> Saved {
        let mut saved = Saved::default();
        saved.refresh(root);
        saved
    }

    fn hashes(saved: &Saved) -> Vec<(&str, &str)> {
        let mut all: Vec<_> = saved
            .files()
            .flat_map(|file| saved.of(file))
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

        let saved = load(root.path());

        assert_eq!(hashes(&saved), [("f", "1"), ("g", "2")]);
        assert!(saved.saved_at(|_| true).is_some());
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
            hashes(&load(root.path())),
            [("f", "3"), ("g", "4"), ("h", "1")]
        );

        assert_eq!(save(&[("g", "5")], &["h"]), 2);
        assert_eq!(save(&[("f", "6"), ("g", "6")], &[]), 1);
        assert_eq!(hashes(&load(root.path())), [("f", "6"), ("g", "6")]);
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
            hashes(&load(root.path()))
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
    fn a_run_with_no_function_in_the_wanted_files_does_not_date_the_results() {
        let root = tempfile::tempdir().unwrap();
        save(
            root.path(),
            vec![judged("a.php", "f", "1")],
            false,
            |_, _| false,
        )
        .unwrap();

        let saved = load(root.path());

        assert_eq!(saved.saved_at(|file| file == xxh64(b"b.php")), None);
        assert!(saved.saved_at(|file| file == xxh64(b"a.php")).is_some());
    }

    #[test]
    fn results_followed_from_run_to_run_are_the_ones_read_anew() {
        let root = tempfile::tempdir().unwrap();
        let save = |functions: &[(&str, &str, &str)]| {
            let functions = functions
                .iter()
                .map(|(file, name, hash)| judged(file, name, hash))
                .collect();
            super::save(root.path(), functions, false, |_, _| false).unwrap();
        };
        let mut followed = Saved::default();
        let mut follow = |changed: &[&str]| {
            let mut found: Vec<_> = followed.refresh(root.path()).into_iter().collect();
            found.sort();
            // 保存した直後のファイルは読み直すが、同じ結果なら、変わったことにしない
            assert_eq!(found, changed);
            assert_eq!(hashes(&followed), hashes(&load(root.path())));
            hashes(&followed)
                .into_iter()
                .map(|(name, hash)| format!("{name}{hash}"))
                .collect::<Vec<_>>()
        };
        save(&[("a.php", "f", "1"), ("b.php", "g", "1")]);
        assert_eq!(follow(&["a.php", "b.php"]), ["f1", "g1"]);
        save(&[("a.php", "f", "2")]);
        assert_eq!(follow(&["a.php"]), ["f2", "g1"]);
        let latest = files(&dir(root.path())).max().unwrap();
        let bytes = fs::read(&latest).unwrap();

        fs::remove_file(&latest).unwrap();
        assert_eq!(follow(&["a.php"]), ["f1", "g1"], "古い結果に戻る");
        fs::write(&latest, &bytes).unwrap();
        assert_eq!(follow(&["a.php"]), ["f2", "g1"]);
        fs::write(&latest, &bytes[..bytes.len() / 2]).unwrap();
        assert_eq!(follow(&["a.php"]), ["f1", "g1"]);
        fs::remove_dir_all(dir(root.path())).unwrap();
        assert!(follow(&["a.php", "b.php"]).is_empty());
    }

    /// 今ある結果のファイルが、変わっていないと言えるだけ古くなるまで待つ。
    fn settle(root: &Path) {
        while (looks(&dir(root)).values()).any(|look| !look.trust.holds()) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_result_read_again_after_another_file_was_lost_goes_away_with_its_own_file() {
        let root = tempfile::tempdir().unwrap();
        for (file, name) in [("a.php", "f"), ("b.php", "g")] {
            let functions = vec![judged(file, name, "1")];
            save(root.path(), functions, false, |_, _| false).unwrap();
        }
        settle(root.path());
        let mut saved = load(root.path());
        let mut paths: Vec<_> = files(&dir(root.path())).collect();
        paths.sort();

        fs::remove_file(&paths[0]).unwrap();
        assert_eq!(
            saved.refresh(root.path()),
            HashSet::from(["a.php".to_owned()])
        );
        assert_eq!(hashes(&saved), [("g", "1")]);
        fs::remove_file(&paths[1]).unwrap();
        assert_eq!(
            saved.refresh(root.path()),
            HashSet::from(["b.php".to_owned()])
        );
        assert!(hashes(&saved).is_empty());
    }

    #[test]
    fn an_older_file_put_back_as_the_latest_one_goes_away_does_not_win_over_the_ones_between() {
        let root = tempfile::tempdir().unwrap();
        let aside = tempfile::tempdir().unwrap();
        // 同じ範囲の前の結果は、保存するときに消えるので、写しておく
        let mut paths = Vec::new();
        for hash in ["1", "2", "3"] {
            let functions = vec![judged("a.php", "f", hash)];
            save(root.path(), functions, false, |_, _| false).unwrap();
            let path = files(&dir(root.path())).next().unwrap();
            fs::copy(&path, aside.path().join(path.file_name().unwrap())).unwrap();
            paths.push(path);
        }
        let restore = |path: &Path| {
            fs::copy(aside.path().join(path.file_name().unwrap()), path).unwrap();
        };
        restore(&paths[1]);
        settle(root.path());
        let mut saved = load(root.path());
        assert_eq!(hashes(&saved), [("f", "3")]);

        fs::remove_file(&paths[2]).unwrap();
        restore(&paths[0]);
        saved.refresh(root.path());

        assert_eq!(hashes(&saved), [("f", "2")]);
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
            let saved = load(root.path());
            assert_eq!(saved.files().count(), 0);
            assert_eq!(saved.saved_at(|_| true), None);
        }
    }
}
