//! 複数の php ワーカーを起動してファイルを配り、結果を集める。

use std::fs;
use std::num::NonZeroUsize;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use ptest_core::config::Spin;
use ptest_core::php_version::{inspect, worker_xdebug_mode};
use ptest_runner::pool::{self, Event, FileJob, JobTest, PoolConfig, StopReason};
use ptest_runner::protocol::{CaseResult, CasesRequest, FailureKind, TestRequest};
use ptest_runner::worker::{CollectedOutput, Ticker, WorkerConfig};

struct Project {
    dir: tempfile::TempDir,
    output: Arc<CollectedOutput>,
}

impl Project {
    fn new() -> Self {
        Project {
            dir: tempfile::tempdir().expect("一時ディレクトリを作れる"),
            output: Arc::new(CollectedOutput::default()),
        }
    }

    /// テスト関数 `functions` を持つテストファイルを書き、その実行の内容を返す。
    fn job(&self, name: &str, body: &str, functions: &[&str]) -> FileJob {
        let file = self.dir.path().join(format!("{name}.php"));
        fs::write(
            &file,
            format!("<?php\nnamespace {name};\nuse Ptest\\Test;\nuse function Ptest\\assert_true;\n{body}"),
        )
        .expect("ファイルを書ける");
        FileJob {
            file,
            tests: functions
                .iter()
                .map(|f| {
                    JobTest::Run(TestRequest {
                        function: format!("{name}\\{f}"),
                        before_each: Vec::new(),
                        throws: None,
                        cases: CasesRequest::None,
                        property: None,
                    })
                })
                .collect(),
        }
    }

    fn config(&self, workers: usize) -> PoolConfig {
        let library =
            ptest_runner::library::export(self.dir.path()).expect("ライブラリを書き出せる");
        PoolConfig {
            worker: WorkerConfig {
                php: "php".to_owned(),
                root: self.dir.path().to_path_buf(),
                library,
                output: Arc::clone(&self.output) as Arc<_>,
                // 本体と同じく、develop モードを外して起動する
                xdebug_mode: worker_xdebug_mode(
                    &inspect("php", self.dir.path())
                        .expect("php に問い合わせられる")
                        .xdebug_modes,
                ),
                ticker: Arc::new(Ticker::start().expect("スレッドを作れる")),
                spin: false,
                coverage: None,
                processes: Default::default(),
                refuse_after_abort: false,
            },
            bootstrap: None,
            fail_on_warning: true,
            workers: NonZeroUsize::new(workers).expect("1 以上"),
            isolate_files: false,
            spin: Spin::Auto,
            timeout: std::time::Duration::from_secs(60),
            fail_fast: false,
            files_done: false,
            outside_hits: false,
            watch: None,
        }
    }
}

/// `ptest_worker` の値を記録して成功するテストを、`count` 件持つファイルの中身。
fn recording_tests(count: usize) -> (String, Vec<String>) {
    let functions: Vec<String> = (0..count).map(|i| format!("t{i}")).collect();
    let body = functions
        .iter()
        .map(|f| format!("#[Test] function {f}(): void {{ assert_true(getenv('PTEST_WORKER') !== false); }}\n"))
        .collect();
    (body, functions)
}

#[test]
fn tests_of_a_file_all_run_on_the_same_worker_in_the_order_written() {
    let project = Project::new();
    let (body, functions) = recording_tests(3);
    let functions: Vec<&str> = functions.iter().map(String::as_str).collect();
    let jobs: Vec<FileJob> = (0..4)
        .map(|i| project.job(&format!("F{i}"), &body, &functions))
        .collect();

    let mut results = Vec::new();
    let workers = pool::run(&project.config(2), jobs, &mut |event| {
        if let Event::Result {
            worker,
            file,
            test,
            result,
            ..
        } = event
        {
            assert_eq!(result.failures, Vec::new());
            results.push((file, test, worker));
        }
    })
    .expect("全て実行できる");

    assert_eq!(workers, 2);
    assert_eq!(results.len(), 12);
    for file in 0..4 {
        let of_file: Vec<(usize, usize)> = results
            .iter()
            .filter(|r| r.0 == file)
            .map(|r| (r.1, r.2))
            .collect();
        let tests: Vec<usize> = of_file.iter().map(|r| r.0).collect();
        assert_eq!(tests, vec![0, 1, 2], "{file}");
        assert!(of_file.iter().all(|r| r.1 == of_file[0].1), "{of_file:?}");
        assert!([1, 2].contains(&of_file[0].1));
    }
}

