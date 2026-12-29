//! `--coverage` の実行の前に、設定の `php` で ptest の拡張を使えるかを確かめる。
//!
//! 確かめるのは、拡張が読み込まれているか(読み込まれていなければ、`-d extension=ptest` か、設定の `extension`
//! のファイルの読み込みの指定を足して読み込めるか)、そのバージョン、CLI の php か、CLI で OPcache が有効か。php は拡張の読み込み
//! の失敗を終了コードで知らせないので、起動した php の中で `extension_loaded()` を見る。スレッド対応版(ZTS)かは、
//! 拡張の既定の置き場所を php の種類ごとに分けるために聞く(スレッド対応版でも拡張は使える)。

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::php_version::{self, PhpFacts};
use crate::problem::{Problem, ProblemKind, RESOURCE_LIMIT_HINT, bytes_text, is_resource_limit};

/// 拡張のヘッダ。拡張のバージョンは、ここに書いた値である。正本は `Cargo.toml` の `[workspace.package]` の
/// `version` で、一致はリポジトリのテストが確かめる。
const HEADER: &str = include_str!("../../../ext/php_ptest.h");

/// 答えの前に出す印。読み込めなかった拡張の warning が、答えより前に標準出力に出ることがある。
const MARK: &str = "\0ptest-extension-probe\0";

/// 問い合わせ。印の後に、読み込まれているか、バージョン、ZTS か、SAPI、CLI で OPcache が有効か、拡張の
/// ディレクトリ、php のモジュールの API の番号、デバッグ版か、CPU、libc を、それぞれ NUL で終えて出す。OPcache
/// の判定は拡張と同じく、OPcache が読み込まれていなくても php の設定の値で見る(`opcache.enable` の既定は有効、
/// `opcache.enable_cli` の既定は無効)。API の番号は `phpinfo()` の `PHP Extension` の行から、libc は php の
/// プロセスが読み込んでいるファイルの名前から得る(分からなければ `unknown`)。`disable_functions` で使えない関数は
/// 呼ばず、その値は分からないものとする(拡張が既に読み込まれているなど、既定の置き場所が要らない php で、問い合わせ
/// を失敗させないため)。印の前の `flush()` は、起動時の警告を最初の出力の後に標準出力へ出す php(parallel の
/// 拡張を読み込んだ PHP 8.6 で確認)で、警告が印の後に入って最初の欄に混ざるのを防ぐ。
const QUERY: &str = r#"$on = static function (string $name, bool $default): bool {
    $value = ini_get($name);
    if ($value === false) {
        $value = get_cfg_var($name);
    }
    if ($value === false) {
        return $default;
    }
    $value = strtolower(trim((string) $value));
    return in_array($value, ['true', 'yes', 'on'], true) || (int) $value !== 0;
};
if (function_exists('flush')) {
    flush();
}
echo "\0ptest-extension-probe\0", implode("\0", [
    extension_loaded('ptest') ? '1' : '0',
    (string) phpversion('ptest'),
    PHP_ZTS ? '1' : '0',
    PHP_SAPI,
    $on('opcache.enable', true) && $on('opcache.enable_cli', false) ? '1' : '0',
    (string) ini_get('extension_dir'),
    (static function (): string {
        if (!function_exists('phpinfo')) {
            return '';
        }
        ob_start();
        phpinfo(INFO_GENERAL);
        $info = (string) ob_get_clean();
        return preg_match('/^PHP Extension => (\S+)\s*$/m', $info, $m) === 1 ? $m[1] : '';
    })(),
    PHP_DEBUG ? '1' : '0',
    function_exists('php_uname') ? php_uname('m') : '',
    (static function (): string {
        if (!function_exists('file_get_contents')) {
            return 'unknown';
        }
        $maps = @file_get_contents('/proc/self/maps');
        if ($maps === false) {
            return 'unknown';
        }
        $libc = 'unknown';
        foreach (explode("\n", $maps) as $line) {
            $file = basename(trim((string) strrchr($line, ' ')));
            if (preg_match('/^(ld-musl-|libc\.musl-)/', $file) === 1) {
                return 'musl';
            }
            if (preg_match('/^(libc\.so\.6|libc-[0-9.]+\.so)$/', $file) === 1) {
                $libc = 'glibc';
            }
        }
        return $libc;
    })(),
]), "\0";"#;

