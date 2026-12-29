//! 保存したカバレッジを、全体をメモリに置かずに前から読んで、テストのファイルごとにまとめる。
//!
//! 1つのテストのファイルの記録は数百 MB になることがあり、同じファイルを通るテストが多いと、同じ行の並びが何度も
//! 出てくる。前と同じ並びは、数に戻さずにバイト列のまま比べて読み飛ばす。

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek};
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use ptest_core::unchanged::Look;
use ptest_core::xxh64::{Stream, xxh64};

use super::codec::{MAGIC, VERSION, put_number};

/// 一度に読む大きさ。
const CHUNK: usize = 256 * 1024;

/// テストのファイル1つの記録をまとめたもの。
#[derive(Default)]
pub struct Summary {
    /// `path`、`version` の順。
    pub hits: Vec<Hit>,
    /// `#[CasesFrom]` のテスト関数の ID ごとの、最後に実行したときの組の `[キー]` の中身。
    pub labels: BTreeMap<String, Vec<String>>,
}

/// 1つの版で取った記録で、テストのどれかが、ファイル1つの中で通った所。
pub struct Hit {
    /// ファイルのパス(保存する形)の XXH64。
    pub path: u64,
    /// 渡した関数が返した、版の番号。
    pub version: u32,
    packed: Arc<[u8]>,
}

impl Hit {
    /// 通った行(昇順)と、進んだ側ごとのテストの数(側の番号の昇順)。
    pub fn places(&self) -> (Vec<u32>, Vec<(u32, u32)>) {
        let mut at = 0;
        let mut number = || {
            let mut value = 0;
            for shift in (0..35).step_by(7) {
                let byte = self.packed.get(at).copied().unwrap_or(0);
                at += 1;
                value |= u32::from(byte & 0x7f) << shift;
                if byte & 0x80 == 0 {
                    break;
                }
            }
            value
        };
        let mut lines = Vec::new();
        let mut line = 0;
        for _ in 0..number() {
            line += number();
            lines.push(line);
        }
        let mut sides = Vec::new();
        let mut side = 0;
        for _ in 0..number() {
            side += number();
            sides.push((side, number()));
        }
        (lines, sides)
    }

    /// 通った所と、側ごとのテストの数が、`other` と同じか。
    pub fn has_same_places(&self, other: &Hit) -> bool {
        self.packed == other.packed
    }

    /// 通った所を、`shared` にある同じ内容のものと共有する。無ければ足す。
    pub fn share(&mut self, shared: &mut HashSet<Arc<[u8]>>) {
        match shared.get(&self.packed) {
            Some(same) => self.packed = Arc::clone(same),
            None => {
                shared.insert(Arc::clone(&self.packed));
            }
        }
    }
}

/// ファイル `path` の、テストのファイル `test_file`(保存する形のパス)の記録をまとめる。テストの ID と版の名前を `version` に
/// 渡し、版の番号が返ったテストだけを使う。読めないか、形が違えば `None`(それまでに `version` を呼んでいることが
/// ある)。記録を開いたときの状態も返す。
pub fn summarize(
    path: &Path,
    test_file: &Path,
    version: impl FnMut(&str, &str) -> Option<u32>,
) -> (Look, Option<Summary>) {
    let Some((look, reader)) = Chunks::open(path) else {
        return (Look::at(path), None);
    };
    let summary = reader
        .verified()
        .and_then(|reader| summary(reader, test_file, version));
    (look, summary)
}