#[test]
fn tests_that_pass_or_fail_run_one_after_another_in_the_same_worker_process() {
    let project = Project::new();
    let record = "file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND);";
    let job = project.job(
        "F",
        &format!(
            "use function Ptest\\fail;\n\
             #[Test] function passes(): void {{ {record} assert_true(true); }}\n\
             #[Test] function fails(): void {{ {record} fail('x'); }}\n\
             #[Test] function last(): void {{ {record} assert_true(true); }}\n"
        ),
        &["passes", "fails", "last"],
    );

    pool::run(&project.config(1), vec![job], &mut |_| {}).expect("全て実行できる");

    let pids = fs::read_to_string(project.dir.path().join("pids")).expect("pid が書かれている");
    let pids: Vec<&str> = pids.lines().collect();
    assert_eq!(pids.len(), 3);
    assert!(pids.iter().all(|p| *p == pids[0]), "{pids:?}");
}

#[test]
fn no_more_workers_than_files_are_started_and_workers_running_at_once_have_different_numbers() {
    let project = Project::new();
    // 自分の番号の印を、他に同じ番号で動いているテストが無いときだけ作れる。どのワーカーがどのファイルを
    // 取っても、2つが同時に動いている間に印を持っていられるよう、他方のテストが動き出すまで(長くても
    // 2 秒)待つ
    let jobs: Vec<FileJob> = (0..2)
        .map(|i| {
            project.job(
                &format!("F{i}"),
                &format!(
                    "#[Test] function t(): void {{\n\
                       $mark = 'worker-' . getenv('PTEST_WORKER');\n\
                       $claimed = @fopen($mark, 'x');\n\
                       touch('running-F{i}');\n\
                       for ($n = 0; $n < 200 && !(file_exists('running-F0') && file_exists('running-F1')); $n++) {{ usleep(10000); }}\n\
                       if ($claimed !== false) {{ fclose($claimed); unlink($mark); }}\n\
                       assert_true($claimed !== false);\n\
                     }}\n"
                ),
                &["t"],
            )
        })
        .collect();

    let mut results = Vec::new();
    let workers = pool::run(&project.config(8), jobs, &mut |event| {
        if let Event::Result { result, .. } = event {
            results.push(result);
        }
    })
    .expect("全て実行できる");

    assert_eq!(workers, 2);
    assert_eq!(results.len(), 2);
    for result in &results {
        assert_eq!(result.failures, Vec::new(), "{result:?}");
    }
}

