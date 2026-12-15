use super::*;
use ptest_runner::{
    fuzz,
    run::{RunOptions, Status, Summary},
    worker::CollectedOutput,
};
use std::num::NonZeroUsize;
use std::sync::Arc;

impl Project {
    /// 試行が書いた経過秒数で次の開始判定を行う。
    fn scheduled(&self) -> (Summary, Vec<(Status, fuzz::Stats)>) {
        self.seeded(0)
    }

    fn seeded(&self, seed: u64) -> (Summary, Vec<(Status, fuzz::Stats)>) {
        fs::copy(support::extension(), self.root().join("ptest.so")).expect("拡張を置ける");
        fs::write(self.root().join("ptest.toml"), "extension = 'ptest.so'\n")
            .expect("設定を書ける");
        let one = NonZeroUsize::MIN;
        let plan =
            ptest_core::plan_run(self.root(), one, &[], None, true).expect("計装と発見ができる");
        let options = RunOptions {
            root: self.root(),
            config: &plan.config,
            php: &plan.php,
            workers: one,
            preparation: one,
            fail_fast: false,
            output: Arc::new(CollectedOutput::default()),
            coverage: plan.coverage.as_ref(),
            load_extension: plan.extension.as_ref().and_then(|e| e.load.as_deref()),
            watch: None,
            seed,
            seed_fixed: false,
            pbt_tests: &plan.pbt_tests,
            known_tests: &plan.test_ids,
            coverage_summary: true,
            version: None,
            share: None,
        };
        let clock = || {
            Duration::from_secs(
                fs::read_to_string(self.root().join("elapsed"))
                    .expect("経過秒数を読める")
                    .parse()
                    .expect("整数の秒数"),
            )
        };
        let mut tests = vec![];
        let summary = fuzz::run(
            &options,
            &plan.files,
            clock,
            Duration::from_secs(30),
            &mut |outcome, stats| tests.push((outcome.status, stats)),
        )
        .expect("探索が完了する");
        (summary, tests)
    }

    fn fuzz(&self, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.args(["fuzz", "--format", "jsonl"]).args(args);
        self.run_command(command, &[])
    }
}

#[test]
fn failure_completed_at_expiry_is_saved_without_starting_a_shrink_candidate() {
    let p = Project::new().file("elapsed", "0").tests(
        "A",
        r#"
        #[Test] function late(\Ptest\Draw $d): void {
            $d->int(0, 9);
            file_put_contents('attempts', 'x', FILE_APPEND);
            file_put_contents('elapsed', '30');
            fail('late');
        }
    "#,
    );
    let (summary, tests) = p.scheduled();
    assert_eq!(summary.failed, 1);
    assert!(tests[0].1.saved);
    assert_eq!(
        fs::read_to_string(p.root().join("attempts")).expect("試行を記録した"),
        "x"
    );
}

#[test]
fn trials_finishing_after_their_share_count_and_expiry_prevents_new_starts() {
    let p = Project::new().file("elapsed", "0").tests(
        "A",
        r#"
        #[Test] function first(\Ptest\Draw $d): void {
            file_put_contents('elapsed', '10');
            assert_true(true);
        }
        #[Test] function second(\Ptest\Draw $d): void {
            \Ptest\cleanup(fn() => file_put_contents('elapsed', '31'));
            assert_true(true);
        }
        #[Test] function third(\Ptest\Draw $d): void { fail('late'); }
    "#,
    );
    let (summary, tests) = p.scheduled();
    assert_eq!((summary.passed, summary.not_run, summary.failed), (2, 1, 0));
    assert_eq!(
        tests.iter().map(|t| t.1.trials).collect::<Vec<_>>(),
        [1, 1, 0]
    );
    assert_eq!(tests[2].0, Status::NotRun);
    let (expired, tests) = p.scheduled();
    assert_eq!((expired.passed, expired.not_run), (0, 3));
    assert!(tests.iter().all(|t| t.0 == Status::NotRun));
}

