//! `ptest setup`: 拡張をビルドして置き、したことを出す。出力は英語で書く。

use std::process::ExitCode;

use ptest_core::setup::{self, Action, ConfigAction, Notice};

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
    let notices = notices_text(&done);
    match args.format {
        Format::Jsonl => {
            write_all(
                &mut std::io::stdout().lock(),
                &(output::setup_line(&done) + "\n"),
            );
            // JSONL の標準出力は setup の行1つにするので、案内は標準エラー出力に出す
            write_all(&mut std::io::stderr().lock(), &notices);
        }
        Format::Text => {
            write_all(
                &mut std::io::stdout().lock(),
                &(setup_text(&done) + &notices),
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// 置いた拡張が使われないことの案内(1件ごとに改行を付ける)。
fn notices_text(done: &setup::Setup) -> String {
    done.notices
        .iter()
        .map(|notice| match notice {
            Notice::LoadedBySettings => "The settings of the configured php already load the ptest extension of this version, so ptest uses that one and built nothing.\n".to_owned(),
            Notice::ConfigExtension(file) => format!(
                "ptest.toml sets extension = {}, so ptest uses that file instead of the extension placed by ptest setup. Remove that setting to use the placed one.\n",
                ptest_core::problem::path_text(file)
            ),
        })
        .collect()
}

/// text 形式の出力(末尾に改行を含む)。
fn setup_text(done: &setup::Setup) -> String {
    let mut text = match (&done.extension.path, done.extension.action) {
        (Some(path), Action::Built) => format!(
            "Built the ptest extension for the configured php: {}\n",
            ptest_core::problem::path_text(path)
        ),
        (Some(path), Action::Unchanged) => format!(
            "The ptest extension for the configured php is up to date: {}\n",
            ptest_core::problem::path_text(path)
        ),
        (None, _) => String::new(),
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
