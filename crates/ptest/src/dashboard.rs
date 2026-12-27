//! `ptest dashboard`: 保存したカバレッジと `ptest mutate` の結果を、手元の HTTP サーバーでコードの上に重ねて見せる。
//! テストは実行せず、何も書かない。

mod detail;
mod file;
mod highlight;
mod list;
mod model;
mod page;
mod server;

use std::net::{Ipv4Addr, TcpListener};
use std::process::ExitCode;
use std::sync::Arc;

use ptest_core::problem::{Problem, ProblemKind};

use crate::args::DashboardArgs;
use crate::{CommandResult, project_root, write_all};
use model::Models;

pub fn run(args: &DashboardArgs) -> CommandResult {
    let root = project_root().map_err(|p| vec![p])?;
    let models = Models::new(root);
    let first = models.current()?;
    crate::tell_short_tag_files(&first.short_tag_files);
    drop(first);
    let stopped = stop_signals().map_err(|error| vec![signal_problem(&error)])?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, args.port.unwrap_or(0)))
        .and_then(|listener| Ok((listener.local_addr()?.port(), listener)));
    let (port, listener) = listener.map_err(|error| vec![port_problem(args.port, &error)])?;
    let models = Arc::new(models);
    std::thread::spawn(move || server::serve(&listener, port, &models));
    write_all(
        &mut std::io::stdout().lock(),
        &format!("Dashboard: http://127.0.0.1:{port}/\nPress Ctrl-C to stop.\n"),
    );
    wait(stopped);
    Ok(ExitCode::SUCCESS)
}

/// SIGINT か SIGTERM が届くと1バイト読めるもの。
fn stop_signals() -> std::io::Result<std::os::unix::net::UnixStream> {
    use signal_hook::consts::{SIGINT, SIGTERM};
    let (read, write) = std::os::unix::net::UnixStream::pair()?;
    for signal in [SIGINT, SIGTERM] {
        signal_hook::low_level::pipe::register(signal, write.try_clone()?)?;
    }
    Ok(read)
}

fn wait(mut stopped: std::os::unix::net::UnixStream) {
    use std::io::Read;
    // 読み終えられない失敗でも、待ち続けられないので終わる
    let _ignored = stopped.read_exact(&mut [0]);
}

fn signal_problem(error: &std::io::Error) -> Problem {
    Problem::new(
        ProblemKind::Internal,
        format!("Cannot prepare to stop on Ctrl-C ({error})."),
        Vec::new(),
    )
}

fn port_problem(port: Option<u16>, error: &std::io::Error) -> Problem {
    let message = match port {
        Some(port) => format!(
            "Cannot listen on 127.0.0.1:{port} ({error}). Specify another --port, or omit --port to use a free one."
        ),
        None => format!("Cannot listen on 127.0.0.1 ({error})."),
    };
    Problem::new(ProblemKind::Usage, message, Vec::new())
}
