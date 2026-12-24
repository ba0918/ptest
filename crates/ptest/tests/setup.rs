//! 一時的なプロジェクトで `ptest setup` を実行して、本体に埋め込んだ拡張のソースを設定の `php` に合わせて
//! ビルドし、既定の置き場所に置くことを確かめる。
//!
//! `ptest setup` は C のコンパイラと `php-config` を `PATH` から探す。`php-config` が `PATH` に無い開発環境では、
//! 環境変数 `PTEST_PHP_CONFIG` で渡された `php-config` へのリンクを置いたディレクトリを、`PATH` の前に足す。

#[path = "support/another_version.rs"]
mod another_version;
mod support;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

/// 1 つの検査のプロジェクト。`tests/` だけを持つ。
struct Project {
    dir: tempfile::TempDir,
    /// `PATH` に足すコマンドの置き場。プロジェクトの外に置く。
    tools: tempfile::TempDir,
}

/// `ptest setup` の 1 回の実行の結果。
struct Out {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Out {
    fn lines(&self) -> Vec<Value> {
        self.stdout
            .lines()
            .map(|line| serde_json::from_str(line).expect("JSONL の行"))
            .collect()
    }

    fn assert_success(&self) {
        assert_eq!(self.code, Some(0), "{}{}", self.stdout, self.stderr);
    }
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        fs::create_dir(dir.path().join("tests")).expect("tests を作れる");
        Project {
            dir,
            tools: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn file(&self, relative: &str, text: &str) -> &Self {
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("作れる");
        fs::write(path, text).expect("書ける");
        self
    }

    /// 起動する ptest の `PATH`。`PTEST_PHP_CONFIG` があれば、それを指す `php-config` を先に置く。
    fn path(&self) -> OsString {
        let mut dirs = Vec::new();
        if let Some(php_config) = std::env::var_os("PTEST_PHP_CONFIG") {
            let link = self.tools.path().join("php-config");
            if !link.exists() {
                std::os::unix::fs::symlink(&php_config, &link).expect("リンクを作れる");
            }
            dirs.push(self.tools.path().to_path_buf());
        }
        dirs.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        std::env::join_paths(dirs).expect("PATH にできる")
    }

    /// プロジェクトのルートで `ptest setup` に `args` を付けて実行する。
    fn setup(&self, args: &[&str]) -> Out {
        self.setup_with(args, self.path(), &[])
    }

    /// `commands` のコマンドだけを置いたディレクトリを `PATH` にして、`ptest setup` に `args` を付けて実行する。
    /// コマンドは、今の `PATH`(`php-config` は `PTEST_PHP_CONFIG` を先に)から探したものへのリンクである。
    fn setup_only_with(&self, commands: &[&str], args: &[&str]) -> Out {
        let dir = self.tools.path().join("only");
        let _ignored = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).expect("作れる");
        for command in commands {
            let found = which(command).unwrap_or_else(|| panic!("{command} が PATH に無い"));
            std::os::unix::fs::symlink(found, dir.join(command)).expect("リンクを作れる");
        }
        self.setup_with(args, dir.into_os_string(), &[])
    }

    fn setup_with(&self, args: &[&str], path: OsString, env: &[(&str, &str)]) -> Out {
        let output = Command::new(env!("CARGO_BIN_EXE_ptest"))
            .arg("setup")
            .args(args)
            .current_dir(self.root())
            .env("PATH", path)
            .env("XDEBUG_MODE", "off")
            .envs(env.iter().copied())
            .output()
            .expect("ptest を起動できる");
        Out {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).expect("UTF-8"),
            stderr: String::from_utf8(output.stderr).expect("UTF-8"),
        }
    }

    /// `src/twice.php` と、それを使うテスト 1 件を置く。
    fn with_a_test(self) -> Self {
        self.file(
            "src/twice.php",
            "<?php\nfunction twice(int $n): int\n{\n    return $n * 2;\n}\n",
        );
        self.file(
            "tests/TwiceTest.php",
            "<?php\nnamespace T;\nuse Ptest\\Test;\nuse function Ptest\\assert_eq;\n\
             #[Test] function twice_doubles(): void { require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
        );
        self
    }

    /// プロジェクトのルートで `ptest` に `args` と `--format jsonl` を付けて実行する。`env` を環境に足す。
    fn ptest(&self, args: &[&str], env: &[(&str, &str)]) -> Out {
        let output = Command::new(env!("CARGO_BIN_EXE_ptest"))
            .args(args)
            .args(["--format", "jsonl"])
            .current_dir(self.root())
            .env("PATH", self.path())
            .env("XDEBUG_MODE", "off")
            .envs(env.iter().copied())
            .output()
            .expect("ptest を起動できる");
        Out {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).expect("UTF-8"),
            stderr: String::from_utf8(output.stderr).expect("UTF-8"),
        }
    }

    /// `ptest run --coverage --format jsonl`。
    fn coverage(&self) -> Out {
        self.ptest(&["run", "--coverage"], &[])
    }

    /// `.ptest/ext/` の下のファイル(ディレクトリを除く)。
    fn placed(&self) -> Vec<PathBuf> {
        files_under(&self.root().join(".ptest/ext"))
    }
}

