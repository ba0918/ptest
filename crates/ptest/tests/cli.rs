//! ptest のバイナリを実行して、引数の扱いと終了コードを確かめる。

use std::process::{Command, Output};

fn ptest(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ptest"))
        .args(args)
        .output()
        .expect("ptest のバイナリを起動できる")
}

#[test]
fn unknown_option_exits_with_2() {
    let output = ptest(&["list", "--bogus"]);

    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn unknown_format_value_exits_with_2() {
    let output = ptest(&["list", "--format", "xml"]);

    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn usage_error_with_jsonl_format_is_an_error_line_on_stdout() {
    let output = ptest(&["list", "--format", "jsonl", "--bogus"]);

    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "stdout: {stdout}");
    let line: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(line["type"], "error");
    assert_eq!(line["kind"], "usage");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn option_that_is_not_utf8_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;
    let output = Command::new(env!("CARGO_BIN_EXE_ptest"))
        .args(["list", "--format", "jsonl"])
        .arg(std::ffi::OsStr::from_bytes(b"--bog\xE9"))
        .output()
        .expect("ptest のバイナリを起動できる");

    let stdout = String::from_utf8(output.stdout).unwrap();
    let line: serde_json::Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert_eq!(line["kind"], "usage");
    assert!(!stdout.contains('\u{FFFD}'), "{stdout}");
    assert_eq!(output.status.code(), Some(2));
}
