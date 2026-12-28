//! テストのディレクトリから、解析する PHP ファイルを探す。

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// 解析する PHP ファイル1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    /// 出力に使うパス。プロジェクトのルートからの相対パス、外にあれば絶対パス。
    pub path: PathBuf,
    /// `.` と `..` を取り除いた絶対パス(`..` の前でないリンクは解決しない)。
    pub absolute: PathBuf,
    /// リンクを解決した実体のパス。同じファイルかどうかの判定に使う。
    pub real: PathBuf,
    /// 探す途中で、読める通常のファイルではないと分かった理由(リンク切れ、リンクの循環など)。
    pub unreadable: Option<String>,
    /// テストのディレクトリからのパス(ファイル名と途中のディレクトリ名)が UTF-8 として正しいか。
    pub utf8_path: bool,
    /// 実体が同じなので1回だけ扱うために省いた、ほかのパス(`absolute` と同じ形)。
    pub aliases: Vec<PathBuf>,
    /// このファイルを指す、見つけたリンク(`aliases` のリンクを含む)。[`entry_path`] の形。
    pub links: Vec<PathBuf>,
}

/// 探すファイルの名前か。
pub fn is_php(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "php")
}

/// 探す途中で読めなかったディレクトリ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkError {
    /// 出力に使うパス。
    pub path: PathBuf,
    pub message: String,
}

/// `dirs`(`root` からの相対パス)以下の、拡張子が `.php` のファイルを、パスのバイト列の昇順に返す。
/// ディレクトリへのシンボリックリンクはたどらない。実体が同じファイルは1回だけ返し、省いたパスは
/// `aliases` に入れる(パスが UTF-8 として正しくない項目は除く)。
/// 拡張子が `.php` でリンクの先が通常のファイルでないもの(ディレクトリを除く)と、種類を取得できない
/// 項目も、`unreadable` に理由を入れて返す。`dirs` より下のパスが UTF-8 として正しくないファイルも、
/// `utf8_path` を偽にして返す。
pub fn php_files(root: &Path, dirs: &[PathBuf]) -> (Vec<SourceFile>, Vec<WalkError>) {
    let root = resolve(root);
    let mut found = Vec::new();
    let mut errors = Vec::new();
    for dir in dirs {
        let top = top(&root, dir);
        let start = found.len();
        let real_top = fs::canonicalize(&top).ok();
        walk(&root, &top, real_top.as_deref(), &mut found, &mut errors);
        for file in &mut found[start..] {
            file.utf8_path = file
                .absolute
                .strip_prefix(&top)
                .is_ok_and(|below| below.to_str().is_some());
        }
    }
    found.sort_by(|a: &SourceFile, b: &SourceFile| {
        a.path
            .as_os_str()
            .as_encoded_bytes()
            .cmp(b.path.as_os_str().as_encoded_bytes())
    });
    // パスの正しくない項目は、実体が同じでも項目ごとに報告する。そのために、正しいパスの項目とは別に数える
    let mut kept: Vec<SourceFile> = Vec::new();
    let mut seen: HashMap<(bool, PathBuf), usize> = HashMap::new();
    for file in found {
        let key = if file.utf8_path {
            &file.real
        } else {
            &file.absolute
        };
        match seen.entry((file.utf8_path, key.clone())) {
            Entry::Occupied(first) => {
                let first = &mut kept[*first.get()];
                first.aliases.push(file.absolute);
                first.links.extend(file.links);
            }
            Entry::Vacant(slot) => {
                slot.insert(kept.len());
                kept.push(file);
            }
        }
    }
    (kept, errors)
}

/// 設定に書いた `dir` の、探し始めるパス。`root` は [`resolve`] したもの。
pub fn top(root: &Path, dir: &Path) -> PathBuf {
    resolve(&root.join(dir))
}

