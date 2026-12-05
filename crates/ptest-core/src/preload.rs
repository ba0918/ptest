//! `ptest mutate` の先読み: 宣言だけのファイルの判定。

use php_ast::ast::{
    ClassMember, ClassMemberKind, EnumMemberKind, Name, NamespaceBody, Stmt, StmtKind,
};
use php_ast::resolve::{NameContext, NameResolver, ResolvedName};

use crate::discovery::collect::parse;
use crate::instrument::parsable;
use crate::php_version::SyntaxVersion;

/// `source` が宣言だけのファイル(最上位に、`namespace`、`use`、`declare`、属性と修飾子の付いた名前のある
/// クラス・インターフェース・トレイト・enum・関数の宣言、`const` だけがあるファイル)なら、それを読み込む前に
/// 宣言済みになっている必要がある名前(継承元、実装するインターフェース、使うトレイトの完全修飾名。同じ
/// ファイルで宣言するものを除く)を返す。宣言だけのファイルでないか、解析できなければ `None`。
pub fn requirements(source: &[u8], syntax: SyntaxVersion) -> Option<Vec<String>> {
    let text = parsable(source);
    let arena = php_rs_parser::bumpalo::Bump::new();
    let result = parse(&arena, &text, syntax).ok()?;
    let mut judge = Judge::default();
    judge.statements(&result.program.stmts)?;
    let Judge {
        declared, needed, ..
    } = judge;
    let mut names: Vec<String> = Vec::new();
    for name in needed {
        let lower = name.to_ascii_lowercase();
        if !declared.contains(&lower) && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
    }
    Some(names)
}

/// 最上位の文を順に調べる。
#[derive(Default)]
struct Judge {
    resolver: NameResolver,
    /// このファイルで宣言するクラスなどの、完全修飾名(小文字)。
    declared: Vec<String>,
    /// 宣言済みになっている必要がある名前。
    needed: Vec<String>,
}

impl Judge {
    /// 宣言だけの文の並びなら `Some(())`。
    fn statements(&mut self, stmts: &[Stmt<'_, '_>]) -> Option<()> {
        for stmt in stmts {
            self.statement(stmt)?;
        }
        Some(())
    }

    fn statement(&mut self, stmt: &Stmt<'_, '_>) -> Option<()> {
        match &stmt.kind {
            StmtKind::Namespace(namespace) => {
                self.resolver.observe_stmt(stmt);
                if let NamespaceBody::Braced(block) = &namespace.body {
                    self.statements(&block.stmts)?;
                }
            }
            StmtKind::Use(_) => self.resolver.observe_stmt(stmt),
            // 文の形の `declare(...);` は中身を問わない。ブロックの形は、中身で判定する
            StmtKind::Declare(declare) => {
                if let Some(body) = declare.body {
                    self.statement(body)?;
                }
            }
            StmtKind::Block(block) => self.statements(&block.stmts)?,
            StmtKind::Class(class) => {
                self.declare(class.name?.as_str()?);
                if let Some(parent) = &class.extends {
                    self.need(parent);
                }
                for name in class.implements.iter() {
                    self.need(name);
                }
                self.traits(&class.body.members);
            }
            StmtKind::Interface(interface) => {
                self.declare(interface.name.as_str()?);
                for name in interface.extends.iter() {
                    self.need(name);
                }
            }
            StmtKind::Trait(declared) => {
                self.declare(declared.name.as_str()?);
                self.traits(&declared.body.members);
            }
            StmtKind::Enum(declared) => {
                self.declare(declared.name.as_str()?);
                for name in declared.implements.iter() {
                    self.need(name);
                }
                for member in declared.body.members.iter() {
                    if let EnumMemberKind::TraitUse(uses) = &member.kind {
                        for name in uses.traits.iter() {
                            self.need(name);
                        }
                    }
                }
            }
            StmtKind::Function(_) | StmtKind::Const(_) | StmtKind::Nop => {}
            // `?>` の後の改行だけなど、何も出力しないもの
            StmtKind::InlineHtml("") => {}
            _ => return None,
        }
        Some(())
    }

