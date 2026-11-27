//! コマンドライン引数の読み取り。

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use ptest_core::problem::bytes_text;

const USAGE: &str = "使い方: ptest list [パス...] [--filter <文字列>] [--format <text|jsonl>]";

/// 出力の形式(`--format`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Text,
    Jsonl,
}

/// `ptest list` の引数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListArgs {
    pub paths: Vec<PathBuf>,
    pub filter: Option<String>,
    pub format: Format,
}

/// 読み取ったサブコマンド。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    List(ListArgs),
}

/// 引数の誤り。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError {
    /// 問題の説明と直し方。
    pub message: String,
    /// 誤りを出す形式。引数から `--format jsonl` が読み取れたときだけ JSONL。
    pub format: Format,
}

/// プログラム名を除いた引数を読む。
pub fn parse(args: &[OsString]) -> Result<Command, UsageError> {
    parse_command(args).map_err(|message| UsageError {
        message: format!("{message}\n{USAGE}"),
        format: requested_format(args),
    })
}

fn parse_command(args: &[OsString]) -> Result<Command, String> {
    let Some((subcommand, rest)) = args.split_first() else {
        return Err("サブコマンドがありません。".to_owned());
    };
    if subcommand != "list" {
        return Err(format!("知らないサブコマンド {} です。", text(subcommand)));
    }
    parse_list(rest).map(Command::List)
}

fn parse_list(args: &[OsString]) -> Result<ListArgs, String> {
    let mut list = ListArgs {
        paths: Vec::new(),
        filter: None,
        format: Format::Text,
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        // パスは UTF-8 とは限らないので、そのまま使う
        if !arg.as_encoded_bytes().starts_with(b"-") {
            list.paths.push(PathBuf::from(arg));
            continue;
        }
        let option = text(arg);
        let mut value = || {
            iter.next()
                .ok_or_else(|| format!("{option} に値がありません。"))
        };
        match option.as_str() {
            "--filter" => {
                let value = value()?;
                let filter = value.to_str().ok_or_else(|| {
                    format!(
                        "--filter の値 {} は UTF-8 として正しくありません。テストの ID の一部を UTF-8 で指定してください。",
                        text(value)
                    )
                })?;
                list.filter = Some(filter.to_owned());
            }
            "--format" => {
                let value = value()?;
                list.format = format_value(value).ok_or_else(|| {
                    format!(
                        "--format の値 {} は使えません。text か jsonl を指定してください。",
                        text(value)
                    )
                })?;
            }
            _ => return Err(format!("知らないオプション {option} です。")),
        }
    }
    Ok(list)
}

/// メッセージに書く引数の文字列。UTF-8 として正しくないバイトは `\xHH` で表す。
fn text(arg: &OsStr) -> String {
    bytes_text(arg.as_encoded_bytes())
}

fn format_value(value: &OsStr) -> Option<Format> {
    match value.to_str()? {
        "text" => Some(Format::Text),
        "jsonl" => Some(Format::Jsonl),
        _ => None,
    }
}

/// 引数の読み取りに失敗したときに、`--format jsonl` が指定されていたかを探す。
/// 最後に指定された値を使う。値が読めなければ text とする。
fn requested_format(args: &[OsString]) -> Format {
    let mut format = Format::Text;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--format"
            && let Some(value) = iter.next()
        {
            format = format_value(value).unwrap_or(Format::Text);
        }
    }
    format
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn reads_paths_filter_and_format_of_list() {
        let parsed = parse(&args(&[
            "list",
            "tests/a",
            "--filter",
            "cart",
            "tests/b.php",
            "--format",
            "jsonl",
        ]));

        assert_eq!(
            parsed,
            Ok(Command::List(ListArgs {
                paths: vec![PathBuf::from("tests/a"), PathBuf::from("tests/b.php")],
                filter: Some("cart".to_owned()),
                format: Format::Jsonl,
            }))
        );
    }

    #[test]
    fn run_is_an_unknown_subcommand() {
        let parsed = parse(&args(&["run"]));

        assert!(parsed.is_err());
    }

    #[test]
    fn option_without_its_value_is_a_usage_error() {
        assert!(parse(&args(&["list", "--filter"])).is_err());
        assert!(parse(&args(&["list", "--format"])).is_err());
    }

    #[test]
    fn missing_subcommand_is_a_usage_error() {
        assert!(parse(&args(&[])).is_err());
    }

    fn os(bytes: &[u8]) -> OsString {
        use std::os::unix::ffi::OsStrExt;
        OsStr::from_bytes(bytes).to_owned()
    }

    #[test]
    fn path_argument_that_is_not_utf8_keeps_its_bytes() {
        let parsed = parse(&[os(b"list"), os(b"tests/caf\xE9.php")]);

        let Ok(Command::List(list)) = parsed else {
            panic!("{parsed:?}");
        };
        assert_eq!(list.paths, vec![PathBuf::from(os(b"tests/caf\xE9.php"))]);
    }

    #[test]
    fn argument_that_is_not_utf8_where_text_is_expected_is_a_usage_error_showing_the_bytes() {
        for args in [
            vec![os(b"l\xE9st")],
            vec![os(b"list"), os(b"--bog\xE9")],
            vec![os(b"list"), os(b"-\xE9")],
            vec![os(b"list"), os(b"--filter"), os(b"a\xE9")],
            vec![os(b"list"), os(b"--format"), os(b"js\xE9")],
        ] {
            let error = parse(&args).unwrap_err();

            assert!(error.message.contains("\\xE9"), "{args:?}: {error:?}");
            assert!(!error.message.contains('\u{FFFD}'), "{args:?}: {error:?}");
        }
    }

    #[test]
    fn usage_error_is_jsonl_only_when_jsonl_format_was_given() {
        let error = |list: &[&str]| parse(&args(list)).unwrap_err().format;

        assert_eq!(
            error(&["list", "--format", "jsonl", "--bogus"]),
            Format::Jsonl
        );
        assert_eq!(error(&["list", "--bogus"]), Format::Text);
        assert_eq!(error(&["list", "--format", "xml"]), Format::Text);
        assert_eq!(error(&["run", "--format", "jsonl"]), Format::Jsonl);
    }
}
