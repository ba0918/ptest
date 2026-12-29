//! カバレッジのための計装: PHP のソース1つに、行数と各文の行を変えずに通過記録を埋め込む。PHP は実行しない。

use std::borrow::Cow;
use std::io;
use std::marker::PhantomData;
use std::num::NonZeroUsize;
mod walk;
use crate::discovery::collect::{Facts, SyntaxError};
use crate::discovery::{PARSE_STACK_BYTES, parse_stack_bytes};
use crate::mutation::Found;
use crate::php_version::SyntaxVersion;

/// 通過記録を受けるクラス(名前空間込み、先頭の `\` なし)。
pub const RECORD_CLASS: &str = "Ptest\\Internal\\Coverage";

/// 通過記録を受ける、[`RECORD_CLASS`] の静的プロパティ。ptest の拡張が用意する、0 のバイトを並べた文字列で、
/// 通過記録の文は、整数の [記録のキー](KeySpace) の位置の1バイトを書き換える。
pub const RECORD_PROPERTY: &str = "hits";

/// キーが `key` の通過記録の文。改行を含まない。キーは整数のリテラルで、ファイルのパスを含まない。
pub fn record_statement(key: u32) -> String {
    format!("\\{RECORD_CLASS}::${RECORD_PROPERTY}[{key}]=1;")
}

/// 通過記録のキーの割り当て。
///
/// 行のキーは、ファイルの基準の番号に行を足した整数である。ファイルごとに、そのファイルの行数ぶんの範囲
/// (基準の番号 + 1 から、基準の番号 + 行数まで)と、その後ろに分岐の記録の数ぶんの範囲を、前のファイルの範囲の
/// すぐ後ろに予約する。そのため、1つの `KeySpace` から予約したファイルどうしのキーは重ならず、行のキーから
/// 基準の番号を引くと行になる。分岐の記録 `j`(0 から)のキーは、基準の番号 + 行数 + 1 + `j` である。
/// キーは 32 ビットの符号なし整数に収める(ワーカーが本体に、1つ 4 バイトで送れるように)。予約できるのは、
/// 全てのファイルの行数と分岐の記録の数の合計が `u32::MAX`(4,294,967,295)までで、超える予約はエラーになる。
/// ファイルの数には、これとは別の上限は無い。キー 0 は使わない。
#[derive(Debug, Clone, Default)]
pub struct KeySpace {
    /// 次に予約するファイルの基準の番号(これまでに予約した行数の合計)。
    next: u32,
}

/// 1つのファイルに予約したキーの範囲。[`KeySpace::reserve`] でだけ作る。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileKeys {
    base: u32,
    lines: u32,
    probes: u32,
}

impl FileKeys {
    /// 基準の番号。このファイルの `line` 行のキーは `base + line`。
    pub fn base(&self) -> u32 {
        self.base
    }

    /// 予約した行数。
    pub fn lines(&self) -> u32 {
        self.lines
    }

    /// `line` 行のキー。予約した範囲の外の行なら `None`。
    pub fn key(&self, line: u32) -> Option<u32> {
        (1..=self.lines).contains(&line).then(|| self.base + line)
    }

    /// 予約した分岐の記録の数。
    pub fn probes(&self) -> u32 {
        self.probes
    }

    /// 分岐の記録 `probe` のキー。予約した範囲の外なら `None`。
    pub fn probe_key(&self, probe: u32) -> Option<u32> {
        (probe < self.probes).then(|| self.base + self.lines + 1 + probe)
    }

    /// このファイルのキーの最大値(何も予約していなければ基準の番号)。
    pub fn last(&self) -> u32 {
        self.base + self.lines + self.probes
    }
}

/// キーの範囲が 32 ビットに収まらない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySpaceExhausted {
    /// 予約しようとした行数。
    pub lines: u64,
    /// それまでに予約した行数の合計。
    pub reserved: u32,
}

impl KeySpace {
    pub fn new() -> KeySpace {
        KeySpace::default()
    }

    /// 行数が `lines` のファイルに、キーの範囲を予約する([`line_count`] で数える)。分岐の記録は置かない。
    pub fn reserve(&mut self, lines: u64) -> Result<FileKeys, KeySpaceExhausted> {
        self.reserve_with(lines, 0)
    }

    /// 行数が `lines` で、分岐の記録が `probes` 個のファイルに、キーの範囲を予約する。
    pub fn reserve_with(&mut self, lines: u64, probes: u64) -> Result<FileKeys, KeySpaceExhausted> {
        let exhausted = || KeySpaceExhausted {
            lines: lines.saturating_add(probes),
            reserved: self.next,
        };
        let count = u32::try_from(lines).map_err(|_| exhausted())?;
        let probe_count = u32::try_from(probes).map_err(|_| exhausted())?;
        let next = self
            .next
            .checked_add(count)
            .and_then(|n| n.checked_add(probe_count))
            .ok_or_else(exhausted)?;
        let keys = FileKeys {
            base: self.next,
            lines: count,
            probes: probe_count,
        };
        self.next = next;
        Ok(keys)
    }
}

