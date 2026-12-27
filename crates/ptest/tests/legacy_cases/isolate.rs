//! `isolate_files`: テストファイルごとに php ワーカーを分ける。
//!
//! 題材は、`legacy/a/Foo.php` と `legacy/b/Foo.php` が、同じ名前の `class Foo` を違う計算で宣言し、テストファイル
//! 2つが、それぞれ先頭で片方を読み込んで、その計算の結果を検証するプロジェクト。

use super::*;

const SOURCES: &str = "sources = [\"legacy\"]\n";
const ISOLATE: &str = "sources = [\"legacy\"]\nisolate_files = true\n";

/// `value()` が `$n {operator} 3` を返す `Foo`。
fn foo(operator: &str) -> String {
    format!(
        "<?php\nclass Foo\n{{\n    public function value(int $n): int\n    {{\n        return $n {operator} 3;\n    }}\n}}\n"
    )
}

/// 先頭で `load`(`DIR` は、`Foo.php` のあるディレクトリの式に置き換える)を実行するテストファイル2つの
/// プロジェクト。
fn project(config: &str, load: &str) -> Project {
    let project = Project::new(config);
    project
        .file("legacy/a/Foo.php", &foo("+"))
        .file("legacy/b/Foo.php", &foo("*"));
    for (name, expected) in [("a", 7), ("b", 12)] {
        project.tests(
            &format!("{name}Test"),
            &load.replace("DIR", &format!("__DIR__ . '/../legacy/{name}'")),
            &format!("#[Test] function uses_{name}(): void {{ assert_eq({expected}, (new \\Foo())->value(4)); }}\n"),
        );
    }
    project
}

const REQUIRE: &str = "require_once DIR . '/Foo.php';";

const TESTS: [&str; 2] = ["T\\aTest\\uses_a", "T\\bTest\\uses_b"];

/// 結果が `status` のテストの ID。
fn with_status(run: &Run, status: &str) -> BTreeSet<String> {
    let lines: Vec<&Value> = run
        .of_type("test")
        .into_iter()
        .filter(|l| l["status"] == status)
        .collect();
    texts(&lines, "id")
}

#[test]
fn test_files_loading_different_classes_of_one_name_pass_only_in_separate_workers() {
    let project = project(SOURCES, REQUIRE);
    let shared = project.jsonl(&["run", "--workers", "1"]);
    shared.assert_code(1);
    assert_eq!(with_status(&shared, "failed"), set(&TESTS[1..]));
    assert_eq!(
        shared
            .of_type("test")
            .iter()
            .find(|l| l["status"] == "failed")
            .expect("失敗がある")["failures"][0]["kind"],
        "load"
    );

    project.config(ISOLATE);
    let isolated = project.jsonl(&["run", "--workers", "1"]);

    isolated.assert_code(0);
    assert_eq!(with_status(&isolated, "passed"), set(&TESTS));
    assert_eq!(isolated.summary()["workers"], 1);
}

#[test]
fn guarded_and_autoloaded_classes_come_from_the_file_each_test_file_loads() {
    for load in [
        "if (!class_exists('Foo', false)) { require_once DIR . '/Foo.php'; }",
        "spl_autoload_register(function (string $class): void { require_once DIR . \"/{$class}.php\"; });",
    ] {
        let project = project(SOURCES, load);
        // エラーは出ないまま、先に読み込まれた方の計算で動く
        let shared = project.jsonl(&["run", "--workers", "1"]);
        shared.assert_code(1);
        assert_eq!(with_status(&shared, "failed"), set(&TESTS[1..]), "{load}");

        project.config(ISOLATE);
        let isolated = project.jsonl(&["run", "--workers", "1"]);

        isolated.assert_code(0);
        assert_eq!(with_status(&isolated, "passed"), set(&TESTS), "{load}");
    }
}