fn summary(
    mut reader: Chunks,
    test_file: &Path,
    mut version: impl FnMut(&str, &str) -> Option<u32>,
) -> Option<Summary> {
    let paths = reader.start(test_file)?;
    // 版の番号と、通ったファイルの表の位置ごとの、`places` の中の位置 + 1
    let mut versions: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut places: Vec<(u64, u32, Places)> = Vec::new();
    let mut id = Vec::new();
    for _ in 0..reader.number()? {
        id.clear();
        id.extend_from_slice(reader.bytes()?);
        let name = reader.bytes()?;
        let used = version(
            std::str::from_utf8(&id).ok()?,
            std::str::from_utf8(name).ok()?,
        );
        reader.flag()?;
        let Some(used) = used else {
            reader.skip_lists(paths.len())?;
            reader.skip_lists(paths.len())?;
            continue;
        };
        let known = versions.iter().position(|(number, _)| *number == used);
        let known = known.unwrap_or_else(|| {
            versions.push((used, vec![0; paths.len()]));
            versions.len() - 1
        });
        let table = &mut versions[known].1;
        for sides in [false, true] {
            for _ in 0..reader.number()? {
                let index = reader.index(paths.len())?;
                if table[index] == 0 {
                    places.push((paths[index], used, Places::default()));
                    table[index] = u32::try_from(places.len()).ok()?;
                }
                let place = &mut places[table[index] as usize - 1].2;
                if sides {
                    place
                        .sides
                        .read(&mut reader, |counts: &mut Vec<u32>, side, times| {
                            // 側の番号は、1 を足して保存してある
                            let at = side as usize - 1;
                            if counts.len() <= at {
                                counts.resize(at + 1, 0);
                            }
                            counts[at] += times;
                        })?;
                } else {
                    place
                        .lines
                        .read(&mut reader, |bits: &mut Vec<u64>, line, _| {
                            let word = line as usize / 64;
                            if bits.len() <= word {
                                bits.resize(word + 1, 0);
                            }
                            bits[word] |= 1 << (line % 64);
                        })?;
                }
            }
        }
    }
    let labels = reader.rest(paths.len())?;
    let mut hits: Vec<Hit> = places
        .into_iter()
        .map(|(path, version, places)| Hit {
            path,
            version,
            packed: places.packed(),
        })
        .collect();
    hits.sort_unstable_by_key(|hit| (hit.path, hit.version));
    Some(Summary { hits, labels })
}

/// ファイル1つの、テストが通った所を足したもの。
#[derive(Default)]
struct Places {
    /// 通った行のビット。
    lines: Merged<Vec<u64>>,
    /// 側ごとの、進んだテストの数。
    sides: Merged<Vec<u32>>,
}

/// 並びを足した `sum`。
#[derive(Default)]
struct Merged<T> {
    sum: T,
    /// 最後に読んだ並びと、それが続いた回数のうち、まだ足していないもの。
    last: Vec<u8>,
    times: u32,
}

impl<T> Merged<T> {
    fn read(&mut self, reader: &mut Chunks, add: impl Fn(&mut T, u32, u32)) -> Option<()> {
        // 並びは、数の個数の後にその個数の数を置いた形なので、前と同じバイト列で始まれば、同じ並びである
        if !self.last.is_empty() && reader.skips(&self.last)? {
            self.times += 1;
            return Some(());
        }
        self.flush(&add);
        let list = reader.list()?;
        self.last.clear();
        self.last.extend_from_slice(list);
        self.times = 1;
        // 行は回数を数えないので、足すのは1回でよい。側は、後で同じ並びが続いた回数と一緒に足す
        each(&self.last, |value| add(&mut self.sum, value, 0))
    }

    fn flush(&mut self, add: impl Fn(&mut T, u32, u32)) {
        let times = std::mem::take(&mut self.times);
        if times > 0 {
            // 読んだときに形を確かめてある
            let _checked = each(&self.last, |value| add(&mut self.sum, value, times));
        }
    }
}

impl Places {
    fn packed(mut self) -> Arc<[u8]> {
        self.sides.flush(|counts, side, times| {
            counts[side as usize - 1] += times;
        });
        let mut out = Vec::new();
        let count: u32 = self.lines.sum.iter().map(|word| word.count_ones()).sum();
        put_number(&mut out, u64::from(count));
        let mut before = 0;
        for (index, word) in self.lines.sum.iter().enumerate() {
            let mut word = *word;
            while word != 0 {
                let line = index as u64 * 64 + u64::from(word.trailing_zeros());
                put_number(&mut out, line - before);
                before = line;
                word &= word - 1;
            }
        }
        let sides = || (self.sides.sum.iter().enumerate()).filter(|(_, count)| **count > 0);
        put_number(&mut out, sides().count() as u64);
        let mut before = 0;
        for (side, count) in sides() {
            put_number(&mut out, side as u64 - before);
            put_number(&mut out, u64::from(*count));
            before = side as u64;
        }
        out.into()
    }
}

