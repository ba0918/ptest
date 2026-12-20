//! `sources` のファイル1つの、版に入れる形: 名前のある関数ごとの範囲と本体のハッシュ、関数の本体の外のハッシュ。
//!
//! どのハッシュも、トークンの間の空白と、`//`、`#`、`/* */` のコメントを含めない。関数の直前の docblock は、
//! その関数の本体のハッシュに入れる。本体の中の docblock は、直後がクロージャかアロー関数ならその本体に、
//! それ以外は本体の外のハッシュに入れる。

use php_lexer::{Lexer, TokenKind};

use crate::mutation::Unit;
use crate::xxh64::xxh64;

/// ファイル1つの形。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Shape {
    pub declarations: Vec<(u32, u32)>,
    /// 関数の本体の外のハッシュ。
    pub outside: u64,
    /// 名前のある関数。書いた順。
    pub functions: Vec<FunctionShape>,
    /// 名前のある関数の本体の範囲(バイト)。書いた順。
    pub bodies: Vec<(u32, u32)>,
    /// 名前のある関数の本体の外の、通過記録を置ける文(同じ行の前の文が記録を持つので置かなかったものを
    /// 含む)の行。位置の順。
    pub outside_statements: Vec<u32>,
    /// 名前のある関数の本体の外の分岐の、ファイルの中の分岐の番号。位置の順。
    pub outside_branches: Vec<u32>,
    /// 名前のある関数の外の、文を持つ本体のある無名の関数とそのメソッドの、名前(`ptest mutate` と同じ)と
    /// 宣言の先頭の行。書いた順。版には入れない。
    pub anonymous: Vec<(String, u32)>,
}

/// 名前のある関数1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionShape {
    /// 名前(クラス名とメソッド名、または関数名)。同じ名前が前にあれば `#2` のように順番を付ける。
    pub name: String,
    /// 宣言の先頭(属性を含む)の行。
    pub first: u32,
    /// 本体の終わりの行。
    pub last: u32,
    /// 本体と直前の docblock のハッシュ。
    pub body: u64,
    /// 範囲に通過記録を置いた行があるか。
    pub recorded: bool,
    /// 本体の中の、通過記録を置ける文(同じ行の前の文が記録を持つので置かなかったものを含む)の行の、宣言の
    /// 先頭の行からの差。位置の順。本体のハッシュが同じ関数の間で、文の並びは同じなので、何番目の文かで記録の
    /// 行を今の行に移すのに使う(文を行に分けたりまとめたりしても対応が崩れない)。
    pub statements: Vec<u32>,
    /// 本体の中の分岐の、ファイルの中の分岐の番号。位置の順。
    pub branches: Vec<u32>,
}

/// 名前のある関数か(名前のある関数の外の無名の関数とそのメソッドは、本体の外に含める)。
fn named(unit: &Unit) -> bool {
    !unit.name.starts_with('{')
}

