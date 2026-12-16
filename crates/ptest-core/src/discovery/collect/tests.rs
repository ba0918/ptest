use super::*;
use crate::php_version::SyntaxVersion;

fn facts(source: &str) -> Facts {
    collect(source, SyntaxVersion::Php85).unwrap()
}

fn test_ids(source: &str) -> Vec<String> {
    tests_in(&facts(source)).into_iter().map(|t| t.id).collect()
}

#[test]
fn function_with_imported_test_attribute_is_a_test() {
    let ids = test_ids(
        "<?php\nuse Ptest\\Test;\n#[Test]\nfunction adds(): void {}\nfunction helper(): void {}\n",
    );

    assert_eq!(ids, vec!["adds"]);
}

#[test]
fn test_attribute_is_recognized_through_alias_group_and_fully_qualified_names() {
    let ids = test_ids(
        "<?php
namespace Tests;
use Ptest\\Test as T;
use Ptest\\{Skip, Test as Grouped};
use Ptest as P;
#[T] function by_alias(): void {}
#[Grouped] function by_group(): void {}
#[\\Ptest\\Test] function by_fully_qualified(): void {}
#[P\\Test] function by_qualified(): void {}
#[\\ptest\\TEST] function by_other_case(): void {}
",
    );

    assert_eq!(
        ids,
        vec![
            "Tests\\by_alias",
            "Tests\\by_group",
            "Tests\\by_fully_qualified",
            "Tests\\by_qualified",
            "Tests\\by_other_case",
        ]
    );
}

#[test]
fn test_attribute_of_another_namespace_is_not_recognized() {
    let ids = test_ids(
        "<?php
namespace Tests;
use Other\\Test;
#[Test] function imported_from_other(): void {}
#[\\Test] function global_test(): void {}
",
    );

    assert!(ids.is_empty(), "{ids:?}");
}

#[test]
fn unqualified_test_resolves_relative_to_the_namespace() {
    let ids = test_ids(
        "<?php
namespace Ptest;
#[Test] function inside_ptest_namespace(): void {}
",
    );

    assert_eq!(ids, vec!["Ptest\\inside_ptest_namespace"]);
}

#[test]
fn display_name_is_the_function_name_or_the_given_string() {
    let tests = tests_in(&facts(
        "<?php
namespace Tests;
use Ptest\\Test;
#[Test] function plain(): void {}
#[Test('合計は0になる')] function named(): void {}
",
    ));

    let names: Vec<_> = tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["plain", "合計は0になる"]);
}

#[test]
fn namespace_is_part_of_the_id() {
    let with = test_ids(
        "<?php\nnamespace Tests\\Cart;\nuse Ptest\\Test;\n#[Test] function t(): void {}\n",
    );
    let without = test_ids("<?php\nuse Ptest\\Test;\n#[Test] function t(): void {}\n");

    assert_eq!(with, vec!["Tests\\Cart\\t"]);
    assert_eq!(without, vec!["t"]);
}

#[test]
fn several_namespaces_in_one_file_each_name_their_tests() {
    let ids = test_ids(
        "<?php
namespace First;
use Ptest\\Test;
#[Test] function a(): void {}
namespace Second;
use Ptest\\Test;
#[Test] function b(): void {}
#[Test] function c(): void {}
",
    );
    let braced = test_ids(
        "<?php
namespace First {
    use Ptest\\Test;
    #[Test] function a(): void {}
}
namespace {
    #[Test] function not_imported_here(): void {}
    #[\\Ptest\\Test] function b(): void {}
}
",
    );

    assert_eq!(ids, vec!["First\\a", "Second\\b", "Second\\c"]);
    assert_eq!(braced, vec!["First\\a", "b"]);
}

#[test]
fn line_is_that_of_the_function_keyword() {
    let tests = tests_in(&facts(
        "<?php
use Ptest\\Test;

#[Test(
    'name with function in it'
)]
/* function */
function
    spread_over_lines(): void {}
",
    ));

    assert_eq!(tests[0].line, 8);
}

