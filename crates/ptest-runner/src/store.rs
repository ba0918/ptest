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

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ptest_core::affected::select::{Hits, Record, Saved, SavedTest};
use ptest_core::affected::shape::FunctionShape;
use ptest_core::affected::version::{SourceEntry, TestEntry, Version};
use ptest_core::problem::Location;
use ptest_core::xxh64::{hex, xxh64};

use crate::library::PTEST_DIR;

/// `.ptest/` の下の、カバレッジを置くディレクトリ。計装済みコードと違い、実行のたびには消さない。
const DIR: &str = "coverage";

/// ファイルの初めに置く印。
const MAGIC: &[u8; 8] = b"ptestcov";

/// 形式の版。
const VERSION: u8 = 2;

/// 保存したファイルの拡張子。
const EXTENSION: &str = "cov";

/// 版のファイルの拡張子と、初めに置く印。
const VERSION_EXTENSION: &str = "ver";
const VERSION_MAGIC: &[u8; 8] = b"ptestver";

/// 準備ファイルの読み込み中に通った行を置くファイルと、初めに置く印。
const BOOTSTRAP_FILE: &str = "bootstrap.out";
const BOOTSTRAP_MAGIC: &[u8; 8] = b"ptestout";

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
fn file_name(test_file: &Path) -> String {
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
            "通常のファイルではありません",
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
        dir,
        &file_name(&coverage.test_file),
        &encode_compact(coverage),
    )
}

/// `bytes` を `dir` の `name` に、一時ファイルに書いてから名前を替えて書く。
fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let (temporary, mut file) = temporary_file(dir)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| fs::rename(&temporary, dir.join(name)));
    if written.is_err() {
        // 書きかけの一時ファイルを残さない(消せなくても、元のエラーを返す)
        let _ignored = fs::remove_file(&temporary);
    }
    written
}

/// `dir` にファイルを作って消せるかを確かめる(ディレクトリがあっても書き込めない場合がある)。
pub(crate) fn check_writable(dir: &Path) -> io::Result<()> {
    let (probe, _file) = temporary_file(dir)?;
    fs::remove_file(&probe)
}

/// `dir` に新しく作った一時ファイルと、その場所。既にあるもの(リンクを含む)は開かない。止まった前の
/// プロセスが残したものと名前がぶつかったら、別の名前で作り直す。
pub(crate) fn temporary_file(dir: &Path) -> io::Result<(PathBuf, fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut attempts = 0;
    loop {
        let path = dir.join(format!(
            "{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempts < 16 => {
                attempts += 1;
            }
            Err(error) => return Err(error),
        }
    }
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
    let mut all: Vec<TestFileCoverage> = compacts(&dir(root))
        .into_iter()
        .map(Compact::expand)
        .collect();
    all.sort_by(|a, b| a.test_file.cmp(&b.test_file));
    all
}

/// `dir` にある全てのテストファイルの保存した内容。
fn compacts(dir: &Path) -> Vec<Compact> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|e| e == EXTENSION))
        .filter_map(|entry| read_regular(entry.path()).ok())
        .filter_map(|bytes| decode_compact(&bytes))
        .collect()
}

/// 表の位置で持った行を、書く表の位置に付け替えるもの。
struct Table<'a> {
    paths: &'a [PathBuf],
    used: Vec<Option<u32>>,
    written: Vec<&'a Path>,
}

impl<'a> Table<'a> {
    fn new(paths: &'a [PathBuf]) -> Self {
        Table {
            paths,
            used: vec![None; paths.len()],
            written: Vec::new(),
        }
    }

    fn mark(&mut self, lines: &[(u32, u32)]) {
        for &(index, _) in lines {
            let slot = &mut self.used[index as usize];
            if slot.is_none() {
                *slot = Some(self.written.len() as u32);
                self.written.push(&self.paths[index as usize]);
            }
        }
    }

