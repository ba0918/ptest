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
    /// 関数の本体の外のハッシュ。
    pub outside: u64,
    /// 名前のある関数。書いた順。
    pub functions: Vec<FunctionShape>,
    /// 名前のある関数の本体の範囲(バイト)。書いた順。
    pub bodies: Vec<(u32, u32)>,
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
}

/// 名前のある関数か(名前のある関数の外の無名の関数とそのメソッドは、本体の外に含める)。
fn named(unit: &Unit) -> bool {
    !unit.name.starts_with('{')
}

/// 元のソース `source`、解析したテキスト `text`、歩いて見つけた関数 `units`、通過記録を置いた位置(バイト)
/// `records`(昇順)から、ファイルの形を作る。
pub(crate) fn shape(source: &[u8], text: &str, units: &[Unit], records: &[u32]) -> Shape {
    let tokens = tokens(text);
    let newlines: Vec<usize> = source
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i)
        .collect();
    let line_of = |offset: u32| newlines.partition_point(|&n| n < offset as usize) as u32 + 1;
    let units: Vec<(&Unit, (u32, u32))> = units
        .iter()
        .filter(|unit| named(unit))
        .filter_map(|unit| unit.body.map(|body| (unit, body)))
        .collect();
    let in_body = |offset: u32| units.iter().any(|(_, (s, e))| *s <= offset && offset < *e);
    // 関数の直前の docblock(トークンの位置)
    let mut docblocks = Vec::new();
    let mut functions = Vec::new();
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (unit, (body_start, body_end)) in &units {
        let first = tokens.partition_point(|t| t.1 < unit.start);
        let doc = docblock_before(&tokens, first);
        docblocks.extend(doc);
        let mut joined = Vec::new();
        if let Some(doc) = doc {
            push(&mut joined, source, tokens[doc]);
        }
        let mut index = tokens.partition_point(|t| t.1 < *body_start);
        while index < tokens.len() && tokens[index].1 < *body_end {
            let token = tokens[index];
            if !is_comment(token.0)
                && (token.0 != TokenKind::DocComment || before_closure(&tokens, index))
            {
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
        let from = records.partition_point(|&at| at < *body_start);
        functions.push(FunctionShape {
            name,
            first: first_line,
            last: last_line,
            body: xxh64(&joined),
            recorded: records.get(from).is_some_and(|&at| at < *body_end),
        });
    }
    let mut outside = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        index += 1;
        if is_comment(token.0) || docblocks.contains(&(index - 1)) {
            continue;
        }
        if in_body(token.1)
            && (token.0 != TokenKind::DocComment || before_closure(&tokens, index - 1))
        {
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
    Shape {
        outside: xxh64(&outside),
        functions,
        bodies: units.iter().map(|(_, body)| *body).collect(),
    }
}

/// トークン(種類、始まり、終わり)。
type Token = (TokenKind, u32, u32);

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
    shape(source, &text, &[], &[]).outside
}
