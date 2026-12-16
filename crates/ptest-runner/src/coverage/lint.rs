//! PHP による計装済みファイルの構文検査と、失敗したファイルの再検査。
use super::Setup;
use crate::worker::php_command;
use ptest_core::parallel;
use ptest_core::problem::{
    Location, Problem, ProblemKind, RESOURCE_LIMIT_HINT, bytes_text, is_resource_limit, path_text,
};
use std::io;
use std::path::Path;
/// `php -l` の1回の起動で確かめるファイルの数の上限(コマンドラインの長さに収めるため)。
const LINT_BATCH: usize = 500;

/// 計装済みコード `files`(計装の対象と同じ順)を、`php -n -l` で確かめる。複数のファイルを1回で渡し、
/// `processes` 個まで同時に動かす。元のファイルも php がコンパイルできないファイルの位置を返す(そのファイルは
/// 1行も実行されないので、対象から外す)。元のファイルはコンパイルできるのに計装済みコードができなければ、
/// 計装の誤りなので、実行を中止する問題を返す。php が確認をやり終えなかったとき(シグナルで終わった、ファイル
/// ごとの判定を出さなかったなど)も、実行を中止する問題を返す。
///
/// 失敗したファイルは、計装済みコードと元のファイルを、1つずつ別の php で確かめ直す。どのファイルが対象に
/// なるかが、他のファイルやワーカーの数で変わらないようにするためである。
pub(super) fn lint(setup: &Setup<'_>, files: &[&Path]) -> Result<Vec<usize>, Problem> {
    lint_files(setup, files).map_err(|failure| failure.problem(setup, files))
}

/// 元のソース `files` を、`php -n -l` で確かめ、php がコンパイルできないファイルの位置を返す(`ptest coverage`
/// が、計装の対象から外すファイルを `ptest run --coverage` と同じに決めるため)。まとめて確かめ、失敗したファイルを
/// 1つずつ確かめ直すのは [`lint`] と同じ。php が確認をやり終えなかったときは、続けられない問題を返す。
pub fn lint_sources(
    php: &str,
    root: &Path,
    processes: usize,
    files: &[&Path],
) -> Result<Vec<usize>, Problem> {
    let failure = |failure: LintFailure| match failure {
        LintFailure::Spawn(error) => lint_spawn_problem(&error),
        LintFailure::Broken(problem) => problem,
        LintFailure::Unfinished { status, output, .. } => Problem::new(
            ProblemKind::Internal,
            format!(
                "Source syntax check (php -n -l) failed: PHP exited with {status} without reporting on every file. PHP output: {}",
                bytes_text(output.trim_ascii())
            ),
            Vec::new(),
        ),
    };
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let processes = processes.clamp(1, files.len());
    let indexes: Vec<usize> = (0..files.len()).collect();
    let groups: Vec<&[usize]> = indexes.chunks(files.len().div_ceil(processes)).collect();
    let mut failed = Vec::new();
    for outcome in in_parallel(&groups, |group| {
        let mut failed = Vec::new();
        for batch in group.chunks(LINT_BATCH) {
            let paths: Vec<&Path> = batch.iter().map(|&i| files[i]).collect();
            let (compiles, _) = run_lint(php, root, &paths)?;
            failed.extend(
                batch
                    .iter()
                    .zip(compiles)
                    .filter(|(_, compiles)| !compiles)
                    .map(|(&index, _)| index),
            );
        }
        Ok(failed)
    }) {
        failed.extend(outcome.map_err(failure)?);
    }
    let mut left_out = Vec::new();
    for index in failed {
        let (compiles, _) = run_lint(php, root, &[files[index]]).map_err(failure)?;
        if !compiles.iter().all(|c| *c) {
            left_out.push(index);
        }
    }
    left_out.sort_unstable();
    Ok(left_out)
}

