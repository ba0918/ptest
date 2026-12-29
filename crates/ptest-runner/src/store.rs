//! `--coverage` と `--affected` で取ったテスト単位のカバレッジの保存。
//!
//! テストファイル1つにつき1つのファイル(`.cov`)を、`.ptest/coverage/` の下に置く。名前は、テストファイルの
//! パス(保存する形)の XXH64 で、中にもテストファイルのパスを持つ。中身は、テストの ID ごとの「版の名前と
//! 通ったファイルと行」と、テストファイルの読み込み中と `#[CasesFrom]` の関数を呼ぶ間に通った行である。
//! 版([`Version`])は、内容の XXH64 を名前にしたファイル(`.ver`)に1つずつ置き、準備ファイルの読み込み中に
//! 通った行は `bootstrap.out` に置く。パスは全て、プロジェクトのルートからの相対パスである(別の場所に
//! チェックアウトしたプロジェクトに写しても使える)。形式は内部のもので、後で読むのは ptest 自身だけである。
//!
//! 書くときは、同じディレクトリの一時ファイルに書いてから名前を替える。最後に内容全体の XXH64 を置き、読む
//! ときに確かめる。途中で切れたものや形の違うものは、無いものとして扱う。

mod codec;
mod scan;

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ptest_core::affected::select::{Hits, Record, Saved, SavedTest};
use ptest_core::affected::version::Version;
use ptest_core::problem::Location;
use ptest_core::xxh64::{hex, xxh64};

use crate::atomic_file::write_atomic;
use crate::library::PTEST_DIR;
use codec::{decode_compact, encode_compact};
pub use codec::{decode_version, encode_version, pack_shape, unpack_shape};
pub use scan::{Hit, Summary, places_in, summarize};

/// `.ptest/` の下の、カバレッジを置くディレクトリ。計装済みコードと違い、実行のたびには消さない。
const DIR: &str = "coverage";

/// 保存したファイルの拡張子。
pub const EXTENSION: &str = "cov";

/// 版のファイルの拡張子。
const VERSION_EXTENSION: &str = "ver";

/// 準備ファイルの読み込み中に通った行を置くファイル。
const BOOTSTRAP_FILE: &str = "bootstrap.out";

/// テストファイル1つの、テスト単位のカバレッジ。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TestFileCoverage {
    /// テストファイル(保存する形のパス: ルートからの相対パス)。
    pub test_file: PathBuf,
    /// テストの ID(組ごとのテストは `[キー]` 付き)ごとの、通ったファイルと行。ファイルの順、行の順。
    pub tests: BTreeMap<String, Vec<Location>>,
}

/// 保存したテスト1件の、版と印と通った行。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Entry {
    /// 版の名前。
    pub version: String,
    /// 計装されないまま実行されたファイルがあった実行で取ったか。
    pub marked: bool,
    /// (`paths` の位置, 行)。同じファイルのものは続けて並べ、その中は行の昇順。
    pub lines: Vec<(u32, u32)>,
    /// 進んだ分岐の側: (`paths` の位置, ファイルの中の側の番号(分岐の番号の 2 倍に、側の 0 か 1 を足したもの))。
    /// 並べ方は `lines` と同じ。
    pub sides: Vec<(u32, u32)>,
}

/// テストの外で通った行の記録1つ。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Outside {
    pub version: String,
    /// (`paths` の位置, 行)。
    pub lines: Vec<(u32, u32)>,
}

/// テストファイル1つの保存する内容。通ったファイルを表の位置で持つ(行ごとにパスを持たないので、保存と
/// 読み込みでパスを複製しない)。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Compact {
    pub test_file: PathBuf,
    /// 通ったファイルのパス(保存する形)の表。
    pub paths: Vec<PathBuf>,
    /// テストの ID ごとの、版と通った行。
    pub tests: BTreeMap<String, Entry>,
    /// テストファイルの読み込み中に通った行。それを取った実行の版の名前ごと(その版のテストが残っている
    /// 間だけ持つ。絞った実行で読み込みの記録を取り直しても、実行しなかったテストの版の記録を残す)。
    pub loads: BTreeMap<String, Vec<(u32, u32)>>,
    /// `#[CasesFrom]` のテスト関数の ID ごとの、関数を呼ぶ間に通った行。
    pub provided: BTreeMap<String, Outside>,
    /// `#[CasesFrom]` のテスト関数の ID ごとの、最後に実行したときの組の `[キー]` の中身(カバレッジが欠けた
    /// 組を見つけるため)。
    pub labels: BTreeMap<String, Vec<String>>,
}

