//! `ptest setup`: 拡張をビルドして置き、したことを出す。出力は英語で書く。

use std::process::ExitCode;

use ptest_core::setup::{self, Action, ConfigAction};

use crate::args::{Format, SetupArgs};
use crate::{CommandResult, cpu_count, output, project_root, write_all};

pub(crate) fn run(args: &SetupArgs) -> CommandResult {
    let root = project_root().map_err(|p| vec![p])?;
    let done = setup::run(&root, cpu_count(), args.output.as_deref())?;
    // PHPStan と IDE が、ptest setup の直後から .ptest/lib/current でライブラリを読めるようにする。--output
    // では、そのファイルの他に何も作らない
    if args.output.is_none() {
        ptest_runner::library::export(&root).map_err(|e| vec![e.problem()])?;
    }
    let text = match args.format {
        Format::Jsonl => output::setup_line(&done) + "\n",
        Format::Text => setup_text(&done),
    };
    write_all(&mut std::io::stdout().lock(), &text);
    Ok(ExitCode::SUCCESS)
}

/// text 形式の出力(末尾に改行を含む)。
fn setup_text(done: &setup::Setup) -> String {
    let path = ptest_core::problem::path_text(&done.extension.path);
    let mut text = match done.extension.action {
        Action::Built => format!("Built the ptest extension for the configured php: {path}\n"),
        Action::Unchanged => {
            format!("The ptest extension for the configured php is up to date: {path}\n")
        }
    };
    text.push_str(match done.config_file {
        Some(ConfigAction::Created) => {
            "Created ptest.toml with every setting commented out at its default value.\n"
        }
        Some(ConfigAction::Unchanged) => "Left the existing ptest.toml as it is.\n",
        None => "",
    });
    text
}
