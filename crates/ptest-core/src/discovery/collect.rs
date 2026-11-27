//! 1つの PHP ファイルのソースから、テストと検査に必要な情報を集める。PHP は実行しない。

use std::convert::Infallible;
use std::ops::ControlFlow;

use php_ast::Span;
use php_ast::ast::{
    ArgKind, Attribute, ClassMember, ClassMemberKind, EnumMember, EnumMemberKind, Expr, ExprKind,
    FunctionDecl, Ident, NamespaceBody, Param, PropertyHook, Stmt, StmtKind, UseKind,
};
use php_ast::resolve::{NameContext, NameResolver, ResolvedName};
use php_ast::visitor::{
    Visitor, walk_attribute, walk_class_member, walk_enum_member, walk_expr, walk_param,
    walk_property_hook, walk_stmt,
};
use php_lexer::{Lexer, TokenKind};
use php_rs_parser::source_map::SourceMap;
use php_rs_parser::{ParseOptions, PhpVersion};

use super::attribute::{ArgError, AttrArgs, AttrKind, CaseFact, CaseKey, read_args};
use crate::php_version::SyntaxVersion;

/// 1つのファイルから集めた情報。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Facts {
    /// 全ての関数(関数の本体の中のものも含む)。書いた順。
    pub functions: Vec<FunctionFact>,
    /// クラス、インターフェース、トレイト、enum(無名クラスを除く)。書いた順。
    pub class_likes: Vec<ClassLikeFact>,
    /// `Ptest` の属性が付いている全ての場所。書いた順。
    pub attributes: Vec<AttributeFact>,
}

/// 宣言がどこにあるか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// ファイルの最上位か、名前空間の直下。
    TopLevel,
    /// 最上位にある条件分岐などのブロックの中。読み込み時に宣言されうる。
    InBlock,
    /// 関数、メソッド、クロージャの本体の中。呼ばれるまで宣言されない。
    InFunctionBody,
}

/// 関数の宣言。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionFact {
    /// 関数名(名前空間なし)。
    pub name: String,
    /// 名前空間込みの名前。
    pub qualified_name: String,
    /// `function` キーワードのある行。
    pub line: u32,
    pub placement: Placement,
    /// 引数の数(可変長の引数を含む)。
    pub params: usize,
    /// 必須の引数の数。
    pub required_params: usize,
    /// 可変長の引数があるか。
    pub variadic: bool,
}

/// クラスに類する宣言の種類。この4つは互いに同じ名前を持てない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassLikeKind {
    Class,
    Interface,
    Trait,
    Enum,
}

/// クラス、インターフェース、トレイト、enum の宣言。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassLikeFact {
    pub kind: ClassLikeKind,
    pub qualified_name: String,
    pub line: u32,
    pub placement: Placement,
}

/// 属性が付いている対象。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// 関数。`Facts::functions` の位置。
    Function(usize),
    Method,
    Closure,
    /// 関数、メソッド、クロージャ以外(クラス、プロパティ、引数など)。
    Other(&'static str),
}

/// `Ptest` の属性1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeFact {
    pub kind: AttrKind,
    pub target: Target,
    /// 属性の名前のある行。
    pub line: u32,
    /// 引数。書ける式でなければ、その理由。
    pub args: Result<AttrArgs, ArgError>,
}

/// 解析に失敗した位置と説明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub line: u32,
    pub message: String,
}

/// テスト関数1つについて、ソースから読み取った情報。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestInfo {
    /// テストの ID(`[キー]` なし)。
    pub id: String,
    /// 表示名。
    pub name: String,
    /// `function` キーワードのある行。
    pub line: u32,
    /// 掛かる `#[BeforeEach]` の関数(名前空間込み)。実行される順。
    pub before_each: Vec<String>,
    pub isolated: bool,
    /// `#[Skip]` の理由。
    pub skip_reason: Option<String>,
    /// `#[Throws]` のクラス名。
    pub throws: Option<String>,
    /// `#[Cases]` の組ごとの ID の `[キー]` の中身。書いた順。
    pub cases: Option<Vec<String>>,
    /// `#[CasesFrom]` の関数名(書かれたまま)。
    pub cases_from: Option<String>,
}

fn parser_version(syntax: SyntaxVersion) -> PhpVersion {
    match syntax {
        SyntaxVersion::Php85 => PhpVersion::Php85,
        SyntaxVersion::Php86 => PhpVersion::Php86,
    }
}

/// ファイルのバイト列を解析して情報を集める。UTF-8 として正しくないバイトは U+FFFD に置き換えて
/// 解析し、ptest が読む名前と値にそのバイトがあれば、その位置の誤りを返す。
pub fn collect_bytes(bytes: &[u8], syntax: SyntaxVersion) -> Result<Facts, SyntaxError> {
    let mut source = String::with_capacity(bytes.len());
    let mut replaced = Vec::new();
    for chunk in bytes.utf8_chunks() {
        source.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            let start = source.len();
            source.push(char::REPLACEMENT_CHARACTER);
            replaced.push(Span::new(offset(start), offset(source.len())));
        }
    }
    collect_replaced(&source, &replaced, syntax)
}

/// ソースを解析して情報を集める。解析できなければ、最初の誤りの位置を返す。
pub fn collect(source: &str, syntax: SyntaxVersion) -> Result<Facts, SyntaxError> {
    collect_replaced(source, &[], syntax)
}

fn offset(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}

