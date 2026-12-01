//! 実行前のエラーとして報告する問題。

use std::path::{Path, PathBuf};

/// 問題の種類。出力の `kind` の値に対応する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProblemKind {
    Config,
    Php,
    /// `--coverage` で、ptest の拡張を使えない。
    Extension,
    Syntax,
    DuplicateName,
    Attribute,
    Filter,
    Usage,
    /// 準備ファイルの読み込みに失敗して、実行を中止した場合。
    Bootstrap,
    /// 本体が続けられなくなった場合。
    Internal,
}

impl ProblemKind {
    /// JSONL の `kind` に出す値。
    pub fn as_str(self) -> &'static str {
        match self {
            ProblemKind::Config => "config",
            ProblemKind::Php => "php",
            ProblemKind::Extension => "extension",
            ProblemKind::Syntax => "syntax",
            ProblemKind::DuplicateName => "duplicate_name",
            ProblemKind::Attribute => "attribute",
            ProblemKind::Filter => "filter",
            ProblemKind::Usage => "usage",
            ProblemKind::Bootstrap => "bootstrap",
            ProblemKind::Internal => "internal",
        }
    }
}

/// 問題に関係する場所。`file` は出力に使う形(プロジェクトのルートからの相対パス、外なら絶対パス)。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Location {
    pub file: PathBuf,
    pub line: u32,
}

/// 実行前のエラー1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub kind: ProblemKind,
    /// 問題の説明と直し方。
    pub message: String,
    pub locations: Vec<Location>,
    /// 実行を中止したときに、止まったプロセスが最後に出していた内容。無ければ空。標準エラー出力には
    /// もう出ているので、text 形式では繰り返さない。
    pub output: String,
}

/// 出力に書くパスの文字列。UTF-8 として正しくないバイトは、1バイトずつ `\xHH` で表す。
pub fn path_text(path: &Path) -> String {
    bytes_text(path.as_os_str().as_encoded_bytes())
}

/// 出力に書く、UTF-8 とは限らないバイト列の文字列。UTF-8 として正しくないバイトは、1バイトずつ
/// `\xHH` で表す。
pub fn bytes_text(bytes: &[u8]) -> String {
    let mut text = String::new();
    for chunk in bytes.utf8_chunks() {
        text.push_str(chunk.valid());
        for byte in chunk.invalid() {
            text.push_str(&format!("\\x{byte:02X}"));
        }
    }
    text
}

impl Problem {
    pub fn new(kind: ProblemKind, message: impl Into<String>, locations: Vec<Location>) -> Self {
        Self {
            kind,
            message: message.into(),
            locations,
            output: String::new(),
        }
    }
}
