//! `sources_exclude` で除外したファイルは、`sources` の外のファイルと同じに扱う。

use std::os::unix::fs::symlink;

use super::*;

const EXCLUDE: &str = "sources_exclude = [\"src/controllers\", \"src/**/legacy_*.php\"]\n";

/// `$name($n)` が `$n + $add` を返すファイル。
fn adds(name: &str, add: u32) -> String {
    format!("<?php\nfunction {name}(int $n): int\n{{\n    return $n + {add};\n}}\n")
}

/// 除外する前の設定のプロジェクト。`src/kept.php` は除外せず、`src/controllers/page.php` と
/// `src/deep/legacy_old.php` は、[`EXCLUDE`] で除外される。
fn project(config: &str) -> Project {
    let project = Project::new(config);
    project
        .file("src/kept.php", &adds("kept", 1))
        .file("src/controllers/page.php", &adds("page", 2))
        .file("src/deep/legacy_old.php", &adds("old", 3))
        .tests(
            "Kept",
            "require_once __DIR__ . '/../src/kept.php';",
            "#[Test] function kept(): void { assert_eq(3, \\kept(2)); }\n",
        )
        .tests(
            "Page",
            "require_once __DIR__ . '/../src/controllers/page.php';\nrequire_once __DIR__ . '/../src/deep/legacy_old.php';",
            "#[Test] function page(): void { assert_eq(4, \\page(2)); assert_eq(5, \\old(2)); }\n",
        );
    project
}

/// `.ptest/coverage/` の下の全てのファイルの中身のどれかに `text` があるか。
fn saved_contains(project: &Project, text: &str) -> bool {
    fn below(dir: &Path, text: &[u8]) -> bool {
        fs::read_dir(dir).expect("読める").any(|entry| {
            let path = entry.expect("読める").path();
            if path.is_dir() {
                return below(&path, text);
            }
            let bytes = fs::read(path).expect("読める");
            bytes.windows(text.len()).any(|w| w == text)
        })
    }
    below(&project.root().join(".ptest/coverage"), text.as_bytes())
}

/// `file` の行のファイル。
fn files(run: &Run) -> BTreeSet<String> {
    texts(&run.of_type("file"), "path")
}

#[test]
fn excluded_files_run_but_are_left_out_of_coverage() {
    let project = project("");
    // 穴のあるファイルだけが行に出る
    project.file(
        "src/kept.php",
        &format!(
            "{}function unused(): int\n{{\n    return 0;\n}}\n",
            adds("kept", 1)
        ),
    );
    let page = format!(
        "{}function unused2(): int\n{{\n    return 0;\n}}\n",
        adds("page", 2)
    );
    project.file("src/controllers/page.php", &page);
    let before = project.jsonl(&["run", "--coverage"]);
    before.assert_code(0);
    assert_eq!(
        files(&before),
        set(&["src/controllers/page.php", "src/kept.php"])
    );
    assert!(saved_contains(&project, "src/controllers/page.php"));

    let stored = project.jsonl(&["coverage", "src"]);
    stored.assert_code(0);
    assert_eq!(files(&stored), files(&before));

    // 保存したカバレッジを取り直さずに除外する
    project.config(EXCLUDE);
    let report = project.jsonl(&["coverage", "src"]);
    report.assert_code(0);
    // 割合の行も位置の行も、除外しなかったファイルのものだけが、同じ値で残る
    let left: Vec<Value> = stored
        .lines
        .iter()
        .filter(|l| l["path"] == "src/kept.php")
        .cloned()
        .collect();
    assert_eq!(report.lines, left);

    let after = project.jsonl(&["run", "--coverage"]);
    after.assert_code(0);
    assert_eq!(after.ran(), before.ran());
    assert_eq!(files(&after), set(&["src/kept.php"]));
    let kept = |run: &Run| {
        run.of_type("file")
            .into_iter()
            .find(|l| l["path"] == "src/kept.php")
            .cloned()
    };
    assert_eq!(kept(&after), kept(&before));
    assert_eq!(after.summary()["coverage"]["lines_total"], 2);
    assert_eq!(after.summary()["coverage"]["lines_covered"], 1);
    assert!(!saved_contains(&project, "src/controllers/page.php"));
    assert!(!saved_contains(&project, "src/deep/legacy_old.php"));
    assert!(saved_contains(&project, "src/kept.php"));
}

