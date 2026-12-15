//! テストが `php_args()` の値を付けて起動した、同じマシンの子プロセスの記録。

use crate::project::Project;
use crate::records::FORGE;

/// `twice()` は、子プロセスの中でだけ呼ばれる。
const TOOL: &str = "<?php\nnamespace App;\n\nfunction twice(int $n): int\n{\n    if ($n > 0) {\n        return $n * 2;\n    }\n    return 0;\n}\n";

const BIN: &str =
    "<?php\nrequire __DIR__ . '/../src/tool.php';\necho \\App\\twice((int) $argv[1]), \"\\n\";\n";

/// `bin/tool.php` を php で起動して、その出力を返す関数(`$args` を php のコマンドラインに付ける)。
const RUN_TOOL: &str = "function tool(array $args, int $n): string {\n    $p = proc_open([PHP_BINARY, ...$args, __DIR__ . '/../bin/tool.php', (string) $n], [1 => ['pipe', 'w']], $pipes);\n    $out = stream_get_contents($pipes[1]);\n    fclose($pipes[1]);\n    proc_close($p);\n    return $out;\n}\n";

fn project(args: &str) -> Project {
    Project::new("")
        .file("src/tool.php", TOOL)
        .file("bin/tool.php", BIN)
        .tests(
            "tool",
            &format!(
                "{RUN_TOOL}#[Test]\nfunction doubles(): void {{ assert_eq(\"6\\n\", tool({args}, 3)); }}\n"
            ),
        )
}

#[test]
fn lines_run_only_in_a_child_given_the_values_go_to_the_test() {
    let project = project("\\Ptest\\php_args()");

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(
        project.saved_lines("T\\tool\\doubles", "src/tool.php"),
        vec![6, 7]
    );
    let report = project.ptest(&["coverage", "src"]);
    let file = report
        .lines
        .iter()
        .find(|l| l["type"] == "file" && l["path"] == "src/tool.php")
        .unwrap_or_else(|| panic!("{}{}", report.stdout, report.stderr));
    assert_eq!(file["lines_covered"], 2, "{file}");
    assert_eq!(file["branches_covered"], 1, "{file}");
}

#[test]
fn a_child_without_the_values_records_nothing() {
    let project = project("[]");

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(
        project.saved_lines("T\\tool\\doubles", "src/tool.php"),
        Vec::<u32>::new()
    );
}

#[test]
fn affected_selects_the_test_whose_child_ran_the_changed_function() {
    let project = project("\\Ptest\\php_args()").tests(
        "other",
        "#[Test]\nfunction unrelated(): void { assert_true(true); }\n",
    );
    project.ptest(&["run", "--coverage"]).assert_passed(2);
    project.edit("src/tool.php", "return $n * 2;", "return 2 * $n;");

    let run = project.ptest(&["run", "--affected", "--verbose"]);

    assert_eq!(
        run.ran(),
        vec!["T\\tool\\doubles".to_owned()],
        "{}{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        run.summary()["affected"]["unreached"],
        serde_json::json!([]),
        "{}",
        run.stdout
    );
}

/// `name` のテストが、`mine` の印を置いてから `theirs` の印を待つ子を起動し、その子で `$function` を呼ぶ。
fn waiting_test(name: &str, mine: &str, theirs: &str, function: &str) -> String {
    format!(
        "#[Test]\nfunction {name}(): void {{\n    $code = 'touch(getcwd() . \"/{mine}\"); $t = microtime(true) + 30; while (!is_file(getcwd() . \"/{theirs}\") && microtime(true) < $t) {{ usleep(5000); }} require getcwd() . \"/src/two.php\"; echo \\\\App\\\\{function}();';\n    $p = proc_open([PHP_BINARY, ...\\Ptest\\php_args(), '-r', $code], [1 => ['pipe', 'w']], $pipes);\n    $out = stream_get_contents($pipes[1]);\n    fclose($pipes[1]);\n    proc_close($p);\n    assert_eq('{function}', $out);\n}}\n"
    )
}

#[test]
fn children_of_tests_running_at_once_go_to_their_own_tests() {
    let project = Project::new("")
        .file(
            "src/two.php",
            "<?php\nnamespace App;\n\nfunction left(): string\n{\n    return 'left';\n}\n\nfunction right(): string\n{\n    return 'right';\n}\n",
        )
        .tests("a", &waiting_test("left_side", "a", "b", "left"))
        .tests("b", &waiting_test("right_side", "b", "a", "right"));

    project
        .ptest(&["run", "--coverage", "--workers", "2"])
        .assert_passed(2);

    assert_eq!(
        project.saved_lines("T\\a\\left_side", "src/two.php"),
        vec![6]
    );
    assert_eq!(
        project.saved_lines("T\\b\\right_side", "src/two.php"),
        vec![11]
    );
}

#[test]
fn a_plain_run_gives_empty_values_and_the_child_answers_the_same() {
    let project = project("\\Ptest\\php_args()").tests(
        "values",
        &format!(
            "{FORGE}#[Test]\nfunction writes(): void {{\n    $values = [\\Ptest\\php_args(), \\Ptest\\process_headers()];\n    file_put_contents(getcwd() . '/values.json', json_encode($values));\n    if ($values[0] !== []) {{\n        exec(implode(' ', array_map('escapeshellarg', [PHP_BINARY, ...$values[0], '-r', ''])));\n        forge_record('_local', array_values($values[1])[0]);\n    }}\n    assert_true(true);\n}}\n"
        ),
    );
    let values = || std::fs::read_to_string(project.root().join("values.json")).expect("読める");

    project.ptest(&["run"]).assert_passed(2);
    assert_eq!(values(), "[[],[]]");

    project.ptest(&["run", "--coverage"]).assert_passed(2);
    assert_ne!(values(), "[[],[]]");
}

