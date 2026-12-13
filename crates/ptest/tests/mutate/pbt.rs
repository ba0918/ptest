//! `ptest mutate` での PBT のテスト。

use super::*;

/// 試行ごとに取った値を、目印のファイル `seq-parent-<pid>`(親)か `seq-child-<pid>`(子)に1行ずつ足すコード。
const RECORD_X: &str = "file_put_contents(getenv('MARKS') . '/seq-' . (\\in_child() ? 'child-' : 'parent-') . getmypid(), $x . \"\\n\", FILE_APPEND);";

/// `flag()` の mutant を持ち、`body` の PBT のテストを置いたプロジェクト。
fn pbt_mutate_project(body: &str) -> Project {
    child_project().tests("P", body)
}

/// 名前が `prefix` で始まる目印のファイルの中身。名前の順。
fn sequences(project: &Project, prefix: &str) -> Vec<String> {
    marks_named(project, prefix)
        .iter()
        .map(|name| fs::read_to_string(project.marks().join(name)).expect("読める"))
        .collect()
}

/// 目印のファイルを全て消す。
fn clear_marks(project: &Project) {
    for name in marks_named(project, "") {
        fs::remove_file(project.marks().join(name)).expect("消せる");
    }
}

/// 偶数だけを残す `assume` を含み、`flag()` が 2 であることを検証する PBT のテスト。
fn checking_flag() -> String {
    format!(
        "#[Test] function a_draws(\\Ptest\\Draw $d): void {{ $x = $d->int(); {RECORD_X} $d->assume($x % 2 === 0); assert_eq(2, \\flag()); }}\n"
    )
}

#[test]
fn the_run_that_records_and_every_child_get_the_same_inputs_in_the_same_order() {
    let project = pbt_mutate_project(&checking_flag());

    let run = project.mutate(&["src/flag.php", "--verbose"]);

    assert_eq!(
        run.mutant_of("flag")["status"],
        "killed",
        "{}{}",
        run.stdout,
        run.stderr
    );
    let recorded = sequences(&project, "seq-parent-");
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    let children = sequences(&project, "seq-child-");
    // 失敗する mutant の子は途中までで、mutant なしで確かめる子は全てを行う
    assert!(children.iter().any(|c| c == &recorded[0]), "{children:?}");
    assert!(
        children.iter().all(|c| recorded[0].starts_with(c.as_str())),
        "{children:?}"
    );
    assert!(children.iter().any(|c| c != &recorded[0]), "{children:?}");
}

