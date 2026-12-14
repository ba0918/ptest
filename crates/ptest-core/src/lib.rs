//! ptest の本体のうち、PHP を実行せずにできる部分: 設定の読み込み、テストの発見、実行前のエラーの判定、
//! カバレッジのための計装。
#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod accepted;
pub mod affected;
pub mod check;
pub mod config;
pub mod coverage;
pub mod discovery;
pub mod extension;
pub mod instrument;
pub mod mutation;
pub mod parallel;
pub mod php_version;
pub mod problem;
pub mod since;
pub mod xxh64;

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use check::{RunFile, SelectedTest, Selection};
use config::{Config, Purpose};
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
    let discovery =
        discovery::discover_with_sources(root, &config.tests, &config.sources, syntax, cpu_count)
            .map_err(|p| vec![p])?;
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
    /// テストのディレクトリの全ての PBT のテストの ID(パスと `--filter` で絞る前)。保存した seed のうち、
    /// 捨てるものを決めるのに使う。
    pub pbt_tests: Vec<String>,
    /// テストのディレクトリの全てのテスト関数の ID(パスと `--filter` で絞る前)。
    pub test_ids: Vec<String>,
    /// 計装する実行の、今の内容(版と名前の索引)。計装しない実行では `None`。
    pub current: Option<affected::version::Current>,
}

/// テストのディレクトリの全ての PBT のテストの ID。
pub fn pbt_test_ids(discovery: &discovery::Discovery) -> Vec<String> {
    discovery
        .files
        .iter()
        .flat_map(discovery::DiscoveredFile::tests)
        .filter(|test| test.pbt)
        .map(|test| test.id)
        .collect()
}

/// `ptest run` の対象のファイルを求める。実行前のエラーは `ptest list` と同じ判定に、`ptest run`
/// だけの判定を加える。`coverage`(`--coverage`)なら、`sources` のディレクトリが無いことと、計装の
/// 対象のファイルが解析できないことと、設定の `php` で ptest の拡張を使えないことも、実行前のエラーにする。
/// 計装は、`cpu_count`(CPU のコアの数)までのスレッドで行う(ワーカーの数には関わらない)。
pub fn plan_run(
    root: &Path,
    cpu_count: NonZeroUsize,
    paths: &[PathBuf],
    filter: Option<&str>,
    coverage: bool,
) -> Result<RunPlan, Vec<Problem>> {
    let instrumentation = coverage.then_some(coverage::Instrumentation::Branches);
    plan_run_with(root, cpu_count, paths, filter, instrumentation)
}