/// 元のソース `source`、解析したテキスト `text`、歩いて見つけた関数 `units`、通過記録を置ける文の位置(バイト)
/// `records`(昇順)、ファイルの中の分岐の番号の順の分岐の位置(バイト) `branches` から、ファイルの形を作る。
pub(crate) fn shape(
    source: &[u8],
    text: &str,
    units: &[Unit],
    records: &[u32],
    branches: &[u32],
) -> Shape {
    let tokens = tokens(text);
    let newlines: Vec<usize> = source
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i)
        .collect();
    let line_of = |offset: u32| newlines.partition_point(|&n| n < offset as usize) as u32 + 1;
    // 分岐の番号を位置の順に並べたものと、その位置
    let mut by_position: Vec<u32> = (0..branches.len() as u32).collect();
    by_position.sort_by_key(|&number| branches[number as usize]);
    let positions: Vec<u32> = by_position
        .iter()
        .map(|&number| branches[number as usize])
        .collect();
    let within = |sorted: &[u32], (start, end): (u32, u32)| {
        sorted.partition_point(|&at| at < start)..sorted.partition_point(|&at| at < end)
    };
    let all_units = units;
    let units: Vec<(&Unit, (u32, u32))> = units
        .iter()
        .filter(|unit| named(unit))
        .filter_map(|unit| unit.body.map(|body| (unit, body)))
        .collect();
    // 入れ子の関数があっても、どれかの本体に含めたトークンは外側のハッシュから除く。
    let mut in_function = vec![false; tokens.len()];
    let mut functions = Vec::new();
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (unit, (body_start, body_end)) in &units {
        let first = tokens.partition_point(|t| t.1 < unit.start);
        let doc = docblock_before(&tokens, first);
        let mut joined = Vec::new();
        if let Some(doc) = doc {
            in_function[doc] = true;
            push(&mut joined, source, tokens[doc]);
        }
        let mut index = tokens.partition_point(|t| t.1 < *body_start);
        while index < tokens.len() && tokens[index].1 < *body_end {
            let token = tokens[index];
            if !is_comment(token.0)
                && (token.0 != TokenKind::DocComment || before_closure(&tokens, index))
            {
                in_function[index] = true;
                push(&mut joined, source, token);
            }
            index += 1;
        }
        let count = counts.entry(unit.name.as_str()).or_insert(0);
        *count += 1;
        let name = if *count == 1 {
            unit.name.clone()
        } else {
            format!("{}#{count}", unit.name)
        };
        let first_line = line_of(unit.start);
        let last_line = line_of(unit.end.saturating_sub(1).max(unit.start));
        // 行でなく位置で見る(同じ行の別の関数の記録を、この関数のものと見なさない)
        let body = (*body_start, *body_end);
        let statements = &records[within(records, body)];
        functions.push(FunctionShape {
            name,
            first: first_line,
            last: last_line,
            body: xxh64(&joined),
            recorded: !statements.is_empty(),
            statements: statements
                .iter()
                .map(|&at| line_of(at) - first_line)
                .collect(),
            branches: by_position[within(&positions, body)].to_vec(),
        });
    }
    let mut outside = Vec::new();
    for (token, included) in tokens.into_iter().zip(in_function) {
        if included || is_comment(token.0) {
            continue;
        }
        push(&mut outside, source, token);
        if token.0 == TokenKind::HaltCompiler {
            // `__halt_compiler();` の後ろはコードでないので、バイトのまま含める
            outside.push(0x1f);
            outside.extend_from_slice(&source[(token.2 as usize).min(source.len())..]);
            break;
        }
    }
    let bodies: Vec<(u32, u32)> = units.iter().map(|(_, body)| *body).collect();
    // 本体は入れ子になりうるので、始まりの順に並べ、そこまでの終わりの最大を持つ
    let mut starts = bodies.clone();
    starts.sort_unstable();
    let ends: Vec<u32> = starts
        .iter()
        .scan(0, |end, body| {
            *end = body.1.max(*end);
            Some(*end)
        })
        .collect();
    let outside_of = |at: u32| match starts.partition_point(|body| body.0 <= at) {
        0 => true,
        count => ends[count - 1] <= at,
    };
    Shape {
        declarations: units
            .iter()
            .map(|(unit, _)| (unit.start, unit.end))
            .collect(),
        outside: xxh64(&outside),
        functions,
        outside_statements: records
            .iter()
            .copied()
            .filter(|&at| outside_of(at))
            .map(line_of)
            .collect(),
        outside_branches: by_position
            .iter()
            .copied()
            .filter(|&number| outside_of(branches[number as usize]))
            .collect(),
        anonymous: all_units
            .iter()
            .filter(|unit| !named(unit) && unit.body.is_some() && outside_of(unit.start))
            .map(|unit| (unit.name.clone(), line_of(unit.start)))
            .collect(),
        bodies,
    }
}

/// トークン(種類、始まり、終わり)。
type Token = (TokenKind, u32, u32);

struct Import {
    at: u32,
    local: String,
    target: String,
    function: bool,
}

fn qualify(visible: &[Import], namespace: &str, s: &str, function: bool) -> String {
    let first = s.split('\\').next().unwrap_or(s);
    if first.eq_ignore_ascii_case("namespace") && first != s {
        format!("{namespace}{}", &s[first.len()..])
            .trim_start_matches('\\')
            .to_owned()
    } else if !first.is_empty()
        && let Some(import) = visible
            .iter()
            .rev()
            .take_while(|import| !import.local.is_empty())
            .find(|import| {
                import.function == (function && first == s)
                    && import.local.eq_ignore_ascii_case(first)
            })
    {
        format!("{}{}", import.target, &s[first.len()..])
    } else if namespace.is_empty() || s.starts_with('\\') {
        s.trim_start_matches('\\').to_owned()
    } else {
        format!("{namespace}\\{s}")
    }
}

