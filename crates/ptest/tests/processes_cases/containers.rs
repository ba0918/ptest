//! パスの違う場所(コンテナの中を、同じマシンの別のディレクトリで写したもの)で動く php の記録を、
//! `[[containers]]` の `paths` の対応で、ホストのパスで入れる。

use std::fs;
use std::path::PathBuf;

use crate::project::Project;

/// `paths` に書くファイル。
const TOOL: &str = "<?php\nnamespace App;\n\nfunction tool(int $n): int\n{\n    $m = $n + 1;\n    return $m * 2;\n}\n";

/// 写した側にもあるが、`paths` から外したディレクトリのファイル。
const MORE: &str =
    "<?php\nnamespace App;\n\nfunction more(int $n): int\n{\n    $m = $n - 1;\n    return $m;\n}\n";

/// 写した側を読み込んで実行する、写した側にだけあるファイル。
const RUN: &str = "<?php\nrequire __DIR__ . '/lib/tool.php';\nrequire __DIR__ . '/extra/more.php';\necho \\App\\tool(1) + \\App\\more(1);\n";

/// `src` を、プロジェクトの外のディレクトリに実体ごと写し、`box` に `src/lib` だけの対応を、`empty` に何にも
/// 当たらない対応を、`file` に `src/lib/tool.php` のファイルだけの対応を書いたプロジェクト。テストは、写した側の `run.php` を `php_args($name)` の値を付けて実行する。
fn project(name: &str) -> (Project, PathBuf) {
    let staged = Project::new("")
        .file("src/lib/tool.php", TOOL)
        .file("src/extra/more.php", MORE);
    let copy = staged.root().parent().expect("親がある").join("copy");
    let share = staged.root().join(".ptest/share");
    let config = format!(
        "[[containers]]\nname = \"box\"\nshare = \"{share}\"\npaths = {{ \"src/lib\" = \"{copy}/lib\" }}\n\n[[containers]]\nname = \"empty\"\nshare = \"{share}\"\npaths = {{ \"src/none\" = \"/nowhere\" }}\n\n[[containers]]\nname = \"file\"\nshare = \"{share}\"\npaths = {{ \"src/lib/tool.php\" = \"{copy}/lib/tool.php\" }}\n",
        share = share.display(),
        copy = copy.display(),
    );
    let project = staged
        .append("ptest.toml", &config)
        .tests(
            "boxed",
            &format!(
                "#[Test]\nfunction runs(): void {{\n    $command = [PHP_BINARY, ...\\Ptest\\php_args('{name}'), '{copy}/run.php'];\n    $p = proc_open($command, [1 => ['pipe', 'w']], $pipes);\n    $out = stream_get_contents($pipes[1]);\n    fclose($pipes[1]);\n    proc_close($p);\n    assert_eq('4', $out);\n}}\n",
                copy = copy.display(),
            ),
        );
    for (relative, text) in [
        ("lib/tool.php", TOOL),
        ("extra/more.php", MORE),
        ("run.php", RUN),
    ] {
        let path = copy.join(relative);
        fs::create_dir_all(path.parent().expect("親がある")).expect("作れる");
        fs::write(path, text).expect("書ける");
    }
    // 名前付きの php_args() は、その名前の share に置いた拡張を読み込ませる
    fs::create_dir_all(&share).expect("作れる");
    fs::copy(crate::support::extension(), share.join("ptest.so")).expect("写せる");
    (project, copy)
}

#[test]
fn lines_run_at_mapped_paths_go_to_the_test_under_host_paths() {
    let (project, copy) = project("box");

    let run = project.ptest(&["run", "--coverage"]);
    run.assert_passed(1);

    assert_eq!(
        project.saved_lines("T\\boxed\\runs", "src/lib/tool.php"),
        vec![6, 7]
    );
    let copied = copy.to_string_lossy().into_owned();
    assert!(!run.stdout.contains(&copied), "{}", run.stdout);
    let saved = crate::project::read_tree(&project.root().join(".ptest/coverage"));
    assert!(!saved.is_empty());
    assert!(!String::from_utf8_lossy(&saved).contains(&copied));
    let report = project.ptest(&["coverage", "src"]);
    assert!(!report.stdout.contains(&copied), "{}", report.stdout);
    assert!(
        // 穴のあるファイルだけが出る(tool.php は全ての行を通った)
        report.stdout.contains("src/extra/more.php"),
        "{}",
        report.stdout
    );
}

#[test]
fn files_outside_the_mapping_are_not_substituted() {
    let (project, _) = project("box");

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(
        project.saved_lines("T\\boxed\\runs", "src/extra/more.php"),
        Vec::<u32>::new()
    );
}

#[test]
fn a_name_whose_mapping_matches_no_file_still_returns_its_record() {
    let (project, _) = project("empty");

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(
        project.saved_lines("T\\boxed\\runs", "src/lib/tool.php"),
        Vec::<u32>::new()
    );
}

#[test]
fn a_mapping_of_one_file_puts_its_lines_under_the_host_path() {
    let (project, _) = project("file");

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(
        project.saved_lines("T\\boxed\\runs", "src/lib/tool.php"),
        vec![6, 7]
    );
}