#[test]
fn discards_do_not_clear_the_failure_or_count_as_a_pass() {
    let p = Project::new().file("elapsed", "0").tests(
        "A",
        r#"
        #[Test, \Ptest\Runs(1)] function discard(\Ptest\Draw $d): void {
            static $i = 0;
            if (++$i === 12) { file_put_contents('elapsed', '30'); }
            $n = $d->int(0, 9);
            if (!file_exists('discard')) { fail('original'); }
            file_put_contents('order', (string)$n, FILE_APPEND);
            $d->assume(false);
        }
    "#,
    );
    assert_eq!(p.scheduled().0.failed, 1);
    let p = p.file("discard", "");
    let (summary, tests) = p.scheduled();
    assert_eq!((summary.passed, summary.not_run, summary.failed), (0, 1, 0));
    assert_eq!((tests[0].1.trials, tests[0].1.discarded), (12, 12));
    let p = p.file("elapsed", "0");
    p.scheduled();
    let order = fs::read_to_string(p.root().join("order")).expect("再実行順を記録した");
    assert_eq!(&order[..1], "0");
    assert_eq!(&order[12..13], "0");
}

#[test]
fn new_generation_and_mutation_follow_replay_and_recompute_hits() {
    let p = Project::new()
        .file("elapsed", "0")
        .file("src/digits.php", super::pbt::DIGITS)
        .tests(
            "A",
            r#"
        require_once __DIR__ . '/../src/digits.php';
        #[Test] function mutate(\Ptest\Draw $d): void {
            static $i = 0;
            $n = $d->int(0, 9);
            file_put_contents('order', (string)$n, FILE_APPEND);
            assert_eq($n, \digit($n));
            if (++$i === (file_exists('again') ? 3 : 1)) { file_put_contents('elapsed', '30'); }
        }
    "#,
        );
    assert_eq!(p.seeded(1).1[0].1.corpus, 1);
    let p = p.file("again", "").file("elapsed", "0");
    let (_, tests) = p.scheduled();
    let order = fs::read_to_string(p.root().join("order")).expect("入力順を記録した");
    assert_eq!(order.len(), 4);
    assert_eq!(&order[0..1], &order[1..2]);
    assert_ne!(&order[1..2], &order[3..]);
    assert!(tests[0].1.corpus >= 2);
}

#[test]
fn selects_properties_only_and_distinguishes_skipped_from_filtered_out() {
    let p = Project::new().tests(
        "A",
        r#"
        #[Test] function plain(): void { fail('ordinary'); }
        #[Test, Skip('later')] function later(\Ptest\Draw $d): void { fail('skip'); }
    "#,
    );
    let run = p.fuzz(&["tests/A.php"]);
    run.assert_passed(0);
    assert_eq!(run.summary()["total"], 1);
    assert_eq!(run.summary()["skipped"], 1);
    assert_eq!(run.lines[0]["status"], "skipped");
    let empty = p.fuzz(&["--filter", "plain"]);
    assert_eq!(empty.code, Some(2));
    assert_eq!(empty.lines[0]["kind"], "filter");
}

