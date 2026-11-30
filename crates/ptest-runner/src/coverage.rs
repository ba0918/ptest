//! `--coverage` の実行の準備と、通過記録の読み方。
//!
//! 計装済みのコードを `.ptest/` の下に書き、テストのコードを実行しない別の php のプロセス(`src/prime.php`)で、
//! 元のファイルのパスの名前で OPcache のファイルキャッシュに入れる。ワーカーは、ptest が決めた OPcache の
//! 設定で起動し、そのキャッシュから計装済みのコードを読む。キャッシュは実行のたびに作り直す。

use std::collections::HashMap;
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

/// OPcache がファイルキャッシュのファイルの名前に足すもの。
const CACHE_SUFFIX: &str = ".bin";

/// ファイルの名前の長さの上限(バイト)。Linux の多くのファイルシステムの値。
const NAME_MAX: usize = 255;

/// 設定を渡す php のプロセスの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 計装済みのコードを、OPcache のファイルキャッシュに入れるプロセス。
    Primer,
    /// ワーカー、作り直したワーカー、`#[Isolated]` のテストのプロセス。キャッシュを読むだけで、書き込まない
    /// (書き込むと、テストが一時的に入れ替えたファイルのコードで、計装済みのコードを消すか置き換える)。
    Worker,
}

