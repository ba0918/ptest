//! 確認済みの記録のファイル(`ptest-accepted.toml`)の読み書き。
//!
//! 書くのは `ptest accept` だけである。ファイル全体を、記録を ID のバイトの昇順に並べて書き直す。記録1件は
//! `[[accepted]]` の表1つで、利用者はその表を消せば、その記録だけを消せる。

use std::io::Write;
use std::path::{Path, PathBuf};

use toml::de::{DeTable, DeValue};

use crate::problem::{Problem, ProblemKind};

/// 記録のファイルの名前(プロジェクトのルートに置く)。
pub const FILE: &str = "ptest-accepted.toml";

/// 確認済みの記録1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// mutant の ID。
    pub id: String,
    pub reason: String,
    /// 記録したときの、その mutant を含む関数の中身のハッシュ。
    pub function_hash: String,
}

fn problem(message: String) -> Problem {
    Problem::new(ProblemKind::Accepted, message, Vec::new())
}

/// プロジェクトのルート `root` の記録を読む。ファイルが無ければ、記録は0件。
pub fn load(root: &Path) -> Result<Vec<Record>, Problem> {
    let path = root.join(FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(problem(format!(
                "Cannot read accepted mutant records from {FILE} ({error}). Check read permissions."
            )));
        }
    };
    let malformed = |detail: &str| {
        problem(format!(
            "Invalid accepted mutant records in {FILE} ({detail}). Restore the format written by ptest accept or remove invalid records."
        ))
    };
    let text = String::from_utf8(bytes).map_err(|_| malformed("not valid UTF-8"))?;
    let table = DeTable::parse(&text).map_err(|error| malformed(&error.to_string()))?;
    let mut records = Vec::new();
    for (key, value) in table.get_ref() {
        if key.get_ref().as_ref() != "accepted" {
            return Err(malformed(&format!("unknown key {}", key.get_ref())));
        }
        let DeValue::Array(items) = value.get_ref() else {
            return Err(malformed("accepted must be an array of tables"));
        };
        for item in items {
            let DeValue::Table(entry) = item.get_ref() else {
                return Err(malformed("each accepted entry must be a table"));
            };
            let mut id = None;
            let mut reason = None;
            let mut function_hash = None;
            for (key, value) in entry {
                let DeValue::String(text) = value.get_ref() else {
                    return Err(malformed(&format!("{} must be a string", key.get_ref())));
                };
                let slot = match key.get_ref().as_ref() {
                    "id" => &mut id,
                    "reason" => &mut reason,
                    "function_hash" => &mut function_hash,
                    other => return Err(malformed(&format!("unknown key {other}"))),
                };
                *slot = Some(text.to_string());
            }
            match (id, reason, function_hash) {
                (Some(id), Some(reason), Some(function_hash)) => records.push(Record {
                    id,
                    reason,
                    function_hash,
                }),
                _ => return Err(malformed("missing id, reason or function_hash")),
            }
        }
    }
    Ok(records)
}

/// TOML の基本文字列。
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 記録のファイルの中身。記録は ID のバイトの昇順に並べる。
pub fn render(records: &[Record]) -> String {
    let mut sorted: Vec<&Record> = records.iter().collect();
    sorted.sort_by(|a, b| a.id.as_bytes().cmp(b.id.as_bytes()));
    let mut text = String::from(
        "# Mutants recorded by ptest accept as impossible to kill.\n\
         # To remove a record, delete its entire [[accepted]] table.\n",
    );
    for record in sorted {
        text.push_str(&format!(
            "\n[[accepted]]\nid = {}\nreason = {}\nfunction_hash = {}\n",
            quoted(&record.id),
            quoted(&record.reason),
            quoted(&record.function_hash)
        ));
    }
    text
}

/// 記録のファイルを、同じディレクトリの一時ファイルに書いてから、名前を変えて置き換える。
pub fn save(root: &Path, records: &[Record]) -> Result<(), Problem> {
    let path = root.join(FILE);
    let temporary: PathBuf = root.join(format!(".{FILE}.{}.tmp", std::process::id()));
    let unwritable = |error: std::io::Error| {
        problem(format!(
            "Cannot write accepted mutant records to {FILE} ({error}). Check write permissions on the project root."
        ))
    };
    let written = std::fs::File::create(&temporary)
        .and_then(|mut file| {
            file.write_all(render(records).as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, &path));
    if let Err(error) = written {
        let _ignored = std::fs::remove_file(&temporary);
        return Err(unwritable(error));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_written_are_read_back_whatever_characters_they_hold() {
        let dir = tempfile::tempdir().expect("作れる");
        let records = vec![
            Record {
                id: "src/b.php#f#+>-#00#1".to_owned(),
                reason: "引用符 \" と \\ と\n改行\u{7f}".to_owned(),
                function_hash: "ab".to_owned(),
            },
            Record {
                id: "src/a.php#g#<><=#11#1".to_owned(),
                reason: "r".to_owned(),
                function_hash: "cd".to_owned(),
            },
        ];
        save(dir.path(), &records).expect("書ける");
        let read = load(dir.path()).expect("読める");
        assert_eq!(read, vec![records[1].clone(), records[0].clone()]);
    }

    #[test]
    fn no_file_means_no_records_and_a_broken_file_is_an_accepted_problem() {
        let dir = tempfile::tempdir().expect("作れる");
        assert_eq!(load(dir.path()), Ok(Vec::new()));
        std::fs::write(dir.path().join(FILE), "[[accepted]]\nid = 1\n").expect("書ける");
        assert_eq!(
            load(dir.path()).map_err(|p| p.kind),
            Err(ProblemKind::Accepted)
        );
    }
}
