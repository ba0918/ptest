//! カバレッジのための計装: PHP のソース1つに、行数と各文の行を変えずに通過記録を埋め込む。PHP は実行しない。

use std::borrow::Cow;
use std::io;
use std::marker::PhantomData;
use std::num::NonZeroUsize;
use std::ops::ControlFlow;

use php_ast::ast::{
    ArrayElementKind, Attribute, BinaryOp, ClassMember, ClassMemberKind, EnumMember,
    EnumMemberKind, Expr, ExprKind, Name, NameKind, Param, PropertyHook, PropertyHookBody,
    PropertyHookKind, Stmt, StmtKind, UnaryPrefixOp, UseKind,
};
use php_ast::visitor::{
    Visitor, walk_attribute, walk_class_member, walk_enum_member, walk_expr, walk_param,
    walk_property_hook, walk_stmt,
};
use php_rs_parser::source_map::SourceMap;

use crate::discovery::PARSE_STACK_BYTES;
use crate::discovery::collect::{
    MAX_WALK_DEPTH, SyntaxError, line_of, parse, short_open_tag, short_tag_in, too_deep,
    walk_binary_chain,
};
use crate::mutation::{ANONYMOUS_LABELS, Found, Site, Unit, replacements};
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

/// 計装の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instrumented {
    /// 計装済みのソース。
    pub source: Vec<u8>,
    /// 通過記録を置いた行。昇順で重複なし。
    pub lines: Vec<u32>,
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
        // 範囲より長いソースのキーは、後ろのファイルのキーと重なる
        let lines = line_count(source);
        if lines > u64::from(keys.lines) {
            return Err(InstrumentError::KeyRange {
                lines,
                reserved: keys.lines,
            });
        }
        instrument_here(source, syntax, keys).map_err(InstrumentError::Syntax)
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
        let lines = line_count(source);
        if lines > u64::from(keys.lines) {
            return Err(InstrumentError::KeyRange {
                lines,
                reserved: keys.lines,
            });
        }
        let (instrumented, found) = instrument_walking(source, syntax, keys, Some(first))
            .map_err(InstrumentError::Syntax)?;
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
        let found = sites_here(source, syntax)?;
        Ok(crate::mutation::build(source, path, &found))
    }
}

fn instrument_here(
    source: &[u8],
    syntax: SyntaxVersion,
    keys: &FileKeys,
) -> Result<Instrumented, SyntaxError> {
    Ok(instrument_walking(source, syntax, keys, None)?.0)
}

/// 計装する。`switching` が `Some(最初の番号)` なら、mutant の切り替えも埋め込む。歩いて見つけた mutant の
/// 場所と関数も返す。
fn instrument_walking(
    source: &[u8],
    syntax: SyntaxVersion,
    keys: &FileKeys,
    switching: Option<u64>,
) -> Result<(Instrumented, Found), SyntaxError> {
    let text = parsable(source);
    let arena = php_rs_parser::bumpalo::Bump::new();
    let result = parse(&arena, &text, syntax)?;
    let mut walker = Walker::new(&text, &result.source_map);
    walker.switching = switching;
    if let ControlFlow::Break(TooDeep { offset }) = walker.statements(&result.program.stmts) {
        return Err(too_deep(line_of(&result.source_map, offset)));
    }
    if let Some(offset) = walker.short_tag {
        return Err(short_open_tag(line_of(&result.source_map, offset)));
    }
    // `__COMPILER_HALT_OFFSET__` は計装済みのソースでの位置になるので、記録を足すと、元のファイルを読む
    // コードが後ろのデータを読み違える。`declare(ticks=...)` の範囲では、記録の文も tick の回数に入る
    let halts = result
        .program
        .stmts
        .iter()
        .any(|stmt| matches!(stmt.kind, StmtKind::HaltCompiler(_)));
    if halts || walker.ticks {
        let unchanged = Instrumented {
            source: source.to_vec(),
            lines: Vec::new(),
        };
        return Ok((unchanged, Found::default()));
    }
    let Walker {
        mut insertions,
        mut recorded,
        found,
        ..
    } = walker;
    recorded.sort_unstable();
    recorded.dedup();
    let instrumented = Instrumented {
        source: apply(source, &mut insertions, keys),
        lines: recorded,
    };
    Ok((instrumented, found))
}