fn integer(
    expr: &php_ast::ast::Expr<'_, '_>,
    own_class: &impl Fn(&php_ast::ast::Name) -> bool,
    resolve: &mut impl FnMut(&str) -> Option<i64>,
) -> Option<i64> {
    use php_ast::ast::{BinaryOp as B, ExprKind as E, UnaryPrefixOp as U};
    match &expr.kind {
        E::Int(value) => Some(*value),
        E::ClassConstAccess(access) => {
            let (E::Name(class), E::Identifier(member)) = (&access.class.kind, &access.member.kind)
            else {
                return None;
            };
            if !own_class(class) {
                return None;
            }
            resolve(member.as_str())
        }
        E::Parenthesized(inner) => integer(inner, own_class, resolve),
        E::UnaryPrefix(op) => {
            let n = integer(op.operand, own_class, resolve)?;
            match op.op {
                U::Plus => Some(n),
                U::Negate => n.checked_neg(),
                U::BitwiseNot => Some(!n),
                _ => None,
            }
        }
        E::Binary(op) => {
            let (Some(a), Some(b)) = (
                integer(op.left, own_class, resolve),
                integer(op.right, own_class, resolve),
            ) else {
                return None;
            };
            match op.op {
                B::Add => a.checked_add(b),
                B::Sub => a.checked_sub(b),
                B::Mul => a.checked_mul(b),
                B::Div if a.checked_rem(b) == Some(0) => a.checked_div(b),
                B::Mod => a.checked_rem(b),
                B::Pow => a.checked_pow(b.try_into().ok()?),
                B::BitwiseAnd => Some(a & b),
                B::BitwiseOr => Some(a | b),
                B::BitwiseXor => Some(a ^ b),
                B::ShiftLeft if b >= 0 => Some(if b >= 64 { 0 } else { a << b }),
                B::ShiftRight if b >= 0 => Some(a >> b.min(63)),
                _ => None,
            }
        }
        _ => None,
    }
}

struct Constant {
    owner: std::ops::Range<u32>,
    name: String,
    declaration: String,
}

fn integer_constants(
    items: Vec<(Constant, &php_ast::ast::Expr<'_, '_>)>,
    constants: &mut Vec<Constant>,
    own_class: impl Fn(&php_ast::ast::Name) -> bool,
) {
    use std::collections::HashMap;
    let names: HashMap<_, _> = items
        .iter()
        .enumerate()
        .map(|(i, (c, _))| (c.name.as_str(), i))
        .collect();
    let mut users = vec![vec![]; items.len()];
    let mut pending = vec![0; items.len()];
    let mut values = vec![None; items.len()];
    let mut ready = vec![];
    // 両辺の参照を先に集める。循環に依存する式は評価待ちのまま残る。
    for (i, (_, expr)) in items.iter().enumerate() {
        values[i] = integer(expr, &own_class, &mut |name| {
            let &dep = names.get(name)?;
            users[dep].push(i);
            pending[i] += 1;
            None
        });
        if values[i].is_some() {
            ready.push(i);
        }
    }
    while let Some(i) = ready.pop() {
        for &user in &users[i] {
            pending[user] -= 1;
            if pending[user] == 0 {
                values[user] = integer(items[user].1, &own_class, &mut |name| {
                    values[*names.get(name)?]
                });
                if values[user].is_some() {
                    ready.push(user);
                }
            }
        }
    }
    for ((constant, _), value) in items.into_iter().zip(values) {
        if value.is_some() {
            constants.push(constant);
        }
    }
}