#[test]
fn excluded_files_have_no_mutants_and_the_others_are_judged_as_before() {
    let project = project("");
    let before = project.jsonl(&["mutate", "--workers", "1"]);
    let kept = |run: &Run| -> Vec<Value> {
        run.of_type("mutant")
            .into_iter()
            .filter(|m| m["file"] == "src/kept.php")
            .cloned()
            .collect()
    };
    assert_eq!(before.of_type("mutant").len(), 3, "{}", before.stdout);
    let old = before
        .of_type("mutant")
        .into_iter()
        .find(|m| m["file"] == "src/controllers/page.php")
        .expect("mutant がある")["id"]
        .as_str()
        .expect("文字列")
        .to_owned();
    project.edit("tests/Page.php", "assert_eq(4, \\page(2))", "\\page(2)");
    let survived = project.jsonl(&["mutate", "--workers", "1"]);
    survived.assert_code(1);
    project
        .text(&["accept", &old, "--reason", "not checked"])
        .assert_code(0);

    project.config(EXCLUDE);
    let after = project.jsonl(&["mutate", "--workers", "1"]);

    after.assert_code(0);
    assert_eq!(
        texts(&after.of_type("mutant"), "file"),
        set(&["src/kept.php"])
    );
    assert_eq!(kept(&after), kept(&before));
    let accepted = after.of_type("record");
    assert_eq!(accepted.len(), 1, "{}", after.stdout);
    assert_eq!(accepted[0]["state"], "missing");
    assert_eq!(accepted[0]["id"], old.as_str());
}

#[test]
fn only_inputs_reaching_files_left_in_enter_the_corpus() {
    let choose = "<?php\nfunction choose(bool $b): int\n{\n    if ($b) {\n        return 1;\n    }\n    return 2;\n}\n";
    let corpus = |config: &str| {
        let project = Project::new(config);
        project.file("src/controllers/choose.php", choose).tests(
            "Fuzz",
            "require_once __DIR__ . '/../src/controllers/choose.php';",
            "#[Test] function reaches(\\Ptest\\Draw $d): void { \\choose($d->bool()); assert_true(true); }\n",
        );
        let run = project.jsonl(&["fuzz", "--duration", "1s"]);
        run.assert_code(0);
        run.of_type("test")[0]["corpus"].as_u64().expect("整数")
    };
    assert_eq!(corpus(""), 2);
    assert_eq!(corpus(EXCLUDE), 0);
}

#[test]
fn changes_of_excluded_files_select_nothing_unless_they_are_watched() {
    let project = project(EXCLUDE);
    project.jsonl(&["run", "--coverage"]).assert_code(0);

    project.edit("src/controllers/page.php", "$n + 2", "2 + $n");
    project.edit("src/deep/legacy_old.php", "$n + 3", "3 + $n");
    let run = project.jsonl(&["run", "--affected"]);
    run.assert_code(0);
    assert_eq!(run.ran(), set(&[]), "{}", run.stdout);
    assert_eq!(run.summary()["affected"]["full_reason"], Value::Null);

    // 除外していないファイルの変更で選ばれるテストは、除外しない場合と同じ
    project.edit("src/kept.php", "$n + 1", "1 + $n");
    let run = project.jsonl(&["run", "--affected"]);
    assert_eq!(run.ran(), set(&["T\\Kept\\kept"]), "{}", run.stdout);

    project.config(&format!(
        "{EXCLUDE}affected_watch = [\"src/controllers\", \"src/**/legacy_*.php\"]\n"
    ));
    project.jsonl(&["run", "--coverage"]).assert_code(0);
    let run = project.jsonl(&["run", "--affected"]);
    assert_eq!(run.ran(), set(&[]), "{}", run.stdout);
    project.edit("src/controllers/page.php", "2 + $n", "$n + 2");
    let run = project.jsonl(&["run", "--affected"]);
    run.assert_code(0);
    assert!(
        run.summary()["affected"]["full_reason"].is_string(),
        "{}",
        run.stdout
    );
    assert_eq!(run.ran(), set(&["T\\Kept\\kept", "T\\Page\\page"]));
}

#[test]
fn a_syntax_error_or_a_name_used_by_the_tests_in_an_excluded_file_does_not_stop_the_run() {
    let project = project("");
    project
        .file("src/controllers/broken.php", "<?php\nfunction broken( {\n")
        .file(
            "src/controllers/same.php",
            "<?php\nnamespace T\\Kept;\nfunction kept(): void {}\n",
        );
    for command in [
        vec!["run", "--coverage"],
        vec!["mutate", "--workers", "1"],
        vec!["coverage", "src"],
    ] {
        let run = project.jsonl(&command);
        run.assert_code(2);
        assert_eq!(run.error_kinds(), set(&["duplicate_name", "syntax"]));
    }

    project.config(EXCLUDE);

    project.jsonl(&["run", "--coverage"]).assert_code(0);
    project.jsonl(&["mutate", "--workers", "1"]).assert_code(0);
    project.jsonl(&["coverage", "src"]).assert_code(0);
    project.jsonl(&["run", "--affected"]).assert_code(0);
}

