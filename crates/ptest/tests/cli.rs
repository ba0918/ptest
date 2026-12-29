//! ptest のバイナリを実行して、引数の扱いと終了コードを確かめる。

use std::process::{Command, Output};

fn ptest(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ptest"))
        .args(args)
        .output()
        .expect("ptest のバイナリを起動できる")
}

#[test]
fn version_prints_the_package_version_and_exits_successfully() {
    let output = ptest(&["--version"]);

    assert_eq!(output.status.code(), Some(0));
    let expected = format!("ptest {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(output.stderr.is_empty());
}

#[test]
fn help_lists_the_version_option() {
    let output = ptest(&["--help"]);
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(stdout.contains("ptest --version"));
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

/// ptest のライブラリのファイル `name`(リポジトリの `php/src/`)で宣言している、`keyword` に続く名前。
fn declared(name: &str, keyword: &str) -> Vec<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../php/src")
        .join(name);
    let source = std::fs::read_to_string(&path).expect("ライブラリを読める");
    let names: Vec<String> = source
        .lines()
        .filter_map(|line| line.strip_prefix(keyword))
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect()
        })
        .collect();
    assert!(!names.is_empty(), "{name} に {keyword} が無い");
    names
}

#[test]
fn help_lists_every_attribute_and_function_of_the_library_after_the_usage() {
    let output = ptest(&["--help"]);

    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    let usage_end = stdout
        .find("ptest --help")
        .unwrap_or_else(|| panic!("{stdout}"));
    let after = &stdout[usage_end..];
    let attributes = declared("attributes.php", "final class ");
    let functions = declared("functions.php", "function ");
    for name in &attributes {
        assert!(after.contains(&format!("#[{name}")), "{name}: {stdout}");
    }
    for name in &functions {
        assert!(after.contains(&format!("{name}(")), "{name}: {stdout}");
    }
    assert!(after.contains(".ptest/lib/"), "{stdout}");
    assert!(after.contains("functions.php"), "{stdout}");
    assert!(after.contains("attributes.php"), "{stdout}");
}

#[test]
fn help_says_that_affected_cannot_follow_code_run_in_another_process() {
    let output = ptest(&["--help"]);

    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    let line = stdout
        .lines()
        .find(|line| line.starts_with("--affected"))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(line.contains("other processes"), "{stdout}");
    assert!(line.contains("php_args()"), "{stdout}");
    assert!(line.contains("process_headers()"), "{stdout}");
    assert!(line.contains("long-running CLI workers"), "{stdout}");
}
