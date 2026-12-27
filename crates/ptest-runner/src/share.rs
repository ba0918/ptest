//! 別のプロセスのための `.ptest/share/` の用意、ロック、片付け(docs/spec/processes.md)。
//!
//! 計装する実行(`--coverage` か `--affected` の `ptest run`、`ptest mutate`、`ptest fuzz`)は、始めに
//! `.ptest/share/` のディレクトリそのものに排他のロック(`flock`)を取り、`[[containers]]` の名前ごとと `_local`
//! のディレクトリの中身を消してから、計装の準備の後に、そのプロセスから見えるパスで書いた対応表と計装済み
//! コードを置く。終わり(実行の中止を含む)には、ディレクトリの中身を消し、ディレクトリそのものは残す
//! (コンテナの中の利用者が書き込めるように付けた権限を失わないため)。ロックのファイルは作らない。ロックは
//! ディレクトリを開いたファイルを閉じれば外れるので、本体が異常終了しても残らない。
//!
//! 対応表のファイル `map` は、NUL で終えた欄を並べたもので、始めの3つの欄が [`MAP_MAGIC`]、通過記録の置き場の
//! 長さ、`ptest mutate` の計装なら `1`(でなければ `0`)、その後ろが拡張の `ptest.map` と同じ6つの欄の並びで
//! ある。対応表の識別子は、このファイル全体の XXH64 である。別のプロセスの拡張は、書き出しにこの識別子を付ける。
//!
//! `ptest mutate` では、対応表の隣に、実行の合言葉の SHA-256(16進)のファイル `token.sha256` も置く。常駐のサーバーの
//! 拡張は、合言葉の付いたリクエストでだけ、mutant を有効にし、実行時間の上限を変え、記録を書き出す(HTTP の
//! ヘッダーは、誰でも送れるため)。合言葉そのものは、`.ptest/share/` のどのファイルにも書かない(ドキュメントルートがプロジェクトの
//! ルートを含むサーバーは、`.ptest/share/` のファイルも配るため)。
//!
//! 別のプロセスの書き出しと、それに失敗したことを示す目印は、名前のディレクトリの直下に置かれる(ディレクトリの中に作るディレクトリは、
//! コンテナの中の利用者が書き込めないことがあるため)。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ptest_core::config::{Container, LOCAL_SHARE};
use ptest_core::problem::{Problem, ProblemKind, path_text};
use ptest_core::xxh64;
use sha2::{Digest, Sha256};

use crate::atomic_file::write_atomic;
use crate::coverage::Prepared;
use crate::library::{PTEST_DIR, reject_link};
use crate::protocol::{MissingRecords, ProcessProblem, RecordWait, ServerKind};
use crate::worker::new_token;

/// `.ptest/` の下の、別のプロセスと分け合うディレクトリ。
pub const SHARE_DIR: &str = "share";

/// 対応表のファイルの名前(名前のディレクトリの中)。
pub const MAP_FILE: &str = "map";

/// 実行の合言葉の SHA-256 のファイルの名前(名前のディレクトリの中)。
const TOKEN_DIGEST_FILE: &str = "token.sha256";

/// 計装済みコードを置くディレクトリの名前(名前のディレクトリの中)。
const CODE_DIR: &str = "code";

/// 別のプロセス用の対応表の始めの欄。
pub const MAP_MAGIC: &str = "ptest-share-map-1";

/// 計装する実行の間持つ、`.ptest/share/` のロック。落とすと、名前のディレクトリの中身を消してから外れる。
#[derive(Debug)]
pub struct Share {
    /// `.ptest/share/` を開いたもの。ロックはこれに付いていて、閉じると外れる。
    _lock: fs::File,
    root: PathBuf,
    /// 書き出しを置くディレクトリの名前と、そのプロセスから見える `.ptest/share` のパス(`_local` が先頭)。
    names: Vec<(String, PathBuf)>,
    /// `names` と同じ順の、ホストの絶対パスから、そのプロセスの中のパスへの対応。空なら書き換えない。
    paths: Vec<Vec<(PathBuf, PathBuf)>>,
    /// 実行の ID。
    run: String,
    /// 実行の合言葉。
    token: String,
    /// `names` の先頭から、リンクでないことを確かめて用意したディレクトリの数。片付けるのはこれだけである。
    managed: usize,
}

