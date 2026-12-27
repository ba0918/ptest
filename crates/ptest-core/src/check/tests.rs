use super::*;
use crate::discovery::sources::SourceDirs;
use crate::discovery::{discover, discover_with_sources};
use crate::php_version::SyntaxVersion;
use crate::problem::{Location, ProblemKind};
use std::fs;
use std::path::Path;

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("tests")).unwrap();
        Project { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn file(self, relative: &str, text: &str) -> Self {
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        self
    }

    /// `relative` は、UTF-8 として正しくないバイトも書けるようにバイト列で受け取る。
    fn file_bytes(self, relative: &[u8], bytes: &[u8]) -> Self {
        use std::os::unix::ffi::OsStrExt;
        let relative = std::ffi::OsStr::from_bytes(relative);
        fs::write(self.root().join(relative), bytes).unwrap();
        self
    }

    fn check(&self, paths: &[&str], filter: Option<&str>) -> Result<Vec<String>, Vec<Problem>> {
        let dirs = [PathBuf::from("tests")];
        let discovery = discover(self.root(), &dirs, SyntaxVersion::Php85).unwrap();
        let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        let selection = Selection {
            paths: &paths,
            filter,
        };
        check(self.root(), &dirs, &discovery, &selection)
            .map(|tests| tests.into_iter().map(|t| t.id).collect())
    }

    fn problems(&self) -> Vec<Problem> {
        self.check(&[], None).unwrap_err()
    }

    /// `sources` を `source_dirs` にして、全てのテストを対象に判定する。
    fn check_with_sources(&self, source_dirs: &[&str]) -> Result<Vec<String>, Vec<Problem>> {
        let dirs = [PathBuf::from("tests")];
        let sources: Vec<PathBuf> = source_dirs.iter().map(PathBuf::from).collect();
        let discovery = discover_with_sources(
            self.root(),
            &dirs,
            SourceDirs {
                dirs: &sources,
                exclude: &[],
            },
            SyntaxVersion::Php85,
            std::num::NonZeroUsize::MIN,
        )
        .unwrap();
        let selection = Selection {
            paths: &[],
            filter: None,
        };
        check(self.root(), &dirs, &discovery, &selection)
            .map(|tests| tests.into_iter().map(|t| t.id).collect())
    }
}

fn at(file: &str, line: u32) -> Location {
    Location {
        file: PathBuf::from(file),
        line,
    }
}

fn kinds(problems: &[Problem]) -> Vec<ProblemKind> {
    problems.iter().map(|p| p.kind).collect()
}

const TEST_USE: &str =
    "<?php\nuse Ptest\\{BeforeEach, Cases, CasesFrom, Isolated, Skip, Test, Throws};\n";

mod attributes;
mod duplicates;
mod files;
mod lookalikes;
mod run;
mod selection;
