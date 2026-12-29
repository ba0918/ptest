//! 1つの PHP ファイルのソースから、テストと検査に必要な情報を集める。PHP は実行しない。

use std::ops::ControlFlow;

use php_ast::ast::{
    Attribute, ClassMember, ClassMemberKind, EnumMember, EnumMemberKind, Expr, ExprKind,
    FunctionDecl, Ident, Name, NamespaceBody, Param, PropertyHook, Stmt, StmtKind, TypeHint,
    TypeHintKind, UseKind,
};
use php_ast::resolve::{NameContext, NameResolver, ResolvedName};
use php_ast::visitor::{
    Visitor, walk_attribute, walk_class_member, walk_enum_member, walk_expr, walk_param,
    walk_property_hook, walk_stmt,
};
use php_lexer::{Lexer, TokenKind};
use php_rs_parser::source_map::SourceMap;
use php_rs_parser::{ArenaParseResult, ParseOptions, PhpVersion};

use super::attribute::{
    ArgError, AttrArgs, AttrKind, CaseFact, CaseKey, in_ptest_namespace, read_args,
};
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
    /// 名前の最後の部分が ptest の属性と同じなのに、`Ptest` の属性に解決されない属性。書いた順。
    pub lookalikes: Vec<LookalikeFact>,
    /// `Ptest` の名前空間に解決されるのに、ptest の属性のどれでもない属性。書いた順。
    pub unknown_ptest: Vec<UnknownPtestFact>,
    /// `const` で宣言した定数と、`define()` の定数名の引数に文字列をそのまま書いた定数の名前(名前空間なし)。
    /// 書いた順。
    pub constants: Vec<String>,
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
    /// PBT のテストの引数の形か: 引数が1つで、その型が `Ptest\Draw` に解決され、null を許さず、既定値が
    /// 無く、可変長でも参照渡しでもない。
    pub draws: bool,
    /// どれかの引数の型に、`Ptest\Draw` が現れるか(null 許容、合併型、交差型の中を含む)。
    pub mentions_draw: bool,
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

/// 名前の最後の部分が ptest の属性と同じなのに、`Ptest` の属性に解決されない属性1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookalikeFact {
    /// 名前の最後の部分と同じ名前の、ptest の属性。
    pub kind: AttrKind,
    /// 解決したクラス名(先頭の `\` なし)。
    pub class: String,
    /// 書いた名前の最初の部分が、`use` で取り込んだクラスの名前か。
    pub imported: bool,
    /// 属性の名前のある行。
    pub line: u32,
}

/// `Ptest` の名前空間に解決されるのに、ptest の属性のどれでもない属性1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownPtestFact {
    /// 解決したクラス名(先頭の `\` なし)。
    pub class: String,
    /// 属性の名前のある行。
    pub line: u32,
}

/// 解析に失敗した位置と説明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub line: u32,
    pub message: String,
    pub cause: SyntaxCause,
}

/// ファイルを解析できないと判定した条件。php が受け付けるファイルでも ptest が拒否するのは、
/// `Parse` 以外の条件に当たる場合である。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxCause {
    /// 解析器が PHP の構文として解析できなかった。
    Parse,
    /// 文や式の入れ子、またはつながりが深すぎる。
    TooDeep,
    /// PHP のコードの外に短い開始タグがある。
    ShortOpenTag,
    /// 開始タグが1つも無い。
    NoOpenTag,
    /// `use` で取り込んだ名前と、宣言の名前が衝突する。
    ImportCollision,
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
    /// `#[Isolated]` の属性の名前のある行。付いていなければ `None`。
    pub isolated: Option<u32>,
    /// `#[Skip]` の理由。
    pub skip_reason: Option<String>,
    /// `#[Throws]` のクラス名。
    pub throws: Option<String>,
    /// `#[Cases]` の組ごとの ID の `[キー]` の中身。書いた順。
    pub cases: Option<Vec<String>>,
    /// `#[CasesFrom]` の関数名(書かれたまま)。
    pub cases_from: Option<String>,
    /// PBT のテスト(`Ptest\Draw` を受け取るテスト関数)か。
    pub pbt: bool,
    /// `#[Runs]` の数。
    pub runs: Option<i64>,
}

pub(crate) fn parser_version(syntax: SyntaxVersion) -> PhpVersion {
    match syntax {
        SyntaxVersion::Php85 => PhpVersion::Php85,
        SyntaxVersion::Php86 => PhpVersion::Php86,
    }
}