/// `name` のコマンドのパス。`php-config` は `PTEST_PHP_CONFIG` があればそれ。他は `PATH` から探す。
fn which(name: &str) -> Option<PathBuf> {
    if name == "php-config"
        && let Some(path) = std::env::var_os("PTEST_PHP_CONFIG")
    {
        return Some(PathBuf::from(path));
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// C のコンパイラが拡張のビルドで起動するコマンド。
const COMPILER: [&str; 3] = ["cc", "as", "ld"];

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return found;
    };
    for entry in entries {
        let path = entry.expect("読める").path();
        if path.is_dir() {
            found.extend(files_under(&path));
        } else {
            found.push(path);
        }
    }
    found.sort();
    found
}

/// `extension` を `php -d extension=` で読み込ませたときの `phpversion('ptest')`。読み込めなければ空。
fn loaded_version(extension: &Path) -> String {
    let output = Command::new("php")
        .arg("-d")
        .arg(format!("extension={}", extension.display()))
        .args(["-r", "echo (string) phpversion('ptest');"])
        .env("XDEBUG_MODE", "off")
        .output()
        .expect("php を起動できる");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// 日本語の文字(ひらがな、カタカナ、漢字)を含むか。
fn has_japanese(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c, '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}' | '\u{4E00}'..='\u{9FFF}')
    })
}

fn php_answer(code: &str) -> String {
    let output = Command::new("php")
        .args(["-r", code])
        .env("XDEBUG_MODE", "off")
        .output()
        .expect("php を起動できる");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// php の拡張のディレクトリのファイルの一覧と、`php --ini` が示す設定ファイルの内容。
fn php_installation() -> (Vec<PathBuf>, Vec<(String, Vec<u8>)>) {
    let extension_dir = php_answer("echo ini_get('extension_dir');");
    let ini = php_answer("echo php_ini_loaded_file() ?: '', ',', php_ini_scanned_files() ?: '';");
    let settings = ini
        .split(',')
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| (path.to_owned(), fs::read(path).unwrap_or_default()))
        .collect();
    (files_under(Path::new(&extension_dir)), settings)
}

#[test]
fn setup_builds_the_extension_into_one_file_under_ptest_ext_that_php_loads() {
    let project = Project::new();

    let out = project.setup(&[]);

    out.assert_success();
    let placed = project.placed();
    assert_eq!(placed.len(), 1, "{placed:?}");
    assert_eq!(loaded_version(&placed[0]), env!("CARGO_PKG_VERSION"));
}

#[test]
fn setup_keeps_spaces_in_include_paths() {
    let project = Project::new();
    let out = setup_with_headers(&project, "My PHP", "#include_next <php.h>\n");
    out.assert_success();
    assert_eq!(
        loaded_version(&project.placed()[0]),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn setup_reports_both_versions_when_php_rejects_the_module_api() {
    let project = Project::new();
    let out = setup_with_headers(
        &project,
        "headers",
        "#include_next <php.h>\n#undef ZEND_MODULE_API_NO\n#define ZEND_MODULE_API_NO 12345678\n",
    );
    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(project.placed().is_empty());
    for detail in [
        "12345678",
        &php_answer("echo PHP_VERSION;"),
        "php-config",
        "8.4.99",
        "TMPDIR",
    ] {
        assert!(out.stderr.contains(detail), "{}", out.stderr);
    }
}

fn setup_with_headers(project: &Project, dir: &str, header: &str) -> Out {
    use std::os::unix::fs::PermissionsExt;

    project.file(&format!("{dir}/php.h"), header);
    // 実際の開発環境の前に、この検査用のヘッダーを追加する。
    project.file(
        "bin/php-config",
        r#"#!/bin/sh
case "$1" in
    --includes) printf '%s ' "-I$PWD/$HEADERS";;
    --version) echo 8.4.99; exit 0;;
esac
exec "$REAL_CONFIG" "$@"
"#,
    );
    let bin = project.root().join("bin");
    fs::set_permissions(bin.join("php-config"), fs::Permissions::from_mode(0o755))
        .expect("実行権限を付けられる");
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&project.path())))
            .expect("PATH にできる");
    let config = which("php-config").expect("php-config がある");
    project.setup_with(
        &[],
        path,
        &[
            ("HEADERS", dir),
            ("REAL_CONFIG", config.to_str().expect("UTF-8")),
        ],
    )
}