fn lint_files(setup: &Setup<'_>, files: &[&Path]) -> Result<Vec<usize>, LintFailure> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let indexes: Vec<usize> = (0..files.len()).collect();
    let processes = setup.processes.clamp(1, files.len());
    let per = files.len().div_ceil(processes);
    let groups: Vec<&[usize]> = indexes.chunks(per).collect();
    let mut failed = Vec::new();
    for outcome in in_parallel(&groups, |group| {
        let mut failed = Vec::new();
        for batch in group.chunks(LINT_BATCH) {
            let paths: Vec<&Path> = batch.iter().map(|&i| files[i]).collect();
            let (compiles, _) = run_lint(setup.php, setup.root, &paths)?;
            failed.extend(
                batch
                    .iter()
                    .zip(compiles)
                    .filter(|(_, compiles)| !compiles)
                    .map(|(&index, _)| index),
            );
        }
        Ok(failed)
    }) {
        failed.extend(outcome?);
    }
    if failed.is_empty() {
        return Ok(Vec::new());
    }
    failed.sort_unstable();
    let rechecks: Vec<&[usize]> = failed.chunks(failed.len().div_ceil(processes)).collect();
    let mut left_out = Vec::new();
    let mut broken = Vec::new();
    for outcome in in_parallel(&rechecks, |group| {
        let mut left_out = Vec::new();
        let mut broken = Vec::new();
        for &index in *group {
            let (compiles, output) = run_lint(setup.php, setup.root, &[files[index]])?;
            if compiles.iter().all(|c| *c) {
                continue;
            }
            let original = setup.plan.targets[index].real.as_path();
            let (original_compiles, _) = run_lint(setup.php, setup.root, &[original])?;
            if original_compiles.iter().all(|c| *c) {
                broken.push((index, output));
            } else {
                left_out.push(index);
            }
        }
        Ok((left_out, broken))
    }) {
        let (out, bad) = outcome?;
        left_out.extend(out);
        broken.extend(bad);
    }
    if let Some((index, output)) = broken.iter().min_by_key(|(index, _)| *index) {
        return Err(LintFailure::Broken(broken_problem(
            setup,
            *index,
            files[*index],
            output,
            broken.len() - 1,
        )));
    }
    left_out.sort_unstable();
    Ok(left_out)
}

/// 計装済みコードの確認を続けられなかった。
enum LintFailure {
    /// 計装の誤りで、計装済みコードを php がコンパイルできない。
    Broken(Problem),
    /// php を起動できなかった。
    Spawn(io::Error),
    /// php が、渡したファイルの全てについて判定を出して終わらなかった。`status` は終わり方、`output` は php が
    /// 出した内容。
    Unfinished {
        status: String,
        signal: bool,
        output: Vec<u8>,
    },
}

impl LintFailure {
    /// 実行を中止する問題。php が出した内容の中の計装済みコードのパスは、元のファイルのパスに置き換える。
    fn problem(self, setup: &Setup<'_>, files: &[&Path]) -> Problem {
        match self {
            LintFailure::Broken(problem) => problem,
            LintFailure::Spawn(error) => lint_spawn_problem(&error),
            LintFailure::Unfinished {
                status,
                signal,
                output,
            } => {
                let mut text = output;
                for (file, target) in files.iter().zip(&setup.plan.targets) {
                    text = replace(
                        &text,
                        file.as_os_str().as_encoded_bytes(),
                        target.path.as_os_str().as_encoded_bytes(),
                    );
                }
                let text = crate::paths::Paths::new(setup.root).relative_in(&text);
                let cause = if signal {
                    "PHP was terminated by a signal (resource limits or external termination)."
                } else if text.windows(6).any(|w| w.eq_ignore_ascii_case(b"memory")) {
                    "PHP ran out of memory."
                } else {
                    "Check the php setting in ptest.toml."
                };
                let mut message = format!(
                    "Instrumented code syntax check (php -n -l) failed: PHP exited with {status} without reporting on every file. {cause}"
                );
                let shown = bytes_text(text.trim_ascii());
                if !shown.is_empty() {
                    message.push_str(&format!(" PHP output: {shown}"));
                }
                Problem::new(ProblemKind::Internal, message, Vec::new())
            }
        }
    }
}

/// 構文の確認のために php を起動できなかったので、実行を中止する問題。資源の制限で起動できなかったのなら、
/// 設定を直しても起動できないので、制限の確認を勧める。
fn lint_spawn_problem(error: &io::Error) -> Problem {
    let hint = if is_resource_limit(error) {
        RESOURCE_LIMIT_HINT
    } else {
        "Check the php setting in ptest.toml."
    };
    Problem::new(
        ProblemKind::Internal,
        format!("Cannot start PHP to check instrumented code syntax (php -n -l) ({error}). {hint}"),
        Vec::new(),
    )
}