/// `source` の行数。最後の改行の後ろも1行と数える(空のソースは1行)。
pub fn line_count(source: &[u8]) -> u64 {
    source.iter().filter(|&&b| b == b'\n').count() as u64 + 1
}

/// 分岐の種類([分岐](../../../docs/spec/coverage-report.md#分岐)の表の構文)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BranchKind {
    If,
    ElseIf,
    While,
    For,
    Do,
    Foreach,
    Case,
    Default,
    MatchArm,
    MatchDefault,
    Catch,
    Ternary,
    ShortTernary,
    Coalesce,
    And,
    Or,
}

impl BranchKind {
    /// 全ての種類。[`BranchKind::code`] の順。
    pub const ALL: [BranchKind; 16] = [
        BranchKind::If,
        BranchKind::ElseIf,
        BranchKind::While,
        BranchKind::For,
        BranchKind::Do,
        BranchKind::Foreach,
        BranchKind::Case,
        BranchKind::Default,
        BranchKind::MatchArm,
        BranchKind::MatchDefault,
        BranchKind::Catch,
        BranchKind::Ternary,
        BranchKind::ShortTernary,
        BranchKind::Coalesce,
        BranchKind::And,
        BranchKind::Or,
    ];

    /// JSONL の `kind` の値。
    pub fn name(self) -> &'static str {
        match self {
            BranchKind::If => "if",
            BranchKind::ElseIf => "elseif",
            BranchKind::While => "while",
            BranchKind::For => "for",
            BranchKind::Do => "do",
            BranchKind::Foreach => "foreach",
            BranchKind::Case => "case",
            BranchKind::Default => "default",
            BranchKind::MatchArm => "match_arm",
            BranchKind::MatchDefault => "match_default",
            BranchKind::Catch => "catch",
            BranchKind::Ternary => "ternary",
            BranchKind::ShortTernary => "short_ternary",
            BranchKind::Coalesce => "coalesce",
            BranchKind::And => "&&",
            BranchKind::Or => "||",
        }
    }

    /// 2つの側の、JSONL の `side` の値。分岐の側の番号 0 と 1 の順。
    pub fn sides(self) -> [&'static str; 2] {
        match self {
            BranchKind::If
            | BranchKind::ElseIf
            | BranchKind::While
            | BranchKind::For
            | BranchKind::Do
            | BranchKind::Ternary
            | BranchKind::ShortTernary => ["true", "false"],
            BranchKind::Foreach | BranchKind::Catch => ["entered", "not_entered"],
            BranchKind::Case
            | BranchKind::Default
            | BranchKind::MatchArm
            | BranchKind::MatchDefault => ["matched", "not_matched"],
            BranchKind::Coalesce => ["not_null", "null"],
            BranchKind::And | BranchKind::Or => ["evaluated", "short_circuit"],
        }
    }

    /// 保存に使う番号。
    pub fn code(self) -> u8 {
        BranchKind::ALL
            .iter()
            .position(|&kind| kind == self)
            .unwrap_or(0) as u8
    }

    /// [`BranchKind::code`] の番号の種類。
    pub fn from_code(code: u8) -> Option<BranchKind> {
        BranchKind::ALL.get(usize::from(code)).copied()
    }
}

/// 分岐1つ。側は2つで、ファイルの中の分岐の番号 `i` の側の番号は `2 * i` と `2 * i + 1`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Branch {
    pub kind: BranchKind,
    /// 位置の行(1 から)。
    pub line: u32,
    /// 位置の、行の中の文字の位置(1 から)。
    pub column: u32,
    /// 位置(バイト)。
    pub at: u32,
    /// 分岐を決めるソースの範囲(バイト。終わりは含まない)。種類ごとに、条件の式、`match` の腕の条件、`case` の
    /// 値、`default`、`&&` と `||` の右側、`??` の左側、`foreach` の回す式、`catch` のクラス。
    pub code: (u32, u32),
}

/// 計装の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instrumented {
    /// 計装済みのソース。
    pub source: Vec<u8>,
    /// 通過記録を置いた行。昇順で重複なし。
    pub lines: Vec<u32>,
    /// 分岐。ファイルの中の分岐の番号の順(構文木を歩いた順)。
    pub branches: Vec<Branch>,
    /// 分岐の記録。記録の番号ごとに、その記録が書かれたときに進んだと分かる分岐の側(ファイルの中の側の番号)。
    /// 分岐の記録を埋め込まない計装では空。
    pub probes: Vec<Vec<u32>>,
    /// 版に入れる、関数ごとの範囲とハッシュ([`crate::affected`])。
    pub shape: crate::affected::shape::Shape,
    /// `declare(ticks=...)` か `__halt_compiler()` があるので、何も埋め込まず計装の対象から外したファイルか。
    pub excluded: bool,
}

