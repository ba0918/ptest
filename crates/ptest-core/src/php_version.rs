//! 設定の `php` のコマンドに、バージョンと Xdebug の有効なモードを問い合わせ、解析に使う構文バージョンと、
//! ワーカーの `XDEBUG_MODE` を決める。

use std::io;
use std::path::Path;
use std::process::Command;

use crate::problem::{Problem, ProblemKind, RESOURCE_LIMIT_HINT, bytes_text, is_resource_limit};

/// 答えの前に出す印。起動時の警告は、答えと同じ標準出力に出る。
const MARK: &str = "\0ptest-php-version\0";

/// 印の後に、1行目にバージョン、2行目に Xdebug の有効なモードをカンマ区切りで出し(Xdebug が無ければ空)、NUL で
/// 終える。起動時の警告を最初の出力の後に出す php(parallel の拡張を読み込んだ PHP 8.6 で確認)があるので、印の前に
/// `flush()` で警告を出させる。`disable_functions` で使えなければ呼ばない。
pub(crate) const QUERY: &str = r#"if (function_exists('flush')) {
    flush();
}
echo "\0ptest-php-version\0", PHP_VERSION, "\n", function_exists('xdebug_info') ? implode(',', xdebug_info('mode')) : '', "\0";"#;

/// 設定の `php` に問い合わせて分かったこと。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhpFacts {
    pub syntax: SyntaxVersion,
    /// Xdebug の、実際に有効なモード(環境変数 `XDEBUG_MODE` と ini の設定を反映したもの)。Xdebug が
    /// 入っていないか、どのモードも有効でなければ空。
    pub xdebug_modes: Vec<String>,
    /// 問い合わせた `PHP_VERSION` の文字列(前後の空白を除く)。
    pub version: String,
}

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
    inspect(php, root).map(|facts| facts.syntax)
}

/// `php` のコマンドを `root` で1回起動して、バージョンと Xdebug の有効なモードを得る。
pub fn inspect(php: &str, root: &Path) -> Result<PhpFacts, Problem> {
    let unavailable = |reason: String| php_problem(php, &reason, CONFIG_HINT);
    let output = Command::new(php)
        .arg("-r")
        .arg(QUERY)
        .current_dir(root)
        .output()
        .map_err(|error| spawn_problem(php, &error))?;
    if !output.status.success() {
        return Err(unavailable(format!(
            "version check failed: {}",
            output.status
        )));
    }
    parse(php, &output.stdout)
}

/// 最後の印の後から、答えの終わりの NUL まで。印が無ければ `None`。
pub(crate) fn marked_answer(stdout: &[u8]) -> Option<&[u8]> {
    let mark = MARK.as_bytes();
    let at = stdout.windows(mark.len()).rposition(|w| w == mark)?;
    stdout[at + mark.len()..].split(|&b| b == 0).next()
}

/// 問い合わせの答えを読む。印が無ければ、バージョンだけを出すラッパーの答えとして、出力の全体を読む。
pub(crate) fn parse(php: &str, stdout: &[u8]) -> Result<PhpFacts, Problem> {
    let unavailable = |reason: String| php_problem(php, &reason, CONFIG_HINT);
    let answer = bytes_text(marked_answer(stdout).unwrap_or(stdout));
    let (version, xdebug_modes) = split_answer(&answer);
    match syntax_for_version(version) {
        Some(Ok(syntax)) => Ok(PhpFacts {
            syntax,
            xdebug_modes,
            version: version.trim().to_owned(),
        }),
        Some(Err(TooOld)) => Err(unavailable(format!(
            "version {} is older than 8.5",
            version.trim()
        ))),
        None => Err(unavailable(format!(
            "cannot parse version output: '{}'",
            version.trim()
        ))),
    }
}

/// 設定の `php` が使えないときに勧めること。
const CONFIG_HINT: &str = "Set php in ptest.toml to PHP 8.5 or later.";

/// 設定の `php` のコマンドが使えない問題。`reason` は使えない理由、`hint` は利用者に勧めること。
fn php_problem(php: &str, reason: &str, hint: &str) -> Problem {
    let message = format!("Cannot use the configured PHP command {php} ({reason}). {hint}");
    Problem::new(ProblemKind::Php, message, Vec::new())
}

/// `php` のコマンドを起動できなかった問題。資源の制限で起動できなかったのなら、設定を直しても起動できない
/// ので、制限の確認を勧める。
fn spawn_problem(php: &str, error: &io::Error) -> Problem {
    let hint = if is_resource_limit(error) {
        RESOURCE_LIMIT_HINT
    } else {
        CONFIG_HINT
    };
    php_problem(php, &format!("cannot start: {error}"), hint)
}

