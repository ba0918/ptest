//! 設定ファイル `ptest.toml` の読み込み。

use std::fs;
use std::io::ErrorKind;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};

use toml::de::{DeTable, DeValue};

use crate::discovery::sources::SourceDirs;
use crate::problem::{Location, Problem, ProblemKind};

/// 設定ファイルの名前。プロジェクトのルートに置く。
pub const CONFIG_FILE: &str = "ptest.toml";

/// `ptest setup` が、`ptest.toml` が無いプロジェクトに作るひな形。全ての行がコメントである。`# ` で始まる行は
/// 値を書いた行で、`# ` を外すと既定値と同じ設定になる。説明の行と、値で書けない既定値の項目(`workers`、
/// `extension`、`containers`)は `## ` で始める。`ptest setup` の出力なので英語で書く。
pub const TEMPLATE: &str = r##"## ptest settings. Every setting is commented out and shows its default value.
## To change a setting, remove the leading "# " of its line and edit the value.
## Paths are relative to the project root.

## Directories that contain the tests.
# tests = ["tests"]

## Directories of the code to instrument for coverage, mutation testing, and fuzzing.
# sources = ["src"]

## Files and directories in sources (wildcards allowed) that are never instrumented.
## The tests can still run them.
# sources_exclude = []

## Command that starts the php workers.
# php = "php"

## File that each php worker loads once when it starts. Without this line,
## vendor/autoload.php is loaded if it exists; with this line, the file must exist.
# bootstrap = "vendor/autoload.php"

## extension: file of the ptest extension to load when instrumented code runs.
## Default: the extension that `ptest setup` placed under .ptest/ext/.

## workers: number of php workers. Default: the number of CPU cores.

## Time limit of one test, in seconds.
# timeout = 60

## How long to wait at the end of a test for other processes (php_args() and process_headers()) to
## write their records, in seconds. Raise it when a server keeps working after it has responded.
# record_wait = 1

## Number of inputs to try in a property-based test without #[Runs].
# pbt_runs = 100

## Whether a warning or a notice fails the test.
# fail_on_warning = true

## Whether `ptest mutate` makes mutants that replace the value of each condition.
# mutate_conditions = true

## Whether to start a new php worker for each test file. Set it to true when sources declare
## the same class or function in more than one file and the test files load different ones.
# isolate_files = false

## Files and directories (wildcards allowed) whose change makes
## `ptest run --affected` run every test.
# affected_watch = []

## Whether to spin briefly before sleeping while waiting for a reply: "auto", "on", or "off".
# spin = "auto"

## [[containers]]: php in containers and long-running servers that the tests connect to.
## Write one table for each. Default: none. For example:
##   [[containers]]
##   name = "api"
##   share = "/ptest"
##   paths = { "src" = "/app/src" }

## [browser]: enable browser tests in tests/Browser, served from public.
"##;

/// 設定に書かれていないときに、あれば使う準備ファイル。
pub const DEFAULT_BOOTSTRAP: &str = "vendor/autoload.php";

/// 既定値と設定ファイルを合わせた設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub browser: Option<Browser>,
    /// テストのディレクトリ(プロジェクトのルートからの相対パスで書かれたまま)。
    pub tests: Vec<PathBuf>,
    /// カバレッジで計装の対象にするディレクトリ。
    pub sources: Vec<PathBuf>,
    /// `sources` の中で、計装の対象から外すファイルとディレクトリ(書かれたまま。書式は `affected_watch` と同じ)。
    pub sources_exclude: Vec<String>,
    /// php ワーカーの起動に使うコマンド。
    pub php: String,
    /// 準備ファイル。`None` は準備ファイルなし。
    pub bootstrap: Option<PathBuf>,
    /// `--coverage` の実行と `ptest mutate` で、ワーカーに読み込ませる ptest の拡張のファイル(書かれたまま)。
    pub extension: Option<PathBuf>,
    pub workers: NonZeroUsize,
    pub timeout_secs: NonZeroU64,
    /// テストの終わりに、別のプロセスの記録を待つ時間の上限(秒)。
    pub record_wait_secs: NonZeroU64,
    pub fail_on_warning: bool,
    /// `ptest mutate` で条件の mutant を作るか。
    pub mutate_conditions: bool,
    /// テストファイルごとに php ワーカーを分けるか。
    pub isolate_files: bool,
    pub spin: Spin,
    /// PBT のテスト1件で試す試行の数(`#[Runs]` の無いテスト)。
    pub pbt_runs: NonZeroU64,
    /// `--affected` で、変わったら全件を実行するファイルとディレクトリ(書かれたまま。ワイルドカードを含みうる)。
    pub affected_watch: Vec<String>,
    /// テストがつなぐ別のプロセスのうち、コンテナの中の php と常駐のサーバー(`[[containers]]`)。
    pub containers: Vec<Container>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Browser {
    pub directory: PathBuf,
    pub public: PathBuf,
    pub router: Option<PathBuf>,
    pub workers: NonZeroUsize,
    pub allow_origins: Vec<String>,
}