#[test]
fn end_of_each_file_is_told_after_its_results_only_when_asked() {
    let project = Project::new();
    let wrapper = project.dir.path().join("php-skipping");
    // 何も回収しない回収が1回あれば、それ以降の境界の回収を省く(A の最後の結果は持っておかれる)
    fs::write(
        &wrapper,
        "#!/bin/sh\nPTEST_COLLECT_LIMITS=0:0:1 exec php \"$@\"\n",
    )
    .expect("ファイルを書ける");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("実行できる");
    let (body, functions) = recording_tests(1);
    let functions: Vec<&str> = functions.iter().map(String::as_str).collect();
    let jobs = || {
        vec![
            project.job(
                "A",
                "#[Test] function warm(): void { assert_true(true); }\n\
                 #[Test] function leaves(): void { $o = new \\stdClass(); $o->self = $o; assert_true(true); }\n\
                 #[Test] function end(): void { assert_true(true); }\n",
                &["warm", "leaves", "end"],
            ),
            project.job(
                "B",
                "throw new \\RuntimeException('読み込めない');\n\
                 #[Test] function t0(): void { assert_true(true); }\n\
                 #[Test] function t1(): void { assert_true(true); }\n",
                &["t0", "t1"],
            ),
            project.job("C", &body, &functions),
        ]
    };
    let mut config = project.config(1);
    config.worker.php = wrapper.to_str().expect("UTF-8").to_owned();
    let order = |config: &PoolConfig| {
        let mut order = Vec::new();
        pool::run(config, jobs(), &mut |event| match event {
            Event::Result { file, result, .. } => order.push(format!(
                "result {file}{}",
                if result.deferred { " held" } else { "" }
            )),
            Event::FileDone { file } => order.push(format!("done {file}")),
            _ => {}
        })
        .expect("全て実行できる");
        order
    };

    let without = order(&config);
    config.files_done = true;
    let with = order(&config);

    assert_eq!(
        without,
        [
            "result 0",
            "result 0 held",
            "result 0 held",
            "result 1",
            "result 1",
            "result 2"
        ]
    );
    assert_eq!(
        with,
        [
            "result 0",
            "result 0 held",
            "result 0 held",
            "done 0",
            "result 1",
            "result 1",
            "done 1",
            "result 2",
            "done 2"
        ]
    );
}

#[test]
fn nothing_to_run_starts_no_worker() {
    let project = Project::new();

    let workers = pool::run(&project.config(4), Vec::new(), &mut |_| {}).expect("何もしない");

    assert_eq!(workers, 0);
}

#[test]
fn results_reach_the_caller_while_the_worker_is_still_running() {
    let project = Project::new();
    let marker = project.dir.path().join("first-result-received");
    let marker_text = marker.to_str().expect("UTF-8").replace('\'', "\\'");
    // 2件目は、呼び出し側が1件目の結果を受け取って印のファイルを作るまで待つ
    let job = project.job(
        "F",
        &format!(
            "#[Test] function first(): void {{ assert_true(true); }}\n\
             #[Test] function second(): void {{ for ($i = 0; $i < 500 && !file_exists('{marker_text}'); $i++) {{ usleep(10000); }} assert_true(file_exists('{marker_text}')); }}\n"
        ),
        &["first", "second"],
    );

    let mut results = Vec::new();
    pool::run(&project.config(1), vec![job], &mut |event| {
        if let Event::Result { result, .. } = event {
            fs::write(&marker, "").expect("印を書ける");
            results.push(result);
        }
    })
    .expect("全て実行できる");

    assert_eq!(results.len(), 2);
    assert_eq!(results[1].failures, Vec::new(), "{:?}", results[1]);
}

/// 届いた結果を (ファイル, テスト, 結果) で集める。
fn collect_results(results: &mut Vec<(usize, usize, CaseResult)>) -> impl FnMut(Event) + '_ {
    |event| {
        if let Event::Result {
            file, test, result, ..
        } = event
        {
            results.push((file, test, result));
        }
    }
}

