//! PHP のソースの色付け。

use php_lexer::{TokenKind, lex_all};
use ptest_core::instrument::parsable;

use super::page::escape;

/// 予約語と、型と定数の名前のうち、語の色を付けるもの。
const WORDS: [&str; 92] = [
    "abstract",
    "and",
    "array",
    "as",
    "bool",
    "break",
    "callable",
    "case",
    "catch",
    "class",
    "clone",
    "const",
    "continue",
    "declare",
    "default",
    "die",
    "do",
    "echo",
    "else",
    "elseif",
    "empty",
    "enddeclare",
    "endfor",
    "endforeach",
    "endif",
    "endswitch",
    "endwhile",
    "enum",
    "eval",
    "exit",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "fn",
    "for",
    "foreach",
    "from",
    "function",
    "global",
    "goto",
    "if",
    "implements",
    "include",
    "include_once",
    "instanceof",
    "insteadof",
    "int",
    "interface",
    "isset",
    "iterable",
    "list",
    "match",
    "mixed",
    "namespace",
    "never",
    "new",
    "null",
    "object",
    "or",
    "parent",
    "print",
    "private",
    "protected",
    "public",
    "readonly",
    "require",
    "require_once",
    "return",
    "self",
    "static",
    "string",
    "switch",
    "throw",
    "trait",
    "true",
    "try",
    "unset",
    "use",
    "var",
    "void",
    "while",
    "xor",
    "yield",
    "__class__",
    "__dir__",
    "__file__",
    "__function__",
    "__line__",
    "__method__",
    "__namespace__",
];

/// 行ごとの HTML。行は改行で分け、最後の改行の後の空の行は含めない。
pub fn lines(source: &[u8]) -> Vec<String> {
    let text = parsable(source);
    let (tokens, _) = lex_all(&text);
    let mut out = Lines::default();
    let mut at = 0;
    let mut before = [TokenKind::Eof; 2];
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if token.kind == TokenKind::Eof {
            break;
        }
        let start = token.span.start as usize;
        let mut end = token.span.end as usize;
        index += 1;
        let class = if token.kind != TokenKind::InlineHtml && is_name(&text[start..end]) {
            // 名前空間の付いた名前は、1つの名前として扱う
            while let Some(next) = tokens.get(index)
                && next.span.start as usize == end
                && (next.kind == TokenKind::Backslash
                    || (text[..end].ends_with('\\') && is_name(&text[end..next.span.end as usize])))
            {
                end = next.span.end as usize;
                index += 1;
            }
            let called = tokens
                .get(index)
                .is_some_and(|t| t.kind == TokenKind::LeftParen);
            name_class(&text[start..end], before, called)
        } else {
            class_of(token.kind)
        };
        out.push(&source[at..start], "");
        out.push(&source[start..end], class);
        at = end;
        if !token.kind.is_comment() {
            before = [before[1], token.kind];
        }
    }
    out.push(&source[at..], "");
    out.finish(source)
}

/// 語か、語の並びの1つか(予約語は、字句解析が別の種類にする)。
fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphabetic() || c == '_' || !c.is_ascii())
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || !c.is_ascii())
}

fn name_class(name: &str, before: [TokenKind; 2], called: bool) -> &'static str {
    let declares = |kind| {
        matches!(
            kind,
            TokenKind::Class | TokenKind::Interface | TokenKind::Trait | TokenKind::Function
        )
    };
    match before {
        [
            _,
            TokenKind::Arrow | TokenKind::NullsafeArrow | TokenKind::DoubleColon,
        ] => {
            if called {
                "tf"
            } else {
                "tv"
            }
        }
        [_, kind] if declares(kind) => "tf",
        [TokenKind::Function, TokenKind::Ampersand] => "tf",
        _ if WORDS.iter().any(|word| name.eq_ignore_ascii_case(word)) => "tk",
        _ if called => "tf",
        _ => "",
    }
}

fn class_of(kind: TokenKind) -> &'static str {
    match kind {
        TokenKind::OpenTag | TokenKind::CloseTag => "tk",
        TokenKind::Variable => "tv",
        TokenKind::SingleQuotedString
        | TokenKind::DoubleQuotedString
        | TokenKind::BacktickString
        | TokenKind::Heredoc
        | TokenKind::Nowdoc => "ts",
        TokenKind::FloatLiteral
        | TokenKind::FloatLiteralSimple
        | TokenKind::FloatLiteralLeadingDot
        | TokenKind::HexIntLiteral
        | TokenKind::BinIntLiteral
        | TokenKind::OctIntLiteral
        | TokenKind::OctIntLiteralNew
        | TokenKind::IntLiteral => "tn",
        _ if kind.is_comment() => "tc",
        _ => "",
    }
}

#[derive(Default)]
struct Lines {
    done: Vec<String>,
    current: String,
}

impl Lines {
    /// `bytes` を、色の種類 `class`(無ければ空)で足す。
    fn push(&mut self, bytes: &[u8], class: &str) {
        for (index, part) in bytes.split(|&b| b == b'\n').enumerate() {
            if index > 0 {
                self.done.push(std::mem::take(&mut self.current));
            }
            let part = plain(part);
            if part.is_empty() {
                continue;
            }
            if class.is_empty() {
                self.current.push_str(&part);
            } else {
                self.current
                    .push_str(&format!("<span class=\"{class}\">{part}</span>"));
            }
        }
    }

    fn finish(mut self, source: &[u8]) -> Vec<String> {
        if source.last().is_some_and(|&b| b != b'\n') {
            self.done.push(self.current);
        }
        self.done
    }
}

/// 色を付けない、1行の一部の HTML。UTF-8 として読めないバイトは置き換えの文字にする。
pub fn plain(line: &[u8]) -> String {
    escape(&String::from_utf8_lossy(line).replace('\r', ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_coloured_by_what_they_are_used_for() {
        let shown = lines(
            b"<?php\nfinal class A { function &b(): ?int { return \\N\\f(true) + $x->y->z() + C::D; } }",
        );
        assert_eq!(
            shown[1],
            "<span class=\"tk\">final</span> <span class=\"tk\">class</span> <span class=\"tf\">A</span> { \
             <span class=\"tk\">function</span> &amp;<span class=\"tf\">b</span>(): ?<span class=\"tk\">int</span> { \
             <span class=\"tk\">return</span> \\<span class=\"tf\">N\\f</span>(<span class=\"tk\">true</span>) + \
             <span class=\"tv\">$x</span>-&gt;<span class=\"tv\">y</span>-&gt;<span class=\"tf\">z</span>() + \
             C::<span class=\"tv\">D</span>; } }"
        );
    }

    #[test]
    fn a_source_the_lexer_rejects_keeps_every_byte() {
        for source in [&b"<?php\n$a = 'open\n\xff /* "[..], b"", b"\n\n", b"a\r\nb"] {
            let text = String::from_utf8_lossy(source).replace('\r', "");
            let shown = lines(source);
            let bare: Vec<String> = shown
                .iter()
                .map(|line| {
                    line.split('<')
                        .map(|part| part.split_once('>').map_or(part, |(_, rest)| rest))
                        .collect::<String>()
                })
                .collect();
            let expected: Vec<String> = text.lines().map(escape).collect();
            assert_eq!(bare, expected);
        }
    }
}