impl Browser {
    /// テストファイル(発見で採用した絶対パス)が、ブラウザテストの専用ディレクトリに属するか。
    pub fn owns(&self, file: &Path) -> bool {
        file.starts_with(&self.directory)
    }
}

fn valid_origin(origin: &str) -> bool {
    let Some(authority) = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    let host = if !authority.ends_with(']')
        && let Some((host, port)) = authority.rsplit_once(':')
    {
        if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err() {
            return false;
        }
        host
    } else {
        authority
    };
    !host.contains(|c: char| c.is_whitespace() || c.is_control()) && url::Host::parse(host).is_ok()
}

fn browser(value: &DeValue<'_>) -> Result<Browser, &'static str> {
    let DeValue::Table(table) = value else {
        return Err("a [browser] table");
    };
    let mut settings = Browser {
        directory: "tests/Browser".into(),
        public: "public".into(),
        router: None,
        workers: NonZeroUsize::MIN,
        allow_origins: vec![],
    };
    for (key, entry) in table {
        let value = entry.get_ref();
        let path = || {
            string(value)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .ok_or("a nonempty browser path")
        };
        match key.get_ref().as_ref() {
            "directory" => settings.directory = path()?,
            "public" => settings.public = path()?,
            "router" => settings.router = Some(path()?),
            "workers" => {
                settings.workers = positive_integer(value)
                    .and_then(|n| NonZeroUsize::try_from(n).ok())
                    .ok_or("a positive browser.workers count")?
            }
            "allow_origins" => {
                for origin in string_array(value).ok_or("an array of HTTP(S) origins")? {
                    settings
                        .allow_origins
                        .push(origin.to_string_lossy().into_owned());
                }
            }
            _ => {
                return Err(
                    "a table with only directory, public, router, workers and allow_origins",
                );
            }
        }
    }
    Ok(settings)
}

/// 同じマシンの子プロセスの書き出しに使う、`.ptest/share/` の下の予約した名前。
pub const LOCAL_SHARE: &str = "_local";

/// `[[containers]]` の1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    /// `\Ptest\php_args()` に渡す名前と、`.ptest/share/` の下のディレクトリの名前。
    pub name: String,
    /// プロジェクトの `.ptest/share/` が、そのプロセスから見えるパス(書かれたまま。相対パスはプロジェクトのルートから)。
    pub share: PathBuf,
    /// ホストのパス(プロジェクトのルートからの相対パス)から、そのプロセスの中のパスへの対応。
    pub paths: Vec<(PathBuf, PathBuf)>,
}

/// 返事を待つとき、眠る前に短い間だけスピン待ちするか(`spin`)。眠ったプロセスを起こすには時間が
/// かかるので、すぐに届く返事は、スピン待ちするほうが早く受け取れる。CPU のコアが足りないと、
/// スピン待ちするプロセスが、返事を書くプロセスの CPU を奪って遅くなる。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spin {
    /// 起動するワーカーの数の2倍が CPU のコア数以下ならスピン待ちする。
    Auto,
    On,
    Off,
}

impl Spin {
    /// `workers` 個のワーカーを起動し、CPU のコアが `cores` 個あるとき、スピン待ちするか。
    pub fn enabled(self, workers: usize, cores: usize) -> bool {
        match self {
            Spin::Auto => workers.saturating_mul(2) <= cores,
            Spin::On => true,
            Spin::Off => false,
        }
    }