#[test]
fn test_that_calls_exit_is_a_crash_the_run_goes_on_and_no_worker_process_is_left() {
    let project = Project::new();
    // 終わらせるテストは、自分の php の pid を書き足してから終わる
    let exits = project.job(
        "Exits",
        "#[Test] function exits(): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); exit(3); }\n\
         #[Test] function after(): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); assert_true(true); }\n",
        &["exits", "after"],
    );
    let (body, functions) = recording_tests(1);
    let functions: Vec<&str> = functions.iter().map(String::as_str).collect();
    let other = project.job("Other", &body, &functions);

    let mut results = Vec::new();
    let workers = pool::run(
        &project.config(1),
        vec![exits, other],
        &mut collect_results(&mut results),
    )
    .expect("中止されない");

    assert_eq!(workers, 1);
    assert_eq!(results.len(), 3, "{results:?}");
    let failed: Vec<_> = results
        .iter()
        .filter(|r| !r.2.failures.is_empty())
        .collect();
    assert_eq!(failed.len(), 1, "{results:?}");
    assert_eq!((failed[0].0, failed[0].1), (0, 0));
    assert_eq!(failed[0].2.failures[0].kind, FailureKind::Crash);
    assert_eq!(failed[0].2.failures[0].place, None);
    let pids = fs::read_to_string(project.dir.path().join("pids")).expect("pid が書かれている");
    let pids: Vec<&str> = pids.lines().collect();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1], "同じワーカーで続けた");
    for pid in pids {
        assert!(
            !PathBuf::from(format!("/proc/{pid}")).exists(),
            "php のプロセス {pid} が残っている"
        );
    }
}

/// 読み込まれると、`mark` が作られるまで(長くても 10 秒)待つテストファイルの中身。本体が実行させる
/// テスト関数 `t` を宣言していないので、本体が渡した内容と合わず、実行を続けられなくなる。
fn mismatch_after(mark: &str) -> String {
    format!(
        "for ($i = 0; $i < 1000 && !file_exists('{mark}'); $i++) {{ usleep(10000); }}\n\
         $GLOBALS['exiting'] = true;\n"
    )
}

#[test]
fn stopping_one_worker_stops_the_others_without_leaving_processes() {
    let project = Project::new();
    let pid_file = project.dir.path().join("slow-pid");
    let pid_text = pid_file.to_str().expect("UTF-8").replace('\'', "\\'");
    let slow = project.job(
        "Slow",
        &format!("#[Test] function slow(): void {{ file_put_contents('{pid_text}', (string) getmypid()); sleep(30); assert_true(true); }}\n"),
        &["slow"],
    );
    let fails = project.job("Fails", &mismatch_after(&pid_text), &["t"]);

    let started = std::time::Instant::now();
    let stopped = pool::run(&project.config(2), vec![slow, fails], &mut |_| {});

    assert!(stopped.is_err());
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    let pid = fs::read_to_string(&pid_file).expect("pid が書かれている");
    assert!(
        !PathBuf::from(format!("/proc/{pid}")).exists(),
        "php のプロセス {pid} が残っている"
    );
}

#[test]
fn stopping_the_run_stops_a_worker_started_again_without_leaving_processes() {
    let project = Project::new();
    let pid_file = project.dir.path().join("slow-pid");
    let pid_text = pid_file.to_str().expect("UTF-8").replace('\'', "\\'");
    // 1件目でワーカーが終わり、2件目は作り直したワーカーで長く動く
    let slow = project.job(
        "Slow",
        &format!(
            "#[Test] function exits(): void {{ exit(1); }}\n\
             #[Test] function slow(): void {{ file_put_contents('{pid_text}', (string) getmypid()); sleep(30); assert_true(true); }}\n"
        ),
        &["exits", "slow"],
    );
    let fails = project.job("Fails", &mismatch_after(&pid_text), &["t"]);

    let started = std::time::Instant::now();
    let stopped = pool::run(&project.config(2), vec![slow, fails], &mut |_| {});

    assert!(
        matches!(
            stopped.as_ref().map_err(|s| &s.reason),
            Err(StopReason::Mismatch(_))
        ),
        "{stopped:?}"
    );
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    let pid = fs::read_to_string(&pid_file).expect("pid が書かれている");
    assert!(
        !PathBuf::from(format!("/proc/{pid}")).exists(),
        "php のプロセス {pid} が残っている"
    );
}

#[test]
fn output_written_outside_tests_reaches_the_output_sink() {
    let project = Project::new();
    let job = project.job(
        "F",
        "echo 'loaded and printed';\n#[Test] function t(): void { assert_true(true); }\n",
        &["t"],
    );

    pool::run(&project.config(1), vec![job], &mut |_| {}).expect("全て実行できる");

    let output = String::from_utf8_lossy(&project.output.of(1)).into_owned();
    assert!(output.contains("loaded and printed"), "{output}");
}

