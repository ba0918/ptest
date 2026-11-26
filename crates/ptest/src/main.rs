mod args;
mod output;

use std::io::Write;
use std::num::NonZeroUsize;
use std::process::ExitCode;

use args::{Command, Format, ListArgs};
use ptest_core::problem::{Problem, ProblemKind};

/// 実行前のエラーで終わるときの終了コード。
const EXIT_PRE_RUN_ERROR: u8 = 2;

fn main() -> ExitCode {
    let raw: Vec<_> = std::env::args_os().skip(1).collect();
    match args::parse(&raw) {
        Ok(Command::List(list)) => run_list(&list),
        Err(error) => {
            let problem = Problem::new(ProblemKind::Usage, error.message, Vec::new());
            report_problems(&[problem], error.format);
            ExitCode::from(EXIT_PRE_RUN_ERROR)
        }
    }
}

fn run_list(args: &ListArgs) -> ExitCode {
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => {
            let message = format!(
                "カレントディレクトリを取得できません({error})。プロジェクトのルートで実行してください。"
            );
            let problem = Problem::new(ProblemKind::Config, message, Vec::new());
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let cpu_count = std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
    match ptest_core::list_tests(&root, cpu_count, &args.paths, args.filter.as_deref()) {
        Ok(tests) => {
            let text: String = match args.format {
                Format::Jsonl => tests.iter().map(|t| output::test_line(t) + "\n").collect(),
                Format::Text => tests.iter().map(output::test_text).collect(),
            };
            write_all(&mut std::io::stdout().lock(), &text);
            ExitCode::SUCCESS
        }
        Err(problems) => {
            report_problems(&problems, args.format);
            ExitCode::from(EXIT_PRE_RUN_ERROR)
        }
    }
}

/// 実行前のエラーを出す。JSONL は標準出力に、text は標準エラー出力に出す。
fn report_problems(problems: &[Problem], format: Format) {
    match format {
        Format::Jsonl => {
            let text: String = problems
                .iter()
                .map(|p| output::error_line(p) + "\n")
                .collect();
            write_all(&mut std::io::stdout().lock(), &text);
        }
        Format::Text => {
            let text: String = problems.iter().map(output::error_text).collect();
            write_all(&mut std::io::stderr().lock(), &text);
        }
    }
}

/// 書き込みに失敗しても(パイプが閉じられたなど)、出力先が無いので何もしない。
fn write_all(out: &mut impl Write, text: &str) {
    let _ignored = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}
