//! `isolate_files = true` の `ptest mutate` を、テストファイルごとに進める: 通過記録を取る実行、そのファイルの
//! mutant、親の終了の順。

use std::os::unix::fs::PermissionsExt;

use super::*;

const ISOLATE: &str = "isolate_files = true\n";

/// 準備ファイルの初めに置く、記録のための関数。`say()` は、記録 `log` に1行足す。`in_child()` は、準備ファイルを
/// 読み込んだ php ワーカーから fork した子の中か。
const HELPERS: &str = "<?php\n\
    define('PARENT', getmypid());\n\
    function in_child(): bool { return getmypid() !== PARENT; }\n\
    function say(string $what): void { file_put_contents(getenv('PTEST_TEST_MARKS') . '/log', $what . \"\\n\", FILE_APPEND | LOCK_EX); }\n";

/// `PTEST_WORKER` の番号ごとの排他ロックを、待たずに取って、プロセスが終わるまで持つ。
const LOCK: &str = "$GLOBALS['lock'] = fopen(getenv('PTEST_TEST_MARKS') . '/lock-' . getenv('PTEST_WORKER'), 'c');\n\
    if (!flock($GLOBALS['lock'], LOCK_EX | LOCK_NB)) { throw new \\RuntimeException('this number is in use'); }\n";

/// 準備ファイルが [`HELPERS`] と `bootstrap` のプロジェクト。
fn project(config: &str, bootstrap: &str) -> Project {
    let project = Project::new(&format!("bootstrap = \"bootstrap.php\"\n{config}"));
    project.file("bootstrap.php", &format!("{HELPERS}{bootstrap}"));
    project
}

/// `src/{name}.php` に、`$n + {added}` を返す関数 `{name}` を書く(mutant が1件。`added` が 0 なら、等価な mutant)。
fn adds(project: &Project, name: &str, added: u32) {
    project.file(
        &format!("src/{name}.php"),
        &format!("<?php\nfunction {name}(int $n): int\n{{\n    return $n + {added};\n}}\n"),
    );
}

fn load(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!("require_once __DIR__ . '/../src/{name}.php';"))
        .collect()
}

