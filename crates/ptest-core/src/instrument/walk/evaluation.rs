//! 計装で評価のタイミングを変えないための式の判定。
use std::ops::ControlFlow;

use php_ast::ast::{Expr, ExprKind};
use php_ast::visitor::{Visitor, walk_expr};

use super::{MAX_WALK_DEPTH, is_logical};

/// 式 `expr` を、php がコンパイルのときに値にできず、実行のときに評価すると言えるか。定数式に書けない式(変数、
/// 呼び出し、代入など)を、php がコンパイルのときに畳んで捨てることのない所に含めば真。三項演算子、`?:`、`??`、
/// `&&`、`||`、`and`、`or` は、条件か左側の値がコンパイルのときに決まれば、php が畳んで、評価しない側を捨てる
/// (`true ? 1 : f()` は 1 になる)。分からない式と、入れ子が深すぎる式は定数式として扱う(分岐を数えないだけで、
/// 実行は変えない)。クロージャとアロー関数の中は見ない。
pub(super) fn evaluated_at_run_time(expr: &Expr<'_, '_>) -> bool {
    run_time_within(expr, 0)
}

/// [`evaluated_at_run_time`]。`depth` は、初めの式からの入れ子の深さ。
fn run_time_within(expr: &Expr<'_, '_>, depth: usize) -> bool {
    struct Children {
        depth: usize,
    }
    impl<'arena, 'src> Visitor<'arena, 'src> for Children {
        type Break = ();

        fn visit_expr(&mut self, expr: &Expr<'arena, 'src>) -> ControlFlow<()> {
            if run_time_within(expr, self.depth) {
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
        ExprKind::Binary(binary) if is_logical(binary.op) => inner(binary.left),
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
        _ => walk_expr(&mut Children { depth: depth + 1 }, expr).is_break(),
    }
}

/// 式 `expr` が `yield` か `yield from` を含むか。クロージャ、アロー関数、無名クラスの中は、別の関数なので見ない。
/// 入れ子が深すぎれば、含むとして扱う(包む形が変わるだけで、記録は変わらない)。
pub(super) fn contains_yield(expr: &Expr<'_, '_>) -> bool {
    struct Finder {
        depth: usize,
    }
    impl<'arena, 'src> Visitor<'arena, 'src> for Finder {
        type Break = ();

        fn visit_expr(&mut self, expr: &Expr<'arena, 'src>) -> ControlFlow<()> {
            match &expr.kind {
                ExprKind::Closure(_) | ExprKind::ArrowFunction(_) | ExprKind::AnonymousClass(_) => {
                    ControlFlow::Continue(())
                }
                ExprKind::Yield(_) => ControlFlow::Break(()),
                _ if self.depth >= MAX_WALK_DEPTH => ControlFlow::Break(()),
                _ => {
                    self.depth += 1;
                    let result = walk_expr(self, expr);
                    self.depth -= 1;
                    result
                }
            }
        }
    }
    Finder { depth: 0 }.visit_expr(expr).is_break()
}
