//! 解析するソースと、そこから ptest が読む名前と値の取り出し。
//!
//! 解析器は文字列しか受け取らないので、UTF-8 として正しくないバイトは U+FFFD に置き換えて渡す。
//! 名前と値は必ずこの型を通して取り出し、置き換えた文字を含む名前や値は、UTF-8 として正しく
//! ないという誤りにする。置き換えた文字列が、名前や値として ptest の中に入ることはない。

use php_ast::Span;
use php_ast::ast::{Expr, ExprKind, StringPart};

/// 名前や値が UTF-8 として正しくない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotUtf8;

/// そのまま書いた文字列として読めない理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringError {
    /// そのまま書いた文字列(式や埋め込みを含まないもの)ではない。
    NotLiteral,
    /// ファイルに書かれたバイトか、エスケープを解釈した後の値が、UTF-8 として正しくない。
    NotUtf8,
}

/// 解析するソース。
#[derive(Debug)]
pub struct Source {
    /// 解析器に渡す文字列。正しくないバイトは U+FFFD に置き換えてある。
    text: String,
    /// `text` のうち、正しくないバイトを置き換えた U+FFFD の範囲。
    replaced: Vec<Span>,
}

impl Source {
    /// ファイルのバイト列から作る。
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut text = String::with_capacity(bytes.len());
        let mut replaced = Vec::new();
        for chunk in bytes.utf8_chunks() {
            text.push_str(chunk.valid());
            if !chunk.invalid().is_empty() {
                let start = offset(text.len());
                text.push(char::REPLACEMENT_CHARACTER);
                replaced.push(Span::new(start, offset(text.len())));
            }
        }
        Source { text, replaced }
    }

    /// 解析器と字句解析器に渡す文字列。名前や値をここから切り出してはならない。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 1つの字句の、ファイルに書かれたとおりの文字列。字句の中に正しくないバイトがあれば誤り。
    /// コメントは別の字句なので、名前の字句の範囲には入らない。
    pub fn token(&self, span: Span) -> Result<&str, NotUtf8> {
        if self
            .replaced
            .iter()
            .any(|r| r.start < span.end && span.start < r.end)
        {
            return Err(NotUtf8);
        }
        self.text
            .get(span.start as usize..span.end as usize)
            .ok_or(NotUtf8)
    }

    /// そのまま書いた文字列(式や埋め込みを含まないもの)の、エスケープを解釈した後の値。
    pub fn string(&self, expr: &Expr<'_, '_>) -> Result<String, StringError> {
        let (decoded, written): (Vec<u8>, Span) = match &expr.kind {
            ExprKind::String(value) => (value.as_bytes().to_vec(), expr.span),
            ExprKind::Nowdoc { value, .. } => (value.as_bytes().to_vec(), self.doc_body(expr.span)),
            ExprKind::Heredoc { parts, .. } => {
                let mut bytes = Vec::new();
                for part in parts.iter() {
                    match part {
                        StringPart::Literal(text) => bytes.extend_from_slice(text.as_bytes()),
                        _ => return Err(StringError::NotLiteral),
                    }
                }
                (bytes, self.doc_body(expr.span))
            }
            _ => return Err(StringError::NotLiteral),
        };
        // 値を書いた部分にファイルの正しくないバイトがあれば、解釈した値には置き換えた U+FFFD が入っている
        self.token(written)
            .map_err(|NotUtf8| StringError::NotUtf8)?;
        String::from_utf8(decoded).map_err(|_| StringError::NotUtf8)
    }
}

impl Source {
    /// heredoc と nowdoc の、値を書いた部分(開始の行と終了の行の間)。ラベルは改行を含めないので、
    /// 開始の行(`<<<ラベル`)と終了の行(字下げとラベル)は、この範囲に入らない。
    fn doc_body(&self, span: Span) -> Span {
        let Some(text) = self.text.get(span.start as usize..span.end as usize) else {
            return span;
        };
        let start = text.find('\n').map_or(text.len(), |newline| newline + 1);
        let end = text
            .rfind('\n')
            .filter(|&newline| newline >= start)
            .unwrap_or(start);
        Span::new(span.start + offset(start), span.start + offset(end))
    }
}

impl From<&str> for Source {
    fn from(text: &str) -> Self {
        Source {
            text: text.to_owned(),
            replaced: Vec::new(),
        }
    }
}

fn offset(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}
