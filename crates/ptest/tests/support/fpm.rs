//! 検査のための、同じマシンの php-fpm。検査でビルドした ptest の拡張と `ptest.share` を `php-fpm -d` で渡し、
//! Unix ソケットで待たせる(Web サーバーは使わない)。落とすとプロセスのグループごと止める。
//!
//! `php-fpm` が無い環境では、検査を飛ばす。環境変数 `PTEST_TEST_REQUIRE_PHP_FPM` が `1` のとき(CI のイメージ)は、
//! 飛ばさずに失敗させる。

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 検査のテストがサーバーにリクエストを送るための PHP のファイル。プロジェクトのルートに `client.php` として置く。
pub const CLIENT: &str = include_str!("../fixtures/client.php");

/// プロセスが2つの `static` のプール。
pub const STATIC_2: &[&str] = &["pm = static", "pm.max_children = 2"];

/// 起動の仕方。
pub struct Options<'a> {
    /// プールの設定の行。`pm` を含む。
    pub pool: &'a [&'a str],
    /// `php-fpm -d` に渡す設定(`名前=値`)。
    pub settings: &'a [String],
    /// conf.d の ini として読み込ませるファイルの中身。
    pub ini: Option<&'a str>,
}

pub struct Fpm {
    child: Child,
    /// 設定、ソケット、標準エラー出力のファイルの置き場。消えないように持つ。
    dir: tempfile::TempDir,
}

/// 検査に使う `php-fpm` があるか。無ければ、飛ばすことを標準エラー出力に書く(`PTEST_TEST_REQUIRE_PHP_FPM` が `1`
/// なら失敗させる)。拡張は `php` のヘッダーでビルドするので、`php` と違うバージョンの `php-fpm` は使えない。
pub fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    let found = *AVAILABLE.get_or_init(|| {
        let version = |command: &str| {
            let output = Command::new(command)
                .args(["-d", "display_startup_errors=0", "-v"])
                .output()
                .ok()?;
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let version = text.lines().find_map(|l| l.strip_prefix("PHP "))?;
            Some((
                version.split_whitespace().next()?.to_owned(),
                version.contains("(ZTS"),
            ))
        };
        version("php-fpm").is_some_and(|fpm| Some(fpm) == version("php"))
    });
    if found {
        return true;
    }
    assert!(
        std::env::var_os("PTEST_TEST_REQUIRE_PHP_FPM").is_none_or(|v| v != "1"),
        "PTEST_TEST_REQUIRE_PHP_FPM=1 だが、php と同じバージョンの php-fpm が無い"
    );
    eprintln!("php と同じバージョンの php-fpm が無いので、php-fpm 越しの検査を飛ばす");
    false
}

/// 満杯にしてよいファイルシステムの容量の上限(バイト)。Docker のコンテナの `/dev/shm`(既定で 64 MiB)より
/// 小さくする。
pub const SMALL_TMPFS_MAX: u64 = 32 << 20;

/// 満杯にする検査だけが使う、小さい tmpfs の場所。環境変数 `PTEST_TEST_SMALL_TMPFS` で渡す(scripts/in-image.sh が
/// 用意する)。無ければ、飛ばすことを標準エラー出力に書く(`PTEST_TEST_REQUIRE_PHP_FPM` が `1` なら失敗させる)。
/// 誤って渡された普通のディレクトリを満杯にしないように、容量が [`SMALL_TMPFS_MAX`] 以下の tmpfs のマウント
/// ポイントでなければ、何も書く前に失敗させる。
pub fn small_tmpfs() -> Option<PathBuf> {
    let found = std::env::var_os("PTEST_TEST_SMALL_TMPFS").map(PathBuf::from);
    if found.is_none() {
        assert!(
            std::env::var_os("PTEST_TEST_REQUIRE_PHP_FPM").is_none_or(|v| v != "1"),
            "PTEST_TEST_REQUIRE_PHP_FPM=1 だが、PTEST_TEST_SMALL_TMPFS が無い"
        );
        eprintln!("PTEST_TEST_SMALL_TMPFS が無いので、満杯の tmpfs の検査を飛ばす");
    }
    if let Some(dir) = &found {
        assert_small_tmpfs(dir);
    }
    found
}