/// `dir` 以下を探す。`real_dir` は `dir` のリンクを解決した実体のパス(分からなければ `None`)。
fn walk(
    root: &Path,
    dir: &Path,
    real_dir: Option<&Path>,
    found: &mut Vec<SourceFile>,
    errors: &mut Vec<WalkError>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            errors.push(WalkError {
                path: display_path(root, dir),
                message: error.to_string(),
            });
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                errors.push(WalkError {
                    path: display_path(root, dir),
                    message: error.to_string(),
                });
                continue;
            }
        };
        let path = entry.path();
        // 項目そのもののパス。リンクでない項目では、実体のパス(ファイルごとにリンクを解決し直すと、
        // 深いディレクトリの多いプロジェクトで時間がかかった)
        let real = real_dir.map(|real| real.join(entry.file_name()));
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                found.push(unreadable(root, path, real, error.to_string()));
                continue;
            }
        };
        if file_type.is_dir() {
            walk(root, &path, real.as_deref(), found, errors);
        } else if is_php(&path) {
            let link = match real {
                Some(real) if file_type.is_file() => {
                    found.push(SourceFile {
                        path: display_path(root, &path),
                        real,
                        absolute: path,
                        unreadable: None,
                        utf8_path: true,
                        aliases: Vec::new(),
                        links: Vec::new(),
                    });
                    continue;
                }
                link => link,
            };
            // リンクをたどった先で判定する。通常のファイルでないものは、読むと止まりうるので開かない
            match fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() => found.push(SourceFile {
                    path: display_path(root, &path),
                    real: fs::canonicalize(&path).unwrap_or_else(|_| path.clone()),
                    absolute: path,
                    unreadable: None,
                    utf8_path: true,
                    aliases: Vec::new(),
                    links: link.into_iter().collect(),
                }),
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => {
                    let reason = "not a regular file".to_owned();
                    found.push(unreadable(root, path, link, reason));
                }
                Err(error) => found.push(unreadable(root, path, link, error.to_string())),
            }
        }
    }
}

/// `link` は、項目そのもののパス([`entry_path`] の形)。
fn unreadable(root: &Path, path: PathBuf, link: Option<PathBuf>, reason: String) -> SourceFile {
    SourceFile {
        path: display_path(root, &path),
        real: path.clone(),
        absolute: path,
        unreadable: Some(reason),
        utf8_path: true,
        aliases: Vec::new(),
        links: link.into_iter().collect(),
    }
}

/// `path` が指す実体のパス。リンク切れや循環するリンクで解決できなければ [`entry_path`]。
pub fn real_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| entry_path(path))
}

/// `path` の項目そのもの(リンクなら、リンクの先でなくリンク)のパス。途中のディレクトリのリンクだけを解決する。
pub fn entry_path(path: &Path) -> PathBuf {
    match (path.parent().map(fs::canonicalize), path.file_name()) {
        (Some(Ok(dir)), Some(name)) => dir.join(name),
        _ => path.to_path_buf(),
    }
}

/// 出力に使う形のパス。`root` の中なら相対パス、外なら絶対パス。
pub fn display_path(root: &Path, absolute: &Path) -> PathBuf {
    absolute
        .strip_prefix(root)
        .map_or_else(|_| absolute.to_path_buf(), Path::to_path_buf)
}

