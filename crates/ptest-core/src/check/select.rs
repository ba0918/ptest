//! パスと `--filter` による絞り込み。

use std::fs;
use std::path::{Path, PathBuf};

use crate::discovery::files::{SourceFile, resolve};
use crate::problem::{Problem, ProblemKind, path_text};

/// 引数に指定したパス1つが指す範囲。
#[derive(Debug, Clone)]
pub struct Scope {
    /// `.` と `..` を取り除いた絶対パス。
    absolute: PathBuf,
    /// リンクを解決した実体のパス。
    real: PathBuf,
}

impl Scope {
    /// ファイルがこの範囲の中にあるか。実体が同じなので省いたパスのどれかが中にあれば、中にあるとする。
    pub fn contains(&self, file: &SourceFile) -> bool {
        file.real.starts_with(&self.real)
            || std::iter::once(&file.absolute)
                .chain(&file.aliases)
                .any(|path| path.starts_with(&self.absolute))
    }
}

/// 引数のパスを、テストのディレクトリの中の範囲にする。存在しないパスと外のパスは絞り込みの誤り。
pub fn scopes(root: &Path, test_dirs: &[PathBuf], paths: &[PathBuf]) -> (Vec<Scope>, Vec<Problem>) {
    let root = resolve(root);
    let dirs: Vec<Scope> = test_dirs
        .iter()
        .map(|dir| scope_of(&resolve(&root.join(dir))))
        .collect();
    let mut scopes = Vec::new();
    let mut problems = Vec::new();
    for path in paths {
        let absolute = resolve(&root.join(path));
        if fs::metadata(&absolute).is_err() {
            problems.push(Problem::new(
                ProblemKind::Filter,
                format!(
                    "Path {} does not exist. Specify a file or directory under a test directory.",
                    path_text(path)
                ),
                Vec::new(),
            ));
            continue;
        }
        let scope = scope_of(&absolute);
        let inside = dirs.iter().any(|dir| {
            scope.absolute.starts_with(&dir.absolute) || scope.real.starts_with(&dir.real)
        });
        if inside {
            scopes.push(scope);
        } else {
            let names: Vec<String> = test_dirs.iter().map(|d| path_text(d)).collect();
            problems.push(Problem::new(
                ProblemKind::Filter,
                format!(
                    "Path {} is outside the test directories ({}). Specify a file or directory under a test directory.",
                    path_text(path),
                    names.join(", ")
                ),
                Vec::new(),
            ));
        }
    }
    (scopes, problems)
}

fn scope_of(absolute: &Path) -> Scope {
    Scope {
        real: fs::canonicalize(absolute).unwrap_or_else(|_| absolute.to_path_buf()),
        absolute: absolute.to_path_buf(),
    }
}