impl Compact {
    fn expand(self) -> TestFileCoverage {
        let paths = self.paths;
        TestFileCoverage {
            test_file: self.test_file,
            tests: self
                .tests
                .into_iter()
                .map(|(id, entry)| {
                    let places = entry
                        .lines
                        .into_iter()
                        .map(|(index, line)| Location {
                            file: paths[index as usize].clone(),
                            line,
                        })
                        .collect();
                    (id, places)
                })
                .collect(),
        }
    }

    /// 表の位置で持った行を、パス(`table` の共有するもの)ごとの行にする。続けて並んだ同じファイルの行を
    /// まとめる。
    fn places(table: &[Arc<Path>], lines: &[(u32, u32)]) -> Hits {
        lines
            .chunk_by(|a, b| a.0 == b.0)
            .map(|run| {
                let path = Arc::clone(&table[run[0].0 as usize]);
                (path, run.iter().map(|&(_, line)| line).collect())
            })
            .collect()
    }
}

/// プロジェクトのルート `root` の、カバレッジを置くディレクトリ。
pub fn dir(root: &Path) -> PathBuf {
    root.join(PTEST_DIR).join(DIR)
}

/// テストファイル `test_file` のカバレッジを置くファイルの名前。
pub fn file_name(test_file: &Path) -> String {
    format!(
        "{}.{EXTENSION}",
        hex(xxh64(test_file.as_os_str().as_encoded_bytes()))
    )
}

/// 通常のファイル(リンクの先を含む)なら、その内容。FIFO などの特殊なファイルは開かない(開くと止まる
/// ことがある)。
fn read_regular(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    let path = path.as_ref();
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    fs::read(path)
}

/// `dir` にある、テストファイル `test_file` のカバレッジ。無いか、読めないか、形が違えば空。
pub(crate) fn load(dir: &Path, test_file: &Path) -> Compact {
    read_regular(dir.join(file_name(test_file)))
        .ok()
        .and_then(|bytes| decode_compact(&bytes))
        .filter(|saved| saved.test_file == test_file)
        .unwrap_or_else(|| Compact {
            test_file: test_file.to_path_buf(),
            ..Compact::default()
        })
}

/// `coverage` を `dir` に書く。一時ファイルに書いてから名前を替えるので、途中で止まっても、前の内容か新しい
/// 内容のどちらかが残る。
pub(crate) fn save(dir: &Path, coverage: &Compact) -> io::Result<()> {
    write_atomic(
        &dir.join(file_name(&coverage.test_file)),
        &encode_compact(coverage),
    )
}

/// `dir` から、`test_files` 以外のテストファイルのカバレッジを消す。
pub(crate) fn keep_only<'p>(
    dir: &Path,
    test_files: impl IntoIterator<Item = &'p Path>,
) -> io::Result<()> {
    let keep: std::collections::HashSet<String> = test_files.into_iter().map(file_name).collect();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let stale = path.extension().is_some_and(|e| e == EXTENSION)
            && !entry.file_name().to_str().is_some_and(|n| keep.contains(n));
        if stale {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

/// `root` のプロジェクトに保存してある全てのカバレッジ。読めないものと形の違うものは除く。テストファイルの
/// パスの順。
pub fn read_all(root: &Path) -> Vec<TestFileCoverage> {
    let mut all: Vec<TestFileCoverage> = compacts(&dir(root)).map(Compact::expand).collect();
    all.sort_by(|a, b| a.test_file.cmp(&b.test_file));
    all
}

/// `dir` にある全てのテストファイルの保存した内容。
fn compacts(dir: &Path) -> impl Iterator<Item = Compact> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|e| e == EXTENSION))
        .filter_map(|entry| read_regular(entry.path()).ok())
        .filter_map(|bytes| decode_compact(&bytes))
}

/// 版 `version` を `dir` に書き、その名前を返す。同じ内容の版が既にあれば書かない。
pub(crate) fn save_version(dir: &Path, version: &Version) -> io::Result<String> {
    let (name, bytes) = encode_version(version);
    let file = format!("{name}.{VERSION_EXTENSION}");
    if read_regular(dir.join(&file)).ok().as_deref() != Some(bytes.as_slice()) {
        write_atomic(&dir.join(&file), &bytes)?;
    }
    Ok(name)
}

/// `dir` の版 `name`。無いか、読めないか、形が違えば `None`。
fn load_version(dir: &Path, name: &str) -> Option<Version> {
    decode_version(&read_version_file(dir, name)?)
}