#[test]
fn a_name_not_in_containers_fails_the_test_whether_instrumented_or_not() {
    let staged = Project::new("");
    let share = staged.root().join(".ptest/share");
    let project = staged
        .append(
            "ptest.toml",
            &format!(
                "[[containers]]\nname = \"api\"\nshare = \"{}\"\n",
                share.display()
            ),
        )
        .tests(
            "names",
            "#[Test]\nfunction unknown(): void { \\Ptest\\php_args('web'); assert_true(true); }\n#[Test]\nfunction known(): void {\n    $args = \\Ptest\\php_args('api');\n    if ($args !== []) {\n        exec(implode(' ', array_map('escapeshellarg', [PHP_BINARY, ...$args, '-r', ''])));\n    }\n    assert_true(true);\n}\n",
        );
    // 名前付きの php_args() は、その名前の share に置いた拡張を読み込ませる
    std::fs::create_dir_all(&share).expect("作れる");
    std::fs::copy(crate::support::extension(), share.join("ptest.so")).expect("写せる");

    for args in [&["run"][..], &["run", "--coverage"]] {
        let run = project.ptest(args);
        assert_eq!(run.code, Some(1), "{args:?}: {}{}", run.stdout, run.stderr);
        assert_eq!(run.summary()["failed"], 1, "{args:?}: {}", run.stdout);
        assert_eq!(run.summary()["passed"], 1, "{args:?}: {}", run.stdout);
    }
}

#[test]
fn a_child_started_while_a_test_file_loads_counts_for_that_file() {
    let project = Project::new("")
        .file("src/tool.php", TOOL)
        .file("bin/tool.php", BIN)
        .tests(
            "loading",
            &format!(
                "{RUN_TOOL}const ANSWER = '';\n$GLOBALS['answer'] = tool(\\Ptest\\php_args(), 3);\n#[Test]\nfunction answered(): void {{ assert_eq(\"6\\n\", $GLOBALS['answer']); }}\n"
            ),
        )
        .tests(
            "other",
            "#[Test]\nfunction unrelated(): void { assert_true(true); }\n",
        );
    project.ptest(&["run", "--coverage"]).assert_passed(2);
    project.edit("src/tool.php", "return $n * 2;", "return 2 * $n;");

    let run = project.ptest(&["run", "--affected", "--verbose"]);

    assert_eq!(run.ran(), vec!["T\\loading\\answered".to_owned()]);
}

/// 子プロセスの php が、CLI で OPcache を有効にしてファイルのキャッシュを使う。ソースのファイルを足して計装が変わった後の
/// 実行で、キャッシュを空にした実行と同じ行が入る。
#[test]
fn a_child_with_the_opcache_file_cache_records_as_with_an_empty_cache() {
    let staged = Project::new("");
    let cache = staged.root().parent().expect("親がある").join("file-cache");
    let args = format!(
        "['-d', 'opcache.enable=1', '-d', 'opcache.enable_cli=1', '-d', 'opcache.file_cache={}', '-d', 'opcache.file_update_protection=0', ...\\Ptest\\php_args()]",
        cache.display()
    );
    let project = project(&args);
    let empty_cache = || {
        let _ = std::fs::remove_dir_all(&cache);
        std::fs::create_dir_all(&cache).expect("作れる");
    };
    empty_cache();
    project.ptest(&["run", "--coverage"]).assert_passed(1);
    // 名前の順で前に来るファイルを足して、src/tool.php の記録の番号をずらす
    std::fs::write(
        project.root().join("src/added.php"),
        "<?php\nnamespace App;\n\nfunction added(): int\n{\n    $x = 1;\n    return $x;\n}\n",
    )
    .expect("書ける");

    project.ptest(&["run", "--coverage"]).assert_passed(1);
    let warm = project.saved_lines("T\\tool\\doubles", "src/tool.php");
    let warm_added = project.saved_lines("T\\tool\\doubles", "src/added.php");
    empty_cache();
    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(
        (warm, warm_added),
        (
            project.saved_lines("T\\tool\\doubles", "src/tool.php"),
            project.saved_lines("T\\tool\\doubles", "src/added.php")
        )
    );
    assert_eq!(
        project.saved_lines("T\\tool\\doubles", "src/tool.php"),
        vec![6, 7]
    );
}

/// 設定の `extension` が相対パスでも、カレントディレクトリの違う子プロセスが拡張を読み込み、その行がテストに入る。
#[test]
fn a_child_in_another_directory_loads_an_extension_given_by_a_relative_path() {
    let project = Project::new("")
        .file("ptest.toml", "extension = \".ptest/ext/ptest.so\"\n")
        .file("src/tool.php", TOOL)
        .file("bin/tool.php", BIN)
        .tests(
            "tool",
            "#[Test]\nfunction doubles(): void {\n    $p = proc_open([PHP_BINARY, ...\\Ptest\\php_args(), __DIR__ . '/../bin/tool.php', '3'], [1 => ['pipe', 'w']], $pipes, '/');\n    $out = stream_get_contents($pipes[1]);\n    fclose($pipes[1]);\n    proc_close($p);\n    assert_eq(\"6\\n\", $out);\n}\n",
        );
    let ext = project.root().join(".ptest/ext");
    std::fs::create_dir_all(&ext).expect("作れる");
    std::fs::copy(crate::support::extension(), ext.join("ptest.so")).expect("写せる");

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(
        project.saved_lines("T\\tool\\doubles", "src/tool.php"),
        vec![6, 7]
    );
}