/// `paths` を1回の `php -n -l` で確かめ、ファイルごとに、php がコンパイルできると判定したかと、php が出した
/// 内容を返す。
fn run_lint(php: &str, root: &Path, paths: &[&Path]) -> Result<(Vec<bool>, Vec<u8>), LintFailure> {
    let output = php_command(php, root, None, &[])
        .arg("-n")
        // ptest の確認のためのプロセスなので、利用者の設定(-n で読まない)の代わりに、メモリの上限を外す
        .arg("-d")
        .arg("memory_limit=-1")
        .arg("-l")
        .args(paths)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(LintFailure::Spawn)?;
    let mut text = output.stdout;
    text.extend_from_slice(&output.stderr);
    match verdicts(output.status.code(), &text, paths) {
        Some(compiles) => Ok((compiles, text)),
        None => Err(LintFailure::Unfinished {
            status: output.status.to_string(),
            signal: std::os::unix::process::ExitStatusExt::signal(&output.status).is_some(),
            output: text,
        }),
    }
}

/// `php -n -l` の終了コード `code` と出力 `text` から、`paths` のファイルごとに、コンパイルできるかを読む。
/// php は、ファイルごとに「No syntax errors detected in <パス>」か「Errors parsing <パス>」の行を出し、
/// 全てコンパイルできれば 0、どれかができなければ 255 で終わる。そうなっていなければ `None`。
fn verdicts(code: Option<i32>, text: &[u8], paths: &[&Path]) -> Option<Vec<bool>> {
    // パスには改行も含まれ得るので、行に分けずに、php が出すはずの判定の文字列を、渡した順に探す
    let mut from = 0;
    let mut compiles = Vec::with_capacity(paths.len());
    for path in paths {
        let path = path.as_os_str().as_encoded_bytes();
        let verdict = |prefix: &[u8]| {
            let mut wanted = prefix.to_vec();
            wanted.extend_from_slice(path);
            wanted.push(b'\n');
            find_line(text, from, &wanted).map(|at| at + wanted.len())
        };
        match (
            verdict(b"No syntax errors detected in "),
            verdict(b"Errors parsing "),
        ) {
            (Some(end), None) => {
                compiles.push(true);
                from = end;
            }
            (None, Some(end)) => {
                compiles.push(false);
                from = end;
            }
            _ => return None,
        }
    }
    let all = compiles.iter().all(|c| *c);
    match code {
        Some(0) if all => Some(compiles),
        Some(255) if !all => Some(compiles),
        _ => None,
    }
}

/// `text` の `from` 以降で、行の初めから始まる `wanted` の位置。
fn find_line(text: &[u8], from: usize, wanted: &[u8]) -> Option<usize> {
    (from..text.len())
        .filter(|&at| at == 0 || text[at - 1] == b'\n')
        .find(|&at| text[at..].starts_with(wanted))
}

/// 計装の誤りで、計装済みコード `file` を php がコンパイルできない問題。php が出した内容 `output` の中の
/// 計装済みコードのパスは、元のファイルのパスに置き換える。
fn broken_problem(
    setup: &Setup<'_>,
    index: usize,
    file: &Path,
    output: &[u8],
    others: usize,
) -> Problem {
    let target = &setup.plan.targets[index];
    let original = target.path.as_os_str().as_encoded_bytes();
    let reason: Vec<u8> = output
        .split(|&b| b == b'\n')
        .map(<[u8]>::trim_ascii)
        .filter(|line| !line.is_empty() && !line.starts_with(b"Errors parsing "))
        .take(1)
        .flat_map(|line| replace(line, file.as_os_str().as_encoded_bytes(), original))
        .collect();
    let line = line_of(&reason);
    let mut message = format!(
        "PHP cannot compile instrumented code for {}. The original compiles, indicating a ptest instrumentation bug: {}",
        path_text(&target.path),
        bytes_text(&reason)
    );
    if others > 0 {
        message.push_str(&format!(" ({others} other files also failed to compile)"));
    }
    message.push('.');
    let locations = line
        .map(|line| {
            vec![Location {
                file: target.path.clone(),
                line,
            }]
        })
        .unwrap_or_default();
    Problem::new(ProblemKind::Internal, message, locations)
}

/// `text` の中の `from` を全て `to` にする。
fn replace(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if !from.is_empty() && text[at..].starts_with(from) {
            out.extend_from_slice(to);
            at += from.len();
        } else {
            out.push(text[at]);
            at += 1;
        }
    }
    out
}