#[test]
fn inputs_that_only_a_child_gets_do_not_kill_a_mutant_or_make_a_test_fail_when_repeated() {
    let project = pbt_mutate_project(
        "final class Index { public static array $of = []; }\n\
         #[Test] function a_checks(\\Ptest\\Draw $d): void {\n\
           $x = $d->int();\n\
           \\flag();\n\
           $first = getenv('MARKS') . '/first';\n\
           if (!\\in_child() && count(Index::$of) === 0 && !isset(Index::$of['recorded'])) { file_put_contents($first, $x . \"\\n\", FILE_APPEND); assert_true(true); return; }\n\
           $i = Index::$of[getmypid()] ?? 0;\n\
           Index::$of[getmypid()] = $i + 1;\n\
           assert_eq(file($first, FILE_IGNORE_NEW_LINES)[$i] ?? null, (string) $x);\n\
         }\n\
         #[Test] function b_done(): void { Index::$of['recorded'] = true; assert_true(true); }\n",
    );

    let run = project.mutate(&["src/flag.php", "--verbose"]);

    assert_eq!(
        run.mutant_of("flag")["status"],
        "survived",
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert!(run.repeated().is_empty(), "{}", run.stdout);
    assert!(run.failed_tests().is_empty(), "{}", run.stdout);
}

#[test]
fn the_same_seed_gives_the_same_inputs_in_every_mutate_run() {
    let project = pbt_mutate_project(&checking_flag());
    let recorded = |args: &[&str]| {
        clear_marks(&project);
        let mut all = vec!["src/flag.php", "--verbose"];
        all.extend_from_slice(args);
        let run = project.mutate(&all);
        (run.statuses(), sequences(&project, "seq-parent-"))
    };

    let first = recorded(&[]);
    assert_eq!(recorded(&[]), first);
    let fixed = recorded(&["--seed", "00000000deadbeef"]);
    assert_eq!(recorded(&["--seed", "00000000deadbeef"]).1, fixed.1);
    assert_ne!(recorded(&["--seed", "00000000deadbeee"]).1, fixed.1);
    let random = recorded(&["--random-seed"]);
    assert_ne!(recorded(&["--random-seed"]).1, random.1);
}

/// ほぼ全ての seed で 100 試行の中に失敗する PBT のテスト。
const ALMOST_ALWAYS_FAILS: &str = "#[Test] function a_fails(\\Ptest\\Draw $d): void { \\flag(); assert_true($d->int(0, 10000) < 9000); }\n";

/// `ptest run` で、テスト `T\P\a_fails` が使った seed。
fn run_seed(project: &Project, args: &[&str]) -> String {
    let mut all = vec!["run", "--format", "jsonl"];
    all.extend_from_slice(args);
    let run = project.command(&all);
    run.of_type("test")
        .iter()
        .find(|t| t["id"] == "T\\P\\a_fails")
        .and_then(|t| t["property"]["seed"].as_str())
        .unwrap_or_else(|| panic!("{}{}", run.stdout, run.stderr))
        .to_owned()
}

#[test]
fn mutate_does_not_save_the_seed_of_a_failure() {
    let default = run_seed(&pbt_mutate_project(ALMOST_ALWAYS_FAILS), &[]);
    let project = pbt_mutate_project(ALMOST_ALWAYS_FAILS);

    project.mutate(&["src/flag.php", "--random-seed"]);

    assert_eq!(run_seed(&project, &[]), default);
}

/// テストファイルを `body` に書き換える。
fn rewrite(project: &Project, body: &str) {
    let header = HEADER.replace("namespace T;", "namespace T\\P;");
    fs::write(
        project.root().join("tests/P.php"),
        format!("{header}{body}"),
    )
    .expect("書ける");
}

/// `ALMOST_ALWAYS_FAILS` と同じ名前で常に成功し、取った値を目印のファイルに書くテスト。
fn passing_and_recording() -> String {
    format!(
        "#[Test] function a_fails(\\Ptest\\Draw $d): void {{ $x = $d->int(0, 10000); {RECORD_X} \\flag(); assert_true(true); }}\n"
    )
}

#[test]
fn mutate_does_not_drop_a_saved_seed_and_uses_it() {
    let project = pbt_mutate_project(ALMOST_ALWAYS_FAILS);
    let saved = run_seed(&project, &["--random-seed"]);

    rewrite(&project, &passing_and_recording());
    project.mutate(&["src/flag.php", "--verbose"]);
    let in_mutate = sequences(&project, "seq-");
    clear_marks(&project);
    let run = project.command(&["run", "--format", "jsonl", "--seed", &saved]);
    assert_eq!(run.code, Some(0), "{}", run.stdout);
    let with_seed = sequences(&project, "seq-parent-");
    assert!(!in_mutate.is_empty());
    assert!(
        in_mutate.iter().all(|s| s == &with_seed[0]),
        "{in_mutate:?} {with_seed:?}"
    );

    rewrite(&project, ALMOST_ALWAYS_FAILS);
    assert_eq!(run_seed(&project, &[]), saved);
}

#[test]
fn mutate_does_not_shrink() {
    for attributes in ["", ", Isolated"] {
        let project = pbt_mutate_project(
            &ALMOST_ALWAYS_FAILS.replace("#[Test]", &format!("#[Test{attributes}]")),
        );

        let run = project.mutate(&["src/flag.php", "--verbose"]);

        let failed = run
            .of_type("test")
            .into_iter()
            .find(|t| t["id"] == "T\\P\\a_fails")
            .unwrap_or_else(|| panic!("{}{}", run.stdout, run.stderr));
        assert_eq!(failed["property"]["shrinks"], 0, "{failed}");
        assert_eq!(
            failed["property"]["counterexample"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
    }

    let repeated = pbt_mutate_project(
        "#[Test] function a_repeats(\\Ptest\\Draw $d): void { $d->int(); \\flag(); assert_false(\\in_child()); }\n",
    );
    let run = repeated.mutate(&["src/flag.php", "--verbose"]);
    let lines = run.repeated();
    assert_eq!(lines.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(lines[0]["property"]["shrinks"], 0, "{}", run.stdout);
}

#[test]
fn a_parent_started_again_gets_the_same_inputs() {
    let project = pbt_mutate_project(&format!(
        "#[Test] function a_exits(): void {{ if (!\\in_child()) {{ exit(3); }} assert_true(true); }}\n{}",
        checking_flag()
    ));

    let run = project.mutate(&["src/flag.php", "--workers", "1", "--verbose"]);

    let parents = sequences(&project, "seq-parent-");
    assert_eq!(parents.len(), 2, "{parents:?}{}{}", run.stdout, run.stderr);
    assert_eq!(parents[0], parents[1]);
}

#[test]
fn a_test_that_draws_nothing_runs_once_in_a_child() {
    let project = pbt_mutate_project(&format!(
        "#[Test] function a_once(\\Ptest\\Draw $d): void {{ $x = 'x'; {RECORD_X} \\flag(); assert_true(true); }}\n"
    ));

    project.mutate(&["src/flag.php", "--verbose"]);

    let children = sequences(&project, "seq-child-");
    assert!(!children.is_empty());
    assert!(children.iter().all(|c| c == "x\n"), "{children:?}");
}
