//! ptest の属性と同じ名前なのに、`Ptest` の属性に解決されない属性の判定。

use std::collections::HashSet;

use super::{location, parsed};
use crate::discovery::Discovery;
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
                "属性 {} は ptest の #[{name}] ではありません({} に解決されます)。ptest の属性なら、ファイルに use Ptest\\{name}; を書くか、#[\\Ptest\\{name}] と書いてください。",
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
