//! `--coverage` の実行の計画: 設定の `sources` 以下から計装の対象のファイルを選び、計装する。PHP は実行しない。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::affected::version::SourceRecord;
use crate::check::{content_problem, walk_problem};
use crate::config::Config;
use crate::discovery::collect::{SyntaxCause, TestInfo};
use crate::discovery::files::{SourceFile, resolve};
use crate::discovery::sources::SourceTree;
use crate::discovery::{DiscoveredFile, Discovery, FileContent};
use crate::instrument::{
    Analyzed, FileKeys, InstrumentError, Instrumented, Instrumenter, KeySpace, line_count,
    with_instrumenters_spawning,
};
use crate::mutation::Mutations;
use crate::php_version::SyntaxVersion;
use crate::problem::{Problem, ProblemKind};

/// 計装で埋め込むもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instrumentation {
    /// 通過記録だけ(`ptest fuzz`)。
    Lines,
    /// 通過記録と分岐の記録(`ptest run --coverage` と `--affected`)。
    Branches,
    /// 通過記録と mutant の切り替え(`ptest mutate`)。
    Mutants,
}

/// 計装しない、プロジェクトのルートの下のディレクトリ。
const EXCLUDED_DIRS: [&str; 2] = ["vendor", ".ptest"];

/// `--coverage` の実行で計装するもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoveragePlan {
    /// 計装の対象のファイル。パスのバイト列の昇順。
    pub targets: Vec<Target>,
    /// テストファイル(出力に使う形のパス)ごとの、ファイルにある全てのテスト関数(絞り込みの前)。保存した
    /// カバレッジから、ファイルに今は無いテストの分を除くのに使う。
    pub tests: HashMap<PathBuf, Vec<KnownTest>>,
    /// 計画(対象のファイルを選んで計装する)にかかった時間。集計の実行全体の時間に含める。
    pub took: Duration,
    /// PHP のコードの外に短い開始タグ `<?` があるので、計装しなかったファイル(出力に使う形のパス)。
    /// パスのバイト列の昇順。
    pub short_tag_files: Vec<PathBuf>,
    /// 読んだ `sources` のファイル(計装しなかったものを含む)の、版に入れる形。パスのバイト列の昇順。
    pub sources: Vec<SourceRecord>,
    /// `sources` の下のリンクが指すファイル(計装しなかったものを含む)の実体のパスごとの、そのリンク
    /// ([`SourceFile::links`])。出力に使う形のパスは、見つけたパスの1つで、リンクが増えると変わる。
    pub links: HashMap<PathBuf, Vec<PathBuf>>,
    /// `sources_exclude` で除外したファイルとディレクトリの実体のパス。
    pub excluded: HashSet<PathBuf>,
}

impl CoveragePlan {
    /// `sources` のファイル(`real` は実体のパス)を、リンクを解決したパス `given` で選ぶか: `given` がその
    /// ファイルか、そのファイルかそれを指すリンクのどれかが下にあるディレクトリか。
    pub fn is_selected_by(&self, real: &Path, given: &Path) -> bool {
        real.starts_with(given)
            || self
                .links
                .get(real)
                .is_some_and(|links| links.iter().any(|link| link.starts_with(given)))
    }

    /// `dirs`(`root` からの相対パス)のうち、計装の対象のファイルを1つ以上含むもの。
    pub fn dirs_with_targets(&self, root: &Path, dirs: &[PathBuf]) -> Vec<PathBuf> {
        dirs.iter()
            .filter(|dir| {
                fs::canonicalize(root.join(dir)).is_ok_and(|dir| {
                    self.targets
                        .iter()
                        .filter(|target| !target.excluded)
                        .any(|target| self.is_selected_by(&target.real, &dir))
                })
            })
            .cloned()
            .collect()
    }
}

/// テストファイルにあるテスト関数1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownTest {
    /// テストの ID(`[キー]` なし)。
    pub id: String,
    pub cases: KnownCases,
}

/// テスト関数の組の形。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnownCases {
    None,
    /// `#[Cases]`。全ての組の `[キー]` の中身。
    Listed(Vec<String>),
    /// `#[CasesFrom]`。組は実行するまで分からない。
    From,
}