/// `kind` のプロセスに `-d` で渡す OPcache の設定。利用者の設定に関わらず、キャッシュ `cache` の計装済みの
/// コードを、元のファイルの更新時刻と比べて読ませる。JIT は無効にする。
///
/// 決めていない `opcache.jit_` の項目は、JIT のコンパイルの調整で、JIT を無効にしているので効かない。
pub fn settings(cache: &Path, kind: Kind, max_files: u32) -> Vec<OsString> {
    let (only, read_only, protection) = match kind {
        // 書いた直後のファイルも、待たずにキャッシュに入れる
        Kind::Primer => ("1", "0", "0"),
        Kind::Worker => ("0", "1", "2"),
    };
    let mut file_cache = OsString::from("opcache.file_cache=");
    file_cache.push(cache);
    // 共有メモリのロックのファイルを作る場所(利用者の設定の場所に書かない)
    let mut lockfile = OsString::from("opcache.lockfile_path=");
    lockfile.push(cache);
    let mut settings = vec![
        "opcache.enable=1".into(),
        "opcache.enable_cli=1".into(),
        file_cache,
        lockfile,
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
            // 最適化があると、使われない配列の要素の未定義の変数などに、php が warning を出さなくなる
            "opcache.optimization_level=0".to_owned(),
            "opcache.save_comments=1".to_owned(),
            // コンパイルの warning と deprecation を、キャッシュから読み込んだときにも出す
            "opcache.record_warnings=1".to_owned(),
            "opcache.max_file_size=0".to_owned(),
            "opcache.memory_consumption=1024".to_owned(),
            format!("opcache.max_accelerated_files={max_files}"),
            "opcache.interned_strings_buffer=64".to_owned(),
            // 利用者の値では、OPcache が標準エラー出力に記録やオペコードを書く
            "opcache.log_verbosity_level=1".to_owned(),
            "opcache.error_log=".to_owned(),
            "opcache.opt_debug_level=0".to_owned(),
            // 相対パスの読み込みで、include_path を毎回たどり直させる(OPcache を使わない php と同じ)
            "opcache.revalidate_path=1".to_owned(),
            // 次は php の既定の値。キャッシュの読み方と使い方を、利用者の設定で変えない
            "opcache.file_cache_consistency_checks=1".to_owned(),
            "opcache.use_cwd=1".to_owned(),
            "opcache.validate_permission=0".to_owned(),
            "opcache.validate_root=0".to_owned(),
            "opcache.dups_fix=0".to_owned(),
            "opcache.max_wasted_percentage=5".to_owned(),
            "opcache.force_restart_timeout=180".to_owned(),
            "opcache.preferred_memory_model=".to_owned(),
            "opcache.preload_user=".to_owned(),
            "opcache.protect_memory=0".to_owned(),
            "opcache.huge_code_pages=0".to_owned(),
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
    /// 計装の対象のファイルの実体のパスから、出力に使う形のパスを引く表(対象から外したファイルを除く)。
    pub targets: HashMap<PathBuf, PathBuf>,
    /// 元のファイルも php がコンパイルできないので、計装の対象から外したファイル(出力に使う形)。1行も
    /// 実行されないので、カバレッジには関わらない。
    pub left_out: Vec<PathBuf>,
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
    // 検査用: 計装の誤りでコンパイルできなくなった場合を作るため、このファイルの計装済みのコードを壊す
    let broken = std::env::var_os("PTEST_BREAK_INSTRUMENTED").map(PathBuf::from);
    let mut map = Vec::new();
    for (index, target) in setup.plan.targets.iter().enumerate() {
        let file = code.join(format!("{index}.php"));
        let mut bytes = target.code.clone();
        if broken.as_ref() == Some(&target.path) {
            bytes.extend_from_slice(b"\n<?php (");
        }
        fs::write(&file, bytes).map_err(|e| unwritable(&file, e))?;
        let mtime = target.mtime.to_string();
        for field in [
            target.real.as_os_str().as_encoded_bytes(),
            file.as_os_str().as_encoded_bytes(),
            mtime.as_bytes(),
        ] {
            map.extend_from_slice(field);
            map.push(0);
        }
    }
    let map_file = dir.join("map");
    fs::write(&map_file, map).map_err(|e| unwritable(&map_file, e))?;
    let max_files = std::env::var("PTEST_OPCACHE_MAX_FILES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(MAX_FILES);
    let uncompilable = prime(setup, &dir, &cache, &map_file, max_files)?;
    wait_for_the_second(&dir, setup.plan).map_err(|e| unwritable(&dir, e))?;
    let mut targets = Vec::new();
    for (index, target) in setup.plan.targets.iter().enumerate() {
        if uncompilable.contains(&index) {
            continue;
        }
        let mtime = target.mtime.to_string();
        for field in [target.real.as_os_str().as_encoded_bytes(), mtime.as_bytes()] {
            targets.extend_from_slice(field);
            targets.push(0);
        }
    }
    let targets_file = dir.join("targets");
    fs::write(&targets_file, targets).map_err(|e| unwritable(&targets_file, e))?;
    let mut settings = settings(&cache, Kind::Worker, max_files);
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
        keys: KeyMap::new(setup.plan, &uncompilable),
        targets: setup
            .plan
            .targets
            .iter()
            .enumerate()
            .filter(|(index, _)| !uncompilable.contains(index))
            .map(|(_, t)| (t.real.clone(), t.path.clone()))
            .collect(),
        left_out: uncompilable
            .iter()
            .map(|&i| setup.plan.targets[i].path.clone())
            .collect(),
    })
}

