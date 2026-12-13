use super::*;

#[test]
fn a_mutant_that_makes_a_loop_endless_is_killed_by_timeout_well_before_the_configured_limit() {
    let project = source_project(
        "spin",
        "<?php\nfunction count_up($n) {\n    $i = 0;\n    while ($i < $n) {\n        $i = $i + 1;\n    }\n    return $i;\n}\n",
    )
    .file(
        "ptest.toml",
        "bootstrap = \"tests/bootstrap.php\"\ntimeout = 60\n",
    )
    .tests(
        "Spin",
        "#[Test]\nfunction counts(): void { assert_eq(3, \\count_up(3)); }\n",
    );
    let started = Instant::now();
    let run = project.mutate(&["src/spin.php", "--verbose"]);
    assert!(started.elapsed() < Duration::from_secs(60));
    let timed_out = run
        .mutants()
        .into_iter()
        .filter(|m| m["killed_kind"] == "timeout")
        .count();
    assert!(timed_out >= 1, "{}", run.stdout);
}

#[test]
fn a_mutant_that_makes_a_loop_endless_while_it_keeps_writing_output_is_killed_by_timeout() {
    // 止められなかったときに残らないように、ループは 30 秒で終わる
    let project = source_project(
        "noisy",
        "<?php\nfunction count_noisily($n) {\n    $i = 0;\n    $until = microtime(true) + 30;\n    while ($i < $n && microtime(true) < $until) {\n        echo str_repeat('x', 4096);\n        $i = $i + 1;\n    }\n    return $i;\n}\n",
    )
    .file(
        "ptest.toml",
        "bootstrap = \"tests/bootstrap.php\"\ntimeout = 60\n",
    )
    .tests(
        "Noisy",
        "#[Test]\nfunction counts(): void { assert_eq(3, \\count_noisily(3)); }\n",
    );
    let started = Instant::now();
    let run = project.mutate(&["--verbose"]);
    assert!(started.elapsed() < Duration::from_secs(20));
    let timed_out = run
        .mutants()
        .into_iter()
        .filter(|m| m["killed_kind"] == "timeout")
        .count();
    assert!(timed_out >= 1, "{}", run.stdout);
}

#[test]
fn a_mutant_that_makes_cases_from_leave_an_unremovable_output_buffer_is_killed() {
    let project = source_project("flag", "<?php\nfunction flag() {\n    return 1 + 1;\n}\n").tests(
        "Rows",
        "function rows(): array { if (\\flag() !== 2) { ob_start(null, 0, 0); } return ['a' => [1]]; }\n\
         #[Test]\n#[CasesFrom('rows')]\nfunction uses(int $n): void { \\flag(); assert_eq(1, $n); }\n",
    );
    let run = project.mutate(&["src/flag.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "killed");
}

#[test]
fn a_mutant_that_changes_the_keys_cases_from_returns_is_killed_as_a_data_failure() {
    let project = source_project("flag", "<?php\nfunction flag() {\n    return 1 + 1;\n}\n").tests(
        "Rows",
        "function rows(): array { return ['k' . \\flag() => [1]]; }\n\
         #[Test]\n#[CasesFrom('rows')]\nfunction uses(int $n): void { \\flag(); assert_eq(1, $n); }\n",
    );
    let run = project.mutate(&["src/flag.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}", run.stdout);
    assert_eq!(mutants[0]["status"], "killed");
    assert_eq!(mutants[0]["killed_kind"], "data");
}

#[test]
fn a_mutant_that_timed_out_once_is_judged_by_running_it_again() {
    // 1回目(通過記録を取る実行)は 0.2 秒眠り、2回目(並列の実行の子)は上限より長く眠り、3回目(最後の実行し
    // 直しの子)は速い。上限は通過記録を取る実行の時間の 10倍 + 0.1 秒なので、1回目が数ミリ秒だと、速い3回目も
    // 負荷で上限を超え得る。1回目を眠らせて、上限を設定の 2 秒にする
    let project = source_project(
        "once",
        "<?php\nfunction once($n) {\n    return $n + 0;\n}\n",
    )
    .file(
        "ptest.toml",
        "bootstrap = \"tests/bootstrap.php\"\ntimeout = 2\n",
    )
    .tests(
        "Once",
        "#[Test]\nfunction slow_second_time(): void {\n\
         $file = getenv('MARKS') . '/count';\n\
         $count = (int) @file_get_contents($file) + 1;\n\
         file_put_contents($file, (string) $count);\n\
         if ($count === 1) { usleep(200000); }\n\
         if ($count === 2) { sleep(3); }\n\
         assert_eq(4, \\once(4));\n}\n",
    );
    let run = project.mutate(&["src/once.php", "--verbose"]);
    let mutants = run.mutants();
    assert_eq!(mutants.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mutants[0]["status"], "survived", "{}", run.stdout);
    assert_eq!(
        fs::read_to_string(project.marks().join("count")).expect("読める"),
        "3"
    );
}

#[test]
fn a_mutant_that_only_makes_a_test_wait_about_a_second_survives() {
    let project = source_project(
        "wait",
        "<?php\nfunction wait_for($a, $b) {\n    usleep(($a - $b) * 1000);\n    return true;\n}\n",
    )
    .tests(
        "Wait",
        "#[Test]\nfunction waits(): void { assert_true(\\wait_for(500, 499)); }\n",
    );
    let run = project.mutate(&["src/wait.php", "--verbose"]);
    let minus = run
        .mutants()
        .into_iter()
        .find(|m| m["original"] == "$a - $b")
        .expect("- の mutant")
        .clone();
    assert_eq!(minus["status"], "survived", "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_test_that_waits_from_its_second_run_in_a_process_fails_when_repeated_and_its_mutant_survives()
{
    let project = source_project("twice", TWICE).tests(
        "Slow",
        "function slow_after_first(): void { static $seen = false; if ($seen) { sleep(5); } $seen = true; }\n\
         #[Test]\nfunction waits(): void { slow_after_first(); \\twice(2); assert_true(true); }\n",
    );
    assert_eq!(failed_in_run(&project), Vec::<String>::new());
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "survived", "{}", run.stdout);
    assert_eq!(twice["unexecuted"], true, "{}", run.stdout);
    let repeated = run.repeated();
    assert_eq!(repeated.len(), 1, "{}", run.stdout);
    assert_eq!(repeated[0]["id"], "T\\Slow\\waits");
}

#[test]
fn the_time_of_the_cases_from_function_counts_in_the_limit_of_each_case() {
    // 組を返す関数は 3.5 秒かかり、組の本体は数ミリ秒で終わる。関数の時間を組の時間に足さないと、上限が約
    // 0.1 秒になり、子の中で関数を呼び直すだけで上限を超える
    let project = source_project("twice", TWICE)
        .file(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\ntimeout = 60\n",
        )
        .tests(
            "Rows",
            "function rows(): array { usleep(3500000); return ['a' => [2]]; }\n\
             #[Test]\n#[CasesFrom('rows')]\nfunction doubles(int $n): void { assert_eq(4, \\twice($n)); }\n",
        );
    let run = project.mutate(&["src/twice.php", "--verbose"]);
    let twice = run.mutant_of("twice");
    assert_eq!(twice["status"], "killed", "{}{}", run.stdout, run.stderr);
    assert_eq!(twice["killed_kind"], "assertion", "{}", run.stdout);
    assert!(run.repeated().is_empty(), "{}", run.stdout);
}