/// 問い合わせの答えを、バージョンと Xdebug の有効なモードに分ける。モードの行が無ければ、モードは空。
fn split_answer(answer: &str) -> (&str, Vec<String>) {
    let (version, modes) = answer.split_once('\n').unwrap_or((answer, ""));
    let modes = modes
        .trim()
        .split(',')
        .filter(|mode| !mode.is_empty())
        .map(str::to_owned)
        .collect();
    (version, modes)
}

/// ワーカーの環境変数 `XDEBUG_MODE` にする値。有効なモードに `develop` があれば、それを除いたもの
/// (除くと空なら `off`)。`develop` が無ければ `None`(環境変数に触らない)。
pub fn worker_xdebug_mode(modes: &[String]) -> Option<String> {
    if !modes.iter().any(|mode| mode == "develop") {
        return None;
    }
    let rest: Vec<&str> = modes
        .iter()
        .map(String::as_str)
        .filter(|&mode| mode != "develop")
        .collect();
    Some(if rest.is_empty() {
        "off".to_owned()
    } else {
        rest.join(",")
    })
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
    fn php_that_cannot_start_for_a_resource_limit_points_at_the_limit_not_the_setting() {
        // EAGAIN(プロセスの数の制限)、EMFILE(開けるファイルの数の制限)
        for errno in [11, 24] {
            let error = io::Error::from_raw_os_error(errno);

            let problem = spawn_problem("php", &error);

            assert_eq!(problem.kind, ProblemKind::Php);
            assert_eq!(
                problem.message,
                format!(
                    "Cannot use the configured PHP command php (cannot start: {error}). Check memory and process limits (e.g. ulimit)."
                )
            );
        }
    }

    #[test]
    fn php_that_cannot_start_because_it_is_missing_points_at_the_setting() {
        let error = io::Error::from_raw_os_error(2);

        let problem = spawn_problem("php", &error);

        assert_eq!(problem.kind, ProblemKind::Php);
        assert_eq!(
            problem.message,
            format!(
                "Cannot use the configured PHP command php (cannot start: {error}). Set php in ptest.toml to PHP 8.5 or later."
            )
        );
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

    fn modes(modes: &[&str]) -> Vec<String> {
        modes.iter().map(|&m| m.to_owned()).collect()
    }

    #[test]
    fn answer_of_only_a_version_has_no_xdebug_modes() {
        assert_eq!(split_answer("8.5.12"), ("8.5.12", Vec::new()));
        assert_eq!(split_answer("8.5.12\n"), ("8.5.12", Vec::new()));
    }

    #[test]
    fn answer_lists_the_xdebug_modes_after_the_version() {
        assert_eq!(
            split_answer("8.5.12\ndebug,develop"),
            ("8.5.12", modes(&["debug", "develop"]))
        );
        assert_eq!(
            split_answer("8.5.12\ncoverage\n"),
            ("8.5.12", modes(&["coverage"]))
        );
    }

    /// 起動時の警告。php が標準出力へ、前後に改行を付けて出す。
    const STARTUP_WARNING: &str =
        "\nWarning: PHP Startup: Unable to load dynamic library '/x.so' in Unknown on line 0\n";

    #[test]
    fn startup_warning_before_the_answer_is_ignored() {
        let stdout = format!("{STARTUP_WARNING}\0ptest-php-version\08.5.12\ncoverage\0");

        let facts = parse("php", stdout.as_bytes()).expect("バージョンを読める");

        assert_eq!(facts.version, "8.5.12");
        assert_eq!(facts.xdebug_modes, modes(&["coverage"]));
    }

    #[test]
    fn output_after_the_end_of_the_answer_is_not_read_as_xdebug_modes() {
        let stdout = "\0ptest-php-version\08.5.12\n\0\0ptest-extension-probe\0cli\0";

        let facts = parse("php", stdout.as_bytes()).expect("バージョンを読める");

        assert_eq!(facts.version, "8.5.12");
        assert_eq!(facts.xdebug_modes, modes(&[]));
    }

    #[test]
    fn output_without_the_mark_is_read_as_the_answer_itself() {
        let facts = parse("php", b"8.5.12\ncoverage").expect("バージョンを読める");

        assert_eq!(facts.version, "8.5.12");
        assert_eq!(facts.xdebug_modes, modes(&["coverage"]));
    }

    #[test]
    fn worker_xdebug_mode_is_the_modes_without_develop() {
        let mode = |list: &[&str]| worker_xdebug_mode(&modes(list));

        assert_eq!(mode(&["develop"]), Some("off".to_owned()));
        assert_eq!(mode(&["debug", "develop"]), Some("debug".to_owned()));
        assert_eq!(
            mode(&["coverage", "develop", "trace"]),
            Some("coverage,trace".to_owned())
        );
    }

    #[test]
    fn worker_xdebug_mode_is_left_alone_without_develop() {
        let mode = |list: &[&str]| worker_xdebug_mode(&modes(list));

        assert_eq!(mode(&[]), None);
        assert_eq!(mode(&["coverage"]), None);
        assert_eq!(mode(&["debug", "trace"]), None);
    }
}