/// 計装の対象のファイルの中に、今の秒に保存されたものがあれば、その秒が終わるまで待つ。OPcache は
/// ファイルが変わったかを秒の単位の更新時刻で見るので、同じ秒の中でテストがそのファイルを書き換えると、
/// 古いコードが実行される。今の秒は、ファイルシステムの時計で決める(壁時計より遅れることがある)。
fn wait_for_the_second(dir: &Path, plan: &CoveragePlan) -> io::Result<()> {
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    // 壁時計で前の秒より古いファイルは、ファイルシステムの時計を見るまでもない。未来の時刻のファイルは、
    // 今の秒と同じになることが無いので、待つかどうかに関わらない
    let recent: Vec<i64> = plan
        .targets
        .iter()
        .map(|t| t.mtime)
        .filter(|&mtime| mtime >= wall - 1)
        .collect();
    if recent.is_empty() {
        return Ok(());
    }
    let clock = dir.join("clock");
    // 時計が進まない場合に備えた上限
    let give_up = std::time::Instant::now() + std::time::Duration::from_secs(3);
    for written in 0u64.. {
        // 中身を変えて書くと、更新時刻が今になる
        fs::write(&clock, written.to_string())?;
        let now = fs::metadata(&clock)?
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        if !recent.contains(&now) || std::time::Instant::now() > give_up {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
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

/// 対象のファイルを、`processes` 個までのプロセスに分けてキャッシュに入れる。元のファイルも php が
/// コンパイルできないファイルの位置を返す(そのファイルは1行も実行されないので、対象から外す)。
///
/// 1つのプロセスでまとめてコンパイルすると、前のファイルの宣言が後のファイルのコンパイルに効くので、
/// コンパイルできなかったファイルは、1つずつ新しいプロセスでコンパイルし直してから判断する。どのファイルが
/// 対象になるかが、他のファイルやワーカーの数で変わらないようにするためである。
fn prime(
    setup: &Setup<'_>,
    dir: &Path,
    cache: &Path,
    map_file: &Path,
    max_files: u32,
) -> Result<Vec<usize>, Problem> {
    let count = setup.plan.targets.len();
    if count == 0 {
        return Ok(Vec::new());
    }
    let processes = setup.processes.clamp(1, count);
    let per = count.div_ceil(processes);
    let mut settings = settings(cache, Kind::Primer, max_files);
    // 利用者の auto_prepend_file が対象のファイルを先に読み込むと、元のコードがキャッシュに入り、計装済みの
    // コードはキャッシュにあるファイルを上書きしないので、ワーカーが計装されないコードを実行してしまう
    settings.push("auto_prepend_file=".into());
    let primer = Primer {
        setup,
        dir,
        map_file,
        settings: &settings,
        paths: Paths::new(setup.root),
    };
    let ranges: Vec<(usize, usize)> = (0..count)
        .step_by(per)
        .map(|start| (start, (start + per).min(count)))
        .collect();
    let mut failed = Vec::new();
    for outcome in in_parallel(&ranges, |range| primer.range(range)) {
        failed.extend(outcome?);
    }
    failed.sort_unstable_by_key(|(index, _)| *index);
    if failed.is_empty() {
        return Ok(Vec::new());
    }
    let groups: Vec<Vec<usize>> = failed
        .chunks(failed.len().div_ceil(processes))
        .map(|chunk| chunk.iter().map(|(index, _)| *index).collect())
        .collect();
    let mut uncompilable = Vec::new();
    let mut broken = Vec::new();
    for outcome in in_parallel(&groups, |group| primer.alone(group)) {
        let (left_out, instrumented) = outcome?;
        uncompilable.extend(left_out);
        broken.extend(instrumented);
    }
    if !broken.is_empty() {
        broken.sort_unstable_by_key(index_of);
        let list = Value::list(broken);
        return Err(
            failure_problem(setup.plan, &primer.paths, &list).unwrap_or_else(|| {
                Problem::new(
                    ProblemKind::Internal,
                    "計装済みのコードを、php がコンパイルできません。".to_owned(),
                    Vec::new(),
                )
            }),
        );
    }
    uncompilable.sort_unstable();
    Ok(uncompilable)
}

/// `items` のそれぞれに `work` を、別々のスレッドで同時に行う。結果は `items` の順。
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    std::thread::scope(|scope| {
        let work = &work;
        let handles: Vec<_> = items
            .iter()
            .map(|item| scope.spawn(move || work(item)))
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}

/// 結果の項目の、ファイルの位置。
fn index_of(item: &Value) -> Option<usize> {
    item.get("index")
        .and_then(Value::as_int)
        .and_then(|i| usize::try_from(i).ok())
}

/// キャッシュを作るプロセスを起動するもの。
struct Primer<'a> {
    setup: &'a Setup<'a>,
    dir: &'a Path,
    map_file: &'a Path,
    settings: &'a [OsString],
    paths: Paths,
}

impl Primer<'_> {
    /// 位置 `start` から `end` の手前までのファイルを入れる。コンパイルできなかったファイルの位置と、結果の
    /// 項目を返す。構文エラーでプロセスが止まったら、そのファイルをコンパイルできなかったものとして、残りを
    /// 新しいプロセスで続ける。
    fn range(&self, &(start, end): &(usize, usize)) -> Result<Vec<(usize, Value)>, Problem> {
        let mut failed = Vec::new();
        let mut start = start;
        while start < end {
            let result = self.dir.join(format!("primed-{start}-{end}"));
            let _ignored = fs::remove_file(&result);
            let mut command = php_command(
                self.setup.php,
                self.setup.root,
                self.setup.xdebug_mode,
                self.settings,
            );
            command
                .arg(self.setup.library.join(PRIMER))
                .arg(self.map_file)
                .arg(start.to_string())
                .arg(end.to_string())
                .arg(&result)
                .stdin(std::process::Stdio::null());
            let output = command.output().map_err(|error| {
                Problem::new(
                    ProblemKind::Internal,
                    format!(
                        "計装済みのコードを OPcache のキャッシュに入れる php を起動できません({error})。ptest.toml の php を確認してください。"
                    ),
                    Vec::new(),
                )
            })?;
            let value = fs::read(&result)
                .ok()
                .and_then(|bytes| Value::decode(&bytes).ok());
            let (Some(compile), Some(uncached)) = (
                value.as_ref().and_then(|v| v.get("failed")),
                value.as_ref().and_then(|v| v.get("uncached")),
            ) else {
                return Err(self.ended(&output));
            };
            if let Some(problem) = failure_problem(self.setup.plan, &self.paths, uncached) {
                return Err(problem);
            }
            for item in compile.items().into_iter().flatten() {
                let index = index_of(item)
                    .filter(|i| (start..end).contains(i))
                    .ok_or_else(|| self.ended(&output))?;
                failed.push((index, item.clone()));
            }
            let Some(stopped) = value.as_ref().and_then(|v| v.get("stopped")) else {
                break;
            };
            let index = index_of(stopped)
                .filter(|i| (start..end).contains(i))
                .ok_or_else(|| self.ended(&output))?;
            failed.push((index, stopped.clone()));
            start = index + 1;
        }
        Ok(failed)
    }

    /// 位置が `group` のファイルを、1つずつ新しいプロセスで入れる。それでもコンパイルできないファイルのうち、
    /// 元のファイルもコンパイルできないものの位置と、元のファイルはコンパイルできる(計装の誤りである)ものの
    /// 結果の項目を返す。
    fn alone(&self, group: &[usize]) -> Result<(Vec<usize>, Vec<Value>), Problem> {
        let mut uncompilable = Vec::new();
        let mut broken = Vec::new();
        for &index in group {
            let Some((_, mut item)) = self.range(&(index, index + 1))?.into_iter().next() else {
                continue;
            };
            if self.compiles(&self.setup.plan.targets[index].real) {
                if let Value::Array(entries) = &mut item {
                    entries.push((
                        crate::wire::Key::Str(b"instrumented".to_vec()),
                        Value::Bool(true),
                    ));
                }
                broken.push(item);
            } else {
                uncompilable.push(index);
            }
        }
        Ok((uncompilable, broken))
    }

    /// キャッシュを作る php が、結果を書かずに終わった。
    fn ended(&self, output: &Output) -> Problem {
        let mut problem = Problem::new(
            ProblemKind::Internal,
            format!(
                "計装済みのコードを OPcache のキャッシュに入れる php が、途中で終わりました({})。",
                output.status
            ),
            Vec::new(),
        );
        let mut text = output.stdout.clone();
        text.extend_from_slice(&output.stderr);
        problem.output = bytes_text(&self.paths.relative_in(&text));
        problem
    }

    /// 元のファイル `real` を、php がコンパイルできるか(`php -l`。OPcache は使わない)。
    fn compiles(&self, real: &Path) -> bool {
        php_command(self.setup.php, self.setup.root, self.setup.xdebug_mode, &[])
            .arg("-d")
            .arg("opcache.enable_cli=0")
            .arg("-l")
            .arg(real)
            .stdin(std::process::Stdio::null())
            .output()
            .is_ok_and(|output| output.status.success())
    }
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
    let instrumented = first.get("instrumented").and_then(Value::as_bool) == Some(true);
    let name_bytes = target
        .real
        .file_name()
        .map_or(0, |name| name.as_encoded_bytes().len());
    let mut message = if !instrumented && target.mtime == 0 {
        format!(
            "計装の対象のファイル {} の更新時刻が 0(1970年1月1日)なので、OPcache がキャッシュに入れません。touch などで更新時刻を変えてください",
            path_text(&target.path)
        )
    } else if !instrumented && name_bytes + CACHE_SUFFIX.len() > NAME_MAX {
        format!(
            "計装の対象のファイル {} の名前が長すぎて({name_bytes} バイト)、OPcache がキャッシュのファイル(名前の後ろに {CACHE_SUFFIX} を付けたもの)を作れません。名前を {} バイト以下にしてください",
            path_text(&target.path),
            NAME_MAX - CACHE_SUFFIX.len()
        )
    } else if instrumented {
        format!(
            "計装の対象のファイル {} の計装済みのコードを、php がコンパイルできません(元のファイルはコンパイルできるので、ptest の計装の誤りです): {}",
            path_text(&target.path),
            bytes_text(&paths.relative_in(reason))
        )
    } else {
        format!(
            "計装の対象のファイル {} の計装済みのコードを、OPcache のキャッシュに入れられません: {}",
            path_text(&target.path),
            bytes_text(&paths.relative_in(reason))
        )
    };
    if others > 0 {
        message.push_str(&format!("(ほかに {others} ファイルも入れられませんでした)"));
    }
    message.push('。');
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
    /// `plan` の対象のうち、位置が `left_out` のものを除いた表。
    pub fn new(plan: &CoveragePlan, left_out: &[usize]) -> KeyMap {
        let mut files: Vec<(u32, u32, PathBuf)> = plan
            .targets
            .iter()
            .enumerate()
            .filter(|(index, _)| !left_out.contains(index))
            .map(|(_, t)| (t.keys.base(), t.keys.lines(), t.path.clone()))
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
        let keys = KeyMap::new(&plan, &[]);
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
    fn primer_writes_the_cache_only_and_workers_only_read_it() {
        let has = |settings: &[OsString], wanted: &str| settings.iter().any(|s| s == wanted);
        let cache = Path::new("/p/.ptest/coverage/opcache");
        let primer = settings(cache, Kind::Primer, MAX_FILES);
        let reader = settings(cache, Kind::Worker, MAX_FILES);

        assert!(has(&primer, "opcache.file_cache_only=1"));
        assert!(has(&primer, "opcache.file_update_protection=0"));
        assert!(has(&reader, "opcache.file_cache_only=0"));
        assert!(has(&reader, "opcache.file_cache_read_only=1"));
        assert!(has(&reader, "opcache.file_update_protection=2"));
        for all in [&primer, &reader] {
            assert!(has(all, "opcache.file_cache=/p/.ptest/coverage/opcache"));
            assert!(has(all, "opcache.jit=disable"));
            assert!(has(all, "opcache.optimization_level=0"));
            assert!(has(all, "opcache.log_verbosity_level=1"));
            assert!(has(all, "opcache.opt_debug_level=0"));
            assert!(has(all, "opcache.record_warnings=1"));
            assert_eq!(all.len(), primer.len());
        }
    }
}