    /// 行の並びを書く: ファイルの数と、ファイルごとに表の位置、行の数、行(前の行との差)。
    fn put_lines(&self, out: &mut Vec<u8>, lines: &[(u32, u32)]) {
        // 読むときは、同じファイルの続きで行の差が 0 以下のものを形の違いとして扱うので、そうなる並びなら
        // 並べ直し、重複と 0 行目を除く
        let readable = lines.iter().all(|e| e.1 > 0)
            && lines
                .windows(2)
                .all(|w| w[0].0 != w[1].0 || w[0].1 < w[1].1);
        let lines: std::borrow::Cow<'_, [(u32, u32)]> = if readable {
            lines.into()
        } else {
            let mut sorted: Vec<(u32, u32)> = lines.iter().copied().filter(|e| e.1 > 0).collect();
            sorted.sort_unstable();
            sorted.dedup();
            sorted.into()
        };
        let files: Vec<&[(u32, u32)]> = lines.chunk_by(|a, b| a.0 == b.0).collect();
        put_number(out, files.len() as u64);
        for group in files {
            let index = self.used[group[0].0 as usize].unwrap_or(0);
            put_number(out, u64::from(index));
            put_number(out, group.len() as u64);
            let mut previous = 0;
            for &(_, line) in group {
                put_number(out, u64::from(line.saturating_sub(previous)));
                previous = line;
            }
        }
    }
}

/// 保存する形にする。
///
/// 印、形式の版、テストファイルのパス、通ったファイルのパスの表、テストの数と、テストごとに ID、版の名前、
/// 印の有無、行の並び、続いて読み込みの記録の数と、それぞれ版の名前と行の並び、`#[CasesFrom]` の記録の数と、
/// それぞれ ID、版の名前、行の並び、`#[CasesFrom]` の組の一覧の数と、それぞれ ID と組の `[キー]` の中身を並べ、最後に、それまでの全体の XXH64 を置く。数は LEB128 の可変長、
/// バイト列はその長さを前に置く。表には、どれかの行の並びにあるファイルだけを置く。
fn encode_compact(coverage: &Compact) -> Vec<u8> {
    let mut table = Table::new(&coverage.paths);
    for entry in coverage.tests.values() {
        table.mark(&entry.lines);
    }
    for lines in coverage.loads.values() {
        table.mark(lines);
    }
    for outside in coverage.provided.values() {
        table.mark(&outside.lines);
    }
    let mut out = MAGIC.to_vec();
    out.push(VERSION);
    put_bytes(&mut out, coverage.test_file.as_os_str().as_encoded_bytes());
    put_number(&mut out, table.written.len() as u64);
    for path in &table.written {
        put_bytes(&mut out, path.as_os_str().as_encoded_bytes());
    }
    put_number(&mut out, coverage.tests.len() as u64);
    for (id, entry) in &coverage.tests {
        put_bytes(&mut out, id.as_bytes());
        put_bytes(&mut out, entry.version.as_bytes());
        out.push(u8::from(entry.marked));
        table.put_lines(&mut out, &entry.lines);
    }
    put_number(&mut out, coverage.loads.len() as u64);
    for (version, lines) in &coverage.loads {
        put_bytes(&mut out, version.as_bytes());
        table.put_lines(&mut out, lines);
    }
    put_number(&mut out, coverage.provided.len() as u64);
    for (id, provided) in &coverage.provided {
        put_bytes(&mut out, id.as_bytes());
        put_bytes(&mut out, provided.version.as_bytes());
        table.put_lines(&mut out, &provided.lines);
    }
    put_number(&mut out, coverage.labels.len() as u64);
    for (id, labels) in &coverage.labels {
        put_bytes(&mut out, id.as_bytes());
        put_number(&mut out, labels.len() as u64);
        for label in labels {
            put_bytes(&mut out, label.as_bytes());
        }
    }
    let sum = xxh64(&out);
    out.extend_from_slice(&sum.to_le_bytes());
    out
}