#[test]
fn failures_continue_and_replay_before_generation_without_touching_run_data() {
    use ptest_runner::seeds::Seeds;
    let p = Project::new()
        .file("elapsed", "0")
        .file("src/digits.php", super::pbt::DIGITS)
        .tests(
            "A",
            r#"
        require_once __DIR__ . '/../src/digits.php';
        #[Test, Isolated] function first(\Ptest\Draw $d): void {
            $n = $d->int(0, 9, 'n');
            assert_true(\digit($n) < 3);
        }
        #[Test] function second(\Ptest\Draw $d): void { $d->bool(); fail('second'); }
        #[Test] function crash(\Ptest\Draw $d): void { exit(3); }
    "#,
        );
    let covered = p.coverage().covered;
    assert!(!covered.is_empty());
    let seeds = Seeds::load(p.root());
    assert!(seeds.get("T\\A\\first").is_some());
    assert_eq!(p.scheduled().0.failed, 3);
    let run = p.fuzz(&["--workers", "1", "--duration", "2s"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["failed"], 3);
    assert_eq!(run.summary()["workers"], 1);
    let failures = run.failures();
    let first = &failures["T\\A\\first"]["property"];
    assert_eq!(first["counterexample"][0]["value"], "3");
    assert_eq!(first["saved"], true);
    assert!(first.get("seed").is_none());
    assert!(
        first["rerun"]
            .as_str()
            .expect("再実行コマンド")
            .contains("ptest fuzz")
    );
    assert_eq!(failures["T\\A\\crash"]["property"]["saved"], false);
    assert_eq!(failures["T\\A\\crash"]["failures"][0]["kind"], "crash");
    let replay = p.fuzz(&["--filter", "first"]);
    assert_eq!(replay.summary()["trials"], 1);
    assert_eq!(replay.summary()["duration_secs"], 5);
    assert_eq!(
        replay.lines[0]["property"]["counterexample"],
        first["counterexample"]
    );
    let mut text = Command::new(env!("CARGO_BIN_EXE_ptest"));
    text.args(["fuzz", "--workers", "1"]);
    let (code, out, _) = p.execute(text, &[]);
    assert_eq!(code, Some(1));
    for failure in failures.values() {
        assert!(
            out.contains(failure["id"].as_str().expect("テスト ID")),
            "{out}"
        );
        assert!(
            out.contains(
                failure["property"]["rerun"]
                    .as_str()
                    .expect("再実行コマンド")
            ),
            "{out}"
        );
    }
    assert_eq!(run.summary()["duration_secs"], 2);
    assert_eq!(Seeds::load(p.root()), seeds);
    assert_eq!(p.saved(), covered);
}

#[test]
fn damaged_saved_input_aborts_before_generation_and_is_not_overwritten() {
    let p = Project::new().tests(
        "A",
        r#"
        #[Test] function t(\Ptest\Draw $d): void {
            file_put_contents('attempted', 'yes');
            $d->bool();
            fail('broken');
        }
    "#,
    );
    assert_eq!(p.fuzz(&[]).lines[0]["property"]["saved"], true);
    fs::remove_file(p.root().join("attempted")).expect("試行の記録を消せる");
    let dir = p.root().join(".ptest/fuzz");
    for entry in fs::read_dir(dir).expect("保存先がある") {
        let path = entry.expect("保存した入力").path();
        if path.is_file() {
            fs::write(path, []).expect("書き込みが途中で止まった状態にする");
        }
    }
    let run = p.fuzz(&[]);
    assert_eq!(run.code, Some(2), "{}", run.stdout);
    assert_eq!(run.lines[0]["type"], "error");
    assert!(!p.root().join("attempted").exists());
    assert_eq!(p.fuzz(&[]).code, Some(2));
}