/// `replaced` は、正しくないバイトを置き換えた U+FFFD の範囲。
fn collect_replaced(
    source: &str,
    replaced: &[Span],
    syntax: SyntaxVersion,
) -> Result<Facts, SyntaxError> {
    let arena = php_rs_parser::bumpalo::Bump::new();
    let options = ParseOptions::default().version(parser_version(syntax));
    let result = php_rs_parser::parse_arena_with(&arena, source, &options);
    if let Some(error) = result.errors.first() {
        return Err(SyntaxError {
            line: line_of(&result.source_map, error.span().start),
            message: error.to_string(),
        });
    }
    let mut collector = Collector {
        source,
        lines: &result.source_map,
        resolver: NameResolver::new(),
        function_depth: 0,
        block_depth: 0,
        targets: Vec::new(),
        scope: 0,
        imports: Vec::new(),
        names: Vec::new(),
        replaced,
        first_replaced: None,
        facts: Facts::default(),
    };
    for stmt in result.program.stmts.iter() {
        let ControlFlow::Continue(()) = collector.visit_stmt(stmt);
    }
    if let Some(at) = collector.first_replaced {
        return Err(SyntaxError {
            line: collector.line(at),
            message: "名前空間、use、関数・クラス・定数の名前、ptest の属性の引数に、UTF-8 として正しくないバイトがあります。ファイルを UTF-8 で書いてください".to_owned(),
        });
    }
    if let Some(error) = first_import_collision(&collector.imports, &collector.names) {
        return Err(error);
    }
    Ok(collector.facts)
}

/// 名前の種類。`use`、`use function`、`use const` のそれぞれが取り込む名前に対応する。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameKind {
    Class,
    Function,
    Const,
}

/// `use` で取り込んだ名前1つ。
struct Import {
    kind: NameKind,
    /// 名前空間の宣言ごとの番号。取り込みは、その宣言の中だけで効く。
    scope: usize,
    /// ファイルの中で使う名前(別名、無ければ取り込んだ名前の最後の部分)。
    local: String,
    /// 取り込んだ名前(先頭の `\` なし)。
    target: String,
    /// `use` の文の始まり。
    offset: u32,
    line: u32,
}

/// 宣言した名前1つ。
struct Declared {
    kind: NameKind,
    scope: usize,
    /// 宣言の種類の説明(クラス、関数など)。
    what: &'static str,
    /// 名前空間なしの名前。
    name: String,
    qualified_name: String,
    offset: u32,
    line: u32,
}

/// PHP がコンパイルを拒否する、取り込みと宣言の名前の重なりのうち、ソースで最初に分かるもの。
/// PHP と同じく、クラス類と関数は順序と大文字小文字を問わず比べ、取り込んだのが宣言した名前
/// そのものなら重なりにしない。定数は名前の大文字小文字を区別し、順序で比べ方が変わる。
fn first_import_collision(imports: &[Import], names: &[Declared]) -> Option<SyntaxError> {
    let mut found: Option<(u32, SyntaxError)> = None;
    for import in imports {
        for declared in names
            .iter()
            .filter(|d| d.kind == import.kind && d.scope == import.scope)
        {
            let collides = match import.kind {
                NameKind::Class | NameKind::Function => {
                    import.local.eq_ignore_ascii_case(&declared.name)
                        && !import.target.eq_ignore_ascii_case(&declared.qualified_name)
                }
                // PHP は、定数の宣言が後なら取り込んだ名前と完全に一致するかを見る。取り込みが後なら、
                // 名前空間を小文字にした名前で宣言を探すので、名前空間に大文字があると重なりに気付かない
                NameKind::Const if import.offset < declared.offset => {
                    import.local == declared.name && import.target != declared.qualified_name
                }
                NameKind::Const => {
                    import.local == declared.name
                        && !has_uppercase_namespace(&declared.qualified_name)
                        && !import.target.eq_ignore_ascii_case(&declared.qualified_name)
                }
            };
            if !collides {
                continue;
            }
            let (offset, line) = if import.offset < declared.offset {
                (declared.offset, declared.line)
            } else {
                (import.offset, import.line)
            };
            if found.as_ref().is_none_or(|(first, _)| offset < *first) {
                let message = format!(
                    "{} {} の名前が、use で取り込んだ {} の名前 {} と重なっていて、PHP がこのファイルをコンパイルできません。宣言の名前を変えるか、取り込みに別の名前を付けてください",
                    declared.what, declared.qualified_name, import.target, import.local
                );
                found = Some((offset, SyntaxError { line, message }));
            }
        }
    }
    found.map(|(_, error)| error)
}

/// 名前空間込みの名前の、名前空間の部分に大文字があるか。
fn has_uppercase_namespace(qualified_name: &str) -> bool {
    qualified_name
        .rsplit_once('\\')
        .is_some_and(|(namespace, _)| namespace.bytes().any(|b| b.is_ascii_uppercase()))
}

/// 集めた情報から、ファイルのテストを書いた順に並べる。
pub fn tests_in(facts: &Facts) -> Vec<TestInfo> {
    let before_each: Vec<String> = facts
        .functions
        .iter()
        .enumerate()
        .filter(|(index, function)| {
            function.placement == Placement::TopLevel
                && facts
                    .attributes_of(*index)
                    .any(|a| a.kind == AttrKind::BeforeEach)
        })
        .map(|(_, function)| function.qualified_name.clone())
        .collect();
    facts
        .functions
        .iter()
        .enumerate()
        .filter(|(_, function)| function.placement == Placement::TopLevel)
        .filter_map(|(index, function)| {
            let mut info = TestInfo {
                id: function.qualified_name.clone(),
                name: function.name.clone(),
                line: function.line,
                before_each: before_each.clone(),
                isolated: false,
                skip_reason: None,
                throws: None,
                cases: None,
                cases_from: None,
            };
            let mut is_test = false;
            for attribute in facts.attributes_of(index) {
                if attribute.kind == AttrKind::Test {
                    is_test = true;
                }
                if attribute.kind == AttrKind::Isolated {
                    info.isolated = true;
                }
                // 引数が書ける式でないものは、実行前のエラーとして別に報告する
                let Ok(args) = &attribute.args else {
                    continue;
                };
                match args {
                    AttrArgs::Test { name } => {
                        if let Some(name) = name {
                            info.name.clone_from(name);
                        }
                    }
                    AttrArgs::Skip(reason) => info.skip_reason.clone_from(reason),
                    AttrArgs::Throws(class) => info.throws = Some(class.clone()),
                    AttrArgs::CasesFrom(function) => info.cases_from = Some(function.clone()),
                    AttrArgs::Cases(cases) => info.cases = Some(case_labels(cases)),
                    AttrArgs::Empty => {}
                }
            }
            is_test.then_some(info)
        })
        .collect()
}