fn only_test(source: &str) -> TestInfo {
    let mut tests = tests_in(&facts(source));
    assert_eq!(tests.len(), 1, "{tests:?}");
    tests.remove(0)
}

#[test]
fn before_each_functions_of_the_file_apply_in_written_order() {
    let tests = tests_in(&facts(
        "<?php
namespace Tests;
use Ptest\\{BeforeEach, Test};
#[BeforeEach] function second_written_first(): void {}
#[Test] function t(): void {}
#[BeforeEach] function written_later(): void {}
",
    ));

    assert_eq!(
        tests[0].before_each,
        vec!["Tests\\second_written_first", "Tests\\written_later"]
    );
}

#[test]
fn case_ids_use_string_keys_and_positions_for_integer_or_missing_keys() {
    let test = only_test(
        "<?php
use Ptest\\{Cases, Test};
#[Test]
#[Cases([[1], 'bulk' => [2], 7 => [3], '9' => [4], [5]])]
function t(int $n): void {}
",
    );

    assert_eq!(
        test.cases,
        Some(vec![
            "0".to_owned(),
            "bulk".to_owned(),
            "2".to_owned(),
            "3".to_owned(),
            "4".to_owned(),
        ])
    );
}

#[test]
fn cases_from_gives_the_function_name_as_written() {
    let test = only_test(
        "<?php
use Ptest\\{CasesFrom, Test};
#[Test]
#[CasesFrom('price_cases')]
function t(int $n): void {}
",
    );

    assert_eq!(test.cases_from, Some("price_cases".to_owned()));
    assert_eq!(test.cases, None);
}

#[test]
fn skip_reason_isolated_and_throws_are_read() {
    let test = only_test(
        "<?php
namespace Tests;
use Ptest\\{Isolated, Skip, Test, Throws};
use Domain\\Errors;
#[Test, Skip('外部 API が未実装'), Isolated, Throws(Errors\\Invalid::class)]
function t(): void {}
",
    );

    assert_eq!(test.skip_reason, Some("外部 API が未実装".to_owned()));
    assert_eq!(test.isolated, Some(5));
    assert_eq!(test.throws, Some("Domain\\Errors\\Invalid".to_owned()));
}

#[test]
fn test_without_extra_attributes_has_none_of_them() {
    let test = only_test("<?php\nuse Ptest\\Test;\n#[Test] function t(): void {}\n");

    assert_eq!(test.skip_reason, None);
    assert_eq!(test.isolated, None);
    assert_eq!(test.throws, None);
    assert_eq!(test.cases, None);
    assert_eq!(test.cases_from, None);
    assert!(test.before_each.is_empty());
}

#[test]
fn declarations_are_collected_with_their_placement() {
    let facts = facts(
        "<?php
namespace App;
function top(): void {}
if (true) {
    function in_block(): void {}
}
function outer(): void {
    function in_body(): void {}
}
class C {}
interface I {}
trait T {}
enum E {}
",
    );

    let functions: Vec<_> = facts
        .functions
        .iter()
        .map(|f| (f.qualified_name.as_str(), f.placement))
        .collect();
    assert_eq!(
        functions,
        vec![
            ("App\\top", Placement::TopLevel),
            ("App\\in_block", Placement::InBlock),
            ("App\\outer", Placement::TopLevel),
            ("App\\in_body", Placement::InFunctionBody),
        ]
    );
    let class_likes: Vec<_> = facts
        .class_likes
        .iter()
        .map(|c| (c.kind, c.qualified_name.as_str(), c.line))
        .collect();
    assert_eq!(
        class_likes,
        vec![
            (ClassLikeKind::Class, "App\\C", 10),
            (ClassLikeKind::Interface, "App\\I", 11),
            (ClassLikeKind::Trait, "App\\T", 12),
            (ClassLikeKind::Enum, "App\\E", 13),
        ]
    );
}