/// `source` の、mutant を作る二項演算子と関数([`crate::mutation`])。計装しないファイル(`declare(ticks=...)`
/// か `__halt_compiler()` のあるもの)では、どちらも空。
pub(crate) fn sites_here(source: &[u8], syntax: SyntaxVersion) -> Result<Found, SyntaxError> {
    let text = parsable(source);
    let arena = php_rs_parser::bumpalo::Bump::new();
    let result = parse(&arena, &text, syntax)?;
    let mut walker = Walker::new(&text, &result.source_map);
    if let ControlFlow::Break(TooDeep { offset }) = walker.statements(&result.program.stmts) {
        return Err(too_deep(line_of(&result.source_map, offset)));
    }
    if let Some(offset) = walker.short_tag {
        return Err(short_open_tag(line_of(&result.source_map, offset)));
    }
    let halts = result
        .program
        .stmts
        .iter()
        .any(|stmt| matches!(stmt.kind, StmtKind::HaltCompiler(_)));
    if halts || walker.ticks {
        return Ok(Found::default());
    }
    Ok(walker.found)
}

/// 歩く前の [`Walker`]。
impl<'a> Walker<'a> {
    fn new(text: &'a str, lines: &'a SourceMap) -> Walker<'a> {
        Walker {
            text,
            lines,
            in_body: false,
            covered: None,
            labels: 0,
            depth: 0,
            short_tag: None,
            ticks: false,
            global_namespace: true,
            function_imports: Vec::new(),
            in_assert: 0,
            insertions: Vec::new(),
            recorded: Vec::new(),
            statement_line: None,
            constant: 0,
            namespace: String::new(),
            classes: Vec::new(),
            property: None,
            unit: None,
            named: false,
            anonymous: [0; 3],
            found: Found::default(),
            switching: None,
        }
    }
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

/// 歩く入れ子が上限を超えた。`offset` は超えた文か式の始まり。
struct TooDeep {
    offset: u32,
}

struct Walker<'a> {
    text: &'a str,
    lines: &'a SourceMap,
    /// 関数、メソッド、クロージャ、プロパティフックの本体の中にいるか。
    in_body: bool,
    /// ここに来たなら通過記録が付いていると分かっている行(記録を置いた、または記録がある行の文の中の、
    /// 祖先の文か前の兄弟の文の行)。
    covered: Option<u32>,
    /// これまでに見たラベルの数。`goto` で飛び込めるので、ラベルの後ろは前の文を通ったと言えない。
    labels: usize,
    depth: usize,
    short_tag: Option<u32>,
    /// `declare(ticks=...)` を見たか。
    ticks: bool,
    /// 今の名前空間が、グローバルの名前空間か。
    global_namespace: bool,
    /// 今の名前空間の `use function` の取り込み(小文字の、取り込んだ名前と、先頭の `\` を除いた元の名前)。
    function_imports: Vec<(String, String)>,
    /// php が `assert()` として扱う呼び出しの引数の中にいる深さ。
    in_assert: usize,
    insertions: Vec<(u32, Insertion)>,
    recorded: Vec<u32>,
    /// 今いる、通過記録のある一番内側の文の開始行。そういう文の中にいなければ `None`。
    statement_line: Option<u32>,
    /// 引数の既定値か属性の引数(定数式)の中にいる深さ。
    constant: usize,
    /// 今の名前空間の名前(グローバルなら空)。
    namespace: String,
    /// 今いるクラスの名前。名前のある関数の中の無名クラスは `None`(そのメソッドは、外の関数に含める)。
    classes: Vec<Option<String>>,
    /// 今いるプロパティの名前(フックの名前のため)。
    property: Option<String>,
    /// 今いる関数([`Found::units`] の番号)。
    unit: Option<usize>,
    /// 今いる関数が、名前のある関数かメソッドか。
    named: bool,
    /// 名前のある関数の外の、クロージャ、アロー関数、無名クラスの数。
    anonymous: [u32; 3],
    found: Found,
    /// mutant の切り替えを埋め込むなら、次の mutant の番号。
    switching: Option<u64>,
}