#[test]
fn setup_does_not_write_to_the_php_settings_the_extension_directory_or_ptest_toml() {
    let project = Project::new();
    let toml = "extension = \"elsewhere/ptest.so\"\n";
    project.file("ptest.toml", toml);
    let before = php_installation();

    let out = project.setup(&[]);

    out.assert_success();
    assert_eq!(php_installation(), before);
    assert_eq!(
        fs::read_to_string(project.root().join("ptest.toml")).expect("読める"),
        toml
    );
}

#[test]
fn second_setup_leaves_the_extension_as_it_is() {
    let project = Project::new();
    project.setup(&[]).assert_success();
    let placed = project.placed();
    let modified = fs::metadata(&placed[0])
        .and_then(|m| m.modified())
        .expect("更新時刻を読める");

    let out = project.setup(&[]);

    out.assert_success();
    assert_eq!(project.placed(), placed);
    assert_eq!(
        fs::metadata(&placed[0])
            .and_then(|m| m.modified())
            .expect("更新時刻を読める"),
        modified
    );
}

#[test]
fn setup_rebuilds_an_extension_of_another_version_in_the_default_location() {
    let project = Project::new();
    project.setup(&[]).assert_success();
    let placed = project.placed().remove(0);
    fs::copy(another_version::extension_of_another_version(), &placed).expect("写せる");
    assert_eq!(loaded_version(&placed), another_version::OTHER_VERSION);

    let out = project.setup(&[]);

    out.assert_success();
    assert_eq!(loaded_version(&placed), env!("CARGO_PKG_VERSION"));
}

#[test]
fn output_of_a_successful_setup_is_english() {
    let project = Project::new();

    let built = project.setup(&[]);
    let unchanged = project.setup(&[]);

    for out in [built, unchanged] {
        out.assert_success();
        assert!(!out.stdout.is_empty());
        assert!(
            !has_japanese(&out.stdout) && !has_japanese(&out.stderr),
            "{}{}",
            out.stdout,
            out.stderr
        );
    }
}

#[test]
fn jsonl_output_of_setup_is_one_setup_line_with_the_placed_extension() {
    let project = Project::new();

    let built = project.setup(&["--format", "jsonl"]);
    let unchanged = project.setup(&["--format", "jsonl"]);

    for (out, action) in [(built, "built"), (unchanged, "unchanged")] {
        out.assert_success();
        let lines = out.lines();
        assert_eq!(lines.len(), 1, "{}", out.stdout);
        assert_eq!(lines[0]["type"], "setup");
        assert_eq!(lines[0]["extension"]["action"], action);
        let path = lines[0]["extension"]["path"].as_str().expect("文字列");
        assert!(Path::new(path).is_relative(), "{path}");
        assert!(path.starts_with(".ptest/ext/"), "{path}");
        assert!(project.root().join(path).is_file(), "{path}");
    }
}

#[test]
fn setup_with_an_argument_or_an_option_of_another_command_is_a_usage_error() {
    let project = Project::new();
    for args in [
        &["foo"][..],
        &["--filter", "x"],
        &["--coverage"],
        &["--output"],
    ] {
        let mut all = vec!["--format", "jsonl"];
        all.extend(args);

        let out = project.setup(&all);

        assert_eq!(out.code, Some(2), "{args:?}");
        assert_eq!(out.lines()[0]["kind"], "usage", "{args:?}");
        assert!(project.placed().is_empty(), "{args:?}");
    }
}

/// 実行前のエラーの行 1 つで終わったことを確かめて、その `kind` と `message` を返す。
fn error_of(out: &Out) -> (String, String) {
    assert_eq!(out.code, Some(2), "{}{}", out.stdout, out.stderr);
    let lines = out.lines();
    assert_eq!(lines.len(), 1, "{}", out.stdout);
    assert_eq!(lines[0]["type"], "error", "{}", out.stdout);
    (
        lines[0]["kind"].as_str().expect("文字列").to_owned(),
        lines[0]["message"].as_str().expect("文字列").to_owned(),
    )
}

/// 検査のためのコマンド(`tests/fixtures/`)。
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn coverage_runs_with_the_extension_that_setup_placed_without_extension_in_ptest_toml() {
    let project = Project::new().with_a_test();
    project.setup(&[]).assert_success();

    let out = project.coverage();

    out.assert_success();
    let lines = out.lines();
    let summary = lines.last().expect("行がある");
    assert_eq!(summary["passed"], 1, "{}", out.stdout);
    assert!(
        summary["coverage"]["lines_covered"].as_u64() > Some(0),
        "{}",
        out.stdout
    );
}

#[test]
fn coverage_without_the_extension_tells_to_run_setup_and_builds_nothing() {
    let project = Project::new().with_a_test();

    let out = project.coverage();

    let (kind, message) = error_of(&out);
    assert_eq!(kind, "extension");
    assert!(message.contains("ptest setup"), "{message}");
    assert!(!message.contains("ptest-install"), "{message}");
    assert!(project.placed().is_empty());
}