#[test]
fn attributes_record_what_they_are_attached_to() {
    let facts = facts(
        "<?php
use Ptest\\{Test, Skip};
#[Test, Test] function twice(): void {}
class C {
    #[Test] public function method(): void {}
}
$f = #[Test] function (): void {};
$g = #[Test] fn () => 1;
#[Skip('x')] class D {}
function with_param(#[Test] int $a): void {}
",
    );

    let targets: Vec<_> = facts
        .attributes
        .iter()
        .map(|a| (a.kind, a.target, a.line))
        .collect();
    assert_eq!(
        targets,
        vec![
            (AttrKind::Test, Target::Function(0), 3),
            (AttrKind::Test, Target::Function(0), 3),
            (AttrKind::Test, Target::Method, 5),
            (AttrKind::Test, Target::Closure, 7),
            (AttrKind::Test, Target::Closure, 8),
            (AttrKind::Skip, Target::Other("class"), 9),
            (AttrKind::Test, Target::Other("parameter"), 10),
        ]
    );
}

#[test]
fn parameter_counts_of_functions_are_recorded() {
    let facts = facts(
        "<?php
function none(): void {}
function two_required(int $a, int $b): void {}
function one_optional(int $a, int $b = 1): void {}
function variadic(int $a, int ...$rest): void {}
",
    );

    let counts: Vec<_> = facts
        .functions
        .iter()
        .map(|f| (f.params, f.required_params, f.variadic))
        .collect();
    assert_eq!(
        counts,
        vec![(0, 0, false), (2, 2, false), (2, 1, false), (2, 1, true)]
    );
}

#[test]
fn source_that_cannot_be_parsed_gives_the_line_of_the_error() {
    let error = collect(
        "<?php\nfunction ok(): void {}\nfunction broken( {\n",
        SyntaxVersion::Php85,
    )
    .unwrap_err();

    assert_eq!(error.line, 3);
}

/// PHP 8.5 の `php -l` が拒否する組み合わせと、PHP が報告する行。
#[test]
fn declaration_whose_name_is_taken_by_an_import_is_a_syntax_error_at_the_later_line() {
    for (source, line) in [
        ("namespace N;\nuse Ptest\\Test;\nclass Test {}\n", 3),
        ("namespace N;\nclass Test {}\nuse Ptest\\Test;\n", 3),
        ("namespace N;\nuse Ptest\\Test;\nclass TEST {}\n", 3),
        (
            "namespace C;\nuse Other\\Thing as Thing;\nclass Thing {}\n",
            3,
        ),
        ("namespace N;\nuse A\\B as Test;\nclass Test {}\n", 3),
        ("namespace N;\nuse N\\Other as Test;\nclass Test {}\n", 3),
        (
            "namespace N;\nuse P\\{\n  A,\n  Test\n};\nclass Test {}\n",
            6,
        ),
        (
            "namespace N;\nclass Test {}\nuse P\\{\n  A,\n  Test\n};\n",
            3,
        ),
        ("namespace N;\nuse Ptest;\nclass Ptest {}\n", 3),
        ("namespace N;\nuse Test;\nclass Test {}\n", 3),
        ("namespace N;\nuse P\\X;\ninterface X {}\n", 3),
        ("namespace N;\nuse P\\X;\ntrait X {}\n", 3),
        ("namespace N;\nuse P\\X;\nenum X {}\n", 3),
        ("use Ptest\\Test;\nclass Test {}\n", 2),
        ("use Foo as Bar;\nclass Bar {}\n", 2),
        ("namespace N;\nuse P\\X;\nif (true) { class X {} }\n", 3),
        ("namespace N;\nif (true) { class X {} }\nuse P\\X;\n", 3),
        ("namespace N;\nuse P\\X;\nfunction f() { class X {} }\n", 3),
        ("namespace A { use P\\X; class X {} }\n", 1),
        (
            "namespace N;\nuse function Other\\a;\nfunction a(): void {}\n",
            3,
        ),
        (
            "namespace N;\nfunction a(): void {}\nuse function Other\\a;\n",
            3,
        ),
        (
            "namespace N;\nuse function Other\\a;\nfunction A(): void {}\n",
            3,
        ),
        (
            "namespace N;\nuse function O\\b as a;\nfunction a(): void {}\n",
            3,
        ),
        (
            "namespace N;\nuse P\\{function a, const C};\nfunction a(): void {}\n",
            3,
        ),
        (
            "namespace N;\nuse function P\\a;\nif (true) { function a() {} }\n",
            3,
        ),
        (
            "namespace N;\nfunction g() { function a() {} }\nuse function P\\a;\n",
            3,
        ),
        (
            "namespace N;\nuse function P\\a;\nclass C { function m() { function a() {} } }\n",
            3,
        ),
        (
            "namespace N;\nuse function P\\a;\n#[Attr]\nfunction\na() {}\n",
            4,
        ),
        (
            "namespace N;\nuse P\\Test;\n#[Attr]\nfinal\nclass\nTest {}\n",
            5,
        ),
        ("namespace N;\nuse P\\X;\n#[Attr]\nenum\nX {}\n", 4),
        ("use function P\\a;\nfunction a() {}\n", 2),
        ("namespace N;\nuse const O\\X;\nconst X = 1;\n", 3),
        ("namespace N;\nuse O\\{const X};\nconst X = 1;\n", 3),
        ("namespace N;\nuse const O\\X;\nconst A = 1,\n  X = 2;\n", 3),
        ("use const Y as X;\nconst X = 1;\n", 2),
        ("namespace N;\nuse const n\\X;\nconst X = 1;\n", 3),
        ("const X = 1;\nuse const O\\X;\n", 2),
        ("const X = 1;\nuse const O\\Y as X;\n", 2),
        ("namespace n;\nconst X = 1;\nuse const O\\X;\n", 3),
        ("namespace n\\sub;\nconst X = 1;\nuse const O\\X;\n", 3),
        ("namespace { const X = 1; use const O\\X; }\n", 1),
        ("namespace N;\nuse P\\X;\nclass X {}\nclass X {}\n", 3),
    ] {
        let error = collect(&format!("<?php\n{source}"), SyntaxVersion::Php85).expect_err(source);

        assert_eq!(error.line, line + 1, "{source}");
    }
}

/// PHP 8.5 の `php -l` が受け付ける組み合わせ。
#[test]
fn declaration_and_import_that_php_accepts_are_not_an_error() {
    for source in [
        "namespace N;\nuse N\\Test;\nclass Test {}\n",
        "namespace N;\nclass Test {}\nuse N\\Test;\n",
        "namespace N;\nuse n\\TEST;\nclass Test {}\n",
        "namespace N;\nuse N\\Test as Test;\nclass Test {}\n",
        "namespace N;\nuse \\N\\Test;\nclass Test {}\n",
        "use Test;\nclass Test {}\n",
        "namespace N;\nuse function P\\x;\nclass X {}\n",
        "namespace N;\nuse P\\a;\nfunction a(): void {}\n",
        "namespace N;\nuse const P\\a;\nfunction a(): void {}\n",
        "namespace N;\nuse function N\\a;\nfunction a(): void {}\n",
        "namespace N;\nconst X = 1;\nuse const O\\X;\n",
        "namespace N;\nuse const O\\X;\nconst x = 1;\n",
        "namespace N;\nuse const O\\x;\nconst X = 1;\n",
        "namespace N;\nuse const N\\X;\nconst X = 1;\n",
        "namespace N;\nuse const N\\x;\nconst X = 1;\n",
        "namespace N;\nuse function n\\A;\nfunction a() {}\n",
        "namespace Ab;\nconst X = 1;\nuse const O\\X;\n",
        "namespace n\\Sub;\nconst X = 1;\nuse const O\\X;\n",
        "namespace n;\nconst x = 1;\nuse const O\\X;\n",
        "namespace n;\nconst X = 1;\nuse const N\\X;\n",
        "namespace n;\nconst X = 1;\nuse const n\\x as X;\n",
        "const X = 1;\nuse const O\\x;\n",
        "namespace N;\nuse const O\\X;\ndefine('N\\X', 1);\n",
        "namespace N;\nuse O\\X;\nconst X = 1;\n",
        "namespace N;\nuse function O\\X;\nconst X = 1;\n",
        "namespace A;\nuse P\\X;\nnamespace B;\nclass X {}\n",
        "namespace A { use P\\X; }\nnamespace A { class X {} }\n",
        "namespace A;\nuse P\\X;\nnamespace A;\nclass X {}\n",
        "namespace N;\nuse P\\X;\n$a = new class {};\n",
    ] {
        let result = collect(&format!("<?php\n{source}"), SyntaxVersion::Php85);

        assert!(result.is_ok(), "{source}: {result:?}");
    }
}

#[test]
fn string_values_that_decode_to_valid_utf8_are_read_whatever_their_escapes() {
    let tests = tests_in(&facts(
        "<?php
use Ptest\\{Cases, Test};
#[Test(\"caf\\xC3\\xA9\")] function a(): void {}
#[Test(\"caf\\u{e9}\")] function b(): void {}
#[Test, Cases([[\"\\xE9\"]])] function d(string $s): void {}
",
    ));

    let names: Vec<_> = tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["café", "café", "d"]);
}

