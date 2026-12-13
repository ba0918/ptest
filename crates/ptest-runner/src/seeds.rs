//! 失敗した PBT のテストの seed の保存。
//!
//! `.ptest/seeds` に、テストの ID と seed の組を1行に1つずつ書く。形式は内部のもので、後で読むのは ptest
//! 自身だけである。書くときは、同じディレクトリの一時ファイルに書いてから名前を替える。読めないものや形の
//! 違うものは、保存した seed が無いものとして扱う(`.ptest/` は消しても作り直されるもの)。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::library::PTEST_DIR;
use crate::protocol::{parse_seed, seed_text};

/// ファイルの初めの行。形式の版を含む。
const HEADER: &str = "ptest seeds 1";

/// 保存した seed のファイル。
pub fn path(root: &Path) -> PathBuf {
    root.join(PTEST_DIR).join("seeds")
}

/// テストの ID ごとの、保存した seed。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Seeds {
    seeds: BTreeMap<String, u64>,
}

impl Seeds {
    /// `root` の `.ptest/` に保存した seed。無いか、読めないか、形が違えば空。
    pub fn load(root: &Path) -> Seeds {
        fs::read(path(root))
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| decode(&text))
            .unwrap_or_default()
    }

    /// テスト `id` の保存した seed。
    pub fn get(&self, id: &str) -> Option<u64> {
        self.seeds.get(id).copied()
    }

    /// 実行の結果を反映する。失敗したテストの seed を保存し、`keep_passed` でなければ、全ての試行が成功した
    /// テストの seed を消す(`--seed` の実行では消さない)。最後に、`known`(テストのディレクトリの全ての PBT
    /// のテスト)に無いテストの seed を捨てる。
    pub fn update<'a>(
        &mut self,
        results: impl IntoIterator<Item = (&'a str, u64, bool)>,
        keep_passed: bool,
        known: &[String],
    ) {
        for (id, seed, failed) in results {
            if failed {
                self.seeds.insert(id.to_owned(), seed);
            } else if !keep_passed {
                self.seeds.remove(id);
            }
        }
        let known: HashSet<&str> = known.iter().map(String::as_str).collect();
        self.seeds.retain(|id, _| known.contains(id.as_str()));
    }

    /// `root` の `.ptest/` に書く。保存する seed が無く、ファイルも無ければ何もしない。
    pub fn save(&self, root: &Path) -> io::Result<()> {
        let target = path(root);
        if self.seeds.is_empty() && !target.exists() {
            return Ok(());
        }
        let dir = root.join(PTEST_DIR);
        fs::create_dir_all(&dir)?;
        let temporary = dir.join(format!("seeds-{}.tmp", std::process::id()));
        let written = fs::File::create(&temporary)
            .and_then(|mut file| file.write_all(encode(self).as_bytes()))
            .and_then(|()| fs::rename(&temporary, &target));
        if written.is_err() {
            // 書きかけの一時ファイルを残さない(消せなくても、元のエラーを返す)
            let _ignored = fs::remove_file(&temporary);
        }
        written
    }
}

fn encode(seeds: &Seeds) -> String {
    let mut text = format!("{HEADER}\n");
    for (id, seed) in &seeds.seeds {
        text.push_str(&format!("{}\t{id}\n", seed_text(*seed)));
    }
    text
}

fn decode(text: &str) -> Option<Seeds> {
    // 改行で終わらない最後の行は、書きかけで切れたものかもしれないので読まない
    let mut lines = text.split('\n');
    lines.next_back();
    if lines.next()? != HEADER {
        return None;
    }
    let mut seeds = BTreeMap::new();
    for line in lines {
        let (seed, id) = line.split_once('\t')?;
        seeds.insert(id.to_owned(), parse_seed(seed.as_bytes())?);
    }
    Some(Seeds { seeds })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_seeds_are_read_back_and_broken_ones_are_not() {
        let mut seeds = Seeds::default();
        seeds.update(
            [("T\\a", 1, true), ("T\\b", 0xdead_beef, true)],
            false,
            &["T\\a".to_owned(), "T\\b".to_owned()],
        );
        assert_eq!(decode(&encode(&seeds)), Some(seeds.clone()));
        assert_eq!(decode("ptest seeds 2\n"), None);
        assert_eq!(decode("ptest seeds 1\n123\tT\\a\n"), None);
        assert_eq!(decode("ptest seeds 1\n0000000000000001 T\\a\n"), None);
    }

    #[test]
    fn a_last_record_cut_before_its_newline_is_not_read() {
        let mut seeds = Seeds::default();
        seeds.update([("T\\a", 1, true)], false, &["T\\a".to_owned()]);

        assert_eq!(
            decode("ptest seeds 1\n0000000000000001\tT\\a\n0000000000000002\tT\\a"),
            Some(seeds)
        );
    }
}