fn declarations(text: &str) -> (Vec<Import>, Vec<Constant>) {
    use php_ast::ast::{NamespaceBody, Stmt, StmtKind, UseKind};
    fn collect<'a, 'arena, 'src>(
        stmt: &'a Stmt<'arena, 'src>,
        result: &mut Vec<Import>,
        text: &str,
        constants: &mut Vec<Constant>,
    ) {
        use php_ast::ast::{ClassConstDecl, ClassMemberKind, EnumMemberKind};
        let mut prefix = "";
        let mut items = vec![];
        let mut record = |at: u32, decl: &'a ClassConstDecl<'arena, 'src>| {
            let start = decl.name.span.start as usize;
            if (at as usize) < start {
                prefix = &text[at as usize..start];
            }
            if let Some(name) = decl.name.as_str() {
                let item = &text[start..decl.value.span.end as usize];
                items.push((
                    Constant {
                        owner: stmt.span.start..stmt.span.end,
                        name: name.to_owned(),
                        declaration: format!("{prefix}{item};"),
                    },
                    &decl.value,
                ));
            }
        };
        let body = match &stmt.kind {
            StmtKind::Class(c) => Some(&c.body),
            StmtKind::Trait(t) => Some(&t.body),
            _ => None,
        };
        if let Some(body) = body {
            for member in body.members.iter() {
                if let ClassMemberKind::ClassConst(decl) = &member.kind {
                    record(member.span.start, decl);
                }
            }
        }
        if let StmtKind::Enum(e) = &stmt.kind {
            for member in e.body.members.iter() {
                if let EnumMemberKind::ClassConst(decl) = &member.kind {
                    record(member.span.start, decl);
                }
            }
        }
        if !items.is_empty() {
            let local = match &stmt.kind {
                StmtKind::Class(c) => c.name.and_then(|n| n.as_str()),
                StmtKind::Trait(t) => t.name.as_str(),
                StmtKind::Enum(e) => e.name.as_str(),
                _ => None,
            };
            let namespace = result
                .iter()
                .rev()
                .find(|i| i.local.is_empty())
                .map_or("", |i| i.target.as_str());
            let owner = local.map(|name| qualify(&[], namespace, name, false));
            integer_constants(items, constants, |class| {
                let span = class.span();
                let name = &text[span.start as usize..span.end as usize];
                name.eq_ignore_ascii_case("self")
                    || owner.as_ref().is_some_and(|own| {
                        own.eq_ignore_ascii_case(&qualify(result, namespace, name, false))
                    })
            });
        }
        match &stmt.kind {
            StmtKind::Namespace(ns) => {
                result.push(Import {
                    at: stmt.span.start,
                    local: String::new(),
                    target: ns
                        .name
                        .as_ref()
                        .map(|n| n.join_parts().into_owned())
                        .unwrap_or_default(),
                    function: false,
                });
                if let NamespaceBody::Braced(block) = &ns.body {
                    for inner in block.stmts.iter() {
                        collect(inner, result, text, constants);
                    }
                }
            }
            StmtKind::Use(decl) => {
                for item in decl.uses.iter() {
                    let kind = item.kind.unwrap_or(decl.kind);
                    if matches!(kind, UseKind::Const) {
                        continue;
                    }
                    let target = item.name.join_parts().trim_start_matches('\\').to_owned();
                    let local = item
                        .alias
                        .and_then(|a| a.as_str())
                        .unwrap_or_else(|| target.rsplit('\\').next().unwrap_or(&target));
                    result.push(Import {
                        at: stmt.span.start,
                        local: local.to_owned(),
                        target,
                        function: matches!(kind, UseKind::Function),
                    });
                }
            }
            _ => {}
        }
    }
    let arena = php_rs_parser::bumpalo::Bump::new();
    let mut result = vec![];
    let mut constants = vec![];
    if let Ok(parsed) =
        crate::discovery::collect::parse(&arena, text, crate::php_version::SyntaxVersion::LATEST)
    {
        for stmt in parsed.program.stmts.iter() {
            collect(stmt, &mut result, text, &mut constants);
        }
    }
    (result, constants)
}

