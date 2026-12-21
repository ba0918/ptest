//! `ptest setup`: 本体に埋め込んだ ptest の拡張のソースを、設定の `php` に合わせてビルドし、既定の置き場所に置く。
//!
//! ビルドは C のコンパイラ(`PATH` の `cc`)と `PATH` の `php-config` で行う。ビルドの途中のファイルは、
//! プロジェクトの外の一時ディレクトリに作り、成功しても失敗しても消す。置く前に、設定の `php` で読み込めることと
//! バージョンを確かめ、同じディレクトリに別の名前で書いてから名前を変える(その拡張を読み込んでいる最中の php を
//! 壊さないため)。
//!
//! `ptest setup` に固有のエラーの文は英語で書く。

use std::ffi::OsString;
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::{self, Config};
use crate::extension;
use crate::problem::{Problem, ProblemKind, bytes_text, path_text};

/// 埋め込んだ拡張のソース。ビルドの一時ディレクトリに、この名前で書き出す。
const SOURCES: &[(&str, &str)] = &[
    ("ptest.c", include_str!("../../../ext/ptest.c")),
    ("php_ptest.h", include_str!("../../../ext/php_ptest.h")),
];

/// 拡張について、したこと。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// ビルドして置いた。
    Built,
    /// 合うものがあって、何もしなかった。
    Unchanged,
}

/// 置いた拡張。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    /// 置いたファイル。プロジェクトのルートからの相対パス(`--output` ではその値)。php の設定で同じバージョンの
    /// 拡張が読み込まれていて、置かなかったときは `None`。
    pub path: Option<PathBuf>,
    pub action: Action,
}

/// 置いた拡張が使われないことの案内。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// php の設定で、この本体と同じバージョンの拡張が既に読み込まれている。
    LoadedBySettings,
    /// `ptest.toml` の `extension`(書かれたまま)が、既定の置き場所より先に使われる。
    ConfigExtension(PathBuf),
}

/// `ptest.toml` について、したこと。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigAction {
    /// ひな形を作った。
    Created,
    /// 既にあって、触らなかった。
    Unchanged,
}

/// `ptest setup` の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    pub config: Config,
    pub extension: Placed,
    /// `ptest.toml` について、したこと。`--output` を付けたときは `None`(ひな形を作らない)。
    pub config_file: Option<ConfigAction>,
    pub notices: Vec<Notice>,
}

/// プロジェクトのルート `root` で `ptest setup` を行う。`cpu_count` は設定の `workers` の既定値。`output`
/// (`--output` の値。相対パスはプロジェクトのルートから)があれば、拡張を既定の置き場所でなくそのファイルに置き、
/// 合うかどうかを見ずにビルドして置き換える。そのときは `ptest.toml` のひな形を作らない。
pub fn run(
    root: &Path,
    cpu_count: NonZeroUsize,
    output: Option<&Path>,
) -> Result<Setup, Vec<Problem>> {
    let config = config::load(root, cpu_count)?;
    let (facts, answer) = extension::probe(&config.php, root)?;
    // 拡張を使えない php では、ビルドできても使えないので、ビルドしない
    let unusable = extension::unusable(&answer);
    if !unusable.is_empty() {
        return Err(unusable);
    }
    // php の設定ファイル、拡張のディレクトリ、ptest.toml には書き込まないので、それを指す --output は、ビルドする
    // 前に引数の誤りにする
    let output_target = match output {
        Some(output) => {
            Some(output_target(&config.php, root, &answer, output).map_err(|p| vec![p])?)
        }
        None => None,
    };
    // php の設定で読み込み済みなら、置いても使われず、読み込みの確認で同じ拡張を2回読み込ませると php が warning
    // を出すので、ビルドしない
    if answer.loaded() {
        if Some(answer.version()) != extension::required_version() {
            return Err(vec![Problem::without_location(
                ProblemKind::Extension,
                format!(
                    "The settings of the configured php ({}) already load the ptest extension of version {}, but this ptest requires version {}. Replace that extension with the one of version {}, or remove the setting that loads it.",
                    config.php,
                    answer.version(),
                    extension::required_version().unwrap_or("(unknown)"),
                    extension::required_version().unwrap_or("(unknown)"),
                ),
            )]);
        }
        let config_file = match output {
            Some(_) => None,
            None => Some(create_template(root)?),
        };
        return Ok(Setup {
            config,
            extension: Placed {
                path: None,
                action: Action::Unchanged,
            },
            config_file,
            notices: vec![Notice::LoadedBySettings],
        });
    }
    if let (Some(output), Some(target)) = (output, output_target) {
        build(&config.php, &facts.version, root, &target).map_err(|p| vec![p])?;
        return Ok(Setup {
            config,
            extension: Placed {
                path: Some(output.to_path_buf()),
                action: Action::Built,
            },
            config_file: None,
            notices: Vec::new(),
        });
    }
    let relative = extension::default_location(&answer);
    let target = root.join(&relative);
    let action = if target.is_file() && extension::loads_current(&config.php, root, &target) {
        Action::Unchanged
    } else {
        build(&config.php, &facts.version, root, &target).map_err(|p| vec![p])?;
        Action::Built
    };
    let config_file = Some(create_template(root)?);
    let notices = config
        .extension
        .iter()
        .map(|file| Notice::ConfigExtension(file.clone()))
        .collect();
    Ok(Setup {
        config,
        extension: Placed {
            path: Some(relative),
            action,
        },
        config_file,
        notices,
    })
}