/// ファイル `path` の、テストのファイル `test_file` の記録のうち、`source`(保存する形のパスの XXH64)の中で通った所を、
/// テストごとに `visit`(テストの ID、版の番号、通った行、進んだ側)に渡す。`version` は [`summarize`] と同じ。最後まで
/// 読めなければ `None`(それまでに `visit` を呼んでいることがある)。
pub fn places_in(
    path: &Path,
    test_file: &Path,
    source: u64,
    mut version: impl FnMut(&str, &str) -> Option<u32>,
    mut visit: impl FnMut(&str, u32, &[u32], &[u32]),
) -> Option<()> {
    let (_, mut reader) = Chunks::open(path)?;
    let paths = reader.start(test_file)?;
    let mut id = Vec::new();
    for _ in 0..reader.number()? {
        id.clear();
        id.extend_from_slice(reader.bytes()?);
        let id = std::str::from_utf8(&id).ok()?;
        let name = reader.bytes()?;
        let used = version(id, std::str::from_utf8(name).ok()?);
        reader.flag()?;
        let mut found = [Vec::new(), Vec::new()];
        for (list, less) in found.iter_mut().zip([0, 1]) {
            for _ in 0..reader.number()? {
                let wanted = paths[reader.index(paths.len())?] == source;
                let values = reader.list()?;
                if wanted && used.is_some() {
                    each(values, |value| list.push(value - less))?;
                }
            }
        }
        if let Some(used) = used
            && found.iter().any(|list| !list.is_empty())
        {
            visit(id, used, &found[0], &found[1]);
        }
    }
    reader.rest(paths.len()).map(drop)
}

/// 数の並び `list`([`Chunks::list`])の値ごとに `found` を呼ぶ。
fn each(list: &[u8], mut found: impl FnMut(u32)) -> Option<()> {
    let mut at = 0;
    let mut next = || {
        let (number, length) = number_at(list.get(at..)?)?;
        at += length;
        u32::try_from(number).ok()
    };
    let mut value: u32 = 0;
    for _ in 0..next()? {
        value = value.checked_add(next().filter(|step| *step > 0)?)?;
        found(value);
    }
    Some(())
}

/// `bytes` の初めの数(LEB128)と、その長さ。
fn number_at(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut number = 0;
    for (length, byte) in bytes.iter().take(10).enumerate() {
        number |= u64::from(byte & 0x7f).checked_shl(length as u32 * 7)?;
        if byte & 0x80 == 0 {
            return Some((number, length + 1));
        }
    }
    None
}

/// 保存したファイルを、少しずつ読んで、終わりの XXH64 を確かめるもの。
struct Chunks {
    file: File,
    /// ファイルから読んで、まだ使っていないものは `at..`。
    buffer: Vec<u8>,
    at: usize,
    /// まだ読んでいない、XXH64 の前までの長さ。
    left: u64,
    sum: Stream,
}

impl Chunks {
    /// 通常のファイルでなければ開かない(FIFO などは、開くと止まることがある)。
    fn open(path: &Path) -> Option<(Look, Chunks)> {
        fs::metadata(path).ok()?.is_file().then_some(())?;
        let file = File::open(path).ok()?;
        let looked = SystemTime::now();
        let metadata = file.metadata().ok()?;
        let reader = Chunks {
            file,
            buffer: Vec::new(),
            at: 0,
            left: metadata.len().saturating_sub(8),
            sum: Stream::default(),
        };
        Some((Look::of(Some(&metadata), looked), reader))
    }

    /// 終わりの XXH64 が合っていれば、初めから読むもの。壊れた記録の中の数の大きさで、メモリを確保しないために使う。
    fn verified(mut self) -> Option<Chunks> {
        let left = self.left;
        while self.left > 0 {
            self.at = self.buffer.len();
            self.fill(1)?;
        }
        self.at = self.buffer.len();
        self.ended()?;
        self.file.rewind().ok()?;
        Some(Chunks {
            file: self.file,
            buffer: Vec::new(),
            at: 0,
            left,
            sum: Stream::default(),
        })
    }

    /// 全てを使い終えていて、終わりの XXH64 が、読んだものと合うか。合わなければ `None`。
    fn ended(&mut self) -> Option<()> {
        let used = self.left == 0 && self.at == self.buffer.len();
        let mut sum = [0; 8];
        self.file.read_exact(&mut sum).ok()?;
        (used && self.sum.finish() == u64::from_le_bytes(sum)).then_some(())
    }

    /// 使っていないものを、少なくとも `length` バイトにする。残りがそれより短ければ、残り全部。
    fn fill(&mut self, length: usize) -> Option<()> {
        while self.buffer.len() - self.at < length && self.left > 0 {
            self.buffer.drain(..self.at);
            self.at = 0;
            let start = self.buffer.len();
            let more = usize::try_from(self.left.min(CHUNK.max(length) as u64)).ok()?;
            self.buffer.resize(start + more, 0);
            self.file.read_exact(&mut self.buffer[start..]).ok()?;
            self.sum.update(&self.buffer[start..]);
            self.left -= more as u64;
        }
        Some(())
    }