#[test]
fn a_read_error_reports_the_other_workers_failure_without_another_save() {
    let p = Project::new().tests(
        "A",
        r#"
        #[Test] function busy(\Ptest\Draw $d): void {
            static $first = true;
            $d->bool();
            if (!$first) {
                fclose(fopen('shrinking', 'w'));
                fopen('hold', 'r');
            }
            $first = false;
            fail('original');
        }
        #[Test] function finish(\Ptest\Draw $d): void {
            fclose(fopen('shrinking', 'r'));
            exit(3);
        }
        #[Test] function damaged(\Ptest\Draw $d): void { $d->bool(); fail('broken'); }
    "#,
    );
    let initial = p.fuzz(&["--filter", "damaged"]);
    assert_eq!(initial.lines[0]["property"]["saved"], true);
    let dir = p.root().join(".ptest/fuzz");
    for entry in fs::read_dir(&dir).expect("保存先がある") {
        let path = entry.expect("保存した入力").path();
        if path.is_file() {
            fs::write(path, []).expect("書き込みが途中で止まった状態にする");
        }
    }
    assert!(
        Command::new("mkfifo")
            .current_dir(p.root())
            .args(["shrinking", "hold"])
            .status()
            .expect("ワーカーの同期用 FIFO を作れる")
            .success()
    );
    let run = p.fuzz(&["--workers", "2"]);
    assert_eq!(run.code, Some(2), "{}", run.stdout);
    let failures = run.failures();
    assert_eq!(failures.len(), 2, "{}", run.stdout);
    let busy = &failures["T\\A\\busy"];
    assert_eq!(busy["failures"][0]["message"], "original");
    assert_eq!(busy["property"]["saved"], false);
    assert_eq!(
        busy["property"]["counterexample"]
            .as_array()
            .expect("反例")
            .len(),
        1
    );
    assert_eq!(run.lines.len(), 3);
    assert_eq!(run.lines[2]["type"], "error");
    for entry in fs::read_dir(dir).expect("保存先がある") {
        let path = entry.expect("保存した入力").path();
        if path.is_file() {
            assert!(fs::read(path).expect("保存先を読める").is_empty());
        }
    }
}

#[test]
fn a_save_error_reports_the_other_workers_failure_in_mid_shrink() {
    let p = Project::new().tests(
        "A",
        r#"
        #[Test] function busy(\Ptest\Draw $d): void {
            static $first = true;
            $d->bool();
            if (!$first) {
                fclose(fopen('shrinking', 'w'));
                fopen('hold', 'r');
            }
            $first = false;
            fail('original');
        }
        #[Test] function cannotSave(\Ptest\Draw $d): void {
            fclose(fopen('shrinking', 'r'));
            touch('.ptest/fuzz');
            fail('other');
        }
    "#,
    );
    assert!(
        Command::new("mkfifo")
            .current_dir(p.root())
            .args(["shrinking", "hold"])
            .status()
            .expect("ワーカーの同期用 FIFO を作れる")
            .success()
    );
    let run = p.fuzz(&["--workers", "2"]);
    assert_eq!(run.code, Some(2), "{}", run.stdout);
    let failures = run.failures();
    assert_eq!(failures.len(), 2, "{}", run.stdout);
    for failure in failures.values() {
        assert_eq!(failure["property"]["saved"], false);
        assert_eq!(failure["failures"][0]["kind"], "assertion");
    }
    assert_eq!(failures["T\\A\\busy"]["failures"][0]["message"], "original");
    assert_eq!(run.lines.len(), 3);
    assert_eq!(run.lines[2]["type"], "error");
}

#[test]
fn a_failed_save_reports_the_counterexample_before_aborting() {
    let p = Project::new().tests(
        "A",
        "#[Test] function t(\\Ptest\\Draw $d): void { $d->bool(); touch('.ptest/fuzz'); fail('broken'); }",
    );
    let run = p.fuzz(&[]);
    assert_eq!(run.code, Some(2));
    assert_eq!(run.lines[0]["property"]["saved"], false);
    assert_eq!(run.lines[0]["failures"][0]["kind"], "assertion");
    assert_eq!(run.lines[1]["type"], "error");
}