/// `.` と `..` を、OS と同じ規則で取り除く。`..` は、それまでの部分のリンクを解決した先の親を指す。
/// 書いたままの形で親に移っても同じ場所なら、書いたままの形を使う(出力のパスを、書いたとおりの
/// 相対パスに保つため)。それまでの部分がディレクトリとして存在しなければ、OS と同じく存在しない
/// パスになるよう `..` を残す。`..` の前でないリンクは解決しない。
pub fn resolve(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match fs::canonicalize(&resolved) {
                Ok(real) if real.is_dir() => {
                    let real_parent = real
                        .parent()
                        .map_or_else(|| real.clone(), Path::to_path_buf);
                    let mut written = resolved.clone();
                    written.pop();
                    let same = fs::canonicalize(&written).is_ok_and(|w| w == real_parent);
                    resolved = if same { written } else { real_parent };
                }
                Ok(_) | Err(_) => resolved.push(component),
            },
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                resolved.push(component);
            }
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, relative: &str, text: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn found(root: &Path) -> Vec<String> {
        let (files, errors) = php_files(root, &[PathBuf::from("tests")]);
        assert!(errors.is_empty(), "{errors:?}");
        files
            .into_iter()
            .map(|f| f.path.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn php_files_of_any_name_are_found_and_other_extensions_ignored() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "tests/deep/any_name.php", "<?php\n");
        write(dir.path(), "tests/notes.txt", "");
        write(dir.path(), "tests/config.php.dist", "");
        write(dir.path(), "tests/php", "");

        assert_eq!(found(dir.path()), vec!["tests/deep/any_name.php"]);
    }

    #[test]
    fn files_are_ordered_by_the_bytes_of_their_paths() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "tests/a/b.php", "");
        write(dir.path(), "tests/a.php", "");
        write(dir.path(), "tests/a-b.php", "");
        write(dir.path(), "tests/B.php", "");

        assert_eq!(
            found(dir.path()),
            vec![
                "tests/B.php",
                "tests/a-b.php",
                "tests/a.php",
                "tests/a/b.php"
            ]
        );
    }

    #[test]
    fn symlinked_directories_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "elsewhere/linked.php", "");
        write(dir.path(), "tests/real.php", "");
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), dir.path().join("tests/link"))
            .unwrap();

        assert_eq!(found(dir.path()), vec!["tests/real.php"]);
    }

    #[test]
    fn the_same_file_reached_twice_is_listed_once() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "tests/unit/a.php", "");
        std::os::unix::fs::symlink(
            dir.path().join("tests/unit/a.php"),
            dir.path().join("tests/z_link.php"),
        )
        .unwrap();

        let (files, _) = php_files(
            dir.path(),
            &[PathBuf::from("tests"), PathBuf::from("tests/unit")],
        );

        let paths: Vec<_> = files.iter().map(|f| f.path.clone()).collect();
        assert_eq!(paths, vec![PathBuf::from("tests/unit/a.php")]);
    }

    #[test]
    fn parent_after_a_link_in_the_configured_directory_is_the_parent_of_the_link_target() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "other/tests/intended.php", "");
        write(dir.path(), "other/deep/keep.txt", "");
        write(dir.path(), "tests/unrelated.php", "");
        std::os::unix::fs::symlink(dir.path().join("other/deep"), dir.path().join("alias"))
            .unwrap();

        let (files, errors) = php_files(dir.path(), &[PathBuf::from("alias/../tests")]);

        assert!(errors.is_empty(), "{errors:?}");
        let names: Vec<_> = files
            .iter()
            .map(|f| f.path.file_name().unwrap().to_owned())
            .collect();
        assert_eq!(names, vec!["intended.php"]);
    }

    #[test]
    fn real_path_and_links_of_every_file_are_the_ones_the_system_resolves() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "code/a.php", "");
        write(dir.path(), "code/deep/er/b.php", "");
        write(dir.path(), "elsewhere/target.php", "");
        std::os::unix::fs::symlink(
            dir.path().join("elsewhere/target.php"),
            dir.path().join("code/deep/linked.php"),
        )
        .unwrap();
        // 設定のディレクトリそのものが、リンクを通った先にある
        std::os::unix::fs::symlink(dir.path().join("code"), dir.path().join("tests")).unwrap();

        let (files, errors) = php_files(dir.path(), &[PathBuf::from("tests")]);

        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(files.len(), 3);
        for file in files {
            assert_eq!(
                file.real,
                fs::canonicalize(&file.absolute).unwrap(),
                "{file:?}"
            );
            // ディレクトリがリンクの先にあるだけのファイルは、リンクに数えない
            let linked = dir.path().join("code/deep/linked.php");
            let links = if file.absolute.ends_with("deep/linked.php") {
                vec![entry_path(&linked)]
            } else {
                Vec::new()
            };
            assert_eq!(file.links, links, "{file:?}");
        }
    }

    #[test]
    fn directory_outside_the_project_is_shown_as_an_absolute_path() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        fs::create_dir(&root).unwrap();
        write(outer.path(), "shared/s.php", "");

        let (files, _) = php_files(&root, &[PathBuf::from("../shared")]);

        assert_eq!(files[0].path, outer.path().join("shared/s.php"));
    }
}
