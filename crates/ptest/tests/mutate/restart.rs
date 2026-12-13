use super::*;

/// 失敗した `test` の行の (ID, 最初の失敗の種別)。ID の順。
fn failure_kinds(run: &Run) -> Vec<(String, String)> {
    let mut kinds: Vec<(String, String)> = run
        .of_type("test")
        .iter()
        .filter(|t| t["status"] == "failed")
        .map(|t| {
            (
                t["id"].as_str().expect("文字列").to_owned(),
                t["failures"][0]["kind"]
                    .as_str()
                    .expect("文字列")
                    .to_owned(),
            )
        })
        .collect();
    kinds.sort();
    kinds
}

/// 境界の回収を省かせて(`PTEST_COLLECT_LIMITS=0:0:1`)、`--workers 1` で `src/twice.php` の mutant を実行する。
/// A の b_leaves は、デストラクタが `destructor` を実行する循環参照を残す。c_checks は `twice` を検証する。
/// `more` は、A の後ろに置くテストファイル(無ければ空)。
fn leaving_garbage_run(destructor: &str, more: &str) -> Run {
    let mut project = child_project().file("src/twice.php", TWICE).file(
        "tests/bootstrap.php",
        &format!("<?php\nrequire __DIR__ . '/../src/twice.php';\n{CHILD_HELPERS}"),
    );
    project = project.tests(
        "A",
        &format!(
            "final class Loop {{ public ?Loop $self = null; public function __construct() {{ $this->self = $this; }} public function __destruct() {{ {destructor} }} }}\n\
             #[Test]\nfunction a_first(): void {{ assert_true(true); }}\n\
             #[Test]\nfunction b_leaves(): void {{ new Loop(); assert_true(true); }}\n\
             #[Test]\nfunction c_checks(): void {{ assert_eq(4, \\twice(2)); }}\n\
             #[Test]\nfunction d_plain(): void {{ assert_true(true); }}\n"
        ),
    );
    if !more.is_empty() {
        project = project.tests("B", more);
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command
        .args([
            "mutate",
            "--format",
            "jsonl",
            "src/twice.php",
            "--workers",
            "1",
            "--verbose",
        ])
        .env("PTEST_COLLECT_LIMITS", "0:0:1");
    project.execute(command)
}

/// 境界の回収を省かせて(`PTEST_COLLECT_LIMITS=0:0:1`)、`--workers 1` で `src/twice.php` の mutant を実行する。
/// 最後のテスト b_leaves は、デストラクタが `twice` の結果を検証する循環参照を残す(`twice` を呼ぶのは
/// そのデストラクタだけ)。
fn destructor_checking_run() -> Run {
    let project = source_project("twice", TWICE).tests(
        "A",
        "final class Loop { public ?Loop $self = null; public function __construct() { $this->self = $this; } public function __destruct() { assert_eq(4, \\twice(2)); } }\n\
         #[Test]\nfunction a_first(): void { assert_true(true); }\n\
         #[Test]\nfunction b_leaves(): void { new Loop(); assert_true(true); }\n",
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command
        .args([
            "mutate",
            "--format",
            "jsonl",
            "src/twice.php",
            "--workers",
            "1",
            "--verbose",
        ])
        .env("PTEST_COLLECT_LIMITS", "0:0:1");
    project.execute(command)
}

#[test]
fn restart_skips_only_the_listed_case_that_stopped_the_parent() {
    let project = source_project("twice", TWICE).tests(
        "Rows",
        r#"#[Test, \Ptest\Cases(['bad' => [0], 'good' => [1]])]
        function rows(int $n): void {
            if (!$n) { exit(3); }
            file_put_contents(getenv('MARKS') . '/good', 'x', FILE_APPEND);
            assert_eq(1, $n);
        }"#,
    );
    let run = project.mutate(&["src/twice.php", "--workers", "1"]);
    assert_eq!(run.failed_tests(), ["T\\Rows\\rows[bad]"], "{}", run.stdout);
    assert_eq!(std::fs::read(project.marks().join("good")).unwrap(), b"xx");
}

#[test]
fn every_case_of_a_cases_from_test_whose_function_stops_a_parent_started_again_fails_when_repeated()
{
    // a_exits が親を止めるので、親を起動し直す。b_rows の組を返す関数は、2回目の呼び出し(起動し直した親での
    // 呼び出し)でだけ exit() を呼び、組の一覧が届く前に親を止める
    let project = source_project("twice", TWICE).tests(
        "Rows",
        "function rows(): array { $calls = getenv('MARKS') . '/calls'; file_put_contents($calls, \"x\\n\", FILE_APPEND); if (count(file($calls)) === 2) { exit(4); } return ['a' => [1], 'b' => [2]]; }\n\
         #[Test]\nfunction a_exits(): void { exit(3); }\n\
         #[Test]\n#[CasesFrom('rows')]\nfunction b_rows(int $n): void { assert_eq(2 * $n, \\twice($n)); }\n",
    );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Rows\\a_exits".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    let mut repeated: Vec<&str> = run
        .repeated()
        .iter()
        .map(|t| t["id"].as_str().expect("文字列"))
        .collect();
    repeated.sort_unstable();
    assert_eq!(
        repeated,
        vec!["T\\Rows\\b_rows[a]", "T\\Rows\\b_rows[b]"],
        "{}",
        run.stdout
    );
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        2,
        "{}",
        run.stdout
    );
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "survived", "{}", run.stdout);
    assert_eq!(twice["unexecuted"], true, "{}", run.stdout);
}

