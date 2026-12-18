//! 条件分岐とループで、条件の評価が中断しても決定した側を記録する。
use php_ast::ast::{DoWhileStmt, ForStmt, ForeachStmt, IfStmt, Stmt, WhileStmt};
use php_ast::visitor::Visitor;
use std::ops::ControlFlow;

use super::{BranchKind, ProbeText, TooDeep, Walker, WrapKind, range};

impl Walker<'_> {
    // `yield` を含む条件は、状態を条件の前で始め、真の側は本体の初めで、偽の側は次の `elseif` の条件の前、
    // `else` の本体の初め、それも無ければ文の後ろで記録する(真の側の記録が状態を消すので、本体から
    // 続けて文の後ろに来ても、偽の側は記録されない。`elseif` の状態は、前の本体からは消されないので、文の前で
    // 消す)
    pub(super) fn if_statement(
        &mut self,
        stmt: &Stmt<'_, '_>,
        branches: &IfStmt<'_, '_>,
    ) -> ControlFlow<TooDeep> {
        let branch = self.branch(
            BranchKind::If,
            branches.condition.span.start,
            range(branches.condition.span),
        );
        let mut pending = self.condition(branch, &branches.condition, Some(stmt.span.start));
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
                self.wrap_condition(&elseif.condition, WrapKind::Arm, previous + 1, previous);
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
            (Some(otherwise), _) => self.body_with_head(otherwise, pending.map(decided(false)))?,
            (None, Some(probe)) => self.decided_after(stmt, probe),
            (None, None) => {}
        }
        ControlFlow::Continue(())
    }

    pub(super) fn while_loop(
        &mut self,
        stmt: &Stmt<'_, '_>,
        looped: &WhileStmt<'_, '_>,
    ) -> ControlFlow<TooDeep> {
        let branch = self.branch(
            BranchKind::While,
            looped.condition.span.start,
            range(looped.condition.span),
        );
        let decision = self.condition(branch, &looped.condition, None);
        self.visit_expr(&looped.condition)?;
        self.loop_body(stmt, looped.body, decision)
    }

    pub(super) fn for_loop(
        &mut self,
        stmt: &Stmt<'_, '_>,
        looped: &ForStmt<'_, '_>,
    ) -> ControlFlow<TooDeep> {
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
        self.loop_body(stmt, looped.body, decision)
    }

    fn loop_body(
        &mut self,
        stmt: &Stmt<'_, '_>,
        body: &Stmt<'_, '_>,
        decision: Option<u32>,
    ) -> ControlFlow<TooDeep> {
        self.body_with_head(body, decision.map(decided(true)))?;
        if let Some(probe) = decision {
            self.decided_after(stmt, probe);
        }
        ControlFlow::Continue(())
    }

    pub(super) fn foreach_loop(
        &mut self,
        stmt: &Stmt<'_, '_>,
        looped: &ForeachStmt<'_, '_>,
    ) -> ControlFlow<TooDeep> {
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
    pub(super) fn do_while_loop(
        &mut self,
        stmt: &Stmt<'_, '_>,
        looped: &DoWhileStmt<'_, '_>,
    ) -> ControlFlow<TooDeep> {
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