fn log(project: &Project) -> Vec<String> {
    fs::read_to_string(project.logs.path().join("log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// 関数ごとの、mutant の状態(1つの関数に mutant が1件のプロジェクトで使う)。
fn statuses(run: &Run) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = run
        .of_type("mutant")
        .iter()
        .map(|m| {
            let text = |key: &str| m[key].as_str().expect("文字列").to_owned();
            (text("function"), text("status"))
        })
        .collect();
    found.sort();
    found
}

fn expected(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(name, status)| ((*name).to_owned(), (*status).to_owned()))
        .collect()
}

#[test]
fn two_parents_with_the_same_number_never_exist_at_once() {
    for workers in ["1", "3"] {
        let project = project(ISOLATE, LOCK);
        adds(&project, "shared", 0);
        for file in 0..5 {
            let name = format!("f{file}");
            adds(&project, &name, 1);
            project.tests(
                &format!("F{file}"),
                &load(&["shared", &name]),
                &format!("#[Test] function t(): void {{ assert_eq(4, \\{name}(3)); assert_eq(3, \\shared(3)); }}\n"),
            );
        }
        adds(&project, "mixed", 1);
        adds(&project, "alone", 1);
        project
            .tests(
                "Mixed",
                &load(&["shared", "mixed"]),
                "#[Test] #[Isolated] function i(): void { assert_eq(4, \\mixed(3)); assert_eq(3, \\shared(3)); }\n\
                 #[Test] function t(): void { assert_eq(3, \\shared(3)); }\n",
            )
            .tests(
                "Only",
                &load(&["alone"]),
                "#[Test] #[Isolated] function i(): void { assert_eq(4, \\alone(3)); }\n",
            );

        let run = project.jsonl(&["mutate", "--workers", workers]);

        // 等価な `shared` の mutant だけが残る
        run.assert_code(1);
        assert_eq!(
            statuses(&run),
            expected(&[
                ("alone", "killed"),
                ("f0", "killed"),
                ("f1", "killed"),
                ("f2", "killed"),
                ("f3", "killed"),
                ("f4", "killed"),
                ("mixed", "killed"),
                ("shared", "survived"),
            ]),
            "{workers} workers"
        );
        assert_eq!(run.of_type("test"), Vec::<&Value>::new());
    }
}

#[test]
fn each_test_runs_once_in_the_process_ptest_started() {
    // 自分の pid と親の pid を書く。準備ファイルを読み込んだプロセスの親が、本体である
    let pids = "function parent_pid(): string { $stat = (string) file_get_contents('/proc/self/stat'); return explode(' ', substr($stat, strrpos($stat, ')') + 2))[1]; }\n\
        say('main ' . parent_pid());\n\
        function ran(string $test): void { say('ran ' . $test . ' ' . getmypid() . ' ' . parent_pid()); }\n";
    let project = project(ISOLATE, pids);
    adds(&project, "shared", 0);
    for file in ["A", "B", "C"] {
        project.tests(
            file,
            &load(&["shared"]),
            &format!(
                "#[Test] function one(): void {{ \\ran('{file}one'); assert_eq(3, \\shared(3)); }}\n\
                 #[Test] function two(): void {{ \\ran('{file}two'); assert_eq(5, \\shared(5)); }}\n"
            ),
        );
    }

    let run = project.jsonl(&["mutate", "--workers", "2"]);

    run.assert_code(1);
    let log = log(&project);
    let main = log
        .iter()
        .find_map(|l| l.strip_prefix("main "))
        .expect("準備ファイルが書いた");
    let runs: Vec<Vec<&str>> = log
        .iter()
        .filter_map(|l| l.strip_prefix("ran "))
        .map(|l| l.split(' ').collect())
        .collect();
    let mut direct: Vec<&str> = runs.iter().filter(|r| r[2] == main).map(|r| r[0]).collect();
    direct.sort_unstable();
    assert_eq!(direct, ["Aone", "Atwo", "Bone", "Btwo", "Cone", "Ctwo"]);
    // 子でも、mutant を有効にして1回ずつ実行した
    assert_eq!(runs.len(), 12, "{log:?}");
}

/// 準備ファイルが、番号ごとの SQLite の DB を作り直してから `connection` を実行し、テストファイルが読み込みの間に
/// 入れた行にテストが頼るプロジェクトで、見つかる mutant が killed に、等価な mutant が survived になることを
/// 確かめる。行が無ければ、テストは `missing` を実行する。
fn assert_judged_with_a_recreated_database(connection: &str, missing: &str) {
    let project = project(
        ISOLATE,
        &format!(
            "define('DB', getenv('PTEST_TEST_MARKS') . '/db-' . getenv('PTEST_WORKER') . '.sqlite');\n\
             @unlink(DB);\n\
             function db(): PDO {{ return new PDO('sqlite:' . DB); }}\n\
             db()->exec('CREATE TABLE items (name TEXT)');\n\
             function rows(string $name): array {{ return db()->query(\"SELECT name FROM items WHERE name = '$name'\")->fetchAll(); }}\n\
             {connection}"
        ),
    );
    let mut right = Vec::new();
    for file in 0..4 {
        let (found, same) = (format!("found{file}"), format!("same{file}"));
        adds(&project, &found, 1);
        adds(&project, &same, 0);
        project.tests(
            &format!("T{file}"),
            &format!(
                "{}\\db()->exec(\"INSERT INTO items VALUES ('r{file}')\");",
                load(&[&found, &same])
            ),
            &format!(
                "#[Test] function found(): void {{ $v = \\{found}(2); if (\\rows('r{file}') === []) {{ {missing} }} assert_eq(3, $v); }}\n\
                 #[Test] function same(): void {{ $v = \\{same}(2); if (\\rows('r{file}') === []) {{ {missing} }} assert_eq(2, $v); }}\n"
            ),
        );
        right.push((found, "killed".to_owned()));
        right.push((same, "survived".to_owned()));
    }
    right.sort();

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(1);
    assert_eq!(statuses(&run), right, "{}", run.stdout);
    assert_eq!(run.of_type("test"), Vec::<&Value>::new(), "{}", run.stdout);
}

#[test]
fn a_database_recreated_for_each_number_with_an_open_connection_does_not_kill_equivalent_mutants() {
    assert_judged_with_a_recreated_database(
        "$GLOBALS['connection'] = stream_socket_server('tcp://127.0.0.1:0');\n",
        "exit(3);",
    );
}

#[test]
fn a_database_recreated_for_each_number_does_not_hide_a_mutant_the_tests_find() {
    // 行が無いと、テストは何も確かめずに成功する
    assert_judged_with_a_recreated_database("", "return;");
}

#[test]
fn a_mutant_killed_in_an_earlier_file_does_not_run_in_a_later_one() {
    let project = project(ISOLATE, "");
    adds(&project, "early", 1);
    adds(&project, "late", 1);
    project
        .tests(
            "A",
            &load(&["early", "late"]),
            "#[Test] function early(): void { assert_eq(4, \\early(3)); }\n\
             #[Test] function late(): void { \\late(3); assert_true(true); }\n",
        )
        .tests(
            "B",
            &load(&["early", "late"]),
            "#[Test] function early(): void { \\early(3); if (\\in_child()) { \\say('B early'); } assert_true(true); }\n\
             #[Test] function late(): void { if (\\in_child()) { \\say('B late'); } assert_eq(4, \\late(3)); }\n",
        );

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(0);
    let killed_by: Vec<(&str, &str)> = run
        .of_type("mutant")
        .iter()
        .map(|m| {
            (
                m["function"].as_str().expect("文字列"),
                m["killed_by"].as_str().expect("文字列"),
            )
        })
        .collect();
    assert_eq!(
        killed_by.into_iter().collect::<BTreeSet<_>>(),
        BTreeSet::from([("early", "T\\A\\early"), ("late", "T\\B\\late")])
    );
    // 1回は mutant を有効にして、1回は mutant なしで
    assert_eq!(log(&project), ["B late", "B late"]);
}

#[test]
fn a_parent_ends_through_its_shutdown_functions_before_the_next_one_starts() {
    let project = project(
        ISOLATE,
        "say('start ' . getmypid());\nregister_shutdown_function(function (): void { usleep(20000); say('end ' . getmypid()); });\n",
    );
    for file in ["A", "B", "C"] {
        let name = format!("of_{}", file.to_lowercase());
        adds(&project, &name, 1);
        let isolated = if file == "B" {
            "#[Test] #[Isolated] function i(): void { assert_true(true); }\n"
        } else {
            ""
        };
        project.tests(
            file,
            &load(&[&name]),
            &format!("#[Test] function t(): void {{ assert_eq(4, \\{name}(3)); }}\n{isolated}"),
        );
    }

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(0);
    let log = log(&project);
    // B には、`#[Isolated]` のテストのための、テストを実行していない親もある
    assert_eq!(log.len(), 2 * 4, "{log:?}");
    for ended in log.chunks(2) {
        let pid = ended[0].strip_prefix("start ").expect("始まりが先");
        assert_eq!(ended[1], format!("end {pid}"), "{log:?}");
    }
}

#[test]
fn a_parent_that_cannot_load_its_file_ends_through_its_shutdown_functions_too() {
    let project = project(
        ISOLATE,
        "say('start ' . getmypid());\nregister_shutdown_function(function (): void { say('end ' . getmypid()); });\n",
    );
    adds(&project, "of_c", 1);
    let broken = "throw new \\RuntimeException('broken');";
    project
        .tests(
            "A",
            broken,
            "#[Test] function t(): void { }\n#[Test] #[Isolated] function i(): void { }\n",
        )
        .tests("B", broken, "#[Test] #[Isolated] function i(): void { }\n")
        .tests(
            "C",
            &load(&["of_c"]),
            "#[Test] function t(): void { assert_eq(4, \\of_c(3)); }\n",
        );

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(1);
    let log = log(&project);
    // A の2つの部分、B、C の親
    assert_eq!(log.len(), 2 * 4, "{log:?}");
    for ended in log.chunks(2) {
        let pid = ended[0].strip_prefix("start ").expect("始まりが先");
        assert_eq!(ended[1], format!("end {pid}"), "{log:?}");
    }
}

#[test]
fn a_file_that_fails_to_load_only_when_its_parent_starts_again_is_still_judged_by_its_isolated_tests()
 {
    // Mixed は、通過記録を取る実行の2つの親では読み込め、最後の実行し直しのために起動し直した親でだけ、
    // 読み込めない
    let project = project(ISOLATE, "");
    project
        .file(
            "src/slow.php",
            "<?php\nfunction slow(int $a, int $b): int\n{\n    $n = $a - $b;\n    usleep($n);\n    return $n;\n}\n",
        )
        .tests(
            "Mixed",
            &format!(
                "{}\\say('load');\nif (count(file(getenv('PTEST_TEST_MARKS') . '/log')) === 3) {{ throw new \\RuntimeException('once'); }}",
                load(&["slow"])
            ),
            "#[Test] function waits(): void { \\slow(3000000, 2999000); assert_true(true); }\n\
             #[Test] #[Isolated] function checks(): void { assert_eq(1, \\slow(3, 2)); }\n",
        );

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(0);
    let repeated: Vec<(&Value, &Value)> = run
        .of_type("test")
        .iter()
        .map(|t| (&t["id"], &t["status"]))
        .collect();
    assert_eq!(
        repeated,
        [(&"T\\Mixed\\waits".into(), &"fails_when_repeated".into())],
        "{}",
        run.stdout
    );
    let mutant = run.of_type("mutant")[0];
    assert_eq!(mutant["status"], "killed", "{mutant}");
    assert_eq!(mutant["killed_by"], "T\\Mixed\\checks", "{mutant}");
    assert_eq!(log(&project), ["load"; 4]);
}

/// ロックを取る準備ファイルと、止まらなくなる mutant と、遅くなるだけの mutant のあるプロジェクトを、`workers` で
/// 判定する。止まらなくなる mutant のテストには、属性 `attribute` を付ける。
fn assert_timeouts_are_judged_after_all_files(workers: &str, attribute: &str) {
    let project = project(ISOLATE, LOCK);
    project
        .file(
            "src/slow.php",
            "<?php\nfunction slow(int $a, int $b): void\n{\n    usleep($a - $b);\n}\n",
        )
        .file(
            "src/spin.php",
            "<?php\nfunction spin(int $n): int\n{\n    $i = 0;\n    while ($i !== $n) {\n        $i = $i + 1;\n    }\n    return $i;\n}\n",
        );
    for file in ["A", "B"] {
        project.tests(
            file,
            &load(&["slow"]),
            &format!("#[Test] function waits(): void {{ \\say('{file}' . (\\in_child() ? ' child' : ' parent')); \\slow(500000, 499000); assert_true(true); }}\n"),
        );
    }
    project.tests(
        "C",
        &load(&["spin"]),
        &format!("#[Test] {attribute} function spins(): void {{ \\say('C' . (\\in_child() ? ' child' : ' parent')); assert_eq(3, \\spin(3)); }}\n"),
    );

    let run = project.jsonl(&["mutate", "--workers", workers]);

    run.assert_code(1);
    let of = |function: &str, original: &str| {
        run.of_type("mutant")
            .into_iter()
            .find(|m| m["function"] == function && m["original"] == original)
            .unwrap_or_else(|| panic!("{function} {original}: {}", run.stdout))
            .clone()
    };
    assert_eq!(of("slow", "$a - $b")["status"], "survived");
    let endless = of("spin", "$i + 1");
    assert_eq!(endless["status"], "killed");
    assert_eq!(endless["killed_kind"], "timeout");
    assert_eq!(run.of_type("test"), Vec::<&Value>::new());
    if workers == "1" {
        let log = log(&project);
        let last_file = log.iter().position(|l| l == "C parent").expect("実行した");
        // A で上限を超えた mutant は、B では始めず、全てのファイルの後に、A から実行し直す
        assert!(!log[..last_file].contains(&"B child".to_owned()), "{log:?}");
        assert!(log[last_file..].contains(&"A child".to_owned()), "{log:?}");
        assert!(log[last_file..].contains(&"B child".to_owned()), "{log:?}");
    }
}

#[test]
fn a_mutant_that_timed_out_runs_again_after_all_files_with_one_worker() {
    assert_timeouts_are_judged_after_all_files("1", "");
}

#[test]
fn a_mutant_of_an_isolated_test_that_timed_out_runs_again_after_all_files_with_two_workers() {
    assert_timeouts_are_judged_after_all_files("2", "#[Isolated]");
}

#[test]
fn isolated_tests_and_the_others_of_one_file_both_judge_and_share_no_state() {
    let project = project(ISOLATE, "say('start');\n");
    for name in ["by_other", "by_isolated"] {
        adds(&project, name, 1);
    }
    adds(&project, "by_both", 0);
    project.tests(
        "Both",
        &format!(
            "final class Box {{ public static int $value = 0; }}\n{}",
            load(&["by_other", "by_isolated", "by_both"])
        ),
        "#[Test] function a_sets(): void { Box::$value = 5; assert_eq(4, \\by_other(3)); assert_eq(3, \\by_both(3)); }\n\
         #[Test] #[Isolated] function b_isolated(): void { assert_eq(0, Box::$value); Box::$value = 7; assert_eq(4, \\by_isolated(3)); assert_eq(3, \\by_both(3)); }\n\
         #[Test] function c_after(): void { assert_eq(5, Box::$value); }\n",
    );

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(1);
    assert_eq!(run.of_type("test"), Vec::<&Value>::new(), "{}", run.stdout);
    assert_eq!(
        statuses(&run),
        expected(&[
            ("by_both", "survived"),
            ("by_isolated", "killed"),
            ("by_other", "killed"),
        ])
    );
    let both = run
        .of_type("mutant")
        .into_iter()
        .find(|m| m["function"] == "by_both")
        .expect("ある");
    assert_eq!(both["tests_total"], 2, "{both}");
    assert_eq!(log(&project), ["start", "start"]);
}

#[test]
fn a_file_with_isolated_tests_only_starts_one_parent_and_still_records_the_lines_run_while_loading()
{
    let project = project(ISOLATE, "say('start');\n");
    for name in ["in_load", "in_test"] {
        adds(&project, name, 1);
    }
    project.tests(
        "Only",
        &format!("{}\\in_load(1);", load(&["in_load", "in_test"])),
        "#[Test] #[Isolated] function one(): void { assert_eq(4, \\in_test(3)); }\n\
         #[Test] #[Skip('later')] function skipped(): void { }\n\
         #[Test] #[Isolated] function two(): void { assert_eq(5, \\in_test(4)); }\n",
    );

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(0);
    assert_eq!(
        statuses(&run),
        expected(&[("in_load", "load_only"), ("in_test", "killed")])
    );
    assert_eq!(log(&project), ["start"]);
}

#[test]
fn an_isolated_only_file_that_does_not_load_fails_each_of_its_tests() {
    let project = project(ISOLATE, "say('start');\n");
    adds(&project, "in_load", 1);
    project.tests(
        "Broken",
        &format!(
            "{}\\in_load(1); throw new \\RuntimeException('broken');",
            load(&["in_load"])
        ),
        "#[Test] #[Isolated] function one(): void { }\n\
         #[Test] #[Isolated] #[Cases(['a' => [1], 'b' => [2]])] function two(int $n): void { }\n",
    );

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(1);
    let failed: Vec<(&str, &str)> = run
        .of_type("test")
        .iter()
        .map(|t| {
            (
                t["id"].as_str().expect("文字列"),
                t["failures"][0]["kind"].as_str().expect("文字列"),
            )
        })
        .collect();
    assert_eq!(
        failed,
        [
            ("T\\Broken\\one", "load"),
            ("T\\Broken\\two[a]", "load"),
            ("T\\Broken\\two[b]", "load"),
        ]
    );
    assert_eq!(statuses(&run), expected(&[("in_load", "load_only")]));
    assert_eq!(log(&project), ["start"]);
}

#[test]
fn mutants_run_after_every_baseline_run_only_without_the_setting() {
    for (config, workers) in [("", "1"), ("", "2"), (ISOLATE, "1")] {
        let project = project(config, "");
        for (file, name) in [("A", "of_a"), ("B", "of_b")] {
            adds(&project, name, 1);
            project.tests(
                file,
                &load(&[name]),
                &format!("#[Test] function t(): void {{ \\say(\\in_child() ? 'child' : 'parent'); assert_eq(4, \\{name}(3)); }}\n"),
            );
        }

        project
            .jsonl(&["mutate", "--workers", workers])
            .assert_code(0);

        // 子は、mutant を有効にして1回、mutant なしで1回
        let right = if config.is_empty() {
            ["parent", "parent", "child", "child", "child", "child"]
        } else {
            ["parent", "child", "child", "parent", "child", "child"]
        };
        assert_eq!(log(&project), right, "{config} {workers}");
    }
}

#[test]
fn a_bootstrap_that_fails_for_a_later_file_stops_the_run_after_the_mutants_of_the_earlier_one() {
    let project = project(
        ISOLATE,
        "say('start');\nif (count(file(getenv('PTEST_TEST_MARKS') . '/log')) > 1) { throw new \\RuntimeException('second'); }\n",
    );
    adds(&project, "of_a", 1);
    for file in ["A", "B"] {
        project.tests(
            file,
            &load(&["of_a"]),
            "#[Test] function t(): void { if (\\in_child()) { \\say('child'); } assert_eq(4, \\of_a(3)); }\n",
        );
    }

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(2);
    // 記録が3行(準備ファイルと、mutant ありとなしの子)になった後の、次の親の準備ファイルで止まる
    assert_eq!(log(&project), ["start", "child", "child", "start"]);
    assert_eq!(run.error_kinds(), set(&["bootstrap"]));
    assert_eq!(run.of_type("summary"), Vec::<&Value>::new());
}

#[test]
fn a_test_that_stops_the_parent_started_again_after_the_baseline_run_is_reported() {
    // 1回目に最初のテストが親を止めるので、通過記録を取る実行の後に、親を起動し直す。2件目のテストは、起動し直した
    // 親でだけ、その親を止める。どちらのテストも、mutant の演算子を実行しない
    let project = project(ISOLATE, "");
    adds(&project, "other", 1);
    project
        .tests(
            "A",
            "",
            "#[Test] function stops(): void { exit(3); }\n\
             #[Test] function once(): void { $mark = getenv('PTEST_TEST_MARKS') . '/once'; if (file_exists($mark)) { exit(4); } touch($mark); assert_true(true); }\n",
        )
        .tests(
            "B",
            &load(&["other"]),
            "#[Test] function t(): void { assert_eq(4, \\other(3)); }\n",
        );

    let run = project.jsonl(&["mutate", "--workers", "1"]);

    run.assert_code(1);
    let tests: Vec<(&str, &str)> = run
        .of_type("test")
        .iter()
        .map(|t| {
            (
                t["id"].as_str().expect("文字列"),
                t["status"].as_str().expect("文字列"),
            )
        })
        .collect();
    assert_eq!(
        tests,
        [
            ("T\\A\\stops", "failed"),
            ("T\\A\\once", "fails_when_repeated")
        ]
    );
    assert_eq!(statuses(&run), expected(&[("other", "killed")]));
}

/// テストファイル A(読み込みのコード `load` と、テスト `tests`)を進めている間に、別の番号の次の親の準備ファイルを
/// 失敗させて、実行を止める。返すのは、A を進めた番号の php ワーカーを起動した回数。A は、[`READY`] を実行してから、
/// 止まるのを待つ。
fn starts_of_the_number_running_a(load: &str, tests: &str) -> usize {
    let project = project(
        "",
        "if (file_exists(getenv('PTEST_TEST_MARKS') . '/mark')) { throw new \\RuntimeException('stop'); }\n",
    );
    project
        .file(
            "php.sh",
            &format!(
                "#!/bin/sh\necho \"spawn $PTEST_WORKER\" >> \"$PTEST_TEST_MARKS/log\"\nexec '{}' \"$@\"\n",
                fixture("php-with-ptest").display()
            ),
        )
        .file(
            "ptest.toml",
            &format!("php = \"./php.sh\"\nbootstrap = \"bootstrap.php\"\n{ISOLATE}"),
        )
        .tests("A", load, tests)
        .tests(
            "B",
            "",
            "#[Test] function t(): void { while (!file_exists(getenv('PTEST_TEST_MARKS') . '/ready')) { usleep(1000); } touch(getenv('PTEST_TEST_MARKS') . '/mark'); assert_true(true); }\n",
        )
        .tests("C", "", "#[Test] function t(): void { assert_true(true); }\n");
    let php = project.root().join("php.sh");
    fs::set_permissions(php, fs::Permissions::from_mode(0o755)).expect("実行できるようにする");
    adds(&project, "unused", 1);

    let run = project.jsonl(&["mutate", "--workers", "2"]);

    run.assert_code(2);
    assert_eq!(run.error_kinds(), set(&["bootstrap"]), "{}", run.stdout);
    let number = fs::read_to_string(project.logs.path().join("ready")).expect("A が書いた");
    let spawned = format!("spawn {number}");
    log(&project).iter().filter(|l| **l == spawned).count()
}

/// 自分の番号を書いて、別の番号の親が失敗するまでの時間を置く。
const READY: &str = "file_put_contents(getenv('PTEST_TEST_MARKS') . '/ready', getenv('PTEST_WORKER')); usleep(1500000);";

#[test]
fn no_parent_starts_after_the_run_was_stopped_during_a_baseline_run() {
    let starts = starts_of_the_number_running_a(
        "",
        &format!("#[Test] function t(): void {{ {READY} assert_true(true); }}\n"),
    );

    assert_eq!(starts, 1);
}

#[test]
fn no_parent_for_isolated_tests_starts_after_the_run_was_stopped() {
    // 親は、テストを終えた後の終了処理の間に止められる
    let starts = starts_of_the_number_running_a(
        &format!(
            "register_shutdown_function(function (): void {{ if (!\\in_child()) {{ {READY} }} }});"
        ),
        "#[Test] function t(): void { assert_true(true); }\n\
         #[Test] #[Isolated] function i(): void { assert_true(true); }\n",
    );

    assert_eq!(starts, 1);
}
