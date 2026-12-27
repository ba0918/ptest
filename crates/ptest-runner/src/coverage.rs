//! `--coverage` の実行の準備と、通過記録の読み方。
//!
//! 計装済みコードと、元のファイルとの対応表を `.ptest/` の下に書く。ワーカーは、ptest の拡張を読み込み、
//! 対応表と通過記録の置き場の長さを `-d` で渡されて起動する。拡張は、php が対応表のファイルを読むときに、
//! 元のパスのまま計装済みコードをコンパイルさせる。計装済みコードと対応表は、実行のたびに作り直す。

mod lint;
mod reports;
use lint::lint;
pub use lint::lint_sources;
pub use reports::{Found, MarkFilter, Reports, THREAD_LINE, unavailable_in_fatal};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::worker::CoverageProcess;
use ptest_core::coverage::{CoveragePlan, Fingerprint};
use ptest_core::parallel;
use ptest_core::problem::{Problem, ProblemKind, path_text};
use ptest_core::xxh64::hex;

use crate::library::PTEST_DIR;

/// `.ptest/` の下の、計装済みコードと対応表を置くディレクトリ。実行のたびに消して作り直す。
const DIR: &str = "instrumented";

/// `ptest mutate` の計装済みコードと対応表を置くディレクトリ(`.ptest/` の下)。`--coverage` の実行と同時に
/// 動いても、互いのファイルを消さないように分ける。
const MUTATE_DIR: &str = "mutate";

/// `ptest mutate` のワーカーごとの通過記録の置き場のファイルを置く、計装済みコードのディレクトリの中の名前。
const HITS_DIR: &str = "hits";

/// 通過記録の置き場の長さの上限(ptest の拡張が受け付ける `ptest.records` の最大値)。
const MAX_RECORDS: u64 = i32::MAX as u64;

/// 準備ができた `--coverage` の実行。
pub struct Prepared {
    /// ワーカーを起動するときに足すもの。
    pub process: CoverageProcess,
    pub keys: KeyMap,
    /// 元のファイルも php がコンパイルできないので、計装の対象から外したファイル(出力に使う形)。1行も
    /// 実行されないので、カバレッジには関わらない。
    pub left_out: Vec<PathBuf>,
    /// 対応表に書いたファイル(別のプロセス用の対応表を、`.ptest/share/` に作り直すため)。
    pub entries: Vec<MapEntry>,
    /// 通過記録の置き場の長さ。
    pub records: u32,
    /// `ptest mutate` の計装か。
    pub mutate: bool,
}

/// 対応表の1件。
#[derive(Debug, Clone)]
pub struct MapEntry {
    /// 元のファイルの実体のパス。
    pub real: PathBuf,
    /// 計装済みコードのファイル。
    pub instrumented: PathBuf,
    pub original: Fingerprint,
    pub code: Fingerprint,
}

impl MapEntry {
    /// 拡張の対応表の1件の形(6つの欄を、それぞれ NUL で終えて並べる)。元のファイルを `real`、計装済みコードを
    /// `instrumented` のパスで書く。
    pub fn fields(&self, real: &Path, instrumented: &Path) -> Vec<u8> {
        let mut map = Vec::new();
        for field in [
            real.as_os_str().as_encoded_bytes(),
            instrumented.as_os_str().as_encoded_bytes(),
            self.original.length.to_string().as_bytes(),
            hex(self.original.hash).as_bytes(),
            self.code.length.to_string().as_bytes(),
            hex(self.code.hash).as_bytes(),
        ] {
            map.extend_from_slice(field);
            map.push(0);
        }
        map
    }
}

/// 準備に使うもの。
pub struct Setup<'a> {
    pub root: &'a Path,
    pub plan: &'a CoveragePlan,
    pub php: &'a str,
    /// ワーカーに足す `-d extension=` の値([`ptest_core::extension::ExtensionUse::load`])。
    pub load_extension: Option<&'a OsStr>,
    /// 計装済みコードの構文を確かめる php を、同時にいくつまで動かすか。
    pub processes: usize,
    /// `ptest mutate` の準備か(計装済みコードの置き場を分け、拡張に mutant の切り替えを有効にさせる)。
    pub mutate: bool,
}

