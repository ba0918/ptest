//! 計装で使う名前空間と関数の別名。取り込みは名前空間の宣言ごとにリセットする。
use std::collections::HashMap;

use php_ast::ast::{Expr, ExprKind, Name, NameKind, UseDecl, UseKind};

#[derive(Default)]
pub(super) struct Names {
    namespace: String,
    /// 小文字のローカル名から、取り込み先がグローバルの `assert` かどうかへ。
    functions: HashMap<String, bool>,
}

impl Names {
    pub(super) fn enter(&mut self, name: Option<&Name<'_, '_>>) {
        self.namespace = name
            .map(|name| name.join_parts().trim_start_matches('\\').to_owned())
            .unwrap_or_default();
        self.functions.clear();
    }

    pub(super) fn import(&mut self, declaration: &UseDecl<'_, '_>) {
        for item in declaration.uses.iter() {
            if !matches!(item.kind.unwrap_or(declaration.kind), UseKind::Function) {
                continue;
            }
            let name = item.name.join_parts();
            let target = name.trim_start_matches('\\');
            let local = item
                .alias
                .and_then(|a| a.as_str())
                .unwrap_or_else(|| target.rsplit('\\').next().unwrap_or(target));
            self.functions
                .entry(local.to_ascii_lowercase())
                .or_insert(target.eq_ignore_ascii_case("assert"));
        }
    }

    /// 呼び出す関数の名前 `name` を、php がグローバルの `assert` に解決するか。php はその呼び出しを
    /// 特別にコンパイルし、失敗したときの説明に引数のコードを入れる。名前空間の中の修飾されない `assert` は、
    /// 実行時に解決されるが、php は `assert` という名前の関数を他に定義させないので、同じく扱う。
    pub(super) fn is_assert(&self, name: &Expr<'_, '_>) -> bool {
        match &name.kind {
            ExprKind::Name(name) => self.name_is_assert(name),
            ExprKind::Identifier(name) => self.unqualified_is_assert(name.as_str()),
            _ => false,
        }
    }

    fn unqualified_is_assert(&self, local: &str) -> bool {
        if self.functions.is_empty() {
            return local.eq_ignore_ascii_case("assert");
        }
        let key = local.to_ascii_lowercase();
        self.functions.get(&key).copied().unwrap_or(key == "assert")
    }

    fn name_is_assert(&self, name: &Name<'_, '_>) -> bool {
        let last = name.parts_slice().last().copied().unwrap_or_default();
        match name.kind() {
            NameKind::Unqualified => self.unqualified_is_assert(last),
            NameKind::FullyQualified => name
                .join_parts()
                .trim_start_matches('\\')
                .eq_ignore_ascii_case("assert"),
            NameKind::Relative => self.namespace.is_empty() && last.eq_ignore_ascii_case("assert"),
            _ => false,
        }
    }

    /// 名前空間込みの名前。
    pub(super) fn qualified(&self, name: &str) -> String {
        if self.namespace.is_empty() {
            name.to_owned()
        } else {
            format!("{}\\{name}", self.namespace)
        }
    }
}