impl Walker<'_> {
    fn line(&self, offset: u32) -> u32 {
        line_of(self.lines, offset)
    }

    fn enter(&mut self, offset: u32) -> ControlFlow<TooDeep> {
        self.depth += 1;
        if self.depth > MAX_WALK_DEPTH {
            ControlFlow::Break(TooDeep { offset })
        } else {
            ControlFlow::Continue(())
        }
    }

    /// 通過記録を置ける文か。宣言だけの文と、`<?=` で始まる echo(前がコードの外の文字なので置けない)は
    /// 置かない。
    fn recordable(&self, stmt: &Stmt<'_, '_>) -> bool {
        match &stmt.kind {
            StmtKind::Echo(_) => !self.text[stmt.span.start as usize..].starts_with("<?="),
            StmtKind::Expression(_)
            | StmtKind::Return(_)
            | StmtKind::If(_)
            | StmtKind::While(_)
            | StmtKind::For(_)
            | StmtKind::Foreach(_)
            | StmtKind::DoWhile(_)
            | StmtKind::Break(_)
            | StmtKind::Continue(_)
            | StmtKind::Switch(_)
            | StmtKind::Throw(_)
            | StmtKind::TryCatch(_)
            | StmtKind::Unset(_)
            | StmtKind::Goto(_) => true,
            _ => false,
        }
    }

    /// 文の並び。前の文が同じ行に記録を持てば、後ろの文には置かない。
    fn statements(&mut self, stmts: &[Stmt<'_, '_>]) -> ControlFlow<TooDeep> {
        let outer = self.covered;
        for stmt in stmts {
            let labels = self.labels;
            self.statement(stmt, false)?;
            if self.labels != labels {
                self.covered = None;
            } else if self.in_body && self.recordable(stmt) {
                self.covered = Some(self.line(stmt.span.start));
            }
        }
        self.covered = outer;
        ControlFlow::Continue(())
    }

    /// 文1つ。`brace_less` なら、波括弧の無い制御構文の本体で、記録を置くなら波括弧で囲む。
    fn statement(&mut self, stmt: &Stmt<'_, '_>, brace_less: bool) -> ControlFlow<TooDeep> {
        self.enter(stmt.span.start)?;
        let line = self.line(stmt.span.start);
        let counts = self.in_body && self.recordable(stmt);
        let record = counts && self.covered != Some(line);
        if record {
            if brace_less {
                self.insertions.push((stmt.span.start, Insertion::Open));
            }
            self.insertions
                .push((stmt.span.start, Insertion::Record(line)));
            self.recorded.push(line);
        }
        let outer = (self.covered, self.statement_line);
        if counts {
            self.covered = Some(line);
            self.statement_line = Some(line);
        } else {
            self.statement_line = None;
        }
        self.children(stmt)?;
        (self.covered, self.statement_line) = outer;
        if record && brace_less {
            let end = stmt.span.end;
            let last = self.text.as_bytes()[..end as usize].last().copied();
            let terminate = !matches!(last, Some(b';' | b'}'));
            self.insertions.push((end, Insertion::Close { terminate }));
        }
        self.depth -= 1;
        ControlFlow::Continue(())
    }

    /// 制御構文の本体。
    fn body(&mut self, body: &Stmt<'_, '_>) -> ControlFlow<TooDeep> {
        let brace_less = !matches!(body.kind, StmtKind::Block(_));
        self.statement(body, brace_less)
    }

    fn children(&mut self, stmt: &Stmt<'_, '_>) -> ControlFlow<TooDeep> {
        match &stmt.kind {
            StmtKind::If(branches) => {
                self.visit_expr(&branches.condition)?;
                self.body(branches.then_branch)?;
                for elseif in branches.elseif_branches.iter() {
                    self.visit_expr(&elseif.condition)?;
                    self.body(&elseif.body)?;
                }
                if let Some(otherwise) = branches.else_branch {
                    self.body(otherwise)?;
                }
                ControlFlow::Continue(())
            }
            StmtKind::While(looped) => {
                self.visit_expr(&looped.condition)?;
                self.body(looped.body)
            }
            StmtKind::For(looped) => {
                for expr in looped
                    .init
                    .iter()
                    .chain(looped.condition.iter())
                    .chain(looped.update.iter())
                {
                    self.visit_expr(expr)?;
                }
                self.body(looped.body)
            }
            StmtKind::Foreach(looped) => {
                self.visit_expr(&looped.expr)?;
                if let Some(key) = &looped.key {
                    self.visit_expr(key)?;
                }
                self.visit_expr(&looped.value)?;
                self.body(looped.body)
            }
            StmtKind::DoWhile(looped) => {
                self.body(looped.body)?;
                self.visit_expr(&looped.condition)
            }
            StmtKind::Declare(declare) => {
                for (name, expr) in declare.directives.iter() {
                    self.ticks |= name.eq_ignore_ascii_case("ticks");
                    self.visit_expr(expr)?;
                }
                match declare.body {
                    Some(body) => self.body(body),
                    None => ControlFlow::Continue(()),
                }
            }
            StmtKind::Switch(switch) => {
                self.visit_expr(&switch.expr)?;
                for case in switch.body.cases.iter() {
                    if let Some(value) = &case.value {
                        self.visit_expr(value)?;
                    }
                    self.statements(&case.body)?;
                }
                ControlFlow::Continue(())
            }
            StmtKind::Namespace(namespace) => {
                self.global_namespace = namespace.name.is_none();
                self.namespace = namespace
                    .name
                    .as_ref()
                    .map(|name| name.join_parts().trim_start_matches('\\').to_owned())
                    .unwrap_or_default();
                self.function_imports.clear();
                walk_stmt(self, stmt)
            }
            StmtKind::Use(declaration) => {
                for item in declaration.uses.iter() {
                    if !matches!(item.kind.unwrap_or(declaration.kind), UseKind::Function) {
                        continue;
                    }
                    let target = item
                        .name
                        .join_parts()
                        .trim_start_matches('\\')
                        .to_ascii_lowercase();
                    let local = match item.alias.and_then(|a| a.as_str()) {
                        Some(alias) => alias.to_ascii_lowercase(),
                        None => target.rsplit('\\').next().unwrap_or(&target).to_owned(),
                    };
                    self.function_imports.push((local, target));
                }
                ControlFlow::Continue(())
            }
            StmtKind::Function(function) => {
                let name = self.qualified(function.name.as_str().unwrap_or_default());
                let start = attributes_start(&function.attributes, stmt.span.start);
                self.named_unit(name, start, stmt.span.end, |this| {
                    this.function_body(|this| walk_stmt(this, stmt))
                })
            }
            StmtKind::Class(class) => {
                let name = class.name.and_then(|n| n.as_str()).unwrap_or_default();
                self.in_class(Some(self.qualified(name)), |this| {
                    this.class_body(|this| walk_stmt(this, stmt))
                })
            }
            StmtKind::Interface(class) => {
                let name = self.qualified(class.name.as_str().unwrap_or_default());
                self.in_class(Some(name), |this| {
                    this.class_body(|this| walk_stmt(this, stmt))
                })
            }
            StmtKind::Trait(class) => {
                let name = self.qualified(class.name.as_str().unwrap_or_default());
                self.in_class(Some(name), |this| {
                    this.class_body(|this| walk_stmt(this, stmt))
                })
            }
            StmtKind::Enum(class) => {
                let name = self.qualified(class.name.as_str().unwrap_or_default());
                self.in_class(Some(name), |this| {
                    this.class_body(|this| walk_stmt(this, stmt))
                })
            }
            StmtKind::Label(_) => {
                self.labels += 1;
                ControlFlow::Continue(())
            }
            StmtKind::InlineHtml(_) => {
                let start = stmt.span.start as usize;
                let text = &self.text.as_bytes()[start..stmt.span.end as usize];
                if self.short_tag.is_none()
                    && let Some(position) = short_tag_in(text)
                {
                    self.short_tag = u32::try_from(start + position).ok();
                }
                ControlFlow::Continue(())
            }
            _ => walk_stmt(self, stmt),
        }
    }

    /// 呼び出す関数の名前 `name` を、php がグローバルの `assert` に解決するか。php はその呼び出しを
    /// 特別にコンパイルし、失敗したときの説明に引数のコードを入れる。名前空間の中の修飾されない `assert` は、
    /// 実行時に解決されるが、php は `assert` という名前の関数を他に定義させないので、同じく扱う。
    fn is_assert(&self, name: &Expr<'_, '_>) -> bool {
        let unqualified = |local: &str| {
            let local = local.to_ascii_lowercase();
            match self.function_imports.iter().find(|(l, _)| *l == local) {
                Some((_, target)) => target == "assert",
                None => local == "assert",
            }
        };
        match &name.kind {
            ExprKind::Name(name) => self.name_is_assert(name, unqualified),
            ExprKind::Identifier(name) => unqualified(name.as_str()),
            _ => false,
        }
    }

    fn name_is_assert(&self, name: &Name<'_, '_>, unqualified: impl Fn(&str) -> bool) -> bool {
        let last = name.parts_slice().last().copied().unwrap_or_default();
        match name.kind() {
            NameKind::Unqualified => unqualified(last),
            NameKind::FullyQualified => name
                .join_parts()
                .trim_start_matches('\\')
                .eq_ignore_ascii_case("assert"),
            NameKind::Relative => self.global_namespace && last.eq_ignore_ascii_case("assert"),
            _ => false,
        }
    }

    /// 名前空間込みの名前。
    fn qualified(&self, name: &str) -> String {
        if self.namespace.is_empty() {
            name.to_owned()
        } else {
            format!("{}\\{name}", self.namespace)
        }
    }

    /// 名前のある関数かメソッド `name`(範囲 `start..end`)の中を歩く。
    fn named_unit(
        &mut self,
        name: String,
        start: u32,
        end: u32,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        self.found.units.push(Unit { name, start, end });
        let outer = (self.unit, self.named);
        self.unit = Some(self.found.units.len() - 1);
        self.named = true;
        let result = walk(self);
        (self.unit, self.named) = outer;
        result
    }

    /// 名前の無いもの(`kind` は 0 がクロージャ、1 がアロー関数、2 が無名クラス)の中を歩く。名前のある関数の
    /// 中なら、その関数のものとする。外なら、それを1つの関数とし、ファイルの中の順番で名前を付ける。
    fn anonymous_unit(
        &mut self,
        kind: usize,
        start: u32,
        end: u32,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        if self.named {
            return if kind == 2 {
                self.in_class(None, walk)
            } else {
                walk(self)
            };
        }
        self.anonymous[kind] += 1;
        let label = ANONYMOUS_LABELS[kind];
        let name = format!("{{{label}#{}}}", self.anonymous[kind]);
        if kind == 2 {
            self.in_class(Some(name), walk)
        } else {
            self.named_unit(name, start, end, |this| {
                // 名前のある関数ではないので、中の無名のものも、これに含める
                this.named = true;
                walk(this)
            })
        }
    }

    fn in_class(
        &mut self,
        name: Option<String>,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        self.classes.push(name);
        let result = walk(self);
        self.classes.pop();
        result
    }

    /// メソッドかフック `member`(範囲 `start..end`)の中を歩く。名前のある関数の中の無名クラスのものなら、
    /// その関数のものとする。
    fn method_unit(
        &mut self,
        member: &str,
        start: u32,
        end: u32,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        match self.classes.last().cloned().flatten() {
            Some(class) => self.named_unit(format!("{class}::{member}"), start, end, walk),
            None => walk(self),
        }
    }

    /// 二項演算子のつながり `expr` の中で、mutant を作る演算子を、演算子の位置の順に記録する。
    fn binary_sites(&mut self, expr: &Expr<'_, '_>) {
        let (Some(line), Some(unit)) = (self.statement_line, self.unit) else {
            return;
        };
        if !self.in_body || self.in_assert > 0 || self.constant > 0 {
            return;
        }
        let mut chain = Vec::new();
        let mut node = expr;
        while let ExprKind::Binary(binary) = &node.kind {
            chain.push(node);
            node = binary.left;
        }
        for node in chain.into_iter().rev() {
            let ExprKind::Binary(binary) = &node.kind else {
                continue;
            };
            let Some((_, replaced)) = replacements(binary.op) else {
                continue;
            };
            if let Some(number) = self.switching {
                self.switching = Some(number + replaced.len() as u64);
                self.wrap(binary.right, number);
                // php は、左が false、true、null の定数の `==` などを、別の命令にコンパイルする
                let equality = matches!(
                    binary.op,
                    BinaryOp::Equal
                        | BinaryOp::NotEqual
                        | BinaryOp::Identical
                        | BinaryOp::NotIdentical
                );
                // 論理の演算子は、左が定数の式なら、php が飛ぶ命令を出さない(右をコンパイルしないこともある)
                let logical = matches!(
                    binary.op,
                    BinaryOp::BooleanAnd
                        | BinaryOp::BooleanOr
                        | BinaryOp::LogicalAnd
                        | BinaryOp::LogicalOr
                );
                if (equality && !matches!(binary.left.kind, ExprKind::Variable(_)))
                    || (logical && folds(binary.left))
                {
                    self.wrap(binary.left, 0);
                }
            }
            self.found.sites.push(Site {
                op: binary.op,
                line,
                unit,
                expr: (node.span.start, node.span.end),
                left: (binary.left.span.start, binary.left.span.end),
                right: (binary.right.span.start, binary.right.span.end),
            });
        }
    }

    /// 被演算子 `operand` を、番号 `number` の切り替えの呼び出しで包む。
    fn wrap(&mut self, operand: &Expr<'_, '_>, number: u64) {
        let length = operand.span.end - operand.span.start;
        self.insertions
            .push((operand.span.start, Insertion::SwitchOpen { number, length }));
        self.insertions
            .push((operand.span.end, Insertion::SwitchClose { length }));
    }

    /// 関数、メソッド、クロージャ、プロパティフックの本体の中を歩く。
    fn function_body(
        &mut self,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        self.within(true, walk)
    }

    /// クラス、インターフェース、トレイト、enum の宣言の中を歩く。
    fn class_body(
        &mut self,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        self.within(false, walk)
    }

    fn within(
        &mut self,
        in_body: bool,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        let outer = (
            self.in_body,
            self.covered,
            self.statement_line,
            self.constant,
        );
        // php は、失敗した assert() の説明に引数のコードを入れるので、そこにある本体には記録を置かない
        self.in_body = in_body && self.in_assert == 0;
        self.covered = None;
        self.statement_line = None;
        self.constant = 0;
        let result = walk(self);
        (
            self.in_body,
            self.covered,
            self.statement_line,
            self.constant,
        ) = outer;
        result
    }
}