#[test]
fn patterns_that_match_nothing_or_lie_outside_sources_are_not_errors() {
    let project = project(
        "sources_exclude = [\"src/none\", \"src/*.txt\", \"elsewhere/**\", \"../other\", \"tests\"]\n",
    );

    let run = project.jsonl(&["run", "--coverage"]);

    run.assert_code(0);
    assert_eq!(run.summary()["coverage"]["lines_total"], 3);
}

#[test]
fn paths_naming_only_excluded_files_are_handled_as_paths_outside_sources() {
    let project = project(EXCLUDE);
    project.file("lib/outside.php", &adds("outside", 1));
    project.jsonl(&["run", "--coverage"]).assert_code(0);
    for command in ["mutate", "coverage"] {
        let outside = project.jsonl(&[command, "lib/outside.php"]);
        outside.assert_code(2);
        for path in [
            "src/controllers/page.php",
            "src/controllers",
            // 除外したファイルだけがあるディレクトリ
            "src/deep",
            "src/deep/legacy_old.php",
        ] {
            let run = project.jsonl(&[command, path]);
            run.assert_code(2);
            assert_eq!(
                run.stdout.replace(path, "PATH"),
                outside.stdout.replace("lib/outside.php", "PATH"),
                "{command} {path}"
            );
        }
        for path in ["src", "src/kept.php"] {
            project.jsonl(&[command, path]).assert_code(0);
        }
    }
}

#[test]
fn a_directory_whose_name_matches_a_wildcard_is_accepted_while_files_below_it_are_left_in() {
    for pattern in ["src/*", "src/?"] {
        let project = project(&format!("sources_exclude = [\"{pattern}\"]\n"));
        project.file("src/x/a.php", &adds("below", 1));
        project.jsonl(&["run", "--coverage"]).assert_code(0);
        for command in ["mutate", "coverage"] {
            let run = project.jsonl(&[command, "src/x"]);
            assert_eq!(
                run.error_kinds(),
                set(&[]),
                "{pattern} {command}: {}",
                run.stdout
            );
        }
    }
    let project = project("sources_exclude = [\"src/*\"]\n");
    project.jsonl(&["run", "--coverage"]).assert_code(0);
    for command in ["mutate", "coverage"] {
        let run = project.jsonl(&[command, "src/kept.php"]);
        run.assert_code(2);
        assert_eq!(run.error_kinds(), set(&["filter"]));
    }
}

#[test]
fn a_directory_holding_only_excluded_links_is_handled_as_a_path_outside_sources() {
    for (source, target) in [("src", "../kept.php"), ("alias", "nowhere")] {
        let project = project("");
        project.file("src/other.php", &adds("other", 1));
        symlink("src", project.root().join("alias")).expect("リンクを作れる");
        fs::create_dir(project.root().join("src/old")).expect("ディレクトリを作れる");
        symlink(target, project.root().join("src/old/legacy.php")).expect("リンクを作れる");
        project.config(&format!(
            "sources = [\"{source}\"]\nsources_exclude = [\"src/old/*.php\"]\n"
        ));
        project.jsonl(&["run", "--coverage"]).assert_code(0);
        for command in ["mutate", "coverage"] {
            let run = project.jsonl(&[command, "src/old"]);
            run.assert_code(2);
            assert_eq!(run.error_kinds(), set(&["filter"]), "{command} {source}");
            let run = project.jsonl(&[command, "src/other.php"]);
            assert_eq!(run.error_kinds(), set(&[]), "{command}: {}", run.stdout);
        }
    }
}