/// 計装できなかった理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstrumentError {
    /// ソースを解析できない。
    Syntax(SyntaxError),
    /// 解析に使うスレッドを作れなかった。
    Thread(String),
    /// ソースの行数 `lines` が、予約したキーの範囲の行数 `reserved` より多い。
    KeyRange { lines: u64, reserved: u32 },
}

/// 解析器に渡すために、UTF-8 として正しくないバイトを1つずつ置き換える文字。PHP は 0x80 以上のバイトを
/// 名前の文字として読むので、名前の文字にする。数値の中で意味を持つ文字(`_`、`e`、`x`、`b`、`o`、16進の
/// 数字)と、キーワードに使われる文字は避ける。
const STAND_IN: char = 'z';

/// `source` を `syntax` の構文として解析し、関数、メソッド、クロージャ、プロパティフックの本体にある
/// 実行可能な文の前に通過記録を埋め込む。記録のキーは `keys` の範囲から取る。解析は、深い入れ子でも
/// スタックが尽きないように、専用のスレッドで行う。いくつものソースを計装するなら、スレッドを1回だけ
/// 作る [`with_instrumenter`] を使う。
pub fn instrument(
    source: &[u8],
    syntax: SyntaxVersion,
    keys: &FileKeys,
) -> Result<Instrumented, InstrumentError> {
    with_instrumenter(|instrumenter| instrumenter.instrument(source, syntax, keys))
        .map_err(|error| InstrumentError::Thread(error.to_string()))?
}