impl KnownTest {
    pub(crate) fn from_test(test: TestInfo) -> Self {
        Self {
            id: test.id,
            cases: match (test.cases, test.cases_from) {
                (Some(labels), _) => KnownCases::Listed(labels),
                (None, Some(_)) => KnownCases::From,
                (None, None) => KnownCases::None,
            },
        }
    }
}

/// `discovery` のテストファイルごとの、全てのテスト関数。
fn known_tests(discovery: &Discovery) -> HashMap<PathBuf, Vec<KnownTest>> {
    discovery
        .files
        .iter()
        .filter(|file| file.is_test_file())
        .map(|file| {
            let tests = file.tests().into_iter().map(KnownTest::from_test).collect();
            (file.file.path.clone(), tests)
        })
        .collect()
}

/// 計装の対象のファイル1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// 出力に使う形のパス。
    pub path: PathBuf,
    /// リンクを解決した実体のパス。php が読み込んだファイルに付ける名前。
    pub real: PathBuf,
    /// 計装したときの元のファイルの内容。ptest の拡張は、php が読んだ内容がこれと同じときだけ、計装済み
    /// コードに差し替える。
    pub original: Fingerprint,
    /// 計装済みのソース。
    pub code: Vec<u8>,
    /// 通過記録を置いた行。昇順。
    pub lines: Vec<u32>,
    /// 分岐。ファイルの中の分岐の番号の順。
    pub branches: Vec<crate::instrument::Branch>,
    /// 分岐の記録ごとの、進んだと分かる分岐の側。分岐の記録を埋め込まない計装では空。
    pub probes: Vec<Vec<u32>>,
    /// このファイルの通過記録のキーの範囲。
    pub keys: FileKeys,
    /// `ptest mutate` の計装なら、mutant と関数の一覧と、最初の mutant の番号。
    pub mutations: Option<(Mutations, u64)>,
    /// `declare(ticks=...)` か `__halt_compiler()` があるので、何も埋め込まなかったファイルか。計装の対象では
    /// ないが、計装済みコードは元と同じなので、差し替えても動きは変わらない。
    pub excluded: bool,
}

/// ファイルの内容の長さと XXH64。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    pub length: u64,
    pub hash: u64,
}

impl Fingerprint {
    pub fn of(bytes: &[u8]) -> Fingerprint {
        Fingerprint {
            length: bytes.len() as u64,
            hash: crate::xxh64::xxh64(bytes),
        }
    }
}