/// php ワーカーに渡す、別のプロセスのための設定(`\Ptest\php_args()` と `\Ptest\process_headers()` の値の元)。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessSettings {
    pub(crate) browser: Option<crate::browser::Endpoint>,
    /// `[[containers]]` の名前(計装しない実行でも、知らない名前を誤りにするために渡す)。
    pub names: Vec<String>,
    /// 計装する実行の設定。計装しない実行では `None`(2つの関数は空の配列を返す)。
    pub instrumented: Option<Instrumented>,
}

/// `record_wait` を過ぎてから、ワーカーが最後に読み直して、待ち終えたと知らせるまでに見込む時間。
const AFTER_RECORD_WAIT: Duration = Duration::from_secs(1);

/// 記録を待つ時間の上限として扱う最大の値。これより長い設定は、時刻に足せるように、この値として扱う。
const LONGEST_RECORD_WAIT: Duration = Duration::from_secs(u32::MAX as u64);

/// ワーカーが記録を待つ間だけ延ばす、返事を待つ上限。待つ時間はテストの上限時間に数えない。待ち終えた後の試行と
/// 縮小の候補は、待つ前に残っていた時間の中で行う。
#[derive(Debug, Default)]
pub(crate) struct WaitingDeadline {
    /// 待ち始める前の上限。待っていなければ `None`。
    before: Option<Instant>,
}

impl WaitingDeadline {
    /// `now` に `message` が届いた後の上限(`deadline` はそれまでの上限、`wait` は設定の `record_wait`)。
    pub fn after(
        &mut self,
        message: RecordWait,
        deadline: Instant,
        now: Instant,
        wait: Duration,
    ) -> Instant {
        match message {
            RecordWait::Started => {
                self.before = Some(deadline);
                deadline.max(now + wait + AFTER_RECORD_WAIT)
            }
            RecordWait::Ended(waited) => self
                .before
                .take()
                .map_or(deadline, |before| before + waited),
        }
    }
}

/// 計装する実行で、別のプロセスに渡す値と、返ってきた記録を確かめるもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instrumented {
    /// 実行の ID。ID を、実行をまたいで重ならないようにする。
    pub run: String,
    /// `ptest mutate` の実行の合言葉。リクエストに付ける値に入れる。
    pub token: Option<String>,
    /// ホストの `.ptest/share/`(ワーカーが書き出しを読む)。
    pub host: PathBuf,
    /// 名前ごとの、そのプロセスから見える `.ptest/share` のパス(`_local` はホストのもの)。
    pub shares: Vec<(String, PathBuf)>,
    /// 引数なしの `php_args()` に付ける `-d extension=` の値(本体がワーカーに付けたときだけ)。
    pub extension: Option<std::ffi::OsString>,
    /// 名前ごとの、対応表の識別子。
    pub identifiers: BTreeMap<String, String>,
    /// 求める拡張のバージョン。
    pub version: String,
    /// ワーカーが、テストの終わりに書き出しの無い ID を待つ時間の上限(設定の `record_wait`)。常駐のサーバーは、
    /// 応答を送った後に書き出すので、クライアントが先に受け取り終え得る。待つのは ID が欠けたときだけ。
    pub record_wait: Duration,
}

impl ProcessSettings {
    /// 計装しない実行の設定。
    pub fn plain(containers: &[Container]) -> ProcessSettings {
        ProcessSettings {
            browser: None,
            names: containers.iter().map(|c| c.name.clone()).collect(),
            instrumented: None,
        }
    }

    /// 記録を待つ時間の上限。計装しない実行では、ワーカーは待たない。
    pub fn record_wait(&self) -> Duration {
        self.instrumented
            .as_ref()
            .map_or(Duration::ZERO, |i| i.record_wait)
    }
}

