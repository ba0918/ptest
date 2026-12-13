//! `--coverage` で取ったテスト単位のカバレッジの保存。
//!
//! テストファイル1つにつき1つのファイルを、`.ptest/coverage/` の下に置く。名前は、テストファイルのパス
//! (出力に使う形)の XXH64 で、中にもテストファイルのパスを持つ。中身は、テストの ID ごとの「通ったファイル
//! と行」である。形式は内部のもので、後で読むのは ptest 自身だけである。
//!
//! 書くときは、同じディレクトリの一時ファイルに書いてから名前を替える。最後に内容全体の XXH64 を置き、読む
//! ときに確かめる。途中で切れたものや形の違うものは、無いものとして扱う。

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use ptest_core::problem::Location;
use ptest_core::xxh64::{hex, xxh64};

use crate::library::PTEST_DIR;

/// `.ptest/` の下の、カバレッジを置くディレクトリ。計装済みコードと違い、実行のたびには消さない。
const DIR: &str = "coverage";

/// ファイルの初めに置く印。
const MAGIC: &[u8; 8] = b"ptestcov";

/// 形式の版。
const VERSION: u8 = 1;

/// 保存したファイルの拡張子。
const EXTENSION: &str = "cov";

/// テストファイル1つの、テスト単位のカバレッジ。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TestFileCoverage {
    /// テストファイル(出力に使う形のパス)。
    pub test_file: PathBuf,
    /// テストの ID(組ごとのテストは `[キー]` 付き)ごとの、通ったファイルと行。ファイルの順、行の順。
    pub tests: BTreeMap<String, Vec<Location>>,
}

/// [`TestFileCoverage`] と同じ内容を、通ったファイルを表の位置で持つ形。行ごとにパスを持たないので、保存と
/// 読み込みでパスを複製しない。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Compact {
    pub test_file: PathBuf,
    /// 通ったファイルのパス(出力に使う形)の表。
    pub paths: Vec<PathBuf>,
    /// テストの ID ごとの、(`paths` の位置, 行)。同じファイルのものは続けて並べ、その中は行の昇順。
    pub tests: BTreeMap<String, Vec<(u32, u32)>>,
}

impl Compact {
    fn of(coverage: &TestFileCoverage) -> Compact {
        let mut paths: Vec<PathBuf> = Vec::new();
        let mut positions: HashMap<&Path, u32> = HashMap::new();
        let mut tests = BTreeMap::new();
        for (id, places) in &coverage.tests {
            let mut entries = Vec::with_capacity(places.len());
            for place in places {
                let index = *positions.entry(&place.file).or_insert_with(|| {
                    paths.push(place.file.clone());
                    (paths.len() - 1) as u32
                });
                entries.push((index, place.line));
            }
            tests.insert(id.clone(), entries);
        }
        Compact {
            test_file: coverage.test_file.clone(),
            paths,
            tests,
        }
    }

