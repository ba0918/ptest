//! テストの版: カバレッジを取ったときの `sources`、テストのディレクトリの PHP ファイル、見張るファイルの内容と、
//! ptest と PHP の版。`--coverage` と `--affected` の実行は、計画の時点で読んだ内容から版を1つ作る。
//!
//! パスは、プロジェクトのルートからの相対パス(ルートの外は `../` で始まる)で持つ。別の場所にチェックアウト
//! したプロジェクトでも、同じ並びなら同じパスになる。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use super::shape::{FunctionShape, Shape};
use super::watch::{self, Item};
use crate::config::{CONFIG_FILE, Config};
use crate::discovery::collect::Facts;
use crate::discovery::files::display_path;
use crate::discovery::{Discovery, FileContent};
use crate::php_version::SyntaxVersion;
use crate::xxh64::xxh64;

/// ptest の版。
pub const PTEST_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 見張る、決まったファイル(準備ファイルとテストのディレクトリの中のファイルを除く)。
const WATCHED: [&str; 2] = [CONFIG_FILE, "composer.lock"];

/// テストの版。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Version {
    pub ptest: String,
    /// php の `PHP_VERSION`。
    pub php: String,
    /// `sources` の `.php` ファイル(計装の対象から外したテストファイル、準備ファイル、`.ptest/` を除く。ルートの
    /// `vendor/` の下のものは、計装しないファイルとして入れる)。
    pub sources: BTreeMap<PathBuf, SourceEntry>,
    /// テストのディレクトリの `.php` ファイル(テストファイルとヘルパー)。
    pub tests: BTreeMap<PathBuf, TestEntry>,
    /// 見張るファイルの内容の XXH64。読めないか、通常のファイルでなければ `None`。
    pub watched: BTreeMap<PathBuf, Option<u64>>,
}

/// `sources` のファイル1つ。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceEntry {
    /// 関数の本体の外のハッシュ。関数の表を作れないファイル(計装しなかったもの)は、ファイル全体のハッシュ。
    pub outside: u64,
    /// 名前のある関数。
    pub functions: Vec<FunctionShape>,
    /// 名前のある関数の本体の外の、通過記録を置ける文の行。位置の順([`Shape::outside_statements`])。
    pub outside_statements: Vec<u32>,
    /// 名前のある関数の本体の外の分岐の、ファイルの中の分岐の番号。位置の順。
    pub outside_branches: Vec<u32>,
    /// 宣言している名前(名前空間なし、小文字)。
    pub names: Vec<String>,
}

/// テストのディレクトリの `.php` ファイル1つ。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TestEntry {
    /// テストファイルは空白とコメントを除いたトークンのハッシュ、それ以外はバイトのままのハッシュ。
    pub hash: u64,
    pub test_file: bool,
    /// 宣言している名前(名前空間なし、小文字)。テストファイルは、クラス、インターフェース、トレイト、enum
    /// の名前だけ。
    pub names: Vec<String>,
}

/// 名前でたどるための、ファイル1つの語(識別子に使える文字の並びを小文字にしたもの)。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Words {
    pub all: HashSet<Vec<u8>>,
    /// 関数の本体の外に現れる語。
    pub outside: HashSet<Vec<u8>>,
}

/// 今の内容: 版と、名前でたどるための語の索引(`sources` とテストのディレクトリの `.php` ファイル)。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Current {
    pub version: Version,
    pub words: BTreeMap<PathBuf, Words>,
}

/// 計装の計画で読んだ `sources` のファイル1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRecord {
    /// 出力に使う形のパス。
    pub path: PathBuf,
    pub shape: Shape,
    pub words: Words,
    /// 宣言している名前。`None` なら、テストの発見で解析した `sources` のファイルの名前を使う。
    pub names: Option<Vec<String>>,
}

impl SourceRecord {
    /// 関数の表を作ったファイル。
    pub fn shaped(path: PathBuf, bytes: &[u8], shape: Shape) -> SourceRecord {
        let words = words(bytes, &shape.bodies);
        SourceRecord {
            path,
            shape,
            words,
            names: None,
        }
    }

