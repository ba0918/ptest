//! コマンドライン引数の読み取り。

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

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
        return Err(format!(
            "知らないサブコマンド {} です。",
            subcommand.to_string_lossy()
        ));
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
        let Some(option) = arg.to_str().filter(|a| a.starts_with('-')) else {
            list.paths.push(PathBuf::from(arg));
            continue;
        };
        let mut value = || {
            iter.next()
                .ok_or_else(|| format!("{option} に値がありません。"))
        };
        match option {
            "--filter" => list.filter = Some(value()?.to_string_lossy().into_owned()),
            "--format" => {
                let value = value()?;
                list.format = format_value(value).ok_or_else(|| {
                    format!(
                        "--format の値 {} は使えません。text か jsonl を指定してください。",
                        value.to_string_lossy()
                    )
                })?;
            }
            _ => return Err(format!("知らないオプション {option} です。")),
        }
    }
    Ok(list)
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
