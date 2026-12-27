//! `ptest mutate` の結果の出し方と、記録の新しさ。

use super::*;

/// 注記の、mutant の状態と元のコードと置き換え後のコードの部分。
fn shown(page: &Page) -> Vec<(u32, String)> {
    page.notes("mu")
}

/// `calc` の mutant が3件(`+`、`>` の2件は kill される)と、`calm` の mutant が1件(kill される)。`plain` は
/// mutant を持たない。
fn calc() -> Project {
    Project::new()
        .file(
            "ptest.toml",
            "mutate_conditions = false\n",
        )
        .file(
            "src/calc.php",
            "<?php\nfunction calc($a) {\n    $b = $a + 1;\n    return $a - 1;\n}\nfunction calm($a) {\n    return $a * 2;\n}\nfunction plain() {\n    return 1;\n}\n",
        )
        .tests(
            "Calc",
            "require_once __DIR__ . '/../src/calc.php';\n\
             #[Test]\nfunction runs(): void { assert_eq(1, \\calc(2)); assert_eq(6, \\calm(3)); assert_eq(1, \\plain()); }\n",
        )
}

const CALC: &str = "src/calc.php";
const SURVIVED: &str = "survived $a + 1 → $a - 1 1 test";
const MUTATE: &str = "ptest mutate src/calc.php";
const AFFECTED: &str = "ptest run --affected";

#[test]
fn only_mutants_that_were_not_killed_are_shown() {
    let project = calc();
    project.cover();
    let dashboard = project.dashboard();
    for args in [&[][..], &["--verbose"]] {
        project.mutate(args);
        let page = dashboard.file(CALC);
        assert_eq!(shown(&page), [(3, SURVIVED.to_owned())]);
        page.assert_has("survived 1");
        page.assert_lacks("killed");
        page.assert_lacks(MUTATE);
    }
    let list = dashboard.page("/");
    list.assert_has("survived 1");
    list.assert_has("no_tests 0");
}

#[test]
fn a_run_of_one_file_keeps_the_other_and_a_new_test_removes_its_mutant() {
    let project = calc().file(
        "src/two.php",
        "<?php\nfunction two($a) {\n    $b = $a + 5;\n    return 1;\n}\n",
    ).tests(
        "Two",
        "require_once __DIR__ . '/../src/two.php';\n#[Test]\nfunction two(): void { assert_eq(1, \\two(1)); }\n",
    );
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    assert_eq!(shown(&dashboard.file("src/two.php")).len(), 1);

    project.replace(
        CALC,
        "$b = $a + 1;\n    return $a - 1;",
        "return $a + 1 - 2;",
    );
    project.cover().mutate(&[CALC]);

    assert!(shown(&dashboard.file(CALC)).is_empty());
    assert_eq!(shown(&dashboard.file("src/two.php")).len(), 1);

    project.replace("src/two.php", "return 1;", "return $b;");
    project.replace(
        "tests/Two.php",
        "assert_eq(1, \\two(1));",
        "assert_eq(6, \\two(1));",
    );
    project.cover().mutate(&[]);
    assert!(shown(&dashboard.file("src/two.php")).is_empty());
}

#[test]
fn a_run_of_everything_keeps_the_results_of_files_the_configuration_left_out_of_it() {
    let config = "mutate_conditions = false\n";
    let project = calc().file(
        "src/two.php",
        "<?php\nfunction two($a) {\n    return $a + 5;\n}\n",
    );
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    let before = shown(&dashboard.file("src/two.php"));
    assert_eq!(before.len(), 1);

    project.write(
        "ptest.toml",
        format!("{config}sources_exclude = [\"src/two.php\"]\n"),
    );
    project.mutate(&[]);
    assert_eq!(dashboard.get("/file?path=src/two.php").status, 404);
    project.write("ptest.toml", config);

    let page = dashboard.file("src/two.php");
    assert_eq!(shown(&page), before);
    assert!(page.notes("st").is_empty());
}

#[test]
fn turning_condition_mutants_on_asks_to_judge_the_functions_that_have_them() {
    let project = calc();
    project.replace(CALC, "return $a - 1;", "return $a && $b ? $a - 1 : 0;");
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    let before = shown(&dashboard.file(CALC));
    assert_eq!(before.len(), 1);

    project.replace("ptest.toml", "= false", "= true");
    let page = dashboard.file(CALC);
    assert_eq!(shown(&page), before);
    let notes = page.notes("st");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].0 == 2 && notes[0].1.contains(MUTATE), "{notes:?}");

    project.mutate(&[CALC]);
    let page = dashboard.file(CALC);
    assert!(shown(&page).len() > 1);
    assert!(page.notes("st").is_empty());

    project.replace("ptest.toml", "= true", "= false");
    let page = dashboard.file(CALC);
    assert_eq!(shown(&page), before);
    assert!(page.notes("st").is_empty());
}

