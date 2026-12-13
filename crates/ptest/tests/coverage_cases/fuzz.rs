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
            seed: 0,
            seed_fixed: false,
            pbt_tests: &plan.pbt_tests,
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

    fn input_path(&self, id: &str) -> std::path::PathBuf {
        use ptest_core::xxh64::{hex, xxh64};
        self.root()
            .join(".ptest/fuzz")
            .join(format!("{}.json", hex(xxh64(id.as_bytes()))))
    }

    fn inputs(&self, id: &str, failure: Value, corpus: Value) {
        fs::create_dir_all(self.root().join(".ptest/fuzz")).expect("保存先を作れる");
        fs::write(
            self.input_path(id),
            Value::Array(vec![id.into(), failure, corpus]).to_string(),
        )
        .expect("入力を保存できる");
    }

    fn saved_inputs(&self, id: &str) -> Value {
        serde_json::from_slice(&fs::read(self.input_path(id)).expect("保存した入力を読める"))
            .expect("入力は JSON")
    }

    fn fuzz(&self, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.args(["fuzz", "--format", "jsonl"]).args(args);
        self.run_command(command, &[])
    }
}

#[test]
fn failure_completed_at_expiry_is_saved_without_starting_a_shrink_candidate() {
    let id = "T\\A\\late";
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
    p.inputs(id, serde_json::json!([6]), serde_json::json!([]));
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
    let id = "T\\A\\discard";
    let p = Project::new().file("elapsed", "0").tests(
        "A",
        r#"
        #[Test, \Ptest\Runs(1)] function discard(\Ptest\Draw $d): void {
            static $i = 0;
            if (++$i === 12) { file_put_contents('elapsed', '30'); }
            $d->int(0, 9);
            $d->assume(false);
        }
    "#,
    );
    p.inputs(id, serde_json::json!([6]), serde_json::json!([]));
    let (summary, tests) = p.scheduled();
    assert_eq!((summary.passed, summary.not_run, summary.failed), (0, 1, 0));
    assert_eq!((tests[0].1.trials, tests[0].1.discarded), (12, 12));
    let saved = p.saved_inputs(id);
    assert_eq!(saved[1], serde_json::json!([6]));
}

#[test]
fn new_generation_and_mutation_follow_replay_and_recompute_hits() {
    let id = "T\\A\\mutate";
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
            if (++$i === 3) { file_put_contents('elapsed', '30'); }
        }
    "#,
        );
    p.inputs(id, Value::Null, serde_json::json!([[4]]));
    let (_, tests) = p.scheduled();
    let order = fs::read_to_string(p.root().join("order")).expect("入力順を記録した");
    assert_eq!(&order[0..1], "4");
    assert_eq!(&order[2..], "5");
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
    let p = Project::new()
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
        )
        .file(".ptest/seeds", "untouched")
        .file(".ptest/coverage/keep", "keep");
    p.inputs("T\\A\\first", Value::Null, serde_json::json!([[8]]));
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
    for fragment in ["30秒", "n = 3", "ptest fuzz", "保存できません", "失敗 3"] {
        assert!(out.contains(fragment), "{out}");
    }
    assert_eq!(
        fs::read_to_string(p.root().join(".ptest/seeds")).expect("seed が残る"),
        "untouched"
    );
    assert_eq!(
        fs::read_to_string(p.root().join(".ptest/coverage/keep")).expect("カバレッジが残る"),
        "keep"
    );
}

#[test]
fn a_failed_save_reports_the_counterexample_before_aborting() {
    let p = Project::new().file(".ptest/fuzz", "blocked").tests(
        "A",
        "#[Test] function t(\\Ptest\\Draw $d): void { $d->bool(); fail('broken'); }",
    );
    let run = p.fuzz(&[]);
    assert_eq!(run.code, Some(2));
    assert_eq!(run.lines[0]["property"]["saved"], false);
    assert_eq!(run.lines[0]["failures"][0]["kind"], "assertion");
    assert_eq!(run.lines[1]["type"], "error");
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
    let id = "T\\A\\branches";
    let p = Project::new()
        .file("src/digits.php", super::pbt::DIGITS)
        .file("ptest.toml", "pbt_runs = 1\n")
        .tests(
            "A",
            r#"
        require_once __DIR__ . '/../src/digits.php';
        \digit(2);
        #[Test, \Ptest\Runs(1)] function branches(\Ptest\Draw $d): void {
            $n = $d->int(0, 9);
            file_put_contents('order', (string)$n, FILE_APPEND);
            if ($n === 7) { exit(3); }
            if ($n > 0) { \digit($n); }
            assert_true(true);
        }
    "#,
        );
    p.inputs(
        id,
        serde_json::json!([0]),
        serde_json::json!([[2], [2], [4], [7]]),
    );
    let run = p.fuzz(&[]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        fs::read_to_string(p.root().join("order")).expect("入力順を記録した"),
        "02247"
    );
    assert_eq!(run.summary()["trials"], 5);
    assert_eq!(run.summary()["corpus"], 2);
    let saved = p.saved_inputs(id);
    assert_eq!(saved, serde_json::json!([id, null, [[2], [4]]]));
}

#[test]
fn candidate_exit_preserves_the_original_failure_and_does_not_count_as_a_trial() {
    let id = "T\\A\\shrink";
    let p = Project::new().tests(
        "A",
        r#"
        #[Test] function shrink(\Ptest\Draw $d): void {
            $x = $d->int(0, 9);
            if ($x < 6) { exit(4); }
            fail('original');
        }
    "#,
    );
    p.inputs(id, serde_json::json!([6]), serde_json::json!([]));
    let run = p.fuzz(&[]);
    assert_eq!(run.summary()["trials"], 1);
    assert_eq!(run.lines[0]["failures"][0]["kind"], "assertion");
    assert_eq!(run.lines[0]["property"]["counterexample"][0]["value"], "6");
    assert_eq!(run.lines[0]["property"]["saved"], true);
}
