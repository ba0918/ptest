//! テストの発見: テストのディレクトリの PHP ファイルを解析し、テストと、検査に必要な情報を集める。

pub mod attribute;
pub mod collect;
pub mod files;
pub mod reads;
pub mod sources;

use std::collections::HashSet;
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use crate::php_version::SyntaxVersion;
use crate::problem::{Problem, ProblemKind};
use attribute::AttrKind;
use collect::{Facts, SyntaxError, Target, TestInfo};
use files::{SourceFile, WalkError};
use reads::Reads;
use sources::{SourceDirs, SourceTree};

/// ファイルの中身を解析した結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileContent {
    Parsed(Facts),
    Syntax(SyntaxError),
    /// 中身が UTF-8 として正しくない。`line` は最初の正しくないバイトの行。
    NotUtf8 {
        line: u32,
    },
    /// テストのディレクトリからのパスが UTF-8 として正しくない。中身は読まない。
    PathNotUtf8,
    /// ファイルを読めなかった。
    Unreadable(String),
}

/// 見つけた PHP ファイル1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredFile {
    pub file: SourceFile,
    pub content: FileContent,
}

impl DiscoveredFile {
    /// `#[Test]` の付いた関数を1つ以上含むか。
    pub fn is_test_file(&self) -> bool {
        match &self.content {
            FileContent::Parsed(facts) => facts
                .attributes
                .iter()
                .any(|a| a.kind == AttrKind::Test && matches!(a.target, Target::Function(_))),
            FileContent::Syntax(_)
            | FileContent::NotUtf8 { .. }
            | FileContent::PathNotUtf8
            | FileContent::Unreadable(_) => false,
        }
    }

    /// ファイルのテスト。書いた順。
    pub fn tests(&self) -> Vec<TestInfo> {
        match &self.content {
            FileContent::Parsed(facts) => collect::tests_in(facts),
            FileContent::Syntax(_)
            | FileContent::NotUtf8 { .. }
            | FileContent::PathNotUtf8
            | FileContent::Unreadable(_) => Vec::new(),
        }
    }
}

/// テストのディレクトリで見つけたもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    /// パスのバイト列の昇順。
    pub files: Vec<DiscoveredFile>,
    /// 読めなかったディレクトリ。
    pub walk_errors: Vec<WalkError>,
    /// 設定の `sources` 以下の、解析できた PHP ファイル。`sources_exclude` に当たるファイル、テストのディレクトリに
    /// あるファイルと、ルートの `vendor/` と `.ptest/` 以下は除く。宣言の名前を調べるのに使う。解析できない
    /// ファイルと読めないディレクトリは、ここでは誤りにせず除く(`--coverage` と `ptest mutate` では、
    /// 計装の計画が誤りにする)。パスのバイト列の昇順。
    pub source_files: Vec<DiscoveredFile>,
}

/// 解析に使うスレッドのスタックの大きさ。解析と収集は入れ子の深さだけ再帰し、スタックが尽きると
/// プロセスが落ちる。解析器が入れ子の上限で止めるときに使うスタックは、デバッグビルドで 16 MiB 未満
/// だった。それに余裕を持たせる。確保は使った分だけなので、浅いファイルでは小さく済む。
pub(crate) const PARSE_STACK_BYTES: usize = 64 * 1024 * 1024;

/// アドレス空間の上限(`ulimit -v`)が小さくて [`PARSE_STACK_BYTES`] のスタックが収まりそうにないときの大きさ。
/// 入れ子の上限まで再帰しても足りる(括弧、配列、呼び出し、クロージャなどを深く重ねて測ると、リリースビルドは
/// 3 MiB、デバッグビルドは 12 MiB で足りた)。
///
/// glibc は、終わったスレッドのスタックを、合わせて 40 MiB まで OS に返さずに取っておく。40 MiB 以下にすると、解析が
/// 終わった後も、テストの実行の間、アドレス空間を使い続けるので、glibc では、それをわずかに超える 41 MiB にする。
/// musl は取っておかないので、より小さい上限で動くように 32 MiB にする。
const SMALL_PARSE_STACK_BYTES: usize = if cfg!(target_env = "gnu") { 41 } else { 32 } * 1024 * 1024;