/// 計装済みコードと対応表を書き、計装済みコードを php がコンパイルできるかを確かめる。計装の誤りで
/// コンパイルできないファイルがあるか、書けなければ、実行を中止する問題を返す。
pub fn prepare(setup: &Setup<'_>) -> Result<Prepared, Problem> {
    let name = if setup.mutate { MUTATE_DIR } else { DIR };
    let dir = setup.root.join(PTEST_DIR).join(name);
    let code = dir.join("code");
    let unwritable = |path: &Path, error: io::Error| {
        Problem::new(
            ProblemKind::Internal,
            format!(
                "Cannot write instrumented code to {} ({error}). Check write permissions on {PTEST_DIR}/.",
                path_text(&display(setup.root, path))
            ),
            Vec::new(),
        )
    };
    let parent = setup.root.join(PTEST_DIR);
    crate::library::reject_link(&parent).map_err(|e| unwritable(&parent, e))?;
    // 前の実行の計装済みコードは、ファイルが多いので、まず同時に消してから、残りをまとめて消す。リンクは
    // たどらない(リンクの先のファイルを消さない。`remove_dir_all` はリンクそのものだけを消す)
    let real_dir = |path: &Path| fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    if real_dir(&dir)
        && real_dir(&code)
        && let Ok(entries) = fs::read_dir(&code)
    {
        let old: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        parallel::each(setup.processes, old.len(), |index| {
            let _ignored = fs::remove_file(&old[index]);
        });
    }
    match fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(unwritable(&dir, error)),
    }
    fs::create_dir_all(&code).map_err(|e| unwritable(&code, e))?;
    // 検査用: 計装の誤りでコンパイルできなくなった場合を作るため、このファイルの計装済みのコードを壊す
    let broken = std::env::var_os("PTEST_BREAK_INSTRUMENTED").map(PathBuf::from);
    // ファイルを作る時間が大半で、同じディレクトリに同時に作っても速くならなかったので、順に書く
    let mut written = Vec::new();
    for (index, target) in setup.plan.targets.iter().enumerate() {
        let file = code.join(format!("{index}.php"));
        let mut code = std::borrow::Cow::from(target.code.as_slice());
        if broken.as_ref() == Some(&target.path) {
            code.to_mut().extend_from_slice(b"\n<?php (");
        }
        fs::write(&file, &code).map_err(|e| unwritable(&file, e))?;
        written.push((file, Fingerprint::of(&code)));
    }
    let files: Vec<&Path> = written.iter().map(|(file, _)| file.as_path()).collect();
    let left_out = lint(setup, &files)?;
    let excluded = exclusions(setup.plan, &left_out);
    let mut map = Vec::new();
    let mut entries = Vec::new();
    for (index, (target, (file, instrumented))) in
        setup.plan.targets.iter().zip(&written).enumerate()
    {
        if excluded[index] {
            continue;
        }
        let entry = MapEntry {
            real: target.real.clone(),
            instrumented: file.clone(),
            original: target.original,
            code: *instrumented,
        };
        map.extend(entry.fields(&entry.real, &entry.instrumented));
        entries.push(entry);
    }
    let map_file = dir.join("map");
    fs::write(&map_file, map).map_err(|e| unwritable(&map_file, e))?;
    let records = records(setup.plan)?;
    let mut settings = Vec::new();
    if let Some(load) = setup.load_extension {
        let mut setting = OsString::from("extension=");
        setting.push(load);
        settings.push(setting);
    }
    // php は `-d` の値を ini として読むので、利用者が決めたディレクトリの名前(`"` や `${...}` を含み得る)を
    // 値に入れない。ワーカーはプロジェクトのルートで起動するので、ルートからの相対パスで渡す
    settings.push(OsString::from(format!("ptest.map={PTEST_DIR}/{name}/map")));
    settings.push(OsString::from(format!("ptest.records={records}")));
    let mut hits_dir = None;
    if setup.mutate {
        settings.push(OsString::from("ptest.mutate=1"));
        // 読み込みが返事をせずに終わったワーカー(fatal error、`exit()`、上限時間、異常終了)の、読み込みの間に
        // 通った行を、本体が読むため
        let hits = dir.join(HITS_DIR);
        fs::create_dir_all(&hits).map_err(|e| unwritable(&hits, e))?;
        hits_dir = Some(format!("{PTEST_DIR}/{name}/{HITS_DIR}"));
    }
    Ok(Prepared {
        process: CoverageProcess {
            settings,
            records,
            reports: Reports::default(),
            hits_dir,
        },
        keys: KeyMap::from_exclusions(setup.plan, &excluded),
        left_out: left_out
            .iter()
            .map(|&i| setup.plan.targets[i].path.clone())
            .collect(),
        entries,
        records,
        mutate: setup.mutate,
    })
}

