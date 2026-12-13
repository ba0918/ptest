//! 設定ファイル `ptest.toml` の読み込み。

use std::fs;
use std::io::ErrorKind;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};

use toml::de::{DeTable, DeValue};

use crate::problem::{Location, Problem, ProblemKind};

/// 設定ファイルの名前。プロジェクトのルートに置く。
pub const CONFIG_FILE: &str = "ptest.toml";

/// 設定に書かれていないときに使う準備ファイル。
const DEFAULT_BOOTSTRAP: &str = "vendor/autoload.php";

/// 既定値と設定ファイルを合わせた設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// テストのディレクトリ(プロジェクトのルートからの相対パスで書かれたまま)。
    pub tests: Vec<PathBuf>,
    /// カバレッジで計装の対象にするディレクトリ。
    pub sources: Vec<PathBuf>,
    /// php ワーカーの起動に使うコマンド。
    pub php: String,
    /// 準備ファイル。`None` は準備ファイルなし。
    pub bootstrap: Option<PathBuf>,
    /// `--coverage` の実行と `ptest mutate` で、ワーカーに読み込ませる ptest の拡張のファイル(書かれたまま)。
    pub extension: Option<PathBuf>,
    pub workers: NonZeroUsize,
    pub timeout_secs: NonZeroU64,
    pub fail_on_warning: bool,
    pub spin: Spin,
    /// PBT のテスト1件で試す試行の数(`#[Runs]` の無いテスト)。
    pub pbt_runs: NonZeroU64,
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
    Tests,
    Sources,
    Php,
    Bootstrap,
    Extension,
    Workers,
    Timeout,
    FailOnWarning,
    Spin,
    PbtRuns,
}

impl Key {
    const ALL: [Key; 10] = [
        Key::Tests,
        Key::Sources,
        Key::Php,
        Key::Bootstrap,
        Key::Extension,
        Key::Workers,
        Key::Timeout,
        Key::FailOnWarning,
        Key::Spin,
        Key::PbtRuns,
    ];

    fn name(self) -> &'static str {
        match self {
            Key::Tests => "tests",
            Key::Sources => "sources",
            Key::Php => "php",
            Key::Bootstrap => "bootstrap",
            Key::Extension => "extension",
            Key::Workers => "workers",
            Key::Timeout => "timeout",
            Key::FailOnWarning => "fail_on_warning",
            Key::Spin => "spin",
            Key::PbtRuns => "pbt_runs",
        }
    }

    fn from_name(name: &str) -> Option<Key> {
        Key::ALL.into_iter().find(|key| key.name() == name)
    }
}