/// これから作る、解析に使うスレッドのスタックの大きさ。スタックがアドレス空間の上限の残りをほとんど使うと、
/// スレッドを作れなかったり、作れてもその後にメモリを確保できず本体が止まったり(abort)するので、上限が
/// 小さければ減らす。
pub(crate) fn parse_stack_bytes() -> usize {
    if crate::parallel::one_thread_fits(PARSE_STACK_BYTES as u64) {
        PARSE_STACK_BYTES
    } else {
        SMALL_PARSE_STACK_BYTES
    }
}

/// `root` の `test_dirs` 以下の PHP ファイルを全て解析する。解析用のスレッドを作れなければ、本体が
/// 続けられない問題を返す。
pub fn discover(
    root: &Path,
    test_dirs: &[PathBuf],
    syntax: SyntaxVersion,
) -> Result<Discovery, Problem> {
    discover_reading(root, test_dirs, syntax, &mut Reads::default())
}

fn discover_reading(
    root: &Path,
    test_dirs: &[PathBuf],
    syntax: SyntaxVersion,
    reads: &mut Reads,
) -> Result<Discovery, Problem> {
    let (sources, walk_errors) = files::php_files(root, test_dirs);
    reads.tests(root, &sources, &walk_errors);
    let files = std::thread::scope(|scope| {
        let parsing = std::thread::Builder::new()
            .stack_size(parse_stack_bytes())
            .spawn_scoped(scope, || parse_all(sources, syntax, reads))
            .map_err(|error| thread_problem(&error))?;
        Ok(parsing
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })?;
    Ok(Discovery {
        files,
        walk_errors,
        source_files: Vec::new(),
    })
}

/// [`discover`] に加えて、`sources` の PHP ファイルも解析して [`Discovery::source_files`] に入れる。`sources` の
/// ディレクトリが無くても誤りにしない。
/// `sources` の解析は、`threads` 個までのスレッドで分け合う。
pub fn discover_with_sources(
    root: &Path,
    test_dirs: &[PathBuf],
    sources: SourceDirs<'_>,
    syntax: SyntaxVersion,
    threads: NonZeroUsize,
) -> Result<Discovery, Problem> {
    let reads = &mut Reads::default();
    discover_with_sources_reading(root, test_dirs, sources, syntax, threads, reads)
}

/// [`discover_with_sources`]。読んだものを `reads` に残す。
pub fn discover_with_sources_reading(
    root: &Path,
    test_dirs: &[PathBuf],
    sources: SourceDirs<'_>,
    syntax: SyntaxVersion,
    threads: NonZeroUsize,
    reads: &mut Reads,
) -> Result<Discovery, Problem> {
    let mut discovery = discover_reading(root, test_dirs, syntax, reads)?;
    let in_tests: HashSet<&Path> = discovery
        .files
        .iter()
        .map(|file| file.file.real.as_path())
        .collect();
    let resolved = files::resolve(root);
    let real = fs::canonicalize(root).unwrap_or_else(|_| resolved.clone());
    let excluded_dirs: Vec<PathBuf> = ["vendor", ".ptest"]
        .iter()
        .flat_map(|dir| [resolved.join(dir), real.join(dir)])
        .collect();
    let sources: Vec<SourceFile> = SourceTree::find_reading(root, sources, reads)
        .files
        .into_iter()
        .filter(|file| {
            !in_tests.contains(file.real.as_path())
                && !excluded_dirs
                    .iter()
                    .any(|dir| file.absolute.starts_with(dir) || file.real.starts_with(dir))
        })
        .collect();
    // 読むのはこのスレッドで順に行い、解析だけを分け合う(計装と同じ理由。`coverage::plan` を参照)
    let contents: Vec<Option<Vec<u8>>> = sources
        .iter()
        .map(|file| {
            (file.utf8_path && file.unreadable.is_none())
                .then(|| reads.read(&file.absolute).ok())
                .flatten()
        })
        .collect();
    let parsed = crate::coverage::on_threads(threads, contents.len(), |_, index| {
        // 計装と同じく、UTF-8 でないファイルも解析する(宣言の名前は ASCII のことがほとんどなので)
        contents[index].as_deref().map(|bytes| {
            match collect::collect(&crate::instrument::parsable(bytes), syntax) {
                Ok(facts) => FileContent::Parsed(facts),
                Err(error) => FileContent::Syntax(error),
            }
        })
    })
    .map_err(|error| thread_problem(&error))?;
    let parsed = sources
        .into_iter()
        .zip(parsed)
        .filter_map(|(file, content)| content.map(|content| DiscoveredFile { file, content }));
    discovery.source_files = parsed
        .into_iter()
        .filter(|file| matches!(file.content, FileContent::Parsed(_)))
        .collect();
    Ok(discovery)
}

/// 解析用のスレッドを作れなかったときの問題。現在のスレッドで解析すると、深い入れ子でスタックが
/// 尽きてプロセスが落ちるので、代わりに解析することはしない。
fn thread_problem(error: &std::io::Error) -> Problem {
    Problem::new(
        ProblemKind::Internal,
        format!(
            "Cannot create a parser thread ({error}). Check memory and process limits (e.g. ulimit)."
        ),
        Vec::new(),
    )
}

fn parse_all(
    sources: Vec<SourceFile>,
    syntax: SyntaxVersion,
    reads: &mut Reads,
) -> Vec<DiscoveredFile> {
    sources
        .into_iter()
        .map(|file| {
            let content = if !file.utf8_path {
                FileContent::PathNotUtf8
            } else if let Some(reason) = &file.unreadable {
                FileContent::Unreadable(reason.clone())
            } else {
                match reads.read(&file.absolute) {
                    Ok(bytes) => content_of(&bytes, syntax),
                    Err(error) => FileContent::Unreadable(error.to_string()),
                }
            };
            DiscoveredFile { file, content }
        })
        .collect()
}

/// ファイルの中身を解析する。UTF-8 として正しくなければ解析しない。
fn content_of(bytes: &[u8], syntax: SyntaxVersion) -> FileContent {
    match std::str::from_utf8(bytes) {
        Ok(source) => match collect::collect(source, syntax) {
            Ok(facts) => FileContent::Parsed(facts),
            Err(error) => FileContent::Syntax(error),
        },
        Err(error) => {
            // 解析器の行と同じく、改行(LF)で行を数える
            let newlines = bytes[..error.valid_up_to()]
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            FileContent::NotUtf8 {
                line: u32::try_from(newlines + 1).unwrap_or(u32::MAX),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, relative: &str, text: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn discover_tests(root: &Path) -> Vec<DiscoveredFile> {
        discover(root, &[PathBuf::from("tests")], SyntaxVersion::Php85)
            .unwrap()
            .files
    }

    #[test]
    fn source_nested_too_deeply_does_not_overflow_the_smaller_stack_used_under_a_small_limit() {
        let depth = 100_000;
        let nested = [
            format!("{}1{}", "(".repeat(depth), ")".repeat(depth)),
            format!("$a{}", "->m()".repeat(depth)),
            format!("1{}", " + 1".repeat(depth)),
        ];
        for expression in nested {
            let source = format!("<?php\nfunction f($a) {{\n    return {expression};\n}}\n");

            let result = std::thread::Builder::new()
                .stack_size(SMALL_PARSE_STACK_BYTES)
                .spawn(move || collect::collect(&source, SyntaxVersion::Php85).map(|_| ()))
                .unwrap()
                .join()
                .unwrap();

            if let Err(error) = result {
                assert_eq!(error.cause, collect::SyntaxCause::TooDeep);
            }
        }
    }

    #[test]
    fn file_without_test_functions_is_not_a_test_file_but_is_still_collected() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "tests/helpers.php",
            "<?php\nfunction helper(): void {}\n",
        );
        write(
            dir.path(),
            "tests/cart.php",
            "<?php\nuse Ptest\\Test;\n#[Test] function t(): void {}\n",
        );

        let files = discover_tests(dir.path());

        let summary: Vec<_> = files
            .iter()
            .map(|f| (f.file.path.to_string_lossy().into_owned(), f.is_test_file()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("tests/cart.php".to_owned(), true),
                ("tests/helpers.php".to_owned(), false),
            ]
        );
        let FileContent::Parsed(helpers) = &files[1].content else {
            panic!("{:?}", files[1].content);
        };
        assert_eq!(helpers.functions[0].qualified_name, "helper");
    }

    #[test]
    fn before_each_of_another_file_does_not_apply() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "tests/a.php",
            "<?php\nuse Ptest\\{BeforeEach, Test};\n#[BeforeEach] function setup_a(): void {}\n#[Test] function in_a(): void {}\n",
        );
        write(
            dir.path(),
            "tests/b.php",
            "<?php\nuse Ptest\\Test;\n#[Test] function in_b(): void {}\n",
        );

        let files = discover_tests(dir.path());

        let tests: Vec<_> = files.iter().flat_map(DiscoveredFile::tests).collect();
        assert_eq!(tests[0].before_each, vec!["setup_a"]);
        assert!(tests[1].before_each.is_empty(), "{:?}", tests[1]);
    }

    #[test]
    fn file_whose_content_is_not_utf8_is_not_parsed_and_gives_the_line_of_the_first_invalid_byte() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("tests")).unwrap();
        fs::write(
            dir.path().join("tests/latin1.php"),
            b"<?php\nuse Ptest\\Test;\n// caf\xE9\n#[Test] function t(): void { echo '\xE8'; }\n",
        )
        .unwrap();

        let files = discover_tests(dir.path());

        assert_eq!(files[0].content, FileContent::NotUtf8 { line: 3 });
    }

    #[test]
    fn php_file_whose_path_is_not_utf8_is_not_read_and_other_files_are_ignored() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let tests = dir.path().join("tests");
        let named = |bytes: &[u8]| tests.join(OsStr::from_bytes(bytes));
        fs::create_dir_all(named(b"d\xE9")).unwrap();
        fs::write(named(b"caf\xE9.php"), "<?php\n").unwrap();
        fs::write(named(b"d\xE9/a.php"), "<?php\n").unwrap();
        fs::write(named(b"n\xE9.txt"), "").unwrap();
        std::os::unix::fs::symlink(tests.join("missing.php"), named(b"l\xE9.php")).unwrap();
        fs::write(tests.join("b.php"), "<?php\n").unwrap();
        // 同じ実体へのリンクは、パスの順で前にあっても後にあっても報告し、正しいパスのファイルも残す
        std::os::unix::fs::symlink(tests.join("b.php"), named(b"A\xE9.php")).unwrap();
        std::os::unix::fs::symlink(tests.join("b.php"), named(b"z\xE9.php")).unwrap();

        let files = discover_tests(dir.path());

        let found: Vec<_> = files
            .iter()
            .map(|f| {
                let path = f.file.path.as_os_str().as_encoded_bytes();
                (path, f.content == FileContent::PathNotUtf8)
            })
            .collect();
        assert_eq!(
            found,
            vec![
                (&b"tests/A\xE9.php"[..], true),
                (&b"tests/b.php"[..], false),
                (&b"tests/caf\xE9.php"[..], true),
                (&b"tests/d\xE9/a.php"[..], true),
                (&b"tests/l\xE9.php"[..], true),
                (&b"tests/z\xE9.php"[..], true),
            ]
        );
    }

    #[test]
    fn file_with_a_syntax_error_is_kept_with_the_error() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "tests/broken.php", "<?php\n$a = ;\necho 1;\n");

        let files = discover_tests(dir.path());

        assert!(
            matches!(files[0].content, FileContent::Syntax(ref e) if e.line == 2),
            "{:?}",
            files[0].content
        );
    }
}