#[test]
fn coverage_of_both_files_is_recorded_and_affected_selects_the_tests_of_the_edited_one() {
    let project = project(ISOLATE, REQUIRE);

    let run = project.jsonl(&["run", "--coverage", "--workers", "1"]);

    run.assert_code(0);
    let coverage = &run.summary()["coverage"];
    assert_eq!(coverage["lines_covered"], 2, "{}", run.stdout);
    assert_eq!(coverage["lines_total"], 2, "{}", run.stdout);

    project.edit("legacy/b/Foo.php", "$n * 3", "3 * $n");
    let run = project.jsonl(&["run", "--affected", "--workers", "1"]);
    run.assert_code(0);
    assert_eq!(run.summary()["affected"]["full_reason"], Value::Null);
    assert_eq!(with_status(&run, "passed"), set(&TESTS[1..]));

    project.edit("legacy/a/Foo.php", "$n + 3", "3 + $n");
    let run = project.jsonl(&["run", "--affected", "--workers", "1"]);
    run.assert_code(0);
    assert_eq!(with_status(&run, "passed"), set(&TESTS[..1]));
}

#[test]
fn a_static_property_set_by_one_test_file_is_not_seen_by_another() {
    let project = Project::new(SOURCES);
    project.file(
        "legacy/memo.php",
        "<?php\nclass Memo { public static int $value = 0; }\n",
    );
    for name in ["A", "B"] {
        project.tests(
            name,
            "require_once __DIR__ . '/../legacy/memo.php';",
            "#[Test] function first(): void { assert_eq(0, \\Memo::$value); \\Memo::$value = 1; }\n#[Test] function second(): void { assert_eq(1, \\Memo::$value); }\n",
        );
    }
    project.jsonl(&["run", "--workers", "1"]).assert_code(1);

    project.config(ISOLATE);

    // 同じファイルのテストは、同じプロセスで状態を引き継ぐ
    project.jsonl(&["run", "--workers", "1"]).assert_code(0);
}

/// 実行中のテストが書いた1行: (プロセスの ID, `PTEST_WORKER`, 始まり, 終わり)。
type Span = (u32, usize, u64, u64);

/// `files` 個のテストファイルが、短い間 sleep して、その区間を書き出すプロジェクト。
fn spans_project(config: &str, files: usize) -> Project {
    let project = Project::new(config);
    project.file(
        "bootstrap.php",
        "<?php\nfunction span(int $n): int\n{\n    $from = hrtime(true);\n    usleep(30000);\n    $line = getmypid() . ' ' . getenv('PTEST_WORKER') . \" {$from} \" . hrtime(true) . \"\\n\";\n    file_put_contents(getenv('PTEST_TEST_MARKS') . '/spans', $line, FILE_APPEND | LOCK_EX);\n    return $n;\n}\n",
    );
    project.config(&format!("{config}bootstrap = \"bootstrap.php\"\n"));
    for file in 0..files {
        project
            .file(
                &format!("legacy/f{file}.php"),
                &format!("<?php\nfunction f{file}(int $n): int\n{{\n    return $n + {file};\n}}\n"),
            )
            .tests(
                &format!("F{file}"),
                &format!("require_once __DIR__ . '/../legacy/f{file}.php';"),
                &format!(
                    "#[Test] function t(): void {{ \\span(1); assert_eq({file}, \\f{file}(0)); }}\n"
                ),
            );
    }
    project
}

fn spans(project: &Project) -> Vec<Span> {
    fs::read_to_string(project.logs.path().join("spans"))
        .expect("読める")
        .lines()
        .map(|line| {
            let mut parts = line.split(' ');
            let mut next = || parts.next().expect("4つある");
            (
                next().parse().expect("整数"),
                next().parse().expect("整数"),
                next().parse().expect("整数"),
                next().parse().expect("整数"),
            )
        })
        .collect()
}

/// [`spans`] の内容。次の実行の区間だけを読めるように、記録を消す。
fn take_spans(project: &Project) -> Vec<Span> {
    let taken = spans(project);
    fs::remove_file(project.logs.path().join("spans")).expect("消せる");
    taken
}