/// 拡張を使えると分かったときの、ワーカーの起動の仕方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionUse {
    /// ワーカーに足す `-d extension=` の値。利用者の設定で読み込まれていれば `None`(足さない)。
    pub load: Option<OsString>,
}

/// 拡張を読み込ませる `-d extension=` の値。`file`(設定の `extension`)が無ければ、拡張のディレクトリの
/// `ptest`。
///
/// php は値を ini として読むので、パスを引用符で囲む(囲まないと `"` と `${...}` が読み替えられる)。一重引用符の
/// 中では何も読み替えられないが、一重引用符そのものは書けないので、それを含むパスだけ二重引用符で囲む。
/// 相対パスは、プロジェクトのルート `root` からのパスにする。同じ値を `php_args()` が返し、テストはカレント
/// ディレクトリの違うプロセスにも付けるためである。`root` も相対なら、php は `/` を含まない値を拡張の
/// ディレクトリの中の名前として探すので、`./` を付ける(php を起動するカレントディレクトリから探される)。
fn load_value(root: &Path, file: Option<&Path>) -> OsString {
    let Some(file) = file else {
        return OsString::from("ptest");
    };
    let file = root.join(file);
    let mut path = OsString::new();
    if file.is_relative() {
        path.push("./");
    }
    path.push(&file);
    let quote = if path.as_encoded_bytes().contains(&b'\'') {
        "\""
    } else {
        "'"
    };
    let mut value = OsString::from(quote);
    value.push(&path);
    value.push(quote);
    value
}

/// この ptest が求める拡張のバージョン(`ext/php_ptest.h` の `PHP_PTEST_VERSION`)。
pub fn required_version() -> Option<&'static str> {
    HEADER.lines().find_map(|line| {
        line.strip_prefix("#define PHP_PTEST_VERSION ")?
            .trim()
            .strip_prefix('"')?
            .strip_suffix('"')
    })
}

/// 問い合わせの答え。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    loaded: bool,
    version: String,
    zts: bool,
    sapi: String,
    opcache: bool,
    extension_dir: String,
    /// php のモジュールの API の番号(`phpinfo()` の `PHP Extension`)。
    api: String,
    debug: bool,
    /// CPU(`php_uname('m')`)。
    machine: String,
    /// `glibc`、`musl`、`unknown` のどれか。
    libc: String,
}

impl Answer {
    /// php の設定で、拡張が既に読み込まれているか。
    pub(crate) fn loaded(&self) -> bool {
        self.loaded
    }

    /// 読み込まれている拡張のバージョン(読み込まれていなければ空)。
    pub(crate) fn version(&self) -> &str {
        &self.version
    }

    /// php の拡張のディレクトリ(`extension_dir` の値。相対パスは php を起動したディレクトリから)。
    pub(crate) fn extension_dir(&self) -> &str {
        &self.extension_dir
    }

    /// php の種類の名前。拡張を読み込めるかどうかを分ける条件(php のモジュールの API の番号、スレッド対応、
    /// デバッグ、CPU、libc)から作る。既定の置き場所の、php の種類ごとのディレクトリの名前に使う。
    pub(crate) fn kind(&self) -> String {
        let part = |text: &str| -> String {
            let cleaned: String = text
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
                "unknown".to_owned()
            } else {
                cleaned
            }
        };
        format!(
            "{}-{}{}-{}-{}",
            part(&self.api),
            if self.zts { "zts" } else { "nts" },
            if self.debug { "-debug" } else { "" },
            part(&self.machine),
            part(&self.libc)
        )
    }
}

/// 拡張の既定の置き場所の親。プロジェクトのルートからの相対パス。
pub const DEFAULT_DIR: &str = ".ptest/ext";

/// 拡張の既定の置き場所のファイルの名前。
const FILE_NAME: &str = "ptest.so";

/// `answer` の php の、拡張の既定の置き場所。プロジェクトのルートからの相対パス。
pub(crate) fn default_location(answer: &Answer) -> PathBuf {
    Path::new(DEFAULT_DIR).join(answer.kind()).join(FILE_NAME)
}