#[test]
fn coverage_with_an_extension_of_another_version_in_the_default_location_tells_to_run_setup() {
    let project = Project::new().with_a_test();
    project.setup(&[]).assert_success();
    let placed = project.placed().remove(0);
    fs::copy(another_version::extension_of_another_version(), &placed).expect("写せる");

    let stale = project.coverage();

    let (kind, message) = error_of(&stale);
    assert_eq!(kind, "extension");
    assert!(message.contains("ptest setup"), "{message}");
    project.setup(&[]).assert_success();
    project.coverage().assert_success();
}

#[test]
fn extension_of_ptest_toml_is_used_before_the_default_location() {
    let project = Project::new().with_a_test();
    project.setup(&[]).assert_success();
    project.file(
        "ptest.toml",
        &format!(
            "extension = '{}'\n",
            another_version::extension_of_another_version().display()
        ),
    );

    let other = project.coverage();

    let (kind, message) = error_of(&other);
    assert_eq!(kind, "extension");
    assert!(
        message.contains(another_version::OTHER_VERSION),
        "{message}"
    );
    assert!(!message.contains("ptest setup"), "{message}");

    project.file("ptest.toml", "extension = 'missing/ptest.so'\n");

    let missing = project.coverage();

    let (kind, message) = error_of(&missing);
    assert_eq!(kind, "config");
    assert!(message.contains("missing/ptest.so"), "{message}");
}

#[test]
fn extension_of_another_version_loaded_by_the_php_settings_is_not_fixed_by_setup() {
    let project = Project::new().with_a_test();
    project.file(
        "ptest.toml",
        &format!("php = '{}'\n", fixture("php-with-ptest").display()),
    );
    let other = another_version::extension_of_another_version()
        .display()
        .to_string();

    let out = project.ptest(
        &["run", "--coverage"],
        &[("PTEST_TEST_EXTENSION", other.as_str())],
    );

    let (kind, message) = error_of(&out);
    assert_eq!(kind, "extension");
    assert!(
        message.contains(another_version::OTHER_VERSION),
        "{message}"
    );
    assert!(!message.contains("ptest setup"), "{message}");
}

#[test]
fn setup_without_a_c_compiler_stops_with_a_build_error_in_english_and_places_nothing() {
    let project = Project::new();
    let commands = ["php", "php-config"];

    let text = project.setup_only_with(&commands, &[]);
    let jsonl = project.setup_only_with(&commands, &["--format", "jsonl"]);

    assert_eq!(text.code, Some(2), "{}{}", text.stdout, text.stderr);
    assert!(text.stderr.contains("cc"), "{}", text.stderr);
    assert!(
        !has_japanese(&text.stdout) && !has_japanese(&text.stderr),
        "{}{}",
        text.stdout,
        text.stderr
    );
    let (kind, _) = error_of(&jsonl);
    assert_eq!(kind, "build");
    assert!(project.placed().is_empty());
}

#[test]
fn setup_without_php_config_stops_with_a_build_error_in_english_and_places_nothing() {
    let mut commands = vec!["php"];
    commands.extend(COMPILER);
    let project = Project::new();

    let text = project.setup_only_with(&commands, &[]);
    let jsonl = project.setup_only_with(&commands, &["--format", "jsonl"]);

    assert_eq!(text.code, Some(2), "{}{}", text.stdout, text.stderr);
    assert!(text.stderr.contains("php-config"), "{}", text.stderr);
    assert!(
        !has_japanese(&text.stdout) && !has_japanese(&text.stderr),
        "{}{}",
        text.stdout,
        text.stderr
    );
    let (kind, _) = error_of(&jsonl);
    assert_eq!(kind, "build");
    assert!(project.placed().is_empty());
}

#[test]
fn setup_with_a_php_that_enables_opcache_for_the_cli_is_an_extension_error_without_a_build() {
    let project = Project::new();
    let ini = project.tools.path().join("ini");
    fs::create_dir(&ini).expect("作れる");
    fs::write(ini.join("zz-opcache.ini"), "opcache.enable_cli=1\n").expect("書ける");
    let scan = format!(":{}", ini.display());

    let out = project.setup_with(
        &["--format", "jsonl"],
        project.path(),
        &[("PHP_INI_SCAN_DIR", scan.as_str())],
    );

    let (kind, message) = error_of(&out);
    assert_eq!(kind, "extension");
    assert!(message.contains("opcache.enable_cli"), "{message}");
    assert!(project.placed().is_empty());
}

#[test]
fn setup_creates_a_template_of_ptest_toml_whose_lines_are_all_comments() {
    let project = Project::new();

    let out = project.setup(&["--format", "jsonl"]);

    out.assert_success();
    let line = &out.lines()[0];
    assert_eq!(line["config"]["path"], "ptest.toml");
    assert_eq!(line["config"]["action"], "created");
    let template = fs::read_to_string(project.root().join("ptest.toml")).expect("読める");
    assert!(!template.trim().is_empty());
    for text in template.lines().filter(|l| !l.trim().is_empty()) {
        assert!(text.starts_with('#'), "{text}");
    }
}