#[test]
fn syntax_of_a_newer_version_is_an_error_under_an_older_syntax_version() {
    let source = "<?php\n$f = strlen(?);\n";

    assert!(collect(source, SyntaxVersion::Php85).is_err());
    assert!(collect(source, SyntaxVersion::Php86).is_ok());
}

#[test]
fn short_open_tag_outside_php_code_is_a_syntax_error_at_its_line() {
    for (source, line) in [
        ("<?\nuse Ptest\\Test;\n#[Test] function t(): void {}\n", 1),
        ("<?xml version=\"1.0\"?>\n<?php\nfunction f(): void {}\n", 1),
        ("<?phpx\nfunction f(): void {}\n", 1),
        ("<?php ?>\nhtml <?\nfunction f(): void {}\n", 2),
        // 行コメントの中の ?> で PHP のコードが終わる
        ("<?php\n// end ?> text\nmore <? function f(): void {}\n", 3),
    ] {
        let error = collect(source, SyntaxVersion::Php85).unwrap_err();

        assert_eq!(error.line, line, "{source}");
    }
}

#[test]
fn file_without_any_open_tag_is_a_syntax_error_at_its_first_line() {
    for source in [
        "use Ptest\\Test;\n#[Test] function t(): void {}\n",
        "#[\\Ptest\\Test] function t(): void {}\n",
        "just text\n",
        "",
    ] {
        let error = collect(source, SyntaxVersion::Php85).unwrap_err();

        assert_eq!(error.line, 1, "{source}");
    }
}

#[test]
fn open_tags_php_reads_as_code_regardless_of_settings_and_text_in_code_are_not_short_tags() {
    for source in [
        "<?php\n$a = '<? x';\n// <? x\n/* <? */\n$b = <<<X\n<? x\nX;\n",
        "<?= 1 ?>\n<?PHP\nfunction f(): void {}\n",
        "<?Php\tfunction f(): void {}\n",
        "<?php",
        "<?php\n__halt_compiler(); <? data\n",
    ] {
        assert!(
            collect(source, SyntaxVersion::Php85).is_ok(),
            "{source}: {:?}",
            collect(source, SyntaxVersion::Php85)
        );
    }
}
