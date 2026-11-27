//! ptest の属性の種類と、その引数の読み取り。

use php_ast::ast::{
    Arg, ArgKind, ArrayElement, ArrayElementKind, Attribute, Expr, ExprKind, Name, UnaryPrefixOp,
};

use super::source::{NotUtf8, Source, StringError};

/// `Ptest` 名前空間の属性。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AttrKind {
    Test,
    BeforeEach,
    Cases,
    CasesFrom,
    Throws,
    Skip,
    Isolated,
}

impl AttrKind {
    pub const ALL: [AttrKind; 7] = [
        AttrKind::Test,
        AttrKind::BeforeEach,
        AttrKind::Cases,
        AttrKind::CasesFrom,
        AttrKind::Throws,
        AttrKind::Skip,
        AttrKind::Isolated,
    ];

    /// 属性のクラス名(名前空間を除く)。
    pub fn name(self) -> &'static str {
        match self {
            AttrKind::Test => "Test",
            AttrKind::BeforeEach => "BeforeEach",
            AttrKind::Cases => "Cases",
            AttrKind::CasesFrom => "CasesFrom",
            AttrKind::Throws => "Throws",
            AttrKind::Skip => "Skip",
            AttrKind::Isolated => "Isolated",
        }
    }

    /// 解決済みのクラス名(先頭の `\` なし)から属性を決める。PHP と同じく大文字と小文字を区別しない。
    pub fn from_class_name(name: &str) -> Option<AttrKind> {
        let (namespace, short) = name.rsplit_once('\\')?;
        if !namespace.eq_ignore_ascii_case("Ptest") {
            return None;
        }
        AttrKind::ALL
            .into_iter()
            .find(|kind| kind.name().eq_ignore_ascii_case(short))
    }
}

/// 読み取った属性の引数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrArgs {
    /// `#[Test]`、`#[Test('表示名')]`
    Test { name: Option<String> },
    /// 引数を取らない属性(`#[BeforeEach]`、`#[Isolated]`)
    Empty,
    /// `#[Cases([...])]` の組。書いた順。
    Cases(Vec<CaseFact>),
    /// `#[CasesFrom('関数名')]` の関数名(書かれたまま)。
    CasesFrom(String),
    /// `#[Throws(クラス名::class)]` の、解決したクラス名。
    Throws(String),
    /// `#[Skip('理由')]` の理由。書かれていなければ `None`。
    Skip(Option<String>),
}

/// `#[Cases]` の組のキー。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaseKey {
    /// キーを書いていない。
    Implicit,
    /// 整数のキー(整数として解釈される文字列のキーを含む)。
    Int(i64),
    /// 文字列のキー。
    Str(String),
}

/// `#[Cases]` の組1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseFact {
    pub key: CaseKey,
    /// 組の要素の数(テスト関数に渡す引数の数)。
    pub elements: usize,
}

/// 属性の引数が「書ける式」でない理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgError {
    /// 名前付き引数を使っている。
    Named,
    /// 展開(`...`)や参照を使っている。
    Spread,
    /// 引数の数が違う。
    Count,
    /// 表示名、理由、関数名が、そのまま書いた文字列でない。
    NotString,
    /// `#[Throws]` の引数が `クラス名::class` の形でない。
    NotClassName,
    /// `#[Cases]` の引数が、そのまま書いた配列でない。
    CasesNotArray,
    /// `#[Cases]` の組の一覧に展開や参照がある。
    CasesSpread,
    /// 組のキーが、そのまま書いた文字列か整数でない。
    CaseKey,
    /// 組が、そのまま書いた配列でない。
    CaseNotArray,
    /// 組の中に展開や参照がある。
    CaseSpread,
    /// 組の要素にキーが書かれている。
    CaseElementKey,
    /// ptest が読む値(文字列、クラス名)が UTF-8 として正しくない。
    NotUtf8,
}

impl From<NotUtf8> for ArgError {
    fn from(NotUtf8: NotUtf8) -> Self {
        ArgError::NotUtf8
    }
}

/// そのまま書いた文字列の値。文字列でなければ `not_literal` の誤りにする。
fn string(source: &Source, expr: &Expr<'_, '_>, not_literal: ArgError) -> Result<String, ArgError> {
    source.string(expr).map_err(|error| match error {
        StringError::NotLiteral => not_literal,
        StringError::NotUtf8 => ArgError::NotUtf8,
    })
}

