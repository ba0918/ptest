//! 検査のための、同じマシンの `php -S`(cli-server)。検査でビルドした ptest の拡張を読み込ませ、`ptest.share` に
//! プロジェクトの `.ptest/share/<名前>` を渡して起動する。落とすとプロセスのグループごと止める
//! (`PHP_CLI_SERVER_WORKERS` のサーバーは子のプロセスを持つ)。

use std::net::{TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// 起動の仕方。
pub struct Options<'a> {
    /// `[[containers]]` の名前(`.ptest/share/` の下のディレクトリ)。
    pub name: &'a str,
    /// `PHP_CLI_SERVER_WORKERS`。`None` なら付けない(プロセス1つ)。
    pub workers: Option<u32>,
    /// ptest の拡張を読み込ませるか。
    pub extension: bool,
    /// php に足す `-d` の設定(`名前=値`)。
    pub settings: &'a [&'a str],
}

pub struct Server {
    child: Child,
    /// `http://127.0.0.1:<port>`。
    pub url: String,
}

impl Server {
    /// 起動したプロセス(`PHP_CLI_SERVER_WORKERS` のサーバーでは、他のプロセスを fork した最初のプロセス)の ID。
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// `root` をカレントディレクトリにして、`router` を振り分けのスクリプトにした `php -S` を起動し、接続を
    /// 受け付けるまで待つ。
    pub fn start(root: &Path, router: &str, options: &Options<'_>) -> Server {
        Server::launch(root, Some(router), options)
    }

    /// [`Server::start`] と同じで、振り分けのスクリプトを使わず、`root` の下のファイルをそのまま配る。
    pub fn serving_root(root: &Path, options: &Options<'_>) -> Server {
        Server::launch(root, None, options)
    }

    fn launch(root: &Path, router: Option<&str>, options: &Options<'_>) -> Server {
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .expect("空いているポートがある")
            .port();
        let mut command = Command::new("php");
        if options.extension {
            command.arg("-d").arg(format!(
                "extension={}",
                crate::support::extension().display()
            ));
        }
        command.arg("-d").arg(format!(
            "ptest.share={}",
            root.join(".ptest/share").join(options.name).display()
        ));
        // OPcache は、変えてから 2 秒たたないファイルを覚えない(opcache.file_update_protection)。検査が書いた
        // ばかりのソースも覚えさせて、OPcache が効いた状態で動かす
        command.args(["-d", "opcache.file_update_protection=0"]);
        for setting in options.settings {
            command.args(["-d", setting]);
        }
        command
            .args(["-S", &format!("127.0.0.1:{port}")])
            .args(router)
            .current_dir(root)
            .env("XDEBUG_MODE", "off")
            .env_remove("PHP_CLI_SERVER_WORKERS")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        if let Some(workers) = options.workers {
            command.env("PHP_CLI_SERVER_WORKERS", workers.to_string());
        }
        let child = command.spawn().expect("php -S を起動できる");
        let server = Server {
            child,
            url: format!("http://127.0.0.1:{port}"),
        };
        let started = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "php -S が接続を受け付けない"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        server
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ignored = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", self.child.id())])
            .status();
        let _ignored = self.child.wait();
    }
}