/// 通過記録の置き場の長さ(行と分岐の記録のキーの最大値に 1 を足したもの)。
fn records(plan: &CoveragePlan) -> Result<u32, Problem> {
    let largest = plan
        .targets
        .iter()
        .map(|t| u64::from(t.keys.last()))
        .max()
        .unwrap_or(0);
    let records = largest + 1;
    if records > MAX_RECORDS {
        return Err(Problem::new(
            ProblemKind::Internal,
            format!(
                "The combined line and branch count ({largest}) exceeds the ptest extension limit ({}). Narrow sources.",
                MAX_RECORDS - 1
            ),
            Vec::new(),
        ));
    }
    u32::try_from(records).map_err(|_| {
        Problem::new(
            ProblemKind::Internal,
            "Cannot determine coverage buffer size.".to_owned(),
            Vec::new(),
        )
    })
}

/// 出力に使う形のパス(`root` の中なら相対パス)。
fn display(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root).unwrap_or(path).to_path_buf()
}

/// 通過記録のキーから、ファイルと行か分岐の記録を引く表。
#[derive(Debug, Clone)]
pub struct KeyMap {
    /// 基準の番号の昇順。
    files: Vec<KeyedFile>,
}

/// キーが表すもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// 通過記録を置いた行。
    Line(u32),
    /// 分岐の記録の番号。
    Probe(u32),
}

/// [`KeyMap::places`]。前に引いたキーのファイルと、その行の一覧の位置を覚えておく。
pub struct Places<'a> {
    files: &'a [KeyedFile],
    file: usize,
    line: usize,
}

impl Places<'_> {
    /// [`KeyMap::place`] と同じ結果を返す。キーが前のキーより小さくても正しく引ける(そのときは探し直す)。
    pub fn place(&mut self, key: u32) -> Option<(usize, Place)> {
        let files = self.files;
        let here = |index: usize| {
            files.get(index).is_some_and(|file| file.base < key)
                && files.get(index + 1).is_none_or(|next| key <= next.base)
        };
        if !here(self.file) {
            let from = if files.get(self.file).is_some_and(|file| file.base < key) {
                self.file
            } else {
                0
            };
            self.file =
                (from + files[from..].partition_point(|file| file.base < key)).checked_sub(1)?;
            self.line = 0;
        }
        let file = &files[self.file];
        let line = key - file.base;
        if line > file.reserved {
            return file
                .probe(line)
                .map(|probe| (self.file, Place::Probe(probe)));
        }
        let lines = &file.lines;
        // 多くは、前の行の次の行。そうでなければ、前の行より後ろ(前のキーより小さければ初め)から探す
        if lines.get(self.line + 1) == Some(&line) {
            self.line += 1;
        } else {
            let from = if lines.get(self.line).is_some_and(|&l| l <= line) {
                self.line
            } else {
                0
            };
            self.line = from + lines[from..].partition_point(|&l| l < line);
        }
        (lines.get(self.line) == Some(&line)).then_some((self.file, Place::Line(line)))
    }
}

#[derive(Debug, Clone)]
struct KeyedFile {
    /// キーの基準の番号。
    base: u32,
    /// 出力に使う形のパス。
    path: PathBuf,
    /// 通過記録を置いた行。昇順。
    lines: Vec<u32>,
    /// 予約した行数(これより後ろのキーは分岐の記録)。
    reserved: u32,
    /// 分岐の記録ごとの、進んだと分かる分岐の側。
    probes: Vec<Vec<u32>>,
    /// 分岐の数。
    branches: u64,
    /// 表の全てのファイルの側を通した番号での、このファイルの側の番号の始まり。
    side_base: u64,
    /// `declare(ticks=...)` か `__halt_compiler()` があるので、計装の対象から外したファイルか。
    excluded: bool,
}

impl KeyedFile {
    /// 基準の番号からの差が `offset`(予約した行数より大きい)のキーの、分岐の記録の番号。
    fn probe(&self, offset: u32) -> Option<u32> {
        let probe = offset - self.reserved - 1;
        ((probe as usize) < self.probes.len()).then_some(probe)
    }
}

/// 拡張に渡す表と本体の逆引き表から同じファイルを除く。
fn exclusions(plan: &CoveragePlan, left_out: &[usize]) -> Vec<bool> {
    let mut excluded = vec![false; plan.targets.len()];
    for &index in left_out {
        if let Some(slot) = excluded.get_mut(index) {
            *slot = true;
        }
    }
    excluded
}

impl KeyMap {
    /// `plan` の対象のうち、位置が `left_out` のものを除いた表。
    pub fn new(plan: &CoveragePlan, left_out: &[usize]) -> KeyMap {
        Self::from_exclusions(plan, &exclusions(plan, left_out))
    }

