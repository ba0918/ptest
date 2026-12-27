//! `--coverage` の実行の計画: 計装の対象のファイルの選び方と、`sources` の中の実行前のエラー。

use std::fs;
use std::num::NonZeroUsize;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use ptest_core::coverage::Target;
use ptest_core::instrument::RECORD_CLASS;
use ptest_core::plan_run;
use ptest_core::problem::{Problem, ProblemKind};

fn write(root: &Path, relative: &str, text: impl AsRef<[u8]>) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("親がある")).expect("ディレクトリを作れる");
    fs::write(path, text).expect("ファイルを書ける");
}

/// ptest の拡張が読み込まれている php のふりをするコマンド(拡張の確認の問い合わせにだけ答える)。
fn php_with_ptest() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/php/with_ptest")
        .to_string_lossy()
        .into_owned()
}

/// `ptest.toml` を、設定の `php` を [`php_with_ptest`] にして、`extra` を足して書く。
fn config(root: &Path, extra: &str) {
    write(
        root,
        "ptest.toml",
        format!("php = \"{}\"\n{extra}", php_with_ptest()),
    );
}

/// テストが1件あるプロジェクト。
fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    write(
        dir.path(),
        "tests/a.php",
        "<?php\nuse Ptest\\Test;\n#[Test] function a(): void {}\n",
    );
    config(dir.path(), "");
    dir
}

fn cpus() -> NonZeroUsize {
    NonZeroUsize::MIN
}

fn targets(root: &Path) -> Vec<Target> {
    match plan_run(root, cpus(), &[], None, true) {
        Ok(plan) => plan.coverage.expect("--coverage の計画がある").targets,
        Err(problems) => panic!("実行前のエラーは無い: {problems:?}"),
    }
}

fn target_paths(root: &Path) -> Vec<String> {
    targets(root)
        .iter()
        .map(|t| t.path.to_string_lossy().into_owned())
        .collect()
}

fn problems(root: &Path) -> Vec<Problem> {
    match plan_run(root, cpus(), &[], None, true) {
        Ok(_) => panic!("実行前のエラーになる"),
        Err(problems) => problems,
    }
}

const FUNCTION: &str = "<?php\nfunction f(): int {\n    return 1;\n}\n";

#[test]
fn missing_sources_directory_is_a_config_error_only_with_coverage() {
    let dir = project();

    let without = plan_run(dir.path(), cpus(), &[], None, false);
    let with = problems(dir.path());

    assert!(without.is_ok(), "{:?}", without.err());
    assert!(without.unwrap().coverage.is_none());
    assert_eq!(with.len(), 1, "{with:?}");
    assert_eq!(with[0].kind, ProblemKind::Config);
    assert!(with[0].message.contains("src"), "{}", with[0].message);
}

#[test]
fn files_of_the_sources_are_instrumented_with_the_lines_and_keys_that_do_not_overlap() {
    let dir = project();
    write(dir.path(), "src/a.php", FUNCTION);
    write(dir.path(), "src/deep/b.php", FUNCTION);

    let targets = targets(dir.path());

    let paths: Vec<_> = targets.iter().map(|t| t.path.clone()).collect();
    assert_eq!(
        paths,
        vec![PathBuf::from("src/a.php"), PathBuf::from("src/deep/b.php")]
    );
    for target in &targets {
        assert_eq!(target.lines, vec![3]);
        assert!(
            String::from_utf8_lossy(&target.code).contains(RECORD_CLASS),
            "{}",
            String::from_utf8_lossy(&target.code)
        );
        assert_eq!(
            target.real,
            fs::canonicalize(dir.path().join(&target.path)).unwrap()
        );
    }
    let first = targets[0].keys;
    let second = targets[1].keys;
    assert!(
        first.base() + first.lines() <= second.base(),
        "{first:?} {second:?}"
    );
}

#[test]
fn length_and_hash_of_a_target_are_those_of_the_content_that_was_instrumented() {
    let dir = project();
    write(dir.path(), "src/a.php", FUNCTION);

    let targets = targets(dir.path());

    assert_eq!(targets[0].original.length, FUNCTION.len() as u64);
    assert_eq!(
        targets[0].original.hash,
        ptest_core::xxh64::xxh64(FUNCTION.as_bytes())
    );
}

