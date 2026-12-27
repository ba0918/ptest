//! 実行前のエラーとして報告する問題。

use std::path::{Path, PathBuf};

/// 問題の種類。出力の `kind` の値に対応する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProblemKind {
    Config,
    Php,
    /// `--coverage` で、ptest の拡張を使えない。
    Extension,
    /// `ptest setup` で、拡張をビルドできないか、ビルドした拡張を読み込めない。
    Build,
    Syntax,
    DuplicateName,
    Attribute,
    Filter,
    Usage,
    /// 準備ファイルの読み込みに失敗して、実行を中止した場合。
    Bootstrap,
    /// 本体が続けられなくなった場合。
    Internal,
    /// `ptest mutate` の `--since` で、git を使えない。
    Git,
    /// 確認済みの記録のファイルを読めない、または形が正しくない。
    Accepted,
    /// `ptest coverage` で、今見つかるテストに、使える記録が1件も無い。
    NoCoverage,
    /// 同じプロジェクトで、別の計装する実行が `.ptest/share/` のロックを持っている。
    Locked,
    /// 別のプロセスの記録が、今回の計装と食い違うか、返ってこない。
    Process,
}

impl ProblemKind {
    /// JSONL の `kind` に出す値。
    pub fn as_str(self) -> &'static str {
        match self {
            ProblemKind::Config => "config",
            ProblemKind::Php => "php",
            ProblemKind::Extension => "extension",
            ProblemKind::Build => "build",
            ProblemKind::Syntax => "syntax",
            ProblemKind::DuplicateName => "duplicate_name",
            ProblemKind::Attribute => "attribute",
            ProblemKind::Filter => "filter",
            ProblemKind::Usage => "usage",
            ProblemKind::Bootstrap => "bootstrap",
            ProblemKind::Internal => "internal",
            ProblemKind::Git => "git",
            ProblemKind::Accepted => "accepted",
            ProblemKind::NoCoverage => "no_coverage",
            ProblemKind::Locked => "locked",
            ProblemKind::Process => "process",
        }
    }
}

/// 問題に関係する場所。`file` は出力に使う形(プロジェクトのルートからの相対パス、外なら絶対パス)。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Location {
    pub file: PathBuf,
    pub line: u32,
}

/// 実行を止めない通知1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// JSONL の `kind` の値。
    pub kind: &'static str,
    pub message: String,
    pub locations: Vec<Location>,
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

    pub fn without_location(kind: ProblemKind, message: impl Into<String>) -> Self {
        Self::new(kind, message, Vec::new())
    }
}

/// 資源の制限で php を起動できなかったときに、設定の php の代わりに確認を勧めること。
pub const RESOURCE_LIMIT_HINT: &str = "Check memory and process limits (e.g. ulimit).";

/// Linux の errno。本体は libc に依存しないので、値で持つ。
const EAGAIN: i32 = 11;
const ENOMEM: i32 = 12;
const ENFILE: i32 = 23;
const EMFILE: i32 = 24;

/// `error` が、設定の誤りではなく、資源の制限(プロセスの数、メモリ、開けるファイルの数)で起きたか。
/// これらは `ErrorKind` では見分けられないものがある(EMFILE、ENFILE)ので、errno で見分ける。
pub fn is_resource_limit(error: &std::io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(EAGAIN | ENOMEM | ENFILE | EMFILE)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Error;

    #[test]
    fn process_memory_and_open_file_limits_are_resource_limits() {
        for errno in [EAGAIN, ENOMEM, ENFILE, EMFILE] {
            assert!(
                is_resource_limit(&Error::from_raw_os_error(errno)),
                "{errno}"
            );
        }
    }

    #[test]
    fn missing_command_or_permission_is_not_a_resource_limit() {
        // ENOENT、EACCES
        for errno in [2, 13] {
            assert!(
                !is_resource_limit(&Error::from_raw_os_error(errno)),
                "{errno}"
            );
        }
        assert!(!is_resource_limit(&Error::other("not from the OS")));
    }
}
