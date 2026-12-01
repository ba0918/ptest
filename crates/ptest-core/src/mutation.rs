//! mutation のための、ソース1つの mutant と関数の一覧。PHP は実行しない。
//!
//! mutant を作る演算子と mutant の行は、通過記録の計装([`crate::instrument`])と同じ歩き方で決める。

use php_ast::ast::BinaryOp;
use php_lexer::{Lexer, TokenKind};

use crate::instrument::{InstrumentError, with_instrumenter};
use crate::php_version::SyntaxVersion;
use crate::xxh64::{hex, xxh64};

/// mutant の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutantKind {
    Arithmetic,
    Comparison,
    Logical,
}

impl MutantKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MutantKind::Arithmetic => "arithmetic",
            MutantKind::Comparison => "comparison",
            MutantKind::Logical => "logical",
        }
    }
}

/// 置き換えの表の1行: 元の演算子の種類と、置き換え後の演算子(書く順)。表に無い演算子なら `None`。
pub(crate) fn replacements(op: BinaryOp) -> Option<(MutantKind, &'static [&'static str])> {
    use MutantKind::{Arithmetic, Comparison, Logical};
    Some(match op {
        BinaryOp::Add => (Arithmetic, &["-"]),
        BinaryOp::Sub => (Arithmetic, &["+"]),
        BinaryOp::Mul => (Arithmetic, &["/"]),
        BinaryOp::Div => (Arithmetic, &["*"]),
        BinaryOp::Mod => (Arithmetic, &["*"]),
        BinaryOp::Pow => (Arithmetic, &["*"]),
        BinaryOp::Equal => (Comparison, &["!="]),
        BinaryOp::NotEqual => (Comparison, &["=="]),
        BinaryOp::Identical => (Comparison, &["!=="]),
        BinaryOp::NotIdentical => (Comparison, &["==="]),
        BinaryOp::Less => (Comparison, &["<=", ">="]),
        BinaryOp::LessOrEqual => (Comparison, &["<", ">"]),
        BinaryOp::Greater => (Comparison, &[">=", "<="]),
        BinaryOp::GreaterOrEqual => (Comparison, &[">", "<"]),
        BinaryOp::BooleanAnd => (Logical, &["||"]),
        BinaryOp::BooleanOr => (Logical, &["&&"]),
        BinaryOp::LogicalAnd => (Logical, &["or"]),
        BinaryOp::LogicalOr => (Logical, &["and"]),
        _ => return None,
    })
}

/// mutant 1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutant {
    /// mutant の ID。ファイルのパスで始まり、[`path_of_id`] でそのパスを取り出せる。
    pub id: String,
    pub kind: MutantKind,
    /// 元の演算子(ソースに書かれたとおり)。
    pub operator: String,
    /// 置き換え後の演算子。
    pub replacement_operator: String,
    /// その演算子を含む、通過記録のある一番内側の文の開始行。
    pub line: u32,
    /// その演算子を含む関数かメソッドの名前。
    pub function: String,
    /// その演算子を含む関数かメソッドの宣言([`Mutations::functions`] の番号)。同じ名前の宣言が
    /// 複数あっても、それぞれ別のものを指す。
    pub unit: usize,
    /// 出力の `original`: 二項演算子の式のソース。
    pub original: String,
    /// 出力の `replacement`: 演算子だけを置き換えた式。
    pub replacement: String,
}

/// 関数かメソッド(名前の無いものは、名前のある関数の外にあるときだけ)1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    /// 宣言の先頭(属性を含む)の行。
    pub start_line: u32,
    /// 本体の終わりの行。
    pub end_line: u32,
    /// 範囲の中の、空白とコメントを除いたトークンのハッシュ(16進)。
    pub hash: String,
}

/// ソース1つの mutant と関数の一覧。mutant は演算子の位置の順で、置き換えが2つある演算子は、表の順に2件続く。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mutations {
    pub mutants: Vec<Mutant>,
    pub functions: Vec<Function>,
}

/// `source`(プロジェクトのルートからの相対パス `path` のファイル)の mutant と関数の一覧。
/// 解析は、深い入れ子でもスタックが尽きないように、専用のスレッドで行う。
pub fn mutations(
    source: &[u8],
    syntax: SyntaxVersion,
    path: &str,
) -> Result<Mutations, InstrumentError> {
    with_instrumenter(|instrumenter| instrumenter.mutations(source, syntax, path))
        .map_err(|error| InstrumentError::Thread(error.to_string()))?
        .map_err(InstrumentError::Syntax)
}

/// ID の区切りの文字。演算子と名前のある関数の名前には現れない。名前のある関数の外のものの名前
/// (`{closure#1}` など)には現れる。
const SEPARATOR: char = '#';

/// 名前のある関数の外のものの名前に使う種類(クロージャ、アロー関数、無名クラスの順)。名前は
/// `{<種類>#<ファイルの中の順番>}` である。
pub(crate) const ANONYMOUS_LABELS: [&str; 3] = ["closure", "arrow", "class@anonymous"];

