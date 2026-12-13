//! `--coverage` の実行の準備と、通過記録の読み方。
//!
//! 計装済みコードと、元のファイルとの対応表を `.ptest/` の下に書く。ワーカーは、ptest の拡張を読み込み、
//! 対応表と通過記録の置き場の長さを `-d` で渡されて起動する。拡張は、php が対応表のファイルを読むときに、
//! 元のパスのまま計装済みコードをコンパイルさせる。計装済みコードと対応表は、実行のたびに作り直す。

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ptest_core::coverage::{CoveragePlan, Fingerprint};
use ptest_core::parallel;
use ptest_core::problem::{
    Location, Problem, ProblemKind, RESOURCE_LIMIT_HINT, bytes_text, is_resource_limit, path_text,
};
use ptest_core::xxh64::hex;

use crate::library::PTEST_DIR;
use crate::worker::{CoverageProcess, php_command};

/// `.ptest/` の下の、計装済みコードと対応表を置くディレクトリ。実行のたびに消して作り直す。
const DIR: &str = "instrumented";

/// `ptest mutate` の計装済みコードと対応表を置くディレクトリ(`.ptest/` の下)。`--coverage` の実行と同時に
/// 動いても、互いのファイルを消さないように分ける。
const MUTATE_DIR: &str = "mutate";

/// ptest の拡張が計装済みのコードに差し替えなかったことの、実行全体の知らせ。全てのワーカーで共有する。
///
/// どちらも、拡張が標準エラー出力に書く行で届く。ワーカーの標準エラー出力を読むスレッドが、その行を取り除いて
/// 覚える。テストが fork した子の行も、同じ標準エラー出力に届く。
///
/// - 利用者の stream wrapper かフィルタを通して読まれ、計装されないまま実行されたファイル(`wrapper_found`)。
///   拡張は、プロセスごとに最初のファイルを書く。カバレッジが足りないことの知らせで、テストの結果には関わらない。
/// - 計装済みのコードを使えなかったこと(`unavailable_found`)。拡張は、行を書いてから、その場で php を止める。
#[derive(Debug, Clone)]
pub struct Reports {
    /// 返事で届いた最初のファイル(元の実体のパス)。
    wrapper: Arc<Mutex<Option<Vec<u8>>>>,
    /// 標準エラー出力の行から分かった、最初の、計装済みのコードを使えなかったことの説明。
    unavailable: Arc<Mutex<Option<Vec<u8>>>>,
}

impl PartialEq for Reports {
    fn eq(&self, other: &Reports) -> bool {
        Arc::ptr_eq(&self.wrapper, &other.wrapper)
    }
}

impl Eq for Reports {}

impl Default for Reports {
    fn default() -> Reports {
        Reports {
            wrapper: Arc::new(Mutex::new(None)),
            unavailable: Arc::new(Mutex::new(None)),
        }
    }
}

impl Reports {
    /// wrapper かフィルタを通して読まれたファイル(元の実体のパス)を覚える(最初のものだけ)。
    pub fn wrapper_found(&self, path: Vec<u8>) {
        let mut first = self.wrapper.lock().unwrap_or_else(PoisonError::into_inner);
        if first.is_none() {
            *first = Some(path);
        }
    }

    /// 計装済みのコードを使えなかったことの説明を覚える(最初のものだけ)。
    pub fn unavailable_found(&self, message: Vec<u8>) {
        let mut first = self
            .unavailable
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if first.is_none() {
            *first = Some(message);
        }
    }

