//! `ptest mutate` がダッシュボードのために保存する結果。

use super::*;
use std::collections::BTreeMap;

use ptest_runner::judged::{self, JudgedFunction, Saved};

/// 関数の名前ごとの、保存した結果。
fn saved(project: &Project) -> BTreeMap<String, JudgedFunction<'static>> {
    let mut saved = Saved::default();
    saved.refresh(project.root());
    saved
        .files()
        .flat_map(|file| saved.of(file))
        .map(|f| (f.key.name.clone(), f.clone()))
        .collect()
}

/// 保存のファイルの名前と内容。
fn stored_files(project: &Project) -> BTreeMap<PathBuf, Vec<u8>> {
    fs::read_dir(judged::dir(project.root()))
        .expect("保存がある")
        .map(|e| e.expect("読める").path())
        .map(|path| (path.clone(), fs::read(path).expect("読める")))
        .collect()
}

/// `kept`(mutant が2件で、どちらも survived)と `caught`(mutant が1件で killed)が別のファイルにあるプロジェクト。
fn two_files() -> Project {
    Project::new()
        .file(
            "src/kept.php",
            "<?php\nfunction kept($a) {\n    $b = $a + 1;\n    return $b - 1;\n}\n",
        )
        .file(
            "src/caught.php",
            "<?php\nfunction caught($a) {\n    return $a + 1;\n}\n",
        )
        .tests(
            "Two",
            "require __DIR__ . '/../src/kept.php';\nrequire __DIR__ . '/../src/caught.php';\n\
             #[Test]\nfunction runs(): void { \\kept(1); assert_eq(3, \\caught(2)); }\n",
        )
}

#[test]
fn a_run_saves_every_judged_function_with_only_the_mutants_that_were_not_killed() {
    let project = two_files();
    for args in [&[][..], &["--verbose"]] {
        let run = project.mutate(args);
        assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);

        let saved = saved(&project);

        assert_eq!(saved.keys().collect::<Vec<_>>(), ["caught", "kept"]);
        assert!(saved["caught"].mutants.is_empty());
        let shown: Vec<_> = saved["kept"]
            .mutants
            .iter()
            .map(|m| (&*m.status, &*m.original, m.tests_total))
            .collect();
        assert_eq!(
            shown,
            [("survived", "$a + 1", 1), ("survived", "$b - 1", 1)]
        );
    }
}

#[test]
fn functions_outside_the_run_and_functions_judged_only_in_part_keep_their_results() {
    let project = two_files();
    project.mutate(&[]);
    let before = saved(&project);
    let source = project.root().join("src/kept.php");
    let changed = fs::read_to_string(&source)
        .expect("読める")
        .replace("+ 1", "+ 2");
    fs::write(&source, changed).expect("書ける");

    let run = project.mutate(&["src/caught.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(saved(&project)["kept"], before["kept"]);

    let all = project.mutate(&["src/kept.php", "--since", "HEAD"]);
    all.assert_error("git");
    let id = before["kept"].mutants[1].id.to_string();
    let run = project.mutate(&["--id", &id]);
    assert_eq!(run.summary()["mutants"], 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(saved(&project)["kept"], before["kept"]);

    project.mutate(&["src/kept.php"]);
    assert_ne!(saved(&project)["kept"].hash, before["kept"].hash);
}

#[test]
fn an_accepted_mutant_is_saved_as_survived() {
    let project = weak_project();
    let id = project.survived_id();
    project.accept(&[&id, "--reason", "r"]);
    let run = project.mutate(&[]);
    assert_eq!(run.summary()["accepted"], 1, "{}", run.stdout);

    let kept: Vec<_> = saved(&project)
        .into_values()
        .flat_map(|f| f.mutants)
        .map(|m| (m.id.into_owned(), m.status.into_owned()))
        .collect();
    assert!(kept.contains(&(id, "survived".to_owned())), "{kept:?}");
}

#[test]
fn a_run_that_stops_or_does_not_start_leaves_the_saved_results_as_they_are() {
    let project = two_files();
    project.mutate(&[]);
    let before = stored_files(&project);

    fs::write(
        project.root().join("ptest.toml"),
        format!(
            "php = \"{}\"\nbootstrap = \"boot.php\"\n",
            fixture("php-with-ptest").display()
        ),
    )
    .expect("書ける");
    fs::write(
        project.root().join("boot.php"),
        "<?php\nif (getenv('STOP')) { throw new \\RuntimeException('boot'); }\n",
    )
    .expect("書ける");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command
        .args(["mutate", "--format", "jsonl"])
        .env("STOP", "1");
    project.execute(command).assert_error("bootstrap");
    assert_eq!(stored_files(&project), before);

    fs::write(project.root().join("src/broken.php"), "<?php function (").expect("書ける");
    project.mutate(&[]).assert_error("syntax");
    assert_eq!(stored_files(&project), before);
}

#[test]
fn damaged_results_do_not_change_the_output_and_are_replaced() {
    let project = two_files();
    let sorted = |run: &Run| {
        let mut lines: Vec<String> = run
            .lines
            .iter()
            .cloned()
            .map(|mut line| {
                if let Some(object) = line.as_object_mut() {
                    object.remove("duration_ms");
                }
                line.to_string()
            })
            .collect();
        lines.sort();
        lines
    };
    let first = project.mutate(&[]);
    for path in stored_files(&project).into_keys() {
        fs::write(path, "{").expect("書ける");
    }

    let second = project.mutate(&[]);

    assert_eq!(second.code, first.code);
    assert_eq!(sorted(&second), sorted(&first));
    assert_eq!(saved(&project).len(), 2);
}

#[test]
fn results_that_cannot_be_written_stop_the_run_without_a_summary() {
    let project = two_files().file(".ptest/mutants", "");

    let run = project.mutate(&[]);

    run.assert_error("internal");
    assert!(run.of_type("summary").is_empty(), "{}", run.stdout);
}
