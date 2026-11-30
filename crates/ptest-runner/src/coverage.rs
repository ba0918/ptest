//! `--coverage` の実行の準備と、通過記録の読み方。
//!
//! 計装済みコードと、元のファイルとの対応表を `.ptest/` の下に書く。ワーカーは、ptest の拡張を読み込み、
//! 対応表と通過記録の置き場の長さを `-d` で渡されて起動する。拡張は、php が対応表のファイルを読むときに、
//! 元のパスのまま計装済みコードをコンパイルさせる。計装済みコードと対応表は、実行のたびに作り直す。

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ptest_core::coverage::{CoveragePlan, Fingerprint};
use ptest_core::problem::{Location, Problem, ProblemKind, bytes_text, path_text};
use ptest_core::xxh64::hex;

use crate::library::PTEST_DIR;
use crate::worker::{CoverageProcess, php_command};

/// `.ptest/` の下の、計装済みコードと対応表を置くディレクトリ。実行のたびに消して作り直す。
const DIR: &str = "instrumented";

/// `DIR` の下の、ptest の拡張が差し替えなかったファイルを報告する置き場。
const REPORTS: &str = "reports";

/// 報告のファイルの名前の始まり。拡張は `<始まり>.<プロセス ID>.<理由>` のファイルを作る。
const REPORT_NAME: &str = "skip";

/// ptest の拡張が、差し替えなかったファイルを報告する置き場。拡張は、プロセスごとに、利用者の stream wrapper か
/// フィルタを通して読まれたファイル(`<始まり>.<プロセス ID>.wrapper`)と、計装済みのコードを読めなかったか内容が
/// 違ったファイル(`<始まり>.<プロセス ID>.unavailable`)を、最初の1つだけ書く。内容は、理由と元のファイルの実体の
/// パスを NUL で区切ったもの。拡張は差し替えなかったときに C の入出力で書くので、プロセスがその後にどう終わっても
/// (`exit()`、異常終了、上限時間で止められた)残る。「元のファイルの内容が変わっていた」は書かれない。
///
/// 返事をするプロセスは、拡張に問い合わせた結果を返事に添えるので(`note`)、報告のファイルを書けなかった場合
/// (置き場が消された、開けるファイルが残っていない)も、本体に届く。
#[derive(Debug, Clone)]
pub struct Reports {
    dir: PathBuf,
    /// 返事で届いた、wrapper かフィルタを通して読まれた最初のファイル(元の実体のパス)。
    wrapper: Arc<Mutex<Option<Vec<u8>>>>,
}

impl PartialEq for Reports {
    fn eq(&self, other: &Reports) -> bool {
        self.dir == other.dir && Arc::ptr_eq(&self.wrapper, &other.wrapper)
    }
}

impl Eq for Reports {}

impl Reports {
    pub fn new(dir: PathBuf) -> Reports {
        Reports {
            dir,
            wrapper: Arc::new(Mutex::new(None)),
        }
    }

    /// ワーカーの返事(デコードした値)に添えられた、拡張が差し替えなかったファイルを読む。計装済みのコードを
    /// 使えなかったなら、その説明を返す。wrapper かフィルタを通したものは、実行の終わりに出すために覚える。
    pub fn note(&self, value: &crate::wire::Value) -> Option<Vec<u8>> {
        if let Some(report) = value
            .get("skipped_wrapper")
            .and_then(crate::wire::Value::as_bytes)
        {
            let mut first = self.wrapper.lock().unwrap_or_else(PoisonError::into_inner);
            if first.is_none() {
                *first = Some(path_of(report).to_vec());
            }
        }
        value
            .get("skipped_unavailable")
            .and_then(crate::wire::Value::as_bytes)
            .map(unavailable_message)
    }

    /// プロセス `pid` が計装済みのコードを読めなかったか内容が違ったときに、拡張が書くファイル。
    pub fn unavailable_of(&self, pid: u32) -> UnavailableReport {
        UnavailableReport {
            path: self.dir.join(format!("{REPORT_NAME}.{pid}.unavailable")),
        }
    }

    /// どれかのプロセスが、計装済みのコードを読めなかったか、内容が違ったなら、その説明。
    pub fn any_unavailable(&self) -> Option<Vec<u8>> {
        self.list()
            .into_iter()
            .find(|(name, _)| name.ends_with(".unavailable"))
            .map(|(_, report)| unavailable_message(&report))
    }