/// 解析に十分なスタックを持つスレッドを1つ作り、その上で `work` を実行する。
pub fn with_instrumenter<T: Send>(work: impl FnOnce(&Instrumenter) -> T + Send) -> io::Result<T> {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .stack_size(parse_stack_bytes())
            .spawn_scoped(scope, || {
                work(&Instrumenter {
                    on_parse_thread: PhantomData,
                })
            })?;
        Ok(worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

/// 解析に十分なスタックを持つスレッドを `count` 個まで作り、それぞれの上で `work` を同時に実行する。結果は
/// スレッドを作った順。OS が全てのスレッドを作らせなければ(メモリの制限でスタックを確保できないなど)、
/// 作れたスレッドだけで行う。1つも作れなければ、そのエラー。
/// アドレス空間に上限(`ulimit -v`)があれば、スレッドの数をその中に収まるまで減らす
/// ([`crate::parallel::threads_within_address_space`])。
pub fn with_instrumenters<T: Send>(
    count: NonZeroUsize,
    work: impl Fn(&Instrumenter) -> T + Sync,
) -> io::Result<Vec<T>> {
    with_instrumenters_spawning(count, &work, |_| true)
}

/// [`with_instrumenters`]。`may_spawn(n)` が偽なら、n 個目(0 から)のスレッドを作れなかったものとして扱う
/// (検査のため)。
pub(crate) fn with_instrumenters_spawning<T: Send>(
    count: NonZeroUsize,
    work: &(impl Fn(&Instrumenter) -> T + Sync),
    may_spawn: impl Fn(usize) -> bool,
) -> io::Result<Vec<T>> {
    let count = NonZeroUsize::new(crate::parallel::threads_within_address_space(
        count.get(),
        PARSE_STACK_BYTES as u64,
    ))
    .unwrap_or(count);
    let stack = parse_stack_bytes();
    std::thread::scope(|scope| {
        let mut workers = Vec::with_capacity(count.get());
        let mut refused = None;
        for n in 0..count.get() {
            let spawned = if may_spawn(n) {
                std::thread::Builder::new()
                    .stack_size(stack)
                    .spawn_scoped(scope, move || {
                        work(&Instrumenter {
                            on_parse_thread: PhantomData,
                        })
                    })
            } else {
                Err(io::Error::other("検査のために、スレッドを作らなかった"))
            };
            match spawned {
                Ok(worker) => workers.push(worker),
                Err(error) => {
                    refused = Some(error);
                    break;
                }
            }
        }
        if workers.is_empty()
            && let Some(error) = refused
        {
            return Err(error);
        }
        Ok(workers
            .into_iter()
            .map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect())
    })
}

/// 計装するもの。[`with_instrumenter`] か [`with_instrumenters`] のスレッドの上でだけ作られ、ほかのスレッドには渡せないので、
/// 解析のスタックが足りることが型で保証される。
pub struct Instrumenter {
    on_parse_thread: PhantomData<*const ()>,
}

impl Instrumenter {
    /// [`instrument`] と同じ計装を、このスレッドの上で行う。
    pub fn instrument(
        &self,
        source: &[u8],
        syntax: SyntaxVersion,
        keys: &FileKeys,
    ) -> Result<Instrumented, InstrumentError> {
        instrument_walking(source, syntax, keys, None, false).map(|(instrumented, _)| instrumented)
    }

    /// `source` を解析して、埋め込むものを決める(キーはまだ決めない)。`branches` なら、分岐の記録も埋め込む。
    /// 埋め込むには、分岐の記録の数([`Analyzed::probes`])を含めてキーの範囲を予約し、[`Analyzed::apply`] する。
    pub fn analyze(
        &self,
        source: &[u8],
        syntax: SyntaxVersion,
        branches: bool,
    ) -> Result<Analyzed, InstrumentError> {
        analyze_walking(source, syntax, None, branches, false).map(|(analyzed, _)| analyzed)
    }

    /// `source` の、通過記録を置く行、分岐、関数の形。`ptest run --coverage` の計装と同じものを、埋め込まずに返す。
    pub fn outline(
        &self,
        source: &[u8],
        syntax: SyntaxVersion,
    ) -> Result<Outline, InstrumentError> {
        let analyzed = self.analyze(source, syntax, true)?;
        Ok(Outline {
            lines: analyzed.recorded,
            branches: analyzed.branches,
            shape: analyzed.shape,
        })
    }

    /// [`instrument_mutating`] と同じ計装を、このスレッドの上で行う。
    pub fn instrument_mutating(
        &self,
        source: &[u8],
        syntax: SyntaxVersion,
        keys: &FileKeys,
        path: &str,
        first: u64,
        conditions: bool,
    ) -> Result<MutationInstrumented, InstrumentError> {
        let (instrumented, found) =
            instrument_walking(source, syntax, keys, Some(first), conditions)?;
        Ok(MutationInstrumented {
            instrumented,
            mutations: crate::mutation::build(source, path, &found),
        })
    }

    /// `source` を1回だけ解析して、[`Instrumenter::outline`]、[`crate::discovery::collect::collect`]、
    /// [`Instrumenter::mutations`] と同じものを作る。
    pub(crate) fn examine(
        &self,
        source: &[u8],
        syntax: SyntaxVersion,
        conditions: bool,
        wanted: Wanted,
    ) -> Examined {
        let text = parsable(source);
        let arena = php_rs_parser::bumpalo::Bump::new();
        let parsed = match crate::discovery::collect::parse(&arena, &text, syntax) {
            Ok(parsed) => parsed,
            Err(error) => {
                return Examined {
                    facts: wanted.facts.then(|| Err(error.clone())),
                    outlined: wanted.outline.then_some(Err(error)),
                };
            }
        };
        let facts = wanted
            .facts
            .then(|| crate::discovery::collect::collect_parsed(&text, &parsed));
        let outlined = wanted.outline.then(|| {
            let plan = walk::walk(&text, &parsed, None, true, conditions)?;
            let (_, _, outlined) = outlined(source, &text, plan);
            Ok(outlined)
        });
        Examined { facts, outlined }
    }

    /// [`crate::mutation::mutations`] と同じ一覧を、このスレッドの上で作る。
    pub fn mutations(
        &self,
        source: &[u8],
        syntax: SyntaxVersion,
        path: &str,
        conditions: bool,
    ) -> Result<crate::mutation::Mutations, SyntaxError> {
        let found = walk::analyze(source, syntax, None, false, conditions)?.found;
        Ok(crate::mutation::build(source, path, &found))
    }
}

/// [`Instrumenter::examine`] で作るもの。
#[derive(Clone, Copy)]
pub(crate) struct Wanted {
    pub facts: bool,
    pub outline: bool,
}

/// [`Instrumenter::examine`] の結果。頼まれなかったものは `None`。
pub(crate) struct Examined {
    pub facts: Option<Result<Facts, SyntaxError>>,
    pub outlined: Option<Result<Outlined, SyntaxError>>,
}

/// ソース1つの、埋め込まずに分かること。
pub(crate) struct Outlined {
    pub outline: Outline,
    /// 分岐の記録の数。
    pub probes: u64,
    /// 計装の対象から外したファイルか([`Instrumented::excluded`])。
    pub excluded: bool,
    pub found: Found,
}

/// ソース1つの、カバレッジを出す位置([`Instrumenter::outline`])。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outline {
    /// 通過記録を置く行。昇順で重複なし。
    pub lines: Vec<u32>,
    /// 分岐。ファイルの中の分岐の番号の順。
    pub branches: Vec<Branch>,
    pub shape: crate::affected::shape::Shape,
}

/// 解析を済ませ、キーを決める前の計装。
#[derive(Debug)]
pub struct Analyzed {
    /// 元のソースの行数。
    lines: u64,
    insertions: Vec<(u32, Insertion)>,
    recorded: Vec<u32>,
    branches: Vec<Branch>,
    probes: Vec<Vec<u32>>,
    shape: crate::affected::shape::Shape,
    excluded: bool,
    /// `case` に足すラベルの名前の初め([`label_prefix`])。
    label: String,
}

impl Analyzed {
    /// 元のソースの行数([`line_count`])。
    pub fn lines(&self) -> u64 {
        self.lines
    }

    /// 埋め込む分岐の記録の数。
    pub fn probes(&self) -> u64 {
        self.probes.len() as u64
    }

    /// キーの範囲 `keys`(行数と分岐の記録の数を予約したもの)で、元のソース `source` に埋め込む。
    pub fn apply(self, source: &[u8], keys: &FileKeys) -> Result<Instrumented, InstrumentError> {
        if self.lines > u64::from(keys.lines) || self.probes() > u64::from(keys.probes) {
            return Err(InstrumentError::KeyRange {
                lines: self.lines,
                reserved: keys.lines,
            });
        }
        let mut insertions = self.insertions;
        Ok(Instrumented {
            source: apply(source, &mut insertions, keys, &self.label),
            lines: self.recorded,
            branches: self.branches,
            probes: self.probes,
            shape: self.shape,
            excluded: self.excluded,
        })
    }
}

/// 解析する。`switching` が `Some(最初の番号)` なら、mutant の切り替えも埋め込む。`branches` なら、分岐の記録も
/// 埋め込む。歩いて見つけた mutant の場所と関数も返す。`conditions` なら、条件の mutant も作る。
fn analyze_walking(
    source: &[u8],
    syntax: SyntaxVersion,
    switching: Option<u64>,
    branches: bool,
    conditions: bool,
) -> Result<(Analyzed, Found), InstrumentError> {
    let plan = walk::analyze(source, syntax, switching, branches, conditions)
        .map_err(InstrumentError::Syntax)?;
    let (insertions, probes, outlined) = outlined(source, &parsable(source), plan);
    let analyzed = Analyzed {
        lines: line_count(source),
        insertions,
        recorded: outlined.outline.lines,
        branches: outlined.outline.branches,
        probes,
        shape: outlined.outline.shape,
        excluded: outlined.excluded,
        label: label_prefix(source),
    };
    Ok((analyzed, outlined.found))
}

/// 歩いた結果 `plan` の、埋め込むものと、埋め込まずに分かること。`text` は [`parsable`] の `source`。
fn outlined(
    source: &[u8],
    text: &str,
    plan: walk::Plan,
) -> (Vec<(u32, Insertion)>, Vec<Vec<u32>>, Outlined) {
    let walk::Plan {
        insertions,
        mut recorded,
        mut statements,
        found,
        branches,
        probes,
        excluded,
    } = plan;
    recorded.sort_unstable();
    recorded.dedup();
    statements.sort_unstable();
    let at: Vec<u32> = branches.iter().map(|branch| branch.at).collect();
    let shape = crate::affected::shape::shape(source, text, &found.units, &statements, &at);
    let outlined = Outlined {
        outline: Outline {
            lines: recorded,
            branches,
            shape,
        },
        probes: probes.len() as u64,
        excluded,
        found,
    };
    (insertions, probes, outlined)
}

/// 計装する。`switching` が `Some(最初の番号)` なら、mutant の切り替えも埋め込む。歩いて見つけた mutant の
/// 場所と関数も返す。分岐の記録は埋め込まない。`conditions` なら、条件の mutant も作る。
fn instrument_walking(
    source: &[u8],
    syntax: SyntaxVersion,
    keys: &FileKeys,
    switching: Option<u64>,
    conditions: bool,
) -> Result<(Instrumented, Found), InstrumentError> {
    // 範囲より長いソースのキーは、後ろのファイルのキーと重なる
    let lines = line_count(source);
    if lines > u64::from(keys.lines) {
        return Err(InstrumentError::KeyRange {
            lines,
            reserved: keys.lines,
        });
    }
    let (analyzed, found) = analyze_walking(source, syntax, switching, false, conditions)?;
    Ok((analyzed.apply(source, keys)?, found))
}

/// 解析器に渡すテキスト。UTF-8 として正しくないバイトは、同じ長さの `STAND_IN`(`z`)にする(位置と行を
/// 元のバイト列と揃えるため)。mutant の `operator` は、このテキストから取る。
pub fn parsable(source: &[u8]) -> Cow<'_, str> {
    if let Ok(text) = std::str::from_utf8(source) {
        return Cow::Borrowed(text);
    }
    let mut text = String::with_capacity(source.len());
    for chunk in source.utf8_chunks() {
        text.push_str(chunk.valid());
        text.extend(std::iter::repeat_n(STAND_IN, chunk.invalid().len()));
    }
    Cow::Owned(text)
}