/// 計装する実行では、バージョン確認の php で拡張の読み込み状態も調べる。
pub(crate) fn inspect(
    php: &str,
    root: &Path,
    instrument: bool,
) -> Result<(PhpFacts, Option<Answer>), Problem> {
    if instrument {
        let output = Command::new(php)
            .arg("-r")
            .arg(format!("{}\n{QUERY}", php_version::QUERY))
            .current_dir(root)
            .output();
        if let Ok(output) = output
            && output.status.success()
            && let Some(answer) = parse(&output.stdout)
            && php_version::marked_answer(&output.stdout).is_some()
        {
            return Ok((php_version::parse(php, &output.stdout)?, Some(answer)));
        }
        // ラッパーが片方にしか答えない場合も、個別に問い合わせて元のエラーを報告する。
    }
    php_version::inspect(php, root).map(|facts| (facts, None))
}

/// 設定の `php` に、バージョンと拡張の読み込み状態を問い合わせる(`ptest setup` が使う)。
pub(crate) fn probe(php: &str, root: &Path) -> Result<(PhpFacts, Answer), Vec<Problem>> {
    let (facts, answer) = inspect(php, root, true).map_err(|p| vec![p])?;
    let answer = match answer {
        Some(answer) => answer,
        None => ask(php, root, None)?,
    };
    Ok((facts, answer))
}

/// `file`(プロジェクトのルートからの相対パスか、絶対パス)を設定の `php` に読み込ませて、読み込めて、バージョンが
/// この本体の求めるものか。php の設定で拡張が読み込まれていない php に対して使う。
pub(crate) fn loads_current(php: &str, root: &Path, file: &Path) -> bool {
    load_current(php, root, file).is_ok()
}

/// `loads_current` と同じことを確かめて、読み込めないかバージョンが違えば、その理由(php が答えの前と標準エラー
/// 出力に出したもの、または答えたバージョン)を返す。
pub(crate) fn load_current(php: &str, root: &Path, file: &Path) -> Result<(), String> {
    let output = query(php, root, Some(&load_value(root, Some(file))))
        .map_err(|error| format!("Cannot start {php} ({error})."))?;
    let answer = parse(&output.stdout);
    if let Some(answer) = &answer
        && answer.loaded
        && Some(answer.version.as_str()) == required_version()
    {
        return Ok(());
    }
    let mark = MARK.as_bytes();
    let before = output
        .stdout
        .windows(mark.len())
        .rposition(|w| w == mark)
        .unwrap_or(output.stdout.len());
    let mut text = output.stdout[..before].to_vec();
    text.extend_from_slice(&output.stderr);
    let mut reason = bytes_text(text.trim_ascii());
    if let Some(answer) = answer
        && answer.loaded
    {
        reason = format!(
            "php reports the ptest extension of version {}. {reason}",
            answer.version
        );
    }
    if reason.trim().is_empty() {
        reason = format!("php printed nothing about it ({}).", output.status);
    }
    Err(reason.trim().to_owned())
}

/// 設定の `php` が読み込む設定ファイル(`php_ini_loaded_file()` と `php_ini_scanned_files()`)。`ptest setup`
/// が、それを書き換えないために使う。
pub(crate) fn ini_files(php: &str, root: &Path) -> Result<Vec<PathBuf>, Problem> {
    // 印の前の flush() は、起動時の警告を最初の出力の後に出す php で、警告が最初のパスに混ざるのを防ぐ
    const INI_QUERY: &str = r#"$files = [];
if (function_exists('php_ini_loaded_file') && is_string(php_ini_loaded_file())) {
    $files[] = php_ini_loaded_file();
}
if (function_exists('php_ini_scanned_files') && is_string(php_ini_scanned_files())) {
    foreach (explode(',', php_ini_scanned_files()) as $file) {
        $files[] = trim($file);
    }
}
if (function_exists('flush')) {
    flush();
}
echo "\0ptest-ini-files\0";
foreach ($files as $file) {
    if ($file !== '') {
        echo $file, "\0";
    }
}"#;
    const INI_MARK: &[u8] = b"\0ptest-ini-files\0";
    let output = Command::new(php)
        .arg("-r")
        .arg(INI_QUERY)
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| spawn_problem(php, &error))?;
    let at = output
        .stdout
        .windows(INI_MARK.len())
        .rposition(|w| w == INI_MARK)
        .ok_or_else(|| {
            let mut text = output.stdout.clone();
            text.extend_from_slice(&output.stderr);
            Problem::without_location(
                ProblemKind::Php,
                format!(
                    "The configured php ({php}) did not tell its settings files ({}): {}",
                    output.status,
                    bytes_text(text.trim_ascii())
                ),
            )
        })?;
    Ok(output.stdout[at + INI_MARK.len()..]
        .split(|&b| b == 0)
        .filter(|file| !file.is_empty())
        .map(|file| PathBuf::from(bytes_text(file)))
        .collect())
}

