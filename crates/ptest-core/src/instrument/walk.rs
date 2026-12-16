//! 計装と mutant の一覧作成に共通の構文木の走査。
use super::{Branch, BranchKind, Insertion, ProbeText, WrapKind, parsable};
use std::ops::ControlFlow;

use php_ast::ast::{
    AssignOp, Attribute, BinaryOp, ClassMember, ClassMemberKind, EnumMember, EnumMemberKind, Expr,
    ExprKind, Name, NameKind, Param, PropertyHook, PropertyHookBody, PropertyHookKind, Stmt,
    StmtKind, UnaryPrefixOp, UseKind,
};
use php_ast::visitor::{
    Visitor, walk_attribute, walk_class_member, walk_enum_member, walk_expr, walk_param,
    walk_property_hook, walk_stmt,
};
use php_rs_parser::source_map::SourceMap;

use crate::discovery::collect::{
    MAX_WALK_DEPTH, SyntaxError, line_of, parse, short_open_tag, short_tag_in, too_deep,
    walk_binary_chain,
};
use crate::mutation::{
    ANONYMOUS_LABELS, ConditionSite, Found, OperatorSite, Site, Unit, replacements,
};
use crate::php_version::SyntaxVersion;

#[derive(Default)]
pub(super) struct Plan {
    pub(super) insertions: Vec<(u32, Insertion)>,
    pub(super) recorded: Vec<u32>,
    /// 通過記録を置ける文(同じ行の前の文が記録を持つので置かなかったものを含む)の始まり。歩いた順。
    pub(super) statements: Vec<u32>,
    pub(super) found: Found,
    pub(super) branches: Vec<Branch>,
    pub(super) probes: Vec<Vec<u32>>,
    /// `declare(ticks=...)` か `__halt_compiler()` があるので、何も埋め込まず計装の対象から外すファイルか。
    pub(super) excluded: bool,
}

/// `conditions` なら、条件の mutant も作る。
pub(super) fn analyze(
    source: &[u8],
    syntax: SyntaxVersion,
    switching: Option<u64>,
    branches: bool,
    conditions: bool,
) -> Result<Plan, SyntaxError> {
    let text = parsable(source);
    let arena = php_rs_parser::bumpalo::Bump::new();
    let result = parse(&arena, &text, syntax)?;
    let mut walker = Walker::new(&text, &result.source_map);
    walker.switching = switching;
    walker.conditions = conditions;
    walker.embed = branches && switching.is_none();
    if let ControlFlow::Break(TooDeep { offset }) = walker.statements(&result.program.stmts) {
        return Err(too_deep(line_of(&result.source_map, offset)));
    }
    if let Some(offset) = walker.short_tag {
        return Err(short_open_tag(line_of(&result.source_map, offset)));
    }
    // `__COMPILER_HALT_OFFSET__` は計装済みのソースでの位置になるので、記録を足すと、元のファイルを読む
    // コードが後ろのデータを読み違える。`declare(ticks=...)` の範囲では、記録の文も tick の回数に入る
    let halts = result
        .program
        .stmts
        .iter()
        .any(|stmt| matches!(stmt.kind, StmtKind::HaltCompiler(_)));
    if halts || walker.ticks {
        return Ok(Plan {
            excluded: true,
            ..Plan::default()
        });
    }
    Ok(walker.plan)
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
    /// `declare(ticks=...)` を見たか。
    ticks: bool,
    /// 今の名前空間が、グローバルの名前空間か。
    global_namespace: bool,
    /// 今の名前空間の `use function` の取り込み(小文字の、取り込んだ名前と、先頭の `\` を除いた元の名前)。
    function_imports: Vec<(String, String)>,
    /// php が `assert()` として扱う呼び出しの引数の中にいる深さ。
    in_assert: usize,
    plan: Plan,
    /// 今いる、通過記録のある一番内側の文の開始行。そういう文の中にいなければ `None`。
    statement_line: Option<u32>,
    /// 引数の既定値か属性の引数(定数式)の中にいる深さ。
    constant: usize,
    /// 書き換えない `match`([`Walker::match_bodies`])の値か条件の中にいる深さ。
    untouched: usize,
    /// 今の名前空間の名前(グローバルなら空)。
    namespace: String,
    /// 今いるクラスの名前。名前のある関数の中の無名クラスは `None`(そのメソッドは、外の関数に含める)。
    classes: Vec<Option<String>>,
    /// 今いるプロパティの名前(フックの名前のため)。
    property: Option<String>,
    /// 今いる関数([`Found::units`] の番号)。
    unit: Option<usize>,
    /// 今いる関数が、名前のある関数かメソッドか。
    named: bool,
    /// 名前のある関数の外の、クロージャ、アロー関数、無名クラスの数。
    anonymous: [u32; 3],
    /// mutant の切り替えを埋め込むなら、次の mutant の番号。
    switching: Option<u64>,
    /// 条件の mutant を作るか。
    conditions: bool,
    /// アロー関数の中にいる深さ。
    arrow: usize,
    /// 分岐の記録を埋め込むか。
    embed: bool,
    /// これまでに包んだ式の数。
    wraps: u32,
    /// テキストの中の `yield` の語(大文字と小文字を区別しない)の位置。初めに要るときに数える。
    yields: Option<Vec<u32>>,
}