/// 分岐の記録のために、文の位置に埋め込むもの。キーは、分岐の記録の番号から決める。
#[derive(Debug, Clone, Copy)]
pub(crate) enum ProbeText {
    /// 一致した側の記録(`switch` の値を評価したときの状態 `state` のテストの記録にする)と、前の `case` の本体の
    /// 終わりから飛ぶ先のラベル。
    CaseHead,
    /// 前の `case` の本体から続けて入るときに、次の `case` の記録を飛ばす `goto`。
    Goto,
    /// `default` の無い `switch` に足す、どの `case` にも一致しなかったときの `default`。
    Default,
    /// ループか `try` の始まり: 状態(番号 `state` の記録)を「まだ入っていない」にする。
    Begin,
    /// ループの本体か `catch` に入った: 記録を書き、状態を「入った」にする。
    Entered,
    /// ループの後: 状態が「まだ入っていない」なら記録を書く。`terminate` なら、前の文が `;` で終わっていない。
    End { terminate: bool },
    /// `finally` の初め: 状態が「まだ入っていない」なら記録を書く。
    FinallyHead,
    /// `finally` の無い `try` に足す `finally` の始まり(`catch` ごとの [`ProbeText::FinallyHead`] と `}` が続く)。
    Finally,
    /// `yield` を含む `if` の条件か `switch` の値の前: 状態(番号 `probe` の記録)を、今のテストのものとして始める。
    Start,
    /// `yield` を含む文の条件の側が決まった後(本体の初めか、文の後ろ): 状態があれば、真なら記録 `probe`、偽なら
    /// その次を、状態を始めたテストの記録として書き、状態を消す。`terminate` なら、前の文が `;` で終わっていない。
    Decided { truthy: bool, terminate: bool },
    /// `yield` を含む `do`-`while` の前: 前に条件の途中で例外になって残ったかもしれない状態を、記録せずに消す。
    Forget,
    /// `match` の最後に足す、どの腕にも一致しなかったときだけ比べられる腕(記録は、状態 `state` のテストの記録に
    /// する)。`comma` なら前に `,` を付ける。
    Miss { comma: bool },
}

