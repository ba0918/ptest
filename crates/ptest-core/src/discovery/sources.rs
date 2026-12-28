//! 設定の `sources` の PHP ファイル。`sources_exclude` に当たるものは、`sources` に入っていないものとして除く。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::files::{SourceFile, WalkError, php_files, real_path};
use super::reads::Reads;
use crate::affected::watch;

/// 設定の `sources` と `sources_exclude`(書かれたまま)。
#[derive(Debug, Clone, Copy)]
pub struct SourceDirs<'a> {
    pub dirs: &'a [PathBuf],
    pub exclude: &'a [String],
}

/// `sources` の下で見つけたもの。
pub struct SourceTree {
    /// 除外していない `.php` ファイル。[`php_files`] の順。
    pub files: Vec<SourceFile>,
    /// 読めなかったディレクトリ(中の全てのファイルを除外したものを除く)。
    pub walk_errors: Vec<WalkError>,
    /// 除外した `.php` ファイル。
    excluded: Vec<SourceFile>,
    /// `sources_exclude` に当たる全てのファイル(`.php` でないものを含む)と、下の全てのファイルに当たる
    /// ディレクトリの、実体のパス。
    pub matched: HashSet<PathBuf>,
}

impl SourceTree {
    pub fn find(root: &Path, sources: SourceDirs<'_>) -> SourceTree {
        SourceTree::find_reading(root, sources, &mut Reads::default())
    }

    /// [`SourceTree::find`]。見つけたものを `reads` に残す。
    pub fn find_reading(root: &Path, sources: SourceDirs<'_>, reads: &mut Reads) -> SourceTree {
        let (files, mut walk_errors) = php_files(root, sources.dirs);
        let matched = watch::find(root, sources.dirs, sources.exclude).into_reals();
        reads.sources(root, &files, &walk_errors, &matched);
        if !matched.is_empty() {
            walk_errors.retain(|error| !matched.contains(&real_path(&root.join(&error.path))));
        }
        let (excluded, files) = files.into_iter().partition(|file| {
            // 読めない項目の `real` は、リンクを解決していない
            let unresolved = file.unreadable.is_some() && !matched.is_empty();
            matched.contains(&file.real)
                || (unresolved && matched.contains(&real_path(&file.absolute)))
        });
        SourceTree {
            files,
            walk_errors,
            excluded,
            matched,
        }
    }

    /// リンクを解決したパス `real` が、除外したファイルだけを指すか(除外したファイルか、中の `.php` のファイルと
    /// リンクの全てを除外したディレクトリ)。
    pub fn names_only_excluded(&self, real: &Path) -> bool {
        self.matched.contains(real)
            || (self.excluded.iter().any(|file| is_below(file, real))
                && !self.files.iter().any(|file| is_below(file, real)))
    }
}

/// `file` か、それを見つけたパスのどれかが、ディレクトリ `dir`(リンクを解決したパス)の下にあるか。
fn is_below(file: &SourceFile, dir: &Path) -> bool {
    file.real.starts_with(dir) || file.links.iter().any(|link| link.starts_with(dir))
}