    fn from_exclusions(plan: &CoveragePlan, excluded: &[bool]) -> KeyMap {
        let mut files: Vec<KeyedFile> = plan
            .targets
            .iter()
            .zip(excluded)
            .filter(|(_, skip)| !**skip)
            .map(|(t, _)| KeyedFile {
                base: t.keys.base(),
                path: t.path.clone(),
                lines: t.lines.clone(),
                reserved: t.keys.lines(),
                probes: t.probes.clone(),
                branches: t.branches.len() as u64,
                side_base: 0,
                excluded: t.excluded,
            })
            .collect();
        files.sort_by_key(|file| file.base);
        let mut side_base = 0;
        for file in &mut files {
            file.side_base = side_base;
            side_base += file.branches * 2;
        }
        KeyMap { files }
    }

    /// キー `key` のファイル(表の位置)と、行か分岐の記録。通過記録を置いた行のキーでも分岐の記録のキーでも
    /// なければ `None`。
    pub fn place(&self, key: u32) -> Option<(usize, Place)> {
        let index = self.files.partition_point(|file| file.base < key);
        let index = index.checked_sub(1)?;
        let file = &self.files[index];
        let line = key - file.base;
        if line > file.reserved {
            return file.probe(line).map(|probe| (index, Place::Probe(probe)));
        }
        file.lines
            .binary_search(&line)
            .is_ok()
            .then_some((index, Place::Line(line)))
    }

    /// 表の位置 `index` のファイルの分岐の記録 `probe` が書かれたときに、進んだと分かる側(ファイルの中の番号)。
    pub fn sides(&self, index: usize, probe: u32) -> &[u32] {
        &self.files[index].probes[probe as usize]
    }

    /// 表の位置 `index` のファイルの側 `side` の、表の全てのファイルを通した番号。
    pub fn side_number(&self, index: usize, side: u32) -> u64 {
        self.files[index].side_base + u64::from(side)
    }

    /// 表のファイルごとの、行と分岐の側の (通った数, 分母)。`covered` は通った行のキーのビット、`sides` は
    /// 進んだ側(表の全てのファイルを通した番号)のビット。表の位置の順。
    pub fn per_file(&self, covered: &[u64], sides: &[u64]) -> Vec<((u64, u64), (u64, u64))> {
        let set = |bits: &[u64], n: u64| {
            bits.get((n / 64) as usize)
                .is_some_and(|word| word & (1 << (n % 64)) != 0)
        };
        self.files
            .iter()
            .map(|file| {
                let lines = file
                    .lines
                    .iter()
                    .filter(|&&line| set(covered, u64::from(file.base + line)))
                    .count() as u64;
                let total = file.branches * 2;
                let taken = (file.side_base..file.side_base + total)
                    .filter(|&n| set(sides, n))
                    .count() as u64;
                ((lines, file.lines.len() as u64), (taken, total))
            })
            .collect()
    }

