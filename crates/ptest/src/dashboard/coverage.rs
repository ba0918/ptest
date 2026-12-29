//! 保存したカバレッジを、テストのファイルごとにまとめて持ち、変わったものだけを読み直す。
//!
//! 記録は、取ったときのコードの形(版)での位置を指す。版のほとんどのファイルは今と同じ形なので、版ごとに、今と違う
//! ファイルの形だけを持つ。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use ptest_core::ReportTest;
use ptest_core::affected::select::same_minor;
use ptest_core::affected::shape::Shape;
use ptest_core::affected::version::{PTEST_VERSION, SourceEntry, stored_path};
use ptest_core::coverage::KnownCases;
use ptest_core::php_version::PhpFacts;
use ptest_core::unchanged::Look;
use ptest_core::xxh64::xxh64;
use ptest_runner::store::{self, Hit, Summary};

use crate::report::{Moved, Relocation, Wanted, uncovered};

/// 今の計装の対象の、保存する形のパスの XXH64 ごとの、今の形([`store::pack_shape`])。
pub trait Shapes {
    fn shape(&self, file: u64) -> Option<&Arc<[u8]>>;
    /// 全ての対象。
    fn all(&self) -> impl Iterator<Item = u64>;
}

/// 保存したカバレッジ。
#[derive(Default)]
pub struct Coverage {
    /// テストのファイル(出力に使う形のパス)ごと。
    parts: BTreeMap<PathBuf, Part>,
    versions: HashMap<u32, Version>,
    numbers: HashMap<String, u32>,
    next: u32,
    /// 同じ内容のものを1つにするための、持っているもの。
    shared: HashSet<Arc<[u8]>>,
    /// 最後に保存した日時。
    pub covered_at: Option<SystemTime>,
}

/// テストのファイル1つの分。
struct Part {
    /// 記録のファイルの名前。
    name: OsString,
    look: Look,
    /// 使える記録の件数。
    used: usize,
    /// 使える記録の無いテストの件数。
    missing: usize,
    /// 今あるテストの記録が指す版(使えないものを含む)。
    versions: Vec<u32>,
    /// ファイル、版の順。
    hits: Vec<Hit>,
}

impl Part {
    fn on(&self, file: u64) -> &[Hit] {
        let start = self.hits.partition_point(|hit| hit.path < file);
        let count = self.hits[start..].partition_point(|hit| hit.path == file);
        &self.hits[start..start + count]
    }
}

/// 記録を取ったときのコードの形。
struct Version {
    name: String,
    file: OsString,
    look: Look,
    /// ptest の版と PHP の minor 版が今と同じか。
    usable: bool,
    /// 今の対象と形の違うファイルの、記録を取ったときの形。そのときに無かったファイルは `None`。今の対象のうち、
    /// ここに無いものは、今と同じ形である。今の対象でないファイルのものも持つ。
    others: HashMap<u64, Option<Arc<[u8]>>>,
}

/// 記録を取ったときの、ファイル1つの形。
#[derive(PartialEq, Eq)]
enum Then<'v> {
    /// 今と同じ。
    Same,
    Other(&'v [u8]),
    Absent,
}

/// 保存したディレクトリの、ファイルの名前ごとの今の状態。
struct Listing {
    dir: PathBuf,
    files: HashMap<OsString, Look>,
    covered_at: Option<SystemTime>,
}

impl Listing {
    fn of(root: &Path) -> Listing {
        let mut listing = Listing {
            dir: store::dir(root),
            files: HashMap::new(),
            covered_at: None,
        };
        let looked = SystemTime::now();
        for entry in fs::read_dir(&listing.dir).into_iter().flatten().flatten() {
            let metadata = entry.metadata().ok();
            let name = entry.file_name();
            if Path::new(&name).extension() == Some(OsStr::new(store::EXTENSION)) {
                let modified = metadata.as_ref().and_then(|meta| meta.modified().ok());
                listing.covered_at = listing.covered_at.max(modified);
            }
            // リンクなどは、探すときに先を見る
            if metadata.as_ref().is_some_and(fs::Metadata::is_file) {
                listing
                    .files
                    .insert(name, Look::of(metadata.as_ref(), looked));
            }
        }
        listing
    }

    fn look(&self, name: &OsStr) -> Look {
        let found = self.files.get(name).copied();
        found.unwrap_or_else(|| Look::at(&self.dir.join(name)))
    }
}