    /// 利用者の stream wrapper かフィルタを通して読まれたファイルがあれば、最初に報告されたもの(元の実体の
    /// パス)。
    pub fn wrapper(&self) -> Option<Vec<u8>> {
        let noted = self
            .wrapper
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if noted.is_some() {
            return noted;
        }
        self.list()
            .into_iter()
            .find(|(name, _)| name.ends_with(".wrapper"))
            .map(|(_, report)| path_of(&report).to_vec())
    }

    /// 報告のファイルの名前と内容。書かれた順。
    fn list(&self) -> Vec<(String, Vec<u8>)> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut reports: Vec<(std::time::SystemTime, String, Vec<u8>)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let time = entry.metadata().and_then(|m| m.modified()).ok()?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let report = fs::read(entry.path()).ok()?;
                Some((time, name, report))
            })
            .collect();
        reports.sort();
        reports
            .into_iter()
            .map(|(_, name, report)| (name, report))
            .collect()
    }
}

/// 1つのプロセスの、計装済みのコードを読めなかったか内容が違ったという報告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnavailableReport {
    path: PathBuf,
}

impl UnavailableReport {
    /// 報告があれば、その説明。プロセスが返事をせずに終わったときに呼ぶ。
    pub fn message(&self) -> Option<Vec<u8>> {
        let report = fs::read(&self.path).ok()?;
        Some(unavailable_message(&report))
    }
}

/// 報告のファイルを書けなかったときに、拡張が標準エラー出力に書く行の始まり。行は
/// `<始まり><理由> <パスのバイト数>:<パス>` である。
const STDERR_MARK: &[u8] = b"ptest-extension: unavailable ";

/// プロセスが最後に出した内容 `output` に、拡張が標準エラー出力に書いた、計装済みのコードを使えなかったという
/// 行があれば、その説明。
pub fn unavailable_in_output(output: &[u8]) -> Option<Vec<u8>> {
    let at = output
        .windows(STDERR_MARK.len())
        .position(|w| w == STDERR_MARK)?;
    let rest = &output[at + STDERR_MARK.len()..];
    let space = rest.iter().position(|&b| b == b' ')?;
    let (reason, rest) = (&rest[..space], &rest[space + 1..]);
    let colon = rest.iter().position(|&b| b == b':')?;
    let length: usize = std::str::from_utf8(&rest[..colon]).ok()?.parse().ok()?;
    let path = rest.get(colon + 1..colon + 1 + length)?;
    let mut report = reason.to_vec();
    report.push(0);
    report.extend_from_slice(path);
    Some(unavailable_message(&report))
}

/// 報告の内容(理由と、NUL の後に元のファイルのパス)のうち、パス。
fn path_of(report: &[u8]) -> &[u8] {
    report
        .iter()
        .position(|&b| b == 0)
        .map_or(report, |at| &report[at + 1..])
}

/// 計装済みのコードを読めなかった(理由が `unreadable`)か、内容が違った(`mismatch`)という報告の説明。
fn unavailable_message(report: &[u8]) -> Vec<u8> {
    let what = if report.starts_with(b"mismatch\0") {
        "が、ptest が書いたものと違います(ptest が書いた計装済みのコードが、実行の途中で書き換えられたか壊れました)"
    } else {
        "を読めません(ptest が書いた計装済みのコードが、実行の途中で消されたか壊れました)"
    };
    let mut message = "計装の対象のファイル ".as_bytes().to_vec();
    message.extend_from_slice(path_of(report));
    message.extend_from_slice(format!(" の計装済みのコード{what}").as_bytes());
    message
}

/// `php -l` の1回の起動で確かめるファイルの数の上限(コマンドラインの長さに収めるため)。
const LINT_BATCH: usize = 500;

/// 通過記録の置き場の長さの上限(ptest の拡張が受け付ける `ptest.records` の最大値)。
const MAX_RECORDS: u64 = i32::MAX as u64;

