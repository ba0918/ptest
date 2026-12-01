//! ptest の本体のうち、PHP を実行せずにできる部分: 設定の読み込み、テストの発見、実行前のエラーの判定、
//! カバレッジのための計装。
#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod check;
pub mod config;
pub mod coverage;
pub mod discovery;
pub mod extension;
pub mod instrument;
pub mod php_version;
pub mod problem;
pub mod xxh64;

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use check::{RunFile, SelectedTest, Selection};
use config::Config;
use coverage::CoveragePlan;
use extension::ExtensionUse;
use php_version::PhpFacts;
use problem::Problem;

/// `ptest list` の対象のテストを求める。設定の誤りと「php が使えない」は、その時点で返す。
pub fn list_tests(
    root: &Path,
    cpu_count: NonZeroUsize,
    paths: &[PathBuf],
    filter: Option<&str>,
) -> Result<Vec<SelectedTest>, Vec<Problem>> {
    let config = config::load(root, cpu_count)?;
    let syntax = php_version::syntax_version_of(&config.php, root).map_err(|p| vec![p])?;
    let discovery = discovery::discover(root, &config.tests, syntax).map_err(|p| vec![p])?;
    check::check(
        root,
        &config.tests,
        &discovery,
        &Selection { paths, filter },
    )
}

/// `ptest run` で実行するもの。
pub struct RunPlan {
    pub config: Config,
    pub files: Vec<RunFile>,
    /// 設定の `php` に問い合わせて分かったこと。
    pub php: PhpFacts,
    /// `--coverage` の実行で計装するもの。`--coverage` でなければ `None`。
    pub coverage: Option<CoveragePlan>,
    /// `--coverage` の実行で、ptest の拡張をワーカーにどう読み込ませるか。`--coverage` でなければ `None`。
    pub extension: Option<ExtensionUse>,
}

/// `ptest run` の対象のファイルを求める。実行前のエラーは `ptest list` と同じ判定に、`ptest run`
/// だけの判定を加える。`coverage`(`--coverage`)なら、`sources` のディレクトリが無いことと、計装の
/// 対象のファイルが解析できないことと、設定の `php` で ptest の拡張を使えないことも、実行前のエラーにする。
/// 計装は、ワーカーの数(`workers` は `--workers`、無ければ設定の `workers`)までのスレッドで行う。
pub fn plan_run(
    root: &Path,
    cpu_count: NonZeroUsize,
    workers: Option<NonZeroUsize>,
    paths: &[PathBuf],
    filter: Option<&str>,
    coverage: bool,
) -> Result<RunPlan, Vec<Problem>> {
    let config = config::load_for(root, cpu_count, coverage)?;
    let threads = workers.unwrap_or(config.workers);
    let php = php_version::inspect(&config.php, root).map_err(|p| vec![p])?;
    let discovery = discovery::discover(root, &config.tests, php.syntax).map_err(|p| vec![p])?;
    let checked = check::check_for_run(
        root,
        &config.tests,
        &discovery,
        &Selection { paths, filter },
    );
    let planned = coverage.then(|| coverage::plan(root, &config, &discovery, php.syntax, threads));
    let extension = coverage.then(|| extension::check(&config.php, root));
    match (checked, planned, extension) {
        (Ok(files), None, None) => Ok(RunPlan {
            config,
            files,
            php,
            coverage: None,
            extension: None,
        }),
        (Ok(files), Some(Ok(plan)), Some(Ok(extension))) => Ok(RunPlan {
            config,
            files,
            php,
            coverage: Some(plan),
            extension: Some(extension),
        }),
        (checked, planned, extension) => {
            let mut problems = checked.err().unwrap_or_default();
            problems.extend(planned.and_then(Result::err).unwrap_or_default());
            problems.extend(extension.and_then(Result::err).unwrap_or_default());
            check::sort_problems(&mut problems);
            // テストのディレクトリと sources の両方にあるファイルは、同じ誤りを1回だけ報告する
            problems.dedup();
            Err(problems)
        }
    }
}