#[test]
fn a_function_never_judged_is_told_apart_from_one_without_remaining_mutants() {
    let project = calc();
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    let page = dashboard.file(CALC);
    let rows = page.one("<table class=\"outline\"", "</table>").rows();
    assert_eq!(rows[1], ["calm", "", "", ""]);

    let text = fs::read_to_string(project.root.join(CALC)).expect("読める");
    project.write(
        CALC,
        format!("{text}function added($a) {{\n    return $a + 9;\n}}\n"),
    );

    let page = dashboard.file(CALC);
    let notes = page.notes("st");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, 12);
    assert!(
        notes[0].1.contains("added") && notes[0].1.contains(MUTATE),
        "{notes:?}"
    );
    assert!(!notes[0].1.contains(AFFECTED), "{notes:?}");
    assert_eq!(shown(&page).len(), 1);
}

#[test]
fn each_combination_of_fresh_and_outdated_results_shows_what_can_still_be_trusted() {
    let project = calc();
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    let check = |mutants: usize, covered: bool, guidance: &[&str], context: &str| {
        let page = dashboard.file(CALC);
        assert_eq!(shown(&page).len(), mutants, "{context}");
        let states = page.states();
        for line in 2..=5 {
            let expected = match (covered, line) {
                (false, _) => "stale",
                (true, 3 | 4) => "cov",
                (true, _) => "none",
            };
            assert_eq!(states[line - 1].1, expected, "{context} {line}");
        }
        let notes = page.notes("st");
        for command in [AFFECTED, MUTATE] {
            assert_eq!(
                notes
                    .iter()
                    .any(|(line, text)| *line == 2 && text.contains(command)),
                guidance.contains(&command),
                "{context} {command} {notes:?}"
            );
        }
        // 他の関数は変わらない
        assert_eq!(states[6].1, "cov", "{context}");
        let percentages = !page.text().contains("No percentages: 1 function changed");
        assert_eq!(percentages, covered, "{context}");
        assert_eq!(page.text().contains("lines 100.0%"), covered, "{context}");
    };
    check(1, true, &[], "両方とも新しい");

    project.replace(CALC, "$b = $a + 1;", "$b = $a + 1 + 0;");
    check(0, false, &[AFFECTED, MUTATE], "両方とも古い");

    let ran = project.run(&["run", "--affected"]);
    assert_eq!(ran.code, Some(0), "{}{}", ran.stdout, ran.stderr);
    check(0, true, &[MUTATE], "mutant の結果だけが古い");

    project.mutate(&[]);
    check(2, true, &[], "両方とも新しくなった");

    project.replace(CALC, "$b = $a + 1 + 0;", "$b = $a + 1;");
    project.mutate(&[]);
    check(1, false, &[AFFECTED], "カバレッジだけが古い");
}

#[test]
fn changing_a_function_whose_mutants_were_all_killed_asks_to_judge_it_again() {
    let project = calc();
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    project.replace(CALC, "$a * 2", "2 * $a");

    let notes = dashboard.file(CALC).notes("st");

    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].0 == 6 && notes[0].1.contains(MUTATE), "{notes:?}");
}

#[test]
fn functions_without_mutants_are_never_asked_to_be_judged() {
    let project = calc();
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    project.replace(CALC, "    return 1;\n", "    return 2;\n");

    let notes = dashboard.file(CALC).notes("st");

    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].1.contains(AFFECTED), "{notes:?}");
    assert!(!notes[0].1.contains("ptest mutate"), "{notes:?}");
}

#[test]
fn a_project_without_results_gets_one_guidance_and_none_per_function() {
    let project = calc();
    let page = project.cover().dashboard().file(CALC);

    assert!(page.notes("st").is_empty());
    page.assert_lacks(MUTATE);
    page.assert_has("No mutation results. Run ptest mutate");
}

#[test]
fn mutants_follow_their_code_when_lines_and_comments_are_added() {
    let project = calc();
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    project.replace(CALC, "<?php\n", "<?php\n\n// more\n");
    project.replace(CALC, "    $b = ", "    // why\n    $b = ");

    let page = dashboard.file(CALC);

    assert_eq!(shown(&page), [(6, SURVIVED.to_owned())]);
    assert!(page.notes("st").is_empty());
}

