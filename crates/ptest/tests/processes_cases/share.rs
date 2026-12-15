//! `.ptest/share/` は計装する実行の間だけ使われ、その間はロックされる。

use crate::project::Project;

const CONTAINER: &str = "bootstrap = \"tests/bootstrap.php\"\n[[containers]]\nname = \"api\"\nshare = \".ptest/share\"\n";

const SOURCE: &str =
    "<?php\nnamespace App;\nfunction add(int $a, int $b): int\n{\n    return $a + $b;\n}\n";

/// `src/` の関数を呼ぶテストのあるプロジェクト。
fn project() -> Project {
    Project::new(CONTAINER)
        .file("src/add.php", SOURCE)
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/add.php';\n",
        )
        .tests(
            "add",
            "#[Test]\nfunction adds(): void { assert_eq(3, \\App\\add(1, 2)); }\n",
        )
}

/// `started` を置いてから、`release` が現れるまで待つテストを足したプロジェクト。
fn waiting_project() -> Project {
    waits(project())
}

fn waits(project: Project) -> Project {
    project.tests(
        "waits",
        "#[Test]\nfunction waits(): void {\n    touch(getcwd() . '/started');\n    $until = microtime(true) + 60;\n    while (!is_file(getcwd() . '/release') && microtime(true) < $until) {\n        usleep(10000);\n    }\n    assert_true(true);\n}\n",
    )
}

fn maps(project: &Project) -> Vec<String> {
    project
        .shared()
        .into_keys()
        .filter(|path| path.ends_with("/map"))
        .collect()
}

#[test]
fn a_second_instrumented_run_is_locked_out_while_a_plain_run_goes_on() {
    let project = waiting_project();
    let first = project.start(&["run", "--coverage"]);
    project.wait_for("started");
    assert!(
        project.shared().contains_key("api/map"),
        "{:?}",
        project.shared().keys()
    );
    let before = project.shared();

    for args in [
        &["run", "--coverage"][..],
        &["run", "--affected"],
        &["mutate"],
        &["fuzz", "--duration", "1s"],
    ] {
        let run = project.ptest(args);
        run.assert_stopped("locked");
        assert!(
            !run.lines.iter().any(|l| l["type"] == "test"),
            "{args:?}: {}",
            run.stdout
        );
    }
    let plain = project.ptest(&["run", "tests/add.php"]);
    plain.assert_passed(1);
    assert_eq!(project.shared(), before);

    std::fs::write(project.root().join("release"), "").expect("書ける");
    first.finish().assert_passed(2);
}

#[test]
fn accept_does_not_lock_or_touch_the_share() {
    let project = project();
    let mutants = project.ptest(&["mutate", "--verbose"]);
    let id = mutants
        .lines
        .iter()
        .find_map(|l| (l["type"] == "mutant").then(|| l["id"].as_str().map(str::to_owned)))
        .flatten()
        .unwrap_or_else(|| panic!("mutant がある: {}{}", mutants.stdout, mutants.stderr));
    let project = waits(project);
    let first = project.start(&["run", "--coverage"]);
    project.wait_for("started");
    let before = project.shared();

    let accepted = project.ptest(&["accept", &id, "--reason", "検査"]);

    assert_eq!(
        accepted.code,
        Some(0),
        "{}{}",
        accepted.stdout,
        accepted.stderr
    );
    assert_eq!(project.shared(), before);
    std::fs::write(project.root().join("release"), "").expect("書ける");
    first.finish().assert_passed(2);
}

#[test]
fn no_map_is_left_after_instrumented_runs_and_the_users_extension_stays() {
    let project = project().file(".ptest/share/ptest.so", "built for the image");

    let covered = project.ptest(&["run", "--coverage"]);
    covered.assert_passed(1);
    assert_eq!(maps(&project), Vec::<String>::new());
    let mutated = project.ptest(&["mutate"]);
    assert_eq!(
        mutated.code,
        Some(0),
        "{}{}",
        mutated.stdout,
        mutated.stderr
    );
    assert_eq!(maps(&project), Vec::<String>::new());
    let fuzzed = project.ptest(&["fuzz", "--duration", "1s"]);
    assert_eq!(fuzzed.code, Some(0), "{}{}", fuzzed.stdout, fuzzed.stderr);
    assert_eq!(maps(&project), Vec::<String>::new());

    assert_eq!(
        project.shared().get("ptest.so").map(Vec::as_slice),
        Some(&b"built for the image"[..])
    );
}

#[test]
fn no_map_is_left_after_an_aborted_run() {
    let project = project().file(
        "tests/bootstrap.php",
        "<?php\nthrow new \\RuntimeException('broken');\n",
    );

    let run = project.ptest(&["run", "--coverage"]);

    run.assert_stopped("bootstrap");
    assert_eq!(maps(&project), Vec::<String>::new());
}

#[test]
fn a_map_left_by_an_earlier_run_is_removed_by_the_next_instrumented_run() {
    let project = project()
        .file(".ptest/share/api/map", "left over")
        .file(".ptest/share/_local/map", "left over")
        .file(".ptest/share/other/map", "not ours");

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(maps(&project), vec!["other/map".to_owned()]);
}

#[test]
fn a_plain_run_does_not_create_the_share() {
    let project = project();

    project.ptest(&["run"]).assert_passed(1);

    assert!(!project.root().join(".ptest/share").exists());
}

/// 名前のディレクトリがシンボリックリンクなら、計装する実行はテストを実行せずに止まり、リンクの先の中身を消さない。
#[test]
fn a_name_directory_that_is_a_link_stops_the_run_and_its_target_is_kept() {
    let project = project();
    let outside = project.root().parent().expect("親がある").join("outside");
    std::fs::create_dir_all(&outside).expect("作れる");
    std::fs::write(outside.join("sentinel"), "kept").expect("書ける");
    let share = project.root().join(".ptest/share");
    std::fs::create_dir_all(&share).expect("作れる");
    std::os::unix::fs::symlink(&outside, share.join("api")).expect("リンクを作れる");

    let run = project.ptest(&["run", "--coverage"]);

    assert_eq!(run.code, Some(2), "{}{}", run.stdout, run.stderr);
    assert!(
        !run.lines.iter().any(|l| l["type"] == "test"),
        "{}",
        run.stdout
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("sentinel")).ok(),
        Some("kept".to_owned())
    );
}