/// 行と側の、通った数と分母と、記録の後に変わった関数の数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub lines: (u64, u64),
    pub sides: (u64, u64),
    pub stale: usize,
}

/// 数えるファイル1つ。
pub struct Counted<'f> {
    pub file: u64,
    /// 通過記録を置いた行。昇順。
    pub lines: &'f [u32],
    pub branches: usize,
    pub shape: &'f [u8],
    /// 名前のある関数の外の無名の関数の数。
    pub anonymous: usize,
}

impl Coverage {
    /// 使える記録の件数。
    pub fn used(&self) -> usize {
        self.parts.values().map(|part| part.used).sum()
    }

    /// 使える記録の無いテストの件数(`#[Skip]` のテストを除く)。
    pub fn missing(&self) -> usize {
        self.parts.values().map(|part| part.missing).sum()
    }

    /// 最後の [`Coverage::refresh`] の後に、記録と版のファイルが変わっていないか。
    pub fn is_current(&self, root: &Path) -> bool {
        let listing = Listing::of(root);
        let versions = self.versions.values();
        listing.covered_at == self.covered_at
            && (self.parts.values()).all(|part| part.look.still_as(&listing.look(&part.name)))
            && versions
                .into_iter()
                .all(|v| v.look.still_as(&listing.look(&v.file)))
    }

    /// 対象のファイルの形が、`before` から `now` に変わった(対象でないときは `None`)。
    pub fn reshape(&mut self, file: u64, before: Option<&Arc<[u8]>>, now: Option<&[u8]>) {
        if before.map(|shape| &shape[..]) == now {
            return;
        }
        for version in self.versions.values_mut().filter(|version| version.usable) {
            let then = match (version.others.get(&file), before) {
                (Some(then), _) => then.clone(),
                (None, Some(before)) => Some(Arc::clone(before)),
                (None, None) => None,
            };
            if then.is_some() && then.as_deref() == now {
                version.others.remove(&file);
            } else {
                version.others.insert(file, then);
            }
        }
    }

    /// 保存した記録を、`tests`(テストのファイルごとの、今あるテスト)と今あるファイルに合わせる。`changed` は、前に
    /// 呼んだ後にテストの変わったファイル。通った所が変わったかもしれないファイルを返す。
    pub fn refresh<'t>(
        &mut self,
        root: &Path,
        php: &PhpFacts,
        shapes: &impl Shapes,
        tests: impl Iterator<Item = (PathBuf, &'t [ReportTest])>,
        changed: &HashSet<PathBuf>,
    ) -> HashSet<u64> {
        let listing = Listing::of(root);
        self.covered_at = listing.covered_at;
        let reader = Reader {
            root,
            php,
            shapes,
            listing: &listing,
        };
        let mut moved: HashSet<u64> = HashSet::new();
        let mut reread: HashSet<u32> = HashSet::new();
        let numbers: Vec<u32> = self.versions.keys().copied().collect();
        for number in numbers {
            let version = &self.versions[&number];
            if version.look.still_as(&listing.look(&version.file)) {
                continue;
            }
            let read = reader.version(&version.name, &mut self.shared);
            let same = (read.usable, &read.others) == (version.usable, &version.others);
            if !same {
                reread.insert(number);
                let parts = self.parts.values().flat_map(|part| &part.hits);
                moved.extend(
                    parts
                        .filter(|hit| hit.version == number)
                        .map(|hit| hit.path),
                );
            }
            self.versions.insert(number, read);
        }
        let mut before = std::mem::take(&mut self.parts);
        for (test_file, tests) in tests {
            let part = before.remove(&test_file);
            let part = match part {
                Some(part)
                    if part.look.still_as(&listing.look(&part.name))
                        && !changed.contains(&test_file)
                        && !part.versions.iter().any(|v| reread.contains(v)) =>
                {
                    part
                }
                before => {
                    let part = self.gather(&reader, &test_file, tests);
                    let none = Vec::new();
                    let before = before.as_ref().map_or(&none, |part| &part.hits);
                    self.differing(before, &part.hits, &mut moved);
                    part
                }
            };
            self.parts.insert(test_file, part);
        }
        for part in before.values() {
            moved.extend(part.hits.iter().map(|hit| hit.path));
        }
        drop(before);
        let parts = self.parts.values().flat_map(|part| &part.versions);
        let used: HashSet<u32> = parts.copied().collect();
        self.versions.retain(|number, _| used.contains(number));
        self.numbers.retain(|_, number| used.contains(number));
        self.shared.retain(|shared| Arc::strong_count(shared) > 1);
        self.shared.shrink_to_fit();
        moved
    }

