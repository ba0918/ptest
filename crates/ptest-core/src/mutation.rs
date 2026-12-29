//! mutation のための、ソース1つの mutant と関数の一覧。PHP は実行しない。
//!
//! mutant を作る演算子と mutant の行は、通過記録の計装([`crate::instrument`])と同じ歩き方で決める。

use std::borrow::Cow;

use php_ast::ast::BinaryOp;
use php_lexer::{Lexer, TokenKind};

use crate::coverage::Fingerprint;
use crate::instrument::{InstrumentError, with_instrumenter};
use crate::php_version::SyntaxVersion;
use crate::xxh64::{hex, xxh64};

/// mutant の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutantKind {
    Arithmetic,
    Comparison,
    /// [条件の mutant](../../../docs/spec/mutation.md#条件の-mutant): `&&`、`||`、`and`、`or` の被演算子(条件)の値を、
    /// 評価したうえで `true` か `false` にする。
    Condition,
}

impl MutantKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MutantKind::Arithmetic => "arithmetic",
            MutantKind::Comparison => "comparison",
            MutantKind::Condition => "condition",
        }
    }
}

/// 置き換えの表の1行: 元の演算子の種類と、置き換え後の演算子(書く順)。表に無い演算子なら `None`。
pub(crate) fn replacements(op: BinaryOp) -> Option<(MutantKind, &'static [BinaryOp])> {
    use BinaryOp::*;
    use MutantKind::{Arithmetic, Comparison};
    Some(match op {
        Add => (Arithmetic, &[Sub]),
        Sub => (Arithmetic, &[Add]),
        Mul => (Arithmetic, &[Div]),
        Div => (Arithmetic, &[Mul]),
        Mod => (Arithmetic, &[Mul]),
        Pow => (Arithmetic, &[Mul]),
        Equal => (Comparison, &[NotEqual]),
        NotEqual => (Comparison, &[Equal]),
        Identical => (Comparison, &[NotIdentical]),
        NotIdentical => (Comparison, &[Identical]),
        Less => (Comparison, &[LessOrEqual, GreaterOrEqual]),
        LessOrEqual => (Comparison, &[Less, Greater]),
        Greater => (Comparison, &[GreaterOrEqual, LessOrEqual]),
        GreaterOrEqual => (Comparison, &[Greater, Less]),
        _ => return None,
    })
}

/// 置き換え後の演算子の書き方。
fn symbol(op: BinaryOp) -> &'static str {
    use BinaryOp::*;
    match op {
        Add => "+",
        Sub => "-",
        Mul => "*",
        Div => "/",
        Equal => "==",
        NotEqual => "!=",
        Identical => "===",
        NotIdentical => "!==",
        Less => "<",
        LessOrEqual => "<=",
        Greater => ">",
        GreaterOrEqual => ">=",
        _ => unreachable!("operator missing from replacement table: {op:?}"),
    }
}

/// 二項演算子の、左と右の結合の強さ(大きいほど強い)。php の演算子の優先順位を、php-rs-parser の表と同じ値で
/// 表す。右の被演算子を読む途中で、左の強さがその演算子の右の強さ以上の演算子が来れば、右の被演算子に取り込む。
fn binding(op: BinaryOp) -> (u8, u8) {
    use BinaryOp::*;
    match op {
        LogicalOr => (1, 2),
        LogicalXor => (3, 4),
        LogicalAnd => (5, 6),
        BooleanOr => (15, 16),
        BooleanAnd => (17, 18),
        BitwiseOr => (19, 20),
        BitwiseXor => (21, 22),
        BitwiseAnd => (23, 24),
        Equal | NotEqual | Identical | NotIdentical | Spaceship => (25, 26),
        Less | Greater | LessOrEqual | GreaterOrEqual => (27, 28),
        Pipe => (29, 30),
        Concat => (31, 32),
        ShiftLeft | ShiftRight => (33, 34),
        Add | Sub => (35, 36),
        Mul | Div | Mod => (37, 38),
        Instanceof => (45, 61),
        Pow => (60, 59),
        // 知らない演算子は、一番弱いものとして扱い、被演算子にあれば括弧で包む
        _ => (0, 0),
    }
}

fn operand_text(text: &str, wrap: bool) -> Cow<'_, str> {
    if wrap {
        Cow::Owned(format!("({text})"))
    } else {
        Cow::Borrowed(text)
    }
}

/// 置き換え後の演算子 `replacement` の被演算子が、括弧で包まなければ隣の演算子に取られるか。
fn taken(top: Option<BinaryOp>, replacement: BinaryOp, left: bool) -> bool {
    let (to_left, to_right) = binding(replacement);
    top.is_some_and(|op| {
        let (op_left, op_right) = binding(op);
        if left {
            op_right <= to_left
        } else {
            op_left < to_right
        }
    })
}