/// 番号が 1 から `workers` までで、同じ番号のものが時間で重ならないこと。
fn assert_numbers(spans: &[Span], workers: usize) {
    for (at, a) in spans.iter().enumerate() {
        assert!((1..=workers).contains(&a.1), "{spans:?}");
        for b in &spans[at + 1..] {
            assert!(a.1 != b.1 || a.3 <= b.2 || b.3 <= a.2, "{a:?} {b:?}");
        }
    }
}

/// 起動した php ワーカーを、テストを実行しなかったものも含めて数えるようにする。
fn count_started(project: &Project) {
    project.edit("ptest.toml", "php-with-ptest", "php-counting-workers");
}

/// [`count_started`] の後に起動した php ワーカーの数。数え直せるように、記録を消す。
fn take_started(project: &Project) -> usize {
    let path = project.logs.path().join("started");
    let started = fs::read_to_string(&path).expect("ワーカーを起動した");
    fs::remove_file(path).expect("消せる");
    started.lines().count()
}

fn processes(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.0).collect::<BTreeSet<_>>().len()
}

#[test]
fn ptest_run_uses_one_process_for_each_file_and_numbers_up_to_the_workers() {
    let project = spans_project(ISOLATE, 7);

    let run = project.jsonl(&["run", "--workers", "3"]);

    run.assert_code(0);
    assert_eq!(run.summary()["workers"], 3);
    let isolated = spans(&project);
    assert_eq!(isolated.len(), 7);
    assert_eq!(processes(&isolated), 7);
    assert_numbers(&isolated, 3);

    // 設定が無ければ、ワーカーの数を超えて起動しない
    let project = spans_project(SOURCES, 7);
    project.jsonl(&["run", "--workers", "3"]).assert_code(0);
    let shared = spans(&project);
    assert_eq!(shared.len(), 7);
    assert!(processes(&shared) <= 3, "{shared:?}");
}

#[test]
fn without_the_setting_no_more_workers_start_than_the_workers_or_the_files() {
    for (files, workers) in [(7, 3), (2, 5)] {
        let project = spans_project(SOURCES, files);
        count_started(&project);
        for command in ["run", "mutate"] {
            let run = project.jsonl(&[command, "--workers", &workers.to_string()]);

            let started = take_started(&project);
            let spans = take_spans(&project);
            if command == "run" {
                run.assert_code(0);
            } else {
                // `f0()` の `$n + 0` の mutant だけが、結果を変えないので survived になる
                run.assert_code(1);
                assert_eq!(run.summary()["survived"], 1, "{}", run.stdout);
                assert_eq!(run.summary()["killed"], files - 1, "{}", run.stdout);
                // 起動したワーカーのほかに、fork した子もテストを実行した
                assert!(processes(&spans) > started, "{started} started: {spans:?}");
            }
            assert!(
                started <= files.min(workers),
                "{command}: {files} files, {workers} workers, {started} started"
            );
            // `ptest mutate` の子は、起動したワーカーから fork される。同時に実行する子は、親1つに1つ
            assert_numbers(&spans, files.min(workers));
        }
    }
}

#[test]
fn ptest_fuzz_starts_one_process_for_each_test_with_or_without_the_setting() {
    for config in [SOURCES, ISOLATE] {
        let project = Project::new(config);
        project.file(
            "legacy/f.php",
            "<?php\nfunction f(int $n): int\n{\n    return $n;\n}\n",
        );
        for name in ["A", "B", "C"] {
            // どのテストも最初の試行で失敗して終わるので、時間枠を使い切らない
            project.tests(
                name,
                "",
                "#[Test] function one(\\Ptest\\Draw $d): void { fail('stop'); }\n#[Test] function two(\\Ptest\\Draw $d): void { fail('stop'); }\n",
            );
        }
        count_started(&project);

        let run = project.jsonl(&["fuzz", "--duration", "10m", "--workers", "2"]);

        run.assert_code(1);
        assert_eq!(run.summary()["failed"], 6, "{}", run.stdout);
        assert_eq!(take_started(&project), 6, "{config}");
    }
}