fn read_version_file(dir: &Path, name: &str) -> Option<Vec<u8>> {
    read_regular(version_path(dir, name)?).ok()
}

fn version_path(dir: &Path, name: &str) -> Option<PathBuf> {
    // 名前はファイル名にするので、16 進の数字だけを受け付ける
    let hexadecimal = !name.is_empty() && name.bytes().all(|b| b.is_ascii_hexdigit());
    hexadecimal.then(|| dir.join(format!("{name}.{VERSION_EXTENSION}")))
}

/// 準備ファイルの読み込み中に通った行の記録(それを取った実行の版の名前ごと)を `dir` に書く。
///
/// 印、形式の版、記録の数と、記録ごとに版の名前、通ったファイルのパスの表、行の並びを並べ、最後に全体の
/// XXH64 を置く。
pub(crate) fn save_bootstrap(
    dir: &Path,
    records: &BTreeMap<String, Vec<(PathBuf, u32)>>,
) -> io::Result<()> {
    write_atomic(&dir.join(BOOTSTRAP_FILE), &codec::encode_bootstrap(records))
}

/// `dir` の、準備ファイルの読み込み中に通った行の記録(版の名前ごと)。無いか、読めないか、形が違えば空。
pub(crate) fn load_bootstrap(dir: &Path) -> BTreeMap<String, Vec<(PathBuf, u32)>> {
    read_regular(dir.join(BOOTSTRAP_FILE))
        .ok()
        .and_then(|bytes| codec::decode_bootstrap(&bytes))
        .unwrap_or_default()
}

/// `dir` の全てのテストファイルの、保存したテストが指す版の名前。
pub(crate) fn test_versions(dir: &Path) -> std::collections::HashSet<String> {
    compacts(dir)
        .flat_map(|compact| compact.tests.into_values().map(|e| e.version))
        .collect()
}

/// `dir` から、どのカバレッジからも準備ファイルの記録からも指されない版を消す。
pub(crate) fn forget_unused_versions(dir: &Path) -> io::Result<()> {
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    for compact in compacts(dir) {
        used.extend(compact.tests.into_values().map(|e| e.version));
        used.extend(compact.loads.into_keys());
        used.extend(compact.provided.into_values().map(|p| p.version));
    }
    used.extend(load_bootstrap(dir).into_keys());
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let unused = path.extension().is_some_and(|e| e == VERSION_EXTENSION)
            && path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_none_or(|stem| !used.contains(stem));
        if unused {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

/// `root` のプロジェクトに保存してある、テストファイル `test_files`(保存する形のパス)のカバレッジと
/// テストの外の記録、準備ファイルの記録と、それらが指す版。他のテストファイルのカバレッジは読まない。
pub fn load_saved<'p>(root: &Path, test_files: impl IntoIterator<Item = &'p Path>) -> Saved {
    let dir = dir(root);
    let mut saved = Saved::default();
    let mut wanted: Vec<String> = Vec::new();
    for test_file in test_files {
        let compact = load(&dir, test_file);
        let table: Vec<Arc<Path>> = compact
            .paths
            .iter()
            .map(|path| Arc::from(path.as_path()))
            .collect();
        for (id, entry) in &compact.tests {
            wanted.push(entry.version.clone());
            saved.tests.push(SavedTest {
                test_file: compact.test_file.clone(),
                id: id.clone(),
                version: entry.version.clone(),
                marked: entry.marked,
                hits: Compact::places(&table, &entry.lines),
            });
        }
        for (version, lines) in &compact.loads {
            wanted.push(version.clone());
            saved.loads.insert(
                (compact.test_file.clone(), version.clone()),
                Compact::places(&table, lines),
            );
        }
        for (id, labels) in &compact.labels {
            saved
                .labels
                .insert((compact.test_file.clone(), id.clone()), labels.clone());
        }
        for (id, provided) in &compact.provided {
            wanted.push(provided.version.clone());
            saved.provided.insert(
                (compact.test_file.clone(), id.clone()),
                Record {
                    version: provided.version.clone(),
                    hits: Compact::places(&table, &provided.lines),
                },
            );
        }
    }
    for (version, lines) in load_bootstrap(&dir) {
        let hits = lines
            .chunk_by(|a, b| a.0 == b.0)
            .map(|run| {
                let path: Arc<Path> = Arc::from(run[0].0.as_path());
                (path, run.iter().map(|&(_, line)| line).collect())
            })
            .collect();
        wanted.push(version.clone());
        saved.bootstrap.insert(version, hits);
    }
    wanted.sort();
    wanted.dedup();
    for name in wanted {
        if let Some(version) = load_version(&dir, &name) {
            saved.versions.insert(name, version);
        }
    }
    saved
}

/// 保存したテストファイル1つの、`ptest coverage` が読むもの。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoredFile {
    /// テストの ID(組ごとのテストは `[キー]` 付き)ごとの記録。
    pub tests: BTreeMap<String, StoredTest>,
    /// `#[CasesFrom]` のテスト関数の ID ごとの、最後に実行したときの組の `[キー]` の中身。
    pub labels: BTreeMap<String, Vec<String>>,
}