    /// テストの発見で解析しない、計装しないファイル(ルートの `vendor/` の下のもの)。ファイル全体を本体の外と
    /// して扱い、宣言している名前はここで解析して集める。
    pub fn vendor(path: PathBuf, bytes: &[u8], syntax: SyntaxVersion) -> SourceRecord {
        let names = crate::discovery::collect::collect(&crate::instrument::parsable(bytes), syntax)
            .map(|facts| declared_names(&facts))
            .unwrap_or_default();
        SourceRecord {
            names: Some(names),
            ..SourceRecord::whole(path, bytes, true)
        }
    }

    /// 関数の表を作れないファイル(計装しなかったもの)。ファイル全体を本体の外として扱う。
    pub fn whole(path: PathBuf, bytes: &[u8], lexable: bool) -> SourceRecord {
        let outside = if lexable {
            super::shape::whole(bytes)
        } else {
            xxh64(bytes)
        };
        SourceRecord {
            path,
            shape: Shape {
                outside,
                ..Shape::default()
            },
            words: words(bytes, &[]),
            names: None,
        }
    }
}

/// 識別子に使える文字(英数字、`_`、0x80 以上のバイト)か。
fn word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// `bytes` の語。`bodies`(関数の本体の範囲)の中で始まる語は、本体の外の語に入れない。
pub fn words(bytes: &[u8], bodies: &[(u32, u32)]) -> Words {
    let mut found = Words::default();
    let mut ranges = std::borrow::Cow::Borrowed(bodies);
    if !ranges.is_sorted() {
        ranges.to_mut().sort_unstable();
    }
    let mut ranges = ranges.iter().copied().peekable();
    let mut body_end = 0;
    let mut at = 0;
    while at < bytes.len() {
        if !word_byte(bytes[at]) {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && word_byte(bytes[at]) {
            at += 1;
        }
        let word = bytes[start..at].to_ascii_lowercase();
        while let Some((_, end)) = ranges.next_if(|&(s, _)| s as usize <= start) {
            body_end = body_end.max(end as usize);
        }
        if start >= body_end {
            found.outside.insert(word.clone());
        }
        found.all.insert(word);
    }
    found
}

/// 出力に使う形のパス `path` を、保存する形(ルートからの相対パス)にする。ルートの外の絶対パスは、`root`
/// からの字句の上の相対パス(`../` で始まる)にする。
pub fn stored_path(root: &Path, path: &Path) -> PathBuf {
    if !path.is_absolute() {
        return path.to_path_buf();
    }
    let root: Vec<Component<'_>> = root.components().collect();
    let target: Vec<Component<'_>> = path.components().collect();
    let common = root.iter().zip(&target).take_while(|(a, b)| a == b).count();
    let mut relative = PathBuf::new();
    for _ in common..root.len() {
        relative.push("..");
    }
    for component in &target[common..] {
        relative.push(component.as_os_str());
    }
    relative
}

/// `facts` が宣言している名前(クラス、インターフェース、トレイト、enum、関数、定数)。名前空間なし、小文字。
fn declared_names(facts: &Facts) -> Vec<String> {
    let mut names = class_names(facts);
    names.extend(facts.functions.iter().map(|f| f.name.to_ascii_lowercase()));
    names.extend(facts.constants.iter().map(|c| c.to_ascii_lowercase()));
    names.sort();
    names.dedup();
    names
}

/// `facts` が宣言しているクラス、インターフェース、トレイト、enum の名前。名前空間なし、小文字。
fn class_names(facts: &Facts) -> Vec<String> {
    let mut names: Vec<String> = facts
        .class_likes
        .iter()
        .map(|c| {
            let qualified = c.qualified_name.as_str();
            qualified
                .rsplit('\\')
                .next()
                .unwrap_or(qualified)
                .to_ascii_lowercase()
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// 今の内容から、版と語の索引を作る。`sources` のファイルは、計装の計画で読んだもの(`records`)を使う。
pub fn current(
    root: &Path,
    config: &Config,
    discovery: &Discovery,
    records: &[SourceRecord],
    php_version: &str,
) -> Current {
    let mut current = Current {
        version: Version {
            ptest: PTEST_VERSION.to_owned(),
            php: php_version.to_owned(),
            ..Version::default()
        },
        words: BTreeMap::new(),
    };
    let source_facts: BTreeMap<&Path, &Facts> = discovery
        .source_files
        .iter()
        .filter_map(|file| match &file.content {
            FileContent::Parsed(facts) => Some((file.file.path.as_path(), facts)),
            _ => None,
        })
        .collect();
    for record in records {
        let path = stored_path(root, &record.path);
        let names = source_facts
            .get(record.path.as_path())
            .map(|facts| declared_names(facts))
            .or_else(|| record.names.clone())
            .unwrap_or_default();
        current.version.sources.insert(
            path.clone(),
            SourceEntry {
                outside: record.shape.outside,
                functions: record.shape.functions.clone(),
                outside_statements: record.shape.outside_statements.clone(),
                outside_branches: record.shape.outside_branches.clone(),
                names,
            },
        );
        current.words.insert(path, record.words.clone());
    }
    let mut test_files = HashSet::new();
    for file in &discovery.files {
        let path = stored_path(root, &file.file.path);
        let Some(bytes) = read_regular(&file.file.absolute) else {
            continue;
        };
        let test_file = file.is_test_file();
        if test_file {
            test_files.insert(file.file.real.clone());
        }
        // テストファイルからは、宣言したクラス(インターフェース、トレイト、enum を含む)の名前だけをたどる。
        // テスト関数の短い名前でたどると、同じ名前のテスト関数を持つ無関係なテストファイルを選ぶ
        let names = match &file.content {
            FileContent::Parsed(facts) if test_file => class_names(facts),
            FileContent::Parsed(facts) => declared_names(facts),
            _ => Vec::new(),
        };
        let hash = if test_file {
            super::shape::whole(&bytes)
        } else {
            xxh64(&bytes)
        };
        current.version.tests.insert(
            path.clone(),
            TestEntry {
                hash,
                test_file,
                names,
            },
        );
        current.words.insert(path, words(&bytes, &[]));
    }
    current.version.watched = watched(root, config, &test_files);
    current
}

/// 見張るファイルと、その内容のハッシュ。
fn watched(
    root: &Path,
    config: &Config,
    test_files: &HashSet<PathBuf>,
) -> BTreeMap<PathBuf, Option<u64>> {
    let mut files: Vec<PathBuf> = Vec::new();
    let excluded = root.join(".ptest");
    for name in WATCHED {
        let path = root.join(name);
        if path.is_file() {
            files.push(path);
        }
    }
    if let Some(bootstrap) = &config.bootstrap {
        files.push(root.join(bootstrap));
    }
    for dir in &config.tests {
        watch::walk(&root.join(dir), None, &mut |item| {
            if let Item::File {
                path, exists: true, ..
            } = item
            {
                files.push(path.to_path_buf());
            }
        });
    }
    // テストファイルは、別名(リンク)や `..` を含むパスで見つけても除く
    files.retain(|file| !fs::canonicalize(file).is_ok_and(|real| test_files.contains(&real)));
    files.extend(
        watch::find(root, &config.sources, &config.affected_watch)
            .files
            .into_iter()
            .filter(|file| file.exists)
            .map(|file| file.path),
    );
    files
        .into_iter()
        .filter(|file| !file.starts_with(&excluded))
        .map(|file| {
            let hash = read_regular(&file).map(|bytes| xxh64(&bytes));
            (stored_path(root, &display_path(root, &file)), hash)
        })
        .collect()
}

/// 通常のファイル(リンクの先を含む)なら、その内容。FIFO などの特殊なファイルは開かない(開くと止まる
/// ことがある)。
fn read_regular(path: &Path) -> Option<Vec<u8>> {
    fs::metadata(path)
        .ok()
        .filter(fs::Metadata::is_file)
        .and_then(|_| fs::read(path).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::sources::SourceTree;

    const ALL: [&str; 6] = [
        "src/a.php",
        "src/ab.php",
        "src/x/a.php",
        "src/x/y/a.php",
        "src/x/y/b.php",
        "src/xx/a.php",
    ];

    /// `sources_exclude` に `pattern` を書いたときに除外されるファイルと、`affected_watch` に書いたときに
    /// 見張るファイル。
    fn excluded_and_watched(root: &Path, pattern: &str) -> (Vec<String>, Vec<String>) {
        fs::write(
            root.join(CONFIG_FILE),
            format!("sources_exclude = ['{pattern}']\naffected_watch = ['{pattern}']\n"),
        )
        .unwrap();
        let config = crate::config::load(root, std::num::NonZeroUsize::MIN).unwrap();
        let left = SourceTree::find(root, config.source_dirs()).files;
        let excluded = ALL
            .into_iter()
            .filter(|file| !left.iter().any(|f| f.path == Path::new(file)))
            .map(str::to_owned)
            .collect();
        let watched = watched(root, &config, &HashSet::new())
            .into_keys()
            .map(|path| path.to_string_lossy().into_owned())
            .filter(|path| path != CONFIG_FILE)
            .collect();
        (excluded, watched)
    }

    #[test]
    fn sources_exclude_matches_the_same_files_as_affected_watch() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("tests")).unwrap();
        for file in ALL {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "<?php\n").unwrap();
        }
        for (pattern, expected) in [
            (
                "src/x",
                &["src/x/a.php", "src/x/y/a.php", "src/x/y/b.php"][..],
            ),
            ("src/x/a.php", &["src/x/a.php"]),
            ("./src/x/../x/a.php", &["src/x/a.php"]),
            ("src/x/a.php/**", &[]),
            ("src/*.php", &["src/a.php", "src/ab.php"]),
            ("src/?.php", &["src/a.php"]),
            (
                "src/**/a.php",
                &["src/a.php", "src/x/a.php", "src/x/y/a.php", "src/xx/a.php"],
            ),
            ("src/x*/a.php", &["src/x/a.php", "src/xx/a.php"]),
            ("**/y/**", &["src/x/y/a.php", "src/x/y/b.php"]),
            ("src/**", &ALL),
            ("src/x/*", &["src/x/a.php"]),
            ("src/none", &[]),
        ] {
            let (excluded, watched) = excluded_and_watched(dir.path(), pattern);

            assert_eq!(excluded, expected, "sources_exclude {pattern}");
            assert_eq!(watched, expected, "affected_watch {pattern}");
        }
    }

    #[test]
    fn a_link_matched_by_sources_exclude_leaves_out_the_file_it_points_to() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["src/a.php", "src/b.php"] {
            fs::create_dir_all(dir.path().join("src")).unwrap();
            fs::write(dir.path().join(file), "<?php\n").unwrap();
        }
        std::os::unix::fs::symlink("a.php", dir.path().join("src/link.php")).unwrap();
        let sources = [PathBuf::from("src")];
        let find = |pattern: &str| -> Vec<PathBuf> {
            let exclude = [pattern.to_owned()];
            SourceTree::find(
                dir.path(),
                crate::discovery::sources::SourceDirs {
                    dirs: &sources,
                    exclude: &exclude,
                },
            )
            .files
            .into_iter()
            .map(|file| file.path)
            .collect()
        };

        assert_eq!(find("src/link.php"), [PathBuf::from("src/b.php")]);
        assert_eq!(find("src/a.php"), [PathBuf::from("src/b.php")]);
    }

    #[test]
    fn a_link_below_a_linked_directory_is_matched_by_both_settings() {
        // `alias` は `src` へのリンク、`src/link.php` は `src/kept.php` へのリンク
        for (source, pattern) in [
            ("alias", "src/link*.php"),
            ("src", "alias/link*.php"),
            ("alias", "alias/link*.php"),
            ("alias", "src/link.php"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            fs::create_dir(root.join("src")).unwrap();
            fs::create_dir(root.join("tests")).unwrap();
            fs::write(root.join("src/kept.php"), "<?php\n").unwrap();
            fs::write(root.join("src/other.php"), "<?php\n").unwrap();
            std::os::unix::fs::symlink("src", root.join("alias")).unwrap();
            std::os::unix::fs::symlink("kept.php", root.join("src/link.php")).unwrap();
            fs::write(
                root.join(CONFIG_FILE),
                format!(
                    "sources = ['{source}']\nsources_exclude = ['{pattern}']\naffected_watch = ['{pattern}']\n"
                ),
            )
            .unwrap();
            let config = crate::config::load(root, std::num::NonZeroUsize::MIN).unwrap();

            let left: Vec<PathBuf> = SourceTree::find(root, config.source_dirs())
                .files
                .into_iter()
                .map(|file| file.path)
                .collect();
            assert_eq!(
                left,
                [Path::new(source).join("other.php")],
                "sources = {source}, {pattern}"
            );

            let before = watched(root, &config, &HashSet::new());
            fs::write(root.join("src/kept.php"), "<?php\n// changed\n").unwrap();
            assert_ne!(
                watched(root, &config, &HashSet::new()),
                before,
                "sources = {source}, {pattern}"
            );
        }
    }

    #[test]
    fn files_the_sources_reach_through_a_linked_directory_are_matched_by_both_settings() {
        // `src/loop` は自分の上を指すリンク、`unrelated` は `sources` が通らないディレクトリへのリンク
        for (source, pattern, expected) in [
            ("alias", "al*/a.php", &["alias/a.php"][..]),
            ("alias", "*/a.php", &["alias/a.php", "src/a.php"]),
            ("alias/x", "al*/**", &["alias/x/b.php"]),
            ("lib/in", "lib", &["lib/in/a.php", "lib/in/x/b.php"]),
            ("lib/in", "lib/*/a.php", &["lib/in/a.php"]),
            ("alias", "un*/c.php", &[]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            for file in ["src/a.php", "src/x/b.php", "other/c.php"] {
                let path = root.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "<?php\n").unwrap();
            }
            fs::create_dir(root.join("tests")).unwrap();
            fs::create_dir(root.join("lib")).unwrap();
            for (target, link) in [
                ("src", "alias"),
                ("../src", "lib/in"),
                ("..", "src/loop"),
                ("other", "unrelated"),
            ] {
                std::os::unix::fs::symlink(target, root.join(link)).unwrap();
            }
            fs::write(
                root.join(CONFIG_FILE),
                format!(
                    "sources = ['{source}']\nsources_exclude = ['{pattern}']\naffected_watch = ['{pattern}']\n"
                ),
            )
            .unwrap();
            let config = crate::config::load(root, std::num::NonZeroUsize::MIN).unwrap();

            let watched: Vec<PathBuf> = watched(root, &config, &HashSet::new())
                .into_keys()
                .filter(|path| path != Path::new(CONFIG_FILE))
                .collect();
            let real = |path: &Path| fs::canonicalize(root.join(path)).unwrap();
            let exclude = &config.sources_exclude;
            let left = SourceTree::find(root, config.source_dirs()).files;
            let all = crate::discovery::sources::SourceDirs {
                exclude: &[],
                ..config.source_dirs()
            };

            assert_eq!(
                watched,
                expected.iter().map(PathBuf::from).collect::<Vec<_>>(),
                "sources = {source}, {exclude:?}"
            );
            for file in SourceTree::find(root, all).files {
                assert_eq!(
                    !left.contains(&file),
                    watched.iter().any(|path| real(path) == file.real),
                    "sources = {source}, {exclude:?}: {file:?}"
                );
            }
        }
    }

    #[test]
    fn both_settings_match_the_same_files_whatever_links_lead_to_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for file in ["src/a.php", "src/b.php", "src/x/c.php", "other/d.php"] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "<?php\n").unwrap();
        }
        for empty in ["tests", "lib", "deep/er"] {
            fs::create_dir_all(root.join(empty)).unwrap();
        }
        for (target, link) in [
            // ディレクトリへのリンク(リンクへのリンクと、自分の上を指すものを含む)
            ("src", "alias"),
            ("alias", "again"),
            ("../src", "lib/in"),
            ("deep/er", "down"),
            ("..", "src/loop"),
            // ファイルへのリンク(リンクへのリンク、`.php` でない名前、`sources` の外を含む)
            ("a.php", "src/link.php"),
            ("link.php", "src/chain.php"),
            ("b.php", "src/legacy.inc"),
            ("../src/a.php", "other/link.php"),
            ("../b.php", "src/x/up.php"),
        ] {
            std::os::unix::fs::symlink(target, root.join(link)).unwrap();
        }
        // 除外したファイルと、見張るファイルのうち `sources` にあるもの(どちらもリンクを解決したパス)
        let both = |source: &str, pattern: &str| -> [Vec<String>; 2] {
            fs::write(
                root.join(CONFIG_FILE),
                format!(
                    "sources = ['{source}']\nsources_exclude = ['{pattern}']\naffected_watch = ['{pattern}']\n"
                ),
            )
            .unwrap();
            let config = crate::config::load(root, std::num::NonZeroUsize::MIN).unwrap();
            let base = fs::canonicalize(root).unwrap();
            let real = |path: &Path| {
                let real = fs::canonicalize(root.join(path)).unwrap();
                real.strip_prefix(&base)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned()
            };
            let reals = |dirs| -> std::collections::BTreeSet<String> {
                let files = SourceTree::find(root, dirs).files;
                files.iter().map(|file| real(&file.absolute)).collect()
            };
            let all = reals(crate::discovery::sources::SourceDirs {
                exclude: &[],
                ..config.source_dirs()
            });
            let left = reals(config.source_dirs());
            let watched: std::collections::BTreeSet<String> =
                watched(root, &config, &HashSet::new())
                    .keys()
                    .map(|path| real(path))
                    .collect();
            [
                all.difference(&left).cloned().collect(),
                all.intersection(&watched).cloned().collect(),
            ]
        };

        for (source, pattern, expected) in [
            ("src", "src/legacy.inc", &["src/b.php"][..]),
            ("src", "src/legacy*", &["src/b.php"]),
            ("alias", "src/legacy*", &["src/b.php"]),
            ("src", "other", &["src/a.php"]),
            ("src", "other/*.php", &["src/a.php"]),
            ("src", "other/link.php", &["src/a.php"]),
            ("src", "**/link.php", &["src/a.php"]),
            ("src", "src/ch*.php", &["src/a.php"]),
            ("src", "src/x", &["src/b.php", "src/x/c.php"]),
            ("again", "ag*/b.php", &["src/b.php"]),
            ("again", "al*/b.php", &[]),
            ("lib/in", "lib/*/x/c.php", &["src/x/c.php"]),
            ("src", "down/../../src/a.php", &["src/a.php"]),
            ("down/../../alias", "al*/b.php", &["src/b.php"]),
        ] {
            let [excluded, watched] = both(source, pattern);
            assert_eq!(excluded, expected, "sources = {source}, {pattern}");
            assert_eq!(watched, expected, "sources = {source}, {pattern}");
        }
        for source in ["src", "alias", "again", "lib/in", "down/../../src", "src/x"] {
            for pattern in [
                "src/link*.php",
                "alias/link*.php",
                "al*/a.php",
                "*/a.php",
                "**/b.php",
                "**/up.php",
                "**/*.inc",
                "lib",
                "lib/**",
                "again/x",
                "alias/x/*",
                "alias/../src/x/**",
                "down/../../ot*/*.php",
                "src/loop/src/a.php",
                "src/loop/s*/a.php",
                "src/?",
            ] {
                let [excluded, watched] = both(source, pattern);
                assert_eq!(excluded, watched, "sources = {source}, {pattern}");
            }
        }
    }

    #[test]
    fn nested_bodies_do_not_expose_the_rest_of_the_outer_body() {
        let found = words(b"A B C D E", &[(4, 5), (2, 8)]);
        assert_eq!(found.outside, HashSet::from([b"a".to_vec(), b"e".to_vec()]));
        assert!(found.all.contains(b"d".as_slice()));
    }
}