/// `config.sources` 以下の `.php` ファイルのうち、`sources_exclude` に当たるもの、テストファイル(`discovery` で見つけたもの)、準備ファイル、
/// ルートの `vendor/` と `.ptest/` 以下を除いたものを、`syntax` の構文で計装する。開始タグが1つも無い
/// ファイルは除く。解析できないファイルと読めないディレクトリは、構文エラーとして返す。
///
/// 読むのと計装は、`threads` 個までのスレッドで分け合う。キーの範囲はファイルの順に予約し、結果も問題も
/// ファイルの順に並べるので、スレッドの数によらず同じ計画になる。
pub fn plan(
    root: &Path,
    config: &Config,
    discovery: &Discovery,
    syntax: SyntaxVersion,
    threads: NonZeroUsize,
    instrumentation: Instrumentation,
) -> Result<CoveragePlan, Vec<Problem>> {
    let mutating = instrumentation == Instrumentation::Mutants;
    let started = Instant::now();
    let excluded = Excluded::new(root, config, discovery);
    let tree = SourceTree::find(root, config.source_dirs());
    let mut problems: Vec<Problem> = tree
        .walk_errors
        .iter()
        .filter(|error| !excluded.outside.dir(&root.join(&error.path)))
        .map(walk_problem)
        .collect();
    let (files, excluded_files): (Vec<SourceFile>, Vec<SourceFile>) =
        tree.files.into_iter().partition(|f| !excluded.file(f));
    // ルートの `vendor/` の下のファイルは計装しないが、版には入れる(計装しないファイルとして、関数の本体の外の
    // 変更で比べる)。`ptest mutate` は版を作らない
    let vendor: Vec<SourceFile> = if mutating {
        Vec::new()
    } else {
        excluded_files
            .into_iter()
            .filter(|f| excluded.vendor(f))
            .collect()
    };
    let thread_problems = |error: io::Error| vec![thread_problem(&error.to_string())];
    // 読むのは、このスレッドで順に行う。同時に読んでも速くならず、スレッドごとに malloc がアドレス空間を
    // 確保するので、上限(`ulimit -v`)があると、計装のスレッドを作る余地が無くなった
    let contents: Vec<Read> = files.iter().map(read).collect();
    let mut space = KeySpace::new();
    // mutant の番号は、ファイルごとに、前のファイルのバイト数の合計 + 1 から振る。二項演算子の mutant は、
    // 1 バイトに2件を超えず、条件の mutant を合わせても、ファイルのバイト数を超えない(最も詰めた
    // `1<1&&1<1` で、8 バイトに8件)ので、ファイルどうしで重ならない
    let mut numbers: u64 = 1;
    let steps: Vec<Step> = contents
        .into_iter()
        .map(|content| match content {
            Read::Failed(content) => Step::Failed(content),
            // 開始タグが無ければ、ファイル全体が PHP のコードの外の文字で、実行可能な行が無い
            Read::Source(bytes) if !bytes.windows(2).any(|w| w == b"<?") => Step::Skip(bytes),
            // mutant の計装はキーの範囲を先に予約する。それ以外は、分岐の記録の数が分かってから予約する
            Read::Source(bytes) if mutating => match space.reserve(line_count(&bytes)) {
                Ok(keys) => {
                    let first = numbers;
                    numbers += bytes.len() as u64;
                    Step::Instrument(bytes, Some(keys), first)
                }
                Err(_) => Step::TooManyLines,
            },
            Read::Source(bytes) => Step::Instrument(bytes, None, 0),
        })
        .collect();
    let branches = instrumentation == Instrumentation::Branches;
    let outcomes = on_threads(threads, steps.len(), |instrumenter, index| {
        match &steps[index] {
            Step::Skip(_) => Outcome::Skip,
            Step::Failed(content) => Outcome::Failed(content.clone()),
            Step::TooManyLines => Outcome::TooManyLines,
            Step::Instrument(bytes, Some(keys), first) => {
                let path = files[index].path.to_string_lossy();
                Outcome::Instrumented(
                    instrumenter
                        .instrument_mutating(
                            bytes,
                            syntax,
                            keys,
                            &path,
                            *first,
                            config.mutate_conditions,
                        )
                        .map(|result| {
                            let mutations = Some((result.mutations, *first));
                            (
                                result.instrumented,
                                Fingerprint::of(bytes),
                                *keys,
                                mutations,
                            )
                        })
                        .map_err(|error| short_tag_as_cause(error, bytes)),
                )
            }
            Step::Instrument(bytes, None, _) => Outcome::Analyzed(
                instrumenter
                    .analyze(bytes, syntax, branches)
                    .map_err(|error| short_tag_as_cause(error, bytes)),
            ),
        }
    })
    .map_err(thread_problems)?;
    // キーの範囲は、ファイルの順に予約する(スレッドの数によらず同じ計画になる)
    let mut outcomes: Vec<Outcome> = outcomes
        .into_iter()
        .zip(&steps)
        .map(|(outcome, step)| match (outcome, step) {
            (Outcome::Analyzed(Ok(analyzed)), Step::Instrument(bytes, ..)) => {
                match space.reserve_with(analyzed.lines(), analyzed.probes()) {
                    Ok(keys) => Outcome::Instrumented(
                        analyzed
                            .apply(bytes, &keys)
                            .map(|result| (result, Fingerprint::of(bytes), keys, None)),
                    ),
                    Err(_) => Outcome::TooManyLines,
                }
            }
            (Outcome::Analyzed(Err(error)), _) => Outcome::Instrumented(Err(error)),
            (outcome, _) => outcome,
        })
        .collect();
    let mut sources = Vec::new();
    for ((file, step), outcome) in files.iter().zip(&steps).zip(&mut outcomes) {
        let path = file.path.clone();
        match (step, outcome) {
            (Step::Skip(bytes), _) => sources.push(SourceRecord::whole(path, bytes, false)),
            (Step::Instrument(bytes, ..), Outcome::Instrumented(Ok((result, ..)))) => {
                sources.push(SourceRecord::shaped(
                    path,
                    bytes,
                    std::mem::take(&mut result.shape),
                ));
            }
            (Step::Instrument(bytes, ..), Outcome::Instrumented(Err(_))) => {
                sources.push(SourceRecord::whole(path, bytes, true));
            }
            _ => {}
        }
    }
    drop(steps);
    let vendor_contents: Vec<Read> = vendor.iter().map(read).collect();
    let vendor_records = on_threads(threads, vendor.len(), |_, index| {
        match &vendor_contents[index] {
            Read::Source(bytes) => Some(SourceRecord::vendor(
                vendor[index].path.clone(),
                bytes,
                syntax,
            )),
            Read::Failed(_) => None,
        }
    })
    .map_err(thread_problems)?;
    drop(vendor_contents);
    sources.extend(vendor_records.into_iter().flatten());
    sources.sort_by(|a, b| a.path.cmp(&b.path));
    let mut targets = Vec::new();
    let mut short_tag_files = Vec::new();
    let mut links = HashMap::new();
    for (mut file, outcome) in files.into_iter().zip(outcomes) {
        if !file.links.is_empty() {
            links.insert(file.real.clone(), std::mem::take(&mut file.links));
        }
        match outcome {
            // 解析の結果は、上でキーの範囲を予約して計装の結果にしてある
            Outcome::Skip | Outcome::Analyzed(_) => {}
            Outcome::Failed(content) => {
                problems.extend(content_problem(&DiscoveredFile { file, content }));
            }
            Outcome::TooManyLines
            | Outcome::Instrumented(Err(InstrumentError::KeyRange { .. })) => {
                problems.push(too_many_lines(&file.path));
            }
            Outcome::Instrumented(Ok((result, original, keys, mutations))) => {
                targets.push(Target {
                    path: file.path,
                    real: file.real,
                    original,
                    code: result.source,
                    lines: result.lines,
                    branches: result.branches,
                    probes: result.probes,
                    keys,
                    mutations,
                    excluded: result.excluded,
                })
            }
            // `short_open_tag` の設定によってコードかどうかが変わり、計装の仕方が決まらない
            Outcome::Instrumented(Err(InstrumentError::Syntax(error)))
                if error.cause == SyntaxCause::ShortOpenTag =>
            {
                short_tag_files.push(file.path);
            }
            Outcome::Instrumented(Err(InstrumentError::Syntax(error))) => {
                problems.extend(content_problem(&DiscoveredFile {
                    file,
                    content: FileContent::Syntax(error),
                }));
            }
            Outcome::Instrumented(Err(InstrumentError::Thread(error))) => {
                problems.push(thread_problem(&error));
            }
        }
    }
    if problems.is_empty() {
        Ok(CoveragePlan {
            targets,
            tests: known_tests(discovery),
            took: started.elapsed(),
            short_tag_files,
            sources,
            links,
            excluded: tree.matched,
        })
    } else {
        Err(problems)
    }
}

