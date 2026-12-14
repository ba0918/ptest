use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// `bytes` を `target` と同じディレクトリの一時ファイルに書いてから名前を替えて書く。
pub(crate) fn write_atomic(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let (temporary, mut file) = temporary_file(dir)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| fs::rename(&temporary, target));
    if written.is_err() {
        // 書きかけの一時ファイルを残さない(消せなくても、元のエラーを返す)
        let _ignored = fs::remove_file(&temporary);
    }
    written
}

/// `dir` にファイルを作って消せるかを確かめる(ディレクトリがあっても書き込めない場合がある)。
pub(crate) fn check_writable(dir: &Path) -> io::Result<()> {
    let (probe, _file) = temporary_file(dir)?;
    fs::remove_file(&probe)
}

/// `dir` に新しく作った一時ファイルと、その場所。既にあるもの(リンクを含む)は開かない。止まった前の
/// プロセスが残したものと名前がぶつかったら、別の名前で作り直す。
fn temporary_file(dir: &Path) -> io::Result<(PathBuf, fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut attempts = 0;
    loop {
        let path = dir.join(format!(
            "{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempts < 16 => {
                attempts += 1;
            }
            Err(error) => return Err(error),
        }
    }
}