#[test]
fn setup_leaves_an_existing_ptest_toml_as_it_is() {
    let project = Project::new();
    project.file("ptest.toml", "timeout = 30\n");
    let modified = || {
        fs::metadata(project.root().join("ptest.toml"))
            .and_then(|m| m.modified())
            .expect("更新時刻を読める")
    };
    let before = modified();

    let out = project.setup(&["--format", "jsonl"]);

    out.assert_success();
    assert_eq!(out.lines()[0]["config"]["action"], "unchanged");
    assert_eq!(
        fs::read_to_string(project.root().join("ptest.toml")).expect("読める"),
        "timeout = 30\n"
    );
    assert_eq!(modified(), before);
}

/// `.ptest/lib/` の下の、今の本体のライブラリのディレクトリの名前(`current` と `old` を除いた、ただ 1 つのもの)。
fn library_name(project: &Project) -> String {
    let names: Vec<String> = fs::read_dir(project.root().join(".ptest/lib"))
        .expect("読める")
        .map(|e| e.expect("読める").file_name().into_string().expect("UTF-8"))
        .filter(|name| name != "current" && name != "0.0.1-old")
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    names[0].clone()
}

/// `.ptest/lib/current` が、今のライブラリのディレクトリの名前だけを指すリンクで、辿った先に、検証の関数と属性を
/// 置く `src/` がある(usage-skill.md が案内する場所)ことを確かめる。
fn assert_current_points_at_the_library(project: &Project) {
    let current = project.root().join(".ptest/lib/current");
    let meta = fs::symlink_metadata(&current).expect("current がある");
    assert!(meta.is_symlink(), "{current:?}");
    let target = fs::read_link(&current).expect("リンクを読める");
    assert_eq!(target, PathBuf::from(library_name(project)));
    assert!(current.join("src").is_dir());
}

#[test]
fn run_points_current_at_the_library_from_any_state_but_leaves_a_file_that_is_not_a_link() {
    let mut results = Vec::new();
    for state in ["none", "other", "file"] {
        let project = Project::new().with_a_test();
        let lib = project.root().join(".ptest/lib");
        match state {
            "other" => {
                fs::create_dir_all(lib.join("0.0.1-old")).expect("作れる");
                std::os::unix::fs::symlink("0.0.1-old", lib.join("current")).expect("作れる");
            }
            "file" => {
                project.file(".ptest/lib/current", "the user's file\n");
            }
            _ => {}
        }

        let out = project.ptest(&["run"], &[]);

        let summary = out.lines().pop().expect("集計がある");
        results.push((
            out.code,
            summary["total"].clone(),
            summary["passed"].clone(),
        ));
        if state == "file" {
            assert_eq!(
                fs::read_to_string(lib.join("current")).expect("読める"),
                "the user's file\n"
            );
        } else {
            assert_current_points_at_the_library(&project);
        }
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[0], results[2]);
    assert_eq!(results[0].0, Some(0));
}

#[test]
fn setup_points_current_at_the_library() {
    let project = Project::new();

    project.setup(&[]).assert_success();

    assert_current_points_at_the_library(&project);
}