impl<'arena, 'src> Visitor<'arena, 'src> for Walker<'_> {
    type Break = TooDeep;

    fn visit_stmt(&mut self, stmt: &Stmt<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.statement(stmt, false)
    }

    fn visit_block(&mut self, block: &php_ast::ast::Block<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.statements(&block.stmts)
    }

    fn visit_expr(&mut self, expr: &Expr<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.enter(expr.span.start)?;
        let result = match &expr.kind {
            ExprKind::Binary(_) => {
                self.binary_sites(expr);
                walk_binary_chain(self, expr)
            }
            ExprKind::Closure(closure) => {
                let start = attributes_start(&closure.attributes, expr.span.start);
                self.anonymous_unit(0, start, expr.span.end, |this| {
                    this.function_body(|this| walk_expr(this, expr))
                })
            }
            ExprKind::ArrowFunction(arrow) => {
                let start = attributes_start(&arrow.attributes, expr.span.start);
                self.anonymous_unit(1, start, expr.span.end, |this| walk_expr(this, expr))
            }
            ExprKind::AnonymousClass(_) => {
                self.anonymous_unit(2, expr.span.start, expr.span.end, |this| {
                    this.class_body(|this| walk_expr(this, expr))
                })
            }
            ExprKind::FunctionCall(call) if self.is_assert(call.name) => {
                self.in_assert += 1;
                let result = walk_expr(self, expr);
                self.in_assert -= 1;
                result
            }
            _ => walk_expr(self, expr),
        };
        self.depth -= 1;
        result
    }

    fn visit_param(&mut self, param: &Param<'arena, 'src>) -> ControlFlow<TooDeep> {
        // 既定値は定数式
        self.constant += 1;
        // コンストラクタで宣言するプロパティのフックは、その引数の名前のプロパティのもの
        let outer = self
            .property
            .replace(param.name.as_str().unwrap_or_default().to_owned());
        let result = walk_param(self, param);
        self.property = outer;
        self.constant -= 1;
        result
    }

    fn visit_attribute(&mut self, attribute: &Attribute<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.constant += 1;
        let result = walk_attribute(self, attribute);
        self.constant -= 1;
        result
    }

    fn visit_class_member(&mut self, member: &ClassMember<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &member.kind {
            ClassMemberKind::Method(method) => {
                let name = method.name.as_str().unwrap_or_default();
                let start = attributes_start(&method.attributes, member.span.start);
                self.method_unit(name, start, member.span.end, |this| {
                    this.function_body(|this| walk_class_member(this, member))
                })
            }
            ClassMemberKind::Property(property) => {
                let outer = self
                    .property
                    .replace(property.name.as_str().unwrap_or_default().to_owned());
                let result = walk_class_member(self, member);
                self.property = outer;
                result
            }
            _ => walk_class_member(self, member),
        }
    }

    fn visit_enum_member(&mut self, member: &EnumMember<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &member.kind {
            EnumMemberKind::Method(method) => {
                let name = method.name.as_str().unwrap_or_default();
                let start = attributes_start(&method.attributes, member.span.start);
                self.method_unit(name, start, member.span.end, |this| {
                    this.function_body(|this| walk_enum_member(this, member))
                })
            }
            _ => walk_enum_member(self, member),
        }
    }

    fn visit_property_hook(&mut self, hook: &PropertyHook<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &hook.body {
            PropertyHookBody::Block(_) => {
                let kind = match hook.kind {
                    PropertyHookKind::Get => "get",
                    PropertyHookKind::Set => "set",
                    _ => "hook",
                };
                let name = format!("${}::{kind}", self.property.as_deref().unwrap_or_default());
                let start = attributes_start(&hook.attributes, hook.span.start);
                self.method_unit(&name, start, hook.span.end, |this| {
                    this.function_body(|this| walk_property_hook(this, hook))
                })
            }
            _ => walk_property_hook(self, hook),
        }
    }
}