#[test]
fn a_number_is_reused_only_after_the_process_of_the_previous_file_has_ended() {
    let project = spans_project(ISOLATE, 4);
    // 準備ファイルが、番号ごとの目印を、プロセスの終わりまで持つ
    let bootstrap = fs::read_to_string(project.root().join("bootstrap.php")).expect("読める");
    project.file(
        "bootstrap.php",
        &format!(
            "{bootstrap}$held = getenv('PTEST_TEST_MARKS') . '/held-' . getenv('PTEST_WORKER');\nif (!@mkdir($held)) {{ throw new \\RuntimeException('in use'); }}\nregister_shutdown_function(function () use ($held): void {{ usleep(50000); rmdir($held); }});\n"
        ),
    );

    project.jsonl(&["run", "--workers", "2"]).assert_code(0);
}

#[test]
fn no_worker_reads_the_bootstrap_without_a_file_to_run() {
    let project = spans_project("isolate_files = true\n", 2);
    let bootstrap = fs::read_to_string(project.root().join("bootstrap.php")).expect("読める");
    // 2番のワーカーの準備が終わる前に、1番のワーカーが2つのファイルを終えられるようにする(終えなければ、
    // 1秒で進む)
    project.file(
        "bootstrap.php",
        &format!(
            "{bootstrap}$marks = getenv('PTEST_TEST_MARKS');\nfile_put_contents(\"{{$marks}}/bootstraps\", \"x\\n\", FILE_APPEND | LOCK_EX);\nif (getenv('PTEST_WORKER') === '2') {{\n    for ($i = 0; $i < 100 && count(@file(\"{{$marks}}/spans\") ?: []) < 2; $i++) {{\n        usleep(10000);\n    }}\n}}\n"
        ),
    );

    let run = project.jsonl(&["run", "--workers", "2"]);

    run.assert_code(0);
    let bootstraps =
        fs::read_to_string(project.logs.path().join("bootstraps")).expect("準備ファイルが書いた");
    assert_eq!(bootstraps.lines().count(), 2);
}

#[test]
fn fail_fast_stops_the_files_left_in_separate_workers_too() {
    let project = spans_project(ISOLATE, 5);
    project.tests("A", "", "#[Test] function a(): void { fail('stop'); }\n");

    let run = project.jsonl(&["run", "--workers", "1", "--fail-fast"]);

    run.assert_code(1);
    assert_eq!(run.summary()["not_run"], 5, "{}", run.stdout);
}

#[test]
fn a_value_other_than_a_boolean_is_an_error_before_running() {
    let project = project("sources = [\"legacy\"]\nisolate_files = \"yes\"\n", REQUIRE);
    for command in ["run", "mutate"] {
        let run = project.jsonl(&[command]);
        run.assert_code(2);
        assert_eq!(run.error_kinds(), set(&["config"]));
        assert_eq!(run.lines.len(), 1, "{}", run.stdout);
    }
}

#[test]
fn mutants_of_both_files_are_judged_by_the_tests_loading_them_only_in_separate_parents() {
    let project = project(SOURCES, REQUIRE);
    let shared = project.jsonl(&["mutate", "--workers", "1"]);
    let judged = |run: &Run| -> Vec<(String, String, Value)> {
        run.of_type("mutant")
            .iter()
            .map(|m| {
                (
                    m["file"].as_str().expect("文字列").to_owned(),
                    m["status"].as_str().expect("文字列").to_owned(),
                    m["killed_by"].clone(),
                )
            })
            .collect()
    };
    assert_eq!(
        judged(&shared),
        [
            (
                "legacy/b/Foo.php".to_owned(),
                "no_tests".to_owned(),
                Value::Null
            ),
            (
                "legacy/a/Foo.php".to_owned(),
                "killed".to_owned(),
                TESTS[0].into()
            ),
        ],
        "{}",
        shared.stdout
    );

    project.config(ISOLATE);
    let isolated = project.jsonl(&["mutate", "--workers", "1"]);

    isolated.assert_code(0);
    let mut found = judged(&isolated);
    found.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        found,
        [
            (
                "legacy/a/Foo.php".to_owned(),
                "killed".to_owned(),
                TESTS[0].into()
            ),
            (
                "legacy/b/Foo.php".to_owned(),
                "killed".to_owned(),
                TESTS[1].into()
            ),
        ]
    );
    assert_eq!(isolated.summary()["workers"], 1);
}

