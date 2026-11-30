//! `--coverage` の実行の準備と、通過記録の読み方。
//!
//! 計装済みのコードを `.ptest/` の下に書き、テストのコードを実行しない別の php のプロセス(`src/prime.php`)で、
//! 元のファイルのパスの名前で OPcache のファイルキャッシュに入れる。ワーカーは、ptest が決めた OPcache の
//! 設定で起動し、そのキャッシュから計装済みのコードを読む。キャッシュは実行のたびに作り直す。

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Output;

use ptest_core::coverage::CoveragePlan;
use ptest_core::problem::{Location, Problem, ProblemKind, bytes_text, path_text};

use crate::library::{PREPEND, PRIMER, PTEST_DIR};
use crate::paths::Paths;
use crate::wire::Value;
use crate::worker::{CoverageProcess, php_command};

/// `.ptest/` の下の、計装済みのコードと OPcache のファイルキャッシュを置くディレクトリ。
const DIR: &str = "coverage";

/// OPcache が共有メモリに持てるファイルの数。検査では、環境変数 `PTEST_OPCACHE_MAX_FILES` で小さくできる
/// (共有メモリが満杯になる場合を作るため)。
const MAX_FILES: u32 = 100_000;

/// 設定を渡す php のプロセスの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 計装済みのコードを、OPcache のファイルキャッシュに入れるプロセス。
    Primer,
    /// ワーカー、作り直したワーカー、`#[Isolated]` のテストのプロセス。`writable` なら、キャッシュに無い
    /// ファイル(テストファイルなど)をキャッシュに書き込む。
    Worker { writable: bool },
}

/// `kind` のプロセスに `-d` で渡す OPcache の設定。利用者の設定に関わらず、キャッシュ `cache` の計装済みの
/// コードを、元のファイルの更新時刻と比べて読ませる。JIT は無効にする。
pub fn settings(cache: &Path, kind: Kind, max_files: u32) -> Vec<OsString> {
    let (only, read_only, protection) = match kind {
        // 書いた直後のファイルも、待たずにキャッシュに入れる
        Kind::Primer => ("1", "0", "0"),
        Kind::Worker { writable } => ("0", if writable { "0" } else { "1" }, "2"),
    };
    let mut file_cache = OsString::from("opcache.file_cache=");
    file_cache.push(cache);
    let mut settings = vec![
        "opcache.enable=1".into(),
        "opcache.enable_cli=1".into(),
        file_cache,
    ];
    settings.extend(
        [
            format!("opcache.file_cache_only={only}"),
            format!("opcache.file_cache_read_only={read_only}"),
            "opcache.validate_timestamps=1".to_owned(),
            "opcache.revalidate_freq=0".to_owned(),
            format!("opcache.file_update_protection={protection}"),
            "opcache.enable_file_override=0".to_owned(),
            "opcache.restrict_api=".to_owned(),
            "opcache.blacklist_filename=".to_owned(),
            "opcache.preload=".to_owned(),
            "opcache.jit=disable".to_owned(),
            "opcache.jit_buffer_size=0".to_owned(),
            "opcache.save_comments=1".to_owned(),
            // コンパイルの warning と deprecation を、キャッシュから読み込んだときにも出す
            "opcache.record_warnings=1".to_owned(),
            "opcache.max_file_size=0".to_owned(),
            "opcache.memory_consumption=1024".to_owned(),
            format!("opcache.max_accelerated_files={max_files}"),
            "opcache.interned_strings_buffer=64".to_owned(),
        ]
        .into_iter()
        .map(OsString::from),
    );
    settings
}

/// 準備ができた `--coverage` の実行。
pub struct Prepared {
    /// ワーカーを起動するときに足すもの。
    pub process: CoverageProcess,
    pub keys: KeyMap,
}

