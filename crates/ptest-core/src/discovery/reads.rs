//! 計画が読んだもの。計画と同じときに見たはずのものと、後で比べるのに使う。

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::files::{SourceFile, WalkError, resolve};
use crate::unchanged::{Look, Paths};

/// 計画が読んだもの。計画がエラーで終わっても、そこまでのものが残る。既定では何も残さない。
#[derive(Default)]
pub struct Reads(Option<Kept>);

#[derive(Default)]
struct Kept {
    /// `tests` で見つけたもの。
    tests: Paths,
    /// `sources` を探すたびの、見つけたものと、`sources_exclude` に当たったものの実体のパス。
    sources: Vec<(Paths, Paths)>,
    /// 読んだファイルの、読んだときの状態([`Look::of_entry`])。
    files: Vec<u64>,
    /// ルートの `.ptest/`。
    skipped: PathBuf,
}

impl Reads {
    /// 読んだものを残す。
    pub fn kept() -> Reads {
        Reads(Some(Kept::default()))
    }

    /// `tests` と `sources` の下に `found`([`Paths`] は [`super::files::is_php`] のファイルと、読めないディレクトリ。
    /// ルートの `.ptest/` の下を除く)があり、`excluded` を除外した計画か。
    pub fn found(&self, found: Paths, excluded: Paths) -> bool {
        self.0.as_ref().is_some_and(|kept| {
            (kept.sources.iter())
                .all(|(sources, matched)| kept.tests.and(*sources) == found && *matched == excluded)
        })
    }

    /// 読んだファイルが、どれも読んだときの状態で `entries`([`Look::of_entry`])の中にあるか。
    pub fn all_in(&self, entries: &HashSet<u64>) -> bool {
        (self.0.as_ref()).is_some_and(|kept| kept.files.iter().all(|file| entries.contains(file)))
    }

    /// `path` を読む。
    pub(crate) fn read(&mut self, path: &Path) -> io::Result<Vec<u8>> {
        let Some(kept) = &mut self.0 else {
            return fs::read(path);
        };
        // 開いたファイルの状態を見るので、パスの指すものが途中で替わっても、読んだものの状態になる
        let read = File::open(path).and_then(|mut file| {
            let looked = SystemTime::now();
            let metadata = file.metadata()?;
            let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
            file.read_to_end(&mut bytes)?;
            Ok((Look::of(Some(&metadata), looked), bytes))
        });
        let look = match &read {
            Ok((look, _)) => *look,
            Err(_) => Look::at(path),
        };
        kept.saw(path, look);
        read.map(|(_, bytes)| bytes)
    }

    /// `tests` を探した。
    pub(crate) fn tests(&mut self, root: &Path, files: &[SourceFile], errors: &[WalkError]) {
        if let Some(kept) = &mut self.0 {
            kept.tests = kept.paths(root, files, errors);
        }
    }

    /// `sources` を探した。
    pub(crate) fn sources(
        &mut self,
        root: &Path,
        files: &[SourceFile],
        errors: &[WalkError],
        excluded: &HashSet<PathBuf>,
    ) {
        if let Some(kept) = &mut self.0 {
            let found = kept.paths(root, files, errors);
            kept.sources.push((found, excluded.iter().collect()));
        }
    }
}

impl Kept {
    fn paths(&mut self, root: &Path, files: &[SourceFile], errors: &[WalkError]) -> Paths {
        let root = resolve(root);
        self.skipped = root.join(".ptest");
        // 読めないと分かったものは、読まない
        for file in files.iter().filter(|file| file.unreadable.is_some()) {
            self.saw(&file.absolute, Look::at(&file.absolute));
        }
        let unread: Vec<PathBuf> = errors.iter().map(|error| root.join(&error.path)).collect();
        (files.iter())
            .flat_map(|file| std::iter::once(&file.absolute).chain(&file.aliases))
            .chain(&unread)
            .filter(|path| !path.starts_with(&self.skipped))
            .collect()
    }

    fn saw(&mut self, path: &Path, look: Look) {
        if !path.starts_with(&self.skipped) {
            let (place, name) = Paths::split(path);
            self.files.push(look.of_entry(place, name));
        }
    }
}