/// 分岐の記録のために、式を包む呼び出しの種類。
#[derive(Debug, Clone, Copy)]
pub(crate) enum WrapKind {
    /// 値の真偽で、記録 K か K+1 を書いて、値を返す。
    Truth,
    /// `??` の左側: null でなければ K、null なら K+1。左側は isset の文脈のまま評価させる。
    Coalesce,
    /// [`WrapKind::SuspendingValue`] で包んだ式の右側: 評価する前に K+1 を書き、評価したことを
    /// `SuspendingValue` に伝える(右側が例外で終わっても、左側が null だったことは残る)。
    AssignInner,
    /// `match` の腕の結果: 記録 K を、`match` の値を評価したときの状態のテストの記録として書いてから評価する。
    Arm,
    /// `switch` か `match` の値: 評価する前のテストの番号を、状態として拡張に持たせる。
    Start,
    /// 次の `case` の値か腕の条件: 前のものが一致しなかった記録 K を、状態のテストの記録として書いてから評価する。
    Compared,
    /// `yield` を含む文の条件(`if` を除く): 評価する前のテストの番号を状態として拡張に持たせてから評価する。側は
    /// 文の中の [`ProbeText::Decided`] が記録する。
    SuspendingCondition,
    /// `yield` を含む `&&`、`||`、`and`、`or` の左側と、三項演算子の条件: 評価する前のテストの番号を状態 K として
    /// 拡張に持たせ、値の真偽で K か K+1 を状態のテストの記録として書き、真偽を返す(php が真偽にするのは1回)。
    SuspendingTruth,
    /// `yield` を含む `match` の値(と、値が変数1つの `match` の腕の結果): 評価する前のテストの番号を、状態として
    /// 拡張に持たせてから評価する。
    SuspendingStart,
    /// `??=` と、左側か条件に `yield` を含む `??`、`?:` の式全体: 評価する前のテストの番号を状態 K として拡張に
    /// 持たせ、値が決まった後で、右側を評価しなかったなら K を書く。右側は [`WrapKind::AssignInner`] で包む。値は
    /// 演算子の値のまま(呼び出しの戻り値でない)なので、参照で受ける引数に渡せないことも変わらない。
    SuspendingValue,
}

/// 元のソースに埋め込むもの。
#[derive(Debug, Clone, Copy)]
pub(crate) enum Insertion {
    /// 波括弧の無い本体の始まり。
    Open,
    /// 通過記録。
    Record(u32),
    /// 波括弧の無い本体の終わり。`terminate` なら、本体が `;` でなく `?>` で終わっているので `;` を足す。
    Close { terminate: bool },
    /// mutant の切り替えで包む被演算子(長さ `length`)の始まり。`number` は mutant の番号(0 はどれでもない)。
    SwitchOpen { number: u64, length: u32 },
    /// 条件の mutant の切り替えで包む条件(長さ `length`)の始まり。`truthy` は値を `true` に、`falsy` は `false`
    /// にする mutant の番号(0 は無い)。終わりは [`Insertion::SwitchClose`]。
    ConditionOpen {
        truthy: u64,
        falsy: u64,
        length: u32,
    },
    /// mutant の切り替えで包む被演算子(長さ `length`)の終わり。
    SwitchClose { length: u32 },
    /// 分岐の記録 `probe`(状態の番号は記録 `state`)の文。
    Probe {
        text: ProbeText,
        probe: u32,
        state: u32,
    },
    /// 分岐の記録 `probe`(状態の番号は記録 `state`)の呼び出しで包む式(長さ `length`、`seq` 番目に包んだもの)の
    /// 始まり。
    WrapOpen {
        kind: WrapKind,
        probe: u32,
        state: u32,
        length: u32,
        seq: u32,
    },
    /// 包む式の終わり。
    WrapClose {
        kind: WrapKind,
        probe: u32,
        length: u32,
        seq: u32,
    },
}