    fn expand(self) -> TestFileCoverage {
        let paths = self.paths;
        TestFileCoverage {
            test_file: self.test_file,
            tests: self
                .tests
                .into_iter()
                .map(|(id, entries)| {
                    let places = entries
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

/// `dir` にある、テストファイル `test_file` のカバレッジ。無いか、読めないか、形が違えば空。
pub(crate) fn load(dir: &Path, test_file: &Path) -> Compact {
    fs::read(dir.join(file_name(test_file)))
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
    let name = file_name(&coverage.test_file);
    let (temporary, mut file) = temporary_file(dir)?;
    let written = file
        .write_all(&encode_compact(coverage))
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
    let Ok(entries) = fs::read_dir(dir(root)) else {
        return Vec::new();
    };
    let mut all: Vec<TestFileCoverage> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|e| e == EXTENSION))
        .filter_map(|entry| fs::read(entry.path()).ok())
        .filter_map(|bytes| decode(&bytes))
        .collect();
    all.sort_by(|a, b| a.test_file.cmp(&b.test_file));
    all
}

/// 保存する形にする。
pub fn encode(coverage: &TestFileCoverage) -> Vec<u8> {
    encode_compact(&Compact::of(coverage))
}

/// 保存した形を読む。途中で切れているか、形が違えば `None`。
pub fn decode(bytes: &[u8]) -> Option<TestFileCoverage> {
    decode_compact(bytes).map(Compact::expand)
}

/// 保存する形にする。
///
/// 印、版、テストファイルのパス、通ったファイルのパスの表、テストの数と、テストごとに ID、ファイルの数、
/// ファイルごとに表の位置、行の数、行(前の行との差)を並べ、最後に、それまでの全体の XXH64 を置く。数は
/// LEB128 の可変長、バイト列はその長さを前に置く。表には、どれかのテストが通ったファイルだけを置く。
fn encode_compact(coverage: &Compact) -> Vec<u8> {
    // 使われている表の位置を、書く表の位置に付け替える
    let mut used: Vec<Option<u32>> = vec![None; coverage.paths.len()];
    let mut written: Vec<&Path> = Vec::new();
    for &(index, _) in coverage.tests.values().flatten() {
        let slot = &mut used[index as usize];
        if slot.is_none() {
            *slot = Some(written.len() as u32);
            written.push(&coverage.paths[index as usize]);
        }
    }
    let mut out = MAGIC.to_vec();
    out.push(VERSION);
    put_bytes(&mut out, coverage.test_file.as_os_str().as_encoded_bytes());
    put_number(&mut out, written.len() as u64);
    for path in &written {
        put_bytes(&mut out, path.as_os_str().as_encoded_bytes());
    }
    put_number(&mut out, coverage.tests.len() as u64);
    for (id, entries) in &coverage.tests {
        put_bytes(&mut out, id.as_bytes());
        // 読むときは、同じファイルの続きで行の差が 0 以下のものを形の違いとして扱うので、そうなる並びなら
        // 並べ直し、重複と 0 行目を除く
        let readable = entries.iter().all(|e| e.1 > 0)
            && entries
                .windows(2)
                .all(|w| w[0].0 != w[1].0 || w[0].1 < w[1].1);
        let entries: std::borrow::Cow<'_, [(u32, u32)]> = if readable {
            entries.into()
        } else {
            let mut sorted: Vec<(u32, u32)> = entries.iter().copied().filter(|e| e.1 > 0).collect();
            sorted.sort_unstable();
            sorted.dedup();
            sorted.into()
        };
        let files: Vec<&[(u32, u32)]> = entries.chunk_by(|a, b| a.0 == b.0).collect();
        put_number(&mut out, files.len() as u64);
        for lines in files {
            let index = used[lines[0].0 as usize].unwrap_or(0);
            put_number(&mut out, u64::from(index));
            put_number(&mut out, lines.len() as u64);
            let mut previous = 0;
            for &(_, line) in lines {
                put_number(&mut out, u64::from(line.saturating_sub(previous)));
                previous = line;
            }
        }
    }
    let sum = xxh64(&out);
    out.extend_from_slice(&sum.to_le_bytes());
    out
}

fn decode_compact(bytes: &[u8]) -> Option<Compact> {
    let body_length = bytes.len().checked_sub(8)?;
    let (body, sum) = bytes.split_at(body_length);
    if xxh64(body).to_le_bytes() != sum {
        return None;
    }
    let mut reader = Reader { bytes: body, at: 0 };
    if reader.take(MAGIC.len())? != MAGIC || reader.take(1)? != [VERSION] {
        return None;
    }
    let test_file = PathBuf::from(OsString::from_vec(reader.bytes()?.to_vec()));
    let mut paths = Vec::new();
    for _ in 0..reader.number()? {
        paths.push(PathBuf::from(OsString::from_vec(reader.bytes()?.to_vec())));
    }
    let mut tests = BTreeMap::new();
    for _ in 0..reader.number()? {
        let id = String::from_utf8(reader.bytes()?.to_vec()).ok()?;
        let mut entries = Vec::new();
        for _ in 0..reader.number()? {
            let index = u32::try_from(reader.number()?)
                .ok()
                .filter(|i| (*i as usize) < paths.len())?;
            let mut line: u32 = 0;
            for _ in 0..reader.number()? {
                let step = u32::try_from(reader.number()?).ok().filter(|s| *s > 0)?;
                line = line.checked_add(step)?;
                entries.push((index, line));
            }
        }
        tests.insert(id, entries);
    }
    (reader.at == body.len()).then_some(Compact {
        test_file,
        paths,
        tests,
    })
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

    fn sample() -> TestFileCoverage {
        let mut tests = BTreeMap::new();
        tests.insert(
            "T\\a".to_owned(),
            vec![
                at("src/a.php", 3),
                at("src/a.php", 70000),
                at("src/b c.php", 1),
            ],
        );
        tests.insert("T\\b[x\n]y]".to_owned(), Vec::new());
        tests.insert("T\\c".to_owned(), vec![at("src/b c.php", 2)]);
        TestFileCoverage {
            test_file: PathBuf::from(OsString::from_vec(b"tests/a\n\xff.php".to_vec())),
            tests,
        }
    }

    #[test]
    fn saved_coverage_is_read_back_as_it_was() {
        let coverage = sample();

        assert_eq!(decode(&encode(&coverage)), Some(coverage));
    }

    #[test]
    fn saved_coverage_cut_short_or_changed_anywhere_is_not_read() {
        let bytes = encode(&sample());

        for end in 0..bytes.len() {
            assert_eq!(decode(&bytes[..end]), None, "{end}");
        }
        for at in 0..bytes.len() {
            let mut changed = bytes.clone();
            changed[at] ^= 0x10;
            assert_eq!(decode(&changed), None, "{at}");
        }
    }

    #[test]
    fn lines_given_out_of_order_or_twice_are_written_so_that_they_are_read_back() {
        let mut tests = BTreeMap::new();
        tests.insert("T\\a".to_owned(), vec![(0, 5), (1, 2), (0, 3), (0, 3)]);
        let coverage = Compact {
            test_file: PathBuf::from("tests/a.php"),
            paths: vec![PathBuf::from("src/a.php"), PathBuf::from("src/b.php")],
            tests,
        };

        let read = decode(&encode_compact(&coverage)).map(|c| c.tests);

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
        let coverage = Compact::of(&sample());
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
        save(dir.path(), &Compact::of(&coverage)).unwrap();
        let other = Path::new("tests/other.php");
        fs::copy(
            dir.path().join(file_name(&coverage.test_file)),
            dir.path().join(file_name(other)),
        )
        .unwrap();
        fs::write(dir.path().join(file_name(Path::new("tests/bad.php"))), b"x").unwrap();

        assert_eq!(load(dir.path(), &coverage.test_file).expand(), coverage);
        assert_eq!(load(dir.path(), other).tests, BTreeMap::new());
        assert_eq!(
            load(dir.path(), Path::new("tests/bad.php")).tests,
            BTreeMap::new()
        );
    }
}