/// 準備ができた `--coverage` の実行。
pub struct Prepared {
    /// ワーカーを起動するときに足すもの。
    pub process: CoverageProcess,
    pub keys: KeyMap,
    /// 元のファイルも php がコンパイルできないので、計装の対象から外したファイル(出力に使う形)。1行も
    /// 実行されないので、カバレッジには関わらない。
    pub left_out: Vec<PathBuf>,
}

/// 準備に使うもの。
pub struct Setup<'a> {
    pub root: &'a Path,
    pub plan: &'a CoveragePlan,
    pub php: &'a str,
    /// ワーカーに `-d extension=ptest` を足すか(利用者の設定で読み込まれていなければ足す)。
    pub load_extension: bool,
    /// 計装済みコードの構文を確かめる php を、同時にいくつまで動かすか。
    pub processes: usize,
}

/// 計装済みコードと対応表を書き、計装済みコードを php がコンパイルできるかを確かめる。計装の誤りで
/// コンパイルできないファイルがあるか、書けなければ、実行を中止する問題を返す。
pub fn prepare(setup: &Setup<'_>) -> Result<Prepared, Problem> {
    let dir = setup.root.join(PTEST_DIR).join(DIR);
    let code = dir.join("code");
    let unwritable = |path: &Path, error: io::Error| {
        Problem::new(
            ProblemKind::Internal,
            format!(
                "計装済みのコードを {} に書けません({error})。{PTEST_DIR}/ に書き込めるか確認してください。",
                path_text(&display(setup.root, path))
            ),
            Vec::new(),
        )
    };
    match fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(unwritable(&dir, error)),
    }
    let reports = dir.join(REPORTS);
    for created in [&code, &reports] {
        fs::create_dir_all(created).map_err(|e| unwritable(created, e))?;
    }
    // 検査用: 計装の誤りでコンパイルできなくなった場合を作るため、このファイルの計装済みのコードを壊す
    let broken = std::env::var_os("PTEST_BREAK_INSTRUMENTED").map(PathBuf::from);
    let mut written = Vec::new();
    for (index, target) in setup.plan.targets.iter().enumerate() {
        let file = code.join(format!("{index}.php"));
        let mut bytes = target.code.clone();
        if broken.as_ref() == Some(&target.path) {
            bytes.extend_from_slice(b"\n<?php (");
        }
        fs::write(&file, &bytes).map_err(|e| unwritable(&file, e))?;
        written.push((file, Fingerprint::of(&bytes)));
    }
    let files: Vec<&Path> = written.iter().map(|(file, _)| file.as_path()).collect();
    let left_out = lint(setup, &files)?;
    let mut map = Vec::new();
    for (index, (target, (file, instrumented))) in
        setup.plan.targets.iter().zip(&written).enumerate()
    {
        if left_out.contains(&index) {
            continue;
        }
        for field in [
            target.real.as_os_str().as_encoded_bytes(),
            file.as_os_str().as_encoded_bytes(),
            target.original.length.to_string().as_bytes(),
            hex(target.original.hash).as_bytes(),
            instrumented.length.to_string().as_bytes(),
            hex(instrumented.hash).as_bytes(),
        ] {
            map.extend_from_slice(field);
            map.push(0);
        }
    }
    let map_file = dir.join("map");
    fs::write(&map_file, map).map_err(|e| unwritable(&map_file, e))?;
    let records = records(setup.plan)?;
    let mut settings = Vec::new();
    if setup.load_extension {
        settings.push(OsString::from("extension=ptest"));
    }
    // php は `-d` の値を ini として読むので、利用者が決めたディレクトリの名前(`"` や `${...}` を含み得る)を
    // 値に入れない。ワーカーはプロジェクトのルートで起動するので、ルートからの相対パスで渡す
    settings.push(OsString::from(format!("ptest.map={PTEST_DIR}/{DIR}/map")));
    settings.push(OsString::from(format!("ptest.records={records}")));
    settings.push(OsString::from(format!(
        "ptest.report={PTEST_DIR}/{DIR}/{REPORTS}/{REPORT_NAME}"
    )));
    Ok(Prepared {
        process: CoverageProcess {
            settings,
            records,
            reports: Reports::new(reports),
        },
        keys: KeyMap::new(setup.plan, &left_out),
        left_out: left_out
            .iter()
            .map(|&i| setup.plan.targets[i].path.clone())
            .collect(),
    })
}