    /// 計装済みのコードを使えなかったことが分かっていれば、その説明。
    pub fn unavailable(&self) -> Option<Vec<u8>> {
        self.unavailable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// wrapper かフィルタを通して読まれたファイルがあれば、最初に届いたもの(元の実体のパス)。
    pub fn wrapper(&self) -> Option<Vec<u8>> {
        self.wrapper
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// 計装済みのコードを使えなかったときに、拡張が php を止める前に標準エラー出力に書く行の始まり。行は
/// `<始まり><理由> <パスのバイト数>:<パス>\n` である。
const MARK: &[u8] = b"ptest-extension: ";

/// 拡張が標準エラー出力に書いた行の知らせ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// 計装済みのコードを使えなかったので、拡張が php を止めた。説明。
    Unavailable(Vec<u8>),
    /// 利用者の stream wrapper かフィルタを通して読まれた(そのプロセスで初めての)ファイルの元の実体のパス。
    Wrapper(Vec<u8>),
}

/// 拡張が php を止めたときの fatal error の説明の始まり(`<始まり><パス> cannot be used (<理由>)...`)。
const FATAL: &[u8] = b"ptest: the instrumented code of ";

/// ワーカーの標準エラー出力から、拡張が書いた行を取り除き、その内容を取り出すもの。行は読み取りの区切りを
/// またいで届くことがあるので、行の初めから始まって、拡張の行の始まりに合う終わりの部分だけは、次の読み取り
/// まで持っておく(行の途中のものは、すぐに渡す)。
#[derive(Debug)]
pub struct MarkFilter {
    pending: Vec<u8>,
    /// これまでに渡したものが、行の終わりで終わっているか(`pending` の前の位置が、行の初めか)。
    line_start: bool,
}

impl Default for MarkFilter {
    fn default() -> MarkFilter {
        MarkFilter {
            pending: Vec::new(),
            line_start: true,
        }
    }
}

impl MarkFilter {
    /// `bytes` を足し、渡してよい部分と、見つけた行の説明を返す。
    pub fn feed(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<Found>) {
        let mut data = std::mem::take(&mut self.pending);
        data.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut found = Vec::new();
        let mut at = 0;
        loop {
            let Some(start) = data[at..]
                .windows(MARK.len())
                .position(|w| w == MARK)
                .map(|p| at + p)
            else {
                // 行の初めから始まる終わりの部分が、拡張の行の始まりに合えば持っておく
                let line_start = |p: usize| {
                    if p == 0 {
                        self.line_start
                    } else {
                        data[p - 1] == b'\n'
                    }
                };
                let keep = (1..MARK.len())
                    .rev()
                    .find(|&n| {
                        data.len() - at >= n
                            && data[data.len() - n..] == MARK[..n]
                            && line_start(data.len() - n)
                    })
                    .unwrap_or(0);
                out.extend_from_slice(&data[at..data.len() - keep]);
                self.pending = data[data.len() - keep..].to_vec();
                self.note_line_start(&data, data.len() - keep);
                return (out, found);
            };
            out.extend_from_slice(&data[at..start]);
            match parse_mark(&data[start + MARK.len()..]) {
                Mark::Complete { found: one, length } => {
                    found.push(one);
                    at = start + MARK.len() + length;
                }
                Mark::Incomplete if data.len() - start <= MAX_MARK => {
                    self.pending = data[start..].to_vec();
                    self.note_line_start(&data, start);
                    return (out, found);
                }
                Mark::Incomplete | Mark::Invalid => {
                    out.extend_from_slice(MARK);
                    at = start + MARK.len();
                }
            }
        }
    }

    /// 持っておいた部分の前の位置(`data` の `held`)が、行の初めかを覚える。
    fn note_line_start(&mut self, data: &[u8], held: usize) {
        self.line_start = if held == 0 {
            self.line_start
        } else {
            data[held - 1] == b'\n'
        };
    }

    /// 持っておいた残りを返す(出力が終わったとき)。
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }
}

/// 拡張が書く行の長さの上限(パスの長さの上限と、理由と長さの分)。
const MAX_MARK: usize = 4096 + 128;

enum Mark {
    /// 行が全て届いた。`length` は始まりの後の行の長さ。
    Complete {
        found: Found,
        length: usize,
    },
    Incomplete,
    Invalid,
}

/// 拡張が書いた行の、始まりの後(`unavailable <理由> <長さ>:<パス>\n` か `wrapper <長さ>:<パス>\n`)を読む。
fn parse_mark(rest: &[u8]) -> Mark {
    let mut at = 0;
    let mut word = || -> Option<Option<Vec<u8>>> {
        let Some(space) = rest[at..].iter().take(16).position(|&b| b == b' ') else {
            return if rest.len() - at < 16 {
                Some(None)
            } else {
                None
            };
        };
        let word = rest[at..at + space].to_vec();
        if word.is_empty() || !word.iter().all(u8::is_ascii_lowercase) {
            return None;
        }
        at += space + 1;
        Some(Some(word))
    };
    let kind = match word() {
        None => return Mark::Invalid,
        Some(None) => return Mark::Incomplete,
        Some(Some(kind)) => kind,
    };
    let reason = match kind.as_slice() {
        b"wrapper" => None,
        b"unavailable" => match word() {
            None => return Mark::Invalid,
            Some(None) => return Mark::Incomplete,
            Some(Some(reason)) => Some(reason),
        },
        _ => return Mark::Invalid,
    };
    let after = &rest[at..];
    let Some(colon) = after.iter().take(12).position(|&b| b == b':') else {
        return if after.iter().all(u8::is_ascii_digit) && after.len() < 12 {
            Mark::Incomplete
        } else {
            Mark::Invalid
        };
    };
    let Some(length) = std::str::from_utf8(&after[..colon])
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
    else {
        return Mark::Invalid;
    };
    let path_start = at + colon + 1;
    let Some(path) = rest.get(path_start..path_start + length) else {
        return Mark::Incomplete;
    };
    match rest.get(path_start + length) {
        None => Mark::Incomplete,
        Some(b'\n') => {
            let found = match reason {
                None => Found::Wrapper(path.to_vec()),
                Some(reason) => {
                    let mut report = reason;
                    report.push(0);
                    report.extend_from_slice(path);
                    Found::Unavailable(unavailable_message(&report))
                }
            };
            Mark::Complete {
                found,
                length: path_start + length + 1,
            }
        }
        Some(_) => Mark::Invalid,
    }
}

/// php が読み込みの fatal error として出した説明 `message` が、拡張が php を止めたときのものなら、その説明。
pub fn unavailable_in_fatal(message: &[u8]) -> Option<Vec<u8>> {
    let at = message.windows(FATAL.len()).position(|w| w == FATAL)?;
    let rest = &message[at + FATAL.len()..];
    let end = rest.windows(17).position(|w| w == b" cannot be used (")?;
    let reason_start = end + 17;
    let reason_end = reason_start + rest[reason_start..].iter().position(|&b| b == b')')?;
    let mut report = rest[reason_start..reason_end].to_vec();
    report.push(0);
    report.extend_from_slice(&rest[..end]);
    Some(unavailable_message(&report))
}

/// 理由と NUL の後に元のファイルのパスを並べたもののうち、パス。
fn path_of(report: &[u8]) -> &[u8] {
    report
        .iter()
        .position(|&b| b == 0)
        .map_or(report, |at| &report[at + 1..])
}

/// 計装済みのコードを読めなかった(理由が `unreadable`)か、内容が違った(`mismatch`)ときの説明。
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

/// `ptest mutate` のワーカーごとの通過記録の置き場のファイルを置く、計装済みコードのディレクトリの中の名前。
const HITS_DIR: &str = "hits";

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
    /// ワーカーに足す `-d extension=` の値([`ptest_core::extension::ExtensionUse::load`])。
    pub load_extension: Option<&'a OsStr>,
    /// 計装済みコードの構文を確かめる php を、同時にいくつまで動かすか。
    pub processes: usize,
    /// `ptest mutate` の準備か(計装済みコードの置き場を分け、拡張に mutant の切り替えを有効にさせる)。
    pub mutate: bool,
}