/// mutant 1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutant {
    /// mutant の ID。ファイルのパスで始まり、[`path_of_id`] でそのパスを取り出せる。
    pub id: String,
    pub kind: MutantKind,
    /// 元の演算子(ソースに書かれたとおり)。条件の mutant では、条件のソース(書かれたとおり)。
    pub operator: String,
    /// 置き換え後の演算子。条件の mutant では `true` か `false`。
    pub replacement_operator: String,
    /// その演算子を含む、通過記録のある一番内側の文の開始行。
    pub line: u32,
    /// 元のコード(二項演算子の式か条件)が始まる行。文の途中の行にもなる。
    pub code_line: u32,
    /// その演算子を含む関数かメソッドの名前。
    pub function: String,
    /// その演算子を含む関数かメソッドの宣言([`Mutations::functions`] の番号)。同じ名前の宣言が
    /// 複数あっても、それぞれ別のものを指す。
    pub unit: usize,
    /// 出力の `original`: 二項演算子の式のソース。条件の mutant では、条件のソース。
    pub original: String,
    /// 出力の `replacement`: 演算子だけを置き換えた式。条件の mutant では `true` か `false`。
    pub replacement: String,
    /// ソースの中で、`original` を `replacement` にするために書き換える場所。
    pub place: Place,
}

/// mutant の、ソースの中の場所(バイトの位置)。出力で、元の行を置き換え後の行にするために使う。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// 元の演算子の範囲。条件の mutant では、条件の範囲。
    pub operator: (u32, u32),
    /// 置き換え後に括弧で包む被演算子の範囲(左、右の順。包むものだけ)。
    pub wrapped: Vec<(u32, u32)>,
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

impl Mutations {
    /// 関数ごとの、同じ名前の宣言の中での順番(0 から)。
    pub fn ordinals(&self) -> Vec<usize> {
        let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        self.functions
            .iter()
            .map(|function| {
                let count = seen.entry(&function.name).or_insert(0);
                *count += 1;
                *count - 1
            })
            .collect()
    }
}

/// `source`(プロジェクトのルートからの相対パス `path` のファイル)の mutant と関数の一覧。`conditions` なら、
/// 条件の mutant も作る。解析は、深い入れ子でもスタックが尽きないように、専用のスレッドで行う。
pub fn mutations(
    source: &[u8],
    syntax: SyntaxVersion,
    path: &str,
    conditions: bool,
) -> Result<Mutations, InstrumentError> {
    with_instrumenter(|instrumenter| instrumenter.mutations(source, syntax, path, conditions))
        .map_err(|error| InstrumentError::Thread(error.to_string()))?
        .map_err(InstrumentError::Syntax)
}

