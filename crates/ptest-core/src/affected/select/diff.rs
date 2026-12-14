//! 保存した版と今の内容の比較と、宣言名を経由した変更の追跡。
use super::{Current, Hits, Version};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// 版1つと今の内容の違い。
#[derive(Debug, Default)]
pub(super) struct Diff {
    /// 本体が変わった関数(パス、名前)。版の中で通過記録を持つものだけ。
    pub(super) bodies: HashMap<PathBuf, HashSet<String>>,
    /// 関数の本体の外が変わったファイル。
    pub(super) outside: BTreeSet<PathBuf>,
    /// 名前でたどって、どこかを通ったテストを選ぶファイル(関数の本体の外が変わったファイルを含む)。
    reached: HashSet<PathBuf>,
    /// 名前でたどって、全てのテストを選ぶテストファイル。
    pub(super) test_files: HashSet<PathBuf>,
    /// 変わったテストファイル。
    pub(super) changed_tests: HashSet<PathBuf>,
    /// 名前を1つも宣言していない、関数の本体の外が変わったファイル(全件に戻る)。
    pub(super) nameless: Option<PathBuf>,
}

impl Diff {
    /// 版 `version` で、`path` の `lines` の行のどれかを通ったことが、この違いに当たるか。
    fn hit(&self, version: &Version, path: &Path, lines: &[u32]) -> bool {
        if lines.is_empty() {
            return false;
        }
        if self.reached.contains(path) {
            return true;
        }
        // 本体が変わった関数の無いファイルは、行を見ない
        let Some(names) = self.bodies.get(path) else {
            return false;
        };
        version.sources.get(path).is_some_and(|entry| {
            entry
                .functions
                .iter()
                .filter(|f| names.contains(&f.name))
                .any(|f| lines.iter().any(|&line| f.first <= line && line <= f.last))
        })
    }
}

/// `version`(関数の範囲)で読んだ `hits` が、`diff`(`version` とは別の版と今の違いでもよい)に当たるか。
/// 関数は名前で対応させる。
pub(super) fn record_hits(diff: &Diff, version: &Version, hits: &Hits) -> bool {
    if diff.reached.is_empty() && diff.bodies.is_empty() {
        return false;
    }
    hits.iter()
        .any(|(path, lines)| diff.hit(version, path, lines))
}

/// 版 `old` と今 `current` の違い。
pub(super) fn diff(old: &Version, current: &Current) -> Diff {
    let now = &current.version;
    let mut found = Diff::default();
    let paths: BTreeSet<&PathBuf> = old.sources.keys().chain(now.sources.keys()).collect();
    for path in paths {
        match (old.sources.get(path), now.sources.get(path)) {
            (Some(before), Some(after)) => {
                let mut outside = before.outside != after.outside;
                // 宣言順が変わったときだけ名前の索引を作る。
                let mut by_name = None;
                for (index, function) in before.functions.iter().enumerate() {
                    let same_position = after
                        .functions
                        .get(index)
                        .filter(|f| f.name == function.name);
                    let matched = same_position.or_else(|| {
                        let functions = by_name.get_or_insert_with(|| {
                            after
                                .functions
                                .iter()
                                .map(|f| (f.name.as_str(), f))
                                .collect::<HashMap<_, _>>()
                        });
                        functions.get(function.name.as_str()).copied()
                    });
                    let Some(now) = matched else {
                        // 関数の削除は、関数の本体の外の変更
                        outside = true;
                        continue;
                    };
                    if now.body == function.body {
                        continue;
                    }
                    if function.recorded {
                        found
                            .bodies
                            .entry(path.clone())
                            .or_default()
                            .insert(function.name.clone());
                    } else {
                        // 通過記録の無い関数は、どのテストも通ったことにならない
                        outside = true;
                    }
                }
                if outside {
                    found.outside.insert(path.clone());
                }
            }
            // 足したファイルと消したファイル
            _ => {
                found.outside.insert(path.clone());
            }
        }
    }
    for (path, entry) in &now.tests {
        if entry.test_file
            && old
                .tests
                .get(path)
                .is_none_or(|before| before.hash != entry.hash || !before.test_file)
        {
            found.changed_tests.insert(path.clone());
        }
    }
    // 消したテストファイル(宣言していたクラスの名前は、版の中のものでたどる)
    for (path, entry) in &old.tests {
        if entry.test_file && !now.tests.contains_key(path) {
            found.changed_tests.insert(path.clone());
        }
    }
    follow_names(old, current, &mut found);
    found
}

/// 関数の本体の外が変わったファイルと、変わったテストファイルから、名前でたどる。
fn follow_names(old: &Version, current: &Current, found: &mut Diff) {
    let now = &current.version;
    let names_of = |path: &Path| -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for version in [old, now] {
            if let Some(entry) = version.sources.get(path) {
                names.extend(entry.names.iter().cloned());
            }
            if let Some(entry) = version.tests.get(path) {
                names.extend(entry.names.iter().cloned());
            }
        }
        names
    };
    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut queued: HashSet<String> = HashSet::new();
    for path in &found.outside {
        found.reached.insert(path.clone());
        visited.insert(path.clone());
        let names = names_of(path);
        if names.is_empty() && found.nameless.is_none() {
            found.nameless = Some(path.clone());
        }
        for name in names {
            if queued.insert(name.clone()) {
                queue.push_back(name);
            }
        }
    }
    // 変わったテストファイルが宣言したクラスも、名前でたどる(テストファイルの多くは名前を宣言しないので、
    // 名前の無いファイルの規則は当てない)
    for path in &found.changed_tests {
        visited.insert(path.clone());
        for name in names_of(path) {
            if queued.insert(name.clone()) {
                queue.push_back(name);
            }
        }
    }
    while let Some(name) = queue.pop_front() {
        let word = name.as_bytes();
        for (path, words) in &current.words {
            if !words.all.contains(word) {
                continue;
            }
            let follow = if now.sources.contains_key(path) {
                found.reached.insert(path.clone());
                words.outside.contains(word)
            } else if let Some(entry) = now.tests.get(path) {
                if entry.test_file {
                    found.test_files.insert(path.clone());
                }
                true
            } else {
                false
            };
            if follow && visited.insert(path.clone()) {
                for next in names_of(path) {
                    if queued.insert(next.clone()) {
                        queue.push_back(next);
                    }
                }
            }
        }
    }
}