impl Config {
    fn defaults(cpu_count: NonZeroUsize) -> Self {
        Config {
            tests: vec![PathBuf::from("tests")],
            sources: vec![PathBuf::from("src")],
            php: "php".to_owned(),
            bootstrap: None,
            extension: None,
            workers: cpu_count,
            timeout_secs: NonZeroU64::new(60).expect("60 は 0 でない"),
            fail_on_warning: true,
            spin: Spin::Auto,
            pbt_runs: NonZeroU64::new(100).expect("100 は 0 でない"),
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
    /// 計装したコードでテストを実行する(`--coverage` の実行と `ptest mutate`)。`sources` のディレクトリと、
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
                "{CONFIG_FILE} を読めません({error})。読み取りの権限と、リンクならその先を確認してください。"
            );
            return Err(vec![Problem::new(ProblemKind::Config, message, Vec::new())]);
        }
    };
    problems.extend(check_tests_dirs(root, &config, &written));
    if purpose != Purpose::Plain {
        problems.extend(check_sources_dirs(root, &config, &written));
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

fn check_tests_dirs(root: &Path, config: &Config, written: &Written) -> Vec<Problem> {
    config
        .tests
        .iter()
        .filter(|dir| !root.join(dir).is_dir())
        .map(|dir| {
            let message = format!(
                "テストのディレクトリ {} がありません。ディレクトリを作るか、{CONFIG_FILE} の tests を直してください。",
                dir.display()
            );
            Problem::new(ProblemKind::Config, message, written.location(Key::Tests))
        })
        .collect()
}

fn check_sources_dirs(root: &Path, config: &Config, written: &Written) -> Vec<Problem> {
    config
        .sources
        .iter()
        .filter(|dir| !root.join(dir).is_dir())
        .map(|dir| {
            let message = format!(
                "計装の対象のディレクトリ {} がありません。ディレクトリを作るか、{CONFIG_FILE} の sources を直してください。",
                dir.display()
            );
            Problem::new(ProblemKind::Config, message, written.location(Key::Sources))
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
        "ptest の拡張のファイル {} がありません。ext/ をビルドした ptest.so を置くか、{CONFIG_FILE} の extension を直してください。",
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
        "準備ファイル {} がありません。ファイルを作るか、{CONFIG_FILE} の bootstrap を直してください。",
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
}

impl Written {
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
                "{CONFIG_FILE} は TOML として正しくありません({})。TOML の書き方を直してください。",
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
                "{CONFIG_FILE} に知らない項目 {name} があります。項目名を直すか、削除してください。使える項目は {} です。",
                names.join("、")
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
        if let Err(expected) = apply_value(&mut config, known, value.get_ref()) {
            let message = format!("{CONFIG_FILE} の {name} は、{expected}で書いてください。");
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
        Key::Tests => config.tests = string_array(value).ok_or("文字列の配列")?,
        Key::Sources => config.sources = string_array(value).ok_or("文字列の配列")?,
        Key::Php => config.php = string(value).ok_or("文字列")?.to_owned(),
        Key::Bootstrap => {
            config.bootstrap = Some(PathBuf::from(string(value).ok_or("文字列")?));
        }
        Key::Extension => {
            config.extension = Some(PathBuf::from(string(value).ok_or("文字列")?));
        }
        Key::Workers => {
            config.workers = positive_integer(value)
                .and_then(|n| usize::try_from(n).ok())
                .and_then(NonZeroUsize::new)
                .ok_or("1 以上の整数")?;
        }
        Key::Timeout => {
            config.timeout_secs = positive_integer(value)
                .and_then(|n| u64::try_from(n).ok())
                .and_then(NonZeroU64::new)
                .ok_or("1 以上の整数(秒)")?;
        }
        Key::PbtRuns => {
            config.pbt_runs = positive_integer(value)
                .and_then(|n| u64::try_from(n).ok())
                .and_then(NonZeroU64::new)
                .ok_or("1 以上の整数")?;
        }
        Key::FailOnWarning => match value {
            DeValue::Boolean(b) => config.fail_on_warning = *b,
            _ => return Err("真偽値(true か false)"),
        },
        Key::Spin => {
            config.spin = string(value)
                .and_then(Spin::from_name)
                .ok_or("\"auto\"、\"on\"、\"off\" のどれか")?;
        }
    }
    Ok(())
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

fn positive_integer(value: &DeValue<'_>) -> Option<i64> {
    let DeValue::Integer(integer) = value else {
        return None;
    };
    i64::from_str_radix(integer.as_str(), integer.radix())
        .ok()
        .filter(|n| *n >= 1)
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
mod tests {
    use super::*;
    use std::fs;

    const CPUS: NonZeroUsize = NonZeroUsize::new(6).unwrap();

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("tests")).unwrap();
        dir
    }

    #[test]
    fn defaults_apply_without_a_config_file() {
        let dir = project();

        let config = load(dir.path(), CPUS).unwrap();

        assert_eq!(
            config,
            Config {
                tests: vec![PathBuf::from("tests")],
                sources: vec![PathBuf::from("src")],
                php: "php".to_owned(),
                bootstrap: None,
                extension: None,
                workers: CPUS,
                timeout_secs: NonZeroU64::new(60).unwrap(),
                fail_on_warning: true,
                spin: Spin::Auto,
                pbt_runs: NonZeroU64::new(100).unwrap(),
            }
        );
    }

    #[test]
    fn the_former_mutate_items_are_unknown_items() {
        for text in ["preload = false\n", "allow_inherited_connections = true\n"] {
            let dir = project();
            write_config(&dir, text);

            let problems = problems(&dir);

            assert_eq!(problems.len(), 1, "{text}: {problems:?}");
            assert!(config_problem_at(1)(&problems[0]), "{text}: {problems:?}");
            assert!(
                problems[0].message.contains("知らない項目"),
                "{text}: {problems:?}"
            );
        }
    }

    #[test]
    fn spin_accepts_auto_on_and_off() {
        for (text, expected) in [("auto", Spin::Auto), ("on", Spin::On), ("off", Spin::Off)] {
            let dir = project();
            write_config(&dir, &format!("spin = \"{text}\"\n"));

            let config = load(dir.path(), CPUS).unwrap();

            assert_eq!(config.spin, expected, "{text}");
        }
    }

    #[test]
    fn spin_other_than_auto_on_and_off_is_a_config_error() {
        for text in ["\"fast\"", "\"On\"", "true", "1"] {
            let dir = project();
            write_config(&dir, &format!("spin = {text}\n"));

            let problems = problems(&dir);

            assert_eq!(problems.len(), 1, "{text}: {problems:?}");
            assert!(config_problem_at(1)(&problems[0]), "{text}: {problems:?}");
        }
    }

    #[test]
    fn spin_auto_is_on_while_twice_the_workers_fit_in_the_cores() {
        assert!(Spin::Auto.enabled(1, 2));
        assert!(Spin::Auto.enabled(5, 10));
        assert!(!Spin::Auto.enabled(6, 10));
        assert!(!Spin::Auto.enabled(1, 1));
        assert!(!Spin::Auto.enabled(10, 10));
    }

    #[test]
    fn spin_on_and_off_do_not_depend_on_workers_or_cores() {
        assert!(Spin::On.enabled(10, 1));
        assert!(!Spin::Off.enabled(1, 64));
    }

    fn write_config(dir: &tempfile::TempDir, text: &str) {
        fs::write(dir.path().join(CONFIG_FILE), text).unwrap();
    }

    #[test]
    fn written_items_override_defaults_and_the_rest_stay_default() {
        let dir = project();
        write_config(&dir, "php = \"php8.5\"\nworkers = 3\n");

        let config = load(dir.path(), CPUS).unwrap();

        assert_eq!(config.php, "php8.5");
        assert_eq!(config.workers, NonZeroUsize::new(3).unwrap());
        assert_eq!(config.tests, vec![PathBuf::from("tests")]);
        assert_eq!(config.timeout_secs, NonZeroU64::new(60).unwrap());
    }

    fn problems(dir: &tempfile::TempDir) -> Vec<Problem> {
        load(dir.path(), CPUS).unwrap_err()
    }

    fn config_problem_at(line: u32) -> impl Fn(&Problem) -> bool {
        move |p| {
            p.kind == ProblemKind::Config
                && p.locations
                    == vec![Location {
                        file: PathBuf::from(CONFIG_FILE),
                        line,
                    }]
        }
    }

    #[test]
    fn invalid_toml_is_a_config_error() {
        let dir = project();
        write_config(&dir, "workers = 3\nphp = = \"php\"\n");

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(config_problem_at(2)(&problems[0]), "{problems:?}");
    }

    #[test]
    fn unknown_item_is_a_config_error() {
        let dir = project();
        write_config(&dir, "php = \"php\"\ntest = [\"tests\"]\n");

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(config_problem_at(2)(&problems[0]), "{problems:?}");
        assert!(problems[0].message.contains("test"), "{problems:?}");
    }

    #[test]
    fn value_of_a_different_type_is_a_config_error() {
        let dir = project();
        write_config(&dir, "workers = \"many\"\n");

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(config_problem_at(1)(&problems[0]), "{problems:?}");
    }

    #[test]
    fn zero_workers_is_a_config_error() {
        let dir = project();
        write_config(&dir, "workers = 0\n");

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(config_problem_at(1)(&problems[0]), "{problems:?}");
    }

    #[test]
    fn zero_timeout_is_a_config_error() {
        let dir = project();
        write_config(&dir, "timeout = 0\n");

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(config_problem_at(1)(&problems[0]), "{problems:?}");
    }

    #[test]
    fn missing_tests_directory_is_a_config_error() {
        let dir = tempfile::tempdir().unwrap();

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].kind, ProblemKind::Config);
        assert!(problems[0].message.contains("tests"), "{problems:?}");
    }

    #[test]
    fn unknown_item_and_missing_tests_directory_are_both_reported() {
        let dir = project();
        write_config(&dir, "tests = [\"tests\", \"spec\"]\nbogus = 1\n");

        let problems = problems(&dir);

        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(config_problem_at(1)(&problems[0]), "{problems:?}");
        assert!(problems[0].message.contains("spec"), "{problems:?}");
        assert!(config_problem_at(2)(&problems[1]), "{problems:?}");
        assert!(problems[1].message.contains("bogus"), "{problems:?}");
    }

    #[test]
    fn written_bootstrap_that_does_not_exist_is_a_config_error() {
        let dir = project();
        write_config(&dir, "bootstrap = \"tests/bootstrap.php\"\n");

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(config_problem_at(1)(&problems[0]), "{problems:?}");
    }

    #[test]
    fn missing_default_bootstrap_means_no_bootstrap() {
        let dir = project();

        let config = load(dir.path(), CPUS).unwrap();

        assert_eq!(config.bootstrap, None);
    }

    #[test]
    fn existing_default_bootstrap_is_used() {
        let dir = project();
        fs::create_dir(dir.path().join("vendor")).unwrap();
        fs::write(dir.path().join("vendor/autoload.php"), "<?php\n").unwrap();

        let config = load(dir.path(), CPUS).unwrap();

        assert_eq!(config.bootstrap, Some(PathBuf::from("vendor/autoload.php")));
    }

    #[test]
    fn unreadable_config_file_is_a_config_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = project();
        write_config(&dir, "php = \"php\"\n");
        let file = dir.path().join(CONFIG_FILE);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&file).is_ok() {
            // 権限を無視できる利用者(root など)では、この状況を作れない
            return;
        }

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].kind, ProblemKind::Config);
    }

    #[test]
    fn config_file_that_is_a_dangling_link_is_a_config_error() {
        let dir = project();
        std::os::unix::fs::symlink(
            dir.path().join("missing.toml"),
            dir.path().join(CONFIG_FILE),
        )
        .unwrap();

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].kind, ProblemKind::Config);
    }
}