/// `files`(出力に使う形のパスと実体のパス)ごとに、読んだ内容(読めなければ `None`)と、今の mutant と関数の一覧を
/// `work` に渡した結果(読めないか解析できなければ `None`)。`threads` 個までのスレッドで分け合う。一覧は大きいので、
/// 全てのファイルの分を同時にメモリに置かないように、スレッドの中で `work` に渡して手放す。
pub fn over_mutations<R: Send>(
    files: &[(&std::path::Path, &std::path::Path)],
    syntax: SyntaxVersion,
    conditions: bool,
    threads: std::num::NonZeroUsize,
    work: impl Fn(usize, &Mutations) -> R + Sync,
) -> std::io::Result<Vec<(Option<Fingerprint>, Option<R>)>> {
    crate::coverage::on_threads(threads, files.len(), |instrumenter, index| {
        let (path, real) = files[index];
        let Ok(source) = std::fs::read(real) else {
            return (None, None);
        };
        let found = instrumenter
            .mutations(&source, syntax, &path.to_string_lossy(), conditions)
            .ok()
            .map(|found| work(index, &found));
        (Some(Fingerprint::of(&source)), found)
    })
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

/// 歩いて見つけた、mutant を作る場所1つ。
#[derive(Debug, Clone)]
pub(crate) enum Site {
    Operator(OperatorSite),
    Condition(ConditionSite),
}

/// mutant を作る条件([`MutantKind::Condition`])1つ。
#[derive(Debug, Clone)]
pub(crate) struct ConditionSite {
    pub line: u32,
    /// 含む関数([`Unit`] の番号)。
    pub unit: usize,
    /// 条件の範囲(バイト)。
    pub span: (u32, u32),
    /// 置き換える値(mutant の順)。リテラルの `true` と `false` には、もう一方の値だけ。
    pub values: &'static [bool],
}

/// 歩いて見つけた、mutant を作る二項演算子1つ。
#[derive(Debug, Clone)]
pub(crate) struct OperatorSite {
    pub op: BinaryOp,
    pub line: u32,
    /// 含む関数([`Unit`] の番号)。
    pub unit: usize,
    /// 式全体、左、右の範囲(バイト)。
    pub expr: (u32, u32),
    pub left: (u32, u32),
    pub right: (u32, u32),
    /// 左と右の被演算子が、括弧の無い二項演算子の式なら、その一番外側の演算子。被演算子の外側の二項演算子
    /// だけを見れば足りる: 内側の二項演算子は外側より強く結び付き、二項演算子でない式(代入、三項演算子、
    /// `!`、キャストなど)は、元の演算子と置き換え後の演算子の強さの間に結合の強さを持たないので、置き換えで
    /// 取られ方が変わらない。
    pub left_top: Option<BinaryOp>,
    pub right_top: Option<BinaryOp>,
}

/// 歩いて見つけた関数1つ。
#[derive(Debug, Clone)]
pub(crate) struct Unit {
    pub name: String,
    pub start: u32,
    pub end: u32,
    /// 本体の範囲(波括弧を含む)。本体の無い関数(interface や abstract のメソッド)とアロー関数では `None`。
    pub body: Option<(u32, u32)>,
}

/// 歩いた結果。
#[derive(Debug, Clone, Default)]
pub(crate) struct Found {
    pub sites: Vec<Site>,
    pub units: Vec<Unit>,
}

/// 解析したテキスト `text` の `start..end` の、空白とコメントを除いたトークンの範囲(バイト)。
fn token_spans(text: &str, start: u32, end: u32) -> impl Iterator<Item = (usize, usize)> {
    let mut lexer = Lexer::new_at(text, start as usize);
    std::iter::from_fn(move || {
        loop {
            let token = lexer.next_token();
            if token.kind == TokenKind::Eof || token.span.start >= end {
                return None;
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
            return Some((token.span.start as usize, token.span.end.min(end) as usize));
        }
    })
}

/// 元のソース `source` の `start..end` の、空白とコメントを除いたトークンのハッシュ。トークンの区切りは解析した
/// テキスト `text` で決め、中身は元のバイトで比べる(UTF-8 として正しくないバイトの違いも、別のハッシュになる)。
fn hash_of(source: &[u8], text: &str, start: u32, end: u32) -> String {
    let mut joined = Vec::new();
    for (index, (from, to)) in token_spans(text, start, end).enumerate() {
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

/// 出力のための条件のテキスト。200 バイトを超えたら、初めの 200 バイトまでを残す。
fn shorten_condition(text: &str) -> String {
    const LIMIT: usize = 200;
    if text.len() <= LIMIT {
        return text.to_owned();
    }
    let mut cut = LIMIT;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &text[..cut])
}

/// 出力のための式のテキスト。200 バイトを超えたら、演算子とその両側それぞれ 80 バイトまでを残す。
fn shorten(left: &str, operator: &str, right: &str) -> String {
    const LIMIT: usize = 200;
    const SIDE: usize = 80;
    if left.len() + operator.len() + right.len() + 2 <= LIMIT {
        return format!("{left} {operator} {right}");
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
    let mut push = |base: String, mutant: Mutant| {
        let count = seen.entry(base.clone()).or_insert(0);
        *count += 1;
        mutants.push(Mutant {
            id: format!("{base}{SEPARATOR}{count}"),
            ..mutant
        });
    };
    for site in &found.sites {
        let site = match site {
            Site::Operator(site) => site,
            Site::Condition(site) => {
                let function = &found.units[site.unit].name;
                let code = hash_of(source, &text, site.span.0, site.span.1);
                let written = &text[site.span.0 as usize..site.span.1 as usize];
                for &value in site.values {
                    let replacement = if value { "true" } else { "false" };
                    let base = format!(
                        "{path}{SEPARATOR}{function}{SEPARATOR}condition>{replacement}{SEPARATOR}{code}"
                    );
                    push(
                        base,
                        Mutant {
                            id: String::new(),
                            kind: MutantKind::Condition,
                            operator: written.to_owned(),
                            replacement_operator: replacement.to_owned(),
                            line: site.line,
                            code_line: lines(site.span.0),
                            function: function.clone(),
                            unit: site.unit,
                            original: shorten_condition(&squeeze(written)),
                            replacement: replacement.to_owned(),
                            place: Place {
                                operator: site.span,
                                wrapped: Vec::new(),
                            },
                        },
                    );
                }
                continue;
            }
        };
        let Some((kind, replaced)) = replacements(site.op) else {
            continue;
        };
        let operator_span = token_spans(&text, site.left.1, site.right.0)
            .find(|&(from, to)| !text[from..to].trim().is_empty() && &text[from..to] != ")")
            .unwrap_or((site.left.1 as usize, site.left.1 as usize));
        let operator = text[operator_span.0..operator_span.1].to_owned();
        let code = hash_of(source, &text, site.expr.0, site.expr.1);
        let function = &found.units[site.unit].name;
        let left = squeeze(&text[site.left.0 as usize..site.left.1 as usize]);
        let right = squeeze(&text[site.right.0 as usize..site.right.1 as usize]);
        for &replacement_op in replaced.iter() {
            let replacement = symbol(replacement_op);
            let wrap_left = taken(site.left_top, replacement_op, true);
            let wrap_right = taken(site.right_top, replacement_op, false);
            let base = format!(
                "{path}{SEPARATOR}{function}{SEPARATOR}{operator}>{replacement}{SEPARATOR}{code}"
            );
            push(
                base,
                Mutant {
                    id: String::new(),
                    kind,
                    operator: operator.clone(),
                    replacement_operator: replacement.to_owned(),
                    line: site.line,
                    code_line: lines(site.expr.0),
                    function: function.clone(),
                    unit: site.unit,
                    original: shorten(&left, &operator, &right),
                    replacement: shorten(
                        &operand_text(&left, wrap_left),
                        replacement,
                        &operand_text(&right, wrap_right),
                    ),
                    place: Place {
                        operator: (operator_span.0 as u32, operator_span.1 as u32),
                        wrapped: [
                            wrap_left.then_some(site.left),
                            wrap_right.then_some(site.right),
                        ]
                        .into_iter()
                        .flatten()
                        .collect(),
                    },
                },
            );
        }
    }
    Mutations { mutants, functions }
}

/// `ptest mutate` の引数のパスが、存在して `sources` の中にあるか。無いものと、`sources_exclude` で除外した
/// ファイルだけを指すものは、絞り込みの誤り。
pub fn check_paths(
    root: &std::path::Path,
    config: &crate::config::Config,
    paths: &[std::path::PathBuf],
) -> Result<(), Vec<crate::problem::Problem>> {
    use crate::discovery::sources::SourceTree;
    use crate::problem::{Problem, ProblemKind, path_text};
    let sources: Vec<std::path::PathBuf> = config
        .sources
        .iter()
        .filter_map(|source| std::fs::canonicalize(root.join(source)).ok())
        .collect();
    // 除外の設定が無ければ、`sources` のファイルを探さない
    let tree = (!config.sources_exclude.is_empty() && !paths.is_empty())
        .then(|| SourceTree::find(root, config.source_dirs()));
    let outside = |real: &std::path::Path| {
        !sources.iter().any(|source| real.starts_with(source))
            || tree
                .as_ref()
                .is_some_and(|tree| tree.names_only_excluded(real))
    };
    let problems: Vec<Problem> = paths
        .iter()
        .filter_map(|path| {
            let message = match std::fs::canonicalize(root.join(path)) {
                Err(_) => format!(
                    "Path {} does not exist. Specify a file or directory under sources.",
                    path_text(path)
                ),
                Ok(real) if outside(&real) => format!(
                    "Path {} is outside sources. Specify a file or directory under sources.",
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
    plan: &crate::coverage::CoveragePlan,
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
    let mut requested: std::collections::HashMap<&str, bool> =
        ids.iter().map(|id| (id.as_str(), false)).collect();
    let excluded: std::collections::HashSet<_> = left_out.iter().copied().collect();
    for (index, target) in plan.targets.iter().enumerate() {
        if excluded.contains(&index) {
            continue;
        }
        let Some((mutations, first)) = &target.mutations else {
            continue;
        };
        let in_paths =
            paths.is_empty() || paths.iter().any(|p| plan.is_selected_by(&target.real, p));
        for (position, mutant) in mutations.mutants.iter().enumerate() {
            // パスの範囲外でも、存在する ID は絞り込みの誤りにしない。
            if !ids.is_empty() {
                let Some(found) = requested.get_mut(mutant.id.as_str()) else {
                    continue;
                };
                *found = true;
            }
            if in_paths {
                chosen.push(Chosen {
                    target: index,
                    mutant: position,
                    number: first + position as u64,
                });
            }
        }
    }
    if let Some(id) = ids.iter().find(|id| !requested[id.as_str()]) {
        return Err(Problem::new(
            ProblemKind::Filter,
            format!(
                "Mutant {id} does not exist in the current source. Use an id from ptest mutate --format jsonl."
            ),
            Vec::new(),
        ));
    }
    Ok(chosen)
}
