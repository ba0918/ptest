use super::*;

#[test]
fn accept_reports_each_id_once_in_argument_order() {
    let project = weak_project();
    let run = project.mutate(&[]);
    let mutants = run.mutants();
    let first = mutants[0]["id"].as_str().expect("ID");
    let second = mutants[1]["id"].as_str().expect("ID");
    let accepted = project.accept(&[second, first, second, "--reason", "r"]);
    let ids: Vec<_> = accepted
        .of_type("record")
        .into_iter()
        .map(|r| r["id"].as_str().expect("ID"))
        .collect();
    assert_eq!(ids, [second, first]);
    assert_eq!(
        ptest_core::accepted::load(project.root())
            .expect("読める")
            .len(),
        2
    );
}

#[test]
fn an_accepted_survived_mutant_counts_as_accepted_and_the_run_ends_with_zero() {
    let project = weak_project();
    let id = project.survived_id();
    let accepted = project.accept(&[&id, "--reason", "is_int だけを見る"]);
    assert_eq!(
        accepted.code,
        Some(0),
        "{}{}",
        accepted.stdout,
        accepted.stderr
    );
    let records = accepted.of_type("record");
    assert_eq!(records.len(), 1, "{}", accepted.stdout);
    assert_eq!(records[0]["id"], id.as_str());
    assert_eq!(records[0]["state"], "recorded");
    let run = project.mutate(&["src/calc.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["accepted"], 1);
    assert_eq!(run.summary()["survived"], 0);
    assert_eq!(run.mutants()[0]["status"], "accepted");
    let quiet = project.mutate(&["src/calc.php"]);
    assert!(quiet.mutants().is_empty(), "{}", quiet.stdout);
}

#[test]
fn a_record_becomes_stale_when_another_statement_of_the_function_changes_but_not_for_a_comment() {
    let project = weak_project();
    let id = project.survived_id();
    let accepted = project.accept(&[&id, "--reason", "r"]);
    assert_eq!(
        accepted.code,
        Some(0),
        "{}{}",
        accepted.stdout,
        accepted.stderr
    );
    let commented = project.file(
        "src/calc.php",
        "<?php\nfunction calc($a) {\n    // 足す\n    $b = $a + 1;\n    return $b;\n}\n",
    );
    let run = commented.mutate(&["src/calc.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["accepted"], 1);
    let rewritten = commented.file(
        "src/calc.php",
        "<?php\nfunction calc($a) {\n    $b = $a + 1;\n    return ($b);\n}\n",
    );
    let run = rewritten.mutate(&["src/calc.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}", run.stdout);
    assert_eq!(records[0]["state"], "stale");
    assert_eq!(run.summary()["survived"], 1);
}

#[test]
fn accept_without_a_reason_or_with_an_empty_one_writes_nothing() {
    let project = weak_project();
    let id = project.survived_id();
    project.accept(&[&id]).assert_error("usage");
    project.accept(&[&id, "--reason", ""]).assert_error("usage");
    assert_eq!(project.accepted(), None);
    assert_eq!(project.accept(&[&id, "--reason", "r"]).code, Some(0));
    let before = project.accepted();
    project.accept(&[&id, "--reason", ""]).assert_error("usage");
    assert_eq!(project.accepted(), before);
}

#[test]
fn a_run_filtered_by_id_says_nothing_about_records_of_other_mutants() {
    let project = weak_project().file("src/calc.php", "<?php\nfunction calc($a) {\n    $b = $a + 1;\n    return $b;\n}\nfunction other($a) {\n    return $a - 1;\n}\n");
    let run = project.mutate(&["src/calc.php"]);
    assert_eq!(run.mutants().len(), 2, "{}", run.stdout);
    let id_in = |function: &str| -> String {
        run.mutants()
            .into_iter()
            .find(|m| m["function"] == function)
            .and_then(|m| m["id"].as_str())
            .expect(function)
            .to_owned()
    };
    let calc = id_in("calc");
    let other = id_in("other");
    assert_eq!(project.accept(&[&other, "--reason", "r"]).code, Some(0));
    // other を消して、その記録が該当する mutant の無いものになっても、--id の実行では出さない
    let project = project.file("src/calc.php", CALC);
    let run = project.mutate(&["--id", &calc]);
    assert!(run.of_type("record").is_empty(), "{}", run.stdout);
}

#[test]
fn accepting_an_id_twice_keeps_one_record_with_the_later_reason_and_a_killed_mutant_makes_it_unneeded()
 {
    let project = weak_project();
    let id = project.survived_id();
    assert_eq!(project.accept(&[&id, "--reason", "first"]).code, Some(0));
    assert_eq!(project.accept(&[&id, "--reason", "second"]).code, Some(0));
    let project = project.tests(
        "Strong",
        "#[Test]\nfunction strong(): void { assert_eq(2, \\calc(1)); }\n",
    );
    let run = project.mutate(&[]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}", run.stdout);
    assert_eq!(records[0]["state"], "unneeded");
    assert_eq!(records[0]["reason"], "second");
}

#[test]
fn a_record_of_a_no_tests_mutant_is_unneeded_and_keeps_the_exit_code() {
    let project = weak_project();
    let spare = project
        .mutate(&["src/spare.php"])
        .mutants()
        .first()
        .map(|m| m["id"].as_str().expect("文字列").to_owned())
        .expect("spare の mutant");
    assert_eq!(project.accept(&[&spare, "--reason", "r"]).code, Some(0));
    let run = project.mutate(&["src/spare.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}", run.stdout);
    assert_eq!(records[0]["state"], "unneeded");
}

#[test]
fn a_record_whose_mutant_or_file_is_gone_is_missing_in_unfiltered_and_path_filtered_runs() {
    let project = weak_project();
    let id = project.survived_id();
    assert_eq!(project.accept(&[&id, "--reason", "r"]).code, Some(0));
    let project = project.file(
        "src/calc.php",
        "<?php\nfunction calc($a) {\n    $b = $a;\n    return $b;\n}\n",
    );
    for args in [&[][..], &["src/calc.php"][..]] {
        let run = project.mutate(args);
        assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
        let records = run.of_type("record");
        assert_eq!(records.len(), 1, "{args:?}: {}", run.stdout);
        assert_eq!(records[0]["state"], "missing");
    }
    fs::remove_file(project.root().join("src/calc.php")).expect("消せる");
    let project = project.file("tests/bootstrap.php", "<?php\n");
    let run = project.mutate(&[]);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(records[0]["state"], "missing");
}

#[test]
fn a_malformed_record_file_is_an_accepted_error_for_mutate_and_accept_and_stays_as_it_was() {
    let project = weak_project().file("ptest-accepted.toml", "this is = = not toml\n");
    let before = project.accepted();
    project.mutate(&[]).assert_error("accepted");
    let id = project.survived_id_without_records();
    project
        .accept(&[&id, "--reason", "r"])
        .assert_error("accepted");
    assert_eq!(project.accepted(), before);
}

#[test]
fn mutate_does_not_rewrite_the_record_file() {
    let project = weak_project();
    let id = project.survived_id();
    assert_eq!(project.accept(&[&id, "--reason", "r"]).code, Some(0));
    let before = project.accepted();
    let _ = project.mutate(&[]);
    assert_eq!(project.accepted(), before);
}

#[test]
fn accept_with_an_unknown_id_among_known_ones_is_a_filter_error_and_writes_nothing() {
    let project = weak_project();
    let id = project.survived_id();
    project
        .accept(&[
            &id,
            "src/calc.php#calc#+>-#0000000000000000#9",
            "--reason",
            "r",
        ])
        .assert_error("filter");
    assert_eq!(project.accepted(), None);
}

#[test]
fn an_accepted_survived_condition_mutant_is_not_counted_as_survived() {
    let project = source_project(
        "both",
        "<?php\nfunction both($a, $b) {\n    return $a && $b;\n}\n",
    )
    .tests(
        "Both",
        "#[Test]\nfunction pairs(): void { assert_true(\\both(true, true)); assert_false(\\both(false, true)); }\n",
    );
    // (true, false) の組が無いので、$b を true にする mutant だけが survived
    let run = project.mutate(&["src/both.php"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let survived = run.mutants();
    assert_eq!(survived.len(), 1, "{}", run.stdout);
    assert_eq!(survived[0]["original"], "$b", "{}", run.stdout);
    assert_eq!(survived[0]["replacement"], "true", "{}", run.stdout);
    let id = survived[0]["id"].as_str().expect("文字列");
    let accepted = project.accept(&[id, "--reason", "r"]);
    assert_eq!(
        accepted.code,
        Some(0),
        "{}{}",
        accepted.stdout,
        accepted.stderr
    );
    let run = project.mutate(&["src/both.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["accepted"], 1, "{}", run.stdout);
    assert_eq!(run.summary()["survived"], 0, "{}", run.stdout);
}
