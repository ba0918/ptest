use super::*;

#[test]
fn a_project_whose_mutants_are_all_killed_and_whose_tests_all_pass_ends_with_zero() {
    let project = source_project("arith", ARITH).tests(
        "All",
        "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n\
         #[Test]\nfunction subs(): void { assert_eq(1, \\sub(3, 2)); }\n\
         #[Test]\nfunction muls(): void { assert_eq(6, \\mul(2, 3)); }\n",
    );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["killed"], 3);
}

#[test]
fn one_survived_mutant_and_two_killed_ones_give_one_mutant_line_and_exit_one() {
    // mul(2, 2) は * でも / でも… 4 と 1 なので killed。add(0, 0) は + でも - でも 0 なので survived
    let project = source_project("arith", ARITH).tests(
        "Some",
        "#[Test]\nfunction adds(): void { assert_eq(0, \\add(0, 0)); }\n\
         #[Test]\nfunction subs(): void { assert_eq(1, \\sub(3, 2)); }\n\
         #[Test]\nfunction muls(): void { assert_eq(4, \\mul(2, 2)); }\n\
         #[Test]\nfunction warns(): void { trigger_error('old', E_USER_DEPRECATED); assert_true(true); }\n",
    );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "survived");
    assert_eq!(mutants[0]["function"], "add");
    let summary = run.summary();
    assert_eq!(summary["mutants"], 3);
    assert_eq!(summary["killed"], 2);
    assert_eq!(summary["survived"], 1);
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
    assert!(run.of_type("deprecation").is_empty(), "{}", run.stdout);
    let verbose = project.mutate(&["src/arith.php", "--verbose"]);
    let killed: Vec<&Value> = verbose
        .mutants()
        .into_iter()
        .filter(|m| m["status"] == "killed")
        .collect();
    assert_eq!(killed.len(), 2, "{}", verbose.stdout);
    for mutant in killed {
        assert!(mutant["killed_by"].is_string(), "{mutant}");
        assert_eq!(mutant["killed_kind"], "assertion");
    }
    assert!(verbose.of_type("test").is_empty(), "{}", verbose.stdout);
    assert!(
        verbose.of_type("deprecation").is_empty(),
        "{}",
        verbose.stdout
    );
}

#[test]
fn a_mutant_line_shows_the_first_ten_of_eleven_tests_in_id_order_and_where_it_is() {
    let mut body = String::new();
    for n in (1..=11).rev() {
        body.push_str(&format!(
            "#[Test]\nfunction t{n:02}(): void {{ assert_true(\\add(1, 1) !== -5); }}\n"
        ));
    }
    let project = source_project("arith", ARITH).tests("Many", &body);
    let run = project.mutate(&["src/arith.php", "--verbose"]);
    let add = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "add")
        .expect("add の mutant")
        .clone();
    assert_eq!(add["tests_total"], 11, "{add}");
    let expected: Vec<String> = (1..=10).map(|n| format!("T\\Many\\t{n:02}")).collect();
    assert_eq!(add["tests"], serde_json::json!(expected));
    assert_eq!(add["file"], "src/arith.php");
    assert_eq!(add["line"], 3);
    assert!(add["original"].is_string() && add["replacement"].is_string());
    assert_eq!(add["also_in_load"], false);
}

#[test]
fn the_summary_counts_tests_failed_and_at_most_the_workers_asked_for() {
    let project = source_project("arith", ARITH).tests(
        "Mixed",
        "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n\
         #[Test]\nfunction broken(): void { fail('no'); }\n\
         #[Test]\nfunction broken_too(): void { fail('no'); }\n",
    );
    let run = project.mutate(&["--workers", "2"]);
    let summary = run.summary();
    assert_eq!(summary["tests_failed"], 2);
    assert!(summary["workers"].as_u64().expect("数") <= 2);
    let total: u64 = [
        "killed",
        "survived",
        "accepted",
        "excluded_tests",
        "load_only",
        "no_tests",
    ]
    .iter()
    .map(|k| summary[*k].as_u64().expect("数"))
    .sum();
    assert_eq!(Some(total), summary["mutants"].as_u64());
}

#[test]
fn text_output_shows_the_survived_mutant_and_the_failed_test() {
    let project = source_project("arith", ARITH).tests(
        "Text",
        "#[Test]\nfunction adds(): void { assert_eq(0, \\add(0, 0)); }\n\
         #[Test]\nfunction broken(): void { fail('no'); }\n",
    );
    let jsonl = project.mutate(&["src/arith.php"]);
    let id = jsonl.mutants()[0]["id"]
        .as_str()
        .expect("文字列")
        .to_owned();
    let text = project.command(&["mutate", "src/arith.php"]);
    assert_eq!(text.code, Some(1), "{}{}", text.stdout, text.stderr);
    assert!(text.stdout.contains(&id), "{}", text.stdout);
    assert!(text.stdout.contains("T\\Text\\broken"), "{}", text.stdout);
    // その行を通るテストの ID(JSONL の `tests` と同じ内容)
    assert!(text.stdout.contains("T\\Text\\adds"), "{}", text.stdout);
}