/// 設定の `php` を `root` で起動して、拡張を使えるかを確かめる。使えなければ、当たった条件ごとの問題を返す。
/// `file` は設定の `extension`(プロジェクトのルートからの相対パスか、絶対パス)。`operation` は、拡張が入って
/// いないときのエラーに書く、拡張の要る操作の名前(`ptest mutate` など)。
pub fn check(
    php: &str,
    root: &Path,
    file: Option<&Path>,
    operation: &str,
) -> Result<ExtensionUse, Vec<Problem>> {
    check_with(php, root, file, None, operation)
}

pub(crate) fn check_with(
    php: &str,
    root: &Path,
    file: Option<&Path>,
    first: Option<Answer>,
    operation: &str,
) -> Result<ExtensionUse, Vec<Problem>> {
    let first = match first {
        Some(answer) => answer,
        None => ask(php, root, None)?,
    };
    // 読み込まれていなければ、拡張を探す順に、設定の extension のファイル、既定の置き場所のファイル、拡張の
    // ディレクトリの ptest のうち最初に当てはまったものを、読み込みの指定を足して確かめる。読み込まれていれば
    // 足さない(同じ拡張を2回読み込ませると、php が warning を出す)
    let default = default_location(&first);
    let source = if first.loaded {
        Source::Settings
    } else if let Some(file) = file {
        Source::Config(file.to_path_buf())
    } else if root.join(&default).is_file() {
        Source::Default(default)
    } else {
        Source::ExtensionDir
    };
    let value = match &source {
        Source::Config(file) | Source::Default(file) => load_value(root, Some(file)),
        Source::Settings | Source::ExtensionDir => load_value(root, None),
    };
    let loading = if first.loaded {
        None
    } else {
        Some(ask(php, root, Some(&value))?)
    };
    let found = loading.as_ref().unwrap_or(&first);
    let mut problems = unusable(&first);
    if !found.loaded {
        problems.push(problem(match &source {
            Source::Config(file) => format!(
                "The configured PHP cannot load {} from ptest.toml as the ptest extension. Install a compatible extension matching this ptest version or remove the extension setting.",
                file.display()
            ),
            Source::Default(file) => format!(
                "The configured PHP cannot load the default ptest extension {}. Run ptest setup to rebuild it.",
                file.display()
            ),
            // 拡張のディレクトリのパスとビルドのコマンドは書かない
            Source::Settings | Source::ExtensionDir => format!(
                "{operation} requires the ptest extension, which is missing from the configured PHP. Run ptest setup. Only ptest run (without --coverage or --affected), ptest list, ptest coverage and ptest dashboard work without the extension."
            ),
        }));
    } else if Some(found.version.as_str()) != required_version() {
        let required = required_version().unwrap_or("(unknown)");
        let message = match &source {
            Source::Default(file) => format!(
                "The default ptest extension {} has version {}, but ptest requires {required}. Run ptest setup to rebuild it.",
                file.display(),
                found.version
            ),
            Source::Config(file) => replace_message(
                &found.version,
                required,
                &format!(
                    "the extension file {} specified in ptest.toml",
                    file.display()
                ),
            ),
            Source::ExtensionDir => replace_message(
                &found.version,
                required,
                "the extension in the PHP extension directory",
            ),
            Source::Settings => replace_message(
                &found.version,
                required,
                "the extension loaded by the PHP configuration",
            ),
        };
        problems.push(problem(message));
    }
    if problems.is_empty() {
        Ok(ExtensionUse {
            load: loading.is_some().then_some(value),
        })
    } else {
        Err(problems)
    }
}