/// 準備に使うもの。
pub struct Setup<'a> {
    pub root: &'a Path,
    pub plan: &'a CoveragePlan,
    pub php: &'a str,
    pub xdebug_mode: Option<&'a str>,
    /// 書き出した PHP 側のライブラリ。
    pub library: &'a Path,
    /// キャッシュを作るプロセスを、同時にいくつまで動かすか。
    pub processes: usize,
    /// ワーカーにキャッシュへの書き込みを許すか(`#[Isolated]` のテストがある実行)。
    pub writable: bool,
}

/// 計装済みのコードを書き、キャッシュに入れる。入れられないファイルがあれば、実行を中止する問題を返す。
pub fn prepare(setup: &Setup<'_>) -> Result<Prepared, Problem> {
    let dir = setup.root.join(PTEST_DIR).join(DIR);
    let cache = dir.join("opcache");
    let code = dir.join("code");
    let unwritable = |path: &Path, error: io::Error| {
        Problem::new(
            ProblemKind::Internal,
            format!(
                "計装済みのコードを {} に書けません({error})。{PTEST_DIR}/ に書き込めるか確認してください。",
                path_text(&display(setup.root, path))
            ),
            Vec::new(),
        )
    };
    match fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(unwritable(&dir, error)),
    }
    for created in [&cache, &code] {
        fs::create_dir_all(created).map_err(|e| unwritable(created, e))?;
    }
    let mut map = Vec::new();
    let mut targets = Vec::new();
    for (index, target) in setup.plan.targets.iter().enumerate() {
        let file = code.join(format!("{index}.php"));
        fs::write(&file, &target.code).map_err(|e| unwritable(&file, e))?;
        let real = target.real.as_os_str().as_encoded_bytes();
        let mtime = target.mtime.to_string();
        for field in [real, file.as_os_str().as_encoded_bytes(), mtime.as_bytes()] {
            map.extend_from_slice(field);
            map.push(0);
        }
        for field in [real, mtime.as_bytes()] {
            targets.extend_from_slice(field);
            targets.push(0);
        }
    }
    let map_file = dir.join("map");
    let targets_file = dir.join("targets");
    fs::write(&map_file, map).map_err(|e| unwritable(&map_file, e))?;
    fs::write(&targets_file, targets).map_err(|e| unwritable(&targets_file, e))?;
    let max_files = std::env::var("PTEST_OPCACHE_MAX_FILES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(MAX_FILES);
    prime(setup, &dir, &cache, &map_file, max_files)?;
    let mut settings = settings(
        &cache,
        Kind::Worker {
            writable: setup.writable,
        },
        max_files,
    );
    let prepend = user_prepend(setup);
    if prepend.is_some() {
        // 利用者の auto_prepend_file が計装済みのコードを実行しても通過記録を受けられるよう、通過記録を受ける
        // クラスを定義してから、利用者のファイルを読み込む
        let mut ours = OsString::from("auto_prepend_file=");
        ours.push(setup.library.join(PREPEND));
        settings.push(ours);
    }
    Ok(Prepared {
        process: CoverageProcess {
            settings,
            targets: targets_file,
            prepend,
        },
        keys: KeyMap::new(setup.plan),
    })
}

/// 利用者の php の `auto_prepend_file`。設定されていないか、問い合わせられなければ `None`。`php -r` は
/// auto_prepend_file を読み込まないので、問い合わせで利用者のファイルは実行されない。
fn user_prepend(setup: &Setup<'_>) -> Option<OsString> {
    let output = php_command(setup.php, setup.root, setup.xdebug_mode, &[])
        .arg("-r")
        .arg("echo \"\\0\", ini_get('auto_prepend_file');")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let at = output.stdout.iter().rposition(|&b| b == 0)?;
    let value = &output.stdout[at + 1..];
    (!value.is_empty()).then(|| {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(value).to_os_string()
    })
}

/// 出力に使う形のパス(`root` の中なら相対パス)。
fn display(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root).unwrap_or(path).to_path_buf()
}

