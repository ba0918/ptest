//! PHP ソースの計装。
//!
//! php-rs-parser の AST からバイトオフセットを取り、元のソースのテキストに次を埋め込む。
//!
//! - 通過記録: 関数・メソッド・クロージャの本体にある実行可能な文の直前に
//!   `\PtestRt::$c[ID]=true;` を置く。ID は (ファイル, 文の開始行) ごとに割り当てる。
//!   波括弧の無い制御構文の本体は `{ ... }` で囲んでから置く。改行は足さないので、行番号は変わらない。
//! - mutant の切り替え: 算術・比較・論理の二項演算子を
//!   `(\PtestRt::$m === ID ? ((L) 置換後 (R)) : ((L) 元 (R)))` に置き換える。
//!   定数式(引数の既定値、プロパティの既定値、クラス定数、enum の case、属性)の中には作らない。
//!   mutant の行は、その mutant を含む文の開始行とする。

use php_ast::ast::*;
use php_ast::visitor::{
    walk_attribute, walk_class_member, walk_enum_member, walk_expr, walk_param, walk_property_hook,
    walk_stmt, Visitor,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::ops::ControlFlow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Cover,
    Mutate,
    Both,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "cover" => Some(Mode::Cover),
            "mutate" => Some(Mode::Mutate),
            "both" => Some(Mode::Both),
            _ => None,
        }
    }
    fn cover(self) -> bool {
        matches!(self, Mode::Cover | Mode::Both)
    }
    fn mutate(self) -> bool {
        matches!(self, Mode::Mutate | Mode::Both)
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Probe {
    pub id: u32,
    pub file: String,
    pub line: u32,
}

#[derive(Serialize, Clone, Debug)]
pub struct Mutant {
    pub id: u32,
    pub file: String,
    pub line: u32,
    pub from: &'static str,
    pub to: &'static str,
}

/// ファイルをまたいで ID を振るための状態。
#[derive(Default)]
pub struct Ids {
    pub probes: Vec<Probe>,
    pub mutants: Vec<Mutant>,
}

/// 1ファイルの計装結果。
pub struct FileResult {
    pub parse_errors: Vec<String>,
    /// パースに失敗したときは None(呼び出し側が元のソースをそのまま使うかを決める)。
    pub output: Option<String>,
    /// 通過記録の無い行にある mutant の ID(通過記録と mutant の両方を入れたときの確認用)。
    pub mutants_without_probe: Vec<u32>,
}

/// 置き換えの表。演算子1つにつき置換後の演算子を並べる。
fn replacements(op: BinaryOp) -> Option<(&'static str, &'static [&'static str])> {
    use BinaryOp::*;
    Some(match op {
        Add => ("+", &["-"]),
        Sub => ("-", &["+"]),
        Mul => ("*", &["/"]),
        Div => ("/", &["*"]),
        Mod => ("%", &["*"]),
        Pow => ("**", &["*"]),
        Equal => ("==", &["!="]),
        NotEqual => ("!=", &["=="]),
        Identical => ("===", &["!=="]),
        NotIdentical => ("!==", &["==="]),
        Less => ("<", &["<=", ">="]),
        LessOrEqual => ("<=", &["<", ">"]),
        Greater => (">", &[">=", "<="]),
        GreaterOrEqual => (">=", &[">", "<"]),
        BooleanAnd => ("&&", &["||"]),
        BooleanOr => ("||", &["&&"]),
        LogicalAnd => ("and", &["or"]),
        LogicalOr => ("or", &["and"]),
        _ => return None,
    })
}

enum EditKind {
    Insert(String),
    Binary {
        l: (u32, u32),
        r: (u32, u32),
        op: &'static str,
        mutants: Vec<(u32, &'static str)>,
    },
}

struct Edit {
    start: u32,
    end: u32,
    seq: usize,
    kind: EditKind,
}

struct Walker<'s, 'i> {
    src: &'s str,
    file: &'s str,
    mode: Mode,
    ids: &'i mut Ids,
    line_starts: Vec<u32>,
    probe_ids: BTreeMap<u32, u32>,
    edits: Vec<Edit>,
    /// 実行時のコードの中にいるか(関数・メソッド・クロージャの本体)。
    in_body: bool,
    /// 囲んでいる文の開始行。
    line_stack: Vec<u32>,
    /// 波括弧で囲む必要がある本体の文(開始, 終了)。
    wrap: HashSet<(u32, u32)>,
    mutant_lines: Vec<(u32, u32)>,
}

impl<'s, 'i> Walker<'s, 'i> {
    fn line_of(&self, off: u32) -> u32 {
        match self.line_starts.binary_search(&off) {
            Ok(i) => i as u32 + 1,
            Err(i) => i as u32,
        }
    }

    fn push(&mut self, start: u32, end: u32, kind: EditKind) {
        let seq = self.edits.len();
        self.edits.push(Edit { start, end, seq, kind });
    }

    fn probe_id(&mut self, line: u32) -> u32 {
        if let Some(id) = self.probe_ids.get(&line) {
            return *id;
        }
        let id = self.ids.probes.len() as u32 + 1;
        self.ids.probes.push(Probe { id, file: self.file.to_string(), line });
        self.probe_ids.insert(line, id);
        id
    }

    fn with_body<F: FnOnce(&mut Self) -> ControlFlow<()>>(&mut self, in_body: bool, f: F) -> ControlFlow<()> {
        let saved = self.in_body;
        self.in_body = in_body;
        let r = f(self);
        self.in_body = saved;
        r
    }

    fn mark_wrap(&mut self, s: &Stmt) {
        if !matches!(s.kind, StmtKind::Block(_)) {
            self.wrap.insert((s.span.start, s.span.end));
        }
    }
}

fn executable(kind: &StmtKind) -> bool {
    !matches!(
        kind,
        StmtKind::Function(_)
            | StmtKind::Class(_)
            | StmtKind::Interface(_)
            | StmtKind::Trait(_)
            | StmtKind::Enum(_)
            | StmtKind::Namespace(_)
            | StmtKind::Use(_)
            | StmtKind::Const(_)
            | StmtKind::Declare(_)
            | StmtKind::Block(_)
            | StmtKind::Nop
            | StmtKind::InlineHtml(_)
            | StmtKind::HaltCompiler(_)
            | StmtKind::Label(_)
            | StmtKind::Error
    )
}

impl<'a, 's, 'i> Visitor<'a, 's> for Walker<'s, 'i> {
    type Break = ();

    fn visit_stmt(&mut self, s: &Stmt<'a, 's>) -> ControlFlow<()> {
        let wrapped = self.mode.cover() && self.in_body && self.wrap.contains(&(s.span.start, s.span.end));
        if wrapped {
            self.push(s.span.start, s.span.start, EditKind::Insert("{ ".into()));
        }
        if self.mode.cover() && self.in_body && executable(&s.kind) {
            let line = self.line_of(s.span.start);
            let id = self.probe_id(line);
            self.push(s.span.start, s.span.start, EditKind::Insert(format!("\\PtestRt::$c[{id}]=true; ")));
        }
        match &s.kind {
            StmtKind::If(i) => {
                self.mark_wrap(i.then_branch);
                for b in i.elseif_branches.iter() {
                    self.mark_wrap(&b.body);
                }
                if let Some(e) = i.else_branch {
                    self.mark_wrap(e);
                }
            }
            StmtKind::While(w) => self.mark_wrap(w.body),
            StmtKind::For(f) => self.mark_wrap(f.body),
            StmtKind::Foreach(f) => self.mark_wrap(f.body),
            StmtKind::DoWhile(d) => self.mark_wrap(d.body),
            _ => {}
        }
        self.line_stack.push(self.line_of(s.span.start));
        let r = if let StmtKind::Function(_) = s.kind {
            self.with_body(true, |w| walk_stmt(w, s))
        } else {
            walk_stmt(self, s)
        };
        self.line_stack.pop();
        if wrapped {
            self.push(s.span.end, s.span.end, EditKind::Insert(" }".into()));
        }
        r
    }

    fn visit_class_member(&mut self, m: &ClassMember<'a, 's>) -> ControlFlow<()> {
        let body = matches!(m.kind, ClassMemberKind::Method(_));
        self.with_body(body, |w| walk_class_member(w, m))
    }

    fn visit_enum_member(&mut self, m: &EnumMember<'a, 's>) -> ControlFlow<()> {
        let body = matches!(m.kind, EnumMemberKind::Method(_));
        self.with_body(body, |w| walk_enum_member(w, m))
    }

    fn visit_property_hook(&mut self, h: &PropertyHook<'a, 's>) -> ControlFlow<()> {
        self.with_body(true, |w| walk_property_hook(w, h))
    }

    fn visit_param(&mut self, p: &Param<'a, 's>) -> ControlFlow<()> {
        self.with_body(false, |w| walk_param(w, p))
    }

    fn visit_attribute(&mut self, a: &Attribute<'a, 's>) -> ControlFlow<()> {
        self.with_body(false, |w| walk_attribute(w, a))
    }

    fn visit_expr(&mut self, e: &Expr<'a, 's>) -> ControlFlow<()> {
        match &e.kind {
            ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => {
                return self.with_body(true, |w| walk_expr(w, e));
            }
            ExprKind::Binary(b) if self.mode.mutate() && self.in_body => {
                if let Some((from, tos)) = replacements(b.op) {
                    let line = *self.line_stack.last().unwrap_or(&self.line_of(e.span.start));
                    let mut ms = Vec::new();
                    for to in tos {
                        let id = self.ids.mutants.len() as u32 + 1;
                        self.ids.mutants.push(Mutant { id, file: self.file.to_string(), line, from, to });
                        self.mutant_lines.push((id, line));
                        ms.push((id, *to));
                    }
                    self.push(
                        e.span.start,
                        e.span.end,
                        EditKind::Binary {
                            l: (b.left.span.start, b.left.span.end),
                            r: (b.right.span.start, b.right.span.end),
                            op: from,
                            mutants: ms,
                        },
                    );
                }
            }
            _ => {}
        }
        walk_expr(self, e)
    }
}

/// 編集を適用して、範囲 [s, e) のテキストを作る。
fn render(src: &str, edits: &[Edit], s: u32, e: u32) -> String {
    let mut out = String::new();
    let mut cursor = s;
    let first = edits.partition_point(|x| x.start < s);
    let mut i = first;
    while i < edits.len() {
        let ed = &edits[i];
        if ed.start >= e {
            break;
        }
        if ed.start < cursor || ed.end > e {
            i += 1;
            continue;
        }
        out.push_str(&src[cursor as usize..ed.start as usize]);
        match &ed.kind {
            EditKind::Insert(t) => {
                out.push_str(t);
                cursor = ed.start;
            }
            EditKind::Binary { l, r, op, mutants } => {
                let lt = render(src, edits, l.0, l.1);
                let rt = render(src, edits, r.0, r.1);
                let mut acc = format!("(({lt}) {op} ({rt}))");
                for (id, to) in mutants.iter().rev() {
                    acc = format!("(\\PtestRt::$m === {id} ? (({lt}) {to} ({rt})) : {acc})");
                }
                // 演算子の前後の改行は作り直しで消えるので、足りない分を後ろに足して以降の行番号を保つ。
                let orig_nl = src[ed.start as usize..ed.end as usize].matches('\n').count();
                let new_nl = acc.matches('\n').count();
                out.push_str(&acc);
                for _ in new_nl..orig_nl {
                    out.push('\n');
                }
                cursor = ed.end;
            }
        }
        i += 1;
    }
    out.push_str(&src[cursor as usize..e as usize]);
    out
}

/// 1ファイルを計装する。`file` は記録に使う相対パス。
pub fn instrument_file(src: &str, file: &str, mode: Mode, ids: &mut Ids) -> FileResult {
    let arena = php_rs_parser::bumpalo::Bump::new();
    let opts = php_rs_parser::ParseOptions::default().version(php_rs_parser::PhpVersion::Php85);
    let parsed = php_rs_parser::parse_arena_with(&arena, src, &opts);
    let parse_errors: Vec<String> = parsed.errors.iter().map(|e| e.to_string()).collect();
    if !parse_errors.is_empty() {
        return FileResult { parse_errors, output: None, mutants_without_probe: vec![] };
    }

    let mut line_starts = vec![0u32];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            line_starts.push(i as u32 + 1);
        }
    }
    let mut w = Walker {
        src,
        file,
        mode,
        ids,
        line_starts,
        probe_ids: BTreeMap::new(),
        edits: Vec::new(),
        in_body: false,
        line_stack: Vec::new(),
        wrap: HashSet::new(),
        mutant_lines: Vec::new(),
    };
    let _ = w.visit_program(&parsed.program);

    // 同じ位置では、挿入を置き換えより先に、外側(先に登録したもの)を内側より先に処理する。
    w.edits.sort_by_key(|x| (x.start, matches!(x.kind, EditKind::Binary { .. }) as u8, x.seq));
    let output = render(w.src, &w.edits, 0, src.len() as u32);

    let mutants_without_probe = if mode == Mode::Both {
        w.mutant_lines.iter().filter(|(_, l)| !w.probe_ids.contains_key(l)).map(|(id, _)| *id).collect()
    } else {
        vec![]
    };
    FileResult { parse_errors, output: Some(output), mutants_without_probe }
}