impl Facts {
    /// `functions` の `index` 番目の関数に付いた属性。
    pub fn attributes_of(&self, index: usize) -> impl Iterator<Item = &AttributeFact> {
        self.attributes
            .iter()
            .filter(move |a| a.target == Target::Function(index))
    }
}

/// 組ごとの ID の `[キー]` の中身。文字列のキーはそのまま、それ以外は並びの位置。
fn case_labels(cases: &[CaseFact]) -> Vec<String> {
    cases
        .iter()
        .enumerate()
        .map(|(position, case)| match &case.key {
            CaseKey::Str(key) => key.clone(),
            CaseKey::Int(_) | CaseKey::Implicit => position.to_string(),
        })
        .collect()
}

/// `#[Cases([...])]` の組のキーの範囲。
fn case_keys(attribute: &Attribute<'_, '_>) -> Vec<Span> {
    attribute
        .args
        .iter()
        .filter_map(|arg| match &arg.kind {
            ArgKind::Value(Expr {
                kind: ExprKind::Array(elements),
                ..
            }) => Some(elements),
            _ => None,
        })
        .flat_map(|elements| {
            elements
                .iter()
                .filter_map(|e| e.key.as_ref().map(|k| k.span))
        })
        .collect()
}

fn line_of(lines: &SourceMap, offset: u32) -> u32 {
    lines.offset_to_line_col(offset).line + 1
}

struct Collector<'a> {
    source: &'a str,
    lines: &'a SourceMap,
    resolver: NameResolver,
    /// 今いる関数・メソッド・クロージャの本体の深さ。
    function_depth: usize,
    /// 今いる、最上位の条件分岐などのブロックの深さ。
    block_depth: usize,
    /// 今いる、属性を付けられる対象。
    targets: Vec<Target>,
    /// 今いる名前空間の宣言の番号。
    scope: usize,
    imports: Vec<Import>,
    /// 取り込みとの重なりを見るための、宣言した名前。
    names: Vec<Declared>,
    /// 正しくないバイトを置き換えた範囲。
    replaced: &'a [Span],
    /// ptest が読む名前と値のうち、置き換えた範囲に掛かる最初の位置。
    first_replaced: Option<u32>,
    facts: Facts,
}

impl Collector<'_> {
    fn placement(&self) -> Placement {
        if self.function_depth > 0 {
            Placement::InFunctionBody
        } else if self.block_depth > 0 {
            Placement::InBlock
        } else {
            Placement::TopLevel
        }
    }

    fn qualified(&self, name: &str) -> String {
        match self.resolver.namespace() {
            Some(namespace) => format!("{namespace}\\{name}"),
            None => name.to_owned(),
        }
    }

    fn line(&self, offset: u32) -> u32 {
        line_of(self.lines, offset)
    }

    /// 文の先頭から名前までの間にある、最後の `keyword` の行。属性や修飾子の行ではなく、PHP が
    /// 宣言の行として報告する行になる。
    fn keyword_line(&self, stmt: &Stmt<'_, '_>, name: Ident<'_>, keyword: TokenKind) -> u32 {
        let name_start = name.span.start;
        let mut lexer = Lexer::new_at(self.source, stmt.span.start as usize);
        let mut found = name_start;
        loop {
            let token = lexer.next_token();
            if token.kind == TokenKind::Eof || token.span.start >= name_start {
                break;
            }
            if token.kind == keyword {
                found = token.span.start;
            }
        }
        self.line(found)
    }

    fn record_function(&mut self, stmt: &Stmt<'_, '_>, function: &FunctionDecl<'_, '_>) -> usize {
        let name = function.name.or_error().to_owned();
        let required_params = function
            .params
            .iter()
            .rposition(|p| p.default.is_none() && !p.variadic)
            .map_or(0, |last| last + 1);
        self.read_from(function.name.span);
        let line = self.keyword_line(stmt, function.name, TokenKind::Function);
        self.declare(NameKind::Function, "関数", &name, stmt.span.start, line);
        let fact = FunctionFact {
            qualified_name: self.qualified(&name),
            name,
            line,
            placement: self.placement(),
            params: function.params.len(),
            required_params,
            variadic: function.params.iter().any(|p| p.variadic),
        };
        self.facts.functions.push(fact);
        self.facts.functions.len() - 1
    }

    fn record_class_like(&mut self, kind: ClassLikeKind, stmt: &Stmt<'_, '_>, ident: Ident<'_>) {
        self.read_from(ident.span);
        let Some(name) = ident.as_str() else {
            return;
        };
        let offset = stmt.span.start;
        let (what, keyword) = match kind {
            ClassLikeKind::Class => ("クラス", TokenKind::Class),
            ClassLikeKind::Interface => ("インターフェース", TokenKind::Interface),
            ClassLikeKind::Trait => ("トレイト", TokenKind::Trait),
            ClassLikeKind::Enum => ("enum", TokenKind::Enum_),
        };
        let keyword_line = self.keyword_line(stmt, ident, keyword);
        self.declare(NameKind::Class, what, name, offset, keyword_line);
        let fact = ClassLikeFact {
            kind,
            qualified_name: self.qualified(name),
            line: self.line(offset),
            placement: self.placement(),
        };
        self.facts.class_likes.push(fact);
    }

    /// `span` が、正しくないバイトを置き換えた範囲に掛かっていれば、その位置を覚える。
    fn read_from(&mut self, span: Span) {
        if let Some(hit) = self
            .replaced
            .iter()
            .find(|r| r.start < span.end && span.start < r.end)
        {
            let at = hit.start.max(span.start);
            if self.first_replaced.is_none_or(|first| at < first) {
                self.first_replaced = Some(at);
            }
        }
    }

    /// `start` から `end` までの、コメントでない字句を `read_from` に渡す。
    fn read_tokens_from(&mut self, start: u32, end: u32) {
        let mut lexer = Lexer::new_at(self.source, start as usize);
        loop {
            let token = lexer.next_token();
            if token.kind == TokenKind::Eof || token.span.start >= end {
                break;
            }
            if !matches!(
                token.kind,
                TokenKind::LineComment
                    | TokenKind::HashComment
                    | TokenKind::BlockComment
                    | TokenKind::DocComment
            ) {
                self.read_from(Span::new(token.span.start, token.span.end));
            }
        }
    }

    fn declare(&mut self, kind: NameKind, what: &'static str, name: &str, offset: u32, line: u32) {
        self.names.push(Declared {
            kind,
            scope: self.scope,
            what,
            name: name.to_owned(),
            qualified_name: self.qualified(name),
            offset,
            line,
        });
    }

    fn record_imports(&mut self, stmt: &Stmt<'_, '_>) {
        let StmtKind::Use(declaration) = &stmt.kind else {
            return;
        };
        // まとめた取り込み(`use A\{B, C}`)の共通の部分は、どの項目の範囲にも入らない
        if let Some(first) = declaration.uses.first() {
            self.read_tokens_from(stmt.span.start, first.name.span().start);
        }
        for item in declaration.uses.iter() {
            self.read_from(item.name.span());
            if let Some(alias) = item.alias {
                self.read_from(alias.span);
            }
            let kind = match item.kind.unwrap_or(declaration.kind) {
                UseKind::Function => NameKind::Function,
                UseKind::Const => NameKind::Const,
                // UseKind::Normal。種類が増えたときも、クラスの取り込みとして扱う
                _ => NameKind::Class,
            };
            let target = item.name.join_parts().trim_start_matches('\\').to_owned();
            let local = match item.alias.and_then(|a| a.as_str()) {
                Some(alias) => alias.to_owned(),
                None => target.rsplit('\\').next().unwrap_or(&target).to_owned(),
            };
            self.imports.push(Import {
                kind,
                scope: self.scope,
                local,
                target,
                offset: stmt.span.start,
                line: self.line(stmt.span.start),
            });
        }
    }

    /// `target` の中を、属性の対象を `target` にして歩く。
    fn within<T>(&mut self, target: Target, body: bool, walk: impl FnOnce(&mut Self) -> T) -> T {
        self.targets.push(target);
        if body {
            self.function_depth += 1;
        }
        let result = walk(self);
        if body {
            self.function_depth -= 1;
        }
        self.targets.pop();
        result
    }
}