/// 計装した版をファイルごとに解析し、直接の呼び出しと同一クラスの整数定数を拾う。
pub fn references(text: &str) -> impl Fn((u32, u32), &str) -> (Vec<String>, Vec<String>) + '_ {
    let (imports, declarations) = declarations(text);
    let words: Vec<_> = tokens(text)
        .into_iter()
        .filter(|t| !is_comment(t.0) && t.0 != TokenKind::DocComment)
        .map(|(kind, a, b)| (a, b, &text[a as usize..b as usize], kind))
        .collect();
    move |range, name| {
        let start = words.partition_point(|t| t.0 < range.0);
        let end = words.partition_point(|t| t.0 < range.1);
        let class = name.split_once("::").map(|p| p.0);
        let namespace = name.rsplit_once('\\').map_or("", |p| p.0);
        let visible = &imports[..imports.partition_point(|import| import.at < range.0)];
        let qualify = |s: &str, function: bool| qualify(visible, namespace, s, function);
        let mut calls = vec![];
        let mut refs = Vec::new();
        let word = |i: usize| words.get(i).map_or("", |t| t.2);
        let qualified_word = |last: usize| {
            let Some(end) = words.get(last) else {
                return "";
            };
            let mut first = last;
            while first > 0
                && words[first - 1].3 == TokenKind::Backslash
                && words[first - 1].1 == words[first].0
            {
                first -= 1;
                if first == 0
                    || words[first - 1].1 != words[first].0
                    || !words[first - 1]
                        .2
                        .starts_with(|c: char| c == '_' || c.is_alphabetic() || !c.is_ascii())
                {
                    break;
                }
                first -= 1;
            }
            &text[words[first].0 as usize..end.1 as usize]
        };
        for i in start..end {
            let member = word(i);
            let before = word(i.wrapping_sub(1));
            if word(i + 1) == "(" && word(i + 2) == "..." && word(i + 3) == ")" {
                continue;
            }
            if matches!(before, "::" | "->" | "?->") {
                let receiver = qualified_word(i.wrapping_sub(2));
                let owner = if receiver == "$this"
                    || receiver.eq_ignore_ascii_case("self")
                    || receiver.eq_ignore_ascii_case("static")
                {
                    class.unwrap_or(receiver).to_owned()
                } else {
                    qualify(receiver, false)
                };
                if word(i + 1) == "(" {
                    calls.push(format!("{owner}::{member}").to_ascii_lowercase());
                } else if before == "::" && class.is_some_and(|c| c.eq_ignore_ascii_case(&owner)) {
                    refs.push(member);
                }
            } else if word(i + 1) == "(" && before != "function" && !member.starts_with('$') {
                calls.push(qualify(qualified_word(i), true).to_ascii_lowercase());
            }
        }
        let constants = declarations
            .iter()
            .filter(|c| c.owner.contains(&range.0) && refs.contains(&c.name.as_str()))
            .map(|c| c.declaration.clone())
            .collect();
        (calls, constants)
    }
}

fn tokens(text: &str) -> Vec<Token> {
    let mut lexer = Lexer::new(text);
    let mut tokens = Vec::new();
    loop {
        let token = lexer.next_token();
        if token.kind == TokenKind::Eof {
            return tokens;
        }
        tokens.push((token.kind, token.span.start, token.span.end));
    }
}

/// docblock 以外のコメント。
fn is_comment(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::LineComment | TokenKind::HashComment | TokenKind::BlockComment
    )
}

/// 位置 `index` のトークンの前の、コメントを飛ばした最初のトークンが docblock なら、その位置。
fn docblock_before(tokens: &[Token], index: usize) -> Option<usize> {
    let mut at = index;
    while at > 0 {
        at -= 1;
        match tokens[at].0 {
            TokenKind::DocComment => return Some(at),
            kind if is_comment(kind) => {}
            _ => return None,
        }
    }
    None
}

/// 位置 `index` の docblock の後ろが、クロージャかアロー関数(`static` が前に付くものを含む)か。
fn before_closure(tokens: &[Token], index: usize) -> bool {
    let mut next = tokens[index + 1..]
        .iter()
        .filter(|t| !is_comment(t.0) && t.0 != TokenKind::DocComment);
    match next.next().map(|t| t.0) {
        Some(TokenKind::Function | TokenKind::Fn_) => true,
        Some(TokenKind::Static) => matches!(
            next.next().map(|t| t.0),
            Some(TokenKind::Function | TokenKind::Fn_)
        ),
        _ => false,
    }
}

/// トークンのバイトを、区切りを付けて足す。
fn push(joined: &mut Vec<u8>, source: &[u8], token: Token) {
    if !joined.is_empty() {
        joined.push(0x1f);
    }
    joined.extend_from_slice(&source[token.1 as usize..(token.2 as usize).min(source.len())]);
}

/// ファイル全体を本体の外として扱うときのハッシュ(関数の表を作れないファイル)。
pub fn whole(source: &[u8]) -> u64 {
    let text = crate::instrument::parsable(source);
    shape(source, &text, &[], &[], &[]).outside
}