#[test]
fn a_mutant_in_an_elseif_condition_is_on_the_line_of_the_elseif() {
    let project = Project::new()
        .file("ptest.toml", "mutate_conditions = false\n")
        .file(
            "src/e.php",
            "<?php\nfunction e($a) {\n    if ($a === 1) {\n        return 1;\n    } elseif ($a > 5) {\n        return 2;\n    }\n    return 3;\n}\n",
        )
        .tests(
            "E",
            "require_once __DIR__ . '/../src/e.php';\n#[Test]\nfunction e(): void { \\e(1); \\e(9); \\e(2); assert_eq(1, 1); }\n",
        );
    project.cover().mutate(&[]);

    let notes = shown(&project.dashboard().file("src/e.php"));

    assert_eq!(
        notes.iter().filter(|(_, t)| t.contains("$a > 5")).count(),
        2,
        "{notes:?}"
    );
    assert!(
        notes
            .iter()
            .all(|(line, t)| *line == if t.contains("$a > 5") { 5 } else { 3 }),
        "{notes:?}"
    );
}

#[test]
fn accepted_mutants_are_hidden_while_their_record_is_valid() {
    let project = calc();
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    let id = dashboard
        .file(CALC)
        .attributes("data-select")
        .into_iter()
        .find_map(|s| s.strip_prefix("mutant=").map(str::to_owned))
        .expect("mutant がある");
    let id = String::from_utf8(percent_decoded(&id)).expect("UTF-8");

    let accept = project.run(&["accept", &id, "--reason", "same"]);
    assert_eq!(accept.code, Some(0), "{}{}", accept.stdout, accept.stderr);
    let page = dashboard.file(CALC);
    assert!(shown(&page).is_empty());
    assert!(page.notes("st").is_empty());
    dashboard.page("/").assert_has("survived 0");

    fs::remove_file(project.root.join("ptest-accepted.toml")).expect("消せる");
    assert_eq!(shown(&dashboard.file(CALC)).len(), 1);
}

fn percent_decoded(text: &str) -> Vec<u8> {
    let mut parts = text.split('%');
    let mut out = parts.next().unwrap_or("").as_bytes().to_vec();
    for part in parts {
        out.push(u8::from_str_radix(&part[..2], 16).expect("16 進"));
        out.extend(&part.as_bytes()[2..]);
    }
    out
}

#[test]
fn judging_one_mutant_by_id_changes_nothing_shown() {
    let project = calc();
    project.file_with_two_survivors();
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    let before = dashboard.file(CALC);
    assert_eq!(shown(&before).len(), 2);
    let id = project
        .run(&["mutate", "--format", "jsonl"])
        .lines
        .iter()
        .find(|l| l["type"] == "mutant")
        .and_then(|l| l["id"].as_str().map(str::to_owned))
        .expect("mutant がある");

    project.mutate(&["--id", &id]);

    assert_eq!(shown(&dashboard.file(CALC)), shown(&before));
}

impl Project {
    fn file_with_two_survivors(&self) {
        self.replace(CALC, "$b = $a + 1;", "$b = $a + 1; $c = $a - 3;");
    }
}

#[test]
fn results_of_another_version_or_broken_ones_count_as_none() {
    let project = calc();
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    let store = fs::read_dir(ptest_runner::judged::dir(&project.root))
        .expect("保存がある")
        .next()
        .expect("1つある")
        .expect("読める")
        .path();
    let good = fs::read_to_string(&store).expect("読める");
    let (_, body) = good.split_once('\n').expect("2行ある");
    let current = format!("\"ptest\":\"{}\"", env!("CARGO_PKG_VERSION"));
    assert!(body.contains(&current));
    let other = body.replace(&current, "\"ptest\":\"0.0.1\"");
    let other = format!(
        "{}\n{other}",
        ptest_core::xxh64::hex(ptest_core::xxh64::xxh64(other.as_bytes()))
    );
    for bad in [other, good[..good.len() / 2].to_owned(), "junk".to_owned()] {
        fs::write(&store, bad).expect("書ける");
        let page = dashboard.file(CALC);
        page.assert_has("No mutation results. Run ptest mutate");
        assert!(shown(&page).is_empty());
    }
}

#[test]
fn a_mutant_nothing_could_judge_says_so() {
    let project = Project::new()
        .file("ptest.toml", "mutate_conditions = false\n")
        .file("src/u.php", "<?php\nfunction u($a, $b) {\n    return $a && $b * 2;\n}\nfunction v($a) {\n    return $a - 1;\n}\n")
        .tests(
            "U",
            "require_once __DIR__ . '/../src/u.php';\n#[Test]\nfunction u(): void { assert_eq(false, \\u(0, 1)); }\n",
        );
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    let page = dashboard.file("src/u.php");

    let notes = shown(&page);
    assert!(
        notes.contains(&(
            3,
            "survived $b * 2 → $b / 2 no usable test results 1 test".to_owned()
        )),
        "{notes:?}"
    );
    assert!(
        notes.contains(&(6, "no_tests $a - 1 → $a + 1 no covering tests".to_owned())),
        "{notes:?}"
    );
    page.assert_has("no_tests 1");
}