fn decode_compact(bytes: &[u8]) -> Option<Compact> {
    let mut reader = Reader::checked(bytes, MAGIC)?;
    let test_file = PathBuf::from(OsString::from_vec(reader.bytes()?.to_vec()));
    let mut paths = Vec::new();
    for _ in 0..reader.number()? {
        paths.push(PathBuf::from(OsString::from_vec(reader.bytes()?.to_vec())));
    }
    let mut tests = BTreeMap::new();
    for _ in 0..reader.number()? {
        let id = reader.text()?;
        let version = reader.text()?;
        let marked = match reader.take(1)? {
            [0] => false,
            [1] => true,
            _ => return None,
        };
        let lines = reader.lines(paths.len())?;
        tests.insert(
            id,
            Entry {
                version,
                marked,
                lines,
            },
        );
    }
    let mut loads = BTreeMap::new();
    for _ in 0..reader.number()? {
        let version = reader.text()?;
        loads.insert(version, reader.lines(paths.len())?);
    }
    let mut provided = BTreeMap::new();
    for _ in 0..reader.number()? {
        let id = reader.text()?;
        provided.insert(
            id,
            Outside {
                version: reader.text()?,
                lines: reader.lines(paths.len())?,
            },
        );
    }
    let mut labels = BTreeMap::new();
    for _ in 0..reader.number()? {
        let id = reader.text()?;
        labels.insert(id, reader.names()?);
    }
    reader.finished().then_some(Compact {
        test_file,
        paths,
        tests,
        loads,
        provided,
        labels,
    })
}

/// 版の名前(内容の XXH64)と、保存する形。
pub fn encode_version(version: &Version) -> (String, Vec<u8>) {
    let mut out = VERSION_MAGIC.to_vec();
    out.push(VERSION);
    put_bytes(&mut out, version.ptest.as_bytes());
    put_bytes(&mut out, version.php.as_bytes());
    let names = |out: &mut Vec<u8>, names: &[String]| {
        put_number(out, names.len() as u64);
        for name in names {
            put_bytes(out, name.as_bytes());
        }
    };
    put_number(&mut out, version.sources.len() as u64);
    for (path, entry) in &version.sources {
        put_bytes(&mut out, path.as_os_str().as_encoded_bytes());
        out.extend_from_slice(&entry.outside.to_le_bytes());
        put_number(&mut out, entry.functions.len() as u64);
        for function in &entry.functions {
            put_bytes(&mut out, function.name.as_bytes());
            put_number(&mut out, u64::from(function.first));
            put_number(&mut out, u64::from(function.last));
            out.extend_from_slice(&function.body.to_le_bytes());
            out.push(u8::from(function.recorded));
        }
        names(&mut out, &entry.names);
    }
    put_number(&mut out, version.tests.len() as u64);
    for (path, entry) in &version.tests {
        put_bytes(&mut out, path.as_os_str().as_encoded_bytes());
        out.extend_from_slice(&entry.hash.to_le_bytes());
        out.push(u8::from(entry.test_file));
        names(&mut out, &entry.names);
    }
    put_number(&mut out, version.watched.len() as u64);
    for (path, hash) in &version.watched {
        put_bytes(&mut out, path.as_os_str().as_encoded_bytes());
        match hash {
            Some(hash) => {
                out.push(1);
                out.extend_from_slice(&hash.to_le_bytes());
            }
            None => out.push(0),
        }
    }
    let sum = xxh64(&out);
    out.extend_from_slice(&sum.to_le_bytes());
    (hex(sum), out)
}

/// 保存した版を読む。途中で切れているか、形が違えば `None`。
pub fn decode_version(bytes: &[u8]) -> Option<Version> {
    let mut reader = Reader::checked(bytes, VERSION_MAGIC)?;
    let mut version = Version {
        ptest: reader.text()?,
        php: reader.text()?,
        ..Version::default()
    };
    for _ in 0..reader.number()? {
        let path = reader.path()?;
        let outside = reader.u64()?;
        let mut functions = Vec::new();
        for _ in 0..reader.number()? {
            functions.push(FunctionShape {
                name: reader.text()?,
                first: u32::try_from(reader.number()?).ok()?,
                last: u32::try_from(reader.number()?).ok()?,
                body: reader.u64()?,
                recorded: reader.flag()?,
            });
        }
        let names = reader.names()?;
        version.sources.insert(
            path,
            SourceEntry {
                outside,
                functions,
                names,
            },
        );
    }
    for _ in 0..reader.number()? {
        let path = reader.path()?;
        let hash = reader.u64()?;
        let test_file = reader.flag()?;
        let names = reader.names()?;
        version.tests.insert(
            path,
            TestEntry {
                hash,
                test_file,
                names,
            },
        );
    }
    for _ in 0..reader.number()? {
        let path = reader.path()?;
        let hash = if reader.flag()? {
            Some(reader.u64()?)
        } else {
            None
        };
        version.watched.insert(path, hash);
    }
    reader.finished().then_some(version)
}