    /// キーを続けて引くためのもの。テスト1件の通過記録のキーは昇順に届くので、前のキーの位置から引く
    /// (キーごとに表全体を探すと、通った行の多い実行で、本体が結果を読む合間に時間がかかった)。
    pub fn places(&self) -> Places<'_> {
        Places {
            files: &self.files,
            file: 0,
            line: 0,
        }
    }

    /// 表の全てのファイルの、通過記録を置いた行の数。
    pub fn lines_total(&self) -> u64 {
        self.files.iter().map(|file| file.lines.len() as u64).sum()
    }

    /// 表の全てのファイルの、分岐の側の数。
    pub fn branches_total(&self) -> u64 {
        self.files.iter().map(|file| file.branches * 2).sum()
    }

    /// 表の位置 `index` のファイルの、出力に使う形のパス。
    pub fn path(&self, index: usize) -> &Path {
        &self.files[index].path
    }

    /// 表の位置 `index` のファイルが、計装の対象から外したファイル(`declare(ticks=...)` か
    /// `__halt_compiler()` がある)か。
    pub fn excluded(&self, index: usize) -> bool {
        self.files[index].excluded
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptest_core::coverage::Target;
    use ptest_core::instrument::KeySpace;

    fn plan(files: &[(&str, u64)]) -> CoveragePlan {
        let mut space = KeySpace::new();
        CoveragePlan {
            targets: files
                .iter()
                .map(|(path, lines)| Target {
                    path: PathBuf::from(path),
                    real: PathBuf::from(path),
                    original: Fingerprint::of(b""),
                    code: Vec::new(),
                    lines: (1..=u32::try_from(*lines).unwrap()).collect(),
                    branches: Vec::new(),
                    probes: Vec::new(),
                    keys: space.reserve(*lines).unwrap(),
                    mutations: None,
                    excluded: false,
                })
                .collect(),
            tests: Default::default(),
            took: Default::default(),
            short_tag_files: Vec::new(),
            sources: Vec::new(),
            links: Default::default(),
            excluded: Default::default(),
        }
    }

    #[test]
    fn excluded_files_leave_gaps_in_keys_but_not_in_file_indices() {
        let plan = plan(&[("a", 2), ("b", 2), ("c", 2), ("d", 2)]);
        let map = KeyMap::new(&plan, &[2, 0, 2]);
        assert_eq!(map.lines_total(), 4);
        assert_eq!(map.place(2), None);
        assert_eq!(map.place(3), Some((0, Place::Line(1))));
        assert_eq!(map.place(5), None);
        assert_eq!(map.place(8), Some((1, Place::Line(2))));
    }

    #[test]
    fn keys_are_read_back_as_the_file_and_the_line_they_were_made_from() {
        let plan = plan(&[("a.php", 3), ("b.php", 2)]);
        let keys = KeyMap::new(&plan, &[]);
        let key = |file: usize, line: u32| plan.targets[file].keys.key(line).unwrap();

        let read = |k: u32| {
            keys.place(k)
                .map(|(index, line)| (keys.path(index).to_path_buf(), line))
        };

        assert_eq!(
            read(key(0, 3)),
            Some((PathBuf::from("a.php"), Place::Line(3)))
        );
        assert_eq!(
            read(key(1, 1)),
            Some((PathBuf::from("b.php"), Place::Line(1)))
        );
        assert_eq!(read(0), None);
        assert_eq!(read(99), None);
    }

    #[test]
    fn keys_read_in_a_row_give_the_same_places_as_keys_read_one_by_one() {
        // 通過記録を置いた行: a(基準 0)は 2、5、6 行、b(基準 10)は 1、3 行、c(基準 20)は 4 行
        let keyed = |base: u32, path: &str, lines: &[u32]| KeyedFile {
            base,
            path: PathBuf::from(path),
            lines: lines.to_vec(),
            reserved: 9,
            probes: Vec::new(),
            branches: 0,
            side_base: 0,
            excluded: false,
        };
        let keys = KeyMap {
            files: vec![
                keyed(0, "a.php", &[2, 5, 6]),
                keyed(10, "b.php", &[1, 3]),
                keyed(20, "c.php", &[4]),
            ],
        };
        let ascending = [0, 1, 2, 3, 5, 6, 7, 10, 11, 12, 13, 15, 24, 25, 99];
        let out_of_order = [24, 2, 13, 13, 5, 0, 11];

        let mut in_a_row = keys.places();
        let ascending_places: Vec<_> = ascending.iter().map(|&k| in_a_row.place(k)).collect();
        let mut in_a_row = keys.places();
        let out_of_order_places: Vec<_> = out_of_order.iter().map(|&k| in_a_row.place(k)).collect();

        assert_eq!(
            ascending_places,
            vec![
                None,
                None,
                Some((0, Place::Line(2))),
                None,
                Some((0, Place::Line(5))),
                Some((0, Place::Line(6))),
                None,
                None,
                Some((1, Place::Line(1))),
                None,
                Some((1, Place::Line(3))),
                None,
                Some((2, Place::Line(4))),
                None,
                None
            ]
        );
        assert_eq!(
            out_of_order_places,
            vec![
                Some((2, Place::Line(4))),
                Some((0, Place::Line(2))),
                Some((1, Place::Line(3))),
                Some((1, Place::Line(3))),
                Some((0, Place::Line(5))),
                None,
                Some((1, Place::Line(1)))
            ]
        );
        for (keys_read, places) in [
            (&ascending[..], &ascending_places),
            (&out_of_order[..], &out_of_order_places),
        ] {
            let one_by_one: Vec<_> = keys_read.iter().map(|&k| keys.place(k)).collect();
            assert_eq!(&one_by_one, places);
        }
    }

    #[test]
    fn record_store_is_one_longer_than_the_largest_key() {
        let plan = plan(&[("a.php", 3), ("b.php", 2)]);

        assert_eq!(records(&plan), Ok(6));
        assert_eq!(
            records(&CoveragePlan {
                targets: vec![],
                tests: Default::default(),
                took: Default::default(),
                short_tag_files: Vec::new(),
                sources: Vec::new(),
                links: Default::default(),
                excluded: Default::default(),
            }),
            Ok(1)
        );
    }
}