/// `release` が作られるまで(長くても 10 秒)待ち、終わるときに `ended` を作るシェルのスクリプト。
/// テストが残したプロセスの代わり。
const WAIT_SCRIPT: &str =
    "i=0\nwhile [ ! -e release ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done\ntouch ended\n";

/// `WAIT_SCRIPT` と同じことをする PHP のクロージャ。
const WAIT_PHP: &str = "(static function (): void { for ($i = 0; !file_exists('release') && $i < 200; $i++) { usleep(50000); } touch('ended'); })";

impl Project {
    fn with_wait_script(self) -> Self {
        fs::write(self.dir.path().join("wait.sh"), WAIT_SCRIPT).expect("ファイルを書ける");
        self
    }

    /// 待っているプロセスが、待つのをやめて終わったか。
    fn waiter_ended(&self) -> bool {
        self.dir.path().join("ended").exists()
    }

    fn release_waiter(&self) {
        fs::write(self.dir.path().join("release"), "").expect("ファイルを書ける");
    }
}

#[test]
fn process_left_by_a_test_holding_the_worker_output_does_not_keep_the_run_waiting() {
    let project = Project::new().with_wait_script();
    let job = project.job(
        "F",
        "#[Test] function t(): void { exec('sh wait.sh > /dev/null &'); assert_true(true); }\n",
        &["t"],
    );

    let ran = pool::run(&project.config(1), vec![job], &mut |_| {});

    let ended = project.waiter_ended();
    project.release_waiter();
    assert!(ran.is_ok(), "{ran:?}");
    assert!(!ended, "テストが残したプロセスが終わるまで待った");
}

#[test]
fn worker_that_exits_while_a_process_left_by_the_test_holds_its_connection_is_a_crash_without_waiting()
 {
    let project = Project::new().with_wait_script();
    let job = project.job(
        "F",
        "#[Test] function t(): void { exec('sh wait.sh > /dev/null 2>&1 &'); exit(1); }\n",
        &["t"],
    );

    let mut results = Vec::new();
    let ran = pool::run(
        &project.config(1),
        vec![job],
        &mut collect_results(&mut results),
    );

    let ended = project.waiter_ended();
    project.release_waiter();
    assert!(ran.is_ok(), "{ran:?}");
    let kinds: Vec<FailureKind> = results
        .iter()
        .flat_map(|r| r.2.failures.iter().map(|f| f.kind))
        .collect();
    assert_eq!(kinds, vec![FailureKind::Crash]);
    assert!(!ended, "テストが残したプロセスが終わるまで待った");
}

#[test]
fn stopping_the_run_does_not_wait_for_the_shutdown_functions_of_other_workers() {
    let project = Project::new();
    // どのワーカーも、終わるときに shutdown 関数で待つ。exit() するワーカーだけは待たない
    let bootstrap = project.dir.path().join("bootstrap.php");
    fs::write(
        &bootstrap,
        format!("<?php\nregister_shutdown_function(static function (): void {{ if (!empty($GLOBALS['exiting'])) {{ return; }} touch('in-shutdown'); {WAIT_PHP}(); }});\n"),
    )
    .expect("ファイルを書ける");
    let passes = project.job(
        "Passes",
        "#[Test] function t(): void { assert_true(true); }\n",
        &["t"],
    );
    // どちらのファイルをどのワーカーが取っても、他方のワーカーは配るファイルが無くなって終わりに向かう。
    // そのワーカーが shutdown 関数を実行し始めてから(長くても 10 秒待って)終わる
    let fails = project.job("Fails", &mismatch_after("in-shutdown"), &["t"]);
    let mut config = project.config(2);
    config.bootstrap = Some(bootstrap);

    let stopped = pool::run(&config, vec![passes, fails], &mut |_| {});

    let ended = project.waiter_ended();
    project.release_waiter();
    assert!(stopped.is_err());
    assert!(
        project.dir.path().join("in-shutdown").exists(),
        "他方のワーカーが shutdown 関数を実行する前に止まった"
    );
    assert!(!ended, "shutdown 関数が終わるまで待った");
}

