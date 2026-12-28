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
pub mod setup;
pub mod since;
pub mod unchanged;
pub mod xxh64;

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use check::{RunFile, RunTest, SelectedTest, Selection};
use config::{Config, Purpose};
use coverage::CoveragePlan;
use discovery::reads::Reads;
use extension::ExtensionUse;
use php_version::PhpFacts;
use problem::{Notice, Problem};

/// `ptest list` の対象のテストを求める。設定の誤りと「php が使えない」は、その時点で返す。
pub fn list_tests(
    root: &Path,
    cpu_count: NonZeroUsize,
    paths: &[PathBuf],
    filter: Option<&str>,
) -> Result<Vec<SelectedTest>, Vec<Problem>> {
    let config = config::load_for_tests(root, cpu_count, Purpose::Plain)?;
    let syntax = php_version::syntax_version_of(&config.php, root).map_err(|p| vec![p])?;
    let discovery = discovery::discover_with_sources(
        root,
        &config.tests,
        config.source_dirs(),
        syntax,
        cpu_count,
    )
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
    /// `sources` の中どうしの名前の重複の通知(`isolate_files` が `true` なら空)。複数のテストファイルを同じ
    /// ワーカーで実行する `ptest run` だけが出す。
    pub duplicate_sources: Vec<Notice>,
}

/// `sources` の中どうしの名前の重複の通知。テストファイルごとにワーカーを分けるなら、結果に影響しないので無い。
fn duplicate_sources(config: &Config, discovery: &discovery::Discovery) -> Vec<Notice> {
    if config.isolate_files {
        return Vec::new();
    }
    check::duplicate_source_notices(discovery)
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
    let instrumentation =
        coverage.then_some((coverage::Instrumentation::Branches, "ptest run --coverage"));
    plan_run_with(root, cpu_count, paths, filter, instrumentation)
}

/// [`plan_run`]。`instrumentation` が `Some` なら、その計装を埋め込む実行(`--coverage` と同じ実行前のエラー)
/// にする。組の2つ目は、実行前のエラーに書く操作の名前(`ptest run --affected` など)。`ptest fuzz` は、分岐の
/// 記録を埋め込まない([`coverage::Instrumentation::Lines`])。
pub fn plan_run_with(
    root: &Path,
    cpu_count: NonZeroUsize,
    paths: &[PathBuf],
    filter: Option<&str>,
    instrumentation: Option<(coverage::Instrumentation, &str)>,
) -> Result<RunPlan, Vec<Problem>> {
    plan_with_comparison(root, cpu_count, paths, filter, instrumentation, None)
        .map(|(plan, _)| plan)
}

pub fn plan_with_comparison(
    root: &Path,
    cpu_count: NonZeroUsize,
    paths: &[PathBuf],
    filter: Option<&str>,
    instrumentation: Option<(coverage::Instrumentation, &str)>,
    compare: Option<&str>,
) -> Result<(RunPlan, Option<RunFile>), Vec<Problem>> {
    let coverage = instrumentation.is_some();
    let purpose = if coverage {
        Purpose::InstrumentedRun
    } else {
        Purpose::Plain
    };
    let config = config::load_for_tests(root, cpu_count, purpose)?;
    let (php, first) = extension::inspect(&config.php, root, coverage).map_err(|p| vec![p])?;
    let discovery = discovery::discover_with_sources(
        root,
        &config.tests,
        config.source_dirs(),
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
    let comparison = compare
        .map(|id| {
            let all = discovery
                .files
                .iter()
                .filter_map(|file| check::run_file(file, None));
            let mut matches = Vec::new();
            for mut file in all {
                for mut test in std::mem::take(&mut file.tests) {
                    match &mut test.cases {
                        check::RunCases::None if test.id == id => (),
                        check::RunCases::Listed { labels, selected } => {
                            selected.retain(|&i| format!("{}[{}]", test.id, labels[i]) == id);
                            if selected.is_empty() {
                                continue;
                            }
                        }
                        check::RunCases::None | check::RunCases::From(_) => continue,
                    }
                    matches.push(RunFile {
                        tests: vec![test],
                        ..file.clone()
                    });
                }
            }
            if matches.len() != 1 {
                return Err(vec![Problem::new(
                    crate::problem::ProblemKind::Filter,
                    format!("--compare {id} must match exactly one static test ID."),
                    vec![],
                )]);
            }
            Ok(matches.remove(0))
        })
        .transpose();
    let (comparison, mut problems) = match comparison {
        Ok(file) => (file, Vec::new()),
        Err(errors) => (None, errors),
    };
    let planned = instrumentation
        .map(|(mode, _)| coverage::plan(root, &config, &discovery, php.syntax, cpu_count, mode));
    let extension = instrumentation.map(|(_, operation)| {
        extension::check_with(
            &config.php,
            root,
            config.extension.as_deref(),
            first,
            operation,
        )
    });
    let mut pbt_tests = Vec::new();
    let mut test_ids = Vec::new();
    for test in discovery
        .files
        .iter()
        .flat_map(discovery::DiscoveredFile::tests)
    {
        if test.pbt {
            pbt_tests.push(test.id.clone());
        }
        test_ids.push(test.id);
    }
    let duplicate_sources = duplicate_sources(&config, &discovery);
    match (checked, planned, extension) {
        (Ok(files), None, None) if problems.is_empty() => Ok(RunPlan {
            config,
            files,
            php,
            coverage: None,
            extension: None,
            pbt_tests,
            test_ids,
            current: None,
            duplicate_sources,
        }),
        (Ok(files), Some(Ok(plan)), Some(Ok(extension))) if problems.is_empty() => {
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
                duplicate_sources,
            })
        }
        (checked, planned, extension) => {
            problems.extend(checked.err().unwrap_or_default());
            problems.extend(planned.and_then(Result::err).unwrap_or_default());
            problems.extend(extension.and_then(Result::err).unwrap_or_default());
            check::sort_problems(&mut problems);
            // テストのディレクトリと sources の両方にあるファイルは、同じ誤りを1回だけ報告する
            problems.dedup();
            Err(problems)
        }
    }
    .map(|plan| (plan, comparison))
}