    /// テストのファイル `test_file` の記録を読む。
    fn gather(
        &mut self,
        reader: &Reader<'_, impl Shapes>,
        test_file: &Path,
        tests: &[ReportTest],
    ) -> Part {
        let stored = stored_path(reader.root, test_file);
        let name = OsString::from(store::file_name(&stored));
        let mut claims = Claims::of(tests);
        let mut versions = Vec::new();
        let mut used = 0;
        let (look, summary) =
            store::summarize(&reader.listing.dir.join(&name), &stored, |id, version| {
                let claim = claims.claim(id)?;
                let number = self.number(reader, version);
                if !versions.contains(&number) {
                    versions.push(number);
                }
                if !self.versions[&number].usable {
                    return None;
                }
                used += 1;
                claims.take(claim, id);
                Some(number)
            });
        let mut summary = summary.unwrap_or_else(|| {
            // 途中まで使った記録も、無いものとして扱う
            claims = Claims::of(tests);
            used = 0;
            Summary::default()
        });
        for hit in &mut summary.hits {
            hit.share(&mut self.shared);
        }
        summary.hits.shrink_to_fit();
        Part {
            name,
            look,
            used,
            missing: claims.missing(tests, &summary.labels),
            versions,
            hits: summary.hits,
        }
    }

    /// 名前 `name` の版の番号。初めての版なら読む。
    fn number(&mut self, reader: &Reader<'_, impl Shapes>, name: &str) -> u32 {
        if let Some(&number) = self.numbers.get(name) {
            return number;
        }
        let number = self.next;
        self.next += 1;
        self.numbers.insert(name.to_owned(), number);
        let version = reader.version(name, &mut self.shared);
        self.versions.insert(number, version);
        number
    }

    /// `before` と `now`(どちらもファイル、版の順)で、通った所か、記録を取ったときの形の違うファイルを、`moved` に
    /// 足す。
    fn differing(&self, before: &[Hit], now: &[Hit], moved: &mut HashSet<u64>) {
        let (mut before, mut now) = (before, now);
        while let Some(file) = [before, now]
            .iter()
            .filter_map(|hits| hits.first().map(|hit| hit.path))
            .min()
        {
            let of = |hits: &mut &[Hit]| {
                let count = hits.iter().take_while(|hit| hit.path == file).count();
                let (these, rest) = hits.split_at(count);
                *hits = rest;
                these.len()
            };
            let (old, new) = (before, now);
            let (old, new) = (&old[..of(&mut before)], &new[..of(&mut now)]);
            let same = old.len() == new.len()
                && old.iter().zip(new).all(|(a, b)| {
                    a.has_same_places(b) && self.then(a.version, file) == self.then(b.version, file)
                });
            if !same {
                moved.insert(file);
            }
        }
    }

