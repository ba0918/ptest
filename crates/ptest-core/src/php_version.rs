//! 設定の `php` のコマンドにバージョンを問い合わせ、解析に使う構文バージョンを決める。

use std::path::Path;
use std::process::Command;

use crate::problem::{Problem, ProblemKind, bytes_text};

/// 解析に使う PHP の構文バージョン。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SyntaxVersion {
    Php85,
    Php86,
}

impl SyntaxVersion {
    /// パーサが対応する最新の構文。
    pub const LATEST: SyntaxVersion = SyntaxVersion::Php86;
}

/// 対応する最も古いバージョン(8.5)より古い。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooOld;

/// `php` のコマンドを `root` で起動してバージョンを得て、構文バージョンを決める。
pub fn syntax_version_of(php: &str, root: &Path) -> Result<SyntaxVersion, Problem> {
    let unavailable = |reason: String| {
        let message = format!(
            "設定の php のコマンド {php} が使えません({reason})。PHP 8.5 以降のコマンドを、ptest.toml の php に指定してください。"
        );
        Problem::new(ProblemKind::Php, message, Vec::new())
    };
    let output = Command::new(php)
        .arg("-r")
        .arg("echo PHP_VERSION;")
        .current_dir(root)
        .output()
        .map_err(|error| unavailable(format!("起動できません: {error}")))?;
    if !output.status.success() {
        return Err(unavailable(format!(
            "バージョンの問い合わせが失敗しました: {}",
            output.status
        )));
    }
    let version = bytes_text(&output.stdout);
    match syntax_for_version(&version) {
        Some(Ok(syntax)) => Ok(syntax),
        Some(Err(TooOld)) => Err(unavailable(format!(
            "バージョン {} は 8.5 より古いです",
            version.trim()
        ))),
        None => Err(unavailable(format!(
            "バージョンとして読めない出力です: 「{}」",
            version.trim()
        ))),
    }
}

/// `PHP_VERSION` の文字列から構文バージョンを決める。読めなければ `None`。
pub fn syntax_for_version(version: &str) -> Option<Result<SyntaxVersion, TooOld>> {
    let mut parts = version.trim().split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor_text = parts.next()?;
    let digits = minor_text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(minor_text.len());
    let minor: u32 = minor_text[..digits].parse().ok()?;
    Some(match (major, minor) {
        (..8, _) | (8, ..5) => Err(TooOld),
        (8, 5) => Ok(SyntaxVersion::Php85),
        (8, 6) => Ok(SyntaxVersion::Php86),
        _ => Ok(SyntaxVersion::LATEST),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture(name: &str) -> String {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/php")
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    fn here() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    #[test]
    fn syntax_version_of_this_environment_php_is_found() {
        let syntax = syntax_version_of("php", &here());

        assert!(syntax.is_ok(), "{syntax:?}");
    }

    #[test]
    fn command_that_does_not_exist_is_php_unavailable() {
        let problem = syntax_version_of("ptest-no-such-php-command", &here()).unwrap_err();

        assert_eq!(problem.kind, ProblemKind::Php);
    }

    #[test]
    fn php_older_than_8_5_is_php_unavailable() {
        let problem = syntax_version_of(&fixture("php84"), &here()).unwrap_err();

        assert_eq!(problem.kind, ProblemKind::Php);
        assert!(problem.message.contains("8.4.30"), "{problem:?}");
    }

    #[test]
    fn version_output_that_is_not_utf8_is_shown_with_its_invalid_bytes_escaped() {
        let problem = syntax_version_of(&fixture("not_utf8"), &here()).unwrap_err();

        assert_eq!(problem.kind, ProblemKind::Php);
        assert!(problem.message.contains("8.4.\\xE9"), "{problem:?}");
        assert!(!problem.message.contains('\u{FFFD}'), "{problem:?}");
    }

    #[test]
    fn command_that_fails_is_php_unavailable() {
        let problem = syntax_version_of(&fixture("failing"), &here()).unwrap_err();

        assert_eq!(problem.kind, ProblemKind::Php);
    }

    #[test]
    fn php_newer_than_the_parser_uses_the_latest_syntax() {
        let syntax = syntax_version_of(&fixture("php87"), &here());

        assert_eq!(syntax, Ok(SyntaxVersion::LATEST));
    }

    #[test]
    fn version_strings_map_to_syntax_versions() {
        assert_eq!(syntax_for_version("8.5.12"), Some(Ok(SyntaxVersion::Php85)));
        assert_eq!(
            syntax_for_version("8.5.0RC1"),
            Some(Ok(SyntaxVersion::Php85))
        );
        assert_eq!(
            syntax_for_version("8.6.0-dev"),
            Some(Ok(SyntaxVersion::Php86))
        );
        assert_eq!(
            syntax_for_version("8.6.3\n"),
            Some(Ok(SyntaxVersion::Php86))
        );
        assert_eq!(syntax_for_version("9.0.0"), Some(Ok(SyntaxVersion::LATEST)));
        assert_eq!(syntax_for_version("8.4.30"), Some(Err(TooOld)));
        assert_eq!(syntax_for_version("7.4.33"), Some(Err(TooOld)));
        assert_eq!(syntax_for_version("not a version"), None);
        assert_eq!(syntax_for_version(""), None);
    }
}