#[test]
fn a_directory_holding_a_link_selects_the_file_the_link_points_to() {
    // `src/linked.php` の先は `sources` の外、`src/b/again.php` の先は `sources` の中の別のディレクトリにある
    let project = Project::new("");
    let two = |name: &str| {
        format!(
            "<?php\nfunction {name}(int $n): int\n{{\n    if ($n > 5) {{\n        return 0;\n    }}\n    return $n + 1;\n}}\n"
        )
    };
    project
        .file("other/kept.php", &two("kept"))
        .file("src/a/real.php", &two("real"))
        .file("src/b/readme.txt", "")
        .tests(
            "A",
            "require_once __DIR__ . '/../src/linked.php';\nrequire_once __DIR__ . '/../src/b/again.php';",
            "#[Test] function a(): void { assert_eq(2, \\kept(1)); assert_eq(2, \\real(1)); }\n",
        );
    symlink("../other/kept.php", project.root().join("src/linked.php")).expect("リンクを作れる");
    symlink("../a/real.php", project.root().join("src/b/again.php")).expect("リンクを作れる");
    project.jsonl(&["run", "--coverage"]).assert_code(0);

    for (directory, expected) in [
        ("src", &["src/a/real.php", "src/linked.php"][..]),
        ("src/a", &["src/a/real.php"]),
        ("src/b", &["src/a/real.php"]),
    ] {
        let run = project.jsonl(&["coverage", directory]);
        run.assert_code(0);
        assert_eq!(files(&run), set(expected), "{directory}: {}", run.stdout);
        let run = project.jsonl(&["mutate", directory]);
        assert_eq!(
            texts(&run.of_type("mutant"), "file"),
            set(expected),
            "{directory}: {}",
            run.stdout
        );
    }
}

#[test]
fn a_directory_holding_a_link_reports_the_missing_records_of_the_file_the_link_points_to() {
    let project = Project::new("");
    project
        .file("other/kept.php", &adds("kept", 1))
        .file("src/a/real.php", &adds("real", 1))
        .file("src/b/readme.txt", "")
        .tests(
            "A",
            "",
            "#[Test] function a(): void { assert_true(true); }\n",
        );
    symlink("../other/kept.php", project.root().join("src/linked.php")).expect("リンクを作れる");
    symlink("../a/real.php", project.root().join("src/b/again.php")).expect("リンクを作れる");
    let before = project.jsonl(&["mutate"]);
    for mutant in before.of_type("mutant") {
        let id = mutant["id"].as_str().expect("文字列");
        project
            .text(&["accept", id, "--reason", "not checked"])
            .assert_code(0);
    }

    // mutant の無いコードにしたファイルと、PHP のコードの無いファイル
    for text in ["<?php\nfunction other(): void {}\n", "no code\n"] {
        project
            .file("other/kept.php", text)
            .file("src/a/real.php", text);
        let missing = |args: &[&str]| -> Vec<Value> {
            let run = project.jsonl(&[&["mutate"], args].concat());
            run.of_type("record").into_iter().cloned().collect()
        };
        let all = missing(&[]);
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all.iter().all(|r| r["state"] == "missing"), "{all:?}");
        let of = |file: &str| -> Vec<Value> {
            let named = |r: &&Value| r["id"].as_str().is_some_and(|id| id.starts_with(file));
            all.iter().filter(named).cloned().collect()
        };
        assert_eq!(missing(&["src"]), all, "{text}");
        assert_eq!(missing(&["src/a"]), of("src/a/real.php"), "{text}");
        assert_eq!(missing(&["src/b"]), of("src/a/real.php"), "{text}");
    }
}

/// 全ての mutant を確認済みにする。
fn accept_all(project: &Project) {
    let run = project.jsonl(&["mutate"]);
    let mutants = run.of_type("mutant");
    assert!(!mutants.is_empty(), "{}", run.stdout);
    for mutant in mutants {
        let id = mutant["id"].as_str().expect("文字列");
        project
            .text(&["accept", id, "--reason", "not checked"])
            .assert_code(0);
    }
}

/// `ptest mutate` に `args` を付けた実行が `missing` と出力した記録の、ID のファイルのパス。
fn missing(project: &Project, args: &[&str]) -> BTreeSet<String> {
    let run = project.jsonl(&[&["mutate"], args].concat());
    run.of_type("record")
        .into_iter()
        .filter(|record| record["state"] == "missing")
        .map(|record| {
            let id = record["id"].as_str().expect("文字列");
            id.split('#').next().expect("パスがある").to_owned()
        })
        .collect()
}

/// `other/kept.php` を指すリンク `links` だけが `src` の下にあり、`src/unrelated/own.php` もあるプロジェクト。
fn linked(config: &str, links: &[&str]) -> Project {
    let project = Project::new(config);
    project
        .file("other/kept.php", &adds("kept", 1))
        .file("src/a/readme.txt", "")
        .file("src/b/readme.txt", "")
        .file("src/unrelated/own.php", &adds("own", 1))
        .tests(
            "A",
            "",
            "#[Test] function a(): void { assert_true(true); }\n",
        );
    for path in links {
        link(&project, path);
    }
    project
}

fn link(project: &Project, path: &str) {
    symlink(
        project.root().join("other/kept.php"),
        project.root().join(path),
    )
    .expect("リンクを作れる");
}