    fn from_name(name: &str) -> Option<Spin> {
        match name {
            "auto" => Some(Spin::Auto),
            "on" => Some(Spin::On),
            "off" => Some(Spin::Off),
            _ => None,
        }
    }
}

/// 設定の項目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Browser,
    Tests,
    Sources,
    SourcesExclude,
    Php,
    Bootstrap,
    Extension,
    Workers,
    Timeout,
    RecordWait,
    FailOnWarning,
    MutateConditions,
    IsolateFiles,
    Spin,
    PbtRuns,
    AffectedWatch,
    Containers,
}

impl Key {
    const ALL: [Key; 17] = [
        Key::Tests,
        Key::Sources,
        Key::SourcesExclude,
        Key::Php,
        Key::Bootstrap,
        Key::Extension,
        Key::Workers,
        Key::Timeout,
        Key::RecordWait,
        Key::FailOnWarning,
        Key::MutateConditions,
        Key::IsolateFiles,
        Key::Spin,
        Key::PbtRuns,
        Key::AffectedWatch,
        Key::Containers,
        Key::Browser,
    ];

    fn name(self) -> &'static str {
        match self {
            Key::Tests => "tests",
            Key::Sources => "sources",
            Key::SourcesExclude => "sources_exclude",
            Key::Php => "php",
            Key::Bootstrap => "bootstrap",
            Key::Extension => "extension",
            Key::Workers => "workers",
            Key::Timeout => "timeout",
            Key::RecordWait => "record_wait",
            Key::FailOnWarning => "fail_on_warning",
            Key::MutateConditions => "mutate_conditions",
            Key::IsolateFiles => "isolate_files",
            Key::Spin => "spin",
            Key::PbtRuns => "pbt_runs",
            Key::AffectedWatch => "affected_watch",
            Key::Containers => "containers",
            Key::Browser => "browser",
        }
    }

    fn from_name(name: &str) -> Option<Key> {
        Key::ALL.into_iter().find(|key| key.name() == name)
    }
}

impl Config {
    /// 計装の対象を探す所。
    pub fn source_dirs(&self) -> SourceDirs<'_> {
        SourceDirs {
            dirs: &self.sources,
            exclude: &self.sources_exclude,
        }
    }

    fn defaults(cpu_count: NonZeroUsize) -> Self {
        Config {
            tests: vec![PathBuf::from("tests")],
            sources: vec![PathBuf::from("src")],
            sources_exclude: Vec::new(),
            php: "php".to_owned(),
            bootstrap: None,
            extension: None,
            workers: cpu_count,
            timeout_secs: NonZeroU64::new(60).expect("60 is nonzero"),
            record_wait_secs: NonZeroU64::new(1).expect("1 is nonzero"),
            fail_on_warning: true,
            mutate_conditions: true,
            isolate_files: false,
            spin: Spin::Auto,
            pbt_runs: NonZeroU64::new(100).expect("100 is nonzero"),
            affected_watch: Vec::new(),
            containers: Vec::new(),
            browser: None,
        }
    }
}

/// 設定を何に使うか。使い方によって、無いと誤りになるものが増える。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// 計装しない(`ptest list` と、`--coverage` を付けない `ptest run`)。
    Plain,
    /// 計装するが、テストを実行しない(`ptest accept`)。`sources` のディレクトリが要る。
    Instrument,
    /// 計装したコードでテストを実行する(`--coverage` か `--affected` の実行と `ptest mutate`)。`sources` のディレクトリと、
    /// `extension` を書いていればそのファイルが要る。
    InstrumentedRun,
}

/// プロジェクトのルート `root` の設定を読む。`cpu_count` は `workers` の既定値。
pub fn load(root: &Path, cpu_count: NonZeroUsize) -> Result<Config, Vec<Problem>> {
    load_for(root, cpu_count, Purpose::Plain)
}

/// `load` と同じく読み、`purpose` に要るものが無いことも設定の誤りにする。
pub fn load_for(
    root: &Path,
    cpu_count: NonZeroUsize,
    purpose: Purpose,
) -> Result<Config, Vec<Problem>> {
    load_config(root, cpu_count, purpose, false)
}

