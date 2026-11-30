//! `--coverage` の実行の計画: 設定の `sources` 以下から計装の対象のファイルを選び、計装する。PHP は実行しない。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::check::{content_problem, walk_problem};
use crate::config::Config;
use crate::discovery::files::{SourceFile, php_files, resolve};
use crate::discovery::{DiscoveredFile, Discovery, FileContent};
use crate::instrument::{FileKeys, InstrumentError, KeySpace, line_count, with_instrumenter};
use crate::php_version::SyntaxVersion;
use crate::problem::{Problem, ProblemKind};

/// 計装しない、プロジェクトのルートの下のディレクトリ。
const EXCLUDED_DIRS: [&str; 2] = ["vendor", ".ptest"];

/// `--coverage` の実行で計装するもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoveragePlan {
    /// 計装の対象のファイル。パスのバイト列の昇順。
    pub targets: Vec<Target>,
}

/// 計装の対象のファイル1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// 出力に使う形のパス。
    pub path: PathBuf,
    /// リンクを解決した実体のパス。php が読み込んだファイルに付ける名前。
    pub real: PathBuf,
    /// 読んだときの更新時刻(UNIX 時刻の秒)。
    pub mtime: i64,
    /// 計装済みのソース。
    pub code: Vec<u8>,
    /// 通過記録を置いた行。昇順。
    pub lines: Vec<u32>,
    /// このファイルの通過記録のキーの範囲。
    pub keys: FileKeys,
}

/// `config.sources` 以下の `.php` ファイルのうち、テストファイル(`discovery` で見つけたもの)、準備ファイル、
/// ルートの `vendor/` と `.ptest/` 以下を除いたものを、`syntax` の構文で計装する。開始タグが1つも無い
/// ファイルは除く。解析できないファイルと読めないディレクトリは、構文エラーとして返す。
pub fn plan(
    root: &Path,
    config: &Config,
    discovery: &Discovery,
    syntax: SyntaxVersion,
) -> Result<CoveragePlan, Vec<Problem>> {
    let excluded = Excluded::new(root, config, discovery);
    let (files, walk_errors) = php_files(root, &config.sources);
    let mut problems: Vec<Problem> = walk_errors
        .iter()
        .filter(|error| !excluded.dir(&root.join(&error.path)))
        .map(walk_problem)
        .collect();
    let files: Vec<SourceFile> = files.into_iter().filter(|f| !excluded.file(f)).collect();
    let instrumented = with_instrumenter(|instrumenter| {
        let mut space = KeySpace::new();
        let mut targets = Vec::new();
        let mut problems = Vec::new();
        for file in files {
            match read(&file) {
                Read::Source { bytes, mtime } => {
                    // 開始タグが無ければ、ファイル全体が PHP のコードの外の文字で、実行可能な行が無い
                    if !bytes.windows(2).any(|w| w == b"<?") {
                        continue;
                    }
                    let keys = match space.reserve(line_count(&bytes)) {
                        Ok(keys) => keys,
                        Err(_) => {
                            problems.push(too_many_lines(&file));
                            continue;
                        }
                    };
                    match instrumenter.instrument(&bytes, syntax, &keys) {
                        Ok(result) => targets.push(Target {
                            path: file.path,
                            real: file.real,
                            mtime,
                            code: result.source,
                            lines: result.lines,
                            keys,
                        }),
                        Err(InstrumentError::Syntax(error)) => {
                            problems.extend(content_problem(&DiscoveredFile {
                                file,
                                content: FileContent::Syntax(error),
                            }));
                        }
                        Err(InstrumentError::KeyRange { .. }) => {
                            problems.push(too_many_lines(&file));
                        }
                        Err(InstrumentError::Thread(error)) => {
                            problems.push(thread_problem(&error));
                        }
                    }
                }
                Read::Failed(content) => {
                    problems.extend(content_problem(&DiscoveredFile { file, content }));
                }
            }
        }
        (targets, problems)
    });
    let (targets, found) =
        instrumented.map_err(|error| vec![thread_problem(&error.to_string())])?;
    problems.extend(found);
    if problems.is_empty() {
        Ok(CoveragePlan { targets })
    } else {
        Err(problems)
    }
}

/// 計装しないファイルとディレクトリ。
struct Excluded {
    /// テストファイルと準備ファイルの実体のパス。
    files: HashSet<PathBuf>,
    /// ルートの `vendor/` と `.ptest/`。書いたままの形と、リンクを解決した形。
    dirs: Vec<PathBuf>,
}

impl Excluded {
    fn new(root: &Path, config: &Config, discovery: &Discovery) -> Excluded {
        let mut files: HashSet<PathBuf> = discovery
            .files
            .iter()
            .filter(|file| file.is_test_file())
            .map(|file| file.file.real.clone())
            .collect();
        if let Some(bootstrap) = &config.bootstrap
            && let Ok(real) = fs::canonicalize(root.join(bootstrap))
        {
            files.insert(real);
        }
        let resolved = resolve(root);
        let real = fs::canonicalize(root).unwrap_or_else(|_| resolved.clone());
        let dirs = EXCLUDED_DIRS
            .iter()
            .flat_map(|dir| [resolved.join(dir), real.join(dir)])
            .collect();
        Excluded { files, dirs }
    }

    fn dir(&self, path: &Path) -> bool {
        let path = resolve(path);
        self.dirs.iter().any(|dir| path.starts_with(dir))
    }

    fn file(&self, file: &SourceFile) -> bool {
        self.files.contains(&file.real)
            || self
                .dirs
                .iter()
                .any(|dir| file.absolute.starts_with(dir) || file.real.starts_with(dir))
    }
}

enum Read {
    Source {
        bytes: Vec<u8>,
        mtime: i64,
    },
    /// 読めないか、パスが UTF-8 として正しくない。
    Failed(FileContent),
}

/// ファイルの更新時刻と中身を読む。更新時刻は中身より先に読む(読んだ後に書き換えられたら、更新時刻が
/// 変わったことで分かるように)。
fn read(file: &SourceFile) -> Read {
    if !file.utf8_path {
        return Read::Failed(FileContent::PathNotUtf8);
    }
    if let Some(reason) = &file.unreadable {
        return Read::Failed(FileContent::Unreadable(reason.clone()));
    }
    let mtime = match fs::metadata(&file.absolute).and_then(|m| m.modified()) {
        Ok(time) => match time.duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
            Err(before) => i64::try_from(before.duration().as_secs()).map_or(i64::MIN, |s| -s),
        },
        Err(error) => return Read::Failed(FileContent::Unreadable(error.to_string())),
    };
    match fs::read(&file.absolute) {
        Ok(bytes) => Read::Source { bytes, mtime },
        Err(error) => Read::Failed(FileContent::Unreadable(error.to_string())),
    }
}

fn too_many_lines(file: &SourceFile) -> Problem {
    Problem::new(
        ProblemKind::Internal,
        format!(
            "計装の対象のファイルの行数の合計が、ptest の扱える数({} 行)を超えました({} で超えました)。sources を絞ってください。",
            u32::MAX,
            crate::problem::path_text(&file.path)
        ),
        Vec::new(),
    )
}

fn thread_problem(error: &str) -> Problem {
    Problem::new(
        ProblemKind::Internal,
        format!(
            "計装に使うスレッドを作れませんでした({error})。メモリやプロセスの資源の制限(ulimit など)を確認してください。"
        ),
        Vec::new(),
    )
}