#[test]
fn a_mutant_only_a_failed_test_in_the_last_file_passes_is_excluded_tests_with_four_workers() {
    let mut project = source_project("arith", ARITH);
    for n in 1..=5 {
        project = project.tests(
            &format!("F{n}"),
            "#[Test]\nfunction other(): void { assert_eq(5, \\add(2, 3)); }\n",
        );
    }
    let project = project.tests(
        "Z",
        "#[Test]\nfunction last(): void { \\mul(2, 3); fail('always'); }\n",
    );
    let run = project.mutate(&["src/arith.php", "--workers", "4"]);
    let mul = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "mul")
        .expect("mul の mutant")
        .clone();
    assert_eq!(mul["status"], "excluded_tests", "{}", run.stdout);
}

#[test]
fn a_failed_test_does_not_stop_mutants_from_running_and_survived_ones_are_reported() {
    let project = source_project("arith", ARITH).tests(
        "Both",
        "#[Test]\nfunction a_adds(): void { assert_eq(0, \\add(0, 0)); }\n\
         #[Test]\nfunction b_fails(): void { fail('always'); }\n",
    );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.failed_tests(), vec!["T\\Both\\b_fails".to_owned()]);
    assert!(
        run.mutants().iter().any(|m| m["status"] == "survived"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_test_in_a_file_outside_the_path_filter_kills_the_mutant() {
    let project = source_project("arith", ARITH).tests(
        "Outside",
        "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n",
    );
    let run = project.mutate(&["src/arith.php", "--verbose"]);
    let add = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "add")
        .expect("add の mutant")
        .clone();
    assert_eq!(add["status"], "killed", "{}", run.stdout);
    assert_eq!(add["killed_by"], "T\\Outside\\adds");
}

/// `tests/Browser` を専用ディレクトリにした、全ての mutant が killed になるプロジェクト。
fn browser_project() -> Project {
    adding_project()
        .file("public/index.php", "<?php\n")
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\n\n[browser]\n",
        )
        .file(
            "tests/Browser/Home.php",
            "<?php\nnamespace T\\Browser;\nuse Ptest\\{Test, Skip, Cases};\n\
             #[Test] function home(): void { \\Ptest\\browser()->visit('/'); }\n\
             #[Test, Cases([[1], [2]])] function page(int $n): void { \\Ptest\\browser(); }\n\
             #[Test, Skip('later')] function later(): void {}\n",
        )
}

#[test]
fn browser_tests_are_left_out_and_counted_without_failing_the_run() {
    let project = browser_project();

    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.of_type("test").is_empty(), "{}", run.stdout);
    let summary = run.summary();
    assert_eq!(summary["killed"], 1);
    assert_eq!(summary["tests_failed"], 0);
    assert_eq!(summary["browser_tests_not_run"], 3);

    let text = project.command(&["mutate"]);
    assert!(
        text.stdout.contains("browser tests not run: 3"),
        "{}",
        text.stdout
    );
}

#[test]
fn a_mutant_that_only_browser_tests_can_reach_is_no_tests() {
    let project = browser_project();
    for entry in fs::read_dir(project.root().join("tests")).expect("ある") {
        let path = entry.expect("読める").path();
        if path.is_file() && !path.ends_with("bootstrap.php") {
            fs::remove_file(path).expect("消せる");
        }
    }

    let run = project.mutate(&[]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["no_tests"], 1);
}

#[test]
fn a_browser_test_with_cases_from_counts_as_one() {
    let project = adding_project()
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\n\n[browser]\n",
        )
        .file(
            "tests/Browser/Home.php",
            "<?php\nnamespace T\\Browser;\nuse Ptest\\{Test, CasesFrom};\n\
             function rows(): array { return [[1], [2]]; }\n\
             #[Test, CasesFrom('rows')] function page(int $n): void { \\Ptest\\browser(); }\n",
        );

    let run = project.mutate(&[]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["browser_tests_not_run"], 1);
}

#[test]
fn a_directory_whose_name_only_starts_like_the_browser_directory_has_ordinary_tests() {
    let project = browser_project().file(
        "tests/BrowserExtra/Add.php",
        "<?php\nnamespace T\\BrowserExtra;\nuse Ptest\\Test;\n\
         #[Test] function adds(): void { \\Ptest\\assert_eq(3, \\add(1, 2)); }\n",
    );
    fs::remove_file(project.root().join("tests/Add.php")).expect("消せる");

    let run = project.mutate(&[]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["killed"], 1);
    assert_eq!(run.summary()["browser_tests_not_run"], 3);
}

#[test]
fn a_project_without_browser_tests_counts_zero_and_does_not_mention_them() {
    let project = adding_project();

    assert_eq!(project.mutate(&[]).summary()["browser_tests_not_run"], 0);
    let text = project.command(&["mutate"]);
    assert!(!text.stdout.contains("browser"), "{}", text.stdout);
}
