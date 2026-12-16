//! ptest の属性と同じ名前なのに `Ptest` の属性に解決されない属性と、`Ptest` の名前空間にあるのに
//! ptest の属性でない属性の判定。

use std::collections::HashSet;

use super::{location, parsed};
use crate::discovery::Discovery;
use crate::discovery::attribute::AttrKind;
use crate::problem::{Problem, ProblemKind};

/// `use Ptest\…;` を書き忘れたと見なす属性を全て返す。`use` で別のクラスを取り込んでいるものと、
/// 解決したクラスがテストのディレクトリで宣言されているものは、意図して書いたものとして除く。
pub fn lookalike_problems(discovery: &Discovery) -> Vec<Problem> {
    let declared: HashSet<String> = parsed(discovery)
        .flat_map(|(_, facts)| facts.class_likes.iter())
        .map(|class| class.qualified_name.to_ascii_lowercase())
        .collect();
    let mut problems = Vec::new();
    for (file, facts) in parsed(discovery) {
        for lookalike in facts.lookalikes.iter().filter(|lookalike| {
            !lookalike.imported && !declared.contains(&lookalike.class.to_ascii_lowercase())
        }) {
            let name = lookalike.kind.name();
            let message = format!(
                "Attribute {} is not ptest's #[{name}] (it resolves to {}). Add use Ptest\\{name}; or write #[\\Ptest\\{name}].",
                lookalike.class, lookalike.class
            );
            problems.push(Problem::new(
                ProblemKind::Attribute,
                message,
                vec![location(file, lookalike.line)],
            ));
        }
    }
    problems
}

/// `Ptest` の名前空間に解決されるのに、ptest の属性のどれでもない属性を全て返す。`Ptest` の名前空間は
/// ptest のものなので、`use` で取り込んでいても、テストのディレクトリで宣言されていても除かない。
pub fn unknown_ptest_problems(discovery: &Discovery) -> Vec<Problem> {
    let names: Vec<&str> = AttrKind::ALL.iter().map(|kind| kind.name()).collect();
    let mut problems = Vec::new();
    for (file, facts) in parsed(discovery) {
        for unknown in &facts.unknown_ptest {
            let message = format!(
                "Unknown ptest attribute {}. The Ptest namespace supports only {}. Correct the attribute name.",
                unknown.class,
                names.join(", ")
            );
            problems.push(Problem::new(
                ProblemKind::Attribute,
                message,
                vec![location(file, unknown.line)],
            ));
        }
    }
    problems
}