/// `ptest setup` では直らない所から読み込まれた拡張の、バージョンが違うときの文。`place` はその拡張の場所。
fn replace_message(version: &str, required: &str, place: &str) -> String {
    format!(
        "The configured PHP has ptest extension version {version}, but ptest requires {required}. Replace {place} with the matching version or disable loading it."
    )
}

/// 拡張がどこから読み込まれるか。拡張を探す順に並べてある。
enum Source {
    /// 利用者の php の設定で、既に読み込まれている。
    Settings,
    /// 設定の `extension` のファイル。
    Config(PathBuf),
    /// 既定の置き場所のファイル(プロジェクトのルートからの相対パス)。
    Default(PathBuf),
    /// php の拡張のディレクトリの `ptest`。
    ExtensionDir,
}

/// 設定の `php` が、拡張を使えない php である(CLI 以外、CLI で OPcache が有効)問題。
pub(crate) fn unusable(answer: &Answer) -> Vec<Problem> {
    let mut problems = Vec::new();
    if answer.sapi != "cli" {
        problems.push(problem(format!(
            "The configured PHP is not the CLI (PHP_SAPI: {}). Non-CLI PHP can retain instrumented code in OPcache across runs regardless of CLI settings and cannot be used with --coverage. Set php in ptest.toml to the PHP CLI.",
            answer.sapi
        )));
    }
    if answer.opcache {
        problems.push(problem(
            "The configured PHP enables CLI OPcache (opcache.enable_cli). OPcache caches instrumented code under the original path and is incompatible with --coverage. Disable opcache.enable_cli in PHP settings.".to_owned(),
        ));
    }
    problems
}

fn problem(message: String) -> Problem {
    Problem::new(ProblemKind::Extension, message, Vec::new())
}

/// 設定の `php` に問い合わせる。`load` があれば `-d extension=<load>` を足す。
fn ask(php: &str, root: &Path, load: Option<&OsStr>) -> Result<Answer, Vec<Problem>> {
    let output = query(php, root, load).map_err(|error| vec![spawn_problem(php, &error)])?;
    parse(&output.stdout).ok_or_else(|| {
        let mut text = output.stdout.clone();
        text.extend_from_slice(&output.stderr);
        vec![problem(format!(
            "The configured PHP did not respond to the ptest extension check ({}): {}",
            output.status,
            bytes_text(text.trim_ascii())
        ))]
    })
}

/// 設定の `php` を `root` で起動して、問い合わせを実行する。`load` があれば `-d extension=<load>` を足す。
fn query(php: &str, root: &Path, load: Option<&OsStr>) -> io::Result<std::process::Output> {
    let mut command = Command::new(php);
    if let Some(load) = load {
        let mut setting = OsString::from("extension=");
        setting.push(load);
        command.arg("-d").arg(setting);
    }
    command
        .arg("-r")
        .arg(QUERY)
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
}

/// 拡張を確かめるために、設定の `php` のコマンドを起動できなかった問題。資源の制限で起動できなかったのなら、
/// 設定の誤りと思わせないように、制限の確認を勧める。
fn spawn_problem(php: &str, error: &io::Error) -> Problem {
    let mut message = format!(
        "Cannot start the configured PHP command {php} to check the ptest extension ({error})."
    );
    if is_resource_limit(error) {
        message.push(' ');
        message.push_str(RESOURCE_LIMIT_HINT);
    }
    problem(message)
}