/// mutant の ID から、ファイルのパス(プロジェクトのルートからの相対パス)を取り出す。
pub fn path_of_id(id: &str) -> Option<&str> {
    let mut parts = id.rsplitn(4, SEPARATOR);
    let _ordinal = parts.next()?;
    let _code = parts.next()?;
    let _operators = parts.next()?;
    let (head, tail) = parts.next()?.rsplit_once(SEPARATOR)?;
    // 名前のある関数の外のもの(`{closure#1}`、`{class@anonymous#1}::m`)は、名前の中に区切りの文字を持つ。
    // 名前のある関数の名前は、数字で始まらない
    if tail.starts_with(|c: char| c.is_ascii_digit()) {
        let (path, label) = head.rsplit_once(SEPARATOR)?;
        return ANONYMOUS_LABELS
            .iter()
            .any(|l| label.strip_prefix('{') == Some(*l))
            .then_some(path);
    }
    Some(head)
}

/// 歩いて見つけた、mutant を作る二項演算子1つ。
#[derive(Debug, Clone)]
pub(crate) struct Site {
    pub op: BinaryOp,
    pub line: u32,
    /// 含む関数([`Unit`] の番号)。
    pub unit: usize,
    /// 式全体、左、右の範囲(バイト)。
    pub expr: (u32, u32),
    pub left: (u32, u32),
    pub right: (u32, u32),
}

/// 歩いて見つけた関数1つ。
#[derive(Debug, Clone)]
pub(crate) struct Unit {
    pub name: String,
    pub start: u32,
    pub end: u32,
}

/// 歩いた結果。
#[derive(Debug, Clone, Default)]
pub(crate) struct Found {
    pub sites: Vec<Site>,
    pub units: Vec<Unit>,
}

/// 解析したテキスト `text` の `start..end` の、空白とコメントを除いたトークンの範囲(バイト)。
fn token_spans(text: &str, start: u32, end: u32) -> Vec<(usize, usize)> {
    let mut lexer = Lexer::new_at(text, start as usize);
    let mut out = Vec::new();
    loop {
        let token = lexer.next_token();
        if token.kind == TokenKind::Eof || token.span.start >= end {
            break;
        }
        if matches!(
            token.kind,
            TokenKind::LineComment
                | TokenKind::HashComment
                | TokenKind::BlockComment
                | TokenKind::DocComment
        ) {
            continue;
        }
        out.push((token.span.start as usize, token.span.end.min(end) as usize));
    }
    out
}

/// `text` の `start..end` の、空白とコメントを除いたトークンのテキスト。
fn tokens(text: &str, start: u32, end: u32) -> Vec<&str> {
    token_spans(text, start, end)
        .into_iter()
        .map(|(from, to)| &text[from..to])
        .collect()
}

/// 元のソース `source` の `start..end` の、空白とコメントを除いたトークンのハッシュ。トークンの区切りは解析した
/// テキスト `text` で決め、中身は元のバイトで比べる(UTF-8 として正しくないバイトの違いも、別のハッシュになる)。
fn hash_of(source: &[u8], text: &str, start: u32, end: u32) -> String {
    let mut joined = Vec::new();
    for (index, (from, to)) in token_spans(text, start, end).into_iter().enumerate() {
        if index > 0 {
            joined.push(0x1f);
        }
        joined.extend_from_slice(&source[from..to]);
    }
    hex(xxh64(&joined))
}

/// 空白の並び(改行を含む)を空白1つにまとめる。
fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 出力のための式のテキスト。200 バイトを超えたら、演算子とその両側それぞれ 80 バイトまでを残す。
fn shorten(left: &str, operator: &str, right: &str) -> String {
    const LIMIT: usize = 200;
    const SIDE: usize = 80;
    let whole = format!("{left} {operator} {right}");
    if whole.len() <= LIMIT {
        return whole;
    }
    let left = if left.len() > SIDE {
        let mut cut = left.len() - SIDE;
        while !left.is_char_boundary(cut) {
            cut += 1;
        }
        format!("…{}", &left[cut..])
    } else {
        left.to_owned()
    };
    let right = if right.len() > SIDE {
        let mut cut = SIDE;
        while !right.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}…", &right[..cut])
    } else {
        right.to_owned()
    };
    format!("{left} {operator} {right}")
}

