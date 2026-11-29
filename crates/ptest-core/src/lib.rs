//! ptest の本体のうち、PHP を実行せずにできる部分: 設定の読み込み、テストの発見、実行前のエラーの判定、
//! カバレッジのための計装。
#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod check;
pub mod config;
pub mod discovery;
pub mod instrument;
pub mod php_version;
pub mod problem;

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use check::{RunFile, SelectedTest, Selection};
use config::Config;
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
}

/// `ptest run` の対象のファイルを求める。実行前のエラーは `ptest list` と同じ判定に、`ptest run`
/// だけの判定を加える。
pub fn plan_run(
    root: &Path,
    cpu_count: NonZeroUsize,
    paths: &[PathBuf],
    filter: Option<&str>,
) -> Result<RunPlan, Vec<Problem>> {
    let config = config::load(root, cpu_count)?;
    let php = php_version::inspect(&config.php, root).map_err(|p| vec![p])?;
    let discovery = discovery::discover(root, &config.tests, php.syntax).map_err(|p| vec![p])?;
    let files = check::check_for_run(
        root,
        &config.tests,
        &discovery,
        &Selection { paths, filter },
    )?;
    Ok(RunPlan { config, files, php })
}