/// 計装済みコードと対応表を書き、計装済みコードを php がコンパイルできるかを確かめる。計装の誤りで
/// コンパイルできないファイルがあるか、書けなければ、実行を中止する問題を返す。
pub fn prepare(setup: &Setup<'_>) -> Result<Prepared, Problem> {
    let name = if setup.mutate { MUTATE_DIR } else { DIR };
    let dir = setup.root.join(PTEST_DIR).join(name);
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
    let parent = setup.root.join(PTEST_DIR);
    crate::library::reject_link(&parent).map_err(|e| unwritable(&parent, e))?;
    // 前の実行の計装済みコードは、ファイルが多いので、まず同時に消してから、残りをまとめて消す。リンクは
    // たどらない(リンクの先のファイルを消さない。`remove_dir_all` はリンクそのものだけを消す)
    let real_dir = |path: &Path| fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    if real_dir(&dir)
        && real_dir(&code)
        && let Ok(entries) = fs::read_dir(&code)
    {
        let old: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        parallel::each(setup.processes, old.len(), |index| {
            let _ignored = fs::remove_file(&old[index]);
        });
    }
    match fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(unwritable(&dir, error)),
    }
    fs::create_dir_all(&code).map_err(|e| unwritable(&code, e))?;
    // 検査用: 計装の誤りでコンパイルできなくなった場合を作るため、このファイルの計装済みのコードを壊す
    let broken = std::env::var_os("PTEST_BREAK_INSTRUMENTED").map(PathBuf::from);
    // ファイルを作る時間が大半で、同じディレクトリに同時に作っても速くならなかったので、順に書く
    let mut written = Vec::new();
    for (index, target) in setup.plan.targets.iter().enumerate() {
        let file = code.join(format!("{index}.php"));
        let mut code = std::borrow::Cow::from(target.code.as_slice());
        if broken.as_ref() == Some(&target.path) {
            code.to_mut().extend_from_slice(b"\n<?php (");
        }
        fs::write(&file, &code).map_err(|e| unwritable(&file, e))?;
        written.push((file, Fingerprint::of(&code)));
    }
    let files: Vec<&Path> = written.iter().map(|(file, _)| file.as_path()).collect();
    let left_out = lint(setup, &files)?;
    let excluded = exclusions(setup.plan, &left_out);
    let mut map = Vec::new();
    for (index, (target, (file, instrumented))) in
        setup.plan.targets.iter().zip(&written).enumerate()
    {
        if excluded[index] {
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
    if let Some(load) = setup.load_extension {
        let mut setting = OsString::from("extension=");
        setting.push(load);
        settings.push(setting);
    }
    // php は `-d` の値を ini として読むので、利用者が決めたディレクトリの名前(`"` や `${...}` を含み得る)を
    // 値に入れない。ワーカーはプロジェクトのルートで起動するので、ルートからの相対パスで渡す
    settings.push(OsString::from(format!("ptest.map={PTEST_DIR}/{name}/map")));
    settings.push(OsString::from(format!("ptest.records={records}")));
    let mut hits_dir = None;
    if setup.mutate {
        settings.push(OsString::from("ptest.mutate=1"));
        // 読み込みが返事をせずに終わったワーカー(fatal error、`exit()`、上限時間、異常終了)の、読み込みの間に
        // 通った行を、本体が読むため
        let hits = dir.join(HITS_DIR);
        fs::create_dir_all(&hits).map_err(|e| unwritable(&hits, e))?;
        hits_dir = Some(format!("{PTEST_DIR}/{name}/{HITS_DIR}"));
    }
    Ok(Prepared {
        process: CoverageProcess {
            settings,
            records,
            reports: Reports::default(),
            hits_dir,
        },
        keys: KeyMap::from_exclusions(setup.plan, &excluded),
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

/// 構文の確認のために php を起動できなかったので、実行を中止する問題。資源の制限で起動できなかったのなら、
/// 設定を直しても起動できないので、制限の確認を勧める。
fn lint_spawn_problem(error: &io::Error) -> Problem {
    let hint = if is_resource_limit(error) {
        RESOURCE_LIMIT_HINT
    } else {
        "ptest.toml の php を確認してください。"
    };
    Problem::new(
        ProblemKind::Internal,
        format!(
            "計装済みのコードの構文の確認(php -n -l)のために、php を起動できません({error})。{hint}"
        ),
        Vec::new(),
    )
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

/// `items` のそれぞれに `work` を、項目の数までのスレッドで同時に行う。結果は `items` の順。OS がスレッドを
/// 作らせなければ、作れた分で行う([`parallel::each`])。
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    parallel::each(items.len(), items.len(), |index| work(&items[index]))
}

/// 通過記録のキーから、ファイルと行を引く表。
#[derive(Debug, Clone)]
pub struct KeyMap {
    /// 基準の番号の昇順。
    files: Vec<KeyedFile>,
}

/// [`KeyMap::places`]。前に引いたキーのファイルと、その行の一覧の位置を覚えておく。
pub struct Places<'a> {
    files: &'a [KeyedFile],
    file: usize,
    line: usize,
}

impl Places<'_> {
    /// [`KeyMap::place`] と同じ結果を返す。キーが前のキーより小さくても正しく引ける(そのときは探し直す)。
    pub fn place(&mut self, key: u32) -> Option<(usize, u32)> {
        let files = self.files;
        let here = |index: usize| {
            files.get(index).is_some_and(|file| file.base < key)
                && files.get(index + 1).is_none_or(|next| key <= next.base)
        };
        if !here(self.file) {
            let from = if files.get(self.file).is_some_and(|file| file.base < key) {
                self.file
            } else {
                0
            };
            self.file =
                (from + files[from..].partition_point(|file| file.base < key)).checked_sub(1)?;
            self.line = 0;
        }
        let file = &files[self.file];
        let line = key - file.base;
        let lines = &file.lines;
        // 多くは、前の行の次の行。そうでなければ、前の行より後ろ(前のキーより小さければ初め)から探す
        if lines.get(self.line + 1) == Some(&line) {
            self.line += 1;
        } else {
            let from = if lines.get(self.line).is_some_and(|&l| l <= line) {
                self.line
            } else {
                0
            };
            self.line = from + lines[from..].partition_point(|&l| l < line);
        }
        (lines.get(self.line) == Some(&line)).then_some((self.file, line))
    }
}

#[derive(Debug, Clone)]
struct KeyedFile {
    /// キーの基準の番号。
    base: u32,
    /// 出力に使う形のパス。
    path: PathBuf,
    /// 通過記録を置いた行。昇順。
    lines: Vec<u32>,
}

/// 拡張に渡す表と本体の逆引き表から同じファイルを除く。
fn exclusions(plan: &CoveragePlan, left_out: &[usize]) -> Vec<bool> {
    let mut excluded = vec![false; plan.targets.len()];
    for &index in left_out {
        if let Some(slot) = excluded.get_mut(index) {
            *slot = true;
        }
    }
    excluded
}

impl KeyMap {
    /// `plan` の対象のうち、位置が `left_out` のものを除いた表。
    pub fn new(plan: &CoveragePlan, left_out: &[usize]) -> KeyMap {
        Self::from_exclusions(plan, &exclusions(plan, left_out))
    }

    fn from_exclusions(plan: &CoveragePlan, excluded: &[bool]) -> KeyMap {
        let mut files: Vec<KeyedFile> = plan
            .targets
            .iter()
            .zip(excluded)
            .filter(|(_, skip)| !**skip)
            .map(|(t, _)| KeyedFile {
                base: t.keys.base(),
                path: t.path.clone(),
                lines: t.lines.clone(),
            })
            .collect();
        files.sort_by_key(|file| file.base);
        KeyMap { files }
    }

    /// キー `key` のファイル(表の位置)と行。通過記録を置いた行のキーでなければ `None`。
    pub fn place(&self, key: u32) -> Option<(usize, u32)> {
        let index = self.files.partition_point(|file| file.base < key);
        let index = index.checked_sub(1)?;
        let file = &self.files[index];
        let line = key - file.base;
        file.lines
            .binary_search(&line)
            .is_ok()
            .then_some((index, line))
    }

    /// キーを続けて引くためのもの。テスト1件の通過記録のキーは昇順に届くので、前のキーの位置から引く
    /// (キーごとに表全体を探すと、通った行の多い実行で、本体が結果を読む合間に時間がかかった)。
    pub fn places(&self) -> Places<'_> {
        Places {
            files: &self.files,
            file: 0,
            line: 0,
        }
    }

    /// 表の全てのファイルの、通過記録を置いた行の数。
    pub fn lines_total(&self) -> u64 {
        self.files.iter().map(|file| file.lines.len() as u64).sum()
    }

    /// 表の位置 `index` のファイルの、出力に使う形のパス。
    pub fn path(&self, index: usize) -> &Path {
        &self.files[index].path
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
                    lines: (1..=u32::try_from(*lines).unwrap()).collect(),
                    keys: space.reserve(*lines).unwrap(),
                    mutations: None,
                })
                .collect(),
            tests: Default::default(),
            took: Default::default(),
            short_tag_files: Vec::new(),
        }
    }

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
                    "計装済みのコードの構文の確認(php -n -l)のために、php を起動できません({error})。メモリやプロセスの資源の制限(ulimit など)を確認してください。"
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
                "計装済みのコードの構文の確認(php -n -l)のために、php を起動できません({error})。ptest.toml の php を確認してください。"
            )
        );
    }

    #[test]
    fn excluded_files_leave_gaps_in_keys_but_not_in_file_indices() {
        let plan = plan(&[("a", 2), ("b", 2), ("c", 2), ("d", 2)]);
        let map = KeyMap::new(&plan, &[2, 0, 2]);
        assert_eq!(map.lines_total(), 4);
        assert_eq!(map.place(2), None);
        assert_eq!(map.place(3), Some((0, 1)));
        assert_eq!(map.place(5), None);
        assert_eq!(map.place(8), Some((1, 2)));
    }

    #[test]
    fn keys_are_read_back_as_the_file_and_the_line_they_were_made_from() {
        let plan = plan(&[("a.php", 3), ("b.php", 2)]);
        let keys = KeyMap::new(&plan, &[]);
        let key = |file: usize, line: u32| plan.targets[file].keys.key(line).unwrap();

        let read = |k: u32| {
            keys.place(k)
                .map(|(index, line)| (keys.path(index).to_path_buf(), line))
        };

        assert_eq!(read(key(0, 3)), Some((PathBuf::from("a.php"), 3)));
        assert_eq!(read(key(1, 1)), Some((PathBuf::from("b.php"), 1)));
        assert_eq!(read(0), None);
        assert_eq!(read(99), None);
    }

    #[test]
    fn keys_read_in_a_row_give_the_same_places_as_keys_read_one_by_one() {
        // 通過記録を置いた行: a(基準 0)は 2、5、6 行、b(基準 10)は 1、3 行、c(基準 20)は 4 行
        let keyed = |base: u32, path: &str, lines: &[u32]| KeyedFile {
            base,
            path: PathBuf::from(path),
            lines: lines.to_vec(),
        };
        let keys = KeyMap {
            files: vec![
                keyed(0, "a.php", &[2, 5, 6]),
                keyed(10, "b.php", &[1, 3]),
                keyed(20, "c.php", &[4]),
            ],
        };
        let ascending = [0, 1, 2, 3, 5, 6, 7, 10, 11, 12, 13, 15, 24, 25, 99];
        let out_of_order = [24, 2, 13, 13, 5, 0, 11];

        let mut in_a_row = keys.places();
        let ascending_places: Vec<_> = ascending.iter().map(|&k| in_a_row.place(k)).collect();
        let mut in_a_row = keys.places();
        let out_of_order_places: Vec<_> = out_of_order.iter().map(|&k| in_a_row.place(k)).collect();

        assert_eq!(
            ascending_places,
            vec![
                None,
                None,
                Some((0, 2)),
                None,
                Some((0, 5)),
                Some((0, 6)),
                None,
                None,
                Some((1, 1)),
                None,
                Some((1, 3)),
                None,
                Some((2, 4)),
                None,
                None
            ]
        );
        assert_eq!(
            out_of_order_places,
            vec![
                Some((2, 4)),
                Some((0, 2)),
                Some((1, 3)),
                Some((1, 3)),
                Some((0, 5)),
                None,
                Some((1, 1))
            ]
        );
        for (keys_read, places) in [
            (&ascending[..], &ascending_places),
            (&out_of_order[..], &out_of_order_places),
        ] {
            let one_by_one: Vec<_> = keys_read.iter().map(|&k| keys.place(k)).collect();
            assert_eq!(&one_by_one, places);
        }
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
    fn lines_of_the_extension_are_taken_out_of_stderr_whatever_the_path_contains_and_however_it_is_split()
     {
        let text: &[u8] = b"before\nptest-extension: unavailable mismatch 12:/a b\nc:d.php\nafter ptest-extension: x\n";
        let expected_message = "計装の対象のファイル /a b\nc:d.php の計装済みのコードが、ptest が書いたものと違います(ptest が書いた計装済みのコードが、実行の途中で書き換えられたか壊れました)";
        for split in 0..=text.len() {
            let mut filter = MarkFilter::default();
            let (mut out, mut found) = filter.feed(&text[..split]);
            let (more, more_found) = filter.feed(&text[split..]);
            out.extend(more);
            found.extend(more_found);
            out.extend(filter.finish());

            assert_eq!(
                String::from_utf8(out).unwrap(),
                "before\nafter ptest-extension: x\n",
                "{split}"
            );
            assert_eq!(found.len(), 1, "{split}");
            assert_eq!(
                found[0],
                Found::Unavailable(expected_message.as_bytes().to_vec())
            );
        }
    }

    #[test]
    fn line_of_the_extension_for_a_read_through_a_wrapper_gives_the_file() {
        let mut filter = MarkFilter::default();

        let (out, found) = filter.feed(b"a\nptest-extension: wrapper 6:/x.php\nb");

        assert_eq!(out, b"a\nb");
        assert_eq!(found, vec![Found::Wrapper(b"/x.php".to_vec())]);
    }

    #[test]
    fn output_that_only_ends_like_the_start_of_a_line_of_the_extension_mid_line_is_passed_at_once()
    {
        let mut filter = MarkFilter::default();

        let (out, found) = filter.feed(b"waiting to stop");

        assert_eq!(out, b"waiting to stop");
        assert!(found.is_empty());
        assert_eq!(filter.finish(), b"");
    }

    #[test]
    fn output_that_ends_with_the_start_of_a_line_of_the_extension_at_a_line_start_is_held() {
        let mut filter = MarkFilter::default();

        let (out, _) = filter.feed(b"one\nptest-ext");

        assert_eq!(out, b"one\n");
        assert_eq!(filter.finish(), b"ptest-ext");
    }

    #[test]
    fn start_of_a_line_of_the_extension_is_held_only_after_a_line_end_from_an_earlier_read() {
        let mut filter = MarkFilter::default();

        let (first, _) = filter.feed(b"partial");
        let (second, _) = filter.feed(b" ptest-ext");
        let (third, _) = filter.feed(b"\n");
        let (fourth, _) = filter.feed(b"ptest-ext");

        assert_eq!(first, b"partial");
        assert_eq!(second, b" ptest-ext");
        assert_eq!(third, b"\n");
        assert_eq!(fourth, b"");
        assert_eq!(filter.finish(), b"ptest-ext");
    }

    #[test]
    fn line_of_the_extension_split_across_three_reads_is_recognised() {
        let mut filter = MarkFilter::default();
        let (mut out, mut found) = filter.feed(b"a\nptest-ext");
        for part in [&b"ension: unavailable unread"[..], b"able 4:/a.p\nb\n"] {
            let (more, more_found) = filter.feed(part);
            out.extend(more);
            found.extend(more_found);
        }

        assert_eq!(out, b"a\nb\n");
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn line_that_only_resembles_a_line_of_the_extension_is_passed_unchanged() {
        let text: &[u8] =
            b"ptest-extension: unavailable Not a line\nptest-extension: unavailable x 99:/a\n";
        let mut filter = MarkFilter::default();

        let (mut out, found) = filter.feed(text);
        out.extend(filter.finish());

        assert_eq!(out, text);
        assert!(found.is_empty());
    }

    #[test]
    fn fatal_error_of_the_extension_is_told_from_other_fatal_errors() {
        let message = b"Fatal error: ptest: the instrumented code of /p/src/a.php cannot be used (unreadable); php is stopped";

        assert_eq!(
            String::from_utf8(unavailable_in_fatal(message).unwrap()).unwrap(),
            "計装の対象のファイル /p/src/a.php の計装済みのコードを読めません(ptest が書いた計装済みのコードが、実行の途中で消されたか壊れました)"
        );
        assert_eq!(
            unavailable_in_fatal(b"Fatal error: Cannot redeclare f()"),
            None
        );
    }

    #[test]
    fn record_store_is_one_longer_than_the_largest_key() {
        let plan = plan(&[("a.php", 3), ("b.php", 2)]);

        assert_eq!(records(&plan), Ok(6));
        assert_eq!(
            records(&CoveragePlan {
                targets: vec![],
                tests: Default::default(),
                took: Default::default(),
                short_tag_files: Vec::new(),
            }),
            Ok(1)
        );
    }
}
