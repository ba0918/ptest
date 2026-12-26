//! 設定の `sources` の PHP ファイル。`sources_exclude` に当たるものは、`sources` に入っていないものとして除く。

use std::fs;
use std::path::{Path, PathBuf};

use super::files::{SourceFile, WalkError, php_files, resolve};
use crate::affected::watch::Pattern;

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
    /// 除外した `.php` ファイルの、実体のパス。
    excluded: Vec<PathBuf>,
    exclude: Exclude,
}

impl SourceTree {
    pub fn find(root: &Path, sources: SourceDirs<'_>) -> SourceTree {
        let (files, mut walk_errors) = php_files(root, sources.dirs);
        let exclude = Exclude::new(root, sources.exclude);
        walk_errors.retain(|error| {
            let dir = resolve(&root.join(&error.path));
            !exclude.dir(&dir) && !fs::canonicalize(&dir).is_ok_and(|real| exclude.dir(&real))
        });
        let (excluded, files): (Vec<SourceFile>, _) =
            files.into_iter().partition(|file| exclude.file(file));
        SourceTree {
            files,
            walk_errors,
            excluded: excluded.into_iter().map(|file| file.real).collect(),
            exclude,
        }
    }

    /// リンクを解決したパス `real` が、除外したファイルだけを指すか(除外したファイルか、`.php` ファイルの全てを
    /// 除外したディレクトリ)。
    pub fn names_only_excluded(&self, real: &Path) -> bool {
        // ワイルドカードがディレクトリの名前に当たっても、その下のファイルに当たるとは限らない
        if self.exclude.dir(real) || (!real.is_dir() && self.exclude.real(real)) {
            return true;
        }
        // ファイルのパスは、そのファイル自身とだけ前方一致する
        self.excluded.iter().any(|file| file.starts_with(real))
            && !self.files.iter().any(|file| file.real.starts_with(real))
    }
}

/// `sources_exclude` のパス。
struct Exclude {
    /// 書いたままの形と、リンクを解決した形。
    written: Vec<Pattern>,
    real: Vec<Pattern>,
}

/// リンクを解決した `path`。リンク切れや循環するリンクで解決できなければ、途中のディレクトリのリンクだけを解決する
/// (そのリンクは読めない項目として見つかり、同じ形のパスを持つ)。
fn real_path(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok().or_else(|| {
        let dir = fs::canonicalize(path.parent()?).ok()?;
        Some(dir.join(path.file_name()?))
    })
}

impl Exclude {
    fn new(root: &Path, patterns: &[String]) -> Exclude {
        let root = resolve(root);
        let written: Vec<Pattern> = patterns.iter().map(|p| Pattern::new(&root, p)).collect();
        let real = written
            .iter()
            .filter_map(|p| Some(p.with_top(real_path(&p.top)?)))
            .collect();
        Exclude { written, real }
    }

    /// 同じ実体のどのパスに当たっても、そのファイルに当たるものとする(`affected_watch` がリンクの先の内容を
    /// 見張るのと同じ)。
    fn file(&self, file: &SourceFile) -> bool {
        std::iter::once(&file.absolute)
            .chain(&file.aliases)
            .any(|path| self.written.iter().any(|p| p.matches(path)))
            || std::iter::once(&file.real)
                .chain(&file.links)
                .any(|path| self.real(path))
    }

    fn real(&self, real: &Path) -> bool {
        self.real.iter().any(|p| p.matches(real))
    }

    /// `dir` の下の全てのファイルに、名前によらず当たるか。
    fn dir(&self, dir: &Path) -> bool {
        self.written.iter().chain(&self.real).any(|p| p.covers(dir))
    }
}