/// 通過記録の置き場の長さ(キーの最大値に 1 を足したもの)。
fn records(plan: &CoveragePlan) -> Result<u32, Problem> {
    let largest = plan
        .targets
        .iter()
        .map(|t| u64::from(t.keys.base()) + u64::from(t.keys.lines()))
        .max()
        .unwrap_or(0);
    let records = largest + 1;
    if records > MAX_RECORDS {
        return Err(Problem::new(
            ProblemKind::Internal,
            format!(
                "計装の対象のファイルの行数の合計({largest} 行)が、ptest の拡張の扱える数({} 行)を超えました。sources を絞ってください。",
                MAX_RECORDS - 1
            ),
            Vec::new(),
        ));
    }
    u32::try_from(records).map_err(|_| {
        Problem::new(
            ProblemKind::Internal,
            "通過記録の置き場の長さを決められません。".to_owned(),
            Vec::new(),
        )
    })
}

/// 出力に使う形のパス(`root` の中なら相対パス)。
fn display(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root).unwrap_or(path).to_path_buf()
}

/// 計装済みコード `files`(計装の対象と同じ順)を、`php -n -l` で確かめる。複数のファイルを1回で渡し、
/// `processes` 個まで同時に動かす。元のファイルも php がコンパイルできないファイルの位置を返す(そのファイルは
/// 1行も実行されないので、対象から外す)。元のファイルはコンパイルできるのに計装済みコードができなければ、
/// 計装の誤りなので、実行を中止する問題を返す。php が確認をやり終えなかったとき(シグナルで終わった、ファイル
/// ごとの判定を出さなかったなど)も、実行を中止する問題を返す。
///
/// 失敗したファイルは、計装済みコードと元のファイルを、1つずつ別の php で確かめ直す。どのファイルが対象に
/// なるかが、他のファイルやワーカーの数で変わらないようにするためである。
fn lint(setup: &Setup<'_>, files: &[&Path]) -> Result<Vec<usize>, Problem> {
    lint_files(setup, files).map_err(|failure| failure.problem(setup, files))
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
            let (compiles, _) = run_lint(setup, &paths)?;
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
            let (compiles, output) = run_lint(setup, &[files[index]])?;
            if compiles.iter().all(|c| *c) {
                continue;
            }
            let original = setup.plan.targets[index].real.as_path();
            let (original_compiles, _) = run_lint(setup, &[original])?;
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
            LintFailure::Spawn(error) => Problem::new(
                ProblemKind::Internal,
                format!(
                    "計装済みのコードの構文の確認(php -n -l)のために、php を起動できません({error})。ptest.toml の php を確認してください。"
                ),
                Vec::new(),
            ),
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
                    "php がシグナルで止められました(メモリやプロセスの資源の制限、外からの停止など)。"
                } else if text.windows(6).any(|w| w.eq_ignore_ascii_case(b"memory")) {
                    "php がメモリを使い切りました。"
                } else {
                    "ptest.toml の php を確認してください。"
                };
                let mut message = format!(
                    "計装済みのコードの構文の確認(php -n -l)を行えませんでした(php が {status} で終わり、全てのファイルの判定を出しませんでした)。{cause}"
                );
                let shown = bytes_text(text.trim_ascii());
                if !shown.is_empty() {
                    message.push_str(&format!(" php の出力: {shown}"));
                }
                Problem::new(ProblemKind::Internal, message, Vec::new())
            }
        }
    }
}

/// `paths` を1回の `php -n -l` で確かめ、ファイルごとに、php がコンパイルできると判定したかと、php が出した
/// 内容を返す。
fn run_lint(setup: &Setup<'_>, paths: &[&Path]) -> Result<(Vec<bool>, Vec<u8>), LintFailure> {
    let output = php_command(setup.php, setup.root, None, &[])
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
        "計装の対象のファイル {} の計装済みのコードを、php がコンパイルできません(元のファイルはコンパイルできるので、ptest の計装の誤りです): {}",
        path_text(&target.path),
        bytes_text(&reason)
    );
    if others > 0 {
        message.push_str(&format!(
            "(ほかに {others} ファイルもコンパイルできませんでした)"
        ));
    }
    message.push('。');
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