#[test]
fn extension_that_php_cannot_use_is_reported_with_the_syntax_errors_of_the_sources_and_only_with_coverage()
 {
    let dir = project();
    let php = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/php/without_ptest");
    write(
        dir.path(),
        "ptest.toml",
        format!("php = \"{}\"\n", php.display()),
    );
    write(dir.path(), "src/broken.php", "<?php\n$a = ;\n");

    let without = plan_run(dir.path(), cpus(), &[], None, false);
    let found = problems(dir.path());

    assert!(without.is_ok(), "{:?}", without.err());
    let kinds: Vec<ProblemKind> = found.iter().map(|p| p.kind).collect();
    assert_eq!(
        kinds,
        vec![ProblemKind::Extension, ProblemKind::Syntax],
        "{found:?}"
    );
}

#[test]
fn test_files_the_bootstrap_vendor_and_the_ptest_directory_in_the_sources_are_not_instrumented() {
    let dir = project();
    config(dir.path(), "sources = [\".\"]\nbootstrap = \"boot.php\"\n");
    write(dir.path(), "boot.php", FUNCTION);
    write(dir.path(), "lib.php", FUNCTION);
    // テストのディレクトリと sources で同じ関数を宣言すると名前の重複になるので、名前空間を分ける
    write(
        dir.path(),
        "tests/helper.php",
        format!(
            "<?php\nnamespace Helper;\n{}",
            FUNCTION.trim_start_matches("<?php\n")
        ),
    );
    write(dir.path(), "vendor/pkg/v.php", FUNCTION);
    write(dir.path(), ".ptest/lib/x/ptest.php", FUNCTION);

    assert_eq!(
        target_paths(dir.path()),
        vec!["lib.php", "tests/helper.php"]
    );
}

#[test]
fn file_without_an_open_tag_is_not_a_target_and_not_an_error() {
    let dir = project();
    write(dir.path(), "src/template.php", "<p>only html</p>\n");
    write(dir.path(), "src/empty.php", "");
    write(dir.path(), "src/a.php", FUNCTION);

    assert_eq!(target_paths(dir.path()), vec!["src/a.php"]);
}

#[test]
fn file_with_a_short_open_tag_is_not_a_target_and_not_an_error() {
    let dir = project();
    write(
        dir.path(),
        "src/legacy.php",
        "<? echo 1; ?>\n<?php\nfunction f(): void {}\n",
    );
    // 短い開始タグの中にコードの続きがあり、`<?` を文字として読むと解析できない
    write(
        dir.path(),
        "src/template.php",
        "<?php if ($x) { ?>\n<p>a</p>\n<? } ?>\n",
    );
    write(dir.path(), "src/a.php", FUNCTION);

    let plan = match plan_run(dir.path(), cpus(), &[], None, true) {
        Ok(plan) => plan.coverage.expect("--coverage の計画がある"),
        Err(problems) => panic!("実行前のエラーは無い: {problems:?}"),
    };

    let paths: Vec<_> = plan.targets.iter().map(|t| t.path.clone()).collect();
    assert_eq!(paths, vec![PathBuf::from("src/a.php")]);
    assert_eq!(
        plan.short_tag_files,
        vec![
            PathBuf::from("src/legacy.php"),
            PathBuf::from("src/template.php")
        ]
    );
}

#[test]
fn file_whose_content_is_not_utf8_is_instrumented() {
    let dir = project();
    write(
        dir.path(),
        "src/latin1.php",
        b"<?php\n// caf\xE9\nfunction f(): string {\n    return '\xE8';\n}\n",
    );

    let targets = targets(dir.path());

    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].lines, vec![4]);
}

#[test]
fn import_that_collides_with_a_declaration_is_not_checked() {
    let dir = project();
    write(
        dir.path(),
        "src/collide.php",
        "<?php\nnamespace N;\nuse Other\\X;\nclass X {}\n",
    );

    assert_eq!(target_paths(dir.path()), vec!["src/collide.php"]);
}