/// 属性の引数を読む。仕様の「書ける式」でなければ、その理由を返す。
/// 値は全て `source` から取り出す。`resolve_class` は、ソースに書かれたクラス名を、名前空間と
/// `use` で解決する。
pub fn read_args(
    kind: AttrKind,
    attribute: &Attribute<'_, '_>,
    source: &Source,
    resolve_class: &dyn Fn(&Name<'_, '_>) -> Option<String>,
) -> Result<AttrArgs, ArgError> {
    let values = positional_values(&attribute.args)?;
    match kind {
        AttrKind::Test => match values.as_slice() {
            [] => Ok(AttrArgs::Test { name: None }),
            [name] => Ok(AttrArgs::Test {
                name: Some(string(source, name, ArgError::NotString)?),
            }),
            _ => Err(ArgError::Count),
        },
        AttrKind::BeforeEach | AttrKind::Isolated => match values.as_slice() {
            [] => Ok(AttrArgs::Empty),
            _ => Err(ArgError::Count),
        },
        AttrKind::Skip => match values.as_slice() {
            [] => Ok(AttrArgs::Skip(None)),
            [reason] => Ok(AttrArgs::Skip(Some(string(
                source,
                reason,
                ArgError::NotString,
            )?))),
            _ => Err(ArgError::Count),
        },
        AttrKind::CasesFrom => match values.as_slice() {
            [function] => Ok(AttrArgs::CasesFrom(string(
                source,
                function,
                ArgError::NotString,
            )?)),
            _ => Err(ArgError::Count),
        },
        AttrKind::Throws => match values.as_slice() {
            [class] => Ok(AttrArgs::Throws(class_constant(
                class,
                source,
                resolve_class,
            )?)),
            _ => Err(ArgError::Count),
        },
        AttrKind::Cases => match values.as_slice() {
            [cases] => read_cases(cases, source).map(AttrArgs::Cases),
            _ => Err(ArgError::Count),
        },
    }
}

/// `クラス名::class` を解決したクラス名。
fn class_constant(
    expr: &Expr<'_, '_>,
    source: &Source,
    resolve_class: &dyn Fn(&Name<'_, '_>) -> Option<String>,
) -> Result<String, ArgError> {
    let ExprKind::ClassConstAccess(access) = &expr.kind else {
        return Err(ArgError::NotClassName);
    };
    let (ExprKind::Name(class), ExprKind::Identifier(_)) =
        (&access.class.kind, &access.member.kind)
    else {
        return Err(ArgError::NotClassName);
    };
    if !source
        .token(access.member.span)?
        .eq_ignore_ascii_case("class")
    {
        return Err(ArgError::NotClassName);
    }
    source.token(class.span())?;
    resolve_class(class).ok_or(ArgError::NotClassName)
}

/// `#[Cases]` の引数(組の配列)を読む。
fn read_cases(expr: &Expr<'_, '_>, source: &Source) -> Result<Vec<CaseFact>, ArgError> {
    let ExprKind::Array(elements) = &expr.kind else {
        return Err(ArgError::CasesNotArray);
    };
    elements
        .iter()
        .map(|element| read_case(element, source))
        .collect()
}

fn read_case(element: &ArrayElement<'_, '_>, source: &Source) -> Result<CaseFact, ArgError> {
    let ArrayElementKind::Value(value) = &element.kind else {
        return Err(ArgError::CasesSpread);
    };
    let key = match &element.key {
        None => CaseKey::Implicit,
        Some(key) => case_key(key, source)?,
    };
    let ExprKind::Array(items) = &value.kind else {
        return Err(ArgError::CaseNotArray);
    };
    if items
        .iter()
        .any(|item| !matches!(item.kind, ArrayElementKind::Value(_)))
    {
        return Err(ArgError::CaseSpread);
    }
    if items.iter().any(|item| item.key.is_some()) {
        return Err(ArgError::CaseElementKey);
    }
    Ok(CaseFact {
        key,
        elements: items.len(),
    })
}

/// 組のキー。PHP と同じく、整数として解釈される文字列は整数のキーにする。
fn case_key(expr: &Expr<'_, '_>, source: &Source) -> Result<CaseKey, ArgError> {
    match &expr.kind {
        ExprKind::Int(value) => Ok(CaseKey::Int(*value)),
        ExprKind::UnaryPrefix(prefix) if prefix.op == UnaryPrefixOp::Negate => {
            match prefix.operand.kind {
                ExprKind::Int(value) => Ok(CaseKey::Int(-value)),
                _ => Err(ArgError::CaseKey),
            }
        }
        _ => {
            let text = string(source, expr, ArgError::CaseKey)?;
            Ok(match integer_string(&text) {
                Some(value) => CaseKey::Int(value),
                None => CaseKey::Str(text),
            })
        }
    }
}

/// PHP が配列のキーとして整数に変える文字列(`"0"`、`"-5"`、`"12"` など)の値。
fn integer_string(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text != "-0";
    if canonical { text.parse().ok() } else { None }
}

/// 引数を、名前なしで並べた値として取り出す。名前付き引数や展開は書けない。
fn positional_values<'a, 'arena, 'src>(
    args: &'a [Arg<'arena, 'src>],
) -> Result<Vec<&'a Expr<'arena, 'src>>, ArgError> {
    args.iter()
        .map(|arg| {
            if arg.name.is_some() {
                return Err(ArgError::Named);
            }
            match &arg.kind {
                ArgKind::Value(expr) => Ok(expr),
                _ => Err(ArgError::Spread),
            }
        })
        .collect()
}
