//! 失敗した PBT のテストの seed の保存。
//!
//! `.ptest/seeds` に、テストの ID と seed の組を1行に1つずつ書く。形式は内部のもので、後で読むのは ptest
//! 自身だけである。書くときは、同じディレクトリの一時ファイルに書いてから名前を替える。読めないものや形の
//! 違うものは、保存した seed が無いものとして扱う(`.ptest/` は消しても作り直されるもの)。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::library::{PTEST_DIR, reject_link};
use crate::property::{parse_seed, seed_text};
use crate::store::temporary_file;

/// 読むファイルの大きさの上限(バイト)。超えるものは、保存した seed が無いものとして扱う。
const LOAD_LIMIT: usize = 64 * 1024 * 1024;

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
    /// `root` の `.ptest/` に保存した seed。無いか、読めないか、ふつうのファイルでないか、大きすぎるか、
    /// 形が違えば空。
    pub fn load(root: &Path) -> Seeds {
        read_limited(&path(root))
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| decode(&text))
            .unwrap_or_default()
    }

    /// seed を保存したテストの ID。
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.seeds.keys().map(String::as_str)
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

    /// `root` の `.ptest/` に書く。保存する seed が無く、ファイルも無ければ何もしない。`.ptest/` が
    /// シンボリックリンクならエラー。
    pub fn save(&self, root: &Path) -> io::Result<()> {
        let target = path(root);
        if self.seeds.is_empty() && !target.exists() {
            return Ok(());
        }
        let dir = root.join(PTEST_DIR);
        // `.ptest/` がリンクなら、その先(`.ptest/` の外)に書かない
        reject_link(&dir)?;
        fs::create_dir_all(&dir)?;
        // 一時ファイルは新しく作ったものだけを使い、既にあるファイルやリンクの先には書かない
        let (temporary, mut file) = temporary_file(&dir)?;
        let written = file
            .write_all(encode(self).as_bytes())
            .and_then(|()| fs::rename(&temporary, &target));
        if written.is_err() {
            // 書きかけの一時ファイルを残さない(消せなくても、元のエラーを返す)
            let _ignored = fs::remove_file(&temporary);
        }
        written
    }
}

/// `file` がふつうのファイルで `LOAD_LIMIT` 以下なら、その中身。FIFO や装置のファイルは、開くと止まったり
/// 終わりなく読めたりするので、開く前に確かめる。
fn read_limited(file: &Path) -> Option<Vec<u8>> {
    if !fs::metadata(file).ok()?.is_file() {
        return None;
    }
    let opened = fs::File::open(file).ok()?;
    // 確かめてから開くまでに置き換わっていないか、開いたものでも確かめる
    let metadata = opened.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > LOAD_LIMIT as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    opened
        .take(LOAD_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= LOAD_LIMIT).then_some(bytes)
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

    /// `root` の `.ptest/` に、`make` で保存した seed のファイルの場所に何かを作り、`load` が 5 秒以内に
    /// 返した値。
    fn load_beside(make: impl FnOnce(&Path)) -> Option<Seeds> {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        fs::create_dir(dir.path().join(PTEST_DIR)).expect(".ptest を作れる");
        make(&path(dir.path()));
        let root = dir.path().to_path_buf();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ignored = send.send(Seeds::load(&root));
        });
        receive.recv_timeout(std::time::Duration::from_secs(5)).ok()
    }

    #[test]
    fn a_fifo_or_a_too_large_file_at_the_place_of_the_seeds_is_read_as_no_seeds_without_blocking() {
        let fifo = load_beside(|place| {
            let made = std::process::Command::new("mkfifo")
                .arg(place)
                .status()
                .expect("mkfifo を実行できる");
            assert!(made.success());
        });
        let large = load_beside(|place| {
            // 上限が無ければ、T\\a の seed として読める(最後の、改行で終わらない部分は読まない)
            fs::write(place, format!("{HEADER}\n0000000000000001\tT\\a\n"))
                .expect("ファイルを書ける");
            fs::OpenOptions::new()
                .write(true)
                .open(place)
                .and_then(|file| file.set_len(LOAD_LIMIT as u64 + 1))
                .expect("ファイルを大きくできる");
        });

        assert_eq!(fifo, Some(Seeds::default()));
        assert_eq!(large, Some(Seeds::default()));
    }
}
