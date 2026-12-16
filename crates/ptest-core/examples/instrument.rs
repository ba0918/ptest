//! 開発用: ディレクトリ以下の `.php` を全て計装して、別のディレクトリの同じ相対パスに書き出す。
//!
//! `cargo run -p ptest-core --release --example instrument -- <入力のディレクトリ> <出力のディレクトリ>`
//!
//! ファイルごとに、記録のキーの基準の番号(キーは基準の番号に行を足した整数)と、通過記録を置いた行の
//! 数を、最後に合計を標準出力に出す。基準の番号は、読めたファイルに、見つけた順に割り当てる。読めないファイルと解析できない
//! ファイルは、パスと理由を標準エラー出力に出して続け、1つでもあれば終了コード 1 で終わる。構文
//! バージョンは、テストの発見と同じく、`php` のコマンドのバージョンで決める。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use ptest_core::discovery::files::php_files;
use ptest_core::instrument::{
    InstrumentError, Instrumenter, KeySpace, line_count, with_instrumenter,
};
use ptest_core::php_version::{SyntaxVersion, syntax_version_of};

fn main() -> ExitCode {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [input, output] = args.as_slice() else {
        eprintln!("Usage: instrument <input-dir> <output-dir>");
        return ExitCode::from(2);
    };
    let syntax = match syntax_version_of("php", input) {
        Ok(syntax) => syntax,
        Err(problem) => {
            eprintln!("{}", problem.message);
            return ExitCode::from(2);
        }
    };
    match run(input, output, syntax, &mut io::stdout(), &mut io::stderr()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("Cannot run instrument: {error}");
            ExitCode::from(2)
        }
    }
}

/// `input` 以下の `.php` を計装して `output` の下に書き出し、ファイルごとの基準の番号と記録の数、合計を `out` に、
/// 失敗したファイルを `err` に書く。失敗が無ければ真。計装は、解析用のスレッド1つで全てのファイルを行う。
fn run(
    input: &Path,
    output: &Path,
    syntax: SyntaxVersion,
    out: &mut (dyn Write + Send),
    err: &mut (dyn Write + Send),
) -> io::Result<bool> {
    with_instrumenter(|instrumenter| {
        instrument_tree(instrumenter, input, output, syntax, out, err)
    })?
}

fn instrument_tree(
    instrumenter: &Instrumenter,
    input: &Path,
    output: &Path,
    syntax: SyntaxVersion,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> io::Result<bool> {
    let started = Instant::now();
    let (files, walk_errors) = php_files(input, &[PathBuf::from(".")]);
    let mut failures = walk_errors.len();
    for walk_error in &walk_errors {
        writeln!(err, "{}: {}", walk_error.path.display(), walk_error.message)?;
    }
    let (mut written, mut lines) = (0, 0);
    let mut space = KeySpace::new();
    for file in &files {
        let path = file.path.display();
        // 失敗の理由は、パスの後ろに続ける形(`:行: 説明` か `: 説明`)にする
        let result = match &file.unreadable {
            Some(reason) => Err(format!(": {reason}")),
            None => fs::read(&file.absolute).map_err(|error| format!(": {error}")),
        }
        .and_then(|bytes| {
            let keys = space.reserve(line_count(&bytes)).map_err(|error| {
                format!(
                    ": Coverage key exceeds 32 bits (previous lines: {}, lines in this file: {})",
                    error.reserved, error.lines
                )
            })?;
            let instrumented = instrumenter
                .instrument(&bytes, syntax, &keys)
                .map_err(|error| match error {
                    InstrumentError::Syntax(error) => format!(":{}: {}", error.line, error.message),
                    other => format!(": {other:?}"),
                })?;
            Ok((keys.base(), instrumented))
        })
        .and_then(|(base, instrumented)| {
            let target = output.join(&file.path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|error| format!(": {error}"))?;
            }
            fs::write(&target, &instrumented.source).map_err(|error| format!(": {error}"))?;
            Ok((base, instrumented.lines.len()))
        });
        match result {
            Ok((base, count)) => {
                writeln!(out, "{path}\t{base}\t{count}")?;
                written += 1;
                lines += count;
            }
            Err(reason) => {
                writeln!(err, "{path}{reason}")?;
                failures += 1;
            }
        }
    }
    writeln!(
        out,
        "Total: files written: {written}, lines tracked: {lines}, failed files: {failures}, {} ms",
        started.elapsed().as_millis()
    )?;
    Ok(failures == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    use ptest_core::php_version::SyntaxVersion;

    fn write(root: &Path, relative: &str, text: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
        fs::write(path, text).expect("ファイルを書ける");
    }

    fn run_on(input: &Path, output: &Path) -> (bool, String, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let ok = run(input, output, SyntaxVersion::Php85, &mut out, &mut err).expect("書ける");
        (
            ok,
            String::from_utf8(out).expect("UTF-8"),
            String::from_utf8(err).expect("UTF-8"),
        )
    }

    #[test]
    fn every_php_file_is_written_to_the_same_relative_path_with_its_record_count_and_a_total() {
        let input = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let output = tempfile::tempdir().expect("一時ディレクトリを作れる");
        write(
            input.path(),
            "a.php",
            "<?php\nfunction f() {\n    return 1;\n}\n",
        );
        write(
            input.path(),
            "sub/b.php",
            "<?php\nfunction g() {\n    echo 1;\n    echo 2;\n}\n",
        );
        write(input.path(), "notes.txt", "not php");

        let (ok, out, err) = run_on(input.path(), output.path());

        assert!(ok, "{err}");
        assert_eq!(err, "");
        let lines: Vec<&str> = out.lines().collect();
        // a.php は 5 行なので、b.php の基準の番号は 5
        assert_eq!(lines[..2], ["a.php\t0\t1", "sub/b.php\t5\t2"]);
        assert!(
            lines[2].starts_with("Total: files written: 2, lines tracked: 3, failed files: 0"),
            "{out}"
        );
        let written = fs::read_to_string(output.path().join("sub/b.php")).expect("書き出してある");
        assert!(
            written.contains("Coverage::$hits[9]=1;") && !written.contains("__FILE__"),
            "{written}"
        );
        assert!(!output.path().join("notes.txt").exists());
    }

    #[test]
    fn files_that_cannot_be_read_or_parsed_are_reported_and_the_others_are_still_written() {
        let input = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let output = tempfile::tempdir().expect("一時ディレクトリを作れる");
        write(
            input.path(),
            "broken.php",
            "<?php\nfunction f() {\n    $a = ;\n}\n",
        );
        std::os::unix::fs::symlink(
            input.path().join("missing"),
            input.path().join("dangling.php"),
        )
        .expect("リンクを作れる");
        write(
            input.path(),
            "good.php",
            "<?php\nfunction g() {\n    return 1;\n}\n",
        );

        let (ok, out, err) = run_on(input.path(), output.path());

        assert!(!ok);
        let errors: Vec<&str> = err.lines().collect();
        assert_eq!(errors.len(), 2, "{err}");
        assert!(errors[0].starts_with("broken.php:3: "), "{err}");
        assert!(errors[1].starts_with("dangling.php: "), "{err}");
        // 解析できない broken.php(5 行)にも範囲を予約した後なので、基準の番号は 5
        assert!(out.starts_with("good.php\t5\t1\n"), "{out}");
        assert!(
            out.contains("Total: files written: 1, lines tracked: 1, failed files: 2"),
            "{out}"
        );
        assert!(output.path().join("good.php").exists());
    }
}