pub(crate) fn load_for_tests(
    root: &Path,
    cpu_count: NonZeroUsize,
    purpose: Purpose,
) -> Result<Config, Vec<Problem>> {
    load_config(root, cpu_count, purpose, true)
}

fn load_config(
    root: &Path,
    cpu_count: NonZeroUsize,
    purpose: Purpose,
    check_site: bool,
) -> Result<Config, Vec<Problem>> {
    let config = Config::defaults(cpu_count);
    let path = root.join(CONFIG_FILE);
    let (mut config, written, mut problems) = match fs::read_to_string(&path) {
        Ok(text) => apply_file(config, &text),
        // リンク切れのリンクも NotFound になる。置いたのに読めない設定を、無いものとして扱わない
        Err(error)
            if error.kind() == ErrorKind::NotFound && fs::symlink_metadata(&path).is_err() =>
        {
            (config, Written::default(), Vec::new())
        }
        Err(error) => {
            let message = format!(
                "Cannot read {CONFIG_FILE} ({error}). Check read permissions and any symlink target."
            );
            return Err(vec![Problem::new(ProblemKind::Config, message, Vec::new())]);
        }
    };
    problems.extend(missing_dirs(
        root,
        &config.tests,
        Key::Tests,
        "test",
        &written,
    ));
    if let Some(b) = &mut config.browser {
        if b.allow_origins.iter().any(|origin| !valid_origin(origin)) {
            problems.push(Problem::new(
                ProblemKind::Config,
                "Set browser.allow_origins to an array of HTTP(S) origins.",
                written.browser_location("allow_origins"),
            ));
        }
        if check_site {
            if !root.join(&b.public).is_dir() {
                problems.push(Problem::new(
                    ProblemKind::Config,
                    "Set browser.public to an existing directory.",
                    written.browser_location("public"),
                ));
            }
            if b.router
                .as_ref()
                .is_some_and(|path| !root.join(path).is_file())
            {
                problems.push(Problem::new(
                    ProblemKind::Config,
                    "Set browser.router to an existing file.",
                    written.browser_location("router"),
                ));
            }
        }
        let dir = root.join(&b.directory).canonicalize();
        if let Ok(dir) = dir
            && dir.is_dir()
            && config.tests.iter().any(|p| {
                root.join(p)
                    .canonicalize()
                    .is_ok_and(|t| dir != t && dir.starts_with(t))
            })
        {
            b.directory = crate::discovery::files::resolve(&root.join(&b.directory));
        } else {
            problems.push(Problem::new(
                ProblemKind::Config,
                "browser.directory must be a directory inside tests.",
                written.location(Key::Browser),
            ));
        }
    }
    if purpose != Purpose::Plain {
        problems.extend(missing_dirs(
            root,
            &config.sources,
            Key::Sources,
            "source",
            &written,
        ));
    }
    if purpose == Purpose::InstrumentedRun {
        problems.extend(check_extension(root, &config, &written));
    }
    match &config.bootstrap {
        Some(bootstrap) => problems.extend(check_bootstrap(root, bootstrap, &written)),
        None => {
            let default = PathBuf::from(DEFAULT_BOOTSTRAP);
            if root.join(&default).is_file() {
                config.bootstrap = Some(default);
            }
        }
    }
    if problems.is_empty() {
        Ok(config)
    } else {
        problems.sort_by(|a, b| a.locations.cmp(&b.locations));
        Err(problems)
    }
}

fn missing_dirs(
    root: &Path,
    dirs: &[PathBuf],
    key: Key,
    label: &str,
    written: &Written,
) -> Vec<Problem> {
    dirs.iter()
        .filter(|dir| !root.join(dir).is_dir())
        .map(|dir| {
            let message = format!(
                "Missing {label} directory {}. Create it or correct {} in {CONFIG_FILE}.",
                dir.display(),
                key.name()
            );
            Problem::new(ProblemKind::Config, message, written.location(key))
        })
        .collect()
}