/// 解析できなかったファイルに、`<?php` と `<?=` でない開始タグ `<?` があれば、短い開始タグが原因として扱う。
/// `<?php if ($x) { ?> ... <? } ?>` のように、短い開始タグの中にコードの続きがあるファイルは、`<?` を
/// コードの外の文字として読むので、短い開始タグを見つける前に解析に失敗する。
pub(crate) fn short_tag_as_cause(error: InstrumentError, source: &[u8]) -> InstrumentError {
    match error {
        InstrumentError::Syntax(mut syntax)
            if syntax.cause == SyntaxCause::Parse && has_short_open_tag(source) =>
        {
            syntax.cause = SyntaxCause::ShortOpenTag;
            InstrumentError::Syntax(syntax)
        }
        other => other,
    }
}

/// `<?php`(直後が空白か終わり)と `<?=` でない `<?` があるか。PHP のコードの中にあるものも数える。
fn has_short_open_tag(source: &[u8]) -> bool {
    source.windows(2).enumerate().any(|(at, pair)| {
        if pair != b"<?" {
            return false;
        }
        let rest = &source[at + 2..];
        let long = rest.len() >= 3
            && rest[..3].eq_ignore_ascii_case(b"php")
            && rest.get(3).is_none_or(u8::is_ascii_whitespace);
        !long && rest.first() != Some(&b'=')
    })
}

/// 計装しないファイルとディレクトリ。
struct Excluded {
    /// テストファイルの実体のパス。
    tests: HashSet<PathBuf>,
    outside: Outside,
}

