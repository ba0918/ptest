//! 前回の `ptest run` で失敗したテストの記録。`--affected` が、影響が無くても選ぶのに使う。
//!
//! `.ptest/failed` に、テストの ID(組ごとのテストは `[キー]` 付き)を1行に1つずつ書く。ID の中の `\` と
//! 改行は `\\` と `\n` にする。形式は内部のもので、後で読むのは ptest 自身だけである。書くときは、同じ
//! ディレクトリの一時ファイルに書いてから名前を替える。読めないものや形の違うものは、記録が無いものとして
//! 扱う(`.ptest/` は消しても作り直されるもの)。

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::atomic_file::write_atomic;
use crate::library::{PTEST_DIR, reject_link};

/// ファイルの初めの行。形式の版を含む。
const HEADER: &str = "ptest failed 1";

/// 記録のファイル。
pub fn path(root: &Path) -> PathBuf {
    root.join(PTEST_DIR).join("failed")
}

/// 前回の結果が失敗だったテストの ID。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Failed {
    ids: BTreeSet<String>,
}

impl Failed {
    /// `root` の `.ptest/` の記録。無いか、読めないか、形が違えば空。
    pub fn load(root: &Path) -> Failed {
        fs::metadata(path(root))
            .ok()
            .filter(fs::Metadata::is_file)
            .and_then(|_| fs::read(path(root)).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| decode(&text))
            .unwrap_or_default()
    }

    /// 記録したテストの ID。
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.ids.iter().map(String::as_str)
    }

    /// 結果が出たテスト `(ID, 失敗したか)` を反映する(失敗なら足し、そうでなければ消す。組の結果は、組を含まない
    /// ID の記録も消す)。組が分かった `#[CasesFrom]` のテスト `cases`(テスト関数の ID, 組のキー)は、今の組に
    /// 無いキーの記録を捨てる(消したか名前を変えた組)。最後に、
    /// テスト関数の ID が `known`(テストのディレクトリの全てのテスト関数)に無いものを捨てる。
    pub fn update<'a>(
        &mut self,
        results: impl IntoIterator<Item = (&'a str, bool)>,
        cases: &[(String, Vec<String>)],
        known: &[String],
    ) {
        for (function, labels) in cases {
            if self.ids.is_empty() {
                break;
            }
            let prefix = format!("{function}[");
            let labels: HashSet<&str> = labels.iter().map(String::as_str).collect();
            let obsolete: Vec<_> = self
                .ids
                .range(prefix.clone()..)
                .take_while(|id| id.starts_with(&prefix))
                .filter(|id| {
                    id[prefix.len()..]
                        .strip_suffix(']')
                        .is_some_and(|label| !labels.contains(label))
                })
                .cloned()
                .collect();
            for id in obsolete {
                self.ids.remove(&id);
            }
        }
        for (id, failed) in results {
            // 組の結果が出たなら、組を作れた(`#[CasesFrom]` のデータの準備の失敗は、組を含まない ID で記録する)
            if let Some((function, _)) = id.split_once('[') {
                self.ids.remove(function);
            }
            if failed {
                self.ids.insert(id.to_owned());
            } else {
                self.ids.remove(id);
            }
        }
        let known: HashSet<&str> = known.iter().map(String::as_str).collect();
        self.ids.retain(|id| {
            let function = id.split_once('[').map_or(id.as_str(), |(f, _)| f);
            known.contains(function)
        });
    }

    /// `root` の `.ptest/` に書く。記録が無く、ファイルも無ければ何もしない。`.ptest/` がシンボリック
    /// リンクならエラー。
    pub fn save(&self, root: &Path) -> io::Result<()> {
        let target = path(root);
        if self.ids.is_empty() && !target.exists() {
            return Ok(());
        }
        let dir = root.join(PTEST_DIR);
        reject_link(&dir)?;
        fs::create_dir_all(&dir)?;
        write_atomic(&target, encode(self).as_bytes())
    }
}

fn encode(failed: &Failed) -> String {
    let mut text = format!("{HEADER}\n");
    for id in &failed.ids {
        text.push_str(&id.replace('\\', "\\\\").replace('\n', "\\n"));
        text.push('\n');
    }
    text
}

fn decode(text: &str) -> Option<Failed> {
    // 改行で終わらない最後の行は、書きかけで切れたものかもしれないので読まない
    let mut lines = text.split('\n');
    lines.next_back();
    if lines.next()? != HEADER {
        return None;
    }
    let mut ids = BTreeSet::new();
    for line in lines {
        let mut id = String::new();
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next()? {
                    '\\' => id.push('\\'),
                    'n' => id.push('\n'),
                    _ => return None,
                }
            } else {
                id.push(c);
            }
        }
        ids.insert(id);
    }
    Some(Failed { ids })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_obsolete_labels_of_the_reported_function_are_removed() {
        let mut failed = Failed::default();
        let known = ["T\\a".to_owned(), "T\\ab".to_owned()];
        failed.update(
            [("T\\a[x]", true), ("T\\a[x][y]", true), ("T\\ab[x]", true)],
            &[],
            &known,
        );
        failed.update([], &[("T\\a".into(), vec!["x][y".into()])], &known);
        assert_eq!(failed.ids().collect::<Vec<_>>(), ["T\\a[x][y]", "T\\ab[x]"]);
    }

    #[test]
    fn recorded_ids_are_read_back() {
        let mut failed = Failed::default();
        let known = ["T\\a".to_owned(), "T\\b".to_owned()];
        failed.update([("T\\a", true), ("T\\b[x\n\\y]", true)], &[], &known);

        assert_eq!(decode(&encode(&failed)), Some(failed.clone()));
    }

    #[test]
    fn a_passed_result_removes_the_record_and_tests_no_longer_there_are_dropped() {
        let mut failed = Failed::default();
        let known = ["T\\a".to_owned(), "T\\b".to_owned()];
        failed.update(
            [("T\\a", true), ("T\\b[1]", true), ("T\\c", true)],
            &[],
            &known,
        );

        failed.update([("T\\a", false)], &[], &known);

        assert_eq!(failed.ids().collect::<Vec<_>>(), vec!["T\\b[1]"]);
    }
}