    fn take(&mut self, length: usize) -> Option<&[u8]> {
        // 壊れた長さで、大きなメモリを確保しない
        if length as u64 > self.left + (self.buffer.len() - self.at) as u64 {
            return None;
        }
        self.fill(length)?;
        let taken = self.buffer.get(self.at..self.at + length)?;
        self.at += length;
        Some(taken)
    }

    fn number(&mut self) -> Option<u64> {
        if let Some(byte) = self.buffer.get(self.at)
            && byte & 0x80 == 0
        {
            self.at += 1;
            return Some(u64::from(*byte));
        }
        self.fill(10)?;
        let (number, length) = number_at(&self.buffer[self.at..])?;
        self.at += length;
        Some(number)
    }

    fn bytes(&mut self) -> Option<&[u8]> {
        let length = usize::try_from(self.number()?).ok()?;
        self.take(length)
    }

    fn flag(&mut self) -> Option<()> {
        matches!(self.take(1)?, [0 | 1]).then_some(())
    }

    /// 長さ `count` の表の位置。
    fn index(&mut self, count: usize) -> Option<usize> {
        usize::try_from(self.number()?).ok().filter(|i| *i < count)
    }

    /// 次が `bytes` なら、読み飛ばして真。
    fn skips(&mut self, bytes: &[u8]) -> Option<bool> {
        self.fill(bytes.len())?;
        let same = self.buffer[self.at..].starts_with(bytes);
        self.at += if same { bytes.len() } else { 0 };
        Some(same)
    }

    /// 数の個数と、その個数の数の並び。
    fn list(&mut self) -> Option<&[u8]> {
        let mut length = 0;
        let mut numbers: u64 = 1;
        while numbers > 0 {
            if self.buffer.len() - self.at < length + 10 {
                self.fill(length + 10)?;
            }
            let (number, more) = number_at(self.buffer.get(self.at + length..)?)?;
            if length == 0 {
                numbers = numbers.checked_add(number)?;
            }
            length += more;
            numbers -= 1;
        }
        self.take(length)
    }

    /// ファイルごとの並び([`Chunks::list`])を読み飛ばす。
    fn skip_lists(&mut self, paths: usize) -> Option<()> {
        for _ in 0..self.number()? {
            self.index(paths)?;
            self.list()?;
        }
        Some(())
    }

    /// 印から、通ったファイルのパスの表まで。`test_file` の記録でなければ `None`。
    fn start(&mut self, test_file: &Path) -> Option<Vec<u64>> {
        let head = self.take(MAGIC.len() + 1)?;
        let (magic, version) = head.split_at(MAGIC.len());
        (magic == MAGIC && version == [VERSION]).then_some(())?;
        (self.bytes()? == test_file.as_os_str().as_encoded_bytes()).then_some(())?;
        let mut paths = Vec::new();
        for _ in 0..self.number()? {
            paths.push(xxh64(self.bytes()?));
        }
        Some(paths)
    }

    /// テストの記録の後ろ。組の一覧を返す。
    fn rest(&mut self, paths: usize) -> Option<BTreeMap<String, Vec<String>>> {
        for _ in 0..self.number()? {
            self.bytes()?;
            self.skip_lists(paths)?;
        }
        for _ in 0..self.number()? {
            self.bytes()?;
            self.bytes()?;
            self.skip_lists(paths)?;
        }
        let mut labels = BTreeMap::new();
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).ok();
        for _ in 0..self.number()? {
            let id = text(self.bytes()?)?;
            let mut names = Vec::new();
            for _ in 0..self.number()? {
                names.push(text(self.bytes()?)?);
            }
            labels.insert(id, names);
        }
        self.ended()?;
        Some(labels)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::codec::encode_compact;
    use super::super::{Compact, Entry};
    use super::*;

    /// 1度に読む大きさより大きい記録。隣のテストどうしは、同じ所を通ることも、違う所を通ることもある。
    fn compact() -> Compact {
        const PATHS: u32 = 300;
        let paths = (0..PATHS)
            .map(|at| PathBuf::from(format!("src/f{at}.php")))
            .collect();
        let tests = (0..400_u32).map(|test| {
            let places = |step: u32| {
                let files = (0..PATHS).filter(move |file| (test / 3 + file) % step != 0);
                let of = move |file| {
                    let shift = if file % 7 == 0 { test % 5 } else { 0 };
                    (0..9).map(move |at| (file, 1 + shift + at * (1 + file)))
                };
                files.flat_map(of).collect()
            };
            let entry = Entry {
                version: format!("{:x}", test % 3),
                marked: false,
                lines: places(3),
                sides: places(4),
            };
            (format!("t{test:04}"), entry)
        });
        Compact {
            test_file: PathBuf::from("tests/a.php"),
            paths,
            tests: tests.collect(),
            labels: BTreeMap::from([("c".to_owned(), vec!["x".to_owned()])]),
            ..Compact::default()
        }
    }