#[test]
fn stopping_the_run_stops_a_worker_that_has_not_connected_yet() {
    let project = Project::new();
    let dir = project.dir.path();
    // ワーカー 1 の php だけが、接続する前に(auto_prepend_file で)待つ
    let prepend = dir.join("prepend.php");
    fs::write(
        &prepend,
        format!("<?php\nfile_put_contents('prepend-pid', (string) getmypid());\n{WAIT_PHP}();\n"),
    )
    .expect("ファイルを書ける");
    let wrapper = dir.join("php.sh");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nif [ \"$PTEST_WORKER\" = 1 ]; then exec php -d auto_prepend_file='{}' \"$@\"; fi\nexec php \"$@\"\n",
            prepend.display()
        ),
    )
    .expect("ファイルを書ける");
    let mut permissions = fs::metadata(&wrapper)
        .expect("ファイルがある")
        .permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    fs::set_permissions(&wrapper, permissions).expect("実行できるようにできる");
    // どちらのファイルを取ったワーカーも、ワーカー 1 が待ち始めてから(長くても 10 秒待って)続けられなくなる
    let fails = mismatch_after("prepend-pid");
    let jobs = vec![
        project.job("A", &fails, &["t"]),
        project.job("B", &fails, &["t"]),
    ];
    let mut config = project.config(2);
    config.worker.php = wrapper.to_str().expect("UTF-8").to_owned();

    let stopped = pool::run(&config, jobs, &mut |_| {});

    let ended = project.waiter_ended();
    project.release_waiter();
    assert!(stopped.is_err());
    assert!(!ended, "接続する前のワーカーが待ち終わるまで待った");
    let pid = fs::read_to_string(dir.join("prepend-pid")).expect("pid が書かれている");
    assert!(
        !PathBuf::from(format!("/proc/{pid}")).exists(),
        "php のプロセス {pid} が残っている"
    );
}

#[test]
fn worker_that_does_not_end_after_all_its_tests_is_stopped() {
    let project = Project::new();
    let job = project.job(
        "F",
        &format!("#[Test] function t(): void {{ register_shutdown_function({WAIT_PHP}); assert_true(true); }}\n"),
        &["t"],
    );

    // 止めた後を成功と報告するか中止と報告するかは、仕様が定めていないので見ない
    let _ran = pool::run(&project.config(1), vec![job], &mut |_| {});

    let ended = project.waiter_ended();
    project.release_waiter();
    assert!(!ended, "shutdown 関数が終わるまで待った");
}

#[test]
fn each_worker_answers_on_its_own_connection() {
    let project = Project::new();
    // テストは自分の php の PTEST_WORKER を出力して失敗する。接続を別のワーカーの php と取り違えると、
    // 結果を返したワーカーの番号と、出力した番号が合わない
    let jobs: Vec<FileJob> = (0..8)
        .map(|i| {
            project.job(
                &format!("F{i}"),
                "#[Test] function t(): void { echo getenv('PTEST_WORKER'); assert_true(false); }\n",
                &["t"],
            )
        })
        .collect();

    let mut results = Vec::new();
    let workers = pool::run(&project.config(8), jobs, &mut |event| {
        if let Event::Result { worker, result, .. } = event {
            results.push((worker, String::from_utf8_lossy(&result.output).into_owned()));
        }
    })
    .expect("全て実行できる");

    assert_eq!(workers, 8);
    assert_eq!(results.len(), 8);
    for (worker, output) in &results {
        assert_eq!(output, &worker.to_string(), "{results:?}");
    }
}

