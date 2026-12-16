use super::*;

/// 標準エラー出力の、計装の対象のファイルが利用者の stream wrapper かフィルタを通して読まれたことを知らせる
/// 行。
fn wrapper_notices(run: &Run) -> Vec<&str> {
    run.stderr
        .lines()
        .filter(|line| line.contains("loaded through a custom stream wrapper or filter"))
        .collect()
}

/// 知らせる行が1つだけで、`file` を最初のファイルとして示していること。
fn assert_one_wrapper_notice(run: &Run, file: &str) {
    let notices = wrapper_notices(run);
    assert_eq!(notices.len(), 1, "{}", run.stderr);
    assert!(
        notices[0].contains(&format!("first file: {file})")),
        "{}",
        notices[0]
    );
}

fn rewriting_project(bootstrap_replaces: bool) -> Project {
    let bootstrap = if bootstrap_replaces {
        format!("{AUTOLOAD}\nrequire __DIR__ . '/wrapper.php';\nreplace_file_wrapper();\n")
    } else {
        format!("{AUTOLOAD}\nrequire __DIR__ . '/wrapper.php';\n")
    };
    Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file("tests/bootstrap.php", &bootstrap)
        .file("tests/wrapper.php", REWRITING_WRAPPER)
        .file("src/Locked.php", LOCKED)
}

/// 前準備で `file` の stream wrapper を `class` に差し替えるテストファイル。`class` は、開かれたパスを
/// `$path`、開くモードを `$mode` として受け、`stream_open` の本体を `open` にする。
fn wrapper_test_file(class: &str, open: &str, tests: &str) -> String {
    format!(
        "final class {class} {{\n\
         public static array $opened = [];\n\
         public $context; private $h;\n\
         public function stream_open($path, $mode, $options, &$opened) {{ {open} stream_wrapper_restore('file'); try {{ $this->h = fopen($path, $mode); }} finally {{ stream_wrapper_unregister('file'); stream_wrapper_register('file', self::class); }} return $this->h !== false; }}\n\
         public function stream_read($n) {{ return fread($this->h, $n); }}\n\
         public function stream_eof() {{ return feof($this->h); }}\n\
         public function stream_stat() {{ return fstat($this->h); }}\n\
         public function stream_close() {{ fclose($this->h); }}\n\
         public function stream_set_option($o, $a, $b) {{ return false; }}\n\
         }}\n\
         #[BeforeEach] function replace(): void {{ {class}::$opened = []; stream_wrapper_unregister('file'); stream_wrapper_register('file', {class}::class); }}\n\
         {tests}"
    )
}

#[test]
fn bootstrap_that_replaces_the_file_wrapper_gets_the_same_results_with_coverage_and_one_line_on_stderr()
 {
    let project = rewriting_project(true)
        .tests("A", EXTENDS_LOCKED)
        .tests("B", EXTENDS_LOCKED)
        .tests(
            "C",
            &EXTENDS_LOCKED.replace(
                "#[Test] function rewritten",
                "#[Test, Isolated] function rewritten",
            ),
        );

    for workers in ["1", "3"] {
        let plain = project.run(&["--workers", workers], &[]);
        let covered = project.run(&["--coverage", "--workers", workers], &[]);

        plain.assert_passed(3);
        assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
        assert_one_wrapper_notice(&covered, "src/Locked.php");
        assert_eq!(wrapper_notices(&plain).len(), 0, "{}", plain.stderr);
        covered.assert_no_ptest_paths();
    }
}

#[test]
fn setup_of_a_test_that_replaces_the_file_wrapper_gets_the_same_results_with_coverage() {
    let replaces = format!(
        "#[BeforeEach] function replace(): void {{ \\replace_file_wrapper(); }}\n{EXTENDS_LOCKED}"
    );
    let in_workers = rewriting_project(false)
        .tests("A", &replaces)
        .tests("B", &replaces.replace("rewritten", "rewritten_too"));
    let in_isolated = rewriting_project(false).tests(
        "A",
        &replaces.replace("#[Test] function", "#[Test, Isolated] function"),
    );

    for (project, workers, passed) in [(&in_workers, "2", 2), (&in_isolated, "1", 1)] {
        let plain = project.run(&["--workers", workers], &[]);
        let covered = project.run(&["--coverage", "--workers", workers], &[]);

        plain.assert_passed(passed);
        assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
        assert_one_wrapper_notice(&covered, "src/Locked.php");
    }
}