/// `sources` に `relative` を置いたときの、実行前のエラー1件の種類と場所。
fn single_problem(relative: &str, content: &[u8]) -> (ProblemKind, Option<(PathBuf, u32)>, String) {
    let dir = project();
    write(dir.path(), relative, content);
    let found = problems(dir.path());
    assert_eq!(found.len(), 1, "{found:?}");
    let problem = &found[0];
    (
        problem.kind,
        problem.locations.first().map(|l| (l.file.clone(), l.line)),
        problem.message.clone(),
    )
}

#[test]
fn file_in_the_sources_that_cannot_be_parsed_is_a_syntax_error_at_its_place() {
    let deep = format!(
        "<?php\nfunction f() {{\n$a = {}1{};\n}}\n",
        "(".repeat(5000),
        ")".repeat(5000)
    );
    let cases: [(&str, &[u8], u32); 2] = [
        ("src/broken.php", b"<?php\nfunction f() {\n  $a = ;\n}\n", 3),
        ("src/deep.php", deep.as_bytes(), 3),
    ];
    for (relative, content, line) in cases {
        let (kind, location, message) = single_problem(relative, content);

        assert_eq!(kind, ProblemKind::Syntax, "{relative}: {message}");
        assert_eq!(location, Some((PathBuf::from(relative), line)), "{message}");
    }
}

#[test]
fn file_in_the_sources_whose_path_is_not_utf8_is_a_syntax_error() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let dir = project();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(
        dir.path()
            .join("src")
            .join(OsStr::from_bytes(b"caf\xE9.php")),
        FUNCTION,
    )
    .unwrap();

    let found = problems(dir.path());

    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, ProblemKind::Syntax);
    assert!(found[0].message.contains("UTF-8"), "{}", found[0].message);
}

#[test]
fn file_in_the_sources_that_cannot_be_read_is_a_syntax_error() {
    let dir = project();
    fs::create_dir(dir.path().join("src")).unwrap();
    std::os::unix::fs::symlink(
        dir.path().join("missing.php"),
        dir.path().join("src/dangling.php"),
    )
    .unwrap();

    let found = problems(dir.path());

    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, ProblemKind::Syntax);
    assert_eq!(
        found[0].locations[0].file,
        PathBuf::from("src/dangling.php")
    );
}

/// 読めないディレクトリを読めるように戻す(一時ディレクトリを消せるように)。
struct Readable(PathBuf);