    fn traits(&mut self, members: &[ClassMember<'_, '_>]) {
        for member in members {
            if let ClassMemberKind::TraitUse(uses) = &member.kind {
                for name in uses.traits.iter() {
                    self.need(name);
                }
            }
        }
    }

    fn declare(&mut self, name: &str) {
        let full = match self.resolver.namespace() {
            Some(namespace) => format!("{namespace}\\{name}"),
            None => name.to_owned(),
        };
        self.declared.push(full.to_ascii_lowercase());
    }

    fn need(&mut self, name: &Name<'_, '_>) {
        if let ResolvedName::Fqn(full) = self.resolver.resolve_name(name, NameContext::Class) {
            self.needed.push(full);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn judged(source: &str) -> Option<Vec<String>> {
        requirements(source.as_bytes(), SyntaxVersion::Php85)
    }

    #[test]
    fn a_file_of_only_declarations_is_declaration_only() {
        let source = "<?php\n\
            declare(strict_types=1);\n\
            namespace App\\Model;\n\
            use App\\Base\\Entity;\n\
            use function strlen;\n\
            const LIMIT = 10;\n\
            #[\\Attribute]\n\
            final readonly class Point extends Entity { public function __construct(public int $x) {} }\n\
            abstract class Shape {}\n\
            interface Named {}\n\
            trait Loud {}\n\
            enum Suit: string { case Hearts = 'h'; }\n\
            function helper(): int { return (function () { return 1; })(); }\n";

        assert_eq!(judged(source), Some(vec!["App\\Base\\Entity".to_owned()]));
    }

    #[test]
    fn a_declare_or_a_namespace_with_a_block_is_judged_by_what_is_inside() {
        assert_eq!(
            judged("<?php\ndeclare(ticks=1) { class A {} }\nnamespace N { class B {} }\n"),
            Some(Vec::new())
        );
        assert_eq!(judged("<?php\nnamespace N { foo(); }\n"), None);
        assert_eq!(judged("<?php\ndeclare(ticks=1) { foo(); }\n"), None);
    }

    #[test]
    fn a_file_with_a_statement_that_runs_code_at_the_top_level_is_not_declaration_only() {
        for statement in [
            "if (true) { class A {} }",
            "return [];",
            "foo();",
            "require __DIR__ . '/a.php';",
            "$a = new class {};",
            "$f = function () {};",
            "$g = fn () => 1;",
            "echo 'x';",
        ] {
            assert_eq!(
                judged(&format!("<?php\nclass A {{}}\n{statement}\n")),
                None,
                "{statement}"
            );
        }
    }

    #[test]
    fn a_file_that_does_not_parse_is_not_declaration_only() {
        assert_eq!(judged("<?php\nclass {\n"), None);
    }

    #[test]
    fn parents_interfaces_and_traits_are_resolved_through_aliases_and_the_namespace() {
        let source = "<?php\n\
            namespace App;\n\
            use Lib\\Base as Parent_;\n\
            use Lib\\Contracts;\n\
            class A extends Parent_ implements Contracts\\Named, \\Countable, Local { use Shared\\Loud; }\n\
            interface I extends \\Stringable {}\n\
            enum E implements Contracts\\Named { use Shared\\Loud; case X; }\n\
            interface Local {}\n";

        let mut names = judged(source).expect("宣言だけのファイル");
        names.sort();
        names.dedup();

        assert_eq!(
            names,
            vec![
                "App\\Shared\\Loud".to_owned(),
                "Countable".to_owned(),
                "Lib\\Base".to_owned(),
                "Lib\\Contracts\\Named".to_owned(),
                "Stringable".to_owned(),
            ]
        );
    }
}