/// プロジェクトの中の全てのファイルとディレクトリ(ルートからの相対パス)。
fn everything_in(project: &Project) -> Vec<PathBuf> {
    fn walk(root: &Path, dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).expect("読める") {
            let path = entry.expect("読める").path();
            found.push(path.strip_prefix(root).expect("ルートの下").to_path_buf());
            if fs::symlink_metadata(&path).expect("読める").is_dir() {
                walk(root, &path, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(project.root(), project.root(), &mut found);
    found.sort();
    found
}

#[test]
fn setup_with_output_creates_only_that_file_and_its_parents() {
    let project = Project::new();
    let before = everything_in(&project);

    let out = project.setup(&["--output", ".ptest/share/ptest.so"]);

    out.assert_success();
    let added: Vec<PathBuf> = everything_in(&project)
        .into_iter()
        .filter(|path| !before.contains(path))
        .collect();
    assert_eq!(
        added,
        [".ptest", ".ptest/share", ".ptest/share/ptest.so"].map(PathBuf::from)
    );
    assert_eq!(
        loaded_version(&project.root().join(".ptest/share/ptest.so")),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn setup_with_output_replaces_an_existing_file() {
    let project = Project::new();
    project.file("out/ptest.so", "not an extension");

    let out = project.setup(&["--output", "out/ptest.so"]);

    out.assert_success();
    assert_eq!(
        loaded_version(&project.root().join("out/ptest.so")),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn jsonl_output_of_setup_with_output_has_the_given_path_and_no_config() {
    let project = Project::new();

    let out = project.setup(&["--output", "out/ptest.so", "--format", "jsonl"]);

    out.assert_success();
    let lines = out.lines();
    assert_eq!(lines.len(), 1, "{}", out.stdout);
    assert_eq!(lines[0]["type"], "setup");
    assert_eq!(lines[0]["extension"]["path"], "out/ptest.so");
    assert_eq!(lines[0]["extension"]["action"], "built");
    assert!(lines[0].get("config").is_none(), "{}", out.stdout);
}

/// php の設定(`PHP_INI_SCAN_DIR` で足す設定ファイル)で `extension` を読み込ませて、`ptest setup` に `args` を付けて
/// 実行する。
fn setup_with_the_extension_loaded(project: &Project, extension: &Path, args: &[&str]) -> Out {
    let ini = project.tools.path().join("ini-loading");
    fs::create_dir_all(&ini).expect("作れる");
    fs::write(
        ini.join("zz-ptest.ini"),
        format!("extension={}\n", extension.display()),
    )
    .expect("書ける");
    let scan = format!(":{}", ini.display());
    project.setup_with(args, project.path(), &[("PHP_INI_SCAN_DIR", scan.as_str())])
}

#[test]
fn setup_with_a_php_that_loads_the_extension_of_this_version_builds_nothing_but_does_the_rest() {
    let project = Project::new();

    let text = setup_with_the_extension_loaded(&project, support::extension(), &[]);
    let jsonl =
        setup_with_the_extension_loaded(&project, support::extension(), &["--format", "jsonl"]);

    text.assert_success();
    assert!(project.root().join("ptest.toml").is_file());
    assert!(
        !has_japanese(&text.stdout) && !has_japanese(&text.stderr),
        "{}{}",
        text.stdout,
        text.stderr
    );
    assert!(project.placed().is_empty());
    assert!(
        fs::symlink_metadata(project.root().join(".ptest/lib/current")).is_ok(),
        "current が無い"
    );
    jsonl.assert_success();
    let lines = jsonl.lines();
    assert_eq!(lines.len(), 1, "{}", jsonl.stdout);
    assert_eq!(lines[0]["type"], "setup");
    assert_eq!(lines[0]["extension"]["action"], "unchanged");
    assert!(lines[0]["extension"]["path"].is_null(), "{}", jsonl.stdout);
}

#[test]
fn setup_with_a_php_that_loads_an_extension_of_another_version_makes_nothing() {
    let project = Project::new();

    let text = setup_with_the_extension_loaded(
        &project,
        another_version::extension_of_another_version(),
        &[],
    );
    let jsonl = setup_with_the_extension_loaded(
        &project,
        another_version::extension_of_another_version(),
        &["--format", "jsonl"],
    );

    assert_eq!(text.code, Some(2), "{}{}", text.stdout, text.stderr);
    assert!(
        !has_japanese(&text.stdout) && !has_japanese(&text.stderr),
        "{}{}",
        text.stdout,
        text.stderr
    );
    let (kind, message) = error_of(&jsonl);
    assert_eq!(kind, "extension");
    assert!(!message.contains("ptest setup"), "{message}");
    for made in ["ptest.toml", ".ptest/ext", ".ptest/lib"] {
        assert!(!project.root().join(made).exists(), "{made}");
    }
}

#[test]
fn setup_tells_on_standard_error_of_jsonl_that_extension_of_ptest_toml_is_used_instead() {
    let project = Project::new();
    project.file("ptest.toml", "extension = 'elsewhere/ptest.so'\n");
    let other = Project::new();

    let with = project.setup(&["--format", "jsonl"]);
    let without = other.setup(&["--format", "jsonl"]);

    with.assert_success();
    assert_eq!(project.placed().len(), 1);
    assert_eq!(with.lines().len(), 1, "{}", with.stdout);
    assert!(!with.stderr.is_empty());
    assert!(!has_japanese(&with.stderr), "{}", with.stderr);
    without.assert_success();
    assert_eq!(without.stderr, "");
}

/// `--output` で usage のエラーになり、何も作らず、`destination` を書き換えなかったことを確かめて、エラーの文を返す。
fn assert_output_is_refused(
    project: &Project,
    out: &Out,
    destination: &Path,
    before: &[u8],
) -> String {
    let (kind, message) = error_of(out);
    assert_eq!(kind, "usage", "{message}");
    assert!(!has_japanese(&message), "{message}");
    assert_eq!(fs::read(destination).expect("読める"), before);
    assert!(!project.root().join(".ptest").exists());
    message
}

#[test]
fn setup_with_output_at_ptest_toml_is_a_usage_error_that_leaves_it_as_it_is() {
    let project = Project::new();
    project.file("ptest.toml", "timeout = 30\n");
    let destination = project.root().join("ptest.toml");

    for output in ["ptest.toml", "./ptest.toml", "tests/../ptest.toml"] {
        let out = project.setup(&["--output", output, "--format", "jsonl"]);

        assert_output_is_refused(&project, &out, &destination, b"timeout = 30\n");
    }
}

#[test]
fn setup_with_output_at_ptest_toml_of_a_project_without_it_is_a_usage_error_that_creates_nothing() {
    let project = Project::new();

    for output in ["ptest.toml", "tests/../ptest.toml"] {
        let out = project.setup(&["--output", output, "--format", "jsonl"]);

        let (kind, message) = error_of(&out);
        assert_eq!(kind, "usage", "{output}: {message}");
        assert!(!has_japanese(&message), "{message}");
        assert!(!project.root().join("ptest.toml").exists(), "{output}");
        assert!(!project.root().join(".ptest").exists(), "{output}");
    }
}

#[test]
fn setup_with_output_inside_the_extension_directory_of_php_is_a_usage_error() {
    let project = Project::new();
    let extension_dir = php_answer("echo ini_get('extension_dir');");
    let before = php_installation();
    let output = Path::new(&extension_dir).join("ptest.so");

    let out = project.setup(&[
        "--output",
        output.to_str().expect("UTF-8"),
        "--format",
        "jsonl",
    ]);

    let (kind, message) = error_of(&out);
    assert_eq!(kind, "usage", "{message}");
    assert_eq!(php_installation(), before);
}

#[test]
fn setup_with_output_at_an_ini_file_that_php_scans_is_a_usage_error_that_leaves_it_as_it_is() {
    let project = Project::new();
    let scan = project.tools.path().join("conf.d");
    fs::create_dir_all(&scan).expect("作れる");
    let ini = scan.join("zz-settings.ini");
    fs::write(&ini, "memory_limit = 256M\n").expect("書ける");
    let scan_dir = format!(":{}", scan.display());

    let out = project.setup_with(
        &[
            "--output",
            ini.to_str().expect("UTF-8"),
            "--format",
            "jsonl",
        ],
        project.path(),
        &[("PHP_INI_SCAN_DIR", scan_dir.as_str())],
    );

    assert_output_is_refused(&project, &out, &ini, b"memory_limit = 256M\n");
}

#[test]
fn setup_with_output_at_the_first_ini_file_of_a_php_with_a_startup_warning_is_a_usage_error() {
    let project = Project::new();
    let scan = project.tools.path().join("conf.d");
    fs::create_dir_all(&scan).expect("作れる");
    let ini = scan.join("aa-settings.ini");
    fs::write(&ini, "memory_limit = 256M\n").expect("書ける");
    fs::write(
        scan.join("zz-bad.ini"),
        "extension=/ptest-no-such-extension.so\n",
    )
    .expect("書ける");
    // 後ろの `:` は php の既定のディレクトリを後に読ませる。既定の設定を外すと、警告を最初の出力の後に出す
    // php(PHP 8.6 のイメージ。parallel の拡張を読み込む)でも、警告が出力より前に出て、この検査にならない
    let scan_dir = format!("{}:", scan.display());

    let out = project.setup_with(
        &[
            "--output",
            ini.to_str().expect("UTF-8"),
            "--format",
            "jsonl",
        ],
        project.path(),
        &[("PHP_INI_SCAN_DIR", scan_dir.as_str())],
    );

    assert_output_is_refused(&project, &out, &ini, b"memory_limit = 256M\n");
}

#[test]
fn setup_with_output_that_names_no_file_is_a_usage_error_that_writes_nothing() {
    let project = Project::new();
    fs::create_dir(project.root().join("existing")).expect("作れる");

    for output in ["", ".", "/", "existing", "existing/"] {
        let before = everything_in(&project);

        let out = project.setup(&["--output", output, "--format", "jsonl"]);

        let (kind, message) = error_of(&out);
        assert_eq!(kind, "usage", "{output:?}: {message}");
        assert!(!has_japanese(&message), "{message}");
        assert_eq!(everything_in(&project), before, "{output:?}");
    }
}

#[test]
fn setup_with_output_at_the_file_that_a_linked_ptest_toml_points_at_is_a_usage_error() {
    let project = Project::new();
    project.file("conf/real.toml", "timeout = 30\n");
    std::os::unix::fs::symlink("conf/real.toml", project.root().join("ptest.toml"))
        .expect("リンクを作れる");
    let destination = project.root().join("conf/real.toml");

    let out = project.setup(&["--output", "conf/real.toml", "--format", "jsonl"]);

    assert_output_is_refused(&project, &out, &destination, b"timeout = 30\n");
}

#[test]
fn setup_with_output_at_the_file_that_a_linked_scanned_ini_file_points_at_is_a_usage_error() {
    let project = Project::new();
    let available = project.tools.path().join("mods-available");
    let scan = project.tools.path().join("conf.d");
    fs::create_dir_all(&available).expect("作れる");
    fs::create_dir_all(&scan).expect("作れる");
    let ini = available.join("settings.ini");
    fs::write(&ini, "memory_limit = 256M\n").expect("書ける");
    std::os::unix::fs::symlink(&ini, scan.join("20-settings.ini")).expect("リンクを作れる");
    let scan_dir = format!(":{}", scan.display());

    let out = project.setup_with(
        &[
            "--output",
            ini.to_str().expect("UTF-8"),
            "--format",
            "jsonl",
        ],
        project.path(),
        &[("PHP_INI_SCAN_DIR", scan_dir.as_str())],
    );

    assert_output_is_refused(&project, &out, &ini, b"memory_limit = 256M\n");
}

#[test]
fn setup_with_output_at_a_link_in_the_middle_of_the_links_from_ptest_toml_is_a_usage_error() {
    let project = Project::new();
    project.file("conf/real.toml", "timeout = 30\n");
    std::os::unix::fs::symlink("real.toml", project.root().join("conf/mid.toml"))
        .expect("リンクを作れる");
    std::os::unix::fs::symlink("conf/mid.toml", project.root().join("ptest.toml"))
        .expect("リンクを作れる");
    let destination = project.root().join("ptest.toml");

    let out = project.setup(&["--output", "conf/mid.toml", "--format", "jsonl"]);

    assert_output_is_refused(&project, &out, &destination, b"timeout = 30\n");
    assert!(
        fs::symlink_metadata(project.root().join("conf/mid.toml"))
            .expect("ある")
            .is_symlink()
    );
}

#[test]
fn setup_with_output_at_a_hard_link_of_ptest_toml_is_a_usage_error() {
    let project = Project::new();
    project.file("ptest.toml", "timeout = 30\n");
    fs::hard_link(
        project.root().join("ptest.toml"),
        project.root().join("copy.toml"),
    )
    .expect("リンクを作れる");
    let destination = project.root().join("ptest.toml");

    let out = project.setup(&["--output", "copy.toml", "--format", "jsonl"]);

    assert_output_is_refused(&project, &out, &destination, b"timeout = 30\n");
}

#[test]
fn setup_with_output_at_a_link_in_the_middle_of_the_links_from_a_scanned_ini_file_is_a_usage_error()
{
    let project = Project::new();
    let available = project.tools.path().join("mods-available");
    let scan = project.tools.path().join("conf.d");
    fs::create_dir_all(&available).expect("作れる");
    fs::create_dir_all(&scan).expect("作れる");
    fs::write(available.join("real.ini"), "memory_limit = 256M\n").expect("書ける");
    let middle = available.join("mid.ini");
    std::os::unix::fs::symlink("real.ini", &middle).expect("リンクを作れる");
    std::os::unix::fs::symlink(&middle, scan.join("zz.ini")).expect("リンクを作れる");
    let scan_dir = format!(":{}", scan.display());

    let out = project.setup_with(
        &[
            "--output",
            middle.to_str().expect("UTF-8"),
            "--format",
            "jsonl",
        ],
        project.path(),
        &[("PHP_INI_SCAN_DIR", scan_dir.as_str())],
    );

    assert_output_is_refused(
        &project,
        &out,
        &scan.join("zz.ini"),
        b"memory_limit = 256M\n",
    );
    assert!(fs::symlink_metadata(&middle).expect("ある").is_symlink());
}

#[test]
fn setup_with_output_through_a_missing_directory_and_a_link_is_refused_where_it_would_write() {
    let project = Project::new();
    project.file("ptest.toml", "timeout = 30\n");
    let extension_dir = php_answer("echo ini_get('extension_dir');");
    let scan = project.tools.path().join("conf.d");
    fs::create_dir_all(&scan).expect("作れる");
    let ini = scan.join("zz-settings.ini");
    fs::write(&ini, "memory_limit = 256M\n").expect("書ける");
    let scan_dir = format!(":{}", scan.display());
    let link = |name: &str, to: &Path| {
        std::os::unix::fs::symlink(to, project.root().join(name)).expect("リンクを作れる");
    };
    link("root", project.root());
    link("extensions", Path::new(&extension_dir));
    link("scan", &scan);
    let installation = php_installation();

    for output in [
        "nope/../root/ptest.toml",
        "nope/deeper/../../root/ptest.toml",
        "nope/../extensions/ptest.so",
        "nope/../scan/zz-settings.ini",
    ] {
        let before = everything_in(&project);

        let out = project.setup_with(
            &["--output", output, "--format", "jsonl"],
            project.path(),
            &[("PHP_INI_SCAN_DIR", scan_dir.as_str())],
        );

        let (kind, message) = error_of(&out);
        assert_eq!(kind, "usage", "{output}: {message}");
        assert_eq!(everything_in(&project), before, "{output}");
        assert_eq!(
            fs::read(project.root().join("ptest.toml")).expect("読める"),
            b"timeout = 30\n",
            "{output}"
        );
        assert_eq!(
            fs::read(&ini).expect("読める"),
            b"memory_limit = 256M\n",
            "{output}"
        );
        assert_eq!(php_installation(), installation, "{output}");
    }
}
