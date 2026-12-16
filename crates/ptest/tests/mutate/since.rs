use super::*;

/// `root` で git を実行する。
fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(root)
        .output()
        .expect("git を起動できる");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// 2つの関数を持つソースのプロジェクトを、git のリポジトリにしてコミットしたもの。
fn committed_project() -> Project {
    let project = source_project(
        "two",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2;\n}\n\nfunction second($a) {\n    return $a - 1;\n}\n",
    )
    .tests(
        "Two",
        "#[Test]\nfunction both(): void { assert_eq(4, \\first(1)); assert_eq(0, \\second(1)); }\n",
    );
    git(project.root(), &["init", "-q"]);
    // ptest.toml は、php の絶対パスを持つのでコミットしない(sources の外なので差分に関わらない)
    git(project.root(), &["add", "src", "tests"]);
    git(project.root(), &["commit", "-q", "-m", "init"]);
    project
}

/// `if` と `else` に同じ名前の `calc()` の宣言を持つソース。`else` の宣言の文 `last` を変えられる。
fn twice_declared(last: &str) -> String {
    format!(
        "<?php\nif (\\PHP_INT_SIZE < 0) {{\n    function calc($a) {{\n        return $a;\n    }}\n}} else {{\n    function calc($a) {{\n        $b = $a + 1;\n        {last}\n    }}\n}}\n"
    )
}

#[test]
fn since_outside_a_git_repository_is_a_git_error_while_a_plain_run_works() {
    let project = weak_project();
    let run = project.mutate(&["--since", "HEAD"]);
    run.assert_error("git");
    assert!(
        !run.of_type("error")[0]["message"]
            .as_str()
            .expect("文字列")
            .is_empty()
    );
    assert_ne!(project.mutate(&[]).code, Some(2));
}

#[test]
fn since_a_commit_that_does_not_exist_is_a_git_error() {
    committed_project()
        .mutate(&["--since", "no-such-commit"])
        .assert_error("git");
}

#[test]
fn since_without_git_on_the_path_is_a_git_error() {
    let project = committed_project();
    let bin = tempfile::tempdir().expect("作れる");
    let php = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v php"])
            .output()
            .expect("sh を起動できる")
            .stdout,
    )
    .expect("UTF-8");
    std::os::unix::fs::symlink(php.trim(), bin.path().join("php")).expect("作れる");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
    command
        .args(["mutate", "--format", "jsonl", "--since", "HEAD"])
        .env("PATH", bin.path());
    project.execute(command).assert_error("git");
}

#[test]
fn since_separates_changes_in_a_path_with_spaces_even_with_inter_hunk_context() {
    let path = "src/three functions.php";
    let source = "<?php\nfunction a($n) {return $n+1;}\nfunction b($n) {return $n+2;}\nfunction c($n) {return $n+3;}\n";
    let project = committed_project().file(path, source);
    git(project.root(), &["add", path]);
    git(project.root(), &["commit", "-qm", "three"]);
    git(project.root(), &["config", "diff.interHunkContext", "10"]);
    let project = project.file(path, &source.replace("+1", "+4").replace("+3", "+5"));
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(run.functions(), ["a", "c"], "{}{}", run.stdout, run.stderr);
}

#[test]
fn since_runs_every_mutant_of_a_changed_function_and_none_of_the_others() {
    let project = committed_project().file(
        "src/two.php",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2 + 0;\n}\n\nfunction second($a) {\n    return $a - 1;\n}\n",
    );
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(
        run.functions(),
        vec!["first".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    // + 1、* 2、+ 0 の3件(変更していない行の + 1 も入る)
    assert_eq!(run.summary()["mutants"], 3);
}

#[test]
fn since_reports_a_stale_record_of_an_unchanged_line_in_a_changed_function() {
    let project = committed_project().tests(
        "Two",
        "#[Test]\nfunction both(): void { assert_true(is_int(\\first(1))); assert_eq(0, \\second(1)); }\n",
    );
    let run = project.mutate(&["src/two.php"]);
    let plus = run
        .mutants()
        .into_iter()
        .find(|m| m["function"] == "first" && m["original"] == "$a + 1")
        .map(|m| m["id"].as_str().expect("文字列").to_owned())
        .expect("first の + の mutant");
    assert_eq!(project.accept(&[&plus, "--reason", "r"]).code, Some(0));
    git(
        project.root(),
        &["add", "src", "tests", "ptest-accepted.toml"],
    );
    git(project.root(), &["commit", "-q", "-m", "accept"]);
    let project = project.file(
        "src/two.php",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 3;\n}\n\nfunction second($a) {\n    return $a - 1;\n}\n",
    );
    let run = project.mutate(&["--since", "HEAD"]);
    let stale: Vec<&Value> = run
        .of_type("record")
        .into_iter()
        .filter(|r| r["state"] == "stale")
        .collect();
    assert_eq!(stale.len(), 1, "{}{}", run.stdout, run.stderr);
}