/// `ptest.toml` が無ければ、ひな形を作る。あれば(読めないリンクなども)触らない。
fn create_template(root: &Path) -> Result<ConfigAction, Vec<Problem>> {
    use std::io::Write;
    let path = root.join(config::CONFIG_FILE);
    if fs::symlink_metadata(&path).is_ok() {
        return Ok(ConfigAction::Unchanged);
    }
    let written = fs::File::create_new(&path)
        .and_then(|mut file| file.write_all(config::TEMPLATE.as_bytes()));
    match written {
        Ok(()) => Ok(ConfigAction::Created),
        // 同時に動いた別の ptest setup が先に作った
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(ConfigAction::Unchanged),
        Err(error) => Err(vec![Problem::without_location(
            ProblemKind::Internal,
            format!(
                "Cannot write the template of {} ({error}). Check that the project root is writable.",
                config::CONFIG_FILE
            ),
        )]),
    }
}

/// `--output` の値 `output` を、拡張を置くファイルの絶対パスにする。ファイルを指さない値(空、`/`、既にある
/// ディレクトリなど)と、`ptest setup` が書き込まないもの(プロジェクトの `ptest.toml`、設定の php の拡張の
/// ディレクトリの中、php が読み込む設定ファイル)になる値は、引数の誤りにする。守るものかどうかは、書き込む場所に
/// 実際にあるもので決める。ただし、プロジェクトの `ptest.toml` の場所そのものは、まだ何も無くても守る。
fn output_target(
    php: &str,
    root: &Path,
    answer: &extension::Answer,
    output: &Path,
) -> Result<PathBuf, Problem> {
    use std::os::unix::fs::MetadataExt;
    let usage = |reason: &str| {
        Problem::without_location(
            ProblemKind::Usage,
            format!(
                "--output {} {reason}. Give the path of the file to place the ptest extension in, such as .ptest/share/ptest.so.",
                path_text(output)
            ),
        )
    };
    let target = resolve(&root.join(output))
        .filter(|target| !output.as_os_str().is_empty() && target.file_name().is_some())
        .ok_or_else(|| usage("does not name a file"))?;
    let config_file = || {
        usage(&format!(
            "is the {} of the project, which ptest setup does not write",
            config::CONFIG_FILE
        ))
    };
    // ptest.toml がまだ無くても、その場所に拡張を置くと、プロジェクトの設定が読めなくなる
    if resolve(&root.join(config::CONFIG_FILE)).is_some_and(|config_file| config_file == target) {
        return Err(config_file());
    }
    let extension_dir = answer.extension_dir();
    if !extension_dir.is_empty() {
        let extension_dir = root.join(extension_dir);
        let canonical = fs::canonicalize(&extension_dir)
            .ok()
            .or_else(|| resolve(&extension_dir));
        if canonical.is_some_and(|dir| target.starts_with(dir)) {
            return Err(usage(
                "is inside the extension directory of the configured php, which ptest setup does not write",
            ));
        }
    }
    let Ok(existing) = fs::symlink_metadata(&target) else {
        return Ok(target);
    };
    if existing.is_dir() {
        return Err(usage("is a directory"));
    }
    // 名前の変更はリンクそのものを置き換えるので、リンクの先が何であっても、リンクは置き換えない
    if existing.is_symlink() {
        return Err(usage(
            "is a symbolic link, which ptest setup does not replace",
        ));
    }
    // 守るファイルに、リンクをいくつ辿って着いても、ハードリンクでも、同じファイルなら同じ装置と inode になる
    let is = |file: &Path| {
        fs::metadata(root.join(file))
            .is_ok_and(|meta| meta.dev() == existing.dev() && meta.ino() == existing.ino())
    };
    if is(Path::new(config::CONFIG_FILE)) {
        return Err(config_file());
    }
    if extension::ini_files(php, root)?.iter().any(|file| is(file)) {
        return Err(usage(
            "is a settings file that the configured php reads, which ptest setup does not write",
        ));
    }
    Ok(target)
}