/// 対象のファイルを、`processes` 個までのプロセスに分けてキャッシュに入れる。
fn prime(
    setup: &Setup<'_>,
    dir: &Path,
    cache: &Path,
    map_file: &Path,
    max_files: u32,
) -> Result<(), Problem> {
    let count = setup.plan.targets.len();
    if count == 0 {
        return Ok(());
    }
    let processes = setup.processes.clamp(1, count);
    let per = count.div_ceil(processes);
    let mut settings = settings(cache, Kind::Primer, max_files);
    // 利用者の auto_prepend_file が対象のファイルを先に読み込むと、元のコードがキャッシュに入り、計装済みの
    // コードはキャッシュにあるファイルを上書きしないので、ワーカーが計装されないコードを実行してしまう
    settings.push("auto_prepend_file=".into());
    let ranges: Vec<(usize, usize)> = (0..count)
        .step_by(per)
        .map(|start| (start, (start + per).min(count)))
        .collect();
    let outcomes: Vec<(PathBuf, io::Result<Output>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = ranges
            .iter()
            .enumerate()
            .map(|(number, &(start, end))| {
                let result = dir.join(format!("primed-{number}"));
                let mut command = php_command(setup.php, setup.root, setup.xdebug_mode, &settings);
                command
                    .arg(setup.library.join(PRIMER))
                    .arg(map_file)
                    .arg(start.to_string())
                    .arg(end.to_string())
                    .arg(&result)
                    .stdin(std::process::Stdio::null());
                scope.spawn(move || (result, command.output()))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    let paths = Paths::new(setup.root);
    for (result, output) in outcomes {
        let output = output.map_err(|error| {
            Problem::new(
                ProblemKind::Internal,
                format!(
                    "計装済みのコードを OPcache のキャッシュに入れる php を起動できません({error})。ptest.toml の php を確認してください。"
                ),
                Vec::new(),
            )
        })?;
        let failed = fs::read(&result)
            .ok()
            .and_then(|bytes| Value::decode(&bytes).ok())
            .and_then(|value| value.get("failed").cloned());
        let Some(failed) = failed else {
            let mut problem = Problem::new(
                ProblemKind::Internal,
                format!(
                    "計装済みのコードを OPcache のキャッシュに入れる php が、途中で終わりました({})。",
                    output.status
                ),
                Vec::new(),
            );
            let mut text = output.stdout;
            text.extend_from_slice(&output.stderr);
            problem.output = bytes_text(&paths.relative_in(&text));
            return Err(problem);
        };
        if let Some(problem) = failure_problem(setup.plan, &paths, &failed) {
            return Err(problem);
        }
    }
    Ok(())
}

/// キャッシュを作るプロセスが返した、入れられなかったファイルの問題。
fn failure_problem(plan: &CoveragePlan, paths: &Paths, failed: &Value) -> Option<Problem> {
    let items: Vec<&Value> = failed.items()?.collect();
    let first = items.first()?;
    let index = first
        .get("index")
        .and_then(Value::as_int)
        .and_then(|i| usize::try_from(i).ok())?;
    let target = plan.targets.get(index)?;
    let reason = first
        .get("message")
        .and_then(Value::as_bytes)
        .unwrap_or_default();
    let line = first
        .get("line")
        .and_then(Value::as_int)
        .and_then(|l| u32::try_from(l).ok())
        .filter(|l| *l > 0);
    let others = items.len() - 1;
    let mut message = format!(
        "計装の対象のファイル {} の計装済みのコードを、OPcache のキャッシュに入れられません: {}",
        path_text(&target.path),
        bytes_text(&paths.relative_in(reason))
    );
    if others > 0 {
        message.push_str(&format!("(ほかに {others} ファイルも入れられませんでした)"));
    }
    message.push_str(
        "。--coverage では、sources の全てのファイルを php がコンパイルできる必要があります。",
    );
    let locations = line
        .map(|line| {
            vec![Location {
                file: target.path.clone(),
                line,
            }]
        })
        .unwrap_or_default();
    Some(Problem::new(ProblemKind::Internal, message, locations))
}

/// 通過記録のキーから、ファイルと行を引く表。
#[derive(Debug, Clone)]
pub struct KeyMap {
    /// (基準の番号, 行数, 出力に使う形のパス)。基準の番号の昇順。
    files: Vec<(u32, u32, PathBuf)>,
}

impl KeyMap {
    pub fn new(plan: &CoveragePlan) -> KeyMap {
        let mut files: Vec<(u32, u32, PathBuf)> = plan
            .targets
            .iter()
            .map(|t| (t.keys.base(), t.keys.lines(), t.path.clone()))
            .collect();
        files.sort_by_key(|(base, _, _)| *base);
        KeyMap { files }
    }

    /// `keys` のファイルと行。ファイルの順、行の順に並べ、重複は除く。どのファイルの範囲にも無いキーは
    /// 除く。
    pub fn places(&self, keys: &[u32]) -> Vec<Location> {
        let mut places: Vec<(usize, u32)> = keys
            .iter()
            .filter_map(|&key| {
                let index = self.files.partition_point(|(base, _, _)| *base < key);
                let index = index.checked_sub(1)?;
                let (base, lines, _) = &self.files[index];
                let line = key - base;
                (1..=*lines).contains(&line).then_some((index, line))
            })
            .collect();
        places.sort_unstable();
        places.dedup();
        places
            .into_iter()
            .map(|(index, line)| Location {
                file: self.files[index].2.clone(),
                line,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptest_core::coverage::Target;
    use ptest_core::instrument::KeySpace;

    fn plan(files: &[(&str, u64)]) -> CoveragePlan {
        let mut space = KeySpace::new();
        CoveragePlan {
            targets: files
                .iter()
                .map(|(path, lines)| Target {
                    path: PathBuf::from(path),
                    real: PathBuf::from(path),
                    mtime: 0,
                    code: Vec::new(),
                    lines: Vec::new(),
                    keys: space.reserve(*lines).unwrap(),
                })
                .collect(),
        }
    }

    #[test]
    fn keys_are_read_back_as_the_file_and_the_line_they_were_made_from() {
        let plan = plan(&[("a.php", 3), ("b.php", 2)]);
        let keys = KeyMap::new(&plan);
        let key = |file: usize, line: u32| plan.targets[file].keys.key(line).unwrap();

        let places = keys.places(&[key(1, 2), key(0, 1), key(0, 3), key(1, 1), key(0, 1), 0, 99]);

        let expected: Vec<Location> = [("a.php", 1), ("a.php", 3), ("b.php", 1), ("b.php", 2)]
            .into_iter()
            .map(|(file, line)| Location {
                file: PathBuf::from(file),
                line,
            })
            .collect();
        assert_eq!(places, expected);
    }

    #[test]
    fn primer_writes_the_cache_only_and_workers_read_it_and_write_only_when_allowed() {
        let has = |settings: &[OsString], wanted: &str| settings.iter().any(|s| s == wanted);
        let cache = Path::new("/p/.ptest/coverage/opcache");
        let primer = settings(cache, Kind::Primer, MAX_FILES);
        let reader = settings(cache, Kind::Worker { writable: false }, MAX_FILES);
        let writer = settings(cache, Kind::Worker { writable: true }, MAX_FILES);

        assert!(has(&primer, "opcache.file_cache_only=1"));
        assert!(has(&primer, "opcache.file_update_protection=0"));
        assert!(has(&reader, "opcache.file_cache_only=0"));
        assert!(has(&reader, "opcache.file_cache_read_only=1"));
        assert!(has(&reader, "opcache.file_update_protection=2"));
        assert!(has(&writer, "opcache.file_cache_read_only=0"));
        for all in [&primer, &reader, &writer] {
            assert!(has(all, "opcache.file_cache=/p/.ptest/coverage/opcache"));
            assert!(has(all, "opcache.jit=disable"));
            assert!(has(all, "opcache.record_warnings=1"));
            assert_eq!(all.len(), primer.len());
        }
    }
}