/// 歩く前の [`Walker`]。
impl<'a> Walker<'a> {
    fn new(text: &'a str, lines: &'a SourceMap) -> Walker<'a> {
        Walker {
            text,
            lines,
            in_body: false,
            covered: None,
            labels: 0,
            depth: 0,
            short_tag: None,
            ticks: false,
            global_namespace: true,
            function_imports: Vec::new(),
            in_assert: 0,
            plan: Plan::default(),
            statement_line: None,
            constant: 0,
            untouched: 0,
            namespace: String::new(),
            classes: Vec::new(),
            property: None,
            unit: None,
            named: false,
            anonymous: [0; 3],
            switching: None,
            conditions: false,
            arrow: 0,
            embed: false,
            wraps: 0,
            yields: None,
        }
    }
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

    /// 分岐を数える所か: 通過記録を置く本体の中で、`assert()` の引数、定数式、アロー関数、書き換えない `match` の
    /// 値か条件の中でない。
    fn counts_branches(&self) -> bool {
        self.in_body
            && self.in_assert == 0
            && self.constant == 0
            && self.arrow == 0
            && self.untouched == 0
    }

    /// 位置 `at` の分岐を数える所なら、分岐を足して、分岐の記録を埋め込むならその番号を返す。`code` は分岐を
    /// 決めるソースの範囲([`Branch::code`])。
    fn branch(&mut self, kind: BranchKind, at: u32, code: (u32, u32)) -> Option<u32> {
        if !self.counts_branches() {
            return None;
        }
        let line_start = self.text[..at as usize].rfind('\n').map_or(0, |n| n + 1);
        let column = self.text[line_start..at as usize].chars().count() as u32 + 1;
        self.plan.branches.push(Branch {
            kind,
            line: self.line(at),
            column,
            at,
            code,
        });
        self.embed.then(|| self.plan.branches.len() as u32 - 1)
    }

    /// 分岐の記録を足し、その番号を返す。`sides` は、記録が書かれたときに進んだと分かる側。
    fn probe(&mut self, sides: Vec<u32>) -> u32 {
        self.plan.probes.push(sides);
        self.plan.probes.len() as u32 - 1
    }

    /// 分岐 `branch` の側 0 と側 1 の記録を、続く2つの番号で足し、側 0 の記録の番号を返す。
    fn probe_pair(&mut self, branch: u32, first: u32) -> u32 {
        let probe = self.probe(vec![branch * 2 + first]);
        self.probe(vec![branch * 2 + 1 - first]);
        probe
    }

    /// 式 `expr` を、分岐の記録 `probe` の呼び出しで包む。
    fn wrap_expr(&mut self, expr: &Expr<'_, '_>, kind: WrapKind, probe: u32) {
        self.wrap_expr_in(expr, kind, probe, probe);
    }

    /// 式 `expr` を、状態の番号が `state` の分岐の記録 `probe` の呼び出しで包む。
    fn wrap_expr_in(&mut self, expr: &Expr<'_, '_>, kind: WrapKind, probe: u32, state: u32) {
        self.wrap_range(expr.span.start, expr.span.end, kind, probe, state);
    }

    /// 文の条件 `condition` を包む。包みの終わりは、条件の後ろの空白とコメントの後ろに置く。php は、引数の無い
    /// `yield` の行を次の字句の行にするので、それを変えない(条件を真偽にする警告の行が変わらない)。
    fn wrap_condition(&mut self, condition: &Expr<'_, '_>, kind: WrapKind, probe: u32, state: u32) {
        let end = self.next_token(condition.span.end);
        self.wrap_range(condition.span.start, end, kind, probe, state);
    }

    /// 位置 `start` から `end` までを、状態の番号が `state` の分岐の記録 `probe` の呼び出しで包む。
    fn wrap_range(&mut self, start: u32, end: u32, kind: WrapKind, probe: u32, state: u32) {
        let end = self.after_bare_yield(end);
        let length = end - start;
        let seq = self.wraps;
        self.wraps += 1;
        self.plan.insertions.push((
            start,
            Insertion::WrapOpen {
                kind,
                probe,
                state,
                length,
                seq,
            },
        ));
        self.plan.insertions.push((
            end,
            Insertion::WrapClose {
                kind,
                probe,
                length,
                seq,
            },
        ));
    }

    /// 真偽で進む先の決まる分岐 `branch` の条件 `condition` を包む。値が真なら側 `truthy` に進む。値は真偽にだけ使う。
    fn truth(&mut self, branch: Option<u32>, condition: &Expr<'_, '_>, truthy: u32) {
        if let Some(branch) = branch {
            let probe = self.probe_pair(branch, truthy);
            let kind = if self.suspends(condition) {
                WrapKind::SuspendingTruth
            } else {
                WrapKind::Truth
            };
            self.wrap_expr(condition, kind, probe);
        }
    }

    /// 文の条件(`if`、`elseif`、`while`、`for` の最後の式、`do`-`while`)`condition` の分岐 `branch` を包む。値が真なら
    /// 側 0 に進む。条件が `yield` を含むなら、条件を真偽にするのは php の文のまま(NAN の警告の行が変わらない)にし、
    /// 状態を `start`(`None` なら条件の初めの [`WrapKind::SuspendingCondition`])で始め、側はその後の文で記録する。
    /// そのときの記録の番号を返す。
    fn condition(
        &mut self,
        branch: Option<u32>,
        condition: &Expr<'_, '_>,
        start: Option<u32>,
    ) -> Option<u32> {
        let branch = branch?;
        let probe = self.probe_pair(branch, 0);
        if !self.suspends(condition) {
            self.wrap_expr(condition, WrapKind::Truth, probe);
            return None;
        }
        match start {
            Some(at) => self.probe_text(at, ProbeText::Start, probe, probe),
            None => self.wrap_condition(condition, WrapKind::SuspendingCondition, probe, probe),
        }
        Some(probe)
    }

    /// [`Walker::condition`] が状態を始めた条件の記録 `probe` の、偽の側を、文 `stmt` の後ろに記録する。
    fn decided_after(&mut self, stmt: &Stmt<'_, '_>, probe: u32) {
        let terminate = self.unterminated(stmt);
        self.probe_text(
            self.code_end(stmt),
            ProbeText::Decided {
                truthy: false,
                terminate,
            },
            probe,
            probe,
        );
    }

    /// 左側か条件の値で記録を決め、その値を返す式 `expr`(`??`、`?:`、`??=`)の分岐 `branch` を、評価の途中で
    /// 中断しても ptest の呼び出しを途中のまま残さない形で包む。`right` は、左側が null か偽のときに評価する右側。
    fn suspending_value(&mut self, branch: u32, expr: &Expr<'_, '_>, right: &Expr<'_, '_>) {
        let probe = self.probe_pair(branch, 0);
        self.wrap_expr(expr, WrapKind::SuspendingValue, probe);
        self.wrap_expr(right, WrapKind::AssignInner, probe);
    }

    /// 式 `expr` の評価が、この関数の `yield` で中断することがあるか(クロージャ、アロー関数、無名クラスの中は見ない)。
    fn suspends(&mut self, expr: &Expr<'_, '_>) -> bool {
        let yields = self
            .yields
            .get_or_insert_with(|| keyword_positions(self.text, b"yield"));
        let first = yields.partition_point(|&at| at < expr.span.start);
        yields.get(first).is_some_and(|&at| at < expr.span.end) && contains_yield(expr)
    }

    /// `match` の値 `subject` を包む呼び出しの種類。
    fn start_kind(&mut self, subject: &Expr<'_, '_>) -> WrapKind {
        if self.suspends(subject) {
            WrapKind::SuspendingStart
        } else {
            WrapKind::Start
        }
    }

    /// 位置 `at` に、分岐の記録の文を埋め込む。
    fn probe_text(&mut self, at: u32, text: ProbeText, probe: u32, state: u32) {
        self.plan
            .insertions
            .push((at, Insertion::Probe { text, probe, state }));
    }

    /// 文 `stmt` の終わりの前が `;` か `}` でないか(`?>` で終わっている)。
    fn unterminated(&self, stmt: &Stmt<'_, '_>) -> bool {
        let last = self.text.as_bytes()[..self.code_end(stmt) as usize]
            .last()
            .copied();
        !matches!(last, Some(b';' | b'}'))
    }

    /// 文 `stmt` の後ろに埋め込む位置。波括弧の無い本体が `?>` だけの文(php はそれを空の文として読む)なら、それで
    /// 終わる文の `?>` の前(`?>` の後ろはコードの外)。
    fn code_end(&self, stmt: &Stmt<'_, '_>) -> u32 {
        let text = &self.text.as_bytes()[stmt.span.start as usize..stmt.span.end as usize];
        let text = text.strip_suffix(b"\n").unwrap_or(text);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        if text.ends_with(b"?>") {
            stmt.span.start + text.len() as u32 - 2
        } else {
            stmt.span.end
        }
    }

    /// 制御構文の本体 `body` の初めに、分岐の記録の文を埋め込んでから、本体を歩く。波括弧の無い本体は、波括弧で
    /// 囲む。
    fn body_with_head(
        &mut self,
        body: &Stmt<'_, '_>,
        head: Option<(ProbeText, u32, u32)>,
    ) -> ControlFlow<TooDeep> {
        let Some((text, probe, state)) = head else {
            return self.body(body);
        };
        if matches!(body.kind, StmtKind::Block(_)) {
            // `{` か、別の書き方の `:` の後ろ
            self.probe_text(body.span.start + 1, text, probe, state);
            return self.body(body);
        }
        self.plan
            .insertions
            .push((body.span.start, Insertion::Open));
        self.probe_text(body.span.start, text, probe, state);
        self.statement(body, false)?;
        let terminate = self.unterminated(body);
        self.plan
            .insertions
            .push((self.code_end(body), Insertion::Close { terminate }));
        ControlFlow::Continue(())
    }

    /// 文 `stmt` の前後に分岐の記録の文を埋め込むので、波括弧の無い本体なら波括弧で囲む必要があるか。
    fn surrounds(&mut self, stmt: &Stmt<'_, '_>) -> bool {
        if !(self.embed && self.counts_branches()) {
            return false;
        }
        match &stmt.kind {
            StmtKind::Foreach(_) => true,
            StmtKind::If(branches) => {
                self.suspends(&branches.condition)
                    || branches
                        .elseif_branches
                        .iter()
                        .any(|elseif| self.suspends(&elseif.condition))
            }
            StmtKind::While(looped) => self.suspends(&looped.condition),
            StmtKind::Switch(switch) => {
                !switch.body.cases.is_empty()
                    && (is_variable(&switch.expr) || self.suspends(&switch.expr))
            }
            StmtKind::DoWhile(looped) => self.suspends(&looped.condition),
            StmtKind::For(looped) => looped
                .condition
                .last()
                .is_some_and(|last| self.suspends(last)),
            _ => false,
        }
    }

    /// 位置 `from` の後ろの、空白とコメントを飛ばした最初の `:` か `;` の次の位置(`case` の本体の始まり)。
    fn after_case_colon(&self, from: u32) -> Option<u32> {
        let at = self.next_token(from) as usize;
        match self.text.as_bytes().get(at) {
            Some(b':' | b';') => u32::try_from(at + 1).ok(),
            _ => None,
        }
    }

    /// 位置 `end` で終わる式の後ろに埋め込む位置。式が引数の無い `yield` で終われば、php はその `yield` の行を
    /// 次の字句の行にするので、後ろの空白とコメントの後ろにする(警告の行や、止まったジェネレータの実行中の行を
    /// 変えない)。
    fn after_bare_yield(&self, end: u32) -> u32 {
        let before = &self.text.as_bytes()[..end as usize];
        let Some(start) = before.len().checked_sub("yield".len()) else {
            return end;
        };
        let bare = before[start..].eq_ignore_ascii_case(b"yield")
            && !before[..start]
                .last()
                .is_some_and(|&b| is_name_byte(b) || matches!(b, b'$' | b'>' | b':' | b'\\'));
        if bare { self.next_token(end) } else { end }
    }

    /// 位置 `from` の後ろの、空白とコメントを飛ばした位置。`?>` で終わる1行のコメントは飛ばさず、その初めにする
    /// (php はそのコメントを `?>` で終えるので、その前はコメントの中で、後ろはコードの外)。
    fn next_token(&self, from: u32) -> u32 {
        let bytes = self.text.as_bytes();
        let mut at = from as usize;
        while at < bytes.len() {
            match bytes[at] {
                b if b.is_ascii_whitespace() => at += 1,
                _ if bytes[at..].starts_with(b"#") || bytes[at..].starts_with(b"//") => {
                    match line_comment_end(bytes, at) {
                        Some(end) => at = end,
                        None => break,
                    }
                }
                b'/' if bytes.get(at + 1) == Some(&b'*') => {
                    at = self.text[at + 2..]
                        .find("*/")
                        .map_or(bytes.len(), |end| at + 2 + end + 2);
                }
                _ => break,
            }
        }
        u32::try_from(at).unwrap_or(from)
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
        let braced = brace_less && (record || self.surrounds(stmt));
        if braced {
            self.plan
                .insertions
                .push((stmt.span.start, Insertion::Open));
        }
        if record {
            self.plan
                .insertions
                .push((stmt.span.start, Insertion::Record(line)));
            self.plan.recorded.push(line);
        }
        let outer = (self.covered, self.statement_line);
        if counts {
            self.plan.statements.push(stmt.span.start);
            self.covered = Some(line);
            self.statement_line = Some(line);
        } else {
            self.statement_line = None;
        }
        self.children(stmt)?;
        (self.covered, self.statement_line) = outer;
        if braced {
            let terminate = self.unterminated(stmt);
            self.plan
                .insertions
                .push((self.code_end(stmt), Insertion::Close { terminate }));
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
            // `yield` を含む条件は、状態を条件の前で始め、真の側は本体の初めで、偽の側は次の `elseif` の条件の前、
            // `else` の本体の初め、それも無ければ文の後ろで記録する(真の側の記録が状態を消すので、本体から
            // 続けて文の後ろに来ても、偽の側は記録されない。`elseif` の状態は、前の本体からは消されないので、文の前で
            // 消す)
            StmtKind::If(branches) => {
                let branch = self.branch(
                    BranchKind::If,
                    branches.condition.span.start,
                    range(branches.condition.span),
                );
                let mut pending =
                    self.condition(branch, &branches.condition, Some(stmt.span.start));
                self.visit_expr(&branches.condition)?;
                self.body_with_head(branches.then_branch, pending.map(decided(true)))?;
                for elseif in branches.elseif_branches.iter() {
                    let branch = self.branch(
                        BranchKind::ElseIf,
                        elseif.condition.span.start,
                        range(elseif.condition.span),
                    );
                    if let Some(previous) = pending {
                        // 前の条件が偽だった記録を、この条件を評価する前に書く
                        self.wrap_condition(
                            &elseif.condition,
                            WrapKind::Arm,
                            previous + 1,
                            previous,
                        );
                    }
                    pending = self.condition(branch, &elseif.condition, None);
                    if let Some(probe) = pending {
                        // 前の本体から文の後ろに来ても、この条件の前の評価で残った状態で偽の側を記録しない
                        self.probe_text(stmt.span.start, ProbeText::Forget, probe, probe);
                    }
                    self.visit_expr(&elseif.condition)?;
                    self.body_with_head(&elseif.body, pending.map(decided(true)))?;
                }
                match (branches.else_branch, pending) {
                    (Some(otherwise), _) => {
                        self.body_with_head(otherwise, pending.map(decided(false)))?
                    }
                    (None, Some(probe)) => self.decided_after(stmt, probe),
                    (None, None) => {}
                }
                ControlFlow::Continue(())
            }
            StmtKind::While(looped) => {
                let branch = self.branch(
                    BranchKind::While,
                    looped.condition.span.start,
                    range(looped.condition.span),
                );
                let decision = self.condition(branch, &looped.condition, None);
                self.visit_expr(&looped.condition)?;
                self.body_with_head(looped.body, decision.map(decided(true)))?;
                if let Some(probe) = decision {
                    self.decided_after(stmt, probe);
                }
                ControlFlow::Continue(())
            }
            StmtKind::For(looped) => {
                // 条件が複数あれば、php は最後の式でループを続けるか決める
                let decision = looped.condition.last().and_then(|last| {
                    let branch = self.branch(BranchKind::For, last.span.start, range(last.span));
                    self.condition(branch, last, None)
                });
                for expr in looped
                    .init
                    .iter()
                    .chain(looped.condition.iter())
                    .chain(looped.update.iter())
                {
                    self.visit_expr(expr)?;
                }
                self.body_with_head(looped.body, decision.map(decided(true)))?;
                if let Some(probe) = decision {
                    self.decided_after(stmt, probe);
                }
                ControlFlow::Continue(())
            }
            StmtKind::Foreach(looped) => {
                let branch = self.branch(
                    BranchKind::Foreach,
                    looped.expr.span.start,
                    range(looped.expr.span),
                );
                // 1回以上回ったことは本体の初めで、1回も回らなかったことはループの後で記録する。どちらも、ループの
                // 始めに拡張に持たせた、その呼び出しの中の状態で決める
                let head = branch.map(|branch| {
                    let entered = self.probe_pair(branch, 0);
                    let state = entered + 1;
                    self.probe_text(stmt.span.start, ProbeText::Begin, state, state);
                    (ProbeText::Entered, entered, state)
                });
                self.visit_expr(&looped.expr)?;
                if let Some(key) = &looped.key {
                    self.visit_expr(key)?;
                }
                self.visit_expr(&looped.value)?;
                self.body_with_head(looped.body, head)?;
                if let Some((_, _, state)) = head {
                    let terminate = self.unterminated(stmt);
                    let end = self.code_end(stmt);
                    self.probe_text(end, ProbeText::End { terminate }, state, state);
                }
                ControlFlow::Continue(())
            }
            // 真の側は、次の回の本体の初めで記録する。初めの回の前に、前に条件の途中で例外になって残った状態を消す
            StmtKind::DoWhile(looped) => {
                let branch = self.branch(
                    BranchKind::Do,
                    looped.condition.span.start,
                    range(looped.condition.span),
                );
                let decision = self.condition(branch, &looped.condition, None);
                if let Some(probe) = decision {
                    self.probe_text(stmt.span.start, ProbeText::Forget, probe, probe);
                }
                self.body_with_head(looped.body, decision.map(decided(true)))?;
                self.visit_expr(&looped.condition)?;
                if let Some(probe) = decision {
                    self.decided_after(stmt, probe);
                }
                ControlFlow::Continue(())
            }
            StmtKind::Declare(declare) => {
                for (name, expr) in declare.directives.iter() {
                    self.ticks |= name.eq_ignore_ascii_case("ticks");
                    self.visit_expr(expr)?;
                }
                match declare.body {
                    Some(body) => self.body(body),
                    None => ControlFlow::Continue(()),
                }
            }
            StmtKind::Switch(switch) => {
                self.visit_expr(&switch.expr)?;
                let cases = &switch.body.cases;
                let mut found = Vec::with_capacity(cases.len());
                for case in cases.iter() {
                    let (kind, code) = match &case.value {
                        Some(value) => (BranchKind::Case, range(value.span)),
                        None => (BranchKind::Default, keyword(case.span.start, "default")),
                    };
                    found.push(self.branch(kind, case.span.start, code));
                }
                self.switch_probes(stmt.span.start, &switch.expr, cases, &found);
                for case in cases.iter() {
                    if let Some(value) = &case.value {
                        self.visit_expr(value)?;
                    }
                    self.statements(&case.body)?;
                }
                ControlFlow::Continue(())
            }
            StmtKind::Namespace(namespace) => {
                self.global_namespace = namespace.name.is_none();
                self.namespace = namespace
                    .name
                    .as_ref()
                    .map(|name| name.join_parts().trim_start_matches('\\').to_owned())
                    .unwrap_or_default();
                self.function_imports.clear();
                walk_stmt(self, stmt)
            }
            StmtKind::Use(declaration) => {
                for item in declaration.uses.iter() {
                    if !matches!(item.kind.unwrap_or(declaration.kind), UseKind::Function) {
                        continue;
                    }
                    let target = item
                        .name
                        .join_parts()
                        .trim_start_matches('\\')
                        .to_ascii_lowercase();
                    let local = match item.alias.and_then(|a| a.as_str()) {
                        Some(alias) => alias.to_ascii_lowercase(),
                        None => target.rsplit('\\').next().unwrap_or(&target).to_owned(),
                    };
                    self.function_imports.push((local, target));
                }
                ControlFlow::Continue(())
            }
            StmtKind::Function(function) => {
                let name = self.qualified(function.name.as_str().unwrap_or_default());
                let start = attributes_start(&function.attributes, stmt.span.start);
                let body = Some((function.body.span.start, function.body.span.end));
                self.named_unit(name, start, stmt.span.end, body, |this| {
                    this.function_body(|this| walk_stmt(this, stmt))
                })
            }
            StmtKind::Class(class) => {
                let name = class.name.and_then(|n| n.as_str()).unwrap_or_default();
                self.in_class(Some(self.qualified(name)), |this| {
                    this.class_body(|this| walk_stmt(this, stmt))
                })
            }
            StmtKind::Interface(class) => {
                let name = self.qualified(class.name.as_str().unwrap_or_default());
                self.in_class(Some(name), |this| {
                    this.class_body(|this| walk_stmt(this, stmt))
                })
            }
            StmtKind::Trait(class) => {
                let name = self.qualified(class.name.as_str().unwrap_or_default());
                self.in_class(Some(name), |this| {
                    this.class_body(|this| walk_stmt(this, stmt))
                })
            }
            StmtKind::Enum(class) => {
                let name = self.qualified(class.name.as_str().unwrap_or_default());
                self.in_class(Some(name), |this| {
                    this.class_body(|this| walk_stmt(this, stmt))
                })
            }
            StmtKind::TryCatch(attempt) => {
                let found: Vec<Option<u32>> = attempt
                    .catches
                    .iter()
                    .map(|catch| {
                        let code = match (catch.types.first(), catch.types.last()) {
                            (Some(first), Some(last)) => (first.span().start, last.span().end),
                            _ => (catch.span.start, catch.span.start),
                        };
                        self.branch(BranchKind::Catch, catch.span.start, code)
                    })
                    .collect();
                self.catch_probes(attempt, &found);
                walk_stmt(self, stmt)
            }
            StmtKind::StaticVar(vars) => {
                // 定数式の初期値は、php がコンパイルのときか関数を呼ぶ前に評価する(リフレクションで見える)ので、
                // 定数式として扱う。それ以外の初期値は、最初に実行したときに評価する式なので、分岐を数える
                for var in vars.iter() {
                    let Some(default) = &var.default else {
                        continue;
                    };
                    let constant = !evaluated_at_run_time(default);
                    self.constant += usize::from(constant);
                    let result = self.visit_expr(default);
                    self.constant -= usize::from(constant);
                    result?;
                }
                ControlFlow::Continue(())
            }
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

    /// 呼び出す関数の名前 `name` を、php がグローバルの `assert` に解決するか。php はその呼び出しを
    /// 特別にコンパイルし、失敗したときの説明に引数のコードを入れる。名前空間の中の修飾されない `assert` は、
    /// 実行時に解決されるが、php は `assert` という名前の関数を他に定義させないので、同じく扱う。
    fn is_assert(&self, name: &Expr<'_, '_>) -> bool {
        let unqualified = |local: &str| {
            let local = local.to_ascii_lowercase();
            match self.function_imports.iter().find(|(l, _)| *l == local) {
                Some((_, target)) => target == "assert",
                None => local == "assert",
            }
        };
        match &name.kind {
            ExprKind::Name(name) => self.name_is_assert(name, unqualified),
            ExprKind::Identifier(name) => unqualified(name.as_str()),
            _ => false,
        }
    }

    fn name_is_assert(&self, name: &Name<'_, '_>, unqualified: impl Fn(&str) -> bool) -> bool {
        let last = name.parts_slice().last().copied().unwrap_or_default();
        match name.kind() {
            NameKind::Unqualified => unqualified(last),
            NameKind::FullyQualified => name
                .join_parts()
                .trim_start_matches('\\')
                .eq_ignore_ascii_case("assert"),
            NameKind::Relative => self.global_namespace && last.eq_ignore_ascii_case("assert"),
            _ => false,
        }
    }

    /// 名前空間込みの名前。
    fn qualified(&self, name: &str) -> String {
        if self.namespace.is_empty() {
            name.to_owned()
        } else {
            format!("{}\\{name}", self.namespace)
        }
    }

    /// 名前のある関数かメソッド `name`(範囲 `start..end`)の中を歩く。
    fn named_unit(
        &mut self,
        name: String,
        start: u32,
        end: u32,
        body: Option<(u32, u32)>,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        self.plan.found.units.push(Unit {
            name,
            start,
            end,
            body,
        });
        let outer = (self.unit, self.named);
        self.unit = Some(self.plan.found.units.len() - 1);
        self.named = true;
        let result = walk(self);
        (self.unit, self.named) = outer;
        result
    }

    /// 名前の無いもの(`kind` は 0 がクロージャ、1 がアロー関数、2 が無名クラス)の中を歩く。名前のある関数の
    /// 中なら、その関数のものとする。外なら、それを1つの関数とし、ファイルの中の順番で名前を付ける。
    fn anonymous_unit(
        &mut self,
        kind: usize,
        start: u32,
        end: u32,
        body: Option<(u32, u32)>,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        if self.named {
            return if kind == 2 {
                self.in_class(None, walk)
            } else {
                walk(self)
            };
        }
        self.anonymous[kind] += 1;
        let label = ANONYMOUS_LABELS[kind];
        let name = format!("{{{label}#{}}}", self.anonymous[kind]);
        if kind == 2 {
            self.in_class(Some(name), walk)
        } else {
            self.named_unit(name, start, end, body, |this| {
                // 名前のある関数ではないので、中の無名のものも、これに含める
                this.named = true;
                walk(this)
            })
        }
    }

    fn in_class(
        &mut self,
        name: Option<String>,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        self.classes.push(name);
        let result = walk(self);
        self.classes.pop();
        result
    }

    /// メソッドかフック `member`(範囲 `start..end`)の中を歩く。名前のある関数の中の無名クラスのものなら、
    /// その関数のものとする。
    fn method_unit(
        &mut self,
        member: &str,
        start: u32,
        end: u32,
        body: Option<(u32, u32)>,
        walk: impl FnOnce(&mut Self) -> ControlFlow<TooDeep>,
    ) -> ControlFlow<TooDeep> {
        match self.classes.last().cloned().flatten() {
            Some(class) => self.named_unit(format!("{class}::{member}"), start, end, body, walk),
            None => walk(self),
        }
    }

    /// 二項演算子のつながり `expr` の中で、mutant を作る演算子と条件を、演算子の位置の順に記録する。
    fn binary_sites(&mut self, expr: &Expr<'_, '_>) {
        let (Some(line), Some(unit)) = (self.statement_line, self.unit) else {
            return;
        };
        if !self.in_body || self.in_assert > 0 || self.constant > 0 {
            return;
        }
        let mut chain = Vec::new();
        let mut node = expr;
        while let ExprKind::Binary(binary) = &node.kind {
            chain.push(node);
            node = binary.left;
        }
        for node in chain.into_iter().rev() {
            let ExprKind::Binary(binary) = &node.kind else {
                continue;
            };
            if is_logical(binary.op) {
                if self.conditions {
                    for operand in [binary.left, binary.right] {
                        self.condition_site(operand, line, unit);
                    }
                }
                continue;
            }
            let Some((_, replaced)) = replacements(binary.op) else {
                continue;
            };
            if let Some(number) = self.switching {
                self.switching = Some(number + replaced.len() as u64);
                self.wrap(binary.right, number);
                // php は、左が false、true、null の定数の `==` などを、別の命令にコンパイルする
                let equality = matches!(
                    binary.op,
                    BinaryOp::Equal
                        | BinaryOp::NotEqual
                        | BinaryOp::Identical
                        | BinaryOp::NotIdentical
                );
                if equality && !matches!(binary.left.kind, ExprKind::Variable(_)) {
                    self.wrap(binary.left, 0);
                }
            }
            self.plan.found.sites.push(Site::Operator(OperatorSite {
                op: binary.op,
                line,
                unit,
                expr: (node.span.start, node.span.end),
                left: (binary.left.span.start, binary.left.span.end),
                right: (binary.right.span.start, binary.right.span.end),
                left_top: top_binary(binary.left),
                right_top: top_binary(binary.right),
            }));
        }
    }

    /// `&&`、`||`、`and`、`or` の被演算子 `operand` が条件なら、条件の mutant の場所として記録し、条件の値を
    /// 置き換える呼び出しで包む。括弧と先頭の `!` を外して、これらの演算子の式なら、条件ではない(その中の
    /// 被演算子が、その式を歩くときに条件になる)。括弧を外して `throw` か `exit` の式なら、値を返さず、
    /// 置き換える値が無いので、mutant を作らない。
    fn condition_site(&mut self, operand: &Expr<'_, '_>, line: u32, unit: usize) {
        if is_logical_expr(operand) {
            return;
        }
        let values: &'static [bool] = match &without_parentheses(operand).kind {
            ExprKind::Throw(_) | ExprKind::Exit(_) => return,
            kind => match literal_bool(kind) {
                Some(true) => &[false],
                Some(false) => &[true],
                None => &[true, false],
            },
        };
        if let Some(number) = self.switching {
            self.switching = Some(number + values.len() as u64);
            let (truthy, falsy) = match values {
                [false] => (0, number),
                [true] => (number, 0),
                _ => (number, number + 1),
            };
            let length = operand.span.end - operand.span.start;
            self.plan.insertions.push((
                operand.span.start,
                Insertion::ConditionOpen {
                    truthy,
                    falsy,
                    length,
                },
            ));
            self.plan
                .insertions
                .push((operand.span.end, Insertion::SwitchClose { length }));
        }
        self.plan.found.sites.push(Site::Condition(ConditionSite {
            line,
            unit,
            span: (operand.span.start, operand.span.end),
            values,
        }));
    }

    /// 二項演算子のつながり `expr` の中の `&&`、`||`、`and`、`or` を、演算子の位置の順に分岐にする。左側の値が
    /// 真なら、`&&` は右側を評価し、`||` は短絡する。
    fn logical_branches(&mut self, expr: &Expr<'_, '_>) {
        let mut chain = Vec::new();
        let mut node = expr;
        while let ExprKind::Binary(binary) = &node.kind {
            chain.push(binary);
            node = binary.left;
        }
        for binary in chain.into_iter().rev() {
            let (kind, truthy) = match binary.op {
                BinaryOp::BooleanAnd | BinaryOp::LogicalAnd => (BranchKind::And, 0),
                BinaryOp::BooleanOr | BinaryOp::LogicalOr => (BranchKind::Or, 1),
                _ => continue,
            };
            let branch = self.branch(kind, binary.right.span.start, range(binary.right.span));
            self.truth(branch, binary.left, truthy);
        }
    }

    /// `switch` の分岐の記録。`found` は `case` と `default` ごとの分岐の番号。`case` の本体の初めに一致した記録を
    /// 置き、前の本体から続けて入ったときは `goto` で飛ばす。次の `case` の値の前に、一致しなかった記録を置く。
    /// `default` が無ければ、どれにも一致しなかったことを記録する `default` を初めに足す。`at` は `switch` の文の
    /// 初め。
    fn switch_probes(
        &mut self,
        at: u32,
        subject: &Expr<'_, '_>,
        cases: &[php_ast::ast::SwitchCase<'_, '_>],
        found: &[Option<u32>],
    ) {
        let Some(found) = found.iter().copied().collect::<Option<Vec<u32>>>() else {
            return;
        };
        if found.is_empty() {
            return;
        }
        let default = cases.iter().position(|case| case.value.is_none());
        let compared: Vec<usize> = (0..cases.len())
            .filter(|&index| cases[index].value.is_some())
            .collect();
        // 一致したとき、default は選ばれなかった(前の case が一致しなかったことは、比べたときに記録してある)
        let mut heads = vec![None; cases.len()];
        for &index in &compared {
            let mut sides = vec![found[index] * 2];
            sides.extend(default.map(|default| found[default] * 2 + 1));
            heads[index] = Some(self.probe(sides));
        }
        // どれにも一致しなかった: 最後に比べて一致しなかった case と、選ばれた default
        let mut sides: Vec<u32> = compared
            .last()
            .map(|&last| found[last] * 2 + 1)
            .into_iter()
            .collect();
        sides.extend(default.map(|default| found[default] * 2));
        let none = self.probe(sides);
        if let Some(default) = default {
            heads[default] = Some(none);
        }
        // 次の case の値を評価するのは、前の case と比べて一致しなかったとき。値の評価が例外で終わっても残るように、
        // 評価する前に記録する
        for pair in compared.windows(2) {
            let probe = self.probe(vec![found[pair[0]] * 2 + 1]);
            if let Some(value) = &cases[pair[1]].value {
                self.wrap_expr_in(value, WrapKind::Compared, probe, none);
            }
        }
        // 判定は、値を評価する前のテストのもの(値の中で中断して、後のテストで再開されることがある)。値が中断
        // することがあれば、状態は `switch` の前の文で始める。値が変数1つなら、php は比べるたびにその変数を読むので、
        // 包まずに(包むと値を写す)同じく前の文で始める
        let state = none;
        if self.suspends(subject) || is_variable(subject) {
            self.probe_text(at, ProbeText::Start, state, state);
        } else {
            self.wrap_expr_in(subject, WrapKind::Start, state, state);
        }
        for (index, case) in cases.iter().enumerate() {
            let Some(probe) = heads[index] else {
                continue;
            };
            let from = match &case.value {
                Some(value) => value.span.end,
                None => case.span.start + "default".len() as u32,
            };
            let Some(head) = self.after_case_colon(from) else {
                continue;
            };
            self.probe_text(head, ProbeText::CaseHead, probe, state);
            if index > 0 {
                self.probe_text(case.span.start, ProbeText::Goto, probe, state);
            }
        }
        if default.is_none() {
            self.probe_text(cases[0].span.start, ProbeText::Default, none, state);
        }
    }

    /// 位置 `at` で始まる `match` の腕 `arms` を分岐にして、分岐の記録を埋め込む。
    ///
    /// 腕の結果の前に一致した記録を、次の腕の初めの条件の前に一致しなかった記録を置き、どの腕にも一致しなかった
    /// ときだけ比べられる腕を最後に足す。条件を包むことと腕を足すことが php の動きを変える `match` は、条件に触れず
    /// 腕も足さない([`Walker::match_bodies`])。そうしたなら真。
    fn match_branches(
        &mut self,
        at: u32,
        subject: &Expr<'_, '_>,
        arms: &[php_ast::ast::MatchArm<'_, '_>],
    ) -> bool {
        let Some(last) = arms.last() else {
            return false;
        };
        let default = arms.iter().position(|arm| arm.conditions.is_none());
        let miss_at = self.after_bare_yield(last.span.end);
        // 値が変数1つなら、php は比べるたびにその変数を読む。未定義なら、書いたままの値(リテラル)の条件では全体で
        // 1回、それ以外の条件では比べるたびに警告するので、条件を包むか腕を足すと警告の数が変わる。default の無い
        // match がどの腕にも一致しないときの UnhandledMatchError の行は、値と条件をコンパイルした行で決まるので、
        // match が1行に収まらなければ、条件を包むか腕を足すと変わる
        if is_variable(subject) || (default.is_none() && self.line(at) != self.line(miss_at)) {
            self.match_bodies(subject, arms);
            return true;
        }
        let found: Vec<Option<u32>> = arms
            .iter()
            .map(|arm| self.branch(arm_kind(arm), arm.span.start, arm_code(arm)))
            .collect();
        let Some(found) = found.iter().copied().collect::<Option<Vec<u32>>>() else {
            return false;
        };
        let compared: Vec<usize> = (0..arms.len())
            .filter(|&index| arms[index].conditions.is_some())
            .collect();
        // どの腕にも一致しなかった: 最後に比べて一致しなかった腕と、選ばれた default
        let mut sides: Vec<u32> = compared
            .last()
            .map(|&last| found[last] * 2 + 1)
            .into_iter()
            .collect();
        sides.extend(default.map(|default| found[default] * 2));
        let miss = self.probe(sides);
        // 判定は、値を評価する前のテストのもの(値の中で中断して、後のテストで再開されることがある)
        let start = self.start_kind(subject);
        self.wrap_expr_in(subject, start, miss, miss);
        // 一致したとき、default は選ばれなかった(前の腕が一致しなかったことは、比べたときに記録してある)
        for &index in &compared {
            let mut sides = vec![found[index] * 2];
            sides.extend(default.map(|default| found[default] * 2 + 1));
            let probe = self.probe(sides);
            self.wrap_expr_in(&arms[index].body, WrapKind::Arm, probe, miss);
        }
        // 次の腕の条件を評価するのは、前の腕の条件が全て一致しなかったとき。評価する前に記録する
        for pair in compared.windows(2) {
            let probe = self.probe(vec![found[pair[0]] * 2 + 1]);
            if let Some(first) = arms[pair[1]].conditions.as_ref().and_then(|c| c.first()) {
                self.wrap_expr_in(first, WrapKind::Compared, probe, miss);
            }
        }
        let comma = self.text.as_bytes()[..last.span.end as usize].last() != Some(&b',');
        self.probe_text(miss_at, ProbeText::Miss { comma }, miss, miss);
        false
    }

    /// [`Walker::match_bodies`] の `match`(値 `subject`、腕 `arms`)の中を歩く。値と条件の中の分岐は数えない: php は
    /// コンパイルのときに値の決まる条件(`(1 ?: 2)` など)を書いたままの値として扱い、UnhandledMatchError の行を
    /// 値と条件をコンパイルした行で決めるので、中を包むと、未定義の値の警告の数やその行が変わる。
    fn untouched_conditions(
        &mut self,
        subject: &Expr<'_, '_>,
        arms: &[php_ast::ast::MatchArm<'_, '_>],
    ) -> ControlFlow<TooDeep> {
        self.untouched += 1;
        let result = self.visit_expr(subject);
        self.untouched -= 1;
        result?;
        for arm in arms {
            if let Some(conditions) = &arm.conditions {
                self.untouched += 1;
                let result = conditions
                    .iter()
                    .try_for_each(|condition| self.visit_expr(condition));
                self.untouched -= 1;
                result?;
            }
            self.visit_expr(&arm.body)?;
        }
        ControlFlow::Continue(())
    }

    /// 条件に触れず、腕も足さない `match`(腕 `arms`)の分岐の記録。記録は腕の結果の前にだけ置く: その腕が一致した
    /// ことと、前の腕が一致しなかったこと(default なら、全ての腕が一致しなかったこと)。default が無ければ、どの腕にも
    /// 一致しなかったことは記録できないので、最後の腕は分岐にしない。値が変数1つなら、値を包まず、状態を腕の結果の
    /// 前で始めるので、条件の評価が中断することがあれば(判定を始めたテストが分からない)、どの腕も分岐にしない。
    fn match_bodies(&mut self, subject: &Expr<'_, '_>, arms: &[php_ast::ast::MatchArm<'_, '_>]) {
        let variable = is_variable(subject);
        if variable
            && arms
                .iter()
                .flat_map(|arm| {
                    arm.conditions
                        .iter()
                        .flat_map(|conditions| conditions.iter())
                })
                .any(|condition| self.suspends(condition))
        {
            return;
        }
        let default = arms.iter().position(|arm| arm.conditions.is_none());
        let counted = if default.is_some() {
            arms.len()
        } else {
            arms.len() - 1
        };
        let found: Vec<Option<u32>> = arms[..counted]
            .iter()
            .map(|arm| self.branch(arm_kind(arm), arm.span.start, arm_code(arm)))
            .collect();
        let Some(found) = found.iter().copied().collect::<Option<Vec<u32>>>() else {
            return;
        };
        if found.is_empty() {
            return;
        }
        // 比べる順(書いた順。default はどこに書いても最後)の、数える腕
        let compared: Vec<usize> = (0..counted)
            .filter(|&index| arms[index].conditions.is_some())
            .collect();
        // 状態の番号にだけ使う記録
        let state = self.probe(Vec::new());
        if !variable {
            let start = self.start_kind(subject);
            self.wrap_expr_in(subject, start, state, state);
        }
        for (index, arm) in arms.iter().enumerate() {
            let before = match arm.conditions {
                Some(_) => compared.partition_point(|&other| other < index),
                None => compared.len(),
            };
            let mut sides: Vec<u32> = compared[..before]
                .iter()
                .map(|&other| found[other] * 2 + 1)
                .collect();
            if let Some(&branch) = found.get(index) {
                sides.push(branch * 2);
            }
            if arm.conditions.is_some() {
                sides.extend(default.map(|default| found[default] * 2 + 1));
            }
            let probe = self.probe(sides);
            if variable {
                self.wrap_expr_in(&arm.body, WrapKind::SuspendingStart, state, state);
            }
            self.wrap_expr_in(&arm.body, WrapKind::Arm, probe, state);
        }
    }

    /// `try` の分岐の記録。`found` は `catch` ごとの分岐の番号。`catch` ごとに、`try` の初めに状態を置き、`catch` の
    /// 初めで入ったことを、`finally`(無ければ足す)で入らなかったことを記録する。
    fn catch_probes(
        &mut self,
        attempt: &php_ast::ast::TryCatchStmt<'_, '_>,
        found: &[Option<u32>],
    ) {
        let Some(found) = found.iter().copied().collect::<Option<Vec<u32>>>() else {
            return;
        };
        let Some(last) = attempt.catches.last() else {
            return;
        };
        // 入った記録と入らなかった記録。入らなかった記録の番号を、状態の番号にする
        let states: Vec<(u32, u32)> = found
            .iter()
            .map(|&branch| {
                let entered = self.probe_pair(branch, 0);
                (entered, entered + 1)
            })
            .collect();
        for (catch, &(entered, state)) in attempt.catches.iter().zip(&states) {
            self.probe_text(
                catch.body.span.start + 1,
                ProbeText::Entered,
                entered,
                state,
            );
        }
        for &(_, state) in &states {
            self.probe_text(attempt.body.span.start + 1, ProbeText::Begin, state, state);
        }
        let at = match attempt.finally {
            Some(finally) => finally.span.start + 1,
            None => {
                self.probe_text(last.body.span.end, ProbeText::Finally, 0, 0);
                last.body.span.end
            }
        };
        for &(_, state) in &states {
            self.probe_text(at, ProbeText::FinallyHead, state, state);
        }
        if attempt.finally.is_none() {
            self.plan
                .insertions
                .push((at, Insertion::Close { terminate: false }));
        }
    }

    /// 被演算子 `operand` を、番号 `number` の切り替えの呼び出しで包む。
    fn wrap(&mut self, operand: &Expr<'_, '_>, number: u64) {
        let length = operand.span.end - operand.span.start;
        self.plan
            .insertions
            .push((operand.span.start, Insertion::SwitchOpen { number, length }));
        self.plan
            .insertions
            .push((operand.span.end, Insertion::SwitchClose { length }));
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
        let outer = (
            self.in_body,
            self.covered,
            self.statement_line,
            self.constant,
            self.arrow,
            self.untouched,
        );
        // php は、失敗した assert() の説明に引数のコードを入れるので、そこにある本体には記録を置かない。
        // アロー関数の中のクロージャやメソッドの本体には記録を置くので、分岐も数える
        self.in_body = in_body && self.in_assert == 0;
        self.covered = None;
        self.statement_line = None;
        self.constant = 0;
        self.arrow = 0;
        self.untouched = 0;
        let result = walk(self);
        (
            self.in_body,
            self.covered,
            self.statement_line,
            self.constant,
            self.arrow,
            self.untouched,
        ) = outer;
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
            ExprKind::Binary(_) => {
                self.binary_sites(expr);
                self.logical_branches(expr);
                walk_binary_chain(self, expr)
            }
            ExprKind::Ternary(ternary) => {
                let kind = match ternary.then_expr {
                    Some(_) => BranchKind::Ternary,
                    None => BranchKind::ShortTernary,
                };
                let branch = self.branch(
                    kind,
                    ternary.condition.span.start,
                    range(ternary.condition.span),
                );
                match branch {
                    // 短い三項演算子は条件の値を返すので、真偽にできない
                    Some(branch)
                        if ternary.then_expr.is_none() && self.suspends(ternary.condition) =>
                    {
                        self.suspending_value(branch, expr, ternary.else_expr);
                    }
                    _ => self.truth(branch, ternary.condition, 0),
                }
                walk_expr(self, expr)
            }
            ExprKind::NullCoalesce(coalesce) => {
                if let Some(branch) = self.branch(
                    BranchKind::Coalesce,
                    coalesce.left.span.start,
                    range(coalesce.left.span),
                ) {
                    if self.suspends(coalesce.left) {
                        self.suspending_value(branch, expr, coalesce.right);
                    } else {
                        let probe = self.probe_pair(branch, 0);
                        self.wrap_expr(coalesce.left, WrapKind::Coalesce, probe);
                    }
                }
                walk_expr(self, expr)
            }
            // php は ??= の値を変数として渡さない(参照で受ける引数には渡せない)ので、値は呼び出しの戻り値でなく
            // 演算子の値にする
            ExprKind::Assign(assign) if assign.op == AssignOp::Coalesce => {
                if let Some(branch) = self.branch(
                    BranchKind::Coalesce,
                    assign.target.span.start,
                    range(assign.target.span),
                ) {
                    self.suspending_value(branch, expr, assign.value);
                }
                walk_expr(self, expr)
            }
            ExprKind::Match(matched) => {
                if self.match_branches(expr.span.start, matched.subject, &matched.arms) {
                    self.untouched_conditions(matched.subject, &matched.arms)
                } else {
                    walk_expr(self, expr)
                }
            }
            ExprKind::Closure(closure) => {
                let start = attributes_start(&closure.attributes, expr.span.start);
                let body = Some((closure.body.span.start, closure.body.span.end));
                self.anonymous_unit(0, start, expr.span.end, body, |this| {
                    this.function_body(|this| walk_expr(this, expr))
                })
            }
            ExprKind::ArrowFunction(arrow) => {
                let start = attributes_start(&arrow.attributes, expr.span.start);
                self.arrow += 1;
                let result = self
                    .anonymous_unit(1, start, expr.span.end, None, |this| walk_expr(this, expr));
                self.arrow -= 1;
                result
            }
            ExprKind::AnonymousClass(_) => {
                self.anonymous_unit(2, expr.span.start, expr.span.end, None, |this| {
                    this.class_body(|this| walk_expr(this, expr))
                })
            }
            ExprKind::FunctionCall(call) if self.is_assert(call.name) => {
                self.in_assert += 1;
                let result = walk_expr(self, expr);
                self.in_assert -= 1;
                result
            }
            _ => walk_expr(self, expr),
        };
        self.depth -= 1;
        result
    }

    fn visit_param(&mut self, param: &Param<'arena, 'src>) -> ControlFlow<TooDeep> {
        // 既定値は定数式
        self.constant += 1;
        // コンストラクタで宣言するプロパティのフックは、その引数の名前のプロパティのもの
        let outer = self
            .property
            .replace(param.name.as_str().unwrap_or_default().to_owned());
        let result = walk_param(self, param);
        self.property = outer;
        self.constant -= 1;
        result
    }

    fn visit_attribute(&mut self, attribute: &Attribute<'arena, 'src>) -> ControlFlow<TooDeep> {
        self.constant += 1;
        let result = walk_attribute(self, attribute);
        self.constant -= 1;
        result
    }

    fn visit_class_member(&mut self, member: &ClassMember<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &member.kind {
            ClassMemberKind::Method(method) => {
                let name = method.name.as_str().unwrap_or_default();
                let start = attributes_start(&method.attributes, member.span.start);
                let body = method.body.map(|b| (b.span.start, b.span.end));
                self.method_unit(name, start, member.span.end, body, |this| {
                    this.function_body(|this| walk_class_member(this, member))
                })
            }
            ClassMemberKind::Property(property) => {
                let outer = self
                    .property
                    .replace(property.name.as_str().unwrap_or_default().to_owned());
                let result = walk_class_member(self, member);
                self.property = outer;
                result
            }
            _ => walk_class_member(self, member),
        }
    }

    fn visit_enum_member(&mut self, member: &EnumMember<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &member.kind {
            EnumMemberKind::Method(method) => {
                let name = method.name.as_str().unwrap_or_default();
                let start = attributes_start(&method.attributes, member.span.start);
                let body = method.body.map(|b| (b.span.start, b.span.end));
                self.method_unit(name, start, member.span.end, body, |this| {
                    this.function_body(|this| walk_enum_member(this, member))
                })
            }
            _ => walk_enum_member(self, member),
        }
    }

    fn visit_property_hook(&mut self, hook: &PropertyHook<'arena, 'src>) -> ControlFlow<TooDeep> {
        match &hook.body {
            PropertyHookBody::Block(block) => {
                let body = Some((block.span.start, block.span.end));
                let kind = match hook.kind {
                    PropertyHookKind::Get => "get",
                    PropertyHookKind::Set => "set",
                    _ => "hook",
                };
                let name = format!("${}::{kind}", self.property.as_deref().unwrap_or_default());
                let start = attributes_start(&hook.attributes, hook.span.start);
                self.method_unit(&name, start, hook.span.end, body, |this| {
                    this.function_body(|this| walk_property_hook(this, hook))
                })
            }
            _ => walk_property_hook(self, hook),
        }
    }
}