impl Insertion {
    /// 同じ位置に埋め込むものの順番。包む式の終わりは、文の埋め込みより前で、内側のものから(長さが同じなら
    /// 後から包んだものから)。包む式の始まりは、文の埋め込みより後ろで、外側のものから(長さが同じなら先に
    /// 包んだものから)。文の埋め込みどうしは、足した順。ただし `case` の前の `goto` は、その位置で終わる前の
    /// `case` の本体の文(足した `}` や `finally`)を全て閉じた後ろ、包む式の始まりより前に置く。
    fn order(&self) -> (u8, u32, u32) {
        match *self {
            Insertion::SwitchClose { length } => (0, length, 0),
            Insertion::WrapClose { length, seq, .. } => (0, length, u32::MAX - seq),
            Insertion::Probe {
                text: ProbeText::Goto,
                ..
            } => (1, 1, 0),
            Insertion::Open
            | Insertion::Record(_)
            | Insertion::Close { .. }
            | Insertion::Probe { .. } => (1, 0, 0),
            Insertion::SwitchOpen { length, .. } | Insertion::ConditionOpen { length, .. } => {
                (2, u32::MAX - length, 0)
            }
            Insertion::WrapOpen { length, seq, .. } => (2, u32::MAX - length, seq),
        }
    }
}

/// mutant の切り替えで被演算子を包む呼び出しの始まり。改行を含まない。
pub fn switch_call(number: u64) -> String {
    format!("\\{RECORD_CLASS}::m({number}, ")
}

/// 条件の mutant の切り替えで条件を包む呼び出しの始まり。改行を含まない。
fn condition_call(truthy: u64, falsy: u64) -> String {
    format!("\\{RECORD_CLASS}::k({truthy}, {falsy}, ")
}

/// テストの番号(後のテストで再開された判定を、判定を始めたテストの記録にするため)を持つ、[`RECORD_CLASS`] の
/// 静的プロパティ。
pub const EPOCH_PROPERTY: &str = "t";

/// `case` に足すラベルの名前の初め。ソースのどこにも(大文字と小文字を区別せずに)現れない文字列にするので、
/// それに記録のキーを続けた名前は、利用者のラベルと重ならない。
fn label_prefix(source: &[u8]) -> String {
    let mut prefix = String::from("ptest_branch_");
    while source
        .windows(prefix.len())
        .any(|window| window.eq_ignore_ascii_case(prefix.as_bytes()))
    {
        prefix.insert(prefix.len() - 1, '0');
    }
    prefix
}

/// 分岐の記録の文。改行を含まない。`label` は `case` に足すラベルの名前の初め。
fn probe_text(text: ProbeText, key: u32, state: u32, label: &str) -> String {
    let class = RECORD_CLASS;
    match text {
        ProbeText::CaseHead => format!("\\{class}::h({state},{key},true);{label}{key}:"),
        ProbeText::Goto => format!("goto {label}{key};"),
        ProbeText::Default => format!("default:\\{class}::h({state},{key},true);break;"),
        ProbeText::Begin => format!("\\{class}::fb({state},\\{class}::${EPOCH_PROPERTY});"),
        ProbeText::Entered => format!("\\{class}::fe({state},{key});"),
        ProbeText::End { terminate } => {
            format!(
                "{}\\{class}::fa({state},{key});",
                if terminate { ";" } else { "" }
            )
        }
        ProbeText::FinallyHead => format!("\\{class}::fa({state},{key});"),
        ProbeText::Finally => "finally{".to_owned(),
        ProbeText::Start => format!("\\{class}::s({key});"),
        ProbeText::Decided { truthy, terminate } => format!(
            "{}\\{class}::v({key},{truthy});",
            if terminate { ";" } else { "" }
        ),
        // 記録のキー -1 は何も記録しない
        ProbeText::Forget => format!("\\{class}::h({key},-1,true);"),
        ProbeText::Miss { comma } => {
            format!(
                "{}\\{class}::z({state},{key})=>null",
                if comma { "," } else { "" }
            )
        }
    }
}

/// 式を包む呼び出しの始まり。`state` は状態のキー。改行を含まない。
fn wrap_open(kind: WrapKind, key: u32, state: u32) -> String {
    let class = RECORD_CLASS;
    let epoch = format!("\\{class}::${EPOCH_PROPERTY}");
    match kind {
        WrapKind::Truth => format!("\\{class}::b({key},{epoch},"),
        WrapKind::Coalesce => format!("\\{class}::c({key},{epoch},("),
        WrapKind::AssignInner => format!("\\{class}::r({key})??("),
        WrapKind::Arm => format!("\\{class}::h({state},{key},true)??("),
        WrapKind::Start => format!("\\{class}::s({state},{epoch},"),
        WrapKind::Compared => format!("\\{class}::h({state},{key})??("),
        // 中断した値の評価の間、ptest の呼び出しを途中のまま残さない(php は、中断した generator に途中の呼び出しの
        // フレームを写して持つ)。どの呼び出しも、値の評価の前か後で終わる
        // テストの番号は、s() が呼ばれたとき(値の評価の前)のもの。足す値はどれも generator のフレームの場所を取るので、
        // 少なくする
        WrapKind::SuspendingCondition => format!("\\{class}::s({key})??("),
        WrapKind::SuspendingTruth => format!("((\\{class}::s({key})??("),
        WrapKind::SuspendingStart => format!("(\\{class}::s({state})??("),
        // 配列の初めの要素を評価してから配列を作るので、値の評価の間に途中のものは無い
        WrapKind::SuspendingValue => format!("(\\{class}::s({key})??["),
    }
}

