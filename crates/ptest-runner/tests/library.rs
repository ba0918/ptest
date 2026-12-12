//! PHP 側のライブラリの書き出しを、本物の php で読み込んで確かめる。

use std::fs;
use std::path::Path;
use std::process::Command;

use ptest_core::problem::ProblemKind;
use ptest_runner::library;

/// `script` を、書き出したライブラリを読み込んだ php で実行し、標準出力を返す。
fn run_php(library: &Path, script: &str) -> String {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let file = dir.path().join("script.php");
    let entry = library.join("ptest.php");
    fs::write(
        &file,
        format!(
            "<?php\nrequire {};\n{script}",
            php_string(entry.to_str().expect("一時ディレクトリのパスは UTF-8"))
        ),
    )
    .expect("スクリプトを書ける");
    let output = Command::new("php")
        .arg(&file)
        .output()
        .expect("php を起動できる");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("標準出力は UTF-8")
}

fn php_string(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

#[test]
fn exported_library_lets_php_instantiate_the_test_attribute() {
    let project = tempfile::tempdir().unwrap();

    let library = library::export(project.path()).unwrap();

    assert!(library.starts_with(project.path().join(".ptest")));
    let stdout = run_php(
        &library,
        "#[Ptest\\Test('表示名')]\nfunction t(): void {}\n\
         $test = (new ReflectionFunction('t'))->getAttributes()[0]->newInstance();\n\
         echo get_class($test), ' ', $test->name;\n",
    );
    assert_eq!(stdout, "Ptest\\Test 表示名");
}

#[test]
fn exported_library_defines_the_seven_attribute_classes() {
    let project = tempfile::tempdir().unwrap();

    let library = library::export(project.path()).unwrap();

    let stdout = run_php(
        &library,
        "foreach (['Test', 'BeforeEach', 'Cases', 'CasesFrom', 'Throws', 'Skip', 'Isolated'] as $name) {\n\
         $attributes = (new ReflectionClass('Ptest\\\\' . $name))->getAttributes(Attribute::class);\n\
         echo $name, '=', count($attributes), \"\\n\";\n}\n",
    );
    assert_eq!(
        stdout,
        "Test=1\nBeforeEach=1\nCases=1\nCasesFrom=1\nThrows=1\nSkip=1\nIsolated=1\n"
    );
}

#[test]
fn library_left_by_another_build_is_not_used() {
    let project = tempfile::tempdir().unwrap();
    let first = library::export(project.path()).unwrap();
    // 別の内容のライブラリが残っている状態にする
    let stale = first.with_file_name("0.0.1-stale");
    fs::create_dir_all(stale.join("src")).unwrap();
    fs::write(
        stale.join("ptest.php"),
        "<?php\nthrow new Exception('stale');\n",
    )
    .unwrap();

    let library = library::export(project.path()).unwrap();

    assert_eq!(library, first);
    let stdout = run_php(
        &library,
        "echo class_exists('Ptest\\\\Test') ? 'ok' : 'ng';\n",
    );
    assert_eq!(stdout, "ok");
}

#[test]
fn a_partial_library_is_not_reused() {
    let project = tempfile::tempdir().unwrap();
    let dir = library::export(project.path()).unwrap();
    let worker = dir.join("worker.php");
    let content = fs::read(&worker).unwrap();
    fs::remove_file(&worker).unwrap();
    let restored = library::export(project.path()).unwrap();
    assert_eq!(fs::read(restored.join("worker.php")).unwrap(), content);
}

#[test]
fn library_whose_files_were_removed_is_written_again() {
    let project = tempfile::tempdir().unwrap();
    let first = library::export(project.path()).unwrap();
    fs::remove_dir_all(project.path().join(".ptest")).unwrap();

    let library = library::export(project.path()).unwrap();

    assert_eq!(library, first);
    let stdout = run_php(
        &library,
        "echo class_exists('Ptest\\\\Test') ? 'ok' : 'ng';\n",
    );
    assert_eq!(stdout, "ok");
}

#[test]
fn ptest_directory_that_cannot_be_written_is_an_error() {
    let project = tempfile::tempdir().unwrap();
    // ディレクトリを作れないように、同じ名前の通常のファイルを置く
    fs::write(project.path().join(".ptest"), "").unwrap();

    let error = library::export(project.path()).unwrap_err();

    assert_eq!(error.problem().kind, ProblemKind::Internal);
}
