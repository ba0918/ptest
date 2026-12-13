use super::*;

/// `use` の無いファイル1つの実行前のエラー。
fn unimported_problems(source: &str) -> Vec<Problem> {
    Project::new()
        .file("tests/t.php", &format!("<?php\n{source}"))
        .problems()
}

#[test]
fn ptest_attribute_name_that_does_not_resolve_to_ptest_is_an_attribute_error_at_the_attribute() {
    for source in [
        "namespace Tests\\X;\n#[Test] function t(): void {}\n",
        "#[Test] function t(): void {}\n",
        "namespace N;\n#[test] function t(): void {}\n",
        "namespace N;\n#[Foo\\Test] function t(): void {}\n",
        "namespace N;\nuse Other\\Test;\nnamespace M;\n#[Test] function t(): void {}\n",
        "namespace N;\nclass C {\n#[Test] public function m(): void {}\n}\n",
    ] {
        let problems = unimported_problems(source);

        assert_eq!(
            kinds(&problems),
            vec![ProblemKind::Attribute],
            "{source}: {problems:?}"
        );
        let line = 2 + source.lines().position(|l| l.contains("#[")).unwrap() as u32;
        assert_eq!(
            problems[0].locations,
            vec![at("tests/t.php", line)],
            "{source}"
        );
    }
}

#[test]
fn ptest_attribute_name_imported_with_use_or_written_in_full_is_not_an_error() {
    for source in [
        "namespace N;\nuse Other\\Lib\\Test;\n#[Test] function t(): void {}\n",
        "namespace N;\nuse Other\\Thing as Test;\n#[Test] function t(): void {}\n",
        "namespace N;\nuse Other\\Foo;\n#[Foo\\Test] function t(): void {}\n",
        "namespace N;\nuse Other\\FOO;\n#[foo\\test] function t(): void {}\n",
        "namespace N;\n#[\\Other\\Skip('x')] function t(): void {}\n",
        "namespace N;\n#[namespace\\Skip('x')] function t(): void {}\n",
        "namespace N;\n#[\\Ptest\\Test] function t(): void {}\n",
    ] {
        let project = Project::new().file("tests/t.php", &format!("<?php\n{source}"));

        assert!(
            project.check(&[], None).is_ok(),
            "{source}: {:?}",
            project.check(&[], None)
        );
    }
}

#[test]
fn attribute_in_the_ptest_namespace_that_is_not_a_ptest_attribute_is_an_attribute_error() {
    for source in [
        "use Ptest\\Tset;\n#[Tset] function t(): void {}\n",
        "#[\\Ptest\\AfterEach] function t(): void {}\n",
        "#[Ptest\\Skipp('x')] function t(): void {}\n",
        "use Ptest\\Attributes\\Test;\n#[Test] function t(): void {}\n",
        "namespace N;\nuse PTEST\\Deep\\Inner as I;\n#[I] function t(): void {}\n",
        // テストのディレクトリで宣言していても、ptest の名前空間には置けない
        "namespace Ptest;\nclass Mine {}\n#[Mine] function t(): void {}\n",
    ] {
        let problems = unimported_problems(source);

        assert_eq!(
            kinds(&problems),
            vec![ProblemKind::Attribute],
            "{source}: {problems:?}"
        );
        let line = 2 + source.lines().position(|l| l.contains("#[")).unwrap() as u32;
        assert_eq!(
            problems[0].locations,
            vec![at("tests/t.php", line)],
            "{source}"
        );
    }
}

#[test]
fn attribute_in_the_ptest_namespace_is_an_error_even_while_a_file_cannot_be_parsed() {
    let project = Project::new()
        .file(
            "tests/a.php",
            "<?php\nuse Ptest\\Tset;\n#[Tset] function t(): void {}\n",
        )
        .file("tests/b.php", "<?php\n$x = ;\n");

    let mut found = kinds(&project.problems());
    found.sort();

    assert_eq!(found, vec![ProblemKind::Syntax, ProblemKind::Attribute]);
}

#[test]
fn ptest_attribute_name_of_a_class_declared_in_the_test_directories_is_not_an_error() {
    let project = Project::new()
        .file("tests/global.php", "<?php\n#[Test] function g(): void {}\n")
        .file(
            "tests/n.php",
            "<?php\nnamespace N;\n#[Foo\\Skip] function n(): void {}\n",
        )
        .file(
            "tests/same.php",
            "<?php\nnamespace S;\nclass Test {}\n#[Test] function s(): void {}\n",
        )
        .file("tests/support/a.php", "<?php\nclass TEST {}\n")
        .file(
            "tests/support/b.php",
            "<?php\nnamespace n\\foo;\nclass skip {}\n",
        );

    assert_eq!(project.check(&[], None), Ok(Vec::new()));
}

#[test]
fn ptest_attribute_name_is_not_judged_while_a_file_cannot_be_parsed() {
    let project = Project::new()
        .file(
            "tests/a.php",
            "<?php\nnamespace N;\n#[Test] function t(): void {}\n",
        )
        .file(
            "tests/b.php",
            "<?php\nnamespace N;\nclass Test {}\n$x = ;\n",
        );

    assert_eq!(kinds(&project.problems()), vec![ProblemKind::Syntax]);
}
