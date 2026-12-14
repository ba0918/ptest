use super::*;

#[test]
fn memory_measured_around_a_call_of_a_target_function_is_the_same_with_and_without_coverage() {
    let project = Project::new()
        .file(
            "src/work.php",
            "<?php\nfunction work(int $n): int\n{\n    $sum = 0;\n    for ($i = 0; $i < $n; $i++) {\n        $sum += $i;\n    }\n    return $sum;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/work.php';\n\
             #[Test] function measures(): void {\n\
             \\work(1);\n\
             $before = memory_get_usage();\n\
             \\work(10);\n\
             fail('grew: ' . (memory_get_usage() - $before));\n\
             }\n",
        );

    let plain = project.plain();
    let covered = project.coverage();

    let message = |run: &Run| run.failures()["T\\A\\measures"]["failures"][0]["message"].clone();
    assert_eq!(message(&plain), "grew: 0", "{}", plain.stdout);
    assert_eq!(message(&plain), message(&covered), "{}", covered.stderr);
    assert_eq!(
        covered.covered("T\\A\\measures"),
        vec![
            place("src/work.php", 4),
            place("src/work.php", 5),
            place("src/work.php", 6),
            place("src/work.php", 8)
        ]
    );
}

#[test]
fn memory_measured_around_branch_decisions_left_unfinished_is_the_same_with_and_without_coverage() {
    // 深さごとに、foreach と try の中から return で抜ける(判定の状態が終わらないまま残る)。??=、match、
    // switch も通る
    let project = Project::new()
        .file(
            "src/down.php",
            "<?php\nfunction down(int $n): int\n{\n    foreach ([1] as $x) {\n        try {\n            $y = null;\n            $y ??= $n;\n            $z = match ($y % 2) { 0 => 0, default => 1 };\n            switch ($z) {\n                case 0:\n                    break;\n                default:\n                    break;\n            }\n            if ($n > 0) {\n                return down($n - 1);\n            }\n        } catch (\\Exception $e) {\n        }\n        return $x;\n    }\n    return 0;\n}\n",
        )
        .tests(
            "A",
            "require __DIR__ . '/../src/down.php';\n\
             #[Test] function measures(): void {\n\
             \\down(1);\n\
             $before = memory_get_usage();\n\
             \\down(60);\n\
             fail('grew: ' . (memory_get_usage() - $before));\n\
             }\n",
        );

    let plain = project.plain();
    let covered = project.coverage();

    let message = |run: &Run| run.failures()["T\\A\\measures"]["failures"][0]["message"].clone();
    assert_eq!(message(&plain), "grew: 0", "{}", plain.stdout);
    assert_eq!(message(&plain), message(&covered), "{}", covered.stderr);
}

#[test]
fn resource_numbers_and_included_files_seen_in_a_target_are_the_same_with_and_without_coverage() {
    let project = Project::new()
        .file(
            "src/look.php",
            "<?php\nfunction look(): array\n{\n    $handle = fopen(__FILE__, 'r');\n    $number = (int) $handle;\n    fclose($handle);\n    return [$number, get_included_files()];\n}\n",
        )
        .tests(
            "A",
            "#[Test] function looks(): void { require __DIR__ . '/../src/look.php'; fail(json_encode(\\look())); }\n\
             #[Test] function roots_1(): void { \\look(); fail('roots: ' . gc_status()['roots'] . ' memory: ' . memory_get_usage()); }\n\
             #[Test] function roots_2(): void { \\look(); fail('roots: ' . gc_status()['roots'] . ' memory: ' . memory_get_usage()); }\n\
             #[Test] function roots_3(): void { \\look(); fail('roots: ' . gc_status()['roots'] . ' memory: ' . memory_get_usage()); }\n",
        );

    let plain = project.run(&["--workers", "1"], &[]);
    let covered = project.run(&["--coverage", "--workers", "1"], &[]);

    let message = |run: &Run, id: &str| run.failures()[id]["failures"][0]["message"].clone();
    assert!(
        message(&plain, "T\\A\\looks")
            .as_str()
            .is_some_and(|m| m.contains("look.php")),
        "{}",
        plain.stdout
    );
    assert_eq!(
        message(&plain, "T\\A\\looks"),
        message(&covered, "T\\A\\looks"),
        "{}",
        covered.stderr
    );
    // roots は同じ。メモリの使用量は、起動時からの差(計装済みのコードと通過記録の置き場の分)を除き、テストの
    // 間で同じだけ変わる(ptest が通過記録を扱うことで、テストの間に増えたり減ったりしない)
    let seen = |run: &Run| -> Vec<(String, i64)> {
        ["T\\A\\roots_1", "T\\A\\roots_2", "T\\A\\roots_3"]
            .into_iter()
            .map(|id| {
                let text = message(run, id).as_str().expect("文字列").to_owned();
                let (roots, memory) = text.split_once(" memory: ").expect("形");
                (roots.to_owned(), memory.parse().expect("数"))
            })
            .collect()
    };
    let (plain_seen, covered_seen) = (seen(&plain), seen(&covered));
    for at in 0..3 {
        assert_eq!(
            plain_seen[at].0, covered_seen[at].0,
            "{at}: {}",
            covered.stderr
        );
    }
    for at in 1..3 {
        assert_eq!(
            plain_seen[at].1 - plain_seen[at - 1].1,
            covered_seen[at].1 - covered_seen[at - 1].1,
            "{plain_seen:?} {covered_seen:?}"
        );
    }
}