/// `.ptest/share/` に置いた、今回の計装の対応表。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Placed {
    /// 名前ごとの、対応表の識別子(16 桁の 16 進数)。
    pub identifiers: BTreeMap<String, String>,
    /// 対応表の隣にハッシュを置いた合言葉。置くのは `ptest mutate` の計装だけである。
    pub token: Option<String>,
}

impl Share {
    /// `.ptest/share/` のロックを取り、名前ごとのディレクトリを作るか、前の実行が残した中身を消す。ロックを
    /// 別の実行が持っていれば、実行前のエラー(`locked`)を返す。
    pub fn acquire(root: &Path, containers: &[Container]) -> Result<Share, Problem> {
        let dir = share_dir(root);
        let unwritable = |path: &Path, error: io::Error| unwritable(root, path, &error);
        let parent = root.join(PTEST_DIR);
        reject_link(&parent).map_err(|e| unwritable(&parent, e))?;
        reject_link(&dir).map_err(|e| unwritable(&dir, e))?;
        fs::create_dir_all(&dir).map_err(|e| unwritable(&dir, e))?;
        // std は close-on-exec で開くので、ワーカーやテストが起動するプロセスにはロックが引き継がれない
        let lock = fs::File::open(&dir).map_err(|e| unwritable(&dir, e))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => {
                return Err(Problem::new(
                    ProblemKind::Locked,
                    format!(
                        "Another instrumented run (ptest run with --coverage or --affected, ptest mutate or ptest fuzz) is active in this project (using {}). Retry when it finishes.",
                        path_text(&display(root, &dir))
                    ),
                    Vec::new(),
                ));
            }
            Err(fs::TryLockError::Error(error)) => return Err(unwritable(&dir, error)),
        }
        let mut names = vec![(LOCAL_SHARE.to_owned(), dir.clone())];
        let mut paths = vec![Vec::new()];
        for container in containers {
            let seen = if container.share.is_absolute() {
                container.share.clone()
            } else {
                root.join(&container.share)
            };
            names.push((container.name.clone(), seen));
            // 対応表は元のファイルの実体のパスで書くので、ホストの側も実体のパスにする
            paths.push(
                container
                    .paths
                    .iter()
                    .map(|(host, inside)| {
                        let host = root.join(host);
                        (fs::canonicalize(&host).unwrap_or(host), inside.clone())
                    })
                    .collect(),
            );
        }
        let mut share = Share {
            _lock: lock,
            root: root.to_path_buf(),
            names,
            paths,
            run: run_id(),
            token: new_token(),
            managed: 0,
        };
        for index in 0..share.names.len() {
            let path = dir.join(&share.names[index].0);
            reject_link(&path).map_err(|e| unwritable(&path, e))?;
            fs::create_dir_all(&path).map_err(|e| unwritable(&path, e))?;
            share.managed = index + 1;
            clear(&path).map_err(|e| unwritable(&path, e))?;
        }
        Ok(share)
    }

    /// 名前ごとのディレクトリに、計装済みコードと、そのプロセスから見えるパスで書いた対応表を置く。計装済み
    /// コードと合言葉のハッシュは、対応表より先に置く(拡張は、対応表が変わったときに読み直す)。
    pub fn place(&self, prepared: &Prepared) -> Result<Placed, Problem> {
        let dir = share_dir(&self.root);
        let mut placed = Placed {
            token: prepared.mutate.then(|| self.token.clone()),
            ..Placed::default()
        };
        for ((name, seen), paths) in self.names.iter().zip(&self.paths) {
            let here = dir.join(name);
            let code = here.join(CODE_DIR);
            let unwritable = |path: &Path, error: io::Error| unwritable(&self.root, path, &error);
            fs::create_dir_all(&code).map_err(|e| unwritable(&code, e))?;
            let mut map = Vec::new();
            for field in [
                MAP_MAGIC.to_owned(),
                prepared.records.to_string(),
                u8::from(prepared.mutate).to_string(),
            ] {
                map.extend_from_slice(field.as_bytes());
                map.push(0);
            }
            for (index, entry) in prepared.entries.iter().enumerate() {
                // 対応に当たらないファイルは、そのプロセスでは差し替えない
                let Some(real) = inside(paths, &entry.real) else {
                    continue;
                };
                let file = format!("{index}.php");
                let target = code.join(&file);
                // 計装済みコードの置き場は実行ごとに作り直されるので、名前を足して残す。リンクできなければ写す
                if fs::hard_link(&entry.instrumented, &target).is_err() {
                    fs::copy(&entry.instrumented, &target).map_err(|e| unwritable(&target, e))?;
                }
                let seen_code = seen.join(name).join(CODE_DIR).join(&file);
                map.extend(entry.fields(&real, &seen_code));
            }
            if let Some(token) = &placed.token {
                let file = here.join(TOKEN_DIGEST_FILE);
                write_atomic(&file, sha256_hex(token).as_bytes())
                    .map_err(|e| unwritable(&file, e))?;
            }
            let map_file = here.join(MAP_FILE);
            // 別のプロセスが書きかけを読まないように、別の名前で書き終えてから置き換える
            write_atomic(&map_file, &map).map_err(|e| unwritable(&map_file, e))?;
            placed
                .identifiers
                .insert(name.clone(), xxh64::hex(xxh64::xxh64(&map)));
        }
        Ok(placed)
    }
}