impl Project {
    /// `PTEST_CONNECT` を `connect-<PTEST_WORKER>` に書いてから php を起動するスクリプトを置き、
    /// それで起動する設定を返す。
    fn recording_connect(&self, workers: usize) -> PoolConfig {
        let wrapper = self.dir.path().join("php.sh");
        fs::write(
            &wrapper,
            "#!/bin/sh\nprintf '%s' \"$PTEST_CONNECT\" > \"connect-$PTEST_WORKER\"\nexec php \"$@\"\n",
        )
        .expect("ファイルを書ける");
        let mut permissions = fs::metadata(&wrapper)
            .expect("ファイルがある")
            .permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        fs::set_permissions(&wrapper, permissions).expect("実行できるようにできる");
        let mut config = self.config(workers);
        config.worker.php = wrapper.to_str().expect("UTF-8").to_owned();
        config
    }

    fn connect_address(&self, worker: usize) -> String {
        fs::read_to_string(self.dir.path().join(format!("connect-{worker}")))
            .expect("接続先が書かれている")
    }
}

#[test]
fn workers_of_a_run_connect_to_the_same_address() {
    let project = Project::new();
    let (body, functions) = recording_tests(1);
    let functions: Vec<&str> = functions.iter().map(String::as_str).collect();
    let jobs = vec![
        project.job("A", &body, &functions),
        project.job("B", &body, &functions),
    ];

    let workers =
        pool::run(&project.recording_connect(2), jobs, &mut |_| {}).expect("全て実行できる");

    assert_eq!(workers, 2);
    let first = project.connect_address(1);
    assert!(!first.is_empty());
    assert_eq!(first, project.connect_address(2));
}

impl Project {
    /// php を起動するたびに `PTEST_SPIN` の値を `spin-<PTEST_WORKER>` に1行ずつ書き足すスクリプトを置き、
    /// それで起動する設定を返す。
    fn recording_spin(&self, workers: usize, spin: Spin) -> PoolConfig {
        let wrapper = self.dir.path().join("php.sh");
        fs::write(
            &wrapper,
            "#!/bin/sh\nprintf '%s\\n' \"$PTEST_SPIN\" >> \"spin-$PTEST_WORKER\"\nexec php \"$@\"\n",
        )
        .expect("ファイルを書ける");
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))
            .expect("実行できるようにできる");
        let mut config = self.config(workers);
        config.worker.php = wrapper.to_str().expect("UTF-8").to_owned();
        config.spin = spin;
        config
    }

    /// `worker` 番のワーカーを起動するたびに渡した `PTEST_SPIN` の値。
    fn spin_values(&self, worker: usize) -> Vec<String> {
        fs::read_to_string(self.dir.path().join(format!("spin-{worker}")))
            .expect("値が書かれている")
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, NonZeroUsize::get)
}

#[test]
fn spin_auto_counts_the_workers_started_not_the_workers_allowed() {
    if cores() < 2 {
        // 1 つのワーカーでも、2 倍がコア数を超える
        return;
    }
    let project = Project::new();
    let (body, functions) = recording_tests(1);
    let functions: Vec<&str> = functions.iter().map(String::as_str).collect();
    let jobs = vec![project.job("A", &body, &functions)];

    // 上限どおりに起動すれば 2 倍がコア数を超えるが、ファイルが1つなので1つだけ起動する
    let workers = pool::run(
        &project.recording_spin(cores(), Spin::Auto),
        jobs,
        &mut |_| {},
    )
    .expect("全て実行できる");

    assert_eq!(workers, 1);
    assert_eq!(project.spin_values(1), vec!["1"]);
}

#[test]
fn spin_auto_is_off_when_twice_the_started_workers_exceed_the_cores() {
    let project = Project::new();
    let (body, functions) = recording_tests(1);
    let functions: Vec<&str> = functions.iter().map(String::as_str).collect();
    let count = cores() / 2 + 1;
    let names: Vec<String> = (0..count).map(|i| format!("F{i}")).collect();
    let jobs = names
        .iter()
        .map(|name| project.job(name, &body, &functions))
        .collect();

    let workers = pool::run(
        &project.recording_spin(count, Spin::Auto),
        jobs,
        &mut |_| {},
    )
    .expect("全て実行できる");

    assert_eq!(workers, count);
    for worker in 1..=count {
        assert_eq!(project.spin_values(worker), vec!["0"], "{worker}");
    }
}