/// 絶対パス `path` に書き込むとき、実際に書き込まれる場所。最後の要素より前を1つずつ辿り、あるものはリンクを辿った
/// 実際のパスにする。無いディレクトリは `ptest setup` がその場所に作るので名前のまま置き、その後の `..` はそれを外す。
/// `..` であるディレクトリに戻った後の要素も、またリンクを辿る。最後の要素はリンクでも辿らない(置くときは、名前の
/// 変更でその場所を置き換えるため)。最後の要素が無いときと、途中に辿れないリンク(先が無いリンクなど)があるときは
/// `None`。
fn resolve(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut components: Vec<Component> = path.components().collect();
    while components.last() == Some(&Component::CurDir) {
        components.pop();
    }
    let last = match components.pop()? {
        Component::Normal(name) => name,
        _ => return None,
    };
    let mut resolved = PathBuf::new();
    for component in components {
        match component {
            Component::Prefix(_) | Component::RootDir => resolved.push(component),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                resolved.push(name);
                match fs::canonicalize(&resolved) {
                    Ok(canonical) => resolved = canonical,
                    // あるのに辿れないものの先は分からない
                    Err(_) if fs::symlink_metadata(&resolved).is_ok() => return None,
                    Err(_) => {}
                }
            }
        }
    }
    Some(resolved.join(last))
}

/// 拡張をビルドできなかった問題。
fn failure(message: String) -> Problem {
    Problem::without_location(ProblemKind::Build, message)
}

/// 拡張をビルドして、設定の `php` で読み込めることを確かめてから、`target` に置く。
fn build(php: &str, version: &str, root: &Path, target: &Path) -> Result<(), Problem> {
    let work = Work::create()?;
    let built = work.compile()?;
    if let Err(reason) = extension::load_current(php, root, &built) {
        let config_version = run_tool(Command::new("php-config").arg("--version"), "php-config")
            .ok()
            .map(|output| bytes_text(output.trim_ascii()))
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "unknown".to_owned());
        return Err(failure(format!(
            "The configured php ({php}, PHP {version}) cannot load the ptest extension built in {}, or it reports another extension version.\n{reason}\nCheck that php-config in PATH (version: {config_version}) belongs to the configured php.\nIf the temporary directory does not allow loading libraries (for example, it is mounted noexec), set TMPDIR to another directory.",
            path_text(&work.dir)
        )));
    }
    place(&built, target)
}

/// ビルドした `built` を `target` に置く。同じディレクトリに別の名前で写してから、名前を変える。
fn place(built: &Path, target: &Path) -> Result<(), Problem> {
    let cannot = |path: &Path, error: &io::Error| {
        failure(format!(
            "Cannot write the ptest extension to {} ({error}). Check that the directory is writable.",
            path_text(path)
        ))
    };
    let parent = target.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| cannot(parent, &e))?;
    // 一時ファイルは新しく作る。既にあるもの(止まった前の実行が残したものや、リンク)は開かず、消さず、別の名前で
    // 作り直す
    let mut attempt = 0;
    let (partial, mut file) = loop {
        let partial = temporary_name(target, attempt);
        match fs::File::create_new(&partial) {
            Ok(file) => break (partial, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
            }
            Err(error) => return Err(cannot(&partial, &error)),
        }
    };
    let placed = fs::File::open(built)
        .and_then(|mut source| {
            io::copy(&mut source, &mut file)?;
            file.set_permissions(source.metadata()?.permissions())
        })
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&partial, target));
    if let Err(error) = placed {
        // この実行が作った一時ファイルだけを消す
        let _ignored = fs::remove_file(&partial);
        return Err(cannot(target, &error));
    }
    Ok(())
}

/// `target` を置くために、同じディレクトリに作る一時ファイルの、`attempt` 回目の名前。
fn temporary_name(target: &Path, attempt: u32) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(target.file_name().unwrap_or_default());
    name.push(format!(".tmp-{}-{attempt}", std::process::id()));
    target.with_file_name(name)
}