#[test]
fn rerun_selects_the_same_test_in_a_non_utf8_path() {
    use std::os::unix::ffi::OsStrExt;
    let p = Project::new()
        .tests(
            "A",
            "#[Test] function check(\\Ptest\\Draw $d): void { fail('original'); }",
        )
        .file(
            "tests/other.php",
            &format!(
                "{}#[Test] function checkMore(\\Ptest\\Draw $d): void {{ fail('other'); }}",
                HEADER.replace("namespace T;", "namespace T\\A;")
            ),
        );
    let dir = p.root().join(std::ffi::OsStr::from_bytes(b"a '\xff"));
    fs::create_dir_all(dir.join("sub")).expect("ディレクトリを作れる");
    std::os::unix::fs::symlink(dir.join("sub"), p.root().join("link")).expect("リンクを作れる");
    fs::rename(p.root().join("tests"), dir.join("cases")).expect("テストを移動できる");
    let p = p.file("ptest.toml", "tests = ['link/../cases']\n");
    let run = p.fuzz(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let failures = run.failures();
    let rerun = failures["T\\A\\check"]["property"]["rerun"]
        .as_str()
        .expect("再実行コマンド");
    let mut shell = Command::new("sh");
    shell
        .arg("-c")
        .arg(format!(
            "{} --format jsonl",
            rerun.replacen("ptest", "\"$0\"", 1)
        ))
        .arg(env!("CARGO_BIN_EXE_ptest"));
    let again = p.run_command(shell, &[]);
    assert_eq!(again.code, Some(1), "{}", again.stdout);
    assert_eq!(again.summary()["total"], 1);
    assert_eq!(again.lines[0]["id"], "T\\A\\check");
}

#[test]
fn requires_extension_before_executing() {
    let p = Project::new().file("ptest.toml", "php = \"php\"\n").tests(
        "A",
        "#[Test] function t(\\Ptest\\Draw $d): void { fail('ran'); }",
    );
    let run = p.fuzz(&[]);
    assert_eq!(run.code, Some(2));
    assert_eq!(run.lines[0]["kind"], "extension");
}

#[test]
fn reloads_branches_and_forgets_a_fixed_failure_even_if_a_later_trial_exits() {
    let p = Project::new()
        .file("elapsed", "0")
        .file("src/digits.php", super::pbt::DIGITS)
        .file("ptest.toml", "pbt_runs = 1\n")
        .tests(
            "A",
            r#"
        require_once __DIR__ . '/../src/digits.php';
        \digit(2);
        #[Test, \Ptest\Runs(1)] function branches(\Ptest\Draw $d): void {
            static $i = 0;
            $n = $d->int(0, 9);
            if (!file_exists('fixed')) { fail('original'); }
            file_put_contents('order', (string)$n, FILE_APPEND);
            if (++$i === 5) { exit(3); }
            if ($i > 1) { \digit($i === 4 ? 4 : 2); }
            assert_true(true);
        }
    "#,
        );
    assert_eq!(p.scheduled().0.failed, 1);
    let p = p.file("fixed", "");
    let (_, tests) = p.scheduled();
    assert_eq!(tests[0].1.trials, 5);
    assert_eq!(tests[0].1.corpus, 2);
    let order = fs::read_to_string(p.root().join("order")).expect("入力順を記録した");
    assert_eq!(&order[..1], "0");
    assert_ne!(&order[1..2], "0");
    let p = p.file("order", "");
    let run = p.fuzz(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let replay = fs::read_to_string(p.root().join("order")).expect("再実行順を記録した");
    assert_eq!(&replay[..1], &order[1..2]);
    assert_eq!(&replay[1..2], &order[3..4]);
    assert_eq!(run.summary()["trials"], 5);
    assert_eq!(run.summary()["duration_secs"], 30);
}

#[test]
fn candidate_exit_preserves_the_original_failure_and_does_not_count_as_a_trial() {
    let p = Project::new().file("elapsed", "0").tests(
        "A",
        r#"
        #[Test] function shrink(\Ptest\Draw $d): void {
            $x = $d->int(0, 9);
            if ($x === 0) { exit(4); }
            file_put_contents('original', (string)$x);
            fail('original');
        }
    "#,
    );
    assert_eq!(p.scheduled().0.failed, 1);
    let original = fs::read_to_string(p.root().join("original")).expect("失敗した入力");
    let run = p.fuzz(&[]);
    assert_eq!(run.summary()["trials"], 1);
    assert_eq!(run.lines[0]["failures"][0]["kind"], "assertion");
    assert_eq!(
        run.lines[0]["property"]["counterexample"][0]["value"],
        original
    );
    assert_eq!(run.lines[0]["property"]["saved"], true);
}