    fn then(&self, version: u32, file: u64) -> Then<'_> {
        let version = self.versions.get(&version);
        match version.and_then(|version| version.others.get(&file)) {
            None => Then::Same,
            Some(Some(shape)) => Then::Other(shape),
            Some(None) => Then::Absent,
        }
    }

    /// `files` を、それぞれ数える。
    pub fn count(&self, files: &[Counted<'_>]) -> Vec<Counts> {
        let mut hits: Vec<Vec<&Hit>> = files.iter().map(|_| Vec::new()).collect();
        let at: HashMap<u64, usize> = (files.iter().enumerate())
            .map(|(at, counted)| (counted.file, at))
            .collect();
        for part in self.parts.values() {
            if files.len() * 16 < part.hits.len() {
                for (counted, hits) in files.iter().zip(&mut hits) {
                    hits.extend(part.on(counted.file));
                }
            } else {
                for hit in &part.hits {
                    if let Some(&at) = at.get(&hit.path) {
                        hits[at].push(hit);
                    }
                }
            }
        }
        (files.iter().zip(&hits))
            .map(|(counted, hits)| self.counts(counted, hits))
            .collect()
    }

    fn counts(&self, counted: &Counted<'_>, hits: &[&Hit]) -> Counts {
        let same = |hit: &&Hit| self.then(hit.version, counted.file) == Then::Same;
        if !hits.iter().all(same) {
            let shape = store::unpack_shape(counted.shape).unwrap_or_default();
            let moved = self.moved_by(counted.file, &shape, hits.iter().copied());
            let found = uncovered(counted.lines, counted.branches, &shape, &moved);
            let outside = usize::from(moved.stale_outside) * counted.anonymous;
            return Counts {
                lines: found.line_ratio,
                sides: found.side_ratio,
                stale: found.stale.len() + outside,
            };
        }
        // 形が同じなら、位置を移さずに数えられる
        let mut lines = vec![false; counted.lines.len()];
        let mut sides = vec![false; counted.branches * 2];
        for hit in hits {
            let (hit_lines, hit_sides) = hit.places();
            for line in hit_lines {
                if let Ok(at) = counted.lines.binary_search(&line) {
                    lines[at] = true;
                }
            }
            for (side, _) in hit_sides {
                if let Some(side) = sides.get_mut(side as usize) {
                    *side = true;
                }
            }
        }
        let count = |all: &[bool]| {
            let covered = all.iter().filter(|covered| **covered).count();
            (covered as u64, all.len() as u64)
        };
        Counts {
            lines: count(&lines),
            sides: count(&sides),
            stale: 0,
        }
    }

    /// ファイル `file`(今の形 `shape`)の記録を、今の位置に移したもの。テストの ID は持たない。
    pub fn moved(&self, file: u64, shape: &Shape) -> Moved {
        let hits = self.parts.values().flat_map(|part| part.on(file));
        self.moved_by(file, shape, hits)
    }

    fn moved_by<'h>(&self, file: u64, shape: &Shape, hits: impl Iterator<Item = &'h Hit>) -> Moved {
        let mut relocations = HashMap::new();
        let mut moved = Moved::default();
        for hit in hits {
            let relocation = self.relocation(&mut relocations, hit.version, file, shape);
            if let Some(relocation) = relocation {
                let (lines, sides) = hit.places();
                relocation.add_counted(&mut moved, &lines, &sides);
            }
        }
        moved
    }

    /// 版 `version` で記録したファイル `file` の、位置の移し方。そのときに無かったファイルなら `None`。
    fn relocation<'r>(
        &self,
        relocations: &'r mut HashMap<u32, Option<Relocation>>,
        version: u32,
        file: u64,
        now: &Shape,
    ) -> Option<&'r Relocation> {
        relocations
            .entry(version)
            .or_insert_with(|| match self.then(version, file) {
                Then::Same => Some(Relocation::new(&recorded(now.clone()), now)),
                Then::Other(before) => {
                    let before = store::unpack_shape(before)?;
                    Some(Relocation::new(&recorded(before), now))
                }
                Then::Absent => None,
            })
            .as_ref()
    }

    /// ファイル `file`(今の形 `shape`)を通ったテストを、記録から読む。`tests` は、テストのファイルごとの今あるテスト。
    pub fn tests_of<'t>(
        &self,
        root: &Path,
        file: u64,
        shape: &Shape,
        tests: impl Fn(&Path) -> Option<&'t [ReportTest]>,
        wanted: Wanted,
    ) -> Moved {
        let mut relocations = HashMap::new();
        let mut moved = Moved::default();
        let mut ordinal = 0;
        for (test_file, part) in &self.parts {
            if part.on(file).is_empty() {
                continue;
            }
            let Some(tests) = tests(test_file) else {
                continue;
            };
            let claims = Claims::of(tests);
            // 終わりまで読めるまで、記録が壊れていないか分からない
            let mut found = Vec::new();
            let read = store::places_in(
                &store::dir(root).join(&part.name),
                &stored_path(root, test_file),
                file,
                |id, version| {
                    claims.claim(id)?;
                    let number = *self.numbers.get(version)?;
                    self.versions[&number].usable.then_some(number)
                },
                |id, version, lines, sides| {
                    found.push((id.to_owned(), version, lines.to_vec(), sides.to_vec()));
                },
            );
            if read.is_none() {
                // 画面を作った後に壊れた記録は、起動し直したときと同じく、無いものとして扱う
                continue;
            }
            for (id, version, lines, sides) in &found {
                let relocation = self.relocation(&mut relocations, *version, file, shape);
                if let Some(relocation) = relocation {
                    let test = (ordinal, id.as_str());
                    relocation.add_lines(&mut moved, test, lines, wanted);
                    relocation.add_sides(&mut moved, test, sides, wanted);
                }
                ordinal += 1;
            }
        }
        moved
    }
}

fn recorded(shape: Shape) -> SourceEntry {
    SourceEntry {
        outside: shape.outside,
        functions: shape.functions,
        outside_statements: shape.outside_statements,
        outside_branches: shape.outside_branches,
        names: Vec::new(),
    }
}

