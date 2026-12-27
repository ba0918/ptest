//! `sources` の中の同名の宣言の警告。

use super::*;

const FOO: &str = "<?php\nnamespace App;\n\nclass Foo\n{\n    public function value(): int\n    {\n        return 1 + 1;\n    }\n}\n";

/// `src/a.php` が `Foo` を宣言し、`src/b.php` が `second` のプロジェクト。成功するテストと失敗するテストがある。
fn project(config: &str, second: &str) -> Project {
    let project = Project::new(config);
    project.file("src/a.php", FOO).file("src/b.php", second).tests(
        "A",
        "require_once __DIR__ . '/../src/a.php';",
        "#[Test] function passes(): void { assert_eq(2, (new \\App\\Foo())->value()); }\n#[Test] function fails(): void { assert_eq(3, (new \\App\\Foo())->value()); }\n",
    );
    project
}

/// `src/b.php` で、`Foo` を大文字と小文字だけ変えた名前で宣言する。
fn duplicated() -> String {
    FOO.replace("class Foo", "class FOO")
        .replace("1 + 1", "1 + 2")
}

/// 時間を除いた、通知でない行。
fn others(run: &Run) -> Vec<Value> {
    run.lines
        .iter()
        .filter(|l| l["type"] != "notice")
        .cloned()
        .map(|mut line| {
            line.as_object_mut()
                .expect("オブジェクト")
                .remove("duration_ms");
            line
        })
        .collect()
}

#[test]
fn a_class_declared_twice_in_sources_is_warned_about_without_changing_the_results() {
    let project = project("", &duplicated());
    let runs = [
        vec!["run"],
        vec!["run", "--coverage"],
        vec!["run", "--affected"],
        vec!["mutate", "--workers", "1"],
    ];
    let warned: Vec<Run> = runs.iter().map(|args| project.jsonl(args)).collect();
    for run in &warned {
        let notices = run.of_type("notice");
        assert_eq!(notices.len(), 1, "{}{}", run.stdout, run.stderr);
        assert_eq!(notices[0]["kind"], "duplicate_source_name");
        assert_eq!(
            notices[0]["locations"],
            serde_json::json!([
                {"file": "src/a.php", "line": 4},
                {"file": "src/b.php", "line": 4},
            ])
        );
        let message = notices[0]["message"].as_str().expect("文字列");
        assert!(message.contains("App\\Foo"), "{message}");
        // テストの実行の前に出す
        assert_eq!(run.lines[0]["type"], "notice", "{}", run.stdout);
        assert!(
            !run.stderr.contains("duplicate_source_name"),
            "{}",
            run.stderr
        );
    }

    // 名前だけを、同じ長さの別の名前に変える
    fs::remove_dir_all(project.root().join(".ptest")).expect("消せる");
    project.file("src/b.php", &duplicated().replace("class FOO", "class BAR"));
    for (args, warned) in runs.iter().zip(&warned) {
        let run = project.jsonl(args);
        assert_eq!(run.of_type("notice"), Vec::<&Value>::new());
        assert_eq!(run.code, warned.code, "{args:?}");
        if args[0] == "run" {
            assert_eq!(others(&run), others(warned), "{args:?}");
        } else {
            assert_eq!(
                run.summary()["killed"],
                warned.summary()["killed"],
                "{}",
                run.stdout
            );
        }
    }
}

#[test]
fn text_output_shows_the_warning_with_every_place_on_standard_error() {
    let project = project("", &duplicated());
    project.file("src/deep/c.php", FOO);
    for args in [vec!["run"], vec!["mutate", "--workers", "1"]] {
        let run = project.text(&args);
        run.assert_code(1);
        let (_, warning) = run
            .stderr
            .split_once("warning[duplicate_source_name]")
            .unwrap_or_else(|| panic!("警告が無い: {}", run.stderr));
        for named in ["Foo", "src/a.php:4", "src/b.php:4", "src/deep/c.php:4"] {
            assert!(warning.contains(named), "{named}: {}", run.stderr);
        }
        assert!(!run.stdout.contains("duplicate_source_name"));
    }
}