/// 計装しないファイルとディレクトリのうち、中身を見ずに分かるもの。
pub(crate) struct Outside {
    /// 準備ファイルの実体のパス。
    bootstrap: Option<PathBuf>,
    /// ルートの `vendor/` と `.ptest/`。書いたままの形と、リンクを解決した形。
    dirs: Vec<PathBuf>,
    /// ルートの `vendor/`。書いたままの形と、リンクを解決した形。
    vendor: [PathBuf; 2],
}

impl Excluded {
    fn new(root: &Path, config: &Config, discovery: &Discovery) -> Excluded {
        let tests = discovery
            .files
            .iter()
            .filter(|file| file.is_test_file())
            .map(|file| file.file.real.clone())
            .collect();
        Excluded {
            tests,
            outside: Outside::new(root, config.bootstrap.as_deref()),
        }
    }

    /// ルートの `vendor/` の下にあり、テストファイルでも準備ファイルでもないファイルか。
    fn vendor(&self, file: &SourceFile) -> bool {
        !self.tests.contains(&file.real)
            && self.outside.bootstrap.as_ref() != Some(&file.real)
            && self
                .outside
                .vendor
                .iter()
                .any(|dir| file.absolute.starts_with(dir) || file.real.starts_with(dir))
    }

    fn file(&self, file: &SourceFile) -> bool {
        self.tests.contains(&file.real) || self.outside.file(file)
    }
}

impl Outside {
    pub(crate) fn new(root: &Path, bootstrap: Option<&Path>) -> Outside {
        let bootstrap = bootstrap.and_then(|path| fs::canonicalize(root.join(path)).ok());
        let resolved = resolve(root);
        let real = fs::canonicalize(root).unwrap_or_else(|_| resolved.clone());
        let dirs = EXCLUDED_DIRS
            .iter()
            .flat_map(|dir| [resolved.join(dir), real.join(dir)])
            .collect();
        let vendor = [resolved.join("vendor"), real.join("vendor")];
        Outside {
            bootstrap,
            dirs,
            vendor,
        }
    }

    pub(crate) fn dir(&self, path: &Path) -> bool {
        let path = resolve(path);
        self.dirs.iter().any(|dir| path.starts_with(dir))
    }

    pub(crate) fn file(&self, file: &SourceFile) -> bool {
        self.bootstrap.as_ref() == Some(&file.real) || self.below(file)
    }

    /// ルートの `vendor/` か `.ptest/` の下にあるファイルか。
    pub(crate) fn below(&self, file: &SourceFile) -> bool {
        self.dirs
            .iter()
            .any(|dir| file.absolute.starts_with(dir) || file.real.starts_with(dir))
    }
}

enum Read {
    Source(Vec<u8>),
    /// 読めないか、パスが UTF-8 として正しくない。
    Failed(FileContent),
}

/// 読んだファイル1つを、どう扱うか(キーの範囲を予約した後)。
enum Step {
    /// 開始タグが無い。読んだ内容。
    Skip(Vec<u8>),
    Failed(FileContent),
    /// キーの範囲が足りない。
    TooManyLines,
    /// 元の内容と、予約したキーの範囲(mutant の計装だけ。それ以外は解析の後に予約する)と、最初の mutant の番号。
    Instrument(Vec<u8>, Option<FileKeys>, u64),
}

/// 計装の結果と、元の内容の指紋と、キーの範囲と、mutant の一覧と最初の番号。
type Done = (
    Instrumented,
    Fingerprint,
    FileKeys,
    Option<(Mutations, u64)>,
);

/// ファイル1つを計装した結果。
enum Outcome {
    Skip,
    Failed(FileContent),
    TooManyLines,
    /// 解析の結果(キーの範囲を予約する前)。
    Analyzed(Result<Analyzed, InstrumentError>),
    /// 計装の結果と、元の内容の指紋と、キーの範囲。
    Instrumented(Result<Done, InstrumentError>),
}

/// `0..count` のそれぞれに `work` を行い、結果を位置の順に返す。解析に十分なスタックを持つスレッドを
/// `threads` 個まで作り、残っている位置を順に取り合う(どのスレッドがどの位置を行っても、結果の順は同じ)。
/// OS が全てのスレッドを作らせなければ、作れたスレッドで行う。1つも作れなければ、そのエラー。
pub(crate) fn on_threads<R: Send>(
    threads: NonZeroUsize,
    count: usize,
    work: impl Fn(&Instrumenter, usize) -> R + Sync,
) -> io::Result<Vec<R>> {
    on_threads_spawning(threads, count, work, |_| true)
}