#[test]
fn since_runs_the_mutants_of_a_changed_declaration_of_a_name_declared_twice() {
    let project = weak_project().file("src/calc.php", &twice_declared("return $b;"));
    git(project.root(), &["init", "-q"]);
    git(project.root(), &["add", "src", "tests"]);
    git(project.root(), &["commit", "-q", "-m", "init"]);
    let project = project.file("src/calc.php", &twice_declared("return ($b);"));
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(run.summary()["mutants"], 1, "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_record_of_the_second_declaration_of_a_name_becomes_stale_when_that_declaration_changes() {
    let project = weak_project().file("src/calc.php", &twice_declared("return $b;"));
    let id = project.survived_id();
    assert_eq!(project.accept(&[&id, "--reason", "r"]).code, Some(0));
    let project = project.file("src/calc.php", &twice_declared("return ($b);"));
    let run = project.mutate(&["src/calc.php"]);
    let records = run.of_type("record");
    assert_eq!(records.len(), 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(records[0]["state"], "stale");
    assert_eq!(run.summary()["survived"], 1);
}

#[test]
fn since_counts_a_function_whose_lines_were_only_deleted_as_changed() {
    let project = committed_project().file(
        "src/two.php",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2;\n}\n\nfunction second($a) {\n    $unused = 1;\n    return $a - 1;\n}\n",
    );
    git(project.root(), &["add", "src"]);
    git(project.root(), &["commit", "-q", "-m", "more"]);
    let project = project.file(
        "src/two.php",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2;\n}\n\nfunction second($a) {\n    return $a - 1;\n}\n",
    );
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(
        run.functions(),
        vec!["second".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn since_runs_every_mutant_of_an_untracked_file_and_none_of_a_file_only_renamed() {
    let project = committed_project().file(
        "src/fresh.php",
        "<?php\nfunction fresh($a) {\n    return $a * 5;\n}\n",
    );
    git(project.root(), &["mv", "src/spare.php", "src/moved.php"]);
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(
        run.functions(),
        vec!["fresh".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn since_and_a_path_combine() {
    let project = committed_project()
        .file(
            "src/two.php",
            "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2 + 0;\n}\n\nfunction second($a) {\n    return $a - 1;\n}\n",
        )
        .file("src/fresh.php", "<?php\nfunction fresh($a) {\n    return $a * 5;\n}\n");
    let run = project.mutate(&["--since", "HEAD", "src/fresh.php", "--verbose"]);
    assert_eq!(
        run.functions(),
        vec!["fresh".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn since_without_changes_targets_nothing_and_runs_no_test() {
    let project = committed_project();
    let run = project.mutate(&["--since", "HEAD"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["mutants"], 0);
    assert!(marks_named(&project, "bootstrap-").is_empty());
}

#[test]
fn since_runs_the_condition_mutants_of_a_changed_function() {
    let project = committed_project().file(
        "src/two.php",
        "<?php\nfunction first($a) {\n    $b = $a + 1;\n    return $b * 2;\n}\n\nfunction second($a) {\n    return $a - 1 && $a;\n}\n",
    );
    let run = project.mutate(&["--since", "HEAD", "--verbose"]);
    assert_eq!(
        run.functions(),
        vec!["second".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    // - 1 と、条件 `$a - 1` と `$a` のそれぞれ true と false
    assert_eq!(run.summary()["mutants"], 5, "{}", run.stdout);
}