/// 保存したテスト1件の記録。通った行と進んだ側は保存する形のまま持ち、[`StoredTest::places`] で読む。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTest {
    /// 版の名前。
    pub version: String,
    /// 通ったファイルのパス(保存する形)の表。同じテストファイルの記録で共有する。
    paths: Arc<[Arc<Path>]>,
    /// 行と側の並び(保存する形)。
    encoded: Box<[u8]>,
}

/// テスト1件の、通った行と進んだ分岐の側。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Places {
    /// ファイル(保存する形のパス)ごとの、通った行。
    pub lines: Hits,
    /// ファイル(保存する形のパス)ごとの、進んだ分岐の側の番号。
    pub sides: Hits,
}

impl StoredTest {
    /// 通った行と進んだ分岐の側。
    pub fn places(&self) -> Places {
        // 読んだときに形を確かめてあるので、ここで読めないことはない
        let (lines, sides) =
            codec::decode_places(&self.encoded, self.paths.len()).unwrap_or_default();
        Places {
            lines: Compact::places(&self.paths, &lines),
            sides: Compact::places(&self.paths, &sides),
        }
    }
}

/// `root` のプロジェクトに保存してある、テストファイル `test_file`(保存する形のパス)の記録。無いか、読めないか、
/// 形が違えば空。何も書かない。
pub fn read_stored(root: &Path, test_file: &Path) -> StoredFile {
    let Some(decoded) = read_regular(dir(root).join(file_name(test_file)))
        .ok()
        .and_then(|bytes| codec::decode_lazily(&bytes))
        .filter(|decoded| decoded.test_file == test_file)
    else {
        return StoredFile::default();
    };
    let paths: Arc<[Arc<Path>]> = decoded
        .paths
        .iter()
        .map(|path| Arc::from(path.as_path()))
        .collect();
    StoredFile {
        tests: decoded
            .tests
            .into_iter()
            .map(|(id, (version, _, encoded))| {
                let test = StoredTest {
                    version,
                    paths: Arc::clone(&paths),
                    encoded,
                };
                (id, test)
            })
            .collect(),
        labels: decoded.labels,
    }
}

/// [`read_version`] の版の、ptest と php の版。版の `sources` のファイルごとに、`source`(パスと、[`pack_shape`] の形)を
/// 呼ぶ。`None` を返すときも、それまでに `source` を呼んでいることがある。
pub fn scan_version(
    root: &Path,
    name: &str,
    source: impl FnMut(&[u8], &[u8]),
) -> Option<(String, String)> {
    codec::scan_version(&read_version_file(&dir(root), name)?, source)
}

/// 名前 `name` の版を置くファイル。版の名前でなければ `None`。
pub fn version_file(root: &Path, name: &str) -> Option<PathBuf> {
    version_path(&dir(root), name)
}

/// `root` のプロジェクトに保存してある、名前 `name` の版。無いか読めなければ `None`。
pub fn read_version(root: &Path, name: &str) -> Option<Version> {
    load_version(&dir(root), name)
}

/// テストファイル `test_file`(保存する形のパス)のテスト `id` の、保存した版。
pub fn version_of(root: &Path, test_file: &Path, id: &str) -> Option<Version> {
    let dir = dir(root);
    let name = load(&dir, test_file).tests.get(id)?.version.clone();
    load_version(&dir, &name)
}

/// テストファイル `test_file`(保存する形のパス)のテスト `id` の版を、`version` に替える。
pub fn set_version(root: &Path, test_file: &Path, id: &str, version: &Version) -> io::Result<()> {
    let dir = dir(root);
    let mut saved = load(&dir, test_file);
    let name = save_version(&dir, version)?;
    match saved.tests.get_mut(id) {
        Some(entry) => entry.version = name,
        None => return Err(io::Error::from(io::ErrorKind::NotFound)),
    }
    save(&dir, &saved)
}

#[cfg(test)]
mod tests;
