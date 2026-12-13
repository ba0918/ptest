use crate::args::{Format, FuzzArgs};
use crate::{
    CommandResult, StderrSink, code, cpu_count, output, project_root, style, tell_short_tag_files,
    write_all,
};
use ptest_core::problem::{Problem, ProblemKind};
use ptest_runner::fuzz::{self, Stats};
use ptest_runner::run::{RunOptions, Status};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn exit(passed: usize, failed: usize, not_run: usize) -> u8 {
    if failed > 0 {
        1
    } else if passed == 0 && not_run > 0 {
        2
    } else {
        0
    }
}

pub fn run(args: &FuzzArgs, start: Instant) -> CommandResult {
    let root = project_root().map_err(|p| vec![p])?;
    let mut plan = ptest_core::plan_run(
        &root,
        cpu_count(),
        &args.paths,
        args.filter.as_deref(),
        true,
    )?;
    let mut total = 0;
    let mut active = 0;
    for file in &mut plan.files {
        file.tests.retain(|t| t.property.is_some());
        total += file.tests.len();
        active += file
            .tests
            .iter()
            .filter(|t| t.skip_reason.is_none())
            .count();
    }
    let filtered = !args.paths.is_empty() || args.filter.is_some();
    if filtered && total == 0 {
        return Err(vec![Problem::new(
            ProblemKind::Filter,
            "対象の PBT のテストがありません。パスと --filter を確認してください。".to_owned(),
            vec![],
        )]);
    }
    let seconds = args
        .duration
        .unwrap_or(if filtered && active == 1 { 5 } else { 30 });
    if let Some(coverage) = &plan.coverage {
        tell_short_tag_files(coverage);
    }
    let options = RunOptions {
        root: &root,
        config: &plan.config,
        php: &plan.php,
        workers: args.workers.unwrap_or(plan.config.workers),
        preparation: cpu_count(),
        fail_fast: false,
        output: Arc::new(StderrSink { live: None }),
        coverage: plan.coverage.as_ref(),
        load_extension: plan.extension.as_ref().and_then(|e| e.load.as_deref()),
        watch: None,
        seed: ptest_runner::property::random_seed(),
        seed_fixed: false,
        pbt_tests: &plan.pbt_tests,
    };
    let print = |s: &str| write_all(&mut std::io::stdout().lock(), s);
    if args.format == Format::Text {
        print(&format!("探索対象 {total} 件、時間枠 {seconds}秒\n"));
    }
    let mut stats = Stats::default();
    let paint = style::Paint { color: false };
    let mut sources = code::Sources::default();
    let summary = fuzz::run(
        &options,
        &plan.files,
        || start.elapsed(),
        Duration::from_secs(seconds),
        &mut |test, counts| {
            stats.trials += counts.trials;
            stats.discarded += counts.discarded;
            stats.corpus += counts.corpus;
            match args.format {
                Format::Jsonl => print(&(output::fuzz_line(test, counts) + "\n")),
                Format::Text if test.status == Status::Failed => {
                    print(&output::failed_test_text(paint, &mut sources, test));
                    if !counts.saved {
                        print("   反例を保存できませんでした。\n");
                    }
                    print(&format!("   再実行: {}\n", output::fuzz_command(test)));
                }
                Format::Text => print(&output::test_status_text(paint, test)),
            }
        },
    )
    .map_err(|p| vec![p])?;
    match args.format {
        Format::Jsonl => print(&(output::fuzz_summary(&summary, seconds, stats) + "\n")),
        Format::Text => print(&format!(
            "成功 {} 件、失敗 {} 件、スキップ {} 件、未実行 {} 件\n試行 {} 回（うち破棄 {} 回）、保存したコーパス {} 件\n",
            summary.passed,
            summary.failed,
            summary.skipped,
            summary.not_run,
            stats.trials,
            stats.discarded,
            stats.corpus
        )),
    }
    Ok(ExitCode::from(exit(
        summary.passed,
        summary.failed,
        summary.not_run,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_success_is_valid_but_only_discards_are_not() {
        assert_eq!(exit(1, 0, 2), 0);
        assert_eq!(exit(0, 0, 2), 2);
        assert_eq!(exit(0, 1, 2), 1);
        assert_eq!(exit(0, 0, 0), 0);
    }
}