/// [`on_threads`]。`may_spawn(n)` が偽なら、n 個目(0 から)のスレッドを作れなかったものとして扱う(検査のため)。
fn on_threads_spawning<R: Send>(
    threads: NonZeroUsize,
    count: usize,
    work: impl Fn(&Instrumenter, usize) -> R + Sync,
    may_spawn: impl Fn(usize) -> bool,
) -> io::Result<Vec<R>> {
    let next = AtomicUsize::new(0);
    let threads = NonZeroUsize::new(threads.get().min(count)).unwrap_or(NonZeroUsize::MIN);
    let parts = with_instrumenters_spawning(
        threads,
        &|instrumenter: &Instrumenter| {
            let mut done = Vec::new();
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                if index >= count {
                    break done;
                }
                done.push((index, work(instrumenter, index)));
            }
        },
        may_spawn,
    )?;
    let mut all: Vec<(usize, R)> = parts.into_iter().flatten().collect();
    all.sort_unstable_by_key(|(index, _)| *index);
    Ok(all.into_iter().map(|(_, result)| result).collect())
}

/// ファイルの中身を読む。
fn read(file: &SourceFile) -> Read {
    if !file.utf8_path {
        return Read::Failed(FileContent::PathNotUtf8);
    }
    if let Some(reason) = &file.unreadable {
        return Read::Failed(FileContent::Unreadable(reason.clone()));
    }
    match fs::read(&file.absolute) {
        Ok(bytes) => Read::Source(bytes),
        Err(error) => Read::Failed(FileContent::Unreadable(error.to_string())),
    }
}

pub(crate) fn too_many_lines(path: &Path) -> Problem {
    Problem::new(
        ProblemKind::Internal,
        format!(
            "Source line count exceeds the ptest limit ({} lines) at {}. Narrow sources.",
            u32::MAX,
            crate::problem::path_text(path)
        ),
        Vec::new(),
    )
}

fn thread_problem(error: &str) -> Problem {
    Problem::new(
        ProblemKind::Internal,
        format!(
            "Cannot create an instrumentation thread ({error}). Check memory and process limits (e.g. ulimit)."
        ),
        Vec::new(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tags_other_than_long_and_echo_tags_are_short_open_tags() {
        for (source, expected) in [
            (&b"<?php\necho 1;"[..], false),
            (b"<?PHP echo 1;", false),
            (b"<?php", false),
            (b"<?= 1 ?>", false),
            (b"<? echo 1; ?>", true),
            (b"<?phpx", true),
            (b"<?xml version=\"1.0\"?>", true),
            (b"<?php ?>\ntext <?\n", true),
        ] {
            assert_eq!(
                has_short_open_tag(source),
                expected,
                "{}",
                String::from_utf8_lossy(source)
            );
        }
    }

    #[test]
    fn instrumenting_is_done_whole_and_in_order_with_the_parse_threads_the_system_gives() {
        let sources: Vec<String> = (0..30)
            .map(|i| format!("<?php\nfunction f{i}(): int\n{{\n    return {i};\n}}\n"))
            .collect();
        let mut space = KeySpace::new();
        let keys: Vec<FileKeys> = sources
            .iter()
            .map(|s| space.reserve(line_count(s.as_bytes())).unwrap())
            .collect();
        let work = |instrumenter: &Instrumenter, index: usize| {
            instrumenter
                .instrument(
                    sources[index].as_bytes(),
                    SyntaxVersion::LATEST,
                    &keys[index],
                )
                .map(|done| done.source)
        };
        let eight = NonZeroUsize::new(8).unwrap();
        let one_thread = on_threads(NonZeroUsize::MIN, sources.len(), work).unwrap();

        for allowed in [1, 3, 8] {
            let done = on_threads_spawning(eight, sources.len(), work, |n| n < allowed).unwrap();
            assert_eq!(done, one_thread, "threads created: {allowed}");
        }
        assert!(on_threads_spawning(eight, sources.len(), work, |_| false).is_err());
    }
}
