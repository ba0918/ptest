//! カバレッジのための計装: PHP のソース1つに、行数と各文の行を変えずに通過記録を埋め込む。PHP は実行しない。

use std::borrow::Cow;
use std::io;
use std::marker::PhantomData;
use std::num::NonZeroUsize;
mod walk;
use crate::discovery::PARSE_STACK_BYTES;
use crate::discovery::collect::SyntaxError;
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
/// キーは、ファイルの基準の番号に行を足した整数である。ファイルごとに、そのファイルの行数ぶんの範囲
/// (基準の番号 + 1 から、基準の番号 + 行数まで)を、前のファイルの範囲のすぐ後ろに予約する。そのため、
/// 1つの `KeySpace` から予約したファイルどうしのキーは重ならず、キーから基準の番号を引くと行になる。
/// キーは 32 ビットの符号なし整数に収める(ワーカーが本体に、1つ 4 バイトで送れるように)。予約できるのは、
/// 全てのファイルの行数の合計が `u32::MAX`(4,294,967,295)行までで、超える予約はエラーになる。ファイルの
/// 数には、これとは別の上限は無い。キー 0 は使わない。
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

    /// 行数が `lines` のファイルに、キーの範囲を予約する([`line_count`] で数える)。
    pub fn reserve(&mut self, lines: u64) -> Result<FileKeys, KeySpaceExhausted> {
        let exhausted = || KeySpaceExhausted {
            lines,
            reserved: self.next,
        };
        let count = u32::try_from(lines).map_err(|_| exhausted())?;
        let next = self.next.checked_add(count).ok_or_else(exhausted)?;
        let keys = FileKeys {
            base: self.next,
            lines: count,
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
    /// 版に入れる、関数ごとの範囲とハッシュ([`crate::affected`])。
    pub shape: crate::affected::shape::Shape,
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
            .stack_size(PARSE_STACK_BYTES)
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
    std::thread::scope(|scope| {
        let mut workers = Vec::with_capacity(count.get());
        let mut refused = None;
        for n in 0..count.get() {
            let spawned = if may_spawn(n) {
                std::thread::Builder::new()
                    .stack_size(PARSE_STACK_BYTES)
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
        instrument_walking(source, syntax, keys, None).map(|(instrumented, _)| instrumented)
    }

    /// [`instrument_mutating`] と同じ計装を、このスレッドの上で行う。
    pub fn instrument_mutating(
        &self,
        source: &[u8],
        syntax: SyntaxVersion,
        keys: &FileKeys,
        path: &str,
        first: u64,
    ) -> Result<MutationInstrumented, InstrumentError> {
        let (instrumented, found) = instrument_walking(source, syntax, keys, Some(first))?;
        Ok(MutationInstrumented {
            instrumented,
            mutations: crate::mutation::build(source, path, &found),
        })
    }

    /// [`crate::mutation::mutations`] と同じ一覧を、このスレッドの上で作る。
    pub fn mutations(
        &self,
        source: &[u8],
        syntax: SyntaxVersion,
        path: &str,
    ) -> Result<crate::mutation::Mutations, SyntaxError> {
        let found = walk::analyze(source, syntax, None)?.found;
        Ok(crate::mutation::build(source, path, &found))
    }
}

/// 計装する。`switching` が `Some(最初の番号)` なら、mutant の切り替えも埋め込む。歩いて見つけた mutant の
/// 場所と関数も返す。
fn instrument_walking(
    source: &[u8],
    syntax: SyntaxVersion,
    keys: &FileKeys,
    switching: Option<u64>,
) -> Result<(Instrumented, Found), InstrumentError> {
    // 範囲より長いソースのキーは、後ろのファイルのキーと重なる
    let lines = line_count(source);
    if lines > u64::from(keys.lines) {
        return Err(InstrumentError::KeyRange {
            lines,
            reserved: keys.lines,
        });
    }
    let walk::Plan {
        mut insertions,
        mut recorded,
        found,
        branches,
    } = walk::analyze(source, syntax, switching).map_err(InstrumentError::Syntax)?;
    recorded.sort_unstable();
    recorded.dedup();
    let mut records: Vec<u32> = insertions
        .iter()
        .filter(|(_, insertion)| matches!(insertion, Insertion::Record(_)))
        .map(|(at, _)| *at)
        .collect();
    records.sort_unstable();
    let shape = crate::affected::shape::shape(source, &parsable(source), &found.units, &records);
    let instrumented = Instrumented {
        source: apply(source, &mut insertions, keys),
        lines: recorded,
        branches,
        shape,
    };
    Ok((instrumented, found))
}

/// 解析器に渡すテキスト。UTF-8 として正しくないバイトは、同じ長さの [`STAND_IN`] にする(位置と行を
/// 元のバイト列と揃えるため)。
pub(crate) fn parsable(source: &[u8]) -> Cow<'_, str> {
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

/// 元のソースに埋め込むもの。
#[derive(Debug, Clone, Copy)]
enum Insertion {
    /// 波括弧の無い本体の始まり。
    Open,
    /// 通過記録。
    Record(u32),
    /// 波括弧の無い本体の終わり。`terminate` なら、本体が `;` でなく `?>` で終わっているので `;` を足す。
    Close { terminate: bool },
    /// mutant の切り替えで包む被演算子(長さ `length`)の始まり。`number` は mutant の番号(0 はどれでもない)。
    SwitchOpen { number: u64, length: u32 },
    /// mutant の切り替えで包む被演算子(長さ `length`)の終わり。
    SwitchClose { length: u32 },
}

impl Insertion {
    /// 同じ位置に埋め込むものの順番。包む被演算子の終わりは、文の埋め込みより前で、内側のものから。包む
    /// 被演算子の始まりは、文の埋め込みより後ろで、外側のものから。文の埋め込みどうしは、足した順。
    fn order(&self) -> (u8, u32) {
        match *self {
            Insertion::SwitchClose { length } => (0, length),
            Insertion::Open | Insertion::Record(_) | Insertion::Close { .. } => (1, 0),
            Insertion::SwitchOpen { length, .. } => (2, u32::MAX - length),
        }
    }
}

/// mutant の切り替えで被演算子を包む呼び出しの始まり。改行を含まない。
pub fn switch_call(number: u64) -> String {
    format!("\\{RECORD_CLASS}::m({number}, ")
}

/// `insertions` を位置の順(同じ位置なら足した順)に `source` に埋め込む。
/// 記録のキーは `keys` から取る(行が範囲の中にあることは、呼び出し側が確かめてある)。
fn apply(source: &[u8], insertions: &mut [(u32, Insertion)], keys: &FileKeys) -> Vec<u8> {
    insertions.sort_by_key(|&(offset, insertion)| (offset, insertion.order()));
    let mut out = Vec::with_capacity(source.len() + insertions.len() * 48);
    let mut copied = 0;
    for &(offset, insertion) in insertions.iter() {
        let offset = offset as usize;
        out.extend_from_slice(&source[copied..offset]);
        copied = offset;
        match insertion {
            Insertion::Open => out.push(b'{'),
            Insertion::Record(line) => {
                let key = keys.base + line;
                out.extend_from_slice(record_statement(key).as_bytes());
            }
            Insertion::Close { terminate } => {
                if terminate {
                    out.push(b';');
                }
                out.push(b'}');
            }
            Insertion::SwitchOpen { number, .. } => {
                out.extend_from_slice(switch_call(number).as_bytes());
            }
            Insertion::SwitchClose { .. } => out.push(b')'),
        }
    }
    out.extend_from_slice(&source[copied..]);
    out
}

/// `ptest mutate` のための計装の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationInstrumented {
    /// 通過記録と mutant の切り替えの両方を埋め込んだソースと、通過記録を置いた行。
    pub instrumented: Instrumented,
    /// mutant と関数の一覧。mutant の番号は、`first` から、一覧の順に1つずつ増える。
    pub mutations: crate::mutation::Mutations,
}

/// `source` に、通過記録と mutant の切り替えの両方を埋め込む。
pub fn instrument_mutating(
    source: &[u8],
    syntax: SyntaxVersion,
    keys: &FileKeys,
    path: &str,
    first: u64,
) -> Result<MutationInstrumented, InstrumentError> {
    with_instrumenter(|instrumenter| {
        instrumenter.instrument_mutating(source, syntax, keys, path, first)
    })
    .map_err(|error| InstrumentError::Thread(error.to_string()))?
}