pub(crate) fn build(source: &[u8], path: &str, found: &Found) -> Mutations {
    // 範囲は、解析したテキスト(UTF-8 として正しくないバイトを同じ長さの文字にしたもの)での位置
    let text = crate::instrument::parsable(source);
    let newlines: Vec<usize> = source
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(at, _)| at)
        .collect();
    // 改行の位置を二分探索して数える(関数ごとにファイルの先頭から数えると、ファイルの大きさの2乗の時間がかかる)
    let lines = |offset: u32| -> u32 {
        let end = (offset as usize).min(source.len());
        newlines.partition_point(|&at| at < end) as u32 + 1
    };
    let functions = found
        .units
        .iter()
        .map(|unit| Function {
            name: unit.name.clone(),
            start_line: lines(unit.start),
            end_line: lines(unit.end.saturating_sub(1).max(unit.start)),
            hash: hash_of(source, &text, unit.start, unit.end),
        })
        .collect();
    let mut mutants = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for site in &found.sites {
        let Some((kind, replaced)) = replacements(site.op) else {
            continue;
        };
        let operator = tokens(&text, site.left.1, site.right.0)
            .into_iter()
            .find(|t| !t.trim().is_empty() && *t != ")")
            .unwrap_or_default()
            .to_owned();
        let code = hash_of(source, &text, site.expr.0, site.expr.1);
        let function = &found.units[site.unit].name;
        let left = squeeze(&text[site.left.0 as usize..site.left.1 as usize]);
        let right = squeeze(&text[site.right.0 as usize..site.right.1 as usize]);
        for replacement in replaced.iter() {
            let base = format!(
                "{path}{SEPARATOR}{function}{SEPARATOR}{operator}>{replacement}{SEPARATOR}{code}"
            );
            let ordinal = {
                let count = seen.entry(base.clone()).or_insert(0);
                *count += 1;
                *count
            };
            mutants.push(Mutant {
                id: format!("{base}{SEPARATOR}{ordinal}"),
                kind,
                operator: operator.clone(),
                replacement_operator: (*replacement).to_owned(),
                line: site.line,
                function: function.clone(),
                unit: site.unit,
                original: shorten(&left, &operator, &right),
                replacement: shorten(&left, replacement, &right),
            });
        }
    }
    Mutations { mutants, functions }
}

/// `ptest mutate` の引数のパスが、存在して `sources` の中にあるか。無いものは、絞り込みの誤り。
pub fn check_paths(
    root: &std::path::Path,
    config: &crate::config::Config,
    paths: &[std::path::PathBuf],
) -> Result<(), Vec<crate::problem::Problem>> {
    use crate::problem::{Problem, ProblemKind, path_text};
    let sources: Vec<std::path::PathBuf> = config
        .sources
        .iter()
        .filter_map(|source| std::fs::canonicalize(root.join(source)).ok())
        .collect();
    let problems: Vec<Problem> = paths
        .iter()
        .filter_map(|path| {
            let message = match std::fs::canonicalize(root.join(path)) {
                Err(_) => format!(
                    "パス {} が存在しません。sources の中のファイルかディレクトリを指定してください。",
                    path_text(path)
                ),
                Ok(real) if !sources.iter().any(|source| real.starts_with(source)) => format!(
                    "パス {} は sources の外にあります。sources の中のファイルかディレクトリを指定してください。",
                    path_text(path)
                ),
                Ok(_) => return None,
            };
            Some(Problem::new(ProblemKind::Filter, message, Vec::new()))
        })
        .collect();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// 対象に選んだ mutant 1件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chosen {
    /// 計装の対象のファイル([`crate::coverage::CoveragePlan::targets`] の番号)。
    pub target: usize,
    /// そのファイルの [`Mutations::mutants`] の番号。
    pub mutant: usize,
    /// mutant の番号(切り替えで有効にする値)。
    pub number: u64,
}

/// 対象の mutant を選ぶ。`left_out` のファイル(php が構文を受け付けず、計装の対象から外したもの)の
/// mutant は、無いものとして扱う。`paths`(プロジェクトのルートからの相対パス)と `ids` を全て満たす mutant
/// を選ぶ。`ids` に、今のソースに無い mutant があれば、絞り込みの誤り。
pub fn select(
    root: &std::path::Path,
    targets: &[crate::coverage::Target],
    left_out: &[usize],
    paths: &[std::path::PathBuf],
    ids: &[String],
) -> Result<Vec<Chosen>, crate::problem::Problem> {
    use crate::problem::{Problem, ProblemKind};
    let paths: Vec<std::path::PathBuf> = paths
        .iter()
        .filter_map(|path| std::fs::canonicalize(root.join(path)).ok())
        .collect();
    let mut chosen = Vec::new();
    let mut known = std::collections::HashSet::new();
    for (index, target) in targets.iter().enumerate() {
        if left_out.contains(&index) {
            continue;
        }
        let Some((mutations, first)) = &target.mutations else {
            continue;
        };
        let in_paths = paths.is_empty() || paths.iter().any(|p| target.real.starts_with(p));
        for (position, mutant) in mutations.mutants.iter().enumerate() {
            known.insert(mutant.id.as_str());
            if in_paths && (ids.is_empty() || ids.contains(&mutant.id)) {
                chosen.push(Chosen {
                    target: index,
                    mutant: position,
                    number: first + position as u64,
                });
            }
        }
    }
    let missing: Vec<&String> = ids
        .iter()
        .filter(|id| !known.contains(id.as_str()))
        .collect();
    if let Some(id) = missing.first() {
        return Err(Problem::new(
            ProblemKind::Filter,
            format!(
                "mutant {id} は今のソースにありません。ptest mutate --format jsonl が出した id を指定してください。"
            ),
            Vec::new(),
        ));
    }
    Ok(chosen)
}
