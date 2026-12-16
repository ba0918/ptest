use super::*;

#[test]
fn fail_fast_starts_no_test_after_the_first_failure() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{}#[Test] function fails(): void {{ fail('x'); }}\n{}{}{}",
            marks("one"),
            marks("three"),
            marks("four"),
            marks("five")
        ),
    );

    let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "1"]);

    assert_counts(&lines, 1, 1, 0, 3);
    assert!(ran(&project, "one"));
    for name in ["three", "four", "five"] {
        assert!(!ran(&project, name), "{name} が実行された");
    }
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_with_several_workers_counts_every_test() {
    let mut project = Project::new();
    for file in ["A", "B", "C", "D"] {
        let mut body = String::new();
        for i in 0..5 {
            body.push_str(&marks(&format!("{}{i}", file.to_lowercase())));
        }
        if file == "A" {
            body.push_str("#[Test] function fails(): void { fail('x'); }\n");
        }
        project = project.tests(file, &body);
    }

    let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "3"]);

    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 21);
    assert!(summary["failed"].as_u64() >= Some(1), "{summary}");
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_stops_at_a_crash_a_timeout_and_a_load_failure() {
    for (name, body) in [
        ("crash", "#[Test] function stops(): void { exit(1); }\n"),
        (
            "timeout",
            "#[Test] function stops(): void { while (true) {} }\n",
        ),
        (
            "warning",
            "#[Test] function stops(): void { $a = []; $b = $a['x']; assert_true(true); }\n",
        ),
    ] {
        let project = Project::new()
            .file("ptest.toml", ONE_SECOND)
            .tests("A", &format!("{}{body}{}", marks("one"), marks("after")))
            .tests("B", &marks("other"));

        let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "1"]);

        assert_counts(&lines, 1, 1, 0, 2);
        assert!(!ran(&project, "after"), "{name}");
        assert!(!ran(&project, "other"), "{name}");
        assert_eq!(code, Some(1), "{name}");
    }
    let project = Project::new()
        .tests(
            "A",
            &format!(
                "throw new \\RuntimeException('x');\n{}{}",
                marks("one"),
                marks("two")
            ),
        )
        .tests("B", &marks("other"));

    let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "1"]);

    assert_counts(&lines, 0, 2, 0, 1);
    assert!(!ran(&project, "other"));
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_while_a_collection_is_carried_over_still_reports_its_destructor_failure() {
    let project = Project::new()
        .tests(
            "A",
            &format!(
                "{WARM}{}#[Test] function fails(): void {{ fail('本体'); }}\n",
                leaves_loop("fail('from destructor');")
            ),
        )
        .tests("B", &marks("other"));

    let (lines, code, _) = project.jsonl_with_env(
        &["--fail-fast", "--verbose", "--workers", "1"],
        &SKIP_COLLECTIONS,
    );

    let fails = test_line(&lines, "T\\A\\fails");
    assert_eq!(kinds(fails), vec!["assertion", "cleanup"], "{fails}");
    assert!(!ran(&project, "other"));
    assert_counts(&lines, 2, 1, 0, 1);
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_does_not_start_the_next_test_after_a_failure_held_while_collections_are_skipped() {
    let project = Project::new().tests(
        "A",
        &format!(
            "{WARM}{}#[Test] function fails(): void {{ fail('本体'); }}\n{}",
            leaves_loop(""),
            marks("next")
        ),
    );

    let (lines, code, _) =
        project.jsonl_with_env(&["--fail-fast", "--workers", "1"], &SKIP_COLLECTIONS);

    assert!(!ran(&project, "next"));
    assert_counts(&lines, 2, 1, 0, 1);
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_does_not_start_the_cases_after_a_failed_case() {
    let project = Project::new().tests(
        "A",
        "#[Test, Cases([[1], [2], [3], [4]])] function listed(int $x): void { touch(\"ran-listed-{$x}\"); assert_true($x !== 2); }\n\
         function rows(): array { return [[1], [2], [3], [4]]; }\n\
         #[Test, CasesFrom('rows')] function from(int $x): void { touch(\"ran-from-{$x}\"); assert_true($x !== 2); }\n",
    );

    for (filter, name) in [("listed", "listed"), ("from", "from")] {
        let (lines, code) = project.jsonl(&["--fail-fast", "--workers", "1", "--filter", filter]);

        assert_counts(&lines, 1, 1, 0, 2);
        assert!(ran(&project, &format!("{name}-2")), "{name}");
        for x in [3, 4] {
            assert!(!ran(&project, &format!("{name}-{x}")), "{name}-{x}");
        }
        assert_eq!(code, Some(1));
    }
}

#[test]
fn fail_fast_counts_skipped_tests_before_the_failure_as_skipped_and_those_after_as_not_run() {
    let project = Project::new().tests(
        "A",
        &format!(
            "#[Test, Skip('先')] function before(): void {{}}\n{}\
             #[Test] function fails(): void {{ fail('x'); }}\n\
             #[Test, Skip('後')] function after(): void {{}}\n{}",
            marks("one"),
            marks("last")
        ),
    );

    let (lines, code) = project.jsonl(&["--fail-fast", "--verbose", "--workers", "1"]);

    assert_eq!(test_line(&lines, "T\\A\\before")["status"], "skipped");
    assert!(
        of_type(&lines, "test")
            .iter()
            .all(|l| l["id"] != "T\\A\\after"),
        "{lines:?}"
    );
    assert_counts(&lines, 1, 1, 1, 2);
    assert_eq!(code, Some(1));
}

#[test]
fn text_after_fail_fast_shows_the_tests_not_run() {
    let project = Project::new().tests(
        "A",
        &format!(
            "#[Test] function fails(): void {{ fail('x'); }}\n{}{}",
            marks("a"),
            marks("b")
        ),
    );

    let (stdout, _, code) = text(&project, &["--fail-fast", "--workers", "1"]);

    assert!(stdout.contains("2 not run"), "{stdout}");
    assert_eq!(code, Some(1));
}

#[test]
fn fail_fast_counts_files_of_only_skipped_tests_as_not_run_once_stopped() {
    let skip_only = "#[Test, Skip('後で')] function s1(): void {}\n\
                     #[Test, Skip('後で')] function s2(): void {}\n";
    let stopped = Project::new()
        .tests(
            "A",
            &format!(
                "#[Test] function boom(): void {{ fail('x'); }}\n{}#[Test, Skip('後で')] function skipped_after(): void {{}}\n",
                marks("after")
            ),
        )
        .tests("Z", skip_only);
    let passing = Project::new()
        .tests("A", &marks("one"))
        .tests("Z", skip_only);

    let (lines, code) = stopped.jsonl(&["--fail-fast", "--workers", "1"]);
    let (all, all_code) = passing.jsonl(&["--fail-fast", "--workers", "1"]);

    assert_counts(&lines, 0, 1, 0, 4);
    assert_eq!(consistent_summary(&lines)["workers"], 1);
    assert_eq!(code, Some(1));
    assert_counts(&all, 1, 0, 2, 0);
    assert_eq!(all_code, Some(0));
}

#[test]
fn fail_fast_stops_when_a_held_passing_result_fails_in_the_last_collection() {
    let project = Project::new()
        .tests(
            "A",
            &format!(
                "#[Test] function sync(): void {{ for ($i = 0; $i < 500 && !file_exists('b-running'); $i++) {{ usleep(10000); }} assert_true(true); }}\n{WARM}{}#[Test] function last(): void {{ assert_true(true); }}\n",
                leaves_loop("touch('collected'); fail('from destructor');")
            ),
        )
        .tests(
            "B",
            &format!(
                "#[Test] function waits(): void {{ touch('b-running'); for ($i = 0; $i < 500 && !file_exists('collected'); $i++) {{ usleep(10000); }} usleep(300000); assert_true(true); }}\n{}{}",
                marks("b1"),
                marks("b2")
            ),
        );

    let (lines, code, _) =
        project.jsonl_with_env(&["--fail-fast", "--workers", "2"], &SKIP_COLLECTIONS);

    assert_eq!(kinds(test_line(&lines, "T\\A\\last")), vec!["cleanup"]);
    assert!(!ran(&project, "b1") && !ran(&project, "b2"), "{lines:?}");
    assert_counts(&lines, 4, 1, 0, 2);
    assert_eq!(code, Some(1));
}