#[test]
fn ptest_mutate_keeps_numbers_up_to_the_workers_and_apart_among_running_tests() {
    // 接続を開く準備ファイルでは、子が止まるたびに親を起動し直す。起動し直す親も、同じ番号で動く
    for connect in [
        "",
        "$GLOBALS['server'] = stream_socket_server('tcp://127.0.0.1:0');\n",
    ] {
        let project = spans_project(ISOLATE, 5);
        let bootstrap = fs::read_to_string(project.root().join("bootstrap.php")).expect("読める");
        project
            .file(
                "bootstrap.php",
                &format!("{bootstrap}{connect}file_put_contents(getenv('PTEST_TEST_MARKS') . '/bootstraps', getenv('PTEST_WORKER') . \"\\n\", FILE_APPEND | LOCK_EX);\n"),
            )
            .file(
                "legacy/shared.php",
                "<?php\nfunction shared(int $n): int\n{\n    return $n + 1;\n}\nfunction stops(int $n): int\n{\n    if ($n < 0) {\n        exit(3);\n    }\n    return $n + 2;\n}\n",
            );
        for file in 0..5 {
            project.tests(
                &format!("G{file}"),
                "require_once __DIR__ . '/../legacy/shared.php';",
                "#[Test] function weak(): void { \\span(1); assert_true(\\shared(4) !== 0); }\n\
                 #[Test] #[Isolated] function alone(): void { \\span(1); assert_true(\\shared(4) !== 0); }\n\
                 #[Test] function calls_stops(): void { \\span(1); assert_true(\\stops(0) !== 5); }\n",
            );
        }

        let run = project.jsonl(&["mutate", "--workers", "3"]);

        // `shared()` の mutant は、全てのテストを実行して survived になる
        run.assert_code(1);
        assert!(
            run.summary()["killed"].as_u64() >= Some(5),
            "{}",
            run.stdout
        );
        assert!(
            run.summary()["survived"].as_u64() >= Some(1),
            "{}",
            run.stdout
        );
        assert_eq!(run.of_type("test"), Vec::<&Value>::new(), "{}", run.stdout);
        assert!(
            run.summary()["workers"].as_u64() <= Some(3),
            "{}",
            run.stdout
        );
        let spans = spans(&project);
        assert_numbers(&spans, 3);
        assert_eq!(
            spans.iter().map(|s| s.1).collect::<BTreeSet<_>>(),
            BTreeSet::from([1, 2, 3])
        );
        let bootstraps = fs::read_to_string(project.logs.path().join("bootstraps"))
            .expect("読める")
            .lines()
            .count();
        // テストファイルごとの親と、`#[Isolated]` のテストのあるファイルごとの、テストを実行していない親
        if connect.is_empty() {
            assert_eq!(bootstraps, 10 + 5);
        } else {
            assert!(bootstraps > 10 + 5, "{bootstraps}");
        }
    }
}

#[test]
fn a_parent_replaced_during_the_baseline_run_is_restarted_with_its_own_file_only() {
    let project = project(ISOLATE, REQUIRE);
    // 1回目だけ、プロセスを終わらせるテスト
    project.tests(
        "aaStops",
        "require_once __DIR__ . '/../legacy/a/Foo.php';",
        "#[Test] function stops(): void { exit(3); }\n#[Test] function goes_on(): void { assert_eq(5, (new \\Foo())->value(2)); }\n",
    );

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(1);
    assert_eq!(run.summary()["tests_failed"], 1, "{}", run.stdout);
    assert_eq!(run.summary()["killed"], 2, "{}", run.stdout);
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        0,
        "{}",
        run.stdout
    );
}