/// 版 `version` を `dir` に書き、その名前を返す。同じ内容の版が既にあれば書かない。
pub(crate) fn save_version(dir: &Path, version: &Version) -> io::Result<String> {
    let (name, bytes) = encode_version(version);
    let file = format!("{name}.{VERSION_EXTENSION}");
    if read_regular(dir.join(&file)).ok().as_deref() != Some(bytes.as_slice()) {
        write_atomic(dir, &file, &bytes)?;
    }
    Ok(name)
}

/// `dir` の版 `name`。無いか、読めないか、形が違えば `None`。
fn load_version(dir: &Path, name: &str) -> Option<Version> {
    // 名前はファイル名にするので、16 進の数字だけを受け付ける
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    read_regular(dir.join(format!("{name}.{VERSION_EXTENSION}")))
        .ok()
        .and_then(|bytes| decode_version(&bytes))
}

/// 準備ファイルの読み込み中に通った行の記録(それを取った実行の版の名前ごと)を `dir` に書く。
///
/// 印、形式の版、記録の数と、記録ごとに版の名前、通ったファイルのパスの表、行の並びを並べ、最後に全体の
/// XXH64 を置く。
pub(crate) fn save_bootstrap(
    dir: &Path,
    records: &BTreeMap<String, Vec<(PathBuf, u32)>>,
) -> io::Result<()> {
    let mut out = BOOTSTRAP_MAGIC.to_vec();
    out.push(VERSION);
    put_number(&mut out, records.len() as u64);
    for (version, lines) in records {
        let mut paths: Vec<PathBuf> = Vec::new();
        let mut positions: HashMap<&Path, u32> = HashMap::new();
        let mut entries = Vec::with_capacity(lines.len());
        for (path, line) in lines {
            let index = *positions.entry(path).or_insert_with(|| {
                paths.push(path.clone());
                (paths.len() - 1) as u32
            });
            entries.push((index, *line));
        }
        entries.sort_unstable();
        let mut table = Table::new(&paths);
        table.mark(&entries);
        put_bytes(&mut out, version.as_bytes());
        put_number(&mut out, table.written.len() as u64);
        for path in &table.written {
            put_bytes(&mut out, path.as_os_str().as_encoded_bytes());
        }
        table.put_lines(&mut out, &entries);
    }
    let sum = xxh64(&out);
    out.extend_from_slice(&sum.to_le_bytes());
    write_atomic(dir, BOOTSTRAP_FILE, &out)
}

/// `dir` の、準備ファイルの読み込み中に通った行の記録(版の名前ごと)。無いか、読めないか、形が違えば空。
pub(crate) fn load_bootstrap(dir: &Path) -> BTreeMap<String, Vec<(PathBuf, u32)>> {
    read_bootstrap(dir).unwrap_or_default()
}

fn read_bootstrap(dir: &Path) -> Option<BTreeMap<String, Vec<(PathBuf, u32)>>> {
    let bytes = read_regular(dir.join(BOOTSTRAP_FILE)).ok()?;
    let mut reader = Reader::checked(&bytes, BOOTSTRAP_MAGIC)?;
    let mut records = BTreeMap::new();
    for _ in 0..reader.number()? {
        let version = reader.text()?;
        let mut paths = Vec::new();
        for _ in 0..reader.number()? {
            paths.push(reader.path()?);
        }
        let lines = reader.lines(paths.len())?;
        records.insert(
            version,
            lines
                .into_iter()
                .map(|(index, line)| (paths[index as usize].clone(), line))
                .collect(),
        );
    }
    reader.finished().then_some(records)
}