#[test]
fn wrapper_of_the_user_that_throws_on_unexpected_files_gets_the_same_results_with_coverage() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &wrapper_test_file(
            "Strict",
            "if (!str_ends_with($path, 'A.php')) { throw new \\LogicException('unexpected file access: ' . basename($path)); }",
            "#[Test] function reads(): void { $s = file_get_contents(__FILE__); stream_wrapper_restore('file'); assert_true(strlen($s) > 0); }\n\
             #[Test] function second(): void { stream_wrapper_restore('file'); assert_true(true); }\n",
        ),
    );

    let plain = project.plain();
    let covered = project.coverage();

    plain.assert_passed(2);
    assert_eq!(
        plain.results(),
        covered.results(),
        "{}{}",
        covered.stdout,
        covered.stderr
    );
    covered.assert_no_ptest_paths();
}

#[test]
fn the_wrapper_of_the_user_sees_the_same_accesses_with_and_without_coverage() {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &wrapper_test_file(
            "Rec",
            "self::$opened[] = basename($path);",
            "#[Test] function records(): void { file_get_contents(__FILE__); stream_wrapper_restore('file'); fail(json_encode(Rec::$opened)); }\n",
        ),
    );

    let message = |run: &Run| {
        run.failures()["T\\A\\records"]["failures"][0]["message"]
            .as_str()
            .expect("文字列")
            .to_owned()
    };
    let plain = project.plain();
    let covered = project.coverage();

    assert_eq!(message(&plain), "[\"A.php\"]");
    assert_eq!(message(&covered), message(&plain), "{}", covered.stderr);
}

#[test]
fn bootstrap_or_test_file_that_only_unregisters_the_file_wrapper_gets_the_same_results_with_coverage()
 {
    let in_bootstrap = Project::new()
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n")
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/twice.php';\nstream_wrapper_unregister('file');\n",
        )
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function a(): void { assert_eq(4, \\twice(2)); }\n",
        );
    // テストファイルは読み込まれた後なので、その後のテストで sources のファイルを読み込めるかが比べられる
    let in_test_file = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "stream_wrapper_unregister('file');\n\
         #[Test] function loads(): void { $loaded = @include __DIR__ . '/../src/twice.php'; assert_eq(true, function_exists('twice'), (string) $loaded); }\n\
         #[Test] function restores_and_loads(): void { stream_wrapper_restore('file'); require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );

    for project in [&in_bootstrap, &in_test_file] {
        let plain = project.plain();
        let covered = project.coverage();

        assert_eq!(
            plain.results(),
            covered.results(),
            "{}{}",
            covered.stdout,
            covered.stderr
        );
        assert_eq!(plain.code, covered.code);
    }
    // wrapper が戻された後に読み込んだファイルは、計装済みのコードで実行される
    assert_eq!(
        in_test_file.coverage().covered("T\\A\\restores_and_loads"),
        vec![place("src/twice.php", 4)]
    );
}

#[test]
fn source_file_read_through_the_wrapper_of_the_user_at_the_top_of_a_test_file_is_told_once() {
    let project = rewriting_project(false).tests(
        "A",
        &format!(
            "\\replace_file_wrapper();\nrequire __DIR__ . '/../src/Locked.php';\n{EXTENDS_LOCKED}"
        ),
    );

    let plain = project.plain();
    let covered = project.coverage();

    plain.assert_passed(1);
    assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
    assert_one_wrapper_notice(&covered, "src/Locked.php");
}

#[test]
fn source_file_read_through_a_filter_by_a_process_that_then_ends_or_in_a_shutdown_function_is_told_once()
 {
    let filtered = "include 'php://filter/read=string.tolower/resource=' . dirname(__DIR__) . '/src/twice.php';";
    let exits_in_isolated = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test, Isolated] function exits(): void {{ {filtered} exit(0); }}\n{USES_TWICE}"
        ),
    );
    let in_a_shutdown_function = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        &format!(
            "#[Test] function registers(): void {{ register_shutdown_function(function () {{ {filtered} }}); assert_true(true); }}\n"
        ),
    );

    for project in [&exits_in_isolated, &in_a_shutdown_function] {
        let plain = project.plain();
        let covered = project.coverage();

        assert_eq!(plain.results(), covered.results(), "{}", covered.stderr);
        assert_eq!(plain.code, covered.code);
        assert_one_wrapper_notice(&covered, "src/twice.php");
        assert!(
            !covered.stderr.contains("ptest-extension:"),
            "{}",
            covered.stderr
        );
    }
}