/// 設定ファイルに書かれた ptest の拡張のファイルがあるかを確かめる。
fn check_extension(root: &Path, config: &Config, written: &Written) -> Option<Problem> {
    let extension = config.extension.as_ref()?;
    if root.join(extension).is_file() {
        return None;
    }
    let message = format!(
        "Missing ptest extension file {}. Install it or correct or remove extension in {CONFIG_FILE}.",
        extension.display()
    );
    Some(Problem::new(
        ProblemKind::Config,
        message,
        written.location(Key::Extension),
    ))
}

/// 設定ファイルに書かれた準備ファイルがあるかを確かめる。
fn check_bootstrap(root: &Path, bootstrap: &Path, written: &Written) -> Option<Problem> {
    if root.join(bootstrap).is_file() {
        return None;
    }
    let message = format!(
        "Missing bootstrap file {}. Create it or correct bootstrap in {CONFIG_FILE}.",
        bootstrap.display()
    );
    Some(Problem::new(
        ProblemKind::Config,
        message,
        written.location(Key::Bootstrap),
    ))
}

/// 設定ファイルに書かれた項目の場所。
#[derive(Default)]
struct Written {
    lines: Vec<(Key, Location)>,
    browser: Vec<(String, Location)>,
}

impl Written {
    fn browser_location(&self, name: &str) -> Vec<Location> {
        self.browser
            .iter()
            .find(|(key, _)| key == name)
            .map_or_else(
                || self.location(Key::Browser),
                |(_, line)| vec![line.clone()],
            )
    }
    fn location(&self, wanted: Key) -> Vec<Location> {
        self.lines
            .iter()
            .filter(|(key, _)| *key == wanted)
            .map(|(_, location)| location.clone())
            .collect()
    }
}

/// 設定ファイルの内容を `config` に上書きする。誤りは全て集める。
fn apply_file(mut config: Config, text: &str) -> (Config, Written, Vec<Problem>) {
    let table = match DeTable::parse(text) {
        Ok(table) => table,
        Err(error) => {
            let message = format!(
                "Invalid TOML in {CONFIG_FILE} ({}). Fix the TOML syntax.",
                error.message().trim_end()
            );
            let locations = error
                .span()
                .map(|span| vec![config_location(text, span.start)])
                .unwrap_or_default();
            let problems = vec![Problem::new(ProblemKind::Config, message, locations)];
            return (config, Written::default(), problems);
        }
    };
    let mut written = Written::default();
    let mut problems = Vec::new();
    for (key, value) in table.get_ref() {
        let name = key.get_ref().as_ref();
        let line_of = |offset: usize| vec![config_location(text, offset)];
        let Some(known) = Key::from_name(name) else {
            let names: Vec<&str> = Key::ALL.iter().map(|key| key.name()).collect();
            let message = format!(
                "{CONFIG_FILE}: unknown key {name}. Correct or remove it. Valid keys: {}.",
                names.join(", ")
            );
            problems.push(Problem::new(
                ProblemKind::Config,
                message,
                line_of(key.span().start),
            ));
            continue;
        };
        written
            .lines
            .push((known, config_location(text, key.span().start)));
        if known == Key::Browser
            && let DeValue::Table(table) = value.get_ref()
        {
            for (field, _) in table {
                written.browser.push((
                    field.get_ref().to_string(),
                    config_location(text, field.span().start),
                ));
            }
        }
        if known == Key::Containers {
            match read_containers(value, text) {
                Ok(containers) => config.containers = containers,
                Err(found) => problems.extend(found),
            }
            continue;
        }
        if let Err(expected) = apply_value(&mut config, known, value.get_ref()) {
            let message = format!("{CONFIG_FILE}: {name} must be {expected}.");
            problems.push(Problem::new(
                ProblemKind::Config,
                message,
                line_of(key.span().start),
            ));
        }
    }
    (config, written, problems)
}

