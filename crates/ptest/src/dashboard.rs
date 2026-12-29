//! `ptest dashboard`: 保存したカバレッジと `ptest mutate` の結果を、手元の HTTP サーバーでコードの上に重ねて見せる。
//! テストは実行せず、何も書かない。

mod coverage;
mod detail;
mod file;
mod highlight;
mod list;
mod model;
mod models;
mod page;
mod progress;
mod server;
mod stamp;

use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;

use ptest_core::problem::{Problem, ProblemKind};

use crate::args::DashboardArgs;
use crate::{CommandResult, project_root, write_all};
use models::Models;

pub fn run(args: &DashboardArgs) -> CommandResult {
    // 最初の内容を作っている間に止めても、同じ終わり方にする
    exit_on_signals().map_err(|error| vec![signal_problem(&error)])?;
    let root = project_root().map_err(|p| vec![p])?;
    let models = Models::new(root);
    progress::while_starting(&models);
    let problems = models.problems();
    if !problems.is_empty() {
        return Err(problems);
    }
    crate::tell_short_tag_files(&models.short_tag_files());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, args.port.unwrap_or(0)))
        .and_then(|listener| Ok((listener.local_addr()?.port(), listener)));
    let (port, listener) = listener.map_err(|error| vec![port_problem(args.port, &error)])?;
    write_all(
        &mut std::io::stdout().lock(),
        &format!("Dashboard: http://127.0.0.1:{port}/\nPress Ctrl-C to stop.\n"),
    );
    server::serve(&listener, port, &Arc::new(models))
}

/// SIGINT か SIGTERM が届いたら、何をしていても、終了コード 0 で終わる。
fn exit_on_signals() -> std::io::Result<()> {
    use signal_hook::consts::{SIGINT, SIGTERM};
    let (mut read, write) = std::os::unix::net::UnixStream::pair()?;
    for signal in [SIGINT, SIGTERM] {
        signal_hook::low_level::pipe::register(signal, write.try_clone()?)?;
    }
    std::thread::Builder::new().spawn(move || {
        // 読み終えられない失敗でも、待ち続けられないので終わる
        let _ignored = std::io::Read::read_exact(&mut read, &mut [0]);
        std::process::exit(0);
    })?;
    Ok(())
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