/// php の説明の最後の「on line N」の行番号。
fn line_of(reason: &[u8]) -> Option<u32> {
    let marker = b" on line ";
    let at = reason.windows(marker.len()).rposition(|w| w == marker)?;
    let digits: Vec<u8> = reason[at + marker.len()..]
        .iter()
        .copied()
        .take_while(u8::is_ascii_digit)
        .collect();
    std::str::from_utf8(&digits)
        .ok()?
        .parse()
        .ok()
        .filter(|l| *l > 0)
}

/// `items` のそれぞれに `work` を、項目の数までのスレッドで同時に行う。結果は `items` の順。OS がスレッドを
/// 作らせなければ、作れた分で行う([`parallel::each`])。
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    parallel::each(items.len(), items.len(), |index| work(&items[index]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    #[test]
    fn lint_php_that_cannot_start_for_a_resource_limit_points_at_the_limit_not_the_setting() {
        // EAGAIN(プロセスの数の制限)、EMFILE(開けるファイルの数の制限)
        for errno in [11, 24] {
            let error = io::Error::from_raw_os_error(errno);

            let problem = lint_spawn_problem(&error);

            assert_eq!(problem.kind, ProblemKind::Internal);
            assert_eq!(
                problem.message,
                format!(
                    "Cannot start PHP to check instrumented code syntax (php -n -l) ({error}). Check memory and process limits (e.g. ulimit)."
                )
            );
        }
    }

    #[test]
    fn lint_php_that_cannot_start_because_it_is_missing_points_at_the_setting() {
        let error = io::Error::from_raw_os_error(2);

        let problem = lint_spawn_problem(&error);

        assert_eq!(problem.kind, ProblemKind::Internal);
        assert_eq!(
            problem.message,
            format!(
                "Cannot start PHP to check instrumented code syntax (php -n -l) ({error}). Check the php setting in ptest.toml."
            )
        );
    }

    /// `files`(名前と内容)を一時ディレクトリに書いて、`php -n -l` で一度に確かめた終了コードと出力を返す。
    fn lint_by_php(
        files: &[(&str, &str)],
    ) -> (tempfile::TempDir, Vec<PathBuf>, Option<i32>, Vec<u8>) {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = files
            .iter()
            .map(|(name, text)| {
                let path = dir.path().join(name);
                fs::write(&path, text).unwrap();
                path
            })
            .collect();
        let output = std::process::Command::new("php")
            .arg("-n")
            .arg("-l")
            .args(&paths)
            .output()
            .unwrap();
        let mut text = output.stdout;
        text.extend_from_slice(&output.stderr);
        (dir, paths, output.status.code(), text)
    }

    #[test]
    fn verdicts_of_php_are_read_for_each_file_from_what_php_prints() {
        let (_dir, paths, code, text) = lint_by_php(&[
            ("ok.php", "<?php\nfunction a() {}\n"),
            ("parse.php", "<?php\n$a = ;\n"),
            (
                "compile.php",
                "<?php\nnamespace N;\nuse Other\\X;\nclass X {}\n",
            ),
            ("ok2.php", "<?php\nfunction b() {}\n"),
        ]);
        let paths: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();

        assert_eq!(code, Some(255), "{}", String::from_utf8_lossy(&text));
        assert_eq!(
            verdicts(code, &text, &paths),
            Some(vec![true, false, false, true])
        );
        let (_dir, ok, code, text) = lint_by_php(&[("ok.php", "<?php\n")]);
        let ok: Vec<&Path> = ok.iter().map(PathBuf::as_path).collect();
        assert_eq!(verdicts(code, &text, &ok), Some(vec![true]));
    }

    #[test]
    fn lint_that_did_not_judge_every_file_or_ended_otherwise_has_no_verdicts() {
        let (_dir, paths, code, text) =
            lint_by_php(&[("ok.php", "<?php\n"), ("parse.php", "<?php\n$a = ;\n")]);
        let paths: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();

        assert_eq!(verdicts(None, &text, &paths), None);
        assert_eq!(verdicts(Some(1), &text, &paths), None);
        assert_eq!(verdicts(Some(0), &text, &paths), None);
        assert_eq!(verdicts(code, b"", &paths), None);
        assert_eq!(verdicts(code, &text, &paths[..1]), None);
        let mut other = paths[0].as_os_str().to_os_string();
        other.push("x");
        assert_eq!(verdicts(code, &text, &[Path::new(&other), paths[1]]), None);
    }
}