#[test]
fn with_a_worker_for_each_file_spin_auto_and_the_count_are_of_the_files_run_at_once() {
    if cores() < 2 {
        return;
    }
    let project = Project::new();
    let (body, functions) = recording_tests(1);
    let functions: Vec<&str> = functions.iter().map(String::as_str).collect();
    // 起動するプロセスの総数で決めれば、2 倍がコア数を超える
    let names: Vec<String> = (0..=cores()).map(|i| format!("F{i}")).collect();
    let jobs = names
        .iter()
        .map(|name| project.job(name, &body, &functions))
        .collect();
    let mut config = project.recording_spin(1, Spin::Auto);
    config.isolate_files = true;

    let workers = pool::run(&config, jobs, &mut |_| {}).expect("全て実行できる");

    assert_eq!(workers, 1);
    assert_eq!(project.spin_values(1), vec!["1"; names.len()]);
}

#[test]
fn worker_started_again_after_a_crash_spins_like_the_first_one() {
    let project = Project::new();
    let job = project.job(
        "Exits",
        "#[Test] function exits(): void { exit(3); }\n#[Test] function after(): void { assert_true(true); }\n",
        &["exits", "after"],
    );

    let mut results = Vec::new();
    pool::run(
        &project.recording_spin(1, Spin::On),
        vec![job],
        &mut collect_results(&mut results),
    )
    .expect("中止されない");

    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0].2.failures[0].kind, FailureKind::Crash);
    assert_eq!(results[1].2.failures, Vec::new());
    assert_eq!(project.spin_values(1), vec!["1", "1"]);
}

#[test]
fn result_left_with_a_skipped_collection_reaches_the_caller_before_the_next_file_of_the_worker_runs()
 {
    let project = Project::new();
    let wrapper = project.dir.path().join("php-skipping");
    // 何も回収しない回収が1回あれば、それ以降の境界の回収を省く
    fs::write(
        &wrapper,
        "#!/bin/sh\nPTEST_COLLECT_LIMITS=0:0:1 exec php \"$@\"\n",
    )
    .expect("ファイルを書ける");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("実行できる");
    let marker = project.dir.path().join("first-file-received");
    let marker_text = marker.to_str().expect("UTF-8").replace('\'', "\\'");
    let first = project.job(
        "A",
        "#[Test] function warm(): void { assert_true(true); }\n\
         #[Test] function leaves(): void { $o = new \\stdClass(); $o->self = $o; assert_true(true); }\n\
         #[Test] function end(): void { assert_true(true); }\n",
        &["warm", "leaves", "end"],
    );
    // 次のファイルのテストは、呼び出し側が前のファイルの最後の結果を受け取るまで待つ
    let second = project.job(
        "B",
        &format!(
            "#[Test] function waits(): void {{ for ($i = 0; $i < 500 && !file_exists('{marker_text}'); $i++) {{ usleep(10000); }} assert_true(file_exists('{marker_text}')); }}\n"
        ),
        &["waits"],
    );
    let mut config = project.config(1);
    config.worker.php = wrapper.to_str().expect("UTF-8").to_owned();

    let mut results = Vec::new();
    pool::run(&config, vec![first, second], &mut |event| {
        if let Event::Result {
            file, test, result, ..
        } = event
        {
            if (file, test) == (0, 2) {
                fs::write(&marker, "").expect("印を書ける");
            }
            results.push(result);
        }
    })
    .expect("全て実行できる");

    assert_eq!(results.len(), 4);
    assert_eq!(results[3].failures, Vec::new(), "{:?}", results[3]);
}
