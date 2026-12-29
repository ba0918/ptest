//! カバレッジ、版、準備ファイルの記録のバイナリ形式。
use super::{Compact, Entry, Outside};
use ptest_core::affected::shape::{FunctionShape, Shape};
use ptest_core::affected::version::{SourceEntry, TestEntry, Version};
use ptest_core::xxh64::{hex, xxh64};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

/// ファイルの初めに置く印。
pub(super) const MAGIC: &[u8; 8] = b"ptestcov";

/// 形式の版。
pub(super) const VERSION: u8 = 3;

const VERSION_MAGIC: &[u8; 8] = b"ptestver";
const BOOTSTRAP_MAGIC: &[u8; 8] = b"ptestout";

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
/// 印の有無、行の並び、進んだ分岐の側の並び(側の番号に 1 を足して、行の並びと同じ形)、続いて読み込みの記録の数と、それぞれ版の名前と行の並び、`#[CasesFrom]` の記録の数と、
/// それぞれ ID、版の名前、行の並び、`#[CasesFrom]` の組の一覧の数と、それぞれ ID と組の `[キー]` の中身を並べ、最後に、それまでの全体の XXH64 を置く。数は LEB128 の可変長、
/// バイト列はその長さを前に置く。表には、どれかの行の並びにあるファイルだけを置く。
pub(super) fn encode_compact(coverage: &Compact) -> Vec<u8> {
    let mut table = Table::new(&coverage.paths);
    for entry in coverage.tests.values() {
        table.mark(&entry.lines);
        table.mark(&entry.sides);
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
        // 側の番号は 0 から始まるので、行の並びと同じ形で書けるように 1 を足す
        let sides: Vec<(u32, u32)> = entry.sides.iter().map(|&(i, s)| (i, s + 1)).collect();
        table.put_lines(&mut out, &sides);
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

pub(super) fn decode_compact(bytes: &[u8]) -> Option<Compact> {
    let decoded = decode_with(bytes, |reader, paths| {
        let lines = reader.lines(paths)?;
        let sides = reader
            .lines(paths)?
            .into_iter()
            .map(|(i, s)| (i, s - 1))
            .collect();
        Some((lines, sides))
    })?;
    Some(Compact {
        test_file: decoded.test_file,
        paths: decoded.paths,
        tests: decoded
            .tests
            .into_iter()
            .map(|(id, (version, marked, (lines, sides)))| {
                let entry = Entry {
                    version,
                    marked,
                    lines,
                    sides,
                };
                (id, entry)
            })
            .collect(),
        loads: decoded.loads,
        provided: decoded.provided,
        labels: decoded.labels,
    })
}

/// 保存する形の全体を確かめて読んだもの。テストごとの行と側の並びは、読むときに渡した関数の返すもの `T`。
pub(super) struct Decoded<T> {
    pub test_file: PathBuf,
    pub paths: Vec<PathBuf>,
    /// テストの ID ごとの、版の名前、印の有無、行と側の並び。
    pub tests: BTreeMap<String, (String, bool, T)>,
    pub loads: BTreeMap<String, Vec<(u32, u32)>>,
    pub provided: BTreeMap<String, Outside>,
    pub labels: BTreeMap<String, Vec<String>>,
}

/// 保存する形を読む。テストごとの行と側の並びは `test`(読み手と、通ったファイルの表の長さを受け取る)で
/// 読む。形が違えば `None`。
fn decode_with<'a, T>(
    bytes: &'a [u8],
    mut test: impl FnMut(&mut Reader<'a>, usize) -> Option<T>,
) -> Option<Decoded<T>> {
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
        let places = test(&mut reader, paths.len())?;
        tests.insert(id, (version, marked, places));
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
    reader.finished().then_some(Decoded {
        test_file,
        paths,
        tests,
        loads,
        provided,
        labels,
    })
}

/// 保存する形を読む。テストごとの行と側の並びは、形を確かめて、保存する形のまま持つ([`decode_places`] で
/// 読む)。全てを一度に展開しないので、テストの多いファイルも、保存した大きさ程度のメモリで読める。
pub(super) fn decode_lazily(bytes: &[u8]) -> Option<Decoded<Box<[u8]>>> {
    decode_with(bytes, |reader, paths| {
        let start = reader.at;
        reader.each_line(paths, |_, _| {})?;
        reader.each_line(paths, |_, _| {})?;
        Some(reader.bytes[start..reader.at].into())
    })
}

/// (表の位置, 行か側の番号) の並び。
type Entries = Vec<(u32, u32)>;

/// [`decode_lazily`] で持ったテスト1件の行と側の並び `encoded` の、通った行と進んだ側。通ったファイルの表の
/// 長さは `paths`。
pub(super) fn decode_places(encoded: &[u8], paths: usize) -> Option<(Entries, Entries)> {
    let mut reader = Reader {
        bytes: encoded,
        at: 0,
    };
    let lines = reader.lines(paths)?;
    let mut sides = Vec::new();
    reader.each_line(paths, |i, s| sides.push((i, s - 1)))?;
    reader.finished().then_some((lines, sides))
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
        put_shape(
            &mut out,
            entry.outside,
            &entry.functions,
            [&entry.outside_statements, &entry.outside_branches],
        );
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

/// ファイル1つの形の、版の中での形。`outside` は、名前のある関数の外の文と分岐。
fn put_shape(out: &mut Vec<u8>, hash: u64, functions: &[FunctionShape], outside: [&[u32]; 2]) {
    let numbers = |out: &mut Vec<u8>, numbers: &[u32]| {
        put_number(out, numbers.len() as u64);
        for number in numbers {
            put_number(out, u64::from(*number));
        }
    };
    out.extend_from_slice(&hash.to_le_bytes());
    put_number(out, functions.len() as u64);
    for function in functions {
        put_bytes(out, function.name.as_bytes());
        put_number(out, u64::from(function.first));
        put_number(out, u64::from(function.last));
        out.extend_from_slice(&function.body.to_le_bytes());
        out.push(u8::from(function.recorded));
        numbers(out, &function.statements);
        numbers(out, &function.branches);
    }
    for places in outside {
        numbers(out, places);
    }
}

/// ファイル1つの形を、版の中での形([`scan_version`] が渡すもの)にする。版に入れないものは落ちる。
pub fn pack_shape(shape: &Shape) -> Vec<u8> {
    let mut out = Vec::new();
    let outside = [&shape.outside_statements[..], &shape.outside_branches];
    put_shape(&mut out, shape.outside, &shape.functions, outside);
    out
}

/// [`pack_shape`] で作ったものを戻す。
pub fn unpack_shape(packed: &[u8]) -> Option<Shape> {
    let mut reader = Reader {
        bytes: packed,
        at: 0,
    };
    let shape = reader.shape()?;
    reader.finished().then_some(shape)
}

/// 保存した版 `bytes` を、`sources` のファイルごとに `source`(パスと形)を呼びながら読む。ptest と php の版を返す。途中で
/// 切れているか、形が違えば `None`(それまでに `source` を呼んでいることがある)。
pub(super) fn scan_version(
    bytes: &[u8],
    mut source: impl FnMut(&[u8], &[u8]),
) -> Option<(String, String)> {
    let mut reader = Reader::checked(bytes, VERSION_MAGIC)?;
    let versions = (reader.text()?, reader.text()?);
    for _ in 0..reader.number()? {
        let path = reader.bytes()?;
        let start = reader.at;
        reader.skip_shape()?;
        let shape = &reader.bytes[start..reader.at];
        reader.skip_names()?;
        source(path, shape);
    }
    for _ in 0..reader.number()? {
        reader.bytes()?;
        reader.take(8)?;
        reader.flag()?;
        reader.skip_names()?;
    }
    for _ in 0..reader.number()? {
        reader.bytes()?;
        if reader.flag()? {
            reader.take(8)?;
        }
    }
    reader.finished().then_some(versions)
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
        let Shape {
            outside,
            functions,
            outside_statements,
            outside_branches,
            ..
        } = reader.shape()?;
        let names = reader.names()?;
        version.sources.insert(
            path,
            SourceEntry {
                outside,
                functions,
                outside_statements,
                outside_branches,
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

pub(super) fn encode_bootstrap(records: &BTreeMap<String, Vec<(PathBuf, u32)>>) -> Vec<u8> {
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
    out
}

pub(super) fn decode_bootstrap(bytes: &[u8]) -> Option<BTreeMap<String, Vec<(PathBuf, u32)>>> {
    let mut reader = Reader::checked(bytes, BOOTSTRAP_MAGIC)?;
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

pub(super) fn put_number(out: &mut Vec<u8>, mut number: u64) {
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

    fn skip_names(&mut self) -> Option<()> {
        for _ in 0..self.number()? {
            self.bytes()?;
        }
        Some(())
    }

    /// [`put_shape`] の形。
    fn shape(&mut self) -> Option<Shape> {
        let outside = self.u64()?;
        let mut functions = Vec::new();
        for _ in 0..self.number()? {
            functions.push(FunctionShape {
                name: self.text()?,
                first: u32::try_from(self.number()?).ok()?,
                last: u32::try_from(self.number()?).ok()?,
                body: self.u64()?,
                recorded: self.flag()?,
                statements: self.numbers()?,
                branches: self.numbers()?,
            });
        }
        Some(Shape {
            outside,
            functions,
            outside_statements: self.numbers()?,
            outside_branches: self.numbers()?,
            ..Shape::default()
        })
    }

    /// [`Reader::shape`] を、値を作らずに読み飛ばす。
    fn skip_shape(&mut self) -> Option<()> {
        let skip_numbers = |reader: &mut Self| {
            for _ in 0..reader.number()? {
                reader.number()?;
            }
            Some(())
        };
        self.take(8)?;
        for _ in 0..self.number()? {
            self.bytes()?;
            self.number()?;
            self.number()?;
            self.take(9)?;
            skip_numbers(self)?;
            skip_numbers(self)?;
        }
        skip_numbers(self)?;
        skip_numbers(self)
    }

    fn numbers(&mut self) -> Option<Vec<u32>> {
        let mut numbers = Vec::new();
        for _ in 0..self.number()? {
            numbers.push(u32::try_from(self.number()?).ok()?);
        }
        Some(numbers)
    }

    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }

    /// 行の並び([`Table::put_lines`])。表の長さは `paths`。
    fn lines(&mut self, paths: usize) -> Option<Vec<(u32, u32)>> {
        let mut entries = Vec::new();
        self.each_line(paths, |index, line| entries.push((index, line)))?;
        Some(entries)
    }

    /// 行の並びを読み、(表の位置, 行) ごとに `found` を呼ぶ。
    fn each_line(&mut self, paths: usize, mut found: impl FnMut(u32, u32)) -> Option<()> {
        for _ in 0..self.number()? {
            let index = u32::try_from(self.number()?)
                .ok()
                .filter(|i| (*i as usize) < paths)?;
            let mut line: u32 = 0;
            for _ in 0..self.number()? {
                let step = u32::try_from(self.number()?).ok().filter(|s| *s > 0)?;
                line = line.checked_add(step)?;
                found(index, line);
            }
        }
        Some(())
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