#[test]
fn a_parent_recreated_by_a_cases_from_function_that_times_out_is_started_again_and_runs_the_tests_before_it()
 {
    // b_rows の組を返す関数は上限時間(1 秒)を超えるので、親は作り直される。a_sets が静的プロパティに入れた値は、
    // 作り直した親には無い。起動し直した親は a_sets を実行するので、その子の c_checks には見える
    let project = child_project()
        .file("src/twice.php", TWICE)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\nrequire __DIR__ . '/../src/twice.php';\n{CHILD_HELPERS}"
            ),
        )
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Slow",
            "final class Box { public static int $value = 0; }\n\
             function rows(): array { usleep(2000000); return ['a' => [1]]; }\n\
             #[Test]\nfunction a_sets(): void { Box::$value = 7; assert_true(true); }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction b_rows(int $n): void { assert_true(true); }\n\
             #[Test]\nfunction c_checks(): void { if (\\in_child() && Box::$value === 7) { file_put_contents(getenv('MARKS') . '/saw-a', ''); } assert_eq(4, \\twice(2)); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\Slow\\b_rows".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.mutant_of("twice")["status"], "killed", "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "saw-"),
        vec!["saw-a".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn every_case_of_a_cases_from_test_whose_function_times_out_in_a_parent_started_again_fails_when_repeated()
 {
    // a_exits が親を止めるので、親を起動し直す。b_rows の組を返す関数は、2回目の呼び出し(起動し直した親での
    // 呼び出し)でだけ上限時間(1 秒)を超え、組の一覧が届く前に親を止める
    let project = source_project("twice", TWICE)
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Rows",
            "function rows(): array { $calls = getenv('MARKS') . '/calls'; file_put_contents($calls, \"x\\n\", FILE_APPEND); if (count(file($calls)) === 2) { usleep(2000000); } return ['a' => [1], 'b' => [2]]; }\n\
             #[Test]\nfunction a_exits(): void { exit(3); }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction b_rows(int $n): void { assert_eq(2 * $n, \\twice($n)); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    let mut repeated: Vec<&str> = run
        .repeated()
        .iter()
        .map(|t| t["id"].as_str().expect("文字列"))
        .collect();
    repeated.sort_unstable();
    assert_eq!(
        repeated,
        vec!["T\\Rows\\b_rows[a]", "T\\Rows\\b_rows[b]"],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        run.mutant_of("twice")["status"],
        "survived",
        "{}",
        run.stdout
    );
}

#[test]
fn a_parent_recreated_to_load_a_file_again_after_a_destructor_stopped_its_loading_is_started_again()
{
    // 境界の回収を省くので、A の b_leaves が残した循環参照は、B の読み込みの間の回収で壊され、そのデストラクタが
    // 投げた例外で読み込みが止まる。本体は新しいワーカーで B を読み込み直すので、その親は a_sets を実行して
    // いない。起動し直した親は a_sets を実行するので、その子の B\checks には a_sets が入れた値が見える
    let project = child_project()
        .file("src/twice.php", TWICE)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\nrequire __DIR__ . '/../src/twice.php';\n{CHILD_HELPERS}"
            ),
        )
        .tests(
            "A",
            "final class Box { public static int $value = 0; }\n\
             final class Loop { public ?Loop $self = null; public function __construct() { $this->self = $this; } public function __destruct() { throw new \\RuntimeException('loop'); } }\n\
             #[Test]\nfunction a_sets(): void { Box::$value = 7; assert_true(true); }\n\
             #[Test]\nfunction b_leaves(): void { new Loop(); assert_true(true); }\n",
        )
        .tests(
            "B",
            "for ($i = 0; $i < 30000; $i++) { $o = new \\stdClass(); $o->self = $o; unset($o); }\n\
             #[Test]\nfunction checks(): void { if (\\in_child() && \\T\\A\\Box::$value === 7) { file_put_contents(getenv('MARKS') . '/saw-a', ''); } assert_eq(4, \\twice(2)); }\n",
        );
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command
        .args([
            "mutate",
            "--format",
            "jsonl",
            "src/twice.php",
            "--workers",
            "1",
            "--verbose",
        ])
        .env("PTEST_COLLECT_LIMITS", "0:0:1");
    let run = project.execute(command);
    assert_eq!(run.mutant_of("twice")["status"], "killed", "{}", run.stdout);
    // 読み込みを止めたのは b_leaves が残したものなので、起動し直した親は b_leaves を実行しない。b_leaves は、
    // 通過記録を取る実行の失敗として1回だけ出る
    assert!(run.repeated().is_empty(), "{}", run.stdout);
    let leaves: Vec<&Value> = run
        .of_type("test")
        .into_iter()
        .filter(|t| t["id"] == "T\\A\\b_leaves")
        .collect();
    assert_eq!(leaves.len(), 1, "{}", run.stdout);
    assert_eq!(leaves[0]["status"], "failed", "{}", run.stdout);
    assert_eq!(
        marks_named(&project, "saw-"),
        vec!["saw-a".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_cases_from_function_of_an_isolated_test_that_times_out_fails_as_in_run() {
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Rows",
            "function rows(): array { usleep(2000000); return ['a' => [1]]; }\n\
             #[Test]\n#[Isolated]\n#[CasesFrom('rows')]\nfunction slow(int $n): void { assert_eq(1, $n); }\n",
        );
    let expected = vec![("T\\Rows\\slow".to_owned(), "data".to_owned())];
    assert_eq!(
        failure_kinds(&project.command(&["run", "--format", "jsonl"])),
        expected
    );
    let run = project.mutate(&[]);
    assert_eq!(
        failure_kinds(&run),
        expected,
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_cases_from_function_of_an_isolated_test_that_times_out_when_called_again_fails_as_in_run() {
    // 組 a は exit() を呼ぶので、残りの組は関数を呼び直して続ける。関数は、2回目の呼び出しでだけ上限時間
    // (1 秒)を超える
    let project = marked_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 1\n",
        )
        .tests(
            "Rows",
            "function rows(): array { $calls = getenv('MARKS') . '/calls'; file_put_contents($calls, \"x\\n\", FILE_APPEND); if (count(file($calls)) === 2) { usleep(2000000); } return ['a' => [true], 'b' => [false]]; }\n\
             #[Test]\n#[Isolated]\n#[CasesFrom('rows')]\nfunction each(bool $exits): void { if ($exits) { exit(3); } assert_true(true); }\n",
        );
    let in_run = failure_kinds(&project.command(&["run", "--format", "jsonl"]));
    assert_eq!(
        in_run,
        vec![
            ("T\\Rows\\each[a]".to_owned(), "crash".to_owned()),
            ("T\\Rows\\each[b]".to_owned(), "data".to_owned()),
        ]
    );
    fs::remove_file(project.marks().join("calls")).expect("消せる");
    let run = project.mutate(&[]);
    assert_eq!(failure_kinds(&run), in_run, "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_file_that_loaded_and_failed_to_load_again_after_its_test_stopped_the_parent_is_loaded_in_the_restart()
 {
    // B は読み込みの間に A の関数を呼ぶ。b2 が親を止めると、新しいワーカーは A を読み込まずに B を読み込み直す
    // ので失敗する。B は通過記録を取る実行で読み込めて、b1 が成功したので、起動し直した親は B を読み込む
    let project = source_project("twice", TWICE)
        .tests(
            "A",
            "function helper(): int { return 1; }\n#[Test]\nfunction a(): void { assert_true(true); }\n",
        )
        .tests(
            "B",
            "\\T\\A\\helper();\n\
             #[Test]\nfunction b1(): void { assert_eq(4, \\twice(2)); }\n\
             #[Test]\nfunction b2(): void { exit(3); }\n\
             #[Test]\nfunction b3(): void { assert_true(true); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert!(
        run.of_type("error").is_empty(),
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(run.mutant_of("twice")["status"], "killed", "{}", run.stdout);
}

#[test]
fn a_test_that_failed_in_the_pass_record_run_is_not_also_output_as_failing_when_repeated_when_its_file_fails_to_load()
 {
    // 起動し直した親では、a_defines が残した値のために B を読み込めない。B の y_crashes は、通過記録を取る
    // 実行で失敗として出たので、2回目に失敗するテストとしては出ない。成功していた z_checks だけが出る
    let project = source_project("twice", TWICE)
        .tests(
            "A",
            "#[Test]\nfunction a_defines(): void { $GLOBALS['poison'] = true; assert_true(true); }\n\
             #[Test]\nfunction x_crashes(): void { exit(3); }\n",
        )
        .tests(
            "B",
            "if (isset($GLOBALS['poison'])) { throw new \\RuntimeException('poisoned'); }\n\
             #[Test]\nfunction y_crashes(): void { exit(4); }\n\
             #[Test]\nfunction z_checks(): void { assert_eq(4, \\twice(2)); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--workers", "1", "--verbose"]);
    assert_eq!(
        run.failed_tests(),
        vec!["T\\A\\x_crashes".to_owned(), "T\\B\\y_crashes".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    let repeated: Vec<&Value> = run.repeated();
    assert_eq!(repeated.len(), 1, "{}", run.stdout);
    assert_eq!(repeated[0]["id"], "T\\B\\z_checks", "{}", run.stdout);
    assert_eq!(run.summary()["tests_failed"], 2, "{}", run.stdout);
    assert_eq!(
        run.summary()["tests_fail_when_repeated"],
        1,
        "{}",
        run.stdout
    );
}

#[test]
fn a_destructor_left_while_collections_are_skipped_that_stops_the_next_load_in_a_restart_blames_no_later_test()
 {
    // B の読み込みの間の回収で、b_leaves が残した循環参照のデストラクタが例外を投げて、読み込みが止まる。
    // 起動し直した親は境界の回収を省かないので、デストラクタは b_leaves の境界で動き、後のテストを止めた
    // テストにしない
    let run = leaving_garbage_run(
        "throw new \\RuntimeException('loop');",
        "for ($i = 0; $i < 30000; $i++) { $o = new \\stdClass(); $o->self = $o; unset($o); }\n\
         #[Test]\nfunction checks(): void { assert_true(true); }\n",
    );
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "killed", "{}{}", run.stdout, run.stderr);
    assert_eq!(twice["killed_by"], "T\\A\\c_checks", "{}", run.stdout);
    assert!(
        !run.repeated_ids().contains(&"T\\A\\c_checks".to_owned()),
        "{}",
        run.stdout
    );
}

#[test]
fn a_destructor_left_while_collections_are_skipped_that_exits_in_the_last_collection_of_a_restart_blames_no_later_test()
 {
    let run = leaving_garbage_run("exit(3);", "");
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "killed", "{}{}", run.stdout, run.stderr);
    assert_eq!(twice["killed_by"], "T\\A\\c_checks", "{}", run.stdout);
    assert!(
        !run.repeated_ids().contains(&"T\\A\\c_checks".to_owned()),
        "{}",
        run.stdout
    );
}

#[test]
fn a_mutant_only_a_destructor_run_in_the_last_skipped_collection_reaches_is_run() {
    let run = destructor_checking_run();
    let twice = run.mutant_of("twice");
    assert_eq!(twice["unexecuted"], false, "{}{}", run.stdout, run.stderr);
    assert_eq!(twice["status"], "killed", "{}", run.stdout);
    assert_eq!(twice["killed_by"], "T\\A\\b_leaves", "{}", run.stdout);
}