/// 式を包む呼び出しの終わり。`key` は記録のキー。
fn wrap_close(kind: WrapKind, key: u32) -> Cow<'static, str> {
    let class = RECORD_CLASS;
    match kind {
        WrapKind::Coalesce => Cow::Borrowed(")??null)"),
        WrapKind::Truth
        | WrapKind::AssignInner
        | WrapKind::Arm
        | WrapKind::Start
        | WrapKind::Compared
        | WrapKind::SuspendingCondition => Cow::Borrowed(")"),
        WrapKind::SuspendingTruth => Cow::Owned(format!(
            "))?\\{class}::v({key},true):\\{class}::v({key},false))"
        )),
        WrapKind::SuspendingStart => Cow::Borrowed("))"),
        WrapKind::SuspendingValue => Cow::Owned(format!(",\\{class}::q({key},null,null)][0])")),
    }
}

/// `insertions` を位置の順(同じ位置なら足した順)に `source` に埋め込む。
/// 記録のキーは `keys` から取る(行と分岐の記録が範囲の中にあることは、呼び出し側が確かめてある)。`label` は
/// `case` に足すラベルの名前の初め。
fn apply(
    source: &[u8],
    insertions: &mut [(u32, Insertion)],
    keys: &FileKeys,
    label: &str,
) -> Vec<u8> {
    insertions.sort_by_key(|&(offset, insertion)| (offset, insertion.order()));
    let mut out = Vec::with_capacity(source.len() + insertions.len() * 48);
    let mut copied = 0;
    let probe_key = |probe: u32| keys.base + keys.lines + 1 + probe;
    for &(offset, insertion) in insertions.iter() {
        let offset = offset as usize;
        out.extend_from_slice(&source[copied..offset]);
        copied = offset;
        let text: Cow<'static, str> = match insertion {
            Insertion::Open => Cow::Borrowed("{"),
            Insertion::Record(line) => Cow::Owned(record_statement(keys.base + line)),
            Insertion::Close { terminate: true } => Cow::Borrowed(";}"),
            Insertion::Close { terminate: false } => Cow::Borrowed("}"),
            Insertion::SwitchOpen { number, .. } => Cow::Owned(switch_call(number)),
            Insertion::ConditionOpen { truthy, falsy, .. } => {
                Cow::Owned(condition_call(truthy, falsy))
            }
            Insertion::SwitchClose { .. } => Cow::Borrowed(")"),
            Insertion::Probe { text, probe, state } => {
                Cow::Owned(probe_text(text, probe_key(probe), probe_key(state), label))
            }
            Insertion::WrapOpen {
                kind, probe, state, ..
            } => Cow::Owned(wrap_open(kind, probe_key(probe), probe_key(state))),
            Insertion::WrapClose { kind, probe, .. } => wrap_close(kind, probe_key(probe)),
        };
        // `return$a ?? 1` のように名前の文字の直後に `\` か名前で始まるものを埋め込むと、前の語とつながって
        // 1つの名前(`return\Ptest\...`)になる
        if out.last().copied().is_some_and(is_name_byte)
            && text
                .bytes()
                .next()
                .is_some_and(|b| b == b'\\' || is_name_byte(b))
        {
            out.push(b' ');
        }
        out.extend_from_slice(text.as_bytes());
    }
    out.extend_from_slice(&source[copied..]);
    out
}

/// PHP の名前に使われるバイトか。
fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// `ptest mutate` のための計装の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationInstrumented {
    /// 通過記録と mutant の切り替えの両方を埋め込んだソースと、通過記録を置いた行。
    pub instrumented: Instrumented,
    /// mutant と関数の一覧。mutant の番号は、`first` から、一覧の順に1つずつ増える。
    pub mutations: crate::mutation::Mutations,
}

/// `source` に、通過記録と mutant の切り替えの両方を埋め込む。`conditions` なら、条件の mutant も作る。
pub fn instrument_mutating(
    source: &[u8],
    syntax: SyntaxVersion,
    keys: &FileKeys,
    path: &str,
    first: u64,
    conditions: bool,
) -> Result<MutationInstrumented, InstrumentError> {
    with_instrumenter(|instrumenter| {
        instrumenter.instrument_mutating(source, syntax, keys, path, first, conditions)
    })
    .map_err(|error| InstrumentError::Thread(error.to_string()))?
}