/// `items` のそれぞれに `work` を、別々のスレッドで同時に行う。結果は `items` の順。
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    std::thread::scope(|scope| {
        let work = &work;
        let handles: Vec<_> = items
            .iter()
            .map(|item| scope.spawn(move || work(item)))
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}

/// 通過記録のキーから、ファイルと行を引く表。
#[derive(Debug, Clone)]
pub struct KeyMap {
    /// (基準の番号, 行数, 出力に使う形のパス)。基準の番号の昇順。
    files: Vec<(u32, u32, PathBuf)>,
}

impl KeyMap {
    /// `plan` の対象のうち、位置が `left_out` のものを除いた表。
    pub fn new(plan: &CoveragePlan, left_out: &[usize]) -> KeyMap {
        let mut files: Vec<(u32, u32, PathBuf)> = plan
            .targets
            .iter()
            .enumerate()
            .filter(|(index, _)| !left_out.contains(index))
            .map(|(_, t)| (t.keys.base(), t.keys.lines(), t.path.clone()))
            .collect();
        files.sort_by_key(|(base, _, _)| *base);
        KeyMap { files }
    }

    /// `keys` のファイルと行。ファイルの順、行の順に並べ、重複は除く。どのファイルの範囲にも無いキーは
    /// 除く。
    pub fn places(&self, keys: &[u32]) -> Vec<Location> {
        let mut places: Vec<(usize, u32)> = keys
            .iter()
            .filter_map(|&key| {
                let index = self.files.partition_point(|(base, _, _)| *base < key);
                let index = index.checked_sub(1)?;
                let (base, lines, _) = &self.files[index];
                let line = key - base;
                (1..=*lines).contains(&line).then_some((index, line))
            })
            .collect();
        places.sort_unstable();
        places.dedup();
        places
            .into_iter()
            .map(|(index, line)| Location {
                file: self.files[index].2.clone(),
                line,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptest_core::coverage::Target;
    use ptest_core::instrument::KeySpace;

    fn plan(files: &[(&str, u64)]) -> CoveragePlan {
        let mut space = KeySpace::new();
        CoveragePlan {
            targets: files
                .iter()
                .map(|(path, lines)| Target {
                    path: PathBuf::from(path),
                    real: PathBuf::from(path),
                    original: Fingerprint::of(b""),
                    code: Vec::new(),
                    lines: Vec::new(),
                    keys: space.reserve(*lines).unwrap(),
                })
                .collect(),
        }
    }

    #[test]
    fn keys_are_read_back_as_the_file_and_the_line_they_were_made_from() {
        let plan = plan(&[("a.php", 3), ("b.php", 2)]);
        let keys = KeyMap::new(&plan, &[]);
        let key = |file: usize, line: u32| plan.targets[file].keys.key(line).unwrap();

        let places = keys.places(&[key(1, 2), key(0, 1), key(0, 3), key(1, 1), key(0, 1), 0, 99]);

        let expected: Vec<Location> = [("a.php", 1), ("a.php", 3), ("b.php", 1), ("b.php", 2)]
            .into_iter()
            .map(|(file, line)| Location {
                file: PathBuf::from(file),
                line,
            })
            .collect();
        assert_eq!(places, expected);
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

    #[test]
    fn line_of_the_extension_on_stderr_is_read_whatever_the_path_contains() {
        let output = b"before\nptest-extension: unavailable mismatch 12:/a b\nc:d.php\nafter";

        let message = unavailable_in_output(output).unwrap();

        assert_eq!(
            String::from_utf8(message).unwrap(),
            "計装の対象のファイル /a b\nc:d.php の計装済みのコードが、ptest が書いたものと違います(ptest が書いた計装済みのコードが、実行の途中で書き換えられたか壊れました)"
        );
        assert_eq!(
            unavailable_in_output(b"ptest-extension: unavailable unreadable 99:/a"),
            None
        );
        assert_eq!(unavailable_in_output(b"nothing"), None);
    }

    #[test]
    fn record_store_is_one_longer_than_the_largest_key() {
        let plan = plan(&[("a.php", 3), ("b.php", 2)]);

        assert_eq!(records(&plan), Ok(6));
        assert_eq!(records(&CoveragePlan { targets: vec![] }), Ok(1));
    }
}