#[test]
fn a_record_made_through_a_link_is_missing_after_another_link_gives_the_file_its_path() {
    let project = linked("", &["src/z.php"]);
    accept_all(&project);
    link(&project, "src/a.php");

    let expected = set(&["src/z.php"]);
    assert_eq!(missing(&project, &[]), expected);
    assert_eq!(missing(&project, &["src"]), expected);
    assert_eq!(missing(&project, &["src/unrelated"]), set(&[]));
}

#[test]
fn a_record_is_missing_for_every_directory_holding_a_link_to_its_file() {
    let project = linked("", &["src/b/again.php"]);
    accept_all(&project);
    link(&project, "src/a/first.php");

    let expected = set(&["src/b/again.php"]);
    for directory in ["src", "src/a", "src/b"] {
        assert_eq!(missing(&project, &[directory]), expected, "{directory}");
    }
    assert_eq!(missing(&project, &["src/unrelated"]), set(&[]));
}

#[test]
fn a_record_made_through_a_link_is_missing_after_the_file_itself_enters_sources() {
    let project = linked("", &["src/b/again.php"]);
    accept_all(&project);
    project.config("sources = [\"other\", \"src\"]\n");

    let expected = set(&["src/b/again.php"]);
    for directory in ["other", "src", "src/b"] {
        assert_eq!(missing(&project, &[directory]), expected, "{directory}");
    }
    assert_eq!(missing(&project, &["src/a"]), set(&[]));
}

#[test]
fn a_record_whose_path_is_gone_is_missing_only_without_a_path() {
    let project = linked("", &["src/a/first.php", "src/b/again.php"]);
    accept_all(&project);
    fs::remove_file(project.root().join("src/a/first.php")).expect("消せる");
    fs::remove_file(project.root().join("src/unrelated/own.php")).expect("消せる");

    assert_eq!(
        missing(&project, &[]),
        set(&["src/a/first.php", "src/unrelated/own.php"])
    );
    for directory in ["src", "src/a", "src/b"] {
        assert_eq!(missing(&project, &[directory]), set(&[]), "{directory}");
    }
}

#[test]
fn a_record_of_an_excluded_file_is_missing_only_without_a_path() {
    let project = linked("", &["src/a/first.php", "src/b/again.php"]);
    project.file("src/a/left.php", &adds("left", 1));
    accept_all(&project);
    // リンクの1つを除外すると、そのリンクが指すファイルを除外する
    project.config("sources_exclude = [\"src/b/again.php\", \"src/unrelated\"]\n");

    assert_eq!(
        missing(&project, &[]),
        set(&["src/a/first.php", "src/unrelated/own.php"])
    );
    for directory in ["src", "src/a"] {
        assert_eq!(missing(&project, &[directory]), set(&[]), "{directory}");
    }
}

#[test]
fn the_command_showing_uncovered_places_runs_when_sources_hold_only_a_link() {
    let project = Project::new("");
    project
        .file("other/kept.php", &adds("kept", 1))
        .file("src/readme.txt", "")
        .tests(
            "A",
            "",
            "#[Test] function a(): void { assert_true(true); }\n",
        );
    symlink("../other/kept.php", project.root().join("src/kept.php")).expect("リンクを作れる");

    let run = project.text(&["run", "--coverage"]);

    run.assert_code(0);
    let arguments: Vec<&str> = run
        .stdout
        .lines()
        .find_map(|l| l.split_once("ptest coverage"))
        .expect("コマンドの行がある")
        .1
        .split_whitespace()
        .collect();
    let shown = project.jsonl(&[&["coverage"], &arguments[..]].concat());
    shown.assert_code(0);
    assert_eq!(files(&shown), set(&["src/kept.php"]), "{}", run.stdout);
}

#[test]
fn the_command_showing_uncovered_places_lists_only_sources_with_files_to_instrument() {
    let project =
        Project::new("sources = [\"src\", \"old\", \"empty\"]\nsources_exclude = [\"old/**\"]\n");
    project
        .file("src/unused.php", &adds("unused", 1))
        .file("old/page.php", &adds("page", 1))
        .file("empty/readme.txt", "")
        .tests(
            "A",
            "",
            "#[Test] function a(): void { assert_true(true); }\n",
        );

    let run = project.text(&["run", "--coverage"]);

    run.assert_code(0);
    let command = run
        .stdout
        .lines()
        .find_map(|l| l.split_once("ptest coverage "))
        .expect("コマンドの行がある")
        .1;
    assert_eq!(command, "src", "{}", run.stdout);
    project.jsonl(&["coverage", "src"]).assert_code(0);
}