/// 項目1つの値を `config` に入れる。型や範囲が違えば、期待する値の説明を返す。
fn apply_value(config: &mut Config, key: Key, value: &DeValue<'_>) -> Result<(), &'static str> {
    match key {
        Key::Browser => config.browser = Some(browser(value)?),
        Key::Tests => config.tests = string_array(value).ok_or("an array of strings")?,
        Key::Sources => config.sources = string_array(value).ok_or("an array of strings")?,
        Key::SourcesExclude => config.sources_exclude = path_patterns(value)?,
        Key::Php => config.php = string(value).ok_or("a string")?.to_owned(),
        Key::Bootstrap => {
            config.bootstrap = Some(PathBuf::from(string(value).ok_or("a string")?));
        }
        Key::Extension => {
            config.extension = Some(PathBuf::from(string(value).ok_or("a string")?));
        }
        Key::Workers => {
            config.workers = positive_integer(value)
                .and_then(|n| NonZeroUsize::try_from(n).ok())
                .ok_or("a positive integer")?;
        }
        Key::Timeout => {
            config.timeout_secs = positive_integer(value).ok_or("a positive integer (seconds)")?;
        }
        Key::RecordWait => {
            config.record_wait_secs =
                positive_integer(value).ok_or("a positive integer (seconds)")?;
        }
        Key::PbtRuns => {
            config.pbt_runs = positive_integer(value).ok_or("a positive integer")?;
        }
        Key::FailOnWarning => match value {
            DeValue::Boolean(b) => config.fail_on_warning = *b,
            _ => return Err("a boolean (true or false)"),
        },
        Key::MutateConditions => match value {
            DeValue::Boolean(b) => config.mutate_conditions = *b,
            _ => return Err("a boolean (true or false)"),
        },
        Key::IsolateFiles => match value {
            DeValue::Boolean(b) => config.isolate_files = *b,
            _ => return Err("a boolean (true or false)"),
        },
        Key::AffectedWatch => config.affected_watch = path_patterns(value)?,
        // 誤りごとに場所が違うので、`read_containers` が読む
        Key::Containers => {}
        Key::Spin => {
            config.spin = string(value)
                .and_then(Spin::from_name)
                .ok_or("one of \"auto\", \"on\" or \"off\"")?;
        }
    }
    Ok(())
}

/// ファイルとディレクトリのパスの配列(ワイルドカードを含みうるので、書かれたままの文字列で持つ)。
fn path_patterns(value: &DeValue<'_>) -> Result<Vec<String>, &'static str> {
    Ok(string_array(value)
        .ok_or("an array of strings")?
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
}

/// `[[containers]]` を読む。誤りは全て、その項目の行の場所で返す。
fn read_containers(
    value: &toml::Spanned<DeValue<'_>>,
    text: &str,
) -> Result<Vec<Container>, Vec<Problem>> {
    let problem = |offset: usize, message: String| {
        Problem::new(
            ProblemKind::Config,
            message,
            vec![config_location(text, offset)],
        )
    };
    let DeValue::Array(items) = value.get_ref() else {
        let message =
            format!("{CONFIG_FILE}: containers must be an array of [[containers]] tables.");
        return Err(vec![problem(value.span().start, message)]);
    };
    let mut containers: Vec<Container> = Vec::new();
    let mut problems = Vec::new();
    for item in items {
        let DeValue::Table(table) = item.get_ref() else {
            let message =
                format!("{CONFIG_FILE}: containers must be an array of [[containers]] tables.");
            problems.push(problem(item.span().start, message));
            continue;
        };
        let mut name = None;
        let mut share = None;
        // 型の誤りを知らせた項目を、無いとは知らせ直さない
        let mut written = Vec::new();
        let mut paths = Vec::new();
        for (key, entry) in table {
            let offset = key.span().start;
            written.push(key.get_ref().to_string());
            match (key.get_ref().as_ref(), entry.get_ref()) {
                ("name", DeValue::String(text)) => name = Some((text.to_string(), offset)),
                ("share", DeValue::String(text)) if text.is_empty() => problems.push(problem(
                    offset,
                    format!("{CONFIG_FILE}: empty share in [[containers]]. Specify the path to .ptest/share as seen by the process."),
                )),
                ("share", DeValue::String(text)) => share = Some(PathBuf::from(text.as_ref())),
                ("paths", DeValue::Table(mapping)) => {
                    let read: Option<Vec<(PathBuf, PathBuf)>> = mapping
                        .iter()
                        .map(|(host, inside)| {
                            string(inside.get_ref()).map(|inside| {
                                (PathBuf::from(host.get_ref().as_ref()), PathBuf::from(inside))
                            })
                        })
                        .collect();
                    match read {
                        Some(read) => {
                            // 拡張は、絶対パスでない対応の入った対応表を読まない(記録が返ってこなくなる)
                            for (host, inside) in &read {
                                if !inside.is_absolute() {
                                    problems.push(problem(
                                        offset,
                                        format!("{CONFIG_FILE}: [[containers]] paths maps {} to a relative path {}. Use an absolute path inside the process.", host.display(), inside.display()),
                                    ));
                                }
                            }
                            paths = read;
                        }
                        None => problems.push(problem(
                            offset,
                            format!("{CONFIG_FILE}: [[containers]] paths must be a table mapping host paths to paths inside the process (strings)."),
                        )),
                    }
                }
                (field @ ("name" | "share"), _) => problems.push(problem(
                    offset,
                    format!("{CONFIG_FILE}: [[containers]] {field} must be a string."),
                )),
                ("paths", _) => problems.push(problem(
                    offset,
                    format!("{CONFIG_FILE}: [[containers]] paths must be a table mapping host paths to paths inside the process (strings)."),
                )),
                (other, _) => problems.push(problem(
                    offset,
                    format!("{CONFIG_FILE}: unknown key {other} in [[containers]]. Correct or remove it. Valid keys: name, share, paths."),
                )),
            }
        }
        let start = item.span().start;
        let Some((name, name_offset)) = name else {
            if !written.iter().any(|field| field == "name") {
                problems.push(problem(
                    start,
                    format!("{CONFIG_FILE}: missing name in [[containers]]. Specify a name."),
                ));
            }
            continue;
        };
        let Some(share) = share else {
            if !written.iter().any(|field| field == "share") {
                problems.push(problem(
                    start,
                    format!("{CONFIG_FILE}: missing share for [[containers]] {name}. Specify the path to .ptest/share as seen by the process."),
                ));
            }
            continue;
        };
        if name == LOCAL_SHARE {
            problems.push(problem(
                name_offset,
                format!("{CONFIG_FILE}: [[containers]] name {LOCAL_SHARE} is reserved for local child processes. Choose another name."),
            ));
            continue;
        }
        if !usable_directory_name(&name) {
            problems.push(problem(
                name_offset,
                format!("{CONFIG_FILE}: invalid [[containers]] directory name {name:?}. Names must not contain / or NUL or equal '.' or '..'."),
            ));
            continue;
        }
        if containers.iter().any(|known| known.name == name) {
            problems.push(problem(
                name_offset,
                format!("{CONFIG_FILE}: duplicate [[containers]] name {name}. Use unique names."),
            ));
            continue;
        }
        containers.push(Container { name, share, paths });
    }
    if problems.is_empty() {
        Ok(containers)
    } else {
        Err(problems)
    }
}

/// `.ptest/share/` の下のディレクトリの名前として使えるか。
fn usable_directory_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

fn string<'a>(value: &'a DeValue<'_>) -> Option<&'a str> {
    match value {
        DeValue::String(s) => Some(s.as_ref()),
        _ => None,
    }
}

fn string_array(value: &DeValue<'_>) -> Option<Vec<PathBuf>> {
    let DeValue::Array(items) = value else {
        return None;
    };
    items
        .iter()
        .map(|item| string(item.get_ref()).map(PathBuf::from))
        .collect()
}

fn positive_integer(value: &DeValue<'_>) -> Option<NonZeroU64> {
    let DeValue::Integer(integer) = value else {
        return None;
    };
    i64::from_str_radix(integer.as_str(), integer.radix())
        .ok()
        .and_then(|n| u64::try_from(n).ok())
        .and_then(NonZeroU64::new)
}

/// 設定ファイルの中のバイト位置を、場所にする。
fn config_location(text: &str, offset: usize) -> Location {
    let before = text.get(..offset).unwrap_or(text);
    let line = before.bytes().filter(|b| *b == b'\n').count() + 1;
    Location {
        file: PathBuf::from(CONFIG_FILE),
        line: u32::try_from(line).unwrap_or(u32::MAX),
    }
}

#[cfg(test)]
mod tests;