    #[test]
    fn a_record_larger_than_one_read_is_summed_up_like_its_tests_one_by_one() {
        let compact = compact();
        let bytes = encode_compact(&compact);
        assert!(bytes.len() > 3 * CHUNK, "{}", bytes.len());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.cov");
        fs::write(&path, &bytes).unwrap();
        // 版 `2` の記録は使わない
        let version = |_: &str, name: &str| name.parse().ok().filter(|number| *number < 2);

        let (_, summary) = summarize(&path, Path::new("tests/a.php"), version);

        type Passed = (Vec<u32>, BTreeMap<u32, u32>);
        let mut expected: BTreeMap<(u64, u32), Passed> = BTreeMap::new();
        for entry in compact.tests.values() {
            let Some(number) = version("", &entry.version) else {
                continue;
            };
            let key = |file: u32| {
                let path = compact.paths[file as usize].as_os_str().as_encoded_bytes();
                (xxh64(path), number)
            };
            for &(file, line) in &entry.lines {
                expected.entry(key(file)).or_default().0.push(line);
            }
            for &(file, side) in &entry.sides {
                *expected
                    .entry(key(file))
                    .or_default()
                    .1
                    .entry(side)
                    .or_default() += 1;
            }
        }
        let summary = summary.unwrap();
        assert_eq!(summary.labels, compact.labels);
        assert_eq!(summary.hits.len(), expected.len());
        for (hit, ((file, version), (mut lines, sides))) in summary.hits.iter().zip(expected) {
            lines.sort_unstable();
            lines.dedup();
            assert_eq!((hit.path, hit.version), (file, version));
            assert_eq!(hit.places(), (lines, sides.into_iter().collect()));
        }
        for bad in [&bytes[..bytes.len() - 1], &[&bytes[..], b"x"].concat()] {
            fs::write(&path, bad).unwrap();
            assert!(
                summarize(&path, Path::new("tests/a.php"), version)
                    .1
                    .is_none()
            );
        }
        fs::write(&path, &bytes).unwrap();
        assert!(
            summarize(&path, Path::new("tests/b.php"), version)
                .1
                .is_none()
        );
    }

    #[test]
    fn a_record_with_a_damaged_number_is_rejected_before_its_tests_are_used() {
        fn number(number: u64) -> Vec<u8> {
            let mut out = Vec::new();
            put_number(&mut out, number);
            out
        }
        // 記録の中の他のバイト列と重ならない数
        const LINE: u32 = 0x12_3456;
        const SIDE: u32 = 0x15_4321;
        let entry = Entry {
            version: "0".to_owned(),
            marked: false,
            lines: vec![(0, LINE)],
            sides: vec![(0, SIDE)],
        };
        let good = encode_compact(&Compact {
            test_file: PathBuf::from("tests/a.php"),
            paths: vec![PathBuf::from("src/a.php")],
            tests: BTreeMap::from([("t".to_owned(), entry)]),
            ..Compact::default()
        });
        // 側は、1 を足して保存してある
        let (line, side) = (number(LINE.into()), number(u64::from(SIDE) + 1));
        let with = |from: &[u8], to: &[u8]| {
            let mut found = (0..good.len()).filter(|&at| good[at..].starts_with(from));
            let at = found.next().unwrap();
            assert_eq!(found.next(), None);
            [&good[..at], to, &good[at + from.len()..]].concat()
        };
        let longer = with(
            &[&[1], &line[..]].concat(),
            &[number(u64::MAX), line.clone()].concat(),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.cov");
        let read = |bytes: &[u8]| {
            fs::write(&path, bytes).unwrap();
            let mut used = 0;
            let (_, summary) = summarize(&path, Path::new("tests/a.php"), |_, _| {
                used += 1;
                Some(0)
            });
            (summary.is_some(), used)
        };

        assert_eq!(read(&good), (true, 1));
        for bad in [
            with(&line, &number(1 << 25)),
            with(&side, &number(1 << 22)),
            longer.clone(),
        ] {
            assert_eq!(read(&bad), (false, 0));
        }
        // XXH64 が合っていても、並びの長さはファイルの残りを超えられない
        let body = &longer[..longer.len() - 8];
        let sealed = [body, &xxh64(body).to_le_bytes()].concat();
        assert!(!read(&sealed).0);
    }
}