/// 属性があれば、その先頭。無ければ `start`。
fn attributes_start(attributes: &[Attribute<'_, '_>], start: u32) -> u32 {
    attributes
        .iter()
        .map(|attribute| attribute.span.start)
        .fold(start, u32::min)
}

/// `expr` が、php がコンパイルの時点で値を決める式か(リテラル、定数、クラス定数と、それだけからなる
/// 単項と二項の演算子の式と配列)。mutant のある二項演算子を含む式は、その右を切り替えの呼び出しで包むので、
/// 含まない。包む呼び出しは入れ子にならない。
fn folds(expr: &Expr<'_, '_>) -> bool {
    let mut pending = vec![expr];
    while let Some(node) = pending.pop() {
        match &node.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::String(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::Nowdoc { .. }
            | ExprKind::Name(_)
            | ExprKind::MagicConst(_)
            | ExprKind::ClassConstAccess(_) => {}
            ExprKind::Parenthesized(inner) => pending.push(inner),
            ExprKind::UnaryPrefix(unary)
                if matches!(
                    unary.op,
                    UnaryPrefixOp::Negate
                        | UnaryPrefixOp::Plus
                        | UnaryPrefixOp::BooleanNot
                        | UnaryPrefixOp::BitwiseNot
                ) =>
            {
                pending.push(unary.operand);
            }
            ExprKind::Binary(binary) if replacements(binary.op).is_none() => {
                pending.push(binary.left);
                pending.push(binary.right);
            }
            ExprKind::Array(elements) => {
                for element in elements.iter() {
                    let ArrayElementKind::Value(value) = &element.kind else {
                        return false;
                    };
                    pending.push(value);
                    pending.extend(element.key.as_ref());
                }
            }
            _ => return false,
        }
    }
    true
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