impl<'arena, 'src> Visitor<'arena, 'src> for Collector<'_> {
    type Break = Infallible;

    fn visit_stmt(&mut self, stmt: &Stmt<'arena, 'src>) -> ControlFlow<Infallible> {
        match &stmt.kind {
            StmtKind::Namespace(namespace) => {
                self.resolver.observe_stmt(stmt);
                self.scope += 1;
                if let Some(name) = &namespace.name {
                    self.read_from(name.span());
                }
                if let NamespaceBody::Braced(block) = &namespace.body {
                    for inner in block.stmts.iter() {
                        self.visit_stmt(inner)?;
                    }
                }
                ControlFlow::Continue(())
            }
            StmtKind::Use(_) => {
                self.resolver.observe_stmt(stmt);
                self.record_imports(stmt);
                ControlFlow::Continue(())
            }
            StmtKind::Function(function) => {
                let index = self.record_function(stmt, function);
                self.within(Target::Function(index), true, |this| walk_stmt(this, stmt))
            }
            StmtKind::Class(class) => {
                if let Some(name) = class.name {
                    self.record_class_like(ClassLikeKind::Class, stmt, name);
                }
                self.within(Target::Other("クラス"), false, |this| {
                    walk_stmt(this, stmt)
                })
            }
            StmtKind::Interface(interface) => {
                self.record_class_like(ClassLikeKind::Interface, stmt, interface.name);
                self.within(Target::Other("インターフェース"), false, |this| {
                    walk_stmt(this, stmt)
                })
            }
            StmtKind::Trait(declaration) => {
                self.record_class_like(ClassLikeKind::Trait, stmt, declaration.name);
                self.within(Target::Other("トレイト"), false, |this| {
                    walk_stmt(this, stmt)
                })
            }
            StmtKind::Enum(declaration) => {
                self.record_class_like(ClassLikeKind::Enum, stmt, declaration.name);
                self.within(Target::Other("enum"), false, |this| walk_stmt(this, stmt))
            }
            StmtKind::Const(items) => {
                let line = self.line(stmt.span.start);
                for item in items.iter() {
                    self.read_from(item.name.span);
                    if let Some(name) = item.name.as_str() {
                        self.declare(NameKind::Const, "定数", name, stmt.span.start, line);
                    }
                }
                self.within(Target::Other("定数"), false, |this| walk_stmt(this, stmt))
            }
            StmtKind::If(_)
            | StmtKind::While(_)
            | StmtKind::For(_)
            | StmtKind::Foreach(_)
            | StmtKind::DoWhile(_)
            | StmtKind::Switch(_)
            | StmtKind::Block(_)
            | StmtKind::TryCatch(_)
            | StmtKind::Declare(_) => {
                self.block_depth += 1;
                let result = walk_stmt(self, stmt);
                self.block_depth -= 1;
                result
            }
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr<'arena, 'src>) -> ControlFlow<Infallible> {
        match &expr.kind {
            ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => {
                self.within(Target::Closure, true, |this| walk_expr(this, expr))
            }
            ExprKind::AnonymousClass(_) => {
                self.within(Target::Other("無名クラス"), false, |this| {
                    walk_expr(this, expr)
                })
            }
            _ => walk_expr(self, expr),
        }
    }

    fn visit_class_member(
        &mut self,
        member: &ClassMember<'arena, 'src>,
    ) -> ControlFlow<Infallible> {
        match &member.kind {
            ClassMemberKind::Method(_) => {
                self.within(Target::Method, true, |this| walk_class_member(this, member))
            }
            ClassMemberKind::Property(_) => {
                self.within(Target::Other("プロパティ"), false, |this| {
                    walk_class_member(this, member)
                })
            }
            ClassMemberKind::ClassConst(_) => {
                self.within(Target::Other("クラス定数"), false, |this| {
                    walk_class_member(this, member)
                })
            }
            _ => walk_class_member(self, member),
        }
    }

    fn visit_enum_member(&mut self, member: &EnumMember<'arena, 'src>) -> ControlFlow<Infallible> {
        match &member.kind {
            EnumMemberKind::Method(_) => {
                self.within(Target::Method, true, |this| walk_enum_member(this, member))
            }
            EnumMemberKind::Case(_) => self.within(Target::Other("enum の case"), false, |this| {
                walk_enum_member(this, member)
            }),
            EnumMemberKind::Property(_) => {
                self.within(Target::Other("プロパティ"), false, |this| {
                    walk_enum_member(this, member)
                })
            }
            EnumMemberKind::ClassConst(_) => {
                self.within(Target::Other("クラス定数"), false, |this| {
                    walk_enum_member(this, member)
                })
            }
            _ => walk_enum_member(self, member),
        }
    }

    fn visit_property_hook(
        &mut self,
        hook: &PropertyHook<'arena, 'src>,
    ) -> ControlFlow<Infallible> {
        self.within(Target::Other("プロパティフック"), true, |this| {
            walk_property_hook(this, hook)
        })
    }

    fn visit_param(&mut self, param: &Param<'arena, 'src>) -> ControlFlow<Infallible> {
        self.within(Target::Other("引数"), false, |this| {
            walk_param(this, param)
        })
    }

    fn visit_attribute(&mut self, attribute: &Attribute<'arena, 'src>) -> ControlFlow<Infallible> {
        let resolved = self
            .resolver
            .resolve_name(&attribute.name, NameContext::Class);
        if let ResolvedName::Fqn(name) = resolved
            && let Some(kind) = AttrKind::from_class_name(&name)
        {
            // 属性を付けられる宣言は全て対象を積んでから歩くので、空なら関数以外の何かに付いている
            let target = self
                .targets
                .last()
                .copied()
                .unwrap_or(Target::Other("関数以外"));
            // ptest が値として読むのは、#[Cases] では組のキー、それ以外では引数の全て
            if kind == AttrKind::Cases {
                for key in case_keys(attribute) {
                    self.read_from(key);
                }
            } else {
                for arg in attribute.args.iter() {
                    self.read_from(arg.span);
                }
            }
            let fact = AttributeFact {
                kind,
                target,
                line: self.line(attribute.span.start),
                args: read_args(kind, attribute, &|name| match self
                    .resolver
                    .resolve_name(name, NameContext::Class)
                {
                    ResolvedName::Fqn(class) => Some(class),
                    _ => None,
                }),
            };
            self.facts.attributes.push(fact);
        }
        walk_attribute(self, attribute)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::php_version::SyntaxVersion;

    fn facts(source: &str) -> Facts {
        collect(source, SyntaxVersion::Php85).unwrap()
    }

    fn test_ids(source: &str) -> Vec<String> {
        tests_in(&facts(source)).into_iter().map(|t| t.id).collect()
    }

    #[test]
    fn function_with_imported_test_attribute_is_a_test() {
        let ids = test_ids(
            "<?php\nuse Ptest\\Test;\n#[Test]\nfunction adds(): void {}\nfunction helper(): void {}\n",
        );

        assert_eq!(ids, vec!["adds"]);
    }

    #[test]
    fn test_attribute_is_recognized_through_alias_group_and_fully_qualified_names() {
        let ids = test_ids(
            "<?php
namespace Tests;
use Ptest\\Test as T;
use Ptest\\{Skip, Test as Grouped};
use Ptest as P;
#[T] function by_alias(): void {}
#[Grouped] function by_group(): void {}
#[\\Ptest\\Test] function by_fully_qualified(): void {}
#[P\\Test] function by_qualified(): void {}
#[\\ptest\\TEST] function by_other_case(): void {}
",
        );

        assert_eq!(
            ids,
            vec![
                "Tests\\by_alias",
                "Tests\\by_group",
                "Tests\\by_fully_qualified",
                "Tests\\by_qualified",
                "Tests\\by_other_case",
            ]
        );
    }

    #[test]
    fn test_attribute_of_another_namespace_is_not_recognized() {
        let ids = test_ids(
            "<?php
namespace Tests;
use Other\\Test;
#[Test] function imported_from_other(): void {}
#[\\Test] function global_test(): void {}
",
        );

        assert!(ids.is_empty(), "{ids:?}");
    }

    #[test]
    fn unqualified_test_resolves_relative_to_the_namespace() {
        let ids = test_ids(
            "<?php
namespace Ptest;
#[Test] function inside_ptest_namespace(): void {}
",
        );

        assert_eq!(ids, vec!["Ptest\\inside_ptest_namespace"]);
    }

    #[test]
    fn display_name_is_the_function_name_or_the_given_string() {
        let tests = tests_in(&facts(
            "<?php
namespace Tests;
use Ptest\\Test;
#[Test] function plain(): void {}
#[Test('合計は0になる')] function named(): void {}
",
        ));

        let names: Vec<_> = tests.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["plain", "合計は0になる"]);
    }

    #[test]
    fn namespace_is_part_of_the_id() {
        let with = test_ids(
            "<?php\nnamespace Tests\\Cart;\nuse Ptest\\Test;\n#[Test] function t(): void {}\n",
        );
        let without = test_ids("<?php\nuse Ptest\\Test;\n#[Test] function t(): void {}\n");

        assert_eq!(with, vec!["Tests\\Cart\\t"]);
        assert_eq!(without, vec!["t"]);
    }

    #[test]
    fn several_namespaces_in_one_file_each_name_their_tests() {
        let ids = test_ids(
            "<?php
namespace First;
use Ptest\\Test;
#[Test] function a(): void {}
namespace Second;
use Ptest\\Test;
#[Test] function b(): void {}
#[Test] function c(): void {}
",
        );
        let braced = test_ids(
            "<?php
namespace First {
    use Ptest\\Test;
    #[Test] function a(): void {}
}
namespace {
    #[Test] function not_imported_here(): void {}
    #[\\Ptest\\Test] function b(): void {}
}
",
        );

        assert_eq!(ids, vec!["First\\a", "Second\\b", "Second\\c"]);
        assert_eq!(braced, vec!["First\\a", "b"]);
    }

    #[test]
    fn line_is_that_of_the_function_keyword() {
        let tests = tests_in(&facts(
            "<?php
use Ptest\\Test;

#[Test(
    'name with function in it'
)]
/* function */
function
    spread_over_lines(): void {}
",
        ));

        assert_eq!(tests[0].line, 8);
    }

    fn only_test(source: &str) -> TestInfo {
        let mut tests = tests_in(&facts(source));
        assert_eq!(tests.len(), 1, "{tests:?}");
        tests.remove(0)
    }

    #[test]
    fn before_each_functions_of_the_file_apply_in_written_order() {
        let tests = tests_in(&facts(
            "<?php
namespace Tests;
use Ptest\\{BeforeEach, Test};
#[BeforeEach] function second_written_first(): void {}
#[Test] function t(): void {}
#[BeforeEach] function written_later(): void {}
",
        ));

        assert_eq!(
            tests[0].before_each,
            vec!["Tests\\second_written_first", "Tests\\written_later"]
        );
    }

    #[test]
    fn case_ids_use_string_keys_and_positions_for_integer_or_missing_keys() {
        let test = only_test(
            "<?php
use Ptest\\{Cases, Test};
#[Test]
#[Cases([[1], 'bulk' => [2], 7 => [3], '9' => [4], [5]])]
function t(int $n): void {}
",
        );

        assert_eq!(
            test.cases,
            Some(vec![
                "0".to_owned(),
                "bulk".to_owned(),
                "2".to_owned(),
                "3".to_owned(),
                "4".to_owned(),
            ])
        );
    }

    #[test]
    fn cases_from_gives_the_function_name_as_written() {
        let test = only_test(
            "<?php
use Ptest\\{CasesFrom, Test};
#[Test]
#[CasesFrom('price_cases')]
function t(int $n): void {}
",
        );

        assert_eq!(test.cases_from, Some("price_cases".to_owned()));
        assert_eq!(test.cases, None);
    }

    #[test]
    fn skip_reason_isolated_and_throws_are_read() {
        let test = only_test(
            "<?php
namespace Tests;
use Ptest\\{Isolated, Skip, Test, Throws};
use Domain\\Errors;
#[Test, Skip('外部 API が未実装'), Isolated, Throws(Errors\\Invalid::class)]
function t(): void {}
",
        );

        assert_eq!(test.skip_reason, Some("外部 API が未実装".to_owned()));
        assert!(test.isolated);
        assert_eq!(test.throws, Some("Domain\\Errors\\Invalid".to_owned()));
    }

    #[test]
    fn test_without_extra_attributes_has_none_of_them() {
        let test = only_test("<?php\nuse Ptest\\Test;\n#[Test] function t(): void {}\n");

        assert_eq!(test.skip_reason, None);
        assert!(!test.isolated);
        assert_eq!(test.throws, None);
        assert_eq!(test.cases, None);
        assert_eq!(test.cases_from, None);
        assert!(test.before_each.is_empty());
    }

    #[test]
    fn declarations_are_collected_with_their_placement() {
        let facts = facts(
            "<?php
namespace App;
function top(): void {}
if (true) {
    function in_block(): void {}
}
function outer(): void {
    function in_body(): void {}
}
class C {}
interface I {}
trait T {}
enum E {}
",
        );

        let functions: Vec<_> = facts
            .functions
            .iter()
            .map(|f| (f.qualified_name.as_str(), f.placement))
            .collect();
        assert_eq!(
            functions,
            vec![
                ("App\\top", Placement::TopLevel),
                ("App\\in_block", Placement::InBlock),
                ("App\\outer", Placement::TopLevel),
                ("App\\in_body", Placement::InFunctionBody),
            ]
        );
        let class_likes: Vec<_> = facts
            .class_likes
            .iter()
            .map(|c| (c.kind, c.qualified_name.as_str(), c.line))
            .collect();
        assert_eq!(
            class_likes,
            vec![
                (ClassLikeKind::Class, "App\\C", 10),
                (ClassLikeKind::Interface, "App\\I", 11),
                (ClassLikeKind::Trait, "App\\T", 12),
                (ClassLikeKind::Enum, "App\\E", 13),
            ]
        );
    }

    #[test]
    fn attributes_record_what_they_are_attached_to() {
        let facts = facts(
            "<?php
use Ptest\\{Test, Skip};
#[Test, Test] function twice(): void {}
class C {
    #[Test] public function method(): void {}
}
$f = #[Test] function (): void {};
$g = #[Test] fn () => 1;
#[Skip('x')] class D {}
function with_param(#[Test] int $a): void {}
",
        );

        let targets: Vec<_> = facts
            .attributes
            .iter()
            .map(|a| (a.kind, a.target, a.line))
            .collect();
        assert_eq!(
            targets,
            vec![
                (AttrKind::Test, Target::Function(0), 3),
                (AttrKind::Test, Target::Function(0), 3),
                (AttrKind::Test, Target::Method, 5),
                (AttrKind::Test, Target::Closure, 7),
                (AttrKind::Test, Target::Closure, 8),
                (AttrKind::Skip, Target::Other("クラス"), 9),
                (AttrKind::Test, Target::Other("引数"), 10),
            ]
        );
    }

    #[test]
    fn parameter_counts_of_functions_are_recorded() {
        let facts = facts(
            "<?php
function none(): void {}
function two_required(int $a, int $b): void {}
function one_optional(int $a, int $b = 1): void {}
function variadic(int $a, int ...$rest): void {}
",
        );

        let counts: Vec<_> = facts
            .functions
            .iter()
            .map(|f| (f.params, f.required_params, f.variadic))
            .collect();
        assert_eq!(
            counts,
            vec![(0, 0, false), (2, 2, false), (2, 1, false), (2, 1, true)]
        );
    }

    #[test]
    fn source_that_cannot_be_parsed_gives_the_line_of_the_error() {
        let error = collect(
            "<?php\nfunction ok(): void {}\nfunction broken( {\n",
            SyntaxVersion::Php85,
        )
        .unwrap_err();

        assert_eq!(error.line, 3);
    }

    /// PHP 8.5 の `php -l` が拒否する組み合わせと、PHP が報告する行。
    #[test]
    fn declaration_whose_name_is_taken_by_an_import_is_a_syntax_error_at_the_later_line() {
        for (source, line) in [
            ("namespace N;\nuse Ptest\\Test;\nclass Test {}\n", 3),
            ("namespace N;\nclass Test {}\nuse Ptest\\Test;\n", 3),
            ("namespace N;\nuse Ptest\\Test;\nclass TEST {}\n", 3),
            (
                "namespace C;\nuse Other\\Thing as Thing;\nclass Thing {}\n",
                3,
            ),
            ("namespace N;\nuse A\\B as Test;\nclass Test {}\n", 3),
            ("namespace N;\nuse N\\Other as Test;\nclass Test {}\n", 3),
            (
                "namespace N;\nuse P\\{\n  A,\n  Test\n};\nclass Test {}\n",
                6,
            ),
            (
                "namespace N;\nclass Test {}\nuse P\\{\n  A,\n  Test\n};\n",
                3,
            ),
            ("namespace N;\nuse Ptest;\nclass Ptest {}\n", 3),
            ("namespace N;\nuse Test;\nclass Test {}\n", 3),
            ("namespace N;\nuse P\\X;\ninterface X {}\n", 3),
            ("namespace N;\nuse P\\X;\ntrait X {}\n", 3),
            ("namespace N;\nuse P\\X;\nenum X {}\n", 3),
            ("use Ptest\\Test;\nclass Test {}\n", 2),
            ("use Foo as Bar;\nclass Bar {}\n", 2),
            ("namespace N;\nuse P\\X;\nif (true) { class X {} }\n", 3),
            ("namespace N;\nif (true) { class X {} }\nuse P\\X;\n", 3),
            ("namespace N;\nuse P\\X;\nfunction f() { class X {} }\n", 3),
            ("namespace A { use P\\X; class X {} }\n", 1),
            (
                "namespace N;\nuse function Other\\a;\nfunction a(): void {}\n",
                3,
            ),
            (
                "namespace N;\nfunction a(): void {}\nuse function Other\\a;\n",
                3,
            ),
            (
                "namespace N;\nuse function Other\\a;\nfunction A(): void {}\n",
                3,
            ),
            (
                "namespace N;\nuse function O\\b as a;\nfunction a(): void {}\n",
                3,
            ),
            (
                "namespace N;\nuse P\\{function a, const C};\nfunction a(): void {}\n",
                3,
            ),
            (
                "namespace N;\nuse function P\\a;\nif (true) { function a() {} }\n",
                3,
            ),
            (
                "namespace N;\nfunction g() { function a() {} }\nuse function P\\a;\n",
                3,
            ),
            (
                "namespace N;\nuse function P\\a;\nclass C { function m() { function a() {} } }\n",
                3,
            ),
            (
                "namespace N;\nuse function P\\a;\n#[Attr]\nfunction\na() {}\n",
                4,
            ),
            (
                "namespace N;\nuse P\\Test;\n#[Attr]\nfinal\nclass\nTest {}\n",
                5,
            ),
            ("namespace N;\nuse P\\X;\n#[Attr]\nenum\nX {}\n", 4),
            ("use function P\\a;\nfunction a() {}\n", 2),
            ("namespace N;\nuse const O\\X;\nconst X = 1;\n", 3),
            ("namespace N;\nuse O\\{const X};\nconst X = 1;\n", 3),
            ("namespace N;\nuse const O\\X;\nconst A = 1,\n  X = 2;\n", 3),
            ("use const Y as X;\nconst X = 1;\n", 2),
            ("namespace N;\nuse const n\\X;\nconst X = 1;\n", 3),
            ("const X = 1;\nuse const O\\X;\n", 2),
            ("const X = 1;\nuse const O\\Y as X;\n", 2),
            ("namespace n;\nconst X = 1;\nuse const O\\X;\n", 3),
            ("namespace n\\sub;\nconst X = 1;\nuse const O\\X;\n", 3),
            ("namespace { const X = 1; use const O\\X; }\n", 1),
            ("namespace N;\nuse P\\X;\nclass X {}\nclass X {}\n", 3),
        ] {
            let error =
                collect(&format!("<?php\n{source}"), SyntaxVersion::Php85).expect_err(source);

            assert_eq!(error.line, line + 1, "{source}");
        }
    }

    /// PHP 8.5 の `php -l` が受け付ける組み合わせ。
    #[test]
    fn declaration_and_import_that_php_accepts_are_not_an_error() {
        for source in [
            "namespace N;\nuse N\\Test;\nclass Test {}\n",
            "namespace N;\nclass Test {}\nuse N\\Test;\n",
            "namespace N;\nuse n\\TEST;\nclass Test {}\n",
            "namespace N;\nuse N\\Test as Test;\nclass Test {}\n",
            "namespace N;\nuse \\N\\Test;\nclass Test {}\n",
            "use Test;\nclass Test {}\n",
            "namespace N;\nuse function P\\x;\nclass X {}\n",
            "namespace N;\nuse P\\a;\nfunction a(): void {}\n",
            "namespace N;\nuse const P\\a;\nfunction a(): void {}\n",
            "namespace N;\nuse function N\\a;\nfunction a(): void {}\n",
            "namespace N;\nconst X = 1;\nuse const O\\X;\n",
            "namespace N;\nuse const O\\X;\nconst x = 1;\n",
            "namespace N;\nuse const O\\x;\nconst X = 1;\n",
            "namespace N;\nuse const N\\X;\nconst X = 1;\n",
            "namespace N;\nuse const N\\x;\nconst X = 1;\n",
            "namespace N;\nuse function n\\A;\nfunction a() {}\n",
            "namespace Ab;\nconst X = 1;\nuse const O\\X;\n",
            "namespace n\\Sub;\nconst X = 1;\nuse const O\\X;\n",
            "namespace n;\nconst x = 1;\nuse const O\\X;\n",
            "namespace n;\nconst X = 1;\nuse const N\\X;\n",
            "namespace n;\nconst X = 1;\nuse const n\\x as X;\n",
            "const X = 1;\nuse const O\\x;\n",
            "namespace N;\nuse const O\\X;\ndefine('N\\X', 1);\n",
            "namespace N;\nuse O\\X;\nconst X = 1;\n",
            "namespace N;\nuse function O\\X;\nconst X = 1;\n",
            "namespace A;\nuse P\\X;\nnamespace B;\nclass X {}\n",
            "namespace A { use P\\X; }\nnamespace A { class X {} }\n",
            "namespace A;\nuse P\\X;\nnamespace A;\nclass X {}\n",
            "namespace N;\nuse P\\X;\n$a = new class {};\n",
        ] {
            let result = collect(&format!("<?php\n{source}"), SyntaxVersion::Php85);

            assert!(result.is_ok(), "{source}: {result:?}");
        }
    }

    fn collect_raw(source: &[u8]) -> Result<Facts, SyntaxError> {
        collect_bytes(source, SyntaxVersion::Php85)
    }

    #[test]
    fn bytes_that_are_not_utf8_in_a_name_or_read_value_are_a_syntax_error_at_that_line() {
        let header = b"<?php\nnamespace N;\nuse Ptest\\{Cases, CasesFrom, Skip, Test, Throws};\n";
        for (body, line) in [
            (&b"\nfunction f\xE9(): void {}\n"[..], 5),
            (b"class C\xE9 {}\n", 4),
            (b"interface I\xE9 {}\n", 4),
            (b"const K\xE9 = 1;\n", 4),
            (b"use Other\\A\xE9;\n", 4),
            (b"use Other\\A as B\xE9;\n", 4),
            (b"use function Other\\f\xE9;\n", 4),
            (b"use Other\xE9\\{A};\n", 4),
            (b"#[Test('name \xE9')] function t(): void {}\n", 4),
            (b"#[Test, Skip('why \xE9')] function t(): void {}\n", 4),
            (
                b"#[Test, CasesFrom('rows\xE9')] function t(int $a): void {}\n",
                4,
            ),
            (b"#[Test, Throws(E\xE9::class)] function t(): void {}\n", 4),
            (
                b"#[Test, Cases(['k\xE9' => [1]])] function t(int $a): void {}\n",
                4,
            ),
        ] {
            let source = [&header[..], body].concat();

            let error = collect_raw(&source).expect_err(&String::from_utf8_lossy(body));

            assert_eq!(error.line, line, "{}", String::from_utf8_lossy(body));
        }
        let namespace = collect_raw(b"<?php\n\nnamespace N\xE9;\nfunction f(): void {}\n");
        assert_eq!(namespace.map_err(|e| e.line), Err(3));
    }

    #[test]
    fn names_that_differ_only_in_bytes_that_are_not_utf8_are_reported_not_compared() {
        let php_accepts = collect_raw(b"<?php\nnamespace N;\nuse P\\A\xE9;\nclass A\xE8 {}\n");
        let php_rejects = collect_raw(b"<?php\nnamespace N\xE9;\nuse N\xE8\\A;\nclass A {}\n");

        assert_eq!(php_accepts.map_err(|e| e.line), Err(3));
        assert_eq!(php_rejects.map_err(|e| e.line), Err(2));
    }

    #[test]
    fn bytes_that_are_not_utf8_elsewhere_are_not_an_error() {
        let source = b"<?php
namespace N;
use Ptest\\{Cases, Test};
// comment \xE9
/* block \xE9 */
#[Test] function t(): void { $s = \"\xE9\"; echo '\xE8'; }
#[Test, Cases([[\"\xE9\"]])] function c(string $a): void {}
#[\\Other\\Attr('\xE9')] function helper(): void {}
use /* \xE9 */ Other\\{A};
";

        let result = collect_raw(source);

        let ids: Vec<_> = tests_in(&result.unwrap())
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, vec!["N\\t", "N\\c"]);
    }

    #[test]
    fn replacement_character_written_in_valid_utf8_is_an_ordinary_name() {
        let valid = collect_raw("<?php\nfunction a\u{FFFD}(): void {}\n".as_bytes());
        let with_invalid_comment =
            collect_raw(b"<?php\n// \xE9\nfunction a\xEF\xBF\xBD(): void {}\n");

        assert_eq!(valid.unwrap().functions[0].name, "a\u{FFFD}");
        assert_eq!(with_invalid_comment.unwrap().functions[0].name, "a\u{FFFD}");
    }

    #[test]
    fn syntax_of_a_newer_version_is_an_error_under_an_older_syntax_version() {
        let source = "<?php\n$f = strlen(?);\n";

        assert!(collect(source, SyntaxVersion::Php85).is_err());
        assert!(collect(source, SyntaxVersion::Php86).is_ok());
    }
}