/// 状態を始めた条件の記録 `probe` の、側 `truthy` を記録する、本体の初めの文。
fn decided(truthy: bool) -> impl Fn(u32) -> (ProbeText, u32, u32) {
    move |probe| {
        let text = ProbeText::Decided {
            truthy,
            terminate: false,
        };
        (text, probe, probe)
    }
}

/// 式 `expr` を、php がコンパイルのときに値にできず、実行のときに評価すると言えるか。定数式に書けない式(変数、
/// 呼び出し、代入など)を、php がコンパイルのときに畳んで捨てることのない所に含めば真。三項演算子、`?:`、`??`、
/// `&&`、`||`、`and`、`or` は、条件か左側の値がコンパイルのときに決まれば、php が畳んで、評価しない側を捨てる
/// (`true ? 1 : f()` は 1 になる)。分からない式と、入れ子が深すぎる式は定数式として扱う(分岐を数えないだけで、
/// 実行は変えない)。クロージャとアロー関数の中は見ない。
fn evaluated_at_run_time(expr: &Expr<'_, '_>) -> bool {
    run_time_within(expr, 0)
}

/// [`evaluated_at_run_time`]。`depth` は、初めの式からの入れ子の深さ。
fn run_time_within(expr: &Expr<'_, '_>, depth: usize) -> bool {
    struct Children {
        depth: usize,
        found: bool,
    }
    impl<'arena, 'src> Visitor<'arena, 'src> for Children {
        type Break = ();

        fn visit_expr(&mut self, expr: &Expr<'arena, 'src>) -> ControlFlow<()> {
            if run_time_within(expr, self.depth) {
                self.found = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    if depth >= MAX_WALK_DEPTH {
        return false;
    }
    let inner = |expr: &Expr<'_, '_>| run_time_within(expr, depth + 1);
    match &expr.kind {
        ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => false,
        ExprKind::Ternary(ternary) => match ternary.then_expr {
            Some(then) => inner(ternary.condition) || (inner(then) && inner(ternary.else_expr)),
            None => inner(ternary.condition),
        },
        ExprKind::NullCoalesce(coalesce) => inner(coalesce.left),
        ExprKind::Binary(binary)
            if matches!(
                binary.op,
                BinaryOp::BooleanAnd
                    | BinaryOp::BooleanOr
                    | BinaryOp::LogicalAnd
                    | BinaryOp::LogicalOr
            ) =>
        {
            inner(binary.left)
        }
        ExprKind::Variable(_)
        | ExprKind::VariableVariable(_)
        | ExprKind::Assign(_)
        | ExprKind::UnaryPostfix(_)
        | ExprKind::FunctionCall(_)
        | ExprKind::MethodCall(_)
        | ExprKind::NullsafeMethodCall(_)
        | ExprKind::StaticMethodCall(_)
        | ExprKind::StaticMethodCallDynamic(_)
        | ExprKind::StaticPropertyAccess(_)
        | ExprKind::StaticPropertyAccessDynamic { .. }
        | ExprKind::InterpolatedString(_)
        | ExprKind::ShellExec(_)
        | ExprKind::Print(_)
        | ExprKind::Isset(_)
        | ExprKind::Empty(_)
        | ExprKind::Include(..)
        | ExprKind::Eval(_)
        | ExprKind::Exit(_)
        | ExprKind::Clone(_)
        | ExprKind::CloneWith(..)
        | ExprKind::Match(_)
        | ExprKind::Throw(_)
        | ExprKind::Yield(_)
        | ExprKind::AnonymousClass(_) => true,
        _ => {
            let mut children = Children {
                depth: depth + 1,
                found: false,
            };
            let _ = walk_expr(&mut children, expr);
            children.found
        }
    }
}

/// 式 `expr` が `yield` か `yield from` を含むか。クロージャ、アロー関数、無名クラスの中は、別の関数なので見ない。
/// 入れ子が深すぎれば、含むとして扱う(包む形が変わるだけで、記録は変わらない)。
fn contains_yield(expr: &Expr<'_, '_>) -> bool {
    struct Finder {
        depth: usize,
        found: bool,
    }
    impl<'arena, 'src> Visitor<'arena, 'src> for Finder {
        type Break = ();

        fn visit_expr(&mut self, expr: &Expr<'arena, 'src>) -> ControlFlow<()> {
            match &expr.kind {
                ExprKind::Closure(_) | ExprKind::ArrowFunction(_) | ExprKind::AnonymousClass(_) => {
                    ControlFlow::Continue(())
                }
                ExprKind::Yield(_) => {
                    self.found = true;
                    ControlFlow::Break(())
                }
                _ if self.depth >= MAX_WALK_DEPTH => {
                    self.found = true;
                    ControlFlow::Break(())
                }
                _ => {
                    self.depth += 1;
                    let result = walk_expr(self, expr);
                    self.depth -= 1;
                    result
                }
            }
        }
    }
    let mut finder = Finder {
        depth: 0,
        found: false,
    };
    let _ = finder.visit_expr(expr);
    finder.found
}

/// テキストの中の語 `word`(ASCII の小文字。大文字と小文字を区別しない)の位置。前後が名前の文字でないものに限らず、
/// 名前や文字列の中のものも含む。
fn keyword_positions(text: &str, word: &[u8]) -> Vec<u32> {
    text.as_bytes()
        .windows(word.len())
        .enumerate()
        .filter(|(_, window)| window.eq_ignore_ascii_case(word))
        .map(|(at, _)| at as u32)
        .collect()
}

/// 位置 `at` で始まる1行のコメントの終わり(改行の位置か、テキストの終わり)。コメントが `?>` で終わるなら無し。
fn line_comment_end(bytes: &[u8], at: usize) -> Option<usize> {
    let rest = &bytes[at..];
    let newline = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
    let closed = rest[..newline].windows(2).any(|pair| pair == b"?>");
    (!closed).then_some(at + newline)
}

/// PHP の名前に使われるバイトか。
fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// `match` の腕 `arm` の分岐の種類。
fn arm_kind(arm: &php_ast::ast::MatchArm<'_, '_>) -> BranchKind {
    match arm.conditions {
        Some(_) => BranchKind::MatchArm,
        None => BranchKind::MatchDefault,
    }
}

/// 腕 `arm` を決めるソースの範囲: 条件(`,` で並ぶときは全て)か、`default`。
fn arm_code(arm: &php_ast::ast::MatchArm<'_, '_>) -> (u32, u32) {
    match arm
        .conditions
        .as_ref()
        .and_then(|c| Some((c.first()?, c.last()?)))
    {
        Some((first, last)) => (first.span.start, last.span.end),
        None => keyword(arm.span.start, "default"),
    }
}

/// 構文木の範囲 `span` の、分岐を決めるソースの範囲([`Branch::code`])。
fn range(span: php_ast::Span) -> (u32, u32) {
    (span.start, span.end)
}

/// 位置 `at` から始まる語 `word` の範囲。
fn keyword(at: u32, word: &str) -> (u32, u32) {
    (at, at + word.len() as u32)
}

/// 式 `expr` が変数1つ(括弧で囲んだものを含む)か。php は、`switch` と `match` の値がそうなら、比べるたびにその
/// 変数を読む。
fn is_variable(expr: &Expr<'_, '_>) -> bool {
    match &expr.kind {
        ExprKind::Variable(_) => true,
        ExprKind::Parenthesized(inner) => is_variable(inner),
        _ => false,
    }
}

/// 属性があれば、その先頭。無ければ `start`。
fn attributes_start(attributes: &[Attribute<'_, '_>], start: u32) -> u32 {
    attributes
        .iter()
        .map(|attribute| attribute.span.start)
        .fold(start, u32::min)
}

/// 被演算子 `expr` が括弧の無い二項演算子の式なら、その演算子。
fn top_binary(expr: &Expr<'_, '_>) -> Option<BinaryOp> {
    match &expr.kind {
        ExprKind::Binary(binary) => Some(binary.op),
        _ => None,
    }
}

/// 条件の mutant を作る被演算子を持つ演算子(`&&`、`||`、`and`、`or`)か。
fn is_logical(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::BooleanAnd | BinaryOp::BooleanOr | BinaryOp::LogicalAnd | BinaryOp::LogicalOr
    )
}

/// 括弧を外した式。
fn without_parentheses<'e, 'arena, 'src>(expr: &'e Expr<'arena, 'src>) -> &'e Expr<'arena, 'src> {
    match &expr.kind {
        ExprKind::Parenthesized(inner) => without_parentheses(inner),
        _ => expr,
    }
}

/// `true` か `false` のリテラルなら、その値。php は `\true` と `\false`(大文字小文字を問わない)を、
/// `true` と `false` と同じ定数にコンパイルする。
fn literal_bool(kind: &ExprKind<'_, '_>) -> Option<bool> {
    match kind {
        ExprKind::Bool(value) => Some(*value),
        ExprKind::Name(name) if name.kind() == NameKind::FullyQualified => {
            match name.parts_slice() {
                [part] if part.eq_ignore_ascii_case("true") => Some(true),
                [part] if part.eq_ignore_ascii_case("false") => Some(false),
                _ => None,
            }
        }
        _ => None,
    }
}

/// 括弧と先頭の `!` を外すと、`&&`、`||`、`and`、`or` の式か。
fn is_logical_expr(expr: &Expr<'_, '_>) -> bool {
    match &without_parentheses(expr).kind {
        ExprKind::UnaryPrefix(unary) if unary.op == UnaryPrefixOp::BooleanNot => {
            is_logical_expr(unary.operand)
        }
        ExprKind::Binary(binary) => is_logical(binary.op),
        _ => false,
    }
}