/// ビルドの一時ディレクトリ。プロジェクトの外に作り、捨てるときに消す。
struct Work {
    dir: PathBuf,
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ignored = fs::remove_dir_all(&self.dir);
    }
}

impl Work {
    fn create() -> Result<Self, Problem> {
        let base = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = base.join(format!("ptest-setup-{}-{nanos}", std::process::id()));
        fs::create_dir(&dir).map_err(|error| {
            failure(format!(
                "Cannot create a temporary directory {} to build the ptest extension in ({error}).",
                path_text(&dir)
            ))
        })?;
        let work = Work { dir };
        for (name, content) in SOURCES {
            let path = work.dir.join(name);
            fs::write(&path, content).map_err(|error| {
                failure(format!(
                    "Cannot write the source of the ptest extension to {} ({error}).",
                    path_text(&path)
                ))
            })?;
        }
        Ok(work)
    }

    /// ソースを `cc` でビルドして、できたファイルのパスを返す。
    fn compile(&self) -> Result<PathBuf, Problem> {
        let includes = run_tool(Command::new("php-config").arg("--includes"), "php-config")?;
        let includes = bytes_text(&includes);
        let built = self.dir.join("ptest.so");
        run_tool(
            Command::new("cc")
                .args([
                    "-shared",
                    "-fPIC",
                    "-O2",
                    "-DCOMPILE_DL_PTEST=1",
                    "-DZEND_COMPILE_DL_EXT=1",
                ])
                .args(include_args(&includes))
                .arg("-o")
                .arg(&built)
                .arg(self.dir.join("ptest.c"))
                .current_dir(&self.dir)
                .env("LC_ALL", "C"),
            "cc",
        )?;
        Ok(built)
    }
}

// php-config はパス内の空白を引用せず、各ディレクトリの前に -I を付けて並べる。
fn include_args(includes: &str) -> impl Iterator<Item = &str> {
    let includes = includes.trim();
    let mut start = 0;
    includes
        .match_indices(" -I")
        .map(|(i, _)| i)
        .chain(std::iter::once(includes.len()))
        .map(move |end| {
            let arg = includes[start..end].trim();
            start = end + 1;
            arg
        })
        .filter(|arg| !arg.is_empty())
}

/// ビルドの道具 `name` を実行して、標準出力を返す。見つからない、または失敗したら、その内容の問題。
fn run_tool(command: &mut Command, name: &str) -> Result<Vec<u8>, Problem> {
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => failure(format!(
                "Cannot build the ptest extension: `{name}` was not found in PATH. {}",
                install_hint(name)
            )),
            _ => failure(format!(
                "Cannot build the ptest extension: `{name}` could not be started ({error})."
            )),
        })?;
    if !output.status.success() {
        let mut text = output.stdout.clone();
        text.extend_from_slice(&output.stderr);
        return Err(failure(format!(
            "Cannot build the ptest extension: `{name}` failed ({}).\n{}",
            output.status,
            bytes_text(text.trim_ascii())
        )));
    }
    Ok(output.stdout)
}

/// 見つからない道具の入れ方。
fn install_hint(name: &str) -> &'static str {
    if name == "cc" {
        "Install a C compiler (for example gcc) so that `cc` is in PATH."
    } else {
        "Install the development files of the configured php (php-config and the headers; for example the php-dev package) so that `php-config` is in PATH."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_neither_follows_nor_removes_what_is_already_at_the_temporary_names() {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let built = dir.path().join("built.so");
        fs::write(&built, "built").expect("書ける");
        let victim = dir.path().join("victim");
        fs::write(&victim, "victim").expect("書ける");
        let target = dir.path().join("out").join("ptest.so");
        fs::create_dir(dir.path().join("out")).expect("作れる");
        let link = temporary_name(&target, 0);
        std::os::unix::fs::symlink(&victim, &link).expect("リンクを作れる");
        let file = temporary_name(&target, 1);
        fs::write(&file, "left").expect("書ける");

        place(&built, &target).expect("置ける");

        assert_eq!(fs::read_to_string(&target).expect("読める"), "built");
        assert_eq!(fs::read_to_string(&victim).expect("読める"), "victim");
        assert_eq!(fs::read_link(&link).expect("リンクのまま"), victim);
        assert_eq!(fs::read_to_string(&file).expect("読める"), "left");
    }
}