fn assert_small_tmpfs(dir: &Path) {
    /// Linux の `TMPFS_MAGIC`
    const TMPFS: u64 = 0x0102_1994;
    let device = |path: &Path| {
        let metadata = fs::metadata(path).expect("PTEST_TEST_SMALL_TMPFS のディレクトリがある");
        std::os::unix::fs::MetadataExt::dev(&metadata)
    };
    let found = rustix::fs::statfs(dir).expect("ファイルシステムを調べられる");
    // tmpfs の `size=0` は上限なしで、容量は 0 になる
    let capacity = found.f_blocks as u64 * found.f_bsize as u64;
    assert!(
        found.f_type as u64 == TMPFS
            && device(dir) != device(&dir.join(".."))
            && (1..=SMALL_TMPFS_MAX).contains(&capacity),
        "PTEST_TEST_SMALL_TMPFS の {} は、容量が {SMALL_TMPFS_MAX} バイト以下の tmpfs のマウントポイントではない。\
         満杯にするので、この検査だけが使う小さい tmpfs を渡す",
        dir.display()
    );
}

/// 拡張を読み込ませ、`ptest.share` にプロジェクトの `.ptest/share/web` を渡す設定。
pub fn instrumented(root: &Path) -> Vec<String> {
    vec![extension(), share(&root.join(".ptest/share/web"))]
}

pub fn extension() -> String {
    format!("extension={}", crate::support::extension().display())
}

pub fn share(dir: &Path) -> String {
    format!("ptest.share={}", dir.display())
}

/// 検査を root で実行しているか。
pub fn is_root() -> bool {
    fs::metadata("/proc/self").is_ok_and(|m| std::os::unix::fs::MetadataExt::uid(&m) == 0)
}

impl Fpm {
    /// 起動して、プールの始めのプロセスが揃うまで待ち、`root` の `server-url` に場所を書く。
    pub fn start(root: &Path, options: &Options<'_>) -> Fpm {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let config = dir.path().join("fpm.conf");
        let log = dir.path().join("stderr");
        let mut text = format!(
            "[global]\nerror_log = /proc/self/fd/2\ndaemonize = no\n[www]\nlisten = {}\ncatch_workers_output = yes\ndecorate_workers_output = no\n",
            dir.path().join("sock").display()
        );
        for line in options.pool {
            text.push_str(line);
            text.push('\n');
        }
        fs::write(&config, text).expect("書ける");
        let mut command = Command::new("php-fpm");
        // 利用者が root なら、それを許す指定が要る
        if is_root() {
            command.arg("-R");
        }
        command
            .arg("-y")
            .arg(&config)
            // 検査が書いたばかりのソースも OPcache に覚えさせる(support/server.rs と同じ)。php のログは
            // 標準エラー出力に出す
            .args(["-d", "opcache.file_update_protection=0"])
            .args(["-d", "fastcgi.logging=0"]);
        for setting in options.settings {
            command.args(["-d", setting]);
        }
        if let Some(ini) = options.ini {
            let scan = dir.path().join("conf.d");
            fs::create_dir(&scan).expect("ディレクトリを作れる");
            fs::write(scan.join("ptest.ini"), ini).expect("書ける");
            // 空の要素は、php の既定の conf.d を指す
            command.env("PHP_INI_SCAN_DIR", format!(":{}", scan.display()));
        }
        let stderr = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .expect("ファイルを作れる");
        let child = command
            .env("XDEBUG_MODE", "off")
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr)
            .process_group(0)
            .spawn()
            .expect("php-fpm を起動できる");
        let mut fpm = Fpm { child, dir };
        let started = Instant::now();
        // 接続を受け付けるのは、始めのプロセスが揃う前である。揃った後の行を待つ
        while !fpm.stderr().contains("ready to handle connections") {
            let ended = fpm.child.try_wait().expect("調べられる").is_some();
            assert!(
                !ended && started.elapsed() < Duration::from_secs(10),
                "php-fpm が起動しない: {}",
                fpm.stderr()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        fs::write(
            root.join("server-url"),
            format!("unix://{}", fpm.dir.path().join("sock").display()),
        )
        .expect("書ける");
        fpm
    }

    /// 標準エラー出力(php-fpm のログと、php のログ)。
    pub fn stderr(&self) -> String {
        fs::read_to_string(self.log()).unwrap_or_default()
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("stderr")
    }
}

impl Drop for Fpm {
    fn drop(&mut self) {
        let _ignored = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", self.child.id())])
            .status();
        let _ignored = self.child.wait();
    }
}