/// [`plan_run`]。`instrumentation` が `Some` なら、それを埋め込む計装の実行(`--coverage` と同じ実行前のエラー)
/// にする。`ptest fuzz` は、分岐の記録を埋め込まない([`coverage::Instrumentation::Lines`])。
pub fn plan_run_with(
    root: &Path,
    cpu_count: NonZeroUsize,
    paths: &[PathBuf],
    filter: Option<&str>,
    instrumentation: Option<coverage::Instrumentation>,
) -> Result<RunPlan, Vec<Problem>> {
    let coverage = instrumentation.is_some();
    let purpose = if coverage {
        Purpose::InstrumentedRun
    } else {
        Purpose::Plain
    };
    let config = config::load_for(root, cpu_count, purpose)?;
    let (php, first) = extension::inspect(&config.php, root, coverage).map_err(|p| vec![p])?;
    let discovery = discovery::discover_with_sources(
        root,
        &config.tests,
        &config.sources,
        php.syntax,
        cpu_count,
    )
    .map_err(|p| vec![p])?;
    let checked = check::check_for_run(
        root,
        &config.tests,
        &discovery,
        &Selection { paths, filter },
    );
    let planned = instrumentation
        .map(|mode| coverage::plan(root, &config, &discovery, php.syntax, cpu_count, mode));
    let extension = coverage
        .then(|| extension::check_with(&config.php, root, config.extension.as_deref(), first));
    let pbt_tests = pbt_test_ids(&discovery);
    let test_ids: Vec<String> = discovery
        .files
        .iter()
        .flat_map(discovery::DiscoveredFile::tests)
        .map(|test| test.id)
        .collect();
    match (checked, planned, extension) {
        (Ok(files), None, None) => Ok(RunPlan {
            config,
            files,
            php,
            coverage: None,
            extension: None,
            pbt_tests,
            test_ids,
            current: None,
        }),
        (Ok(files), Some(Ok(plan)), Some(Ok(extension))) => {
            let current =
                affected::version::current(root, &config, &discovery, &plan.sources, &php.version);
            Ok(RunPlan {
                config,
                files,
                php,
                coverage: Some(plan),
                extension: Some(extension),
                pbt_tests,
                test_ids,
                current: Some(current),
            })
        }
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

/// `ptest mutate` で実行するもの。
pub struct MutatePlan {
    pub config: Config,
    /// 全てのテストファイル(テストは絞り込まない)。
    pub files: Vec<RunFile>,
    pub php: PhpFacts,
    /// 計装するもの。各 [`coverage::Target`] は mutant の一覧を持つ。
    pub coverage: CoveragePlan,
    pub extension: ExtensionUse,
}

/// `ptest mutate` の実行前の確認と計装。`ptest run --coverage` の実行前のエラー(絞り込みの誤りを除く)に
/// 加えて、`paths` が存在しないか `sources` の外にあれば、絞り込みの誤りにする。
pub fn plan_mutate(
    root: &Path,
    cpu_count: NonZeroUsize,
    paths: &[PathBuf],
) -> Result<MutatePlan, Vec<Problem>> {
    let config = config::load_for(root, cpu_count, Purpose::InstrumentedRun)?;
    let (php, first) = extension::inspect(&config.php, root, true).map_err(|p| vec![p])?;
    let discovery = discovery::discover_with_sources(
        root,
        &config.tests,
        &config.sources,
        php.syntax,
        cpu_count,
    )
    .map_err(|p| vec![p])?;
    let checked = check::check_for_run(
        root,
        &config.tests,
        &discovery,
        &Selection {
            paths: &[],
            filter: None,
        },
    );
    let planned = coverage::plan(
        root,
        &config,
        &discovery,
        php.syntax,
        cpu_count,
        coverage::Instrumentation::Mutants,
    );
    let extension = extension::check_with(&config.php, root, config.extension.as_deref(), first);
    let outside = mutation::check_paths(root, &config, paths);
    match (checked, planned, extension, outside) {
        (Ok(files), Ok(coverage), Ok(extension), Ok(())) => Ok(MutatePlan {
            config,
            files,
            php,
            coverage,
            extension,
        }),
        (checked, planned, extension, outside) => {
            let mut problems = checked.err().unwrap_or_default();
            problems.extend(planned.err().unwrap_or_default());
            problems.extend(extension.err().unwrap_or_default());
            problems.extend(outside.err().unwrap_or_default());
            check::sort_problems(&mut problems);
            problems.dedup();
            Err(problems)
        }
    }
}

/// `ptest accept` で、今のソースの mutant を求めるもの。
pub struct AcceptPlan {
    pub config: Config,
    /// 計装するもの。各 [`coverage::Target`] は mutant の一覧を持つ。
    pub coverage: CoveragePlan,
}

/// `ptest accept` の確認と計装。設定、php、`sources` の解析までは `ptest mutate` と同じものを行う
/// (同じ構文のバージョンで解析しないと、ID が `ptest mutate` と一致しない)。拡張は確かめない。
pub fn plan_accept(root: &Path, cpu_count: NonZeroUsize) -> Result<AcceptPlan, Vec<Problem>> {
    let config = config::load_for(root, cpu_count, Purpose::Instrument)?;
    let php = php_version::inspect(&config.php, root).map_err(|p| vec![p])?;
    let discovery = discovery::discover(root, &config.tests, php.syntax).map_err(|p| vec![p])?;
    let coverage = coverage::plan(
        root,
        &config,
        &discovery,
        php.syntax,
        cpu_count,
        coverage::Instrumentation::Mutants,
    )?;
    Ok(AcceptPlan { config, coverage })
}
