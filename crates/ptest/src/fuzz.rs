use crate::args::{Format, FuzzArgs};
use crate::{
    CommandResult, StderrSink, code, cpu_count, output, project_root, style, tell_short_tag_files,
    write_all,
};
use ptest_core::problem::{Problem, ProblemKind};
use ptest_runner::fuzz::{self, Stats};
use ptest_runner::run::{RunOptions, Status};
use ptest_runner::share::Share;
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

/// 失敗したテストの再実行コマンド。反例を保存できなければ、同じ失敗が出るとは限らないと添える。
fn rerun_text(saved: bool, command: &str) -> String {
    let note = if saved {
        ""
    } else {
        "   Could not save the counterexample. Rerunning may not reproduce this failure.\n"
    };
    format!("{note}   Rerun: {command}\n")
}

pub fn run(args: &FuzzArgs, start: Instant) -> CommandResult {
    let root = project_root().map_err(|p| vec![p])?;
    // fuzz は分岐の記録を使わないので、埋め込まない
    let mut plan = ptest_core::plan_run_with(
        &root,
        cpu_count(),
        &args.paths,
        args.filter.as_deref(),
        Some((ptest_core::coverage::Instrumentation::Lines, "ptest fuzz")),
    )?;
    for file in &mut plan.files {
        file.tests.retain(|t| t.property.is_some());
    }
    let any_property = plan.files.iter().any(|file| !file.tests.is_empty());
    // ブラウザの操作は1回の試行が遅く、時間内に多くの入力を試せないので、ブラウザテストは対象にしない
    let (files, browser_tests_not_run) =
        ptest_core::without_browser_tests(&plan.config, std::mem::take(&mut plan.files));
    plan.files = files;
    let mut total = 0;
    let mut active = 0;
    for file in &plan.files {
        total += file.tests.len();
        active += file
            .tests
            .iter()
            .filter(|t| t.skip_reason.is_none())
            .count();
    }
    let filtered = !args.paths.is_empty() || args.filter.is_some();
    if filtered && total == 0 {
        let message = if any_property {
            "All matching property tests are in browser.directory, which ptest fuzz does not run. Use ptest run for them."
        } else {
            "No matching property tests. Check the paths and --filter."
        };
        return Err(vec![Problem::new(
            ProblemKind::Filter,
            message.to_owned(),
            vec![],
        )]);
    }
    let seconds = args
        .duration
        .unwrap_or(if filtered && active == 1 { 5 } else { 30 });
    if let Some(coverage) = &plan.coverage {
        tell_short_tag_files(&coverage.short_tag_files);
    }
    let share = plan
        .coverage
        .is_some()
        .then(|| Share::acquire(&root, &plan.config.containers))
        .transpose()
        .map_err(|p| vec![p])?;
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
        known_tests: &plan.test_ids,
        coverage_summary: true,
        version: None,
        share: share.as_ref(),
    };
    let print = |s: &str| write_all(&mut std::io::stdout().lock(), s);
    if args.format == Format::Text {
        print(&format!("Fuzz targets: {total}, time budget: {seconds}s\n"));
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
                    print(&rerun_text(counts.saved, &output::fuzz_command(test)));
                }
                Format::Text => print(&output::test_status_text(paint, test)),
            }
        },
    )
    .map_err(|p| vec![p])?;
    match args.format {
        Format::Jsonl => {
            print(&(output::fuzz_summary(&summary, seconds, stats, browser_tests_not_run) + "\n"))
        }
        Format::Text => {
            print(&format!(
                "{} passed, {} failed, {} skipped, {} not run\nTrials: {} ({} discarded), saved corpus entries: {}\n",
                summary.passed,
                summary.failed,
                summary.skipped,
                summary.not_run,
                stats.trials,
                stats.discarded,
                stats.corpus
            ));
            if browser_tests_not_run > 0 {
                print(&format!(
                    "Browser tests not run: {browser_tests_not_run} (ptest fuzz does not run tests in browser.directory)\n"
                ));
            }
        }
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

    #[test]
    fn rerun_without_a_saved_counterexample_does_not_promise_the_same_failure() {
        assert_eq!(
            rerun_text(true, "ptest fuzz a.php"),
            "   Rerun: ptest fuzz a.php\n"
        );
        let unsaved = rerun_text(false, "ptest fuzz a.php");
        assert!(
            unsaved.contains("may not reproduce this failure"),
            "{unsaved}"
        );
        assert!(
            unsaved.ends_with("   Rerun: ptest fuzz a.php\n"),
            "{unsaved}"
        );
    }
}