/// 収集で歩く文と式の入れ子の上限。解析器は二項演算やメソッド呼び出しの長いつながりを入れ子の深さに
/// 数えないので、収集の側でも上限を設けて、スタックが尽きる前に止める。二項演算のつながりで測ると、
/// 1段に使うスタックはデバッグビルドで 1 KiB 未満で、上限まで歩いても `discover` のスタックに収まる。
pub(crate) const MAX_WALK_DEPTH: usize = 4096;

/// 収集の入れ子が上限を超えた。`offset` は超えた文か式の始まり。
struct TooDeep {
    offset: u32,
}

/// ソースを解析して情報を集める。解析できなければ、最初の誤りの位置を返す。
pub fn collect(source: &str, syntax: SyntaxVersion) -> Result<Facts, SyntaxError> {
    let arena = php_rs_parser::bumpalo::Bump::new();
    collect_parsed(source, &parse(&arena, source, syntax)?)
}

/// [`collect`] の、`source` を解析した `result` から集めるもの。
pub(crate) fn collect_parsed(
    source: &str,
    result: &ArenaParseResult<'_, '_>,
) -> Result<Facts, SyntaxError> {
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
        short_tag: None,
        depth: 0,
        facts: Facts::default(),
    };
    for stmt in result.program.stmts.iter() {
        if let ControlFlow::Break(TooDeep { offset }) = collector.visit_stmt(stmt) {
            return Err(too_deep(line_of(&result.source_map, offset)));
        }
    }
    if let Some(offset) = collector.short_tag {
        return Err(short_open_tag(line_of(&result.source_map, offset)));
    }
    // 短い開始タグは上で弾いたので、ここまで来たファイルの `<?` は `<?php` か `<?=` である。1つも無ければ、
    // ファイル全体が PHP のコードの外の文字で、中に書いた関数や属性は php にも ptest にも読まれない。
    if !source.contains("<?") {
        return Err(SyntaxError {
            line: 1,
            message:
                "missing opening tag <?php. Add <?php at the start so PHP reads this file as code"
                    .to_owned(),
            cause: SyntaxCause::NoOpenTag,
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
                    "{} {} conflicts with imported {} {}. PHP cannot compile this file. Rename the declaration or alias the import",
                    declared.what, declared.qualified_name, import.target, import.local
                );
                found = Some((
                    offset,
                    SyntaxError {
                        line,
                        message,
                        cause: SyntaxCause::ImportCollision,
                    },
                ));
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

/// `define('名前', ...)`(名前付き引数 `constant_name:` を含む)の呼び出しなら、その名前(名前空間なしの最後の部分)。
fn defined_constant(call: &php_ast::ast::FunctionCallExpr<'_, '_>) -> Option<String> {
    let callee = match &call.name.kind {
        ExprKind::Identifier(name) => name.as_str().to_owned(),
        ExprKind::Name(name) => name
            .parts_slice()
            .last()
            .copied()
            .unwrap_or_default()
            .to_owned(),
        _ => return None,
    };
    if !callee.eq_ignore_ascii_case("define") {
        return None;
    }
    // 名前は、最初の引数が位置で渡したものならそれ、名前付きなら `constant_name:` のもの
    let arg = match call.args.first()? {
        first if first.name.is_none() => first,
        _ => call.args.iter().find(|arg| {
            arg.name
                .as_ref()
                .is_some_and(|name| name.to_string_repr() == "constant_name")
        })?,
    };
    let php_ast::ast::ArgKind::Value(value) = &arg.kind else {
        return None;
    };
    let ExprKind::String(text) = &value.kind else {
        return None;
    };
    let text = text.to_str()?;
    Some(text.rsplit('\\').next().unwrap_or(text).to_owned())
}

/// 集めた情報から、ファイルのテストを書いた順に並べる。
pub fn tests_in(facts: &Facts) -> Vec<TestInfo> {
    let attributes = facts.function_attributes();
    let before_each: Vec<String> = facts
        .functions
        .iter()
        .enumerate()
        .filter(|(index, function)| {
            function.placement == Placement::TopLevel
                && attributes[*index]
                    .iter()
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
            let attrs = &attributes[index];
            if !attrs.iter().any(|a| a.kind == AttrKind::Test) {
                return None;
            }
            let mut info = TestInfo {
                id: function.qualified_name.clone(),
                name: function.name.clone(),
                line: function.line,
                before_each: before_each.clone(),
                isolated: None,
                skip_reason: None,
                throws: None,
                cases: None,
                cases_from: None,
                pbt: function.draws,
                runs: None,
            };
            for attribute in attrs {
                if attribute.kind == AttrKind::Isolated {
                    info.isolated = Some(attribute.line);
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
                    AttrArgs::Runs(count) => info.runs = Some(*count),
                    AttrArgs::Empty => {}
                }
            }
            Some(info)
        })
        .collect()
}

impl Facts {
    /// 全関数を調べるときは、関数ごとに属性の一覧を走査せず、一度で振り分ける。
    pub(crate) fn function_attributes(&self) -> Vec<Vec<&AttributeFact>> {
        let mut by_function = vec![Vec::new(); self.functions.len()];
        for attribute in &self.attributes {
            if let Target::Function(index) = attribute.target
                && let Some(group) = by_function.get_mut(index)
            {
                group.push(attribute);
            }
        }
        by_function
    }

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

/// ソースを `syntax` の構文として解析する。誤りがあれば、最初の誤りを返す。
pub(crate) fn parse<'arena, 'src>(
    arena: &'arena php_rs_parser::bumpalo::Bump,
    source: &'src str,
    syntax: SyntaxVersion,
) -> Result<ArenaParseResult<'arena, 'src>, SyntaxError> {
    let options = ParseOptions::default().version(parser_version(syntax));
    let result = php_rs_parser::parse_arena_with(arena, source, &options);
    if let Some(error) = result.errors.first() {
        let cause = match error {
            php_rs_parser::diagnostics::ParseError::NestingTooDeep { .. } => SyntaxCause::TooDeep,
            _ => SyntaxCause::Parse,
        };
        return Err(SyntaxError {
            line: line_of(&result.source_map, error.span().start),
            message: error.to_string(),
            cause,
        });
    }
    Ok(result)
}

/// コードの外の文字(`InlineHtml`)の中の、最初の `<?` の位置。字句解析は `<?php` と `<?=` でだけコードに
/// 入るので、コードの外に残った `<?` は全て短い開始タグになる。
pub(crate) fn short_tag_in(text: &[u8]) -> Option<usize> {
    text.windows(2).position(|pair| pair == b"<?")
}

/// 歩く入れ子が [`MAX_WALK_DEPTH`] を超えたときの誤り。`line` は超えた文か式の行。
pub(crate) fn too_deep(line: u32) -> SyntaxError {
    SyntaxError {
        line,
        message:
            "expressions, statements or call chains are nested too deeply. Split the expression"
                .to_owned(),
        cause: SyntaxCause::TooDeep,
    }
}

/// PHP のコードの外にある短い開始タグの誤り。
pub(crate) fn short_open_tag(line: u32) -> SyntaxError {
    SyntaxError {
        line,
        message:
            "short opening tag <? outside PHP code depends on short_open_tag. Use <?php instead"
                .to_owned(),
        cause: SyntaxCause::ShortOpenTag,
    }
}

/// 左へ続く二項演算のつながり(`a . b . c` など)を、つながりの長さだけ再帰せずに、書いた順に歩く。
pub(crate) fn walk_binary_chain<'arena, 'src, V: Visitor<'arena, 'src>>(
    visitor: &mut V,
    expr: &Expr<'arena, 'src>,
) -> ControlFlow<V::Break> {
    let mut rights = Vec::new();
    let mut left = expr;
    while let ExprKind::Binary(binary) = &left.kind {
        rights.push(binary.right);
        left = binary.left;
    }
    visitor.visit_expr(left)?;
    for right in rights.into_iter().rev() {
        visitor.visit_expr(right)?;
    }
    ControlFlow::Continue(())
}

pub(crate) fn line_of(lines: &SourceMap, offset: u32) -> u32 {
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
    /// PHP のコードの外にある、最初の短い開始タグ `<?` の位置。
    short_tag: Option<u32>,
    /// 今いる文と式の入れ子の深さ。
    depth: usize,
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
        let line = self.keyword_line(stmt, function.name, TokenKind::Function);
        self.declare(NameKind::Function, "function", &name, stmt.span.start, line);
        let is_draw = |hint: &TypeHint<'_, '_>| self.is_draw(hint);
        let draws = function.params.len() == 1
            && function.params.iter().all(|param| {
                param.default.is_none()
                    && !param.variadic
                    && !param.by_ref
                    && param.type_hint.as_ref().is_some_and(is_draw)
            });
        let mentions_draw = function
            .params
            .iter()
            .filter_map(|p| p.type_hint.as_ref())
            .any(|hint| self.mentions_draw(hint));
        let fact = FunctionFact {
            qualified_name: self.qualified(&name),
            name,
            line,
            placement: self.placement(),
            params: function.params.len(),
            required_params,
            variadic: function.params.iter().any(|p| p.variadic),
            draws,
            mentions_draw,
        };
        self.facts.functions.push(fact);
        self.facts.functions.len() - 1
    }

    /// 型が、ちょうど `Ptest\Draw` か(null 許容、合併型、交差型でない)。
    fn is_draw(&self, hint: &TypeHint<'_, '_>) -> bool {
        match &hint.kind {
            TypeHintKind::Named(name) => matches!(
                self.resolver.resolve_name(name, NameContext::Class),
                ResolvedName::Fqn(class) if class.eq_ignore_ascii_case("Ptest\\Draw")
            ),
            _ => false,
        }
    }

    /// 型のどこかに `Ptest\Draw` が現れるか。
    fn mentions_draw(&self, hint: &TypeHint<'_, '_>) -> bool {
        match &hint.kind {
            TypeHintKind::Named(_) => self.is_draw(hint),
            TypeHintKind::Nullable(inner) => self.mentions_draw(inner),
            TypeHintKind::Union(types) | TypeHintKind::Intersection(types) => {
                types.iter().any(|t| self.mentions_draw(t))
            }
            _ => false,
        }
    }

    fn record_class_like(&mut self, kind: ClassLikeKind, stmt: &Stmt<'_, '_>, ident: Ident<'_>) {
        let Some(name) = ident.as_str() else {
            return;
        };
        let offset = stmt.span.start;
        let (what, keyword) = match kind {
            ClassLikeKind::Class => ("class", TokenKind::Class),
            ClassLikeKind::Interface => ("interface", TokenKind::Interface),
            ClassLikeKind::Trait => ("trait", TokenKind::Trait),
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
        for item in declaration.uses.iter() {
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

    /// `Ptest` の属性に解決されなかった属性が、名前の最後の部分で ptest の属性に似ていれば記録する。
    fn record_lookalike(&mut self, name: &Name<'_, '_>, class: String, offset: u32) {
        let parts = name.parts_slice();
        let Some(kind) = parts
            .last()
            .and_then(|last| AttrKind::from_short_name(last))
        else {
            return;
        };
        // 完全修飾名と `namespace\` で始まる名前は、書いた人がクラスを名指ししている。`use` の書き忘れ
        // ではないので、対象にしない。
        if !matches!(
            name.kind(),
            php_ast::ast::NameKind::Unqualified | php_ast::ast::NameKind::Qualified
        ) {
            return;
        }
        let imported = parts.first().is_some_and(|first| {
            self.imports.iter().any(|import| {
                import.kind == NameKind::Class
                    && import.scope == self.scope
                    && import.local.eq_ignore_ascii_case(first)
            })
        });
        let fact = LookalikeFact {
            kind,
            class,
            imported,
            line: self.line(offset),
        };
        self.facts.lookalikes.push(fact);
    }

    /// 文か式に入る。入れ子が上限を超えたら止める。
    fn enter(&mut self, offset: u32) -> ControlFlow<TooDeep> {
        self.depth += 1;
        if self.depth > MAX_WALK_DEPTH {
            ControlFlow::Break(TooDeep { offset })
        } else {
            ControlFlow::Continue(())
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

    fn visit_stmt_kind(&mut self, stmt: &Stmt<'_, '_>) -> ControlFlow<TooDeep> {
        match &stmt.kind {
            StmtKind::Namespace(namespace) => {
                self.resolver.observe_stmt(stmt);
                self.scope += 1;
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
            StmtKind::InlineHtml(_) => {
                // short_open_tag が有効な php は、短い開始タグからをコードとして読む
                let start = stmt.span.start as usize;
                let text = &self.source.as_bytes()[start..stmt.span.end as usize];
                if self.short_tag.is_none()
                    && let Some(position) = short_tag_in(text)
                {
                    self.short_tag = u32::try_from(start + position).ok();
                }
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
                self.within(Target::Other("class"), false, |this| walk_stmt(this, stmt))
            }
            StmtKind::Interface(interface) => {
                self.record_class_like(ClassLikeKind::Interface, stmt, interface.name);
                self.within(Target::Other("interface"), false, |this| {
                    walk_stmt(this, stmt)
                })
            }
            StmtKind::Trait(declaration) => {
                self.record_class_like(ClassLikeKind::Trait, stmt, declaration.name);
                self.within(Target::Other("trait"), false, |this| walk_stmt(this, stmt))
            }
            StmtKind::Enum(declaration) => {
                self.record_class_like(ClassLikeKind::Enum, stmt, declaration.name);
                self.within(Target::Other("enum"), false, |this| walk_stmt(this, stmt))
            }
            StmtKind::Const(items) => {
                let line = self.line(stmt.span.start);
                for item in items.iter() {
                    if let Some(name) = item.name.as_str() {
                        self.declare(NameKind::Const, "constant", name, stmt.span.start, line);
                        self.facts.constants.push(name.to_owned());
                    }
                }
                self.within(Target::Other("constant"), false, |this| {
                    walk_stmt(this, stmt)
                })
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

    fn visit_expr_kind(&mut self, expr: &Expr<'_, '_>) -> ControlFlow<TooDeep> {
        match &expr.kind {
            ExprKind::Binary(_) => walk_binary_chain(self, expr),
            ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => {
                self.within(Target::Closure, true, |this| walk_expr(this, expr))
            }
            ExprKind::AnonymousClass(_) => {
                self.within(Target::Other("anonymous class"), false, |this| {
                    walk_expr(this, expr)
                })
            }
            ExprKind::FunctionCall(call) => {
                if let Some(name) = defined_constant(call) {
                    self.facts.constants.push(name);
                }
                walk_expr(self, expr)
            }
            _ => walk_expr(self, expr),
        }
    }
}

impl<'arena, 'src> Visitor<'arena, 'src> for Collector<'_> {
    type Break = TooDeep;

    fn visit_stmt(&mut self, stmt: &Stmt<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.enter(stmt.span.start)?;
        let result = self.visit_stmt_kind(stmt);
        self.depth -= 1;
        result
    }

    fn visit_expr(&mut self, expr: &Expr<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.enter(expr.span.start)?;
        let result = self.visit_expr_kind(expr);
        self.depth -= 1;
        result
    }

    fn visit_class_member(&mut self, member: &ClassMember<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &member.kind {
            ClassMemberKind::Method(_) => {
                self.within(Target::Method, true, |this| walk_class_member(this, member))
            }
            ClassMemberKind::Property(_) => self.within(Target::Other("property"), false, |this| {
                walk_class_member(this, member)
            }),
            ClassMemberKind::ClassConst(_) => {
                self.within(Target::Other("class constant"), false, |this| {
                    walk_class_member(this, member)
                })
            }
            _ => walk_class_member(self, member),
        }
    }

    fn visit_enum_member(&mut self, member: &EnumMember<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &member.kind {
            EnumMemberKind::Method(_) => {
                self.within(Target::Method, true, |this| walk_enum_member(this, member))
            }
            EnumMemberKind::Case(_) => self.within(Target::Other("enum case"), false, |this| {
                walk_enum_member(this, member)
            }),
            EnumMemberKind::Property(_) => self.within(Target::Other("property"), false, |this| {
                walk_enum_member(this, member)
            }),
            EnumMemberKind::ClassConst(_) => {
                self.within(Target::Other("class constant"), false, |this| {
                    walk_enum_member(this, member)
                })
            }
            _ => walk_enum_member(self, member),
        }
    }

    fn visit_property_hook(&mut self, hook: &PropertyHook<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.within(Target::Other("property hook"), true, |this| {
            walk_property_hook(this, hook)
        })
    }

    fn visit_param(&mut self, param: &Param<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.within(Target::Other("parameter"), false, |this| {
            walk_param(this, param)
        })
    }

    fn visit_attribute(&mut self, attribute: &Attribute<'arena, 'src>) -> ControlFlow<TooDeep> {
        let resolved = self
            .resolver
            .resolve_name(&attribute.name, NameContext::Class);
        let ResolvedName::Fqn(class) = resolved else {
            return walk_attribute(self, attribute);
        };
        if let Some(kind) = AttrKind::from_class_name(&class) {
            // 属性を付けられる宣言は全て対象を積んでから歩くので、空なら関数以外の何かに付いている
            let target = self
                .targets
                .last()
                .copied()
                .unwrap_or(Target::Other("non-function declaration"));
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
        } else if in_ptest_namespace(&class) {
            let fact = UnknownPtestFact {
                class,
                line: self.line(attribute.span.start),
            };
            self.facts.unknown_ptest.push(fact);
        } else {
            self.record_lookalike(&attribute.name, class, attribute.span.start);
        }
        walk_attribute(self, attribute)
    }
}

#[cfg(test)]
mod tests;