/// ブラウザテストの専用ディレクトリのものを除いたテストファイルと、除いたテストの件数(`#[Skip]` のテストを除く)。
pub fn without_browser_tests(config: &Config, files: Vec<RunFile>) -> (Vec<RunFile>, usize) {
    let (browser, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|file| {
        config
            .browser
            .as_ref()
            .is_some_and(|b| b.owns(&file.absolute))
    });
    let count = browser
        .iter()
        .flat_map(|file| &file.tests)
        .filter(|test| test.skip_reason.is_none())
        .map(RunTest::initial_count)
        .sum();
    (files, count)
}

/// `ptest mutate` で実行するもの。
pub struct MutatePlan {
    pub config: Config,
    /// ブラウザテストの専用ディレクトリのものを除く、全てのテストファイル(テストは絞り込まない)。
    pub files: Vec<RunFile>,
    /// 実行しないブラウザテストの件数(`#[Skip]` のテストを除く)。
    pub browser_tests_not_run: usize,
    pub php: PhpFacts,
    /// 計装するもの。各 [`coverage::Target`] は mutant の一覧を持つ。
    pub coverage: CoveragePlan,
    pub extension: ExtensionUse,
    /// [`RunPlan::duplicate_sources`]。
    pub duplicate_sources: Vec<Notice>,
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
        config.source_dirs(),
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
    let extension = extension::check_with(
        &config.php,
        root,
        config.extension.as_deref(),
        first,
        "ptest mutate",
    );
    let outside = mutation::check_paths(root, &config, paths);
    match (checked, planned, extension, outside) {
        (Ok(files), Ok(coverage), Ok(extension), Ok(())) => {
            // ブラウザとサーバーは fork した子の間で共有できないので、ブラウザテストは実行しない
            let (files, browser_tests_not_run) = without_browser_tests(&config, files);
            Ok(MutatePlan {
                duplicate_sources: duplicate_sources(&config, &discovery),
                config,
                files,
                browser_tests_not_run,
                php,
                coverage,
                extension,
            })
        }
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

/// `ptest coverage` で使うもの。
pub struct ReportPlan {
    pub config: Config,
    pub php: PhpFacts,
    /// 今のソースの解析(計装済みコードは書かない)。
    pub coverage: CoveragePlan,
    /// 出す対象の、`coverage.targets` の位置と、そのファイルを直接渡したか。位置の昇順。
    pub selected: Vec<(usize, bool)>,
    /// 今見つかるテスト(絞り込みなし)。テストファイル(出力に使う形のパス)ごと。
    pub tests: Vec<(PathBuf, Vec<ReportTest>)>,
}

/// 今見つかるテスト関数1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportTest {
    pub known: coverage::KnownTest,
    /// `#[Skip]` が付いているか。
    pub skipped: bool,
}

/// `ptest coverage` の確認と解析。設定、php(拡張は確かめない)、テストの発見と検査、`sources` の解析は
/// `ptest run --coverage` と同じ実行前のエラーにする。`paths` が無い、`sources` の外にある、計装の対象でない
/// ファイルを直接渡した、は絞り込みの誤り。何も書かない。
pub fn plan_report(
    root: &Path,
    cpu_count: NonZeroUsize,
    paths: &[PathBuf],
) -> Result<ReportPlan, Vec<Problem>> {
    report_plan(root, cpu_count, Some(paths), &mut Reads::default())
}

/// `ptest dashboard` の確認と解析。計装の対象の全てのファイルを出す対象にする他は、[`plan_report`] と同じ。
/// 読んだものを `reads` に残す。
pub fn plan_dashboard(
    root: &Path,
    cpu_count: NonZeroUsize,
    reads: &mut Reads,
) -> Result<ReportPlan, Vec<Problem>> {
    report_plan(root, cpu_count, None, reads)
}

/// `paths` が `None` なら、計装の対象の全てのファイルを出す。
fn report_plan(
    root: &Path,
    cpu_count: NonZeroUsize,
    paths: Option<&[PathBuf]>,
    reads: &mut Reads,
) -> Result<ReportPlan, Vec<Problem>> {
    let config = config::load_for(root, cpu_count, Purpose::Instrument)?;
    let php = php_version::inspect(&config.php, root).map_err(|p| vec![p])?;
    let discovery = discovery::discover_with_sources_reading(
        root,
        &config.tests,
        config.source_dirs(),
        php.syntax,
        cpu_count,
        reads,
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
    let planned = coverage::plan_reading(
        root,
        &config,
        &discovery,
        php.syntax,
        cpu_count,
        coverage::Instrumentation::Branches,
        reads,
    );
    let outside = mutation::check_paths(root, &config, paths.unwrap_or_default());
    let planned = match (checked, planned, outside) {
        (Ok(_), Ok(planned), Ok(())) => planned,
        (checked, planned, outside) => {
            let mut problems = checked.err().unwrap_or_default();
            problems.extend(planned.err().unwrap_or_default());
            problems.extend(outside.err().unwrap_or_default());
            check::sort_problems(&mut problems);
            problems.dedup();
            return Err(problems);
        }
    };
    let selected = match paths {
        Some(paths) => report_targets(root, &planned, paths)?,
        None => planned
            .targets
            .iter()
            .enumerate()
            .filter(|(_, target)| !target.excluded)
            .map(|(index, _)| (index, false))
            .collect(),
    };
    let tests = discovery
        .files
        .iter()
        .filter(|file| file.is_test_file())
        .map(|file| {
            let tests = file
                .tests()
                .into_iter()
                .map(|test| ReportTest {
                    skipped: test.skip_reason.is_some(),
                    known: coverage::KnownTest::from_test(test),
                })
                .collect();
            (file.file.path.clone(), tests)
        })
        .collect();
    Ok(ReportPlan {
        config,
        php,
        coverage: planned,
        selected,
        tests,
    })
}

/// `paths`(どれも存在し、`sources` の中にある)を、計装の対象のファイルの位置と、直接渡したかにする。同じ
/// 実体のファイルは1回にし、直接渡していればファイルを渡した扱いにする。計装の対象でないファイル(計装しない
/// `declare(ticks=...)` か `__halt_compiler()` のあるファイルを含む)を直接渡したら絞り込みの誤り。ディレクトリの
/// 下のそれらのファイルは出さない。
fn report_targets(
    root: &Path,
    plan: &CoveragePlan,
    paths: &[PathBuf],
) -> Result<Vec<(usize, bool)>, Vec<Problem>> {
    let mut selected: std::collections::BTreeMap<usize, bool> = std::collections::BTreeMap::new();
    let mut problems = Vec::new();
    for path in paths {
        let Ok(real) = std::fs::canonicalize(root.join(path)) else {
            continue;
        };
        if real.is_dir() {
            for (index, target) in plan.targets.iter().enumerate() {
                if !target.excluded && plan.is_selected_by(&target.real, &real) {
                    selected.entry(index).or_insert(false);
                }
            }
            continue;
        }
        match plan
            .targets
            .iter()
            .position(|target| !target.excluded && target.real == real)
        {
            Some(index) => {
                selected.insert(index, true);
            }
            None => problems.push(not_a_target(path)),
        }
    }
    if problems.is_empty() {
        Ok(selected.into_iter().collect())
    } else {
        Err(problems)
    }
}

/// 計装の対象でないファイル `path` を直接渡した、絞り込みの誤り。
pub fn not_a_target(path: &Path) -> Problem {
    Problem::new(
        problem::ProblemKind::Filter,
        format!(
            "File {} is not eligible for instrumentation (not a .php file, excluded or not compilable by PHP). Specify an eligible file or directory under sources.",
            problem::path_text(path)
        ),
        Vec::new(),
    )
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