/// 問い合わせの答えを読む。最後の印の後に、欄が足りていなければ `None`。
fn parse(stdout: &[u8]) -> Option<Answer> {
    let mark = MARK.as_bytes();
    let at = stdout.windows(mark.len()).rposition(|w| w == mark)?;
    let mut fields = stdout[at + mark.len()..].split(|&b| b == 0).map(bytes_text);
    let mut next = || fields.next();
    let flag = |text: String| text == "1";
    let answer = Answer {
        loaded: flag(next()?),
        version: next()?,
        zts: flag(next()?),
        sapi: next()?,
        opcache: flag(next()?),
        extension_dir: next()?,
        api: next()?,
        debug: flag(next()?),
        machine: next()?,
        libc: next()?,
    };
    // 最後の欄も NUL で終わる
    next()?;
    Some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn php_that_cannot_start_for_a_resource_limit_points_at_the_limit() {
        // EAGAIN(プロセスの数の制限)、EMFILE(開けるファイルの数の制限)
        for errno in [11, 24] {
            let error = io::Error::from_raw_os_error(errno);

            let problem = spawn_problem("php", &error);

            assert_eq!(problem.kind, ProblemKind::Extension);
            assert_eq!(
                problem.message,
                format!(
                    "Cannot start the configured PHP command php to check the ptest extension ({error}). Check memory and process limits (e.g. ulimit)."
                )
            );
        }
    }

    #[test]
    fn php_that_cannot_start_because_it_is_missing_is_told_as_before() {
        let error = io::Error::from_raw_os_error(2);

        let problem = spawn_problem("php", &error);

        assert_eq!(problem.kind, ProblemKind::Extension);
        assert_eq!(
            problem.message,
            format!(
                "Cannot start the configured PHP command php to check the ptest extension ({error})."
            )
        );
    }

    /// 検査のためのコマンド(`tests/fixtures/php/`)。検査の中でスクリプトを書いてすぐ実行すると、同時に動く
    /// 他の検査が起動したプロセスに書き込みのファイルが引き継がれ、実行に失敗することがある(ETXTBSY)。
    fn fixture(name: &str) -> String {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/php")
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    /// 問い合わせの答えのうち、php の種類の欄(API の番号、デバッグ版か、CPU、libc)。
    const KIND: [&str; 4] = ["20250925", "0", "x86_64", "glibc"];

    /// `dir` を、問い合わせに答えるコマンド(`answering`)の答えの置き場にして、そのコマンドを返す。`plain` は
    /// 起動されたままの答え、`loading` は `-d extension=ptest` を付けて起動されたときの答え。答えは、問い合わせと
    /// 同じ欄の並びのうち、拡張のディレクトリまでの 6 つで、php の種類の欄([`KIND`])は後ろに足す。
    fn fake_php(dir: &Path, plain: &[&str], loading: &[&str]) -> String {
        let answer = |fields: &[&str]| {
            let mut text = MARK.to_owned();
            if fields.is_empty() {
                return text;
            }
            for field in fields.iter().chain(KIND.iter()) {
                text.push_str(field);
                text.push('\0');
            }
            text
        };
        fs::write(dir.join("plain"), answer(plain)).unwrap();
        fs::write(dir.join("loading"), answer(loading)).unwrap();
        fixture("answering")
    }

    fn version() -> &'static str {
        required_version().unwrap()
    }

    fn problems(plain: &[&str], loading: &[&str]) -> Vec<Problem> {
        let dir = tempfile::tempdir().unwrap();
        let php = fake_php(dir.path(), plain, loading);
        check(&php, dir.path(), None, "ptest run --coverage").unwrap_err()
    }

    const NOT_LOADED: [&str; 6] = ["0", "", "0", "cli", "0", "/usr/lib/php/ext"];

    #[test]
    fn required_version_is_the_one_written_in_the_header_of_the_extension() {
        let line = HEADER
            .lines()
            .find(|l| l.starts_with("#define PHP_PTEST_VERSION "))
            .unwrap();

        assert_eq!(line, format!("#define PHP_PTEST_VERSION \"{}\"", version()));
    }

    #[test]
    fn extension_loaded_by_the_user_is_used_without_loading_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = ["1", version(), "0", "cli", "0", "/x"];
        let php = fake_php(dir.path(), &loaded, &loaded);

        assert_eq!(
            check(&php, dir.path(), None, "ptest run --coverage"),
            Ok(ExtensionUse { load: None })
        );
    }

    #[test]
    fn extension_in_the_extension_directory_is_loaded_by_ptest() {
        let dir = tempfile::tempdir().unwrap();
        let php = fake_php(
            dir.path(),
            &NOT_LOADED,
            &["1", version(), "0", "cli", "0", "/x"],
        );

        assert_eq!(
            check(&php, dir.path(), None, "ptest run --coverage"),
            Ok(ExtensionUse {
                load: Some(OsString::from("ptest"))
            })
        );
    }

    #[test]
    fn extension_that_cannot_be_loaded_is_an_error_that_tells_how_to_install_it() {
        let problems = problems(&NOT_LOADED, &NOT_LOADED);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].kind, ProblemKind::Extension);
        let message = &problems[0].message;
        assert!(message.contains("ptest run --coverage"), "{message}");
        assert!(message.contains("ptest setup"), "{message}");
        assert!(!message.contains("ptest-install"), "{message}");
        // php の拡張のディレクトリは書かない
        assert!(!message.contains("/usr/lib/php/ext"), "{message}");
    }

    #[test]
    fn file_in_the_default_location_that_cannot_be_loaded_tells_to_run_setup_and_nothing_after_it_is_tried()
     {
        let dir = tempfile::tempdir().unwrap();
        let loaded = ["1", version(), "0", "cli", "0", "/x"];
        // 拡張のディレクトリの ptest(`-d extension=ptest`)なら読み込める php
        let php = fake_php(dir.path(), &NOT_LOADED, &loaded);
        let answer = parse(&fs::read(dir.path().join("plain")).unwrap()).unwrap();
        let default = dir.path().join(default_location(&answer));
        fs::create_dir_all(default.parent().unwrap()).unwrap();
        fs::write(&default, "not an extension").unwrap();

        let problems = check(&php, dir.path(), None, "ptest run --coverage").unwrap_err();

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].message.contains("ptest setup"), "{problems:?}");
    }

    #[test]
    fn extension_of_another_version_is_an_error_with_both_versions() {
        let problems = problems(&["1", "9.9.9", "0", "cli", "0", "/x"], &[]);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].kind, ProblemKind::Extension);
        assert!(problems[0].message.contains("9.9.9"), "{problems:?}");
        assert!(problems[0].message.contains(version()), "{problems:?}");
    }

    #[test]
    fn php_that_is_not_the_cli_is_an_error() {
        let problems = problems(&["1", version(), "0", "cgi-fcgi", "0", "/x"], &[]);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].kind, ProblemKind::Extension);
        assert!(problems[0].message.contains("cgi-fcgi"), "{problems:?}");
    }

    #[test]
    fn php_with_opcache_enabled_for_the_cli_is_an_error() {
        let problems = problems(&["1", version(), "0", "cli", "1", "/x"], &[]);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].kind, ProblemKind::Extension);
        assert!(
            problems[0].message.contains("opcache.enable_cli"),
            "{problems:?}"
        );
    }

    #[test]
    fn thread_safe_php_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = ["1", version(), "1", "cli", "0", "/x"];
        let php = fake_php(dir.path(), &loaded, &loaded);

        assert_eq!(
            check(&php, dir.path(), None, "ptest run --coverage"),
            Ok(ExtensionUse { load: None })
        );
    }

    #[test]
    fn every_condition_that_is_met_is_reported() {
        let problems = problems(&["1", "0.0.1", "1", "cgi-fcgi", "1", "/x"], &[]);

        assert_eq!(problems.len(), 3, "{problems:?}");
    }

    #[test]
    fn php_that_does_not_answer_is_an_error() {
        let dir = tempfile::tempdir().unwrap();

        let problems = check(
            &fixture("failing"),
            dir.path(),
            None,
            "ptest run --coverage",
        )
        .unwrap_err();

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].kind, ProblemKind::Extension);
    }

    #[test]
    fn answer_of_the_real_php_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let output = Command::new("php")
            .arg("-r")
            .arg(QUERY)
            .current_dir(dir.path())
            .output()
            .unwrap();

        let answer = parse(&output.stdout).unwrap();

        assert_eq!(answer.sapi, "cli");
        assert!(!answer.extension_dir.is_empty());
    }
}
