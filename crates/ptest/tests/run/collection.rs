use super::*;

/// 回収を省いている間に、次のファイルの読み込み(`load`)か `#[CasesFrom]` の関数(`provider`)が、
/// PHP の自動の回収が動く数の循環参照の候補を作る。前のファイルのテストが残したオブジェクトの
/// デストラクタは `$destructor` をする。そのデストラクタはテストの外で動くが、その失敗は、省いた範囲の
/// 説明付きでどれかのテストの結果に入り、`error` の行にも異常終了にもならない。
fn destructor_run_by_outside_code_that_fills_the_root_buffer(place: &str, destructor: &str) {
    let fill = "for ($i = 0; $i < 30000; $i++) { $o = new \\stdClass(); $o->self = $o; }";
    let second = match place {
        "load" => format!("{fill}\n#[Test] function end(): void {{ assert_true(true); }}\n"),
        _ => format!(
            "function rows(): array {{ {fill} return [[1]]; }}\n#[Test] #[CasesFrom('rows')] function end(int $x): void {{ assert_true(true); }}\n"
        ),
    };
    let project = Project::new()
        .tests(
            "A",
            &format!(
                "{WARM}{}#[Test] function after(): void {{ assert_true(true); }}\n",
                leaves_loop(destructor)
            ),
        )
        .tests("B", &second);

    let (lines, code, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let name = format!("{place} {destructor}");
    assert!(
        of_type(&lines, "error").is_empty(),
        "{name}: {lines:?} {stderr}"
    );
    let failures: Vec<&Value> = of_type(&lines, "test")
        .into_iter()
        .flat_map(|l| {
            l["failures"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(move |_| l)
        })
        .collect();
    assert_eq!(failures.len(), 1, "{name}: {lines:?}");
    let failure = &failures[0]["failures"][0];
    assert_ne!(failure["kind"], "crash", "{name}: {failure}");
    let message = failure["message"].as_str().expect("文字列");
    assert!(message.contains("from destructor"), "{name}: {message}");
    assert_names_skipped_range(&failure["message"], "T\\A\\leaves");
    assert_no_absolute_root(&project, &lines);
    assert_eq!(consistent_summary(&lines)["total"], 4, "{name}");
    assert_eq!(code, Some(1), "{name}");
}

/// 回収を省いたまま、異常終了の失敗にならずにワーカーが終わった(作り直した)ことを示す、標準エラー出力の行。
fn ended_while_skipping(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|l| l.contains("deferred") && l.contains("will not be reported"))
        .collect()
}

#[test]
fn destructor_left_while_collections_are_skipped_surfaces_at_the_last_test_of_the_file_with_an_explanation()
 {
    for action in ["fail", "throw", "warn", "echo"] {
        let destructor = match action {
            "fail" => "fail('from destructor');",
            "throw" => "throw new \\RuntimeException('from destructor');",
            "warn" => "trigger_error('from destructor', E_USER_WARNING);",
            _ => "echo 'from destructor';",
        };
        let end = if action == "echo" {
            "fail('body');"
        } else {
            "assert_true(true);"
        };
        let project = Project::new().tests(
            "A",
            &format!(
                "{WARM}{}#[Test] function last(): void {{ {end} }}\n",
                leaves_loop(destructor)
            ),
        );

        let (lines, code, _) =
            project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

        assert_eq!(
            test_line(&lines, "T\\A\\leaves")["status"],
            "passed",
            "{action}: {lines:?}"
        );
        let last = test_line(&lines, "T\\A\\last");
        let failures = last["failures"].as_array().expect("失敗がある");
        match action {
            "fail" | "throw" => {
                assert_eq!(kinds(last), vec!["cleanup"], "{action}: {last}");
                assert_names_skipped_range(&failures[0]["message"], "T\\A\\leaves");
            }
            "warn" => {
                assert_eq!(kinds(last), vec!["warning"], "{action}: {last}");
                assert_names_skipped_range(&failures[0]["message"], "T\\A\\leaves");
            }
            _ => {
                assert_eq!(kinds(last), vec!["assertion"], "{action}: {last}");
                let output = last["output"].as_str().expect("出力がある");
                assert!(output.contains("from destructor"), "{output}");
                assert!(
                    output.contains("deferred") && output.contains("T\\A\\leaves"),
                    "{output}"
                );
            }
        }
        assert_eq!(code, Some(1));
    }
}

#[test]
fn destructor_left_while_collections_are_skipped_that_php_collects_inside_the_next_test_has_the_explanation()
 {
    // 次のテストは、PHP の自動の回収が動く数の循環参照を作る。前のテストのデストラクタは、その中で動く
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function next(): void {{ for ($i = 0; $i < 30000; $i++) {{ $o = new \\stdClass(); $o->self = $o; }} assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(test_line(&lines, "T\\A\\leaves")["status"], "passed");
    let next = test_line(&lines, "T\\A\\next");
    assert_eq!(kinds(next), vec!["assertion"], "{next}");
    assert_names_skipped_range(&next["failures"][0]["message"], "T\\A\\leaves");
    assert_eq!(test_line(&lines, "T\\A\\last")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_makes_many_cycles_while_collections_are_skipped_stays_within_the_memory_limit() {
    // 自動の回収が動かなければ、200 万個の循環参照は 64 MiB に収まらない
    let project = Project::new().tests(
        "A",
        &format!(
            "ini_set('memory_limit', '64M');\n{WARM}{}\
             #[Test] function many(): void {{ for ($i = 0; $i < 2000000; $i++) {{ $o = new \\stdClass(); $o->self = $o; }} assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, _) = project.jsonl_with_env(&["--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(consistent_summary(&lines)["passed"], 4, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn summary_says_collections_were_skipped_when_the_run_skipped_boundary_collections() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, stderr) = project.jsonl_with_env(&["--workers", "1"], &SKIP_COLLECTIONS);

    assert!(stderr.contains("deferred cycle collection"), "{stderr}");
    assert_eq!(summary(&lines)["collections_skipped"], true, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn summary_says_collections_were_not_skipped_in_an_ordinary_run() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, stderr) = project.jsonl_with_stderr(&["--workers", "1"]);

    assert!(!stderr.contains("deferred cycle collection"), "{stderr}");
    assert_eq!(summary(&lines)["collections_skipped"], false, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn one_slow_collection_that_collected_nothing_does_not_start_skipping() {
    // 何も回収しなかった回収を全て時間がかかったとみなしても、続かなければ省かない
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, stderr) = project.jsonl_with_env(
        &["--verbose", "--workers", "1"],
        &[("PTEST_COLLECT_LIMITS", "0:0")],
    );

    let leaves = test_line(&lines, "T\\A\\leaves");
    assert_eq!(kinds(leaves), vec!["cleanup"], "{leaves}");
    let message = leaves["failures"][0]["message"].as_str().expect("文字列");
    assert!(!message.contains("deferred"), "{message}");
    assert!(!stderr.contains("deferred cycle collection"), "{stderr}");
    assert_eq!(code, Some(1));
}

#[test]
fn test_that_collects_cycles_itself_while_collections_are_skipped_has_the_explanation_on_its_failures()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function collects(): void {{ gc_collect_cycles(); assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let collects = test_line(&lines, "T\\A\\collects");
    assert_eq!(kinds(collects), vec!["assertion"], "{collects}");
    assert_names_skipped_range(&collects["failures"][0]["message"], "T\\A\\leaves");
    assert_eq!(test_line(&lines, "T\\A\\last")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn destructor_left_while_collections_are_skipped_surfaces_before_a_worker_is_started_again() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function closes(): void {{ fclose(STDOUT); assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let closes = test_line(&lines, "T\\A\\closes");
    assert_eq!(kinds(closes), vec!["cleanup", "harness"], "{closes}");
    assert_names_skipped_range(&closes["failures"][0]["message"], "T\\A\\leaves");
    assert_eq!(test_line(&lines, "T\\A\\last")["status"], "passed");
    assert_eq!(code, Some(1));
}

#[test]
fn destructor_left_while_collections_are_skipped_surfaces_on_a_last_test_whose_cases_cannot_be_made()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             function broken(): array {{ throw new \\RuntimeException('no cases'); }}\n\
             #[Test] #[CasesFrom('broken')] function last(int $x): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let last = test_line(&lines, "T\\A\\last");
    assert_eq!(kinds(last), vec!["data", "cleanup"], "{last}");
    assert_names_skipped_range(&last["failures"][1]["message"], "T\\A\\leaves");
    assert_eq!(code, Some(1));
}

#[test]
fn destructors_that_keep_making_cycles_while_collections_are_skipped_are_still_a_harness_failure() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{BREEDER}{WARM}\
             #[Test] function breeds(): void {{ new Breeder(); assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n"
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let last = test_line(&lines, "T\\A\\last");
    assert_eq!(kinds(last), vec!["harness"], "{last}");
    assert_names_skipped_range(&last["failures"][0]["message"], "T\\A\\breeds");
    assert_eq!(code, Some(1));
}

#[test]
fn crash_while_collections_are_skipped_says_that_destructors_left_earlier_did_not_run() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function crashes(): void {{ exit(1); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let crashes = test_line(&lines, "T\\A\\crashes");
    assert_eq!(kinds(crashes), vec!["crash"], "{crashes}");
    let message = crashes["failures"][0]["message"]
        .as_str()
        .expect("message は文字列");
    assert!(message.contains("deferred"), "{message}");
    assert_eq!(code, Some(1));
}

#[test]
fn run_where_collections_are_skipped_says_so_once_on_stderr() {
    let project = Project::new()
        .tests("A", &format!("{WARM}{}", leaves_loop("")))
        .tests(
            "B",
            "#[Test] function warm(): void { assert_true(true); }\n\
             #[Test] function second(): void { assert_true(true); }\n\
             #[Test] function third(): void { assert_true(true); }\n",
        );

    let (lines, code, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "2"], &SKIP_COLLECTIONS);

    let notices: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("deferred cycle collection"))
        .collect();
    assert_eq!(notices.len(), 1, "{stderr}");
    assert_eq!(consistent_summary(&lines)["passed"], 5);
    assert_eq!(code, Some(0));
}

#[test]
fn run_where_collections_are_cheap_says_nothing_about_skipping() {
    let project = Project::new().tests("A", &format!("{WARM}{}", leaves_loop("")));

    let (_, code, stderr) = project.jsonl_with_stderr(&["--verbose", "--workers", "1"]);

    assert!(!stderr.contains("deferred cycle collection"), "{stderr}");
    assert_eq!(code, Some(0));
}

#[test]
fn destructors_left_while_collections_are_skipped_surface_at_the_last_test_the_worker_runs() {
    let file = format!(
        "{WARM}{}#[Test] function end(): void {{ assert_true(true); }}\n",
        leaves_loop("fail('from destructor');")
    );
    let project = Project::new().tests("A", &file).tests("B", &file);

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    // 回収はワーカーの最後のテストの後に1回だけ行い、2つのファイルのデストラクタがそこで動く
    let failed = of_type(&lines, "test")
        .into_iter()
        .filter(|l| l["status"] == "failed")
        .collect::<Vec<_>>();
    assert_eq!(failed.len(), 1, "{lines:?}");
    assert_eq!(
        kinds(failed[0]),
        vec!["cleanup", "cleanup"],
        "{}",
        failed[0]
    );
    for failure in failed[0]["failures"].as_array().expect("失敗がある") {
        assert_names_skipped_range(&failure["message"], "\\leaves");
    }
    assert!(
        failed[0]["id"]
            .as_str()
            .expect("id は文字列")
            .ends_with("\\end"),
        "{}",
        failed[0]
    );
    assert_eq!(consistent_summary(&lines)["failed"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn destructor_that_fails_while_the_next_file_is_loaded_is_reported_with_the_explanation() {
    destructor_run_by_outside_code_that_fills_the_root_buffer("load", "fail('from destructor');");
}

#[test]
fn destructor_that_throws_while_the_next_file_is_loaded_is_reported_with_the_explanation() {
    destructor_run_by_outside_code_that_fills_the_root_buffer(
        "load",
        "throw new \\RuntimeException('from destructor');",
    );
}

#[test]
fn destructor_that_fails_inside_a_cases_from_function_is_reported_with_the_explanation() {
    destructor_run_by_outside_code_that_fills_the_root_buffer(
        "provider",
        "fail('from destructor');",
    );
}

#[test]
fn destructor_that_throws_inside_a_cases_from_function_is_reported_with_the_explanation() {
    destructor_run_by_outside_code_that_fills_the_root_buffer(
        "provider",
        "throw new \\RuntimeException('from destructor');",
    );
}

#[test]
fn cases_from_function_that_makes_many_cycles_while_collections_are_skipped_stays_within_the_memory_limit()
 {
    // 自動の回収が動かなければ、200 万個の循環参照は 64 MiB に収まらない
    let project = Project::new().tests(
        "A",
        &format!(
            "ini_set('memory_limit', '64M');\n{WARM}{}\
             function rows(): array {{ for ($i = 0; $i < 2000000; $i++) {{ $o = new \\stdClass(); $o->self = $o; }} return [[1]]; }}\n\
             #[Test] #[CasesFrom('rows')] function many(int $x): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, _) = project.jsonl_with_env(&["--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(consistent_summary(&lines)["passed"], 3, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn worker_that_ends_in_the_collection_after_its_last_test_is_a_crash_of_that_test() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function end(): void {{ assert_true(true); }}\n",
            leaves_loop("exit(3);")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let end = test_line(&lines, "T\\A\\end");
    assert_eq!(kinds(end), vec!["crash"], "{end}");
    assert_eq!(consistent_summary(&lines)["failed"], 1);
    assert_eq!(code, Some(1));
}

#[test]
fn test_without_assertions_that_collects_cycles_while_collections_are_skipped_is_not_explained_by_destructors()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function collects(): void {{ gc_collect_cycles(); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    let collects = test_line(&lines, "T\\A\\collects");
    assert_eq!(kinds(collects), vec!["no_assertion"], "{collects}");
    let message = collects["failures"][0]["message"]
        .as_str()
        .expect("message は文字列");
    assert!(!message.contains("deferred"), "{message}");
    assert_eq!(code, Some(1));
}

#[test]
fn garbage_left_while_collections_are_skipped_does_not_pile_up_past_the_memory_limit() {
    let mut tests = String::from(
        "ini_set('memory_limit', '64M');\n\
         final class Big { public ?Big $self = null; public string $pad; public function __construct() { $this->self = $this; $this->pad = str_repeat('x', 1048576); } }\n",
    );
    tests.push_str(WARM);
    for i in 0..150 {
        tests.push_str(&format!(
            "#[Test] function leaves{i}(): void {{ new Big(); assert_true(true); }}\n"
        ));
    }
    let project = Project::new().tests("A", &tests);

    let (lines, code, _) = project.jsonl_with_env(&["--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(consistent_summary(&lines)["passed"], 151, "{lines:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn worker_started_again_for_a_missing_end_separator_while_collections_are_skipped_says_so_on_stderr()
 {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function drops(): void {{ $GLOBALS['drop_end'] = true; assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );
    use_worker_hook(
        &project,
        "function fwrite($stream, string $data, ?int $length = null): int|false {\n\
           if (!empty($GLOBALS['drop_end']) && preg_match('/^\\0ptest:[0-9a-f]+:end\\n$/', $data) === 1) {\n\
             $GLOBALS['drop_end'] = false;\n\
             return strlen($data);\n\
           }\n\
           return \\fwrite($stream, $data, $length);\n\
         }\n",
    );

    let (_, _, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(ended_while_skipping(&stderr).len(), 1, "{stderr}");
}

#[test]
fn worker_that_ends_before_the_start_while_collections_are_skipped_says_so_on_stderr() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}\
             #[Test] function target(): void {{ assert_true(true); }}\n\
             #[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );
    use_worker_hook(&project, &dies_on_receiving("target", 1));

    let (lines, _, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(test_line(&lines, "T\\A\\target")["status"], "passed");
    assert_eq!(ended_while_skipping(&stderr).len(), 1, "{stderr}");
}

#[test]
fn run_stopped_while_collections_are_skipped_says_so_on_stderr() {
    // ワーカーが、最後のテスト関数が宣言されていないと答える(本体は実行を中止する)
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
            leaves_loop("fail('from destructor');")
        ),
    );
    use_worker_hook(
        &project,
        "function function_exists(string $name): bool { return str_ends_with($name, '\\\\last') ? false : \\function_exists($name); }\n",
    );

    let (lines, code, stderr) =
        project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

    assert_eq!(of_type(&lines, "error").len(), 1, "{lines:?}");
    assert_eq!(ended_while_skipping(&stderr).len(), 1, "{stderr}");
    assert_eq!(code, Some(2));
}

#[test]
fn destructor_left_while_collections_are_skipped_surfaces_on_a_last_test_with_no_cases_or_a_failed_set_up()
 {
    for (name, last, expected) in [
        (
            "no cases",
            "function none(): array { return []; }\n#[Test] #[CasesFrom('none')] function last(int $x): void { assert_true(true); }\n",
            vec!["data", "cleanup"],
        ),
        (
            "set-up",
            "#[BeforeEach] function setup(): void { static $calls = 0; if (++$calls === 3) { throw new \\RuntimeException('setup'); } }\n#[Test] function last(): void { assert_true(true); }\n",
            vec!["setup", "cleanup"],
        ),
    ] {
        let project = Project::new().tests(
            "A",
            &format!("{WARM}{}{last}", leaves_loop("fail('from destructor');")),
        );

        let (lines, code, _) =
            project.jsonl_with_env(&["--verbose", "--workers", "1"], &SKIP_COLLECTIONS);

        let line = test_line(&lines, "T\\A\\last");
        assert_eq!(kinds(line), expected, "{name}: {line}");
        assert_names_skipped_range(&line["failures"][1]["message"], "T\\A\\leaves");
        assert_eq!(code, Some(1));
    }
}
