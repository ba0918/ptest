//! 1つの PHP ファイルのソースから、テストと検査に必要な情報を集める。PHP は実行しない。

use std::ops::ControlFlow;

use php_ast::ast::{
    Attribute, ClassMember, ClassMemberKind, EnumMember, EnumMemberKind, Expr, ExprKind,
    FunctionDecl, Ident, Name, NamespaceBody, Param, PropertyHook, Stmt, StmtKind, UseKind,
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
    let result = parse(&arena, source, syntax)?;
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
            message: "開始タグ <?php がありません。このファイルは PHP のコードとして読まれないので、先頭に <?php を書いてください".to_owned(),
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
                    "{} {} の名前が、use で取り込んだ {} の名前 {} と重なっていて、PHP がこのファイルをコンパイルできません。宣言の名前を変えるか、取り込みに別の名前を付けてください",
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
            "式や文の入れ子、または演算や呼び出しのつながりが深すぎます。式を分けて書いてください"
                .to_owned(),
        cause: SyntaxCause::TooDeep,
    }
}

/// PHP のコードの外にある短い開始タグの誤り。
pub(crate) fn short_open_tag(line: u32) -> SyntaxError {
    SyntaxError {
        line,
        message: "PHP のコードの外に短い開始タグ <? があります。php の short_open_tag の設定によってはコードとして読まれるので、<?php と書いてください".to_owned(),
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

    fn visit_expr_kind(&mut self, expr: &Expr<'_, '_>) -> ControlFlow<TooDeep> {
        match &expr.kind {
            ExprKind::Binary(_) => walk_binary_chain(self, expr),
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

    fn visit_enum_member(&mut self, member: &EnumMember<'arena, 'src>) -> ControlFlow<TooDeep> {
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

    fn visit_property_hook(&mut self, hook: &PropertyHook<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.within(Target::Other("プロパティフック"), true, |this| {
            walk_property_hook(this, hook)
        })
    }

    fn visit_param(&mut self, param: &Param<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.within(Target::Other("引数"), false, |this| {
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
                .unwrap_or(Target::Other("関数以外"));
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
        assert_eq!(test.isolated, Some(5));
        assert_eq!(test.throws, Some("Domain\\Errors\\Invalid".to_owned()));
    }

    #[test]
    fn test_without_extra_attributes_has_none_of_them() {
        let test = only_test("<?php\nuse Ptest\\Test;\n#[Test] function t(): void {}\n");

        assert_eq!(test.skip_reason, None);
        assert_eq!(test.isolated, None);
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

    #[test]
    fn string_values_that_decode_to_valid_utf8_are_read_whatever_their_escapes() {
        let tests = tests_in(&facts(
            "<?php
use Ptest\\{Cases, Test};
#[Test(\"caf\\xC3\\xA9\")] function a(): void {}
#[Test(\"caf\\u{e9}\")] function b(): void {}
#[Test, Cases([[\"\\xE9\"]])] function d(string $s): void {}
",
        ));

        let names: Vec<_> = tests.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["café", "café", "d"]);
    }

    #[test]
    fn syntax_of_a_newer_version_is_an_error_under_an_older_syntax_version() {
        let source = "<?php\n$f = strlen(?);\n";

        assert!(collect(source, SyntaxVersion::Php85).is_err());
        assert!(collect(source, SyntaxVersion::Php86).is_ok());
    }

    #[test]
    fn short_open_tag_outside_php_code_is_a_syntax_error_at_its_line() {
        for (source, line) in [
            ("<?\nuse Ptest\\Test;\n#[Test] function t(): void {}\n", 1),
            ("<?xml version=\"1.0\"?>\n<?php\nfunction f(): void {}\n", 1),
            ("<?phpx\nfunction f(): void {}\n", 1),
            ("<?php ?>\nhtml <?\nfunction f(): void {}\n", 2),
            // 行コメントの中の ?> で PHP のコードが終わる
            ("<?php\n// end ?> text\nmore <? function f(): void {}\n", 3),
        ] {
            let error = collect(source, SyntaxVersion::Php85).unwrap_err();

            assert_eq!(error.line, line, "{source}");
        }
    }

    #[test]
    fn file_without_any_open_tag_is_a_syntax_error_at_its_first_line() {
        for source in [
            "use Ptest\\Test;\n#[Test] function t(): void {}\n",
            "#[\\Ptest\\Test] function t(): void {}\n",
            "just text\n",
            "",
        ] {
            let error = collect(source, SyntaxVersion::Php85).unwrap_err();

            assert_eq!(error.line, 1, "{source}");
        }
    }

    #[test]
    fn open_tags_php_reads_as_code_regardless_of_settings_and_text_in_code_are_not_short_tags() {
        for source in [
            "<?php\n$a = '<? x';\n// <? x\n/* <? */\n$b = <<<X\n<? x\nX;\n",
            "<?= 1 ?>\n<?PHP\nfunction f(): void {}\n",
            "<?Php\tfunction f(): void {}\n",
            "<?php",
            "<?php\n__halt_compiler(); <? data\n",
        ] {
            assert!(
                collect(source, SyntaxVersion::Php85).is_ok(),
                "{source}: {:?}",
                collect(source, SyntaxVersion::Php85)
            );
        }
    }
}