impl Share {
    /// 対応表を置いた後の、php ワーカーに渡す設定。`extension` は、本体がワーカーに付ける `-d extension=` の値、
    /// `record_wait_secs` は設定の `record_wait`。
    pub fn settings(
        &self,
        placed: &Placed,
        extension: Option<&std::ffi::OsStr>,
        record_wait_secs: NonZeroU64,
    ) -> ProcessSettings {
        ProcessSettings {
            browser: None,
            names: self
                .names
                .iter()
                .skip(1)
                .map(|(name, _)| name.clone())
                .collect(),
            instrumented: Some(Instrumented {
                run: self.run.clone(),
                token: placed.token.clone(),
                host: share_dir(&self.root),
                shares: self.names.clone(),
                extension: extension.map(std::ffi::OsStr::to_os_string),
                identifiers: placed.identifiers.clone(),
                version: ptest_core::extension::required_version()
                    .unwrap_or_default()
                    .to_owned(),
                record_wait: Duration::from_secs(record_wait_secs.get()).min(LONGEST_RECORD_WAIT),
            }),
        }
    }
}

/// 実行の ID(16 桁の 16 進数)。プロセスの ID と時刻から作る。
fn run_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    xxh64::hex(xxh64::xxh64(
        format!("{}-{nanos}", std::process::id()).as_bytes(),
    ))
}