#[test]
fn interfaces_traits_enums_and_functions_are_warned_about_once_for_each_name() {
    for (kind, first, second) in [
        ("interface", "interface Same {}", "interface same {}"),
        ("trait", "trait Same {}", "trait SAME {}"),
        ("enum", "enum Same {}", "enum Same {}"),
        ("class and enum", "class Same {}", "enum Same {}"),
        (
            "function",
            "function same(): void {}",
            "function Same(): void {}",
        ),
    ] {
        let project = Project::new("");
        project
            .file("src/a.php", &format!("<?php\n{first}\n"))
            .file("src/b.php", &format!("<?php\n{second}\n"))
            .tests(
                "A",
                "",
                "#[Test] function a(): void { assert_true(true); }\n",
            );

        let run = project.jsonl(&["run"]);

        run.assert_code(0);
        assert_eq!(run.of_type("notice").len(), 1, "{kind}: {}", run.stdout);
    }
    let project = Project::new("");
    // 関数とクラスは、同じ名前を持てる
    project
        .file(
            "src/a.php",
            "<?php\nclass Same {}\nfunction one(): void {}\n",
        )
        .file(
            "src/b.php",
            "<?php\nfunction same(): void {}\nfunction ONE(): void {}\ninterface Same {}\n",
        )
        .tests(
            "A",
            "",
            "#[Test] function a(): void { assert_true(true); }\n",
        );
    assert_eq!(project.jsonl(&["run"]).of_type("notice").len(), 2);
}

/// `if` の両側で、同じ名前のクラスを宣言するファイル。
const BOTH_SIDES: &str = "<?php\nif (PHP_VERSION_ID >= 80000) {\n    class Same { public int $side = 1; }\n} else {\n    class Same { public int $side = 2; }\n}\n";

#[test]
fn a_name_declared_twice_within_one_file_only_is_not_warned_about() {
    let project = Project::new("");
    project.file("src/a.php", BOTH_SIDES).tests(
        "A",
        "require_once __DIR__ . '/../src/a.php';",
        "#[Test] function a(): void { assert_eq(1, (new \\Same())->side); }\n",
    );
    for args in [vec!["run"], vec!["mutate", "--workers", "1"]] {
        let run = project.jsonl(&args);
        run.assert_code(0);
        assert_eq!(run.of_type("notice"), Vec::<&Value>::new());
        let run = project.text(&args);
        assert!(
            !run.stderr.contains("duplicate_source_name"),
            "{}",
            run.stderr
        );
    }
}

#[test]
fn a_name_declared_in_two_files_is_warned_about_with_both_places_of_one_file() {
    let project = Project::new("");
    project
        .file("src/a.php", BOTH_SIDES)
        .file("src/b.php", "<?php\nclass Same {}\n")
        .tests(
            "A",
            "",
            "#[Test] function a(): void { assert_true(true); }\n",
        );
    for args in [vec!["run"], vec!["mutate", "--workers", "1"]] {
        let run = project.jsonl(&args);
        run.assert_code(0);
        let notices = run.of_type("notice");
        assert_eq!(notices.len(), 1, "{}", run.stdout);
        assert_eq!(notices[0]["kind"], "duplicate_source_name");
        assert_eq!(
            notices[0]["locations"],
            serde_json::json!([
                {"file": "src/a.php", "line": 3},
                {"file": "src/a.php", "line": 5},
                {"file": "src/b.php", "line": 2},
            ])
        );
    }
}

#[test]
fn commands_that_do_not_run_several_tests_in_a_process_do_not_warn() {
    let project = Project::new("");
    project
        .file("src/a.php", FOO)
        .file("src/b.php", &duplicated())
        .tests(
            "A",
            "",
            "#[Test] function p(\\Ptest\\Draw $d): void { assert_true($d->bool() || true); }\n",
        );
    project.jsonl(&["run", "--coverage"]).assert_code(0);
    for args in [
        vec!["fuzz", "--duration", "1s"],
        vec!["list"],
        vec!["coverage", "src"],
    ] {
        for run in [project.jsonl(&args), project.text(&args)] {
            run.assert_code(0);
            assert!(!run.stdout.contains("duplicate_source_name"), "{args:?}");
            assert!(!run.stderr.contains("duplicate_source_name"), "{args:?}");
        }
    }
}

#[test]
fn neither_isolated_files_nor_an_excluded_declaration_is_warned_about() {
    for config in [
        "isolate_files = true\n",
        "sources_exclude = [\"src/b.php\"]\n",
    ] {
        let project = project(config, &duplicated());
        for args in [vec!["run"], vec!["mutate", "--workers", "1"]] {
            let run = project.jsonl(&args);
            run.assert_code(1);
            assert_eq!(run.of_type("notice"), Vec::<&Value>::new(), "{config}");
            let run = project.text(&args);
            assert!(!run.stderr.contains("duplicate_source_name"), "{config}");
        }
    }
}

#[test]
fn a_name_shared_by_the_tests_and_sources_is_still_an_error() {
    let project = project("", &duplicated());
    project.file("tests/helper.php", "<?php\nnamespace App;\nclass Foo {}\n");
    for args in [vec!["run"], vec!["mutate", "--workers", "1"]] {
        let run = project.jsonl(&args);
        run.assert_code(2);
        assert_eq!(run.error_kinds(), set(&["duplicate_name"]));
        assert_eq!(run.lines.len(), 1, "{}", run.stdout);
    }
}