/// 版を読むのに要るもの。
struct Reader<'r, S> {
    root: &'r Path,
    php: &'r PhpFacts,
    shapes: &'r S,
    listing: &'r Listing,
}

impl<S: Shapes> Reader<'_, S> {
    /// 名前 `name` の版。
    fn version(&self, name: &str, shared: &mut HashSet<Arc<[u8]>>) -> Version {
        let path = store::version_file(self.root, name);
        // 版の名前でなければ、ファイルは無い
        let file = path.as_deref().and_then(Path::file_name);
        let file = file.unwrap_or(OsStr::new(name)).to_owned();
        // 読む前に見る。読んでいる間に変われば、次に見たときに違う
        let look = Look::at(&self.listing.dir.join(&file));
        let mut others = HashMap::new();
        let mut same = HashSet::new();
        let versions = store::scan_version(self.root, name, |path, shape| {
            let path = xxh64(path);
            if self.shapes.shape(path).is_some_and(|now| **now == *shape) {
                same.insert(path);
                return;
            }
            let shape = match shared.get(shape) {
                Some(shared) => Arc::clone(shared),
                None => {
                    let shape: Arc<[u8]> = shape.into();
                    shared.insert(Arc::clone(&shape));
                    shape
                }
            };
            others.insert(path, Some(shape));
        });
        let usable = versions.is_some_and(|(ptest, php)| {
            ptest == PTEST_VERSION && same_minor(&php, &self.php.version)
        });
        if usable {
            for file in self.shapes.all() {
                if !same.contains(&file) {
                    others.entry(file).or_insert(None);
                }
            }
            others.shrink_to_fit();
        } else {
            others = HashMap::new();
        }
        Version {
            name: name.to_owned(),
            file,
            look,
            usable,
            others,
        }
    }
}

/// 今あるテストの、記録の ID での見つけ方。
struct Claims<'t> {
    /// `#[CasesFrom]` でないテストの、組ごとの ID から、テストの位置へ。
    exact: HashMap<String, usize>,
    /// `#[CasesFrom]` のテストの ID から、テストの位置へ。
    from: HashMap<&'t str, usize>,
    /// テストごとの、使った記録の件数。
    used: Vec<usize>,
    /// `#[CasesFrom]` のテストの、使った記録の ID。
    cases: HashSet<String>,
}

impl<'t> Claims<'t> {
    fn of(tests: &'t [ReportTest]) -> Claims<'t> {
        let mut claims = Claims {
            exact: HashMap::new(),
            from: HashMap::new(),
            used: vec![0; tests.len()],
            cases: HashSet::new(),
        };
        for (at, test) in tests.iter().enumerate() {
            let id = &test.known.id;
            match &test.known.cases {
                KnownCases::None => {
                    claims.exact.insert(id.clone(), at);
                }
                KnownCases::Listed(labels) => {
                    let ids = labels.iter().map(|label| (format!("{id}[{label}]"), at));
                    claims.exact.extend(ids);
                }
                KnownCases::From => {
                    claims.from.insert(id, at);
                }
            }
        }
        claims
    }

    /// 記録 `id` を持つテスト。
    fn claim(&self, id: &str) -> Option<usize> {
        self.exact.get(id).copied().or_else(|| {
            let (name, _) = id.strip_suffix(']')?.split_once('[')?;
            self.from.get(name).copied()
        })
    }

    fn take(&mut self, test: usize, id: &str) {
        self.used[test] += 1;
        if !self.exact.contains_key(id) {
            self.cases.insert(id.to_owned());
        }
    }

    /// 使える記録の無いテストの件数。`labels` は、`#[CasesFrom]` のテストの、最後に実行したときの組。
    fn missing(&self, tests: &[ReportTest], labels: &BTreeMap<String, Vec<String>>) -> usize {
        let missing = |(test, &used): (&ReportTest, &usize)| match &test.known.cases {
            KnownCases::None => 1 - used,
            KnownCases::Listed(labels) => labels.len() - used,
            KnownCases::From => match labels.get(&test.known.id) {
                Some(labels) => labels
                    .iter()
                    .filter(|label| !self.cases.contains(&format!("{}[{label}]", test.known.id)))
                    .count(),
                // 組の一覧が無ければ、関数1つを1件と数える
                None => usize::from(used == 0),
            },
        };
        (tests.iter().zip(&self.used))
            .filter(|(test, _)| !test.skipped)
            .map(missing)
            .sum()
    }
}