#[test]
fn memory_that_ptest_uses_to_send_the_lines_a_test_passed_does_not_grow_with_the_number_of_lines() {
    // 40 個の関数に 5000 行ずつ、通過記録を置く文を書く(1 件のテストで 20 万行を通る)
    let mut project = Project::new();
    for f in 0..40 {
        let body: String = (0..5000).map(|i| format!("    $x = {i};\n")).collect();
        project = project.file(
            &format!("src/big{f}.php"),
            &format!("<?php\nfunction big{f}(): int\n{{\n    $x = 0;\n{body}    return $x;\n}}\n"),
        );
    }
    let calls: String = (0..40).map(|f| format!("\\big{f}(); ")).collect();
    let loads: String = (0..40)
        .map(|f| format!("require_once __DIR__ . '/../src/big{f}.php'; "))
        .collect();
    let project = project.tests(
        "A",
        &format!(
            "#[Test] function a_load(): void {{ {loads}assert_true(true); }}\n\
             #[Test] function b_many(): void {{ {calls}assert_true(true); memory_reset_peak_usage(); }}\n\
             #[Test] function c_peak(): void {{ fail('peak: ' . (memory_get_peak_usage() - memory_get_usage())); }}\n"
        ),
    );
    let peak = |run: &Run| -> i64 {
        run.failures()["T\\A\\c_peak"]["failures"][0]["message"]
            .as_str()
            .and_then(|m| m.strip_prefix("peak: "))
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{}", run.stdout))
    };

    let plain = project.run(&["--workers", "1"], &[]);
    let covered = project.run(&["--coverage", "--workers", "1"], &[]);

    let hits = covered.covered("T\\A\\b_many").len() as i64;
    assert_eq!(hits, 40 * 5002);
    let extra = peak(&covered) - peak(&plain);
    eprintln!("ptest が通過記録を送るのに使ったメモリ: {extra} バイト({hits} 行)");
    // 通過記録は 64 KiB ずつ送るので、その2つ分(送り切れなかった残りの写し)と、内容の serialize() の分まで
    assert!(extra <= 160 * 1024, "{extra} バイト({hits} 行)");
}

#[test]
fn project_whose_directory_name_has_characters_special_to_php_settings_gets_the_same_results_with_coverage()
 {
    for name in [
        "q\"quote",
        "q${HOME}x",
        "with space",
        "semi;colon",
        "single'quote",
        "back\\slash",
        "名前",
        "new\nline",
    ] {
        let project = Project::named(name)
            .file("src/twice.php", TWICE)
            .tests("A", &format!("{USES_TWICE}#[Test, Isolated] function alone(): void {{ require_once __DIR__ . '/../src/twice.php'; assert_eq(6, \\twice(3)); }}\n"));

        let plain = project.plain();
        let covered = project.coverage();

        plain.assert_passed(2);
        assert_eq!(
            plain.results(),
            covered.results(),
            "{name}: {}{}",
            covered.stdout,
            covered.stderr
        );
        assert_eq!(
            covered.covered("T\\A\\a"),
            vec![place("src/twice.php", 4)],
            "{name}"
        );
        assert_eq!(
            covered.covered("T\\A\\alone"),
            vec![place("src/twice.php", 4)],
            "{name}"
        );
    }
}

#[test]
fn source_file_that_php_compiles_only_with_the_memory_limit_of_the_user_is_instrumented() {
    let numbers: Vec<String> = (0..2_500_000).map(|n| n.to_string()).collect();
    let project = Project::new()
        .file(
            "src/big.php",
            &format!(
                "<?php\nnamespace App;\nfunction big(): int\n{{\n    return 1;\n}}\nconst BIG = [{}];\n",
                numbers.join(",")
            ),
        )
        .tests(
            "A",
            "#[Test] function a(): void { require_once __DIR__ . '/../src/big.php'; assert_eq(1, \\App\\big()); }\n",
        );

    let plain = run_with_user_ini(&project, &[], "memory_limit=-1\n");
    let covered = run_with_user_ini(&project, &["--coverage"], "memory_limit=-1\n");

    plain.assert_passed(1);
    covered.assert_passed(1);
    assert_eq!(covered.covered("T\\A\\a"), vec![place("src/big.php", 5)]);
}