/// `dir` の全てのテストファイルの、保存したテストが指す版の名前。
pub(crate) fn test_versions(dir: &Path) -> std::collections::HashSet<String> {
    compacts(dir)
        .into_iter()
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

fn put_number(out: &mut Vec<u8>, mut number: u64) {
    loop {
        let low = (number & 0x7f) as u8;
        number >>= 7;
        if number == 0 {
            out.push(low);
            return;
        }
        out.push(low | 0x80);
    }
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_number(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// 保存した形を前から読むもの。
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    /// 最後の8バイトの XXH64 と、初めの印 `magic` と形式の版を確かめて、その後ろから読むもの。
    fn checked(bytes: &'a [u8], magic: &[u8]) -> Option<Reader<'a>> {
        let body_length = bytes.len().checked_sub(8)?;
        let (body, sum) = bytes.split_at(body_length);
        if xxh64(body).to_le_bytes() != sum {
            return None;
        }
        let mut reader = Reader { bytes: body, at: 0 };
        if reader.take(magic.len())? != magic || reader.take(1)? != [VERSION] {
            return None;
        }
        Some(reader)
    }

    fn finished(&self) -> bool {
        self.at == self.bytes.len()
    }

    fn path(&mut self) -> Option<PathBuf> {
        Some(PathBuf::from(OsString::from_vec(self.bytes()?.to_vec())))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn flag(&mut self) -> Option<bool> {
        match self.take(1)? {
            [0] => Some(false),
            [1] => Some(true),
            _ => None,
        }
    }

    fn names(&mut self) -> Option<Vec<String>> {
        let mut names = Vec::new();
        for _ in 0..self.number()? {
            names.push(self.text()?);
        }
        Some(names)
    }

    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }

    /// 行の並び([`Table::put_lines`])。表の長さは `paths`。
    fn lines(&mut self, paths: usize) -> Option<Vec<(u32, u32)>> {
        let mut entries = Vec::new();
        for _ in 0..self.number()? {
            let index = u32::try_from(self.number()?)
                .ok()
                .filter(|i| (*i as usize) < paths)?;
            let mut line: u32 = 0;
            for _ in 0..self.number()? {
                let step = u32::try_from(self.number()?).ok().filter(|s| *s > 0)?;
                line = line.checked_add(step)?;
                entries.push((index, line));
            }
        }
        Some(entries)
    }

    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let taken = self.bytes.get(self.at..self.at.checked_add(length)?)?;
        self.at += length;
        Some(taken)
    }

    fn number(&mut self) -> Option<u64> {
        let mut number: u64 = 0;
        for shift in (0..64).step_by(7) {
            let byte = *self.take(1)?.first()?;
            number |= u64::from(byte & 0x7f).checked_shl(shift)?;
            if byte & 0x80 == 0 {
                return Some(number);
            }
        }
        None
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let length = usize::try_from(self.number()?).ok()?;
        self.take(length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(file: &str, line: u32) -> Location {
        Location {
            file: PathBuf::from(file),
            line,
        }
    }

    fn entry(version: &str, lines: &[(u32, u32)]) -> Entry {
        Entry {
            version: version.to_owned(),
            marked: version == "marked",
            lines: lines.to_vec(),
        }
    }

    fn sample() -> Compact {
        let mut tests = BTreeMap::new();
        tests.insert(
            "T\\a".to_owned(),
            entry("00ff", &[(0, 3), (0, 70000), (1, 1)]),
        );
        tests.insert("T\\b[x\n]y]".to_owned(), entry("marked", &[]));
        tests.insert("T\\c".to_owned(), entry("00ff", &[(1, 2)]));
        let mut provided = BTreeMap::new();
        provided.insert(
            "T\\c".to_owned(),
            Outside {
                version: "00ee".to_owned(),
                lines: vec![(2, 9)],
            },
        );
        Compact {
            test_file: PathBuf::from(OsString::from_vec(b"tests/a\n\xff.php".to_vec())),
            paths: vec![
                PathBuf::from("src/a.php"),
                PathBuf::from("src/b c.php"),
                PathBuf::from("../shared/c.php"),
            ],
            tests,
            loads: BTreeMap::from([
                ("00ee".to_owned(), vec![(0, 1)]),
                ("00ff".to_owned(), vec![(1, 5)]),
            ]),
            provided,
            labels: BTreeMap::from([("T\\c".to_owned(), vec!["0".to_owned(), "x]".to_owned()])]),
        }
    }

    #[test]
    fn saved_coverage_is_read_back_as_it_was() {
        let coverage = sample();

        assert_eq!(decode_compact(&encode_compact(&coverage)), Some(coverage));
    }

    #[test]
    fn saved_coverage_cut_short_or_changed_anywhere_is_not_read() {
        let bytes = encode_compact(&sample());

        for end in 0..bytes.len() {
            assert_eq!(decode_compact(&bytes[..end]), None, "{end}");
        }
        for at in 0..bytes.len() {
            let mut changed = bytes.clone();
            changed[at] ^= 0x10;
            assert_eq!(decode_compact(&changed), None, "{at}");
        }
    }

    #[test]
    fn saved_version_is_read_back_as_it_was_and_named_by_its_content() {
        let mut version = Version {
            ptest: "0.1.0".to_owned(),
            php: "8.5.13-dev".to_owned(),
            ..Version::default()
        };
        version.sources.insert(
            PathBuf::from("src/a.php"),
            SourceEntry {
                outside: 7,
                functions: vec![FunctionShape {
                    name: "A::f".to_owned(),
                    first: 3,
                    last: 9,
                    body: 11,
                    recorded: true,
                }],
                names: vec!["a".to_owned()],
            },
        );
        version.tests.insert(
            PathBuf::from("tests/A.php"),
            TestEntry {
                hash: 5,
                test_file: true,
                names: Vec::new(),
            },
        );
        version.watched.insert(PathBuf::from("composer.lock"), None);
        version.watched.insert(PathBuf::from("ptest.toml"), Some(3));

        let (name, bytes) = encode_version(&version);

        assert_eq!(decode_version(&bytes), Some(version.clone()));
        version.php = "8.5.14".to_owned();
        assert_ne!(encode_version(&version).0, name);
    }

    #[test]
    fn lines_given_out_of_order_or_twice_are_written_so_that_they_are_read_back() {
        let mut tests = BTreeMap::new();
        tests.insert(
            "T\\a".to_owned(),
            entry("01", &[(0, 5), (1, 2), (0, 3), (0, 3)]),
        );
        let coverage = Compact {
            test_file: PathBuf::from("tests/a.php"),
            paths: vec![PathBuf::from("src/a.php"), PathBuf::from("src/b.php")],
            tests,
            ..Compact::default()
        };

        let read = decode_compact(&encode_compact(&coverage)).map(|c| c.expand().tests);

        let mut expected = BTreeMap::new();
        expected.insert(
            "T\\a".to_owned(),
            vec![at("src/a.php", 3), at("src/a.php", 5), at("src/b.php", 2)],
        );
        assert_eq!(read, Some(expected));
    }

    #[test]
    fn existing_links_in_place_of_temporary_files_do_not_change_their_targets() {
        let dir = tempfile::tempdir().unwrap();
        let coverage = Compact::default();
        let outside = tempfile::NamedTempFile::new().unwrap();
        fs::write(outside.path(), b"keep").unwrap();
        let name = file_name(&coverage.test_file);
        for path in ["write-check.tmp".to_owned(), format!("{name}.tmp")] {
            std::os::unix::fs::symlink(outside.path(), dir.path().join(path)).unwrap();
        }
        check_writable(dir.path()).unwrap();
        save(dir.path(), &coverage).unwrap();
        assert_eq!(fs::read(outside.path()).unwrap(), b"keep");
    }

    #[test]
    fn temporary_file_of_a_write_that_failed_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let coverage = sample();
        let name = file_name(&coverage.test_file);
        // 名前を替える先がディレクトリなので、rename が失敗する
        fs::create_dir(dir.path().join(&name)).unwrap();

        assert!(save(dir.path(), &coverage).is_err());

        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn coverage_of_another_test_file_or_one_that_cannot_be_read_is_taken_as_absent() {
        let dir = tempfile::tempdir().unwrap();
        let coverage = sample();
        save(dir.path(), &coverage).unwrap();
        let other = Path::new("tests/other.php");
        fs::copy(
            dir.path().join(file_name(&coverage.test_file)),
            dir.path().join(file_name(other)),
        )
        .unwrap();
        fs::write(dir.path().join(file_name(Path::new("tests/bad.php"))), b"x").unwrap();

        assert_eq!(load(dir.path(), &coverage.test_file), coverage);
        assert_eq!(load(dir.path(), other).tests, BTreeMap::new());
        assert_eq!(
            load(dir.path(), Path::new("tests/bad.php")).tests,
            BTreeMap::new()
        );
    }
}
