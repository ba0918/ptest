//! テストの発見: テストのディレクトリの PHP ファイルを解析し、テストと、検査に必要な情報を集める。

pub mod attribute;
pub mod collect;
pub mod files;
pub mod source;

use std::fs;
use std::path::{Path, PathBuf};

use crate::php_version::SyntaxVersion;
use attribute::AttrKind;
use collect::{Facts, SyntaxError, Target, TestInfo};
use files::{SourceFile, WalkError};

/// ファイルの中身を解析した結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileContent {
    Parsed(Facts),
    Syntax(SyntaxError),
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
            FileContent::Syntax(_) | FileContent::Unreadable(_) => false,
        }
    }

    /// ファイルのテスト。書いた順。
    pub fn tests(&self) -> Vec<TestInfo> {
        match &self.content {
            FileContent::Parsed(facts) => collect::tests_in(facts),
            FileContent::Syntax(_) | FileContent::Unreadable(_) => Vec::new(),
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
}

/// `root` の `test_dirs` 以下の PHP ファイルを全て解析する。
pub fn discover(root: &Path, test_dirs: &[PathBuf], syntax: SyntaxVersion) -> Discovery {
    let (sources, walk_errors) = files::php_files(root, test_dirs);
    let files = sources
        .into_iter()
        .map(|file| {
            let content = match &file.unreadable {
                Some(reason) => FileContent::Unreadable(reason.clone()),
                None => match fs::read(&file.absolute) {
                    Ok(bytes) => match collect::collect_bytes(&bytes, syntax) {
                        Ok(facts) => FileContent::Parsed(facts),
                        Err(error) => FileContent::Syntax(error),
                    },
                    Err(error) => FileContent::Unreadable(error.to_string()),
                },
            };
            DiscoveredFile { file, content }
        })
        .collect();
    Discovery { files, walk_errors }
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
        discover(root, &[PathBuf::from("tests")], SyntaxVersion::Php85).files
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
    fn file_whose_name_has_bytes_that_are_not_utf8_is_kept_with_a_syntax_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("tests")).unwrap();
        fs::write(
            dir.path().join("tests/latin1.php"),
            b"<?php\nuse Ptest\\Test;\n#[Test] function caf\xE9(): void {}\n",
        )
        .unwrap();

        let files = discover_tests(dir.path());

        assert!(
            matches!(files[0].content, FileContent::Syntax(ref e) if e.line == 3),
            "{:?}",
            files[0].content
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