/// `text` の SHA-256(64 桁の 16 進数)。
fn sha256_hex(text: &str) -> String {
    Sha256::digest(text)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl Drop for Share {
    fn drop(&mut self) {
        let dir = share_dir(&self.root);
        for (name, _) in self.names.iter().take(self.managed) {
            let _ignored = clear(&dir.join(name));
        }
    }
}

/// プロジェクトの `.ptest/share/`。
pub fn share_dir(root: &Path) -> PathBuf {
    root.join(PTEST_DIR).join(SHARE_DIR)
}

/// ディレクトリ `dir` の中身を全て消す(`dir` そのものは残す)。`dir` がリンクなら何も消さない。中のリンクも
/// たどらない。
fn clear(dir: &Path) -> io::Result<()> {
    reject_link(dir)?;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let is_dir = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
        let removed = if is_dir {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        match removed {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

fn unwritable(root: &Path, path: &Path, error: &io::Error) -> Problem {
    Problem::new(
        ProblemKind::Internal,
        format!(
            "Cannot write shared process files to {} ({error}). Check write permissions on {PTEST_DIR}/.",
            path_text(&display(root, path))
        ),
        Vec::new(),
    )
}

/// 出力に使う形のパス(`root` の中なら相対パス)。
fn display(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root).unwrap_or(path).to_path_buf()
}

/// 別のプロセスの記録の問題で実行を止めるときの説明(`during` は、実行中のテストなど、末尾に足す文)。
pub fn process_reason(problem: &ProcessProblem, during: &str) -> String {
    match problem {
        ProcessProblem::Mismatch(names) => {
            let who = names
                .iter()
                .map(|name| match name.as_str() {
                    LOCAL_SHARE => "local PHP".to_owned(),
                    name => format!("PHP in container {name}"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            // 拡張は、その php が動く所で ptest setup で置き直す(コンテナの中では --output で、マウントした
            // .ptest/share/ に置く)。[[containers]] の名前は、同じマシンの php -S などにも付けられ、どちらかを
            // 区別できないので、両方の直し方を書く
            let mut fixes = Vec::new();
            if names.iter().any(|name| name == LOCAL_SHARE) {
                fixes.push("run ptest setup for local PHP".to_owned());
            }
            if names.iter().any(|name| name != LOCAL_SHARE) {
                fixes.push(
                    "run ptest setup --output .ptest/share/ptest.so inside the container (or ptest setup for a local server such as php -S)"
                        .to_owned(),
                );
            }
            format!(
                "Data from {who} does not match the current instrumentation. Restart PHP with the current ptest extension and ptest.share. If the extension version differs, {}, replace the extension and restart PHP or the server.{during}",
                fixes.join(", ")
            )
        }
        ProcessProblem::Missing(missing) => {
            let MissingRecords {
                targets,
                unwritten,
                servers,
                passed: _,
            } = &**missing;
            let mut causes = Vec::new();
            if !unwritten.is_empty() {
                let places = unwritten
                    .iter()
                    .map(|name| format!("{PTEST_DIR}/{SHARE_DIR}/{name}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                causes.push(format!(
                    "The ptest extension could not write its data to {places} (for example, no space left on the device). Make sure the directory can take new files and retry."
                ));
            }
            let who = targets
                .iter()
                .map(|target| match target.as_str() {
                    "" if servers.is_empty() => {
                        "the server receiving a request with process_headers()".to_owned()
                    }
                    "" => format!(
                        "the server on {} receiving a request with process_headers()",
                        servers.join(" or ")
                    ),
                    LOCAL_SHARE => "local PHP started with php_args()".to_owned(),
                    name => {
                        format!("PHP in container {name} started with php_args('{name}')")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            if !targets.is_empty() {
                causes.push(format!(
                "No data returned by {who}. Check that the server or process uses the ptest extension and ptest.share (with php-fpm, pass both with php-fpm -d, not in the pool configuration, and let the pool user write to the share). Restart it and retry. If the application keeps working after it responds, raise record_wait in ptest.toml. Call php_args() or process_headers() exactly once immediately before each process or request."
                ));
            }
            format!("{}{during}", causes.join(" "))
        }
        ProcessProblem::Single { servers, file } => {
            let who = servers
                .iter()
                .map(|(kind, name)| match kind {
                    ServerKind::BuiltIn => format!("php -S in container {name}"),
                    ServerKind::Fpm => format!("php-fpm in container {name}"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let mut fixes = Vec::new();
            if servers.iter().any(|(kind, _)| *kind == ServerKind::BuiltIn) {
                fixes.push("Restart with PHP_CLI_SERVER_WORKERS set to at least 2.");
            }
            // 拡張は、fpm_get_status を無効にしたプールの数を読めず、1 として書き出す。
            // 入れ替わりの瞬間の案内は、static なら、同時に2つを処理したことがあれば止まらないため
            // ondemand は、上限が 2 以上でも、リクエストを受けたときに1つしか動いていないことがあるので勧めない
            if servers.iter().any(|(kind, _)| *kind == ServerKind::Fpm) {
                fixes.push("Use pm = static with pm.max_children of at least 2, or pm = dynamic with pm.start_servers of at least 2, and restart php-fpm. If the pool already runs at least 2 processes, check that disable_functions does not contain fpm_get_status: ptest counts the processes with it and assumes one when it is disabled. If pm.max_requests replaces processes, one of two can be missing for a moment: use pm = static and retry.");
            }
            // テストファイルごとに進める実行では、前のファイルと、このファイルの `#[Isolated]` でない
            // テストの mutant を既に実行していることがある
            let mutants = match file {
                Some(file) => format!("the remaining mutants of test file {file}"),
                None => "mutants".to_owned(),
            };
            format!(
                "Single-process server: {who}. Aborted before running {mutants} because a hanging mutant could block subsequent results. {}{during}",
                fixes.join(" ")
            )
        }
    }
}

/// 別のプロセスの記録の問題で実行を止めるときの問題。
pub fn process_problem(problem: &ProcessProblem, during: &str) -> Problem {
    Problem::new(
        ProblemKind::Process,
        process_reason(problem, during),
        Vec::new(),
    )
}

/// ホストの実体のパス `real` の、そのプロセスの中のパス。`paths` が空なら書き換えず、そうでなければ最も長く
/// 一致する対応で書き換える。どれにも当たらなければ `None`。
fn inside(paths: &[(PathBuf, PathBuf)], real: &Path) -> Option<PathBuf> {
    if paths.is_empty() {
        return Some(real.to_path_buf());
    }
    paths
        .iter()
        .filter_map(|(host, inside)| {
            real.strip_prefix(host).ok().map(|rest| {
                // ファイルどうしの対応では残りが空で、join すると末尾に / が付いて拡張が当てられない
                let path = if rest.as_os_str().is_empty() {
                    inside.clone()
                } else {
                    inside.join(rest)
                };
                (host.components().count(), path)
            })
        })
        .max_by_key(|(length, _)| *length)
        .map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mismatch_tells_to_place_the_extension_again_with_ptest_setup_where_the_php_runs() {
        let container = process_reason(&ProcessProblem::Mismatch(vec!["api".to_owned()]), "");
        let local = process_reason(&ProcessProblem::Mismatch(vec![LOCAL_SHARE.to_owned()]), "");

        // [[containers]] の名前は、コンテナの php か、同じマシンの php -S などかを区別できないので、両方を書く
        assert!(
            container.contains("api")
                && container.contains("ptest setup --output")
                && container
                    .split("ptest setup")
                    .skip(1)
                    .any(|rest| !rest.starts_with(" --output")),
            "{container}"
        );
        assert!(
            local.contains("ptest setup") && !local.contains("--output"),
            "{local}"
        );
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(PathBuf, PathBuf)> {
        list.iter()
            .map(|(host, inside)| (PathBuf::from(host), PathBuf::from(inside)))
            .collect()
    }

    #[test]
    fn the_longest_matching_host_prefix_decides_the_path_inside() {
        let paths = pairs(&[("/p/src", "/app/src"), ("/p/src/lib", "/opt/lib")]);

        assert_eq!(
            inside(&paths, Path::new("/p/src/lib/a.php")),
            Some(PathBuf::from("/opt/lib/a.php"))
        );
        assert_eq!(
            inside(&paths, Path::new("/p/src/b.php")),
            Some(PathBuf::from("/app/src/b.php"))
        );
    }

    #[test]
    fn a_file_no_pair_matches_has_no_path_inside() {
        let paths = pairs(&[("/p/src/lib", "/app/lib")]);

        assert_eq!(inside(&paths, Path::new("/p/src/extra/b.php")), None);
        // 名前の先頭が同じだけのディレクトリは、当たらない
        assert_eq!(inside(&paths, Path::new("/p/src/library/c.php")), None);
    }

    #[test]
    fn a_pair_of_files_gives_the_file_inside() {
        let paths = pairs(&[("/p/src/a.php", "/app/a.php")]);

        // Path の比較は末尾の / を区別しないので、文字列で比べる
        assert_eq!(
            inside(&paths, Path::new("/p/src/a.php")).map(PathBuf::into_os_string),
            Some("/app/a.php".into())
        );
    }

    #[test]
    fn without_pairs_the_path_is_kept() {
        assert_eq!(
            inside(&[], Path::new("/p/src/a.php")),
            Some(PathBuf::from("/p/src/a.php"))
        );
    }
}