impl Drop for Readable {
    fn drop(&mut self) {
        let _ignored = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn directory_in_the_sources_that_cannot_be_read_is_a_syntax_error() {
    let dir = project();
    write(dir.path(), "src/locked/a.php", FUNCTION);
    let locked = dir.path().join("src/locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = Readable(locked.clone());
    // root はパーミッションに関係なく読めるので、この検査は成り立たない
    if fs::read_dir(&locked).is_ok() {
        return;
    }

    let found = problems(dir.path());

    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, ProblemKind::Syntax);
    assert!(
        found[0].message.contains("src/locked"),
        "{}",
        found[0].message
    );
}

#[test]
fn directory_excluded_by_its_real_path_is_not_read_through_a_linked_source_directory() {
    let dir = project();
    write(dir.path(), "src/a.php", FUNCTION);
    write(dir.path(), "src/locked/b.php", FUNCTION);
    std::os::unix::fs::symlink("src", dir.path().join("alias")).unwrap();
    let locked = dir.path().join("src/locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = Readable(locked.clone());
    // root はパーミッションに関係なく読めるので、この検査は成り立たない
    if fs::read_dir(&locked).is_ok() {
        return;
    }

    for pattern in ["src/locked", "src/lock*/**", "alias/locked"] {
        config(
            dir.path(),
            &format!("sources = [\"alias\"]\nsources_exclude = [\"{pattern}\"]\n"),
        );

        assert_eq!(target_paths(dir.path()), ["alias/a.php"], "{pattern}");
    }
}

#[test]
fn unreadable_entry_excluded_by_its_real_path_is_left_out_of_a_linked_source_directory() {
    let dir = project();
    write(dir.path(), "src/a.php", FUNCTION);
    let link = |target: &str, path: &str| {
        std::os::unix::fs::symlink(target, dir.path().join(path)).unwrap();
    };
    link("src", "alias");
    link("nowhere", "src/bad.php");
    link("bad_loop.php", "src/bad_loop.php");
    let made = std::process::Command::new("mkfifo")
        .arg(dir.path().join("src/bad_fifo.php"))
        .status()
        .unwrap();
    assert!(made.success());

    for patterns in [
        r#""src/b*.php""#,
        r#""src/bad.php", "src/bad_loop.php", "src/bad_fifo.php""#,
        r#""alias/bad.php", "alias/bad_loop.php", "alias/bad_fifo.php""#,
    ] {
        config(
            dir.path(),
            &format!("sources = [\"alias\"]\nsources_exclude = [{patterns}]\n"),
        );

        assert_eq!(target_paths(dir.path()), ["alias/a.php"], "{patterns}");
    }
}

#[test]
fn syntax_errors_of_the_sources_are_reported_with_the_other_errors_of_the_tests() {
    let dir = project();
    write(dir.path(), "src/broken.php", "<?php\n$a = ;\n");
    write(dir.path(), "tests/broken.php", "<?php\n$a = ;\n");

    let found = problems(dir.path());

    let files: Vec<_> = found.iter().map(|p| p.locations[0].file.clone()).collect();
    assert_eq!(
        files,
        vec![
            PathBuf::from("src/broken.php"),
            PathBuf::from("tests/broken.php")
        ]
    );
}

/// `src/` の下に、行数と書き方の違うソースを `count` 個書く。`broken` なら、解析できないファイルと、読めない
/// ファイルと、開始タグの無いファイルを混ぜる。
fn many_sources(root: &Path, count: usize, broken: bool) {
    for i in 0..count {
        let statements: String = (0..i % 37).map(|n| format!("    $x{n} = {n};\n")).collect();
        let text = match i % 50 {
            7 if broken => "<?php\nfunction f( {\n".to_owned(),
            13 => "テンプレートだけ\n".to_owned(),
            _ => format!(
                "<?php\nnamespace N{i};\n\nfunction f(): int\n{{\n{statements}    return {i};\n}}\n\nfinal class C\n{{\n    public function m(): int\n    {{\n        return \\array_sum([{i}, 1]);\n    }}\n}}\n"
            ),
        };
        write(root, &format!("src/d{}/f{i}.php", i % 9), text);
    }
}

#[test]
fn instrumenting_on_several_threads_gives_the_same_plan_and_problems_as_on_one() {
    for broken in [false, true] {
        let dir = project();
        many_sources(dir.path(), 400, broken);
        let _unlock = broken.then(|| {
            let locked = dir.path().join("src/d1/f100.php");
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
            Readable(locked)
        });
        // 計装のスレッドの数は、CPU のコアの数(`plan_run` の `cpu_count`)で決まる
        let plans: Vec<_> = [NonZeroUsize::MIN, NonZeroUsize::new(8).expect("0 でない")]
            .into_iter()
            .map(|threads| {
                plan_run(dir.path(), threads, &[], None, true)
                    .map(|plan| plan.coverage.expect("--coverage の計画がある").targets)
            })
            .collect();

        match (&plans[0], &plans[1]) {
            (Ok(one), Ok(several)) => {
                assert!(!broken);
                assert_eq!(one.len(), 392);
                assert!(one == several, "計装の結果が違う");
            }
            (Err(one), Err(several)) => {
                assert!(broken);
                assert_eq!(one.len(), 9, "{one:?}");
                assert_eq!(one, several);
            }
            _ => panic!("1つと複数のスレッドで、計画の成否が違う"),
        }
    }
}

#[test]
fn file_both_in_the_tests_and_the_sources_with_a_syntax_error_is_reported_once() {
    let dir = project();
    config(dir.path(), "sources = [\"tests\"]\n");
    write(dir.path(), "tests/broken.php", "<?php\n$a = ;\n");

    let found = problems(dir.path());

    assert_eq!(found.len(), 1, "{found:?}");
}
