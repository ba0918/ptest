//! カバレッジのための計装: PHP のソース1つに、行数と各文の行を変えずに通過記録を埋め込む。PHP は実行しない。

use std::borrow::Cow;
use std::io;
use std::marker::PhantomData;
use std::ops::ControlFlow;

use php_ast::ast::{
    ClassMember, ClassMemberKind, EnumMember, EnumMemberKind, Expr, ExprKind, PropertyHook,
    PropertyHookBody, Stmt, StmtKind,
};
use php_ast::visitor::{
    Visitor, walk_class_member, walk_enum_member, walk_expr, walk_property_hook, walk_stmt,
};
use php_rs_parser::source_map::SourceMap;

use crate::discovery::PARSE_STACK_BYTES;
use crate::discovery::collect::{
    MAX_WALK_DEPTH, SyntaxError, line_of, parse, short_open_tag, short_tag_in, too_deep,
    walk_binary_chain,
};
use crate::php_version::SyntaxVersion;

/// 通過記録を受けるクラス(名前空間込み、先頭の `\` なし)。
pub const RECORD_CLASS: &str = "Ptest\\Internal\\Coverage";

/// 通過記録を受ける、[`RECORD_CLASS`] の静的プロパティ。配列で、キーは `ファイルのパス:行`。ファイルの
/// パスは計装済みのコードの `__FILE__` の値である。
pub const RECORD_PROPERTY: &str = "hits";

/// `line` 行の通過記録の文。改行を含まない。キーの連結はコンパイル時に1つの文字列になる。
pub fn record_statement(line: u32) -> String {
    format!("\\{RECORD_CLASS}::${RECORD_PROPERTY}[__FILE__.':{line}']=1;")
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
}

/// 解析器に渡すために、UTF-8 として正しくないバイトを1つずつ置き換える文字。PHP は 0x80 以上のバイトを
/// 名前の文字として読むので、名前の文字にする。数値の中で意味を持つ文字(`_`、`e`、`x`、`b`、`o`、16進の
/// 数字)と、キーワードに使われる文字は避ける。
const STAND_IN: char = 'z';

/// `source` を `syntax` の構文として解析し、関数、メソッド、クロージャ、プロパティフックの本体にある
/// 実行可能な文の前に通過記録を埋め込む。解析は、深い入れ子でもスタックが尽きないように、専用の
/// スレッドで行う。いくつものソースを計装するなら、スレッドを1回だけ作る [`with_instrumenter`] を使う。
pub fn instrument(source: &[u8], syntax: SyntaxVersion) -> Result<Instrumented, InstrumentError> {
    with_instrumenter(|instrumenter| instrumenter.instrument(source, syntax))
        .map_err(|error| InstrumentError::Thread(error.to_string()))?
        .map_err(InstrumentError::Syntax)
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

/// 計装するもの。[`with_instrumenter`] のスレッドの上でだけ作られ、ほかのスレッドには渡せないので、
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
    ) -> Result<Instrumented, SyntaxError> {
        instrument_here(source, syntax)
    }
}

fn instrument_here(source: &[u8], syntax: SyntaxVersion) -> Result<Instrumented, SyntaxError> {
    let text = parsable(source);
    let arena = php_rs_parser::bumpalo::Bump::new();
    let result = parse(&arena, &text, syntax)?;
    let mut walker = Walker {
        text: &text,
        lines: &result.source_map,
        in_body: false,
        covered: None,
        labels: 0,
        depth: 0,
        short_tag: None,
        insertions: Vec::new(),
        recorded: Vec::new(),
    };
    if let ControlFlow::Break(TooDeep { offset }) = walker.statements(&result.program.stmts) {
        return Err(too_deep(line_of(&result.source_map, offset)));
    }
    if let Some(offset) = walker.short_tag {
        return Err(short_open_tag(line_of(&result.source_map, offset)));
    }
    // `__COMPILER_HALT_OFFSET__` は計装済みのソースでの位置になるので、記録を足すと、元のファイルを読む
    // コードが後ろのデータを読み違える
    let halts = result
        .program
        .stmts
        .iter()
        .any(|stmt| matches!(stmt.kind, StmtKind::HaltCompiler(_)));
    if halts {
        return Ok(Instrumented {
            source: source.to_vec(),
            lines: Vec::new(),
        });
    }
    let Walker {
        mut insertions,
        mut recorded,
        ..
    } = walker;
    recorded.sort_unstable();
    recorded.dedup();
    Ok(Instrumented {
        source: apply(source, &mut insertions),
        lines: recorded,
    })
}

/// 解析器に渡すテキスト。UTF-8 として正しくないバイトは、同じ長さの [`STAND_IN`] にする(位置と行を
/// 元のバイト列と揃えるため)。
fn parsable(source: &[u8]) -> Cow<'_, str> {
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
}

/// `insertions` を位置の順(同じ位置なら足した順)に `source` に埋め込む。
fn apply(source: &[u8], insertions: &mut [(u32, Insertion)]) -> Vec<u8> {
    insertions.sort_by_key(|&(offset, _)| offset);
    let mut out = Vec::with_capacity(source.len() + insertions.len() * 48);
    let mut copied = 0;
    for &(offset, insertion) in insertions.iter() {
        let offset = offset as usize;
        out.extend_from_slice(&source[copied..offset]);
        copied = offset;
        match insertion {
            Insertion::Open => out.push(b'{'),
            Insertion::Record(line) => out.extend_from_slice(record_statement(line).as_bytes()),
            Insertion::Close { terminate } => {
                if terminate {
                    out.push(b';');
                }
                out.push(b'}');
            }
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
    insertions: Vec<(u32, Insertion)>,
    recorded: Vec<u32>,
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
        let outer = self.covered;
        if counts {
            self.covered = Some(line);
        }
        self.children(stmt)?;
        self.covered = outer;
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
                for (_, expr) in declare.directives.iter() {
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
            StmtKind::Function(_) => self.function_body(|this| walk_stmt(this, stmt)),
            StmtKind::Class(_)
            | StmtKind::Interface(_)
            | StmtKind::Trait(_)
            | StmtKind::Enum(_) => self.class_body(|this| walk_stmt(this, stmt)),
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
        let outer = (self.in_body, self.covered);
        self.in_body = in_body;
        self.covered = None;
        let result = walk(self);
        (self.in_body, self.covered) = outer;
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
            ExprKind::Binary(_) => walk_binary_chain(self, expr),
            ExprKind::Closure(_) => self.function_body(|this| walk_expr(this, expr)),
            ExprKind::AnonymousClass(_) => self.class_body(|this| walk_expr(this, expr)),
            _ => walk_expr(self, expr),
        };
        self.depth -= 1;
        result
    }

    fn visit_class_member(&mut self, member: &ClassMember<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &member.kind {
            ClassMemberKind::Method(_) => {
                self.function_body(|this| walk_class_member(this, member))
            }
            _ => walk_class_member(self, member),
        }
    }

    fn visit_enum_member(&mut self, member: &EnumMember<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &member.kind {
            EnumMemberKind::Method(_) => self.function_body(|this| walk_enum_member(this, member)),
            _ => walk_enum_member(self, member),
        }
    }

    fn visit_property_hook(&mut self, hook: &PropertyHook<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &hook.body {
            PropertyHookBody::Block(_) => self.function_body(|this| walk_property_hook(this, hook)),
            _ => walk_property_hook(self, hook),
        }
    }
}
