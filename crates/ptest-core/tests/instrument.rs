//! 計装: 通過記録を置く文と行、行数が変わらないこと、計装後も `php -l` を通ること、計装済みのコードを
//! 実行すると通った行だけが記録されること。

use std::fs;
use std::path::Path;
use std::process::Command;

use ptest_core::discovery::collect::SyntaxCause;
use ptest_core::instrument::{
    FileKeys, InstrumentError, Instrumented, KeySpace, RECORD_CLASS, RECORD_PROPERTY, instrument,
    line_count, with_instrumenter,
};
use ptest_core::php_version::{SyntaxVersion, syntax_version_of};

const PHP: &str = "php";

/// `source` だけのために、キーの範囲を予約する。
fn keys(source: &[u8]) -> FileKeys {
    KeySpace::new()
        .reserve(line_count(source))
        .expect("キーの範囲を予約できる")
}

fn instrumented(source: &[u8]) -> Instrumented {
    match instrument(source, SyntaxVersion::Php85, &keys(source)) {
        Ok(result) => result,
        Err(error) => panic!("計装できる: {error:?}"),
    }
}

fn newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b == b'\n').count()
}

/// 元の各行の中身が、計装後の同じ行に、同じ順で全て残っている(足したものが間に入るだけ)。
fn assert_lines_kept(original: &[u8], result: &[u8]) {
    assert_eq!(
        newlines(original),
        newlines(result),
        "改行の数が変わった:\n{}",
        String::from_utf8_lossy(result)
    );
    for (number, (before, after)) in original
        .split(|&b| b == b'\n')
        .zip(result.split(|&b| b == b'\n'))
        .enumerate()
    {
        let mut rest = after.iter();
        let kept = before.iter().all(|b| rest.any(|a| a == b));
        assert!(
            kept,
            "{} 行目の中身が変わった:\n元: {}\n後: {}",
            number + 1,
            String::from_utf8_lossy(before),
            String::from_utf8_lossy(after)
        );
    }
}

/// `php -l` を通るか。
fn lints(bytes: &[u8]) -> Result<(), String> {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let path = dir.path().join("input.php");
    fs::write(&path, bytes).expect("ファイルを書ける");
    let output = Command::new(PHP)
        .args([
            "-d",
            "display_errors=stdout",
            "-d",
            "error_reporting=-1",
            "-l",
        ])
        .arg(&path)
        .output()
        .expect("php を起動できる");
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    if output.status.success() && text.contains("No syntax errors detected") {
        Ok(())
    } else {
        Err(text)
    }
}

/// 計装して、記録の行が `lines` であること、行が保たれること、元と計装後の両方が `php -l` を通ることを
/// 確かめる。計装の結果を返す。
fn check(source: &str, lines: &[u32]) -> Instrumented {
    let result = instrumented(source.as_bytes());
    assert_eq!(
        result.lines,
        lines,
        "記録の行:\n{}",
        String::from_utf8_lossy(&result.source)
    );
    assert_lines_kept(source.as_bytes(), &result.source);
    lints(source.as_bytes()).expect("元のソースは php -l を通る");
    if let Err(text) = lints(&result.source) {
        panic!(
            "計装後が php -l を通らない:\n{text}\n{}",
            String::from_utf8_lossy(&result.source)
        );
    }
    result
}

/// 計装後のソースにある通過記録の数。
fn records(result: &Instrumented) -> usize {
    let text = String::from_utf8_lossy(&result.source);
    text.matches(&format!("\\{RECORD_CLASS}::${RECORD_PROPERTY}["))
        .count()
}

#[test]
fn statements_of_a_function_body_get_records_and_top_level_statements_do_not() {
    check(
        "<?php\n\
         $a = 1;\n\
         echo $a;\n\
         function f($x)\n\
         {\n\
             $y = $x + 1;\n\
             return $y;\n\
         }\n\
         f(1);\n",
        &[6, 7],
    );
}

#[test]
fn statements_of_methods_get_records_and_methods_without_a_body_do_not() {
    check(
        "<?php\n\
         interface I { public function m(): int; }\n\
         abstract class A implements I\n\
         {\n\
             abstract protected function n(): void;\n\
             public function m(): int\n\
             {\n\
                 return 1;\n\
             }\n\
             public static function s(): void { echo 1; }\n\
         }\n\
         trait T { public function t(): void { echo 2; } }\n",
        &[8, 10, 12],
    );
}

#[test]
fn closure_bodies_get_records_and_arrow_function_bodies_do_not() {
    check(
        "<?php\n\
         $f = function ($x) use (&$y) {\n\
             return $x;\n\
         };\n\
         $g = static fn ($x) => $x\n\
             + 1;\n\
         $h = fn () => function () {\n\
             return 2;\n\
         };\n",
        &[3, 8],
    );
}

#[test]
fn block_property_hooks_get_records_and_expression_hooks_do_not() {
    check(
        "<?php\n\
         class P\n\
         {\n\
             public string $name {\n\
                 get {\n\
                     return strtoupper($this->name);\n\
                 }\n\
                 set => trim($value);\n\
             }\n\
             public function __construct(\n\
                 public int $n { set { $this->n = $value * 2; } },\n\
             ) {}\n\
         }\n",
        &[6, 11],
    );
}

#[test]
fn brace_less_bodies_of_control_structures_are_wrapped_and_get_records() {
    let result = check(
        "<?php\n\
         function f($a)\n\
         {\n\
             if ($a)\n\
                 echo 1;\n\
             elseif ($a > 1)\n\
                 echo 2;\n\
             else\n\
                 echo 3;\n\
             for ($i = 0; $i < 3; $i++)\n\
                 echo $i;\n\
             foreach ([1] as $v)\n\
                 echo $v;\n\
             while ($a--)\n\
                 echo $a;\n\
             do\n\
                 echo $a;\n\
             while ($a++ < 1);\n\
             if ($a) if ($a > 1) echo 4; else\n\
                 echo 5;\n\
         }\n",
        &[4, 5, 7, 9, 10, 11, 12, 13, 14, 15, 16, 17, 19, 20],
    );
    assert_eq!(records(&result), 14);
}

#[test]
fn brace_less_body_on_the_same_line_as_its_statement_needs_no_record_of_its_own() {
    let result = check(
        "<?php\n\
         function f($a)\n\
         {\n\
             if ($a) return 1; else return 2;\n\
         }\n",
        &[4],
    );
    assert_eq!(records(&result), 1);
}

#[test]
fn alternative_syntax_bodies_get_records() {
    check(
        "<?php\n\
         function f($a)\n\
         {\n\
             if ($a):\n\
                 echo 1;\n\
             elseif ($a > 1):\n\
                 echo 2;\n\
             else:\n\
                 echo 3;\n\
             endif;\n\
             foreach ([1] as $v):\n\
                 echo $v;\n\
             endforeach;\n\
             for (;;):\n\
                 break;\n\
             endfor;\n\
             while ($a):\n\
                 $a--;\n\
             endwhile;\n\
             switch ($a):\n\
                 case 1:\n\
                     echo 1;\n\
             endswitch;\n\
         }\n",
        &[4, 5, 7, 9, 11, 12, 14, 15, 17, 18, 20, 22],
    );
}

#[test]
fn statements_of_switch_cases_get_records_and_the_case_labels_do_not() {
    check(
        "<?php\n\
         function f($a)\n\
         {\n\
             switch ($a) {\n\
                 case 1:\n\
                     echo 1;\n\
                     break;\n\
                 case 2:\n\
                 default:\n\
                     echo 2;\n\
             }\n\
         }\n",
        &[4, 6, 7, 10],
    );
}

#[test]
fn statements_of_try_catch_and_finally_get_records() {
    check(
        "<?php\n\
         function f()\n\
         {\n\
             try {\n\
                 g();\n\
             } catch (\\RuntimeException | \\LogicException $e) {\n\
                 h($e);\n\
             } catch (\\Throwable) {\n\
                 h(null);\n\
             } finally {\n\
                 i();\n\
             }\n\
         }\n",
        &[4, 5, 7, 9, 11],
    );
}

#[test]
fn match_arms_get_no_records() {
    check(
        "<?php\n\
         function f($a)\n\
         {\n\
             return match ($a) {\n\
                 1 => 'one',\n\
                 default => 'other',\n\
             };\n\
         }\n",
        &[4],
    );
}

#[test]
fn statement_over_several_lines_is_recorded_at_its_first_line() {
    check(
        "<?php\n\
         function f($a)\n\
         {\n\
             $b = g(\n\
                 $a,\n\
                 [\n\
                     1,\n\
                 ],\n\
             );\n\
             return $b\n\
                 + 1;\n\
         }\n",
        &[4, 10],
    );
}

#[test]
fn several_statements_on_one_line_give_one_line() {
    check(
        "<?php\n\
         function f($a)\n\
         {\n\
             $a++; $a++; return $a;\n\
         }\n",
        &[4],
    );
}

#[test]
fn statement_containing_a_heredoc_is_recorded_at_its_first_line_and_the_heredoc_is_kept() {
    check(
        "<?php\n\
         function f($a)\n\
         {\n\
             $b = <<<EOT\n\
               x {$a}\n\
               y\n\
               EOT;\n\
             if ($a) return <<<'EOT'\n\
               z\n\
               EOT; echo $b;\n\
             echo <<<EOT\n\
             EOT;\n\
         }\n",
        &[4, 8, 10, 11],
    );
}

#[test]
fn nested_functions_and_classes_get_records_but_their_declarations_do_not() {
    check(
        "<?php\n\
         function outer()\n\
         {\n\
             function inner()\n\
             {\n\
                 return 1;\n\
             }\n\
             class Local\n\
             {\n\
                 public function m() { return 2; }\n\
             }\n\
             return new class {\n\
                 public function m()\n\
                 {\n\
                     return 3;\n\
                 }\n\
             };\n\
         }\n",
        &[6, 10, 12, 15],
    );
}

#[test]
fn enum_methods_get_records_and_cases_and_constants_do_not() {
    check(
        "<?php\n\
         enum Suit: string\n\
         {\n\
             case Hearts = 'H';\n\
             const Wild = self::Hearts;\n\
             public function color(): string\n\
             {\n\
                 return 'Red';\n\
             }\n\
         }\n",
        &[8],
    );
}

#[test]
fn attributes_default_values_and_constant_expressions_get_no_records() {
    check(
        "<?php\n\
         #[Attribute]\n\
         class A { public function __construct(public int $n = 1 + 2) {} }\n\
         const TOP = 1 << 2;\n\
         class C\n\
         {\n\
             const X = TOP * 2;\n\
             public static int $p = self::X + 1;\n\
             #[A(3)]\n\
             public function m(int $x = self::X, array $y = [1, 2])\n\
             {\n\
                 return $x;\n\
             }\n\
         }\n",
        &[12],
    );
}

#[test]
fn closure_in_a_constant_expression_gets_records_in_its_body() {
    check(
        "<?php\n\
         class C\n\
         {\n\
             const F = static function (int $x): int {\n\
                 return $x * 2;\n\
             };\n\
         }\n",
        &[5],
    );
}

#[test]
fn declaration_only_statements_get_no_records() {
    check(
        "<?php\n\
         function f()\n\
         {\n\
             static $count = 0;\n\
             global $config;\n\
             ;\n\
             again:\n\
             $count++;\n\
             if ($count < 2) goto again;\n\
         }\n",
        &[8, 9],
    );
}

#[test]
fn file_with_strict_types_declaration_and_namespace_is_instrumented() {
    check(
        "<?php\n\
         declare(strict_types=1);\n\
         namespace App;\n\
         use Countable;\n\
         function f(): int\n\
         {\n\
             return 1;\n\
         }\n",
        &[7],
    );
}

#[test]
fn inline_html_and_echo_tags_in_a_function_body_get_no_records() {
    let source = "<?php\n\
         function page($a)\n\
         {\n\
             ?>\n\
             <p><?= $a ?></p>\n\
             <?php\n\
             echo 1;\n\
             ?>text<?php echo 2 ?>\n\
         <?php }\n";
    let result = check(source, &[7, 8]);
    assert_eq!(records(&result), 2);
}

#[test]
fn brace_less_body_ended_by_a_close_tag_is_wrapped() {
    check(
        "<?php\n\
         function f($a)\n\
         {\n\
             if ($a)\n\
                 echo 1 ?>\n\
         <?php\n\
             foreach ([1] as $v)\n\
                 echo $v ?>x<?php\n\
         }\n",
        &[4, 5, 7, 8],
    );
}

#[test]
fn brace_less_body_followed_by_a_statement_without_spaces_is_wrapped() {
    check(
        "<?php\n\
         function f($a)\n\
         {\n\
             if($a)\n\
             g();h();if($a)\n\
             g();h();\n\
         }\n",
        &[4, 5, 6],
    );
}

#[test]
fn statements_beginning_with_any_expression_get_records_before_them() {
    check(
        "<?php\n\
         function f($a)\n\
         {\n\
             ($a)->b();\n\
             (function () {})();\n\
             $a > 0 && g($a);\n\
             $a + 1;\n\
             -$a;\n\
             !$a;\n\
             @g();\n\
             [$x, $y] = g();\n\
             'str' . $a;\n\
             new \\stdClass();\n\
             #[A] fn () => 1;\n\
             static fn () => 1;\n\
             /** @var int $z */\n\
             $z = 1;\n\
             print 1;\n\
             yield 1;\n\
             throw new \\Exception();\n\
             unset($a);\n\
         }\n",
        &[4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 17, 18, 19, 20, 21],
    );
}

#[test]
fn file_with_halt_compiler_is_left_as_it_is() {
    let source = b"<?php\nfunction f()\n{\n    return 1;\n}\n__halt_compiler();\n\xE9\xFF data {\n";

    let result = instrumented(source);

    assert_eq!(result.source, source);
    assert!(result.lines.is_empty(), "{:?}", result.lines);
    lints(source).expect("元のソースは php -l を通る");
}

#[test]
fn closures_in_the_arguments_of_assert_get_no_records() {
    check(
        "<?php\n\
         function f(array $xs)\n\
         {\n\
             assert((function () use ($xs) {\n\
                 return $xs !== [];\n\
             })());\n\
             \\assert((function () {\n\
                 return true;\n\
             })(), 'description');\n\
             ASSERT(array_map(function ($x) {\n\
                 return $x;\n\
             }, $xs) !== []);\n\
             return (function () {\n\
                 return 1;\n\
             })();\n\
         }\n",
        &[4, 7, 10, 13, 14],
    );
}

#[test]
fn closures_in_the_arguments_of_a_call_that_php_resolves_to_assert_get_no_records_and_others_do() {
    check(
        "<?php\n\
         namespace App;\n\
         use function assert as check;\n\
         function f()\n\
         {\n\
             assert((function () {\n\
                 return true;\n\
             })());\n\
             check((function () {\n\
                 return true;\n\
             })());\n\
             Sub\\assert((function () {\n\
                 return true;\n\
             })());\n\
             namespace\\assert((function () {\n\
                 return true;\n\
             })());\n\
         }\n",
        &[6, 9, 12, 13, 15, 16],
    );
    check(
        "<?php\n\
         namespace App;\n\
         use function Other\\verify as assert;\n\
         function f()\n\
         {\n\
             assert((function () {\n\
                 return true;\n\
             })());\n\
         }\n",
        &[6, 7],
    );
    check(
        "<?php\n\
         function f()\n\
         {\n\
             namespace\\assert((function () {\n\
                 return true;\n\
             })());\n\
         }\n",
        &[4],
    );
}

#[test]
fn assert_aliases_ignore_case_and_end_at_the_next_namespace() {
    check(
        "<?php\n\
         namespace A;\n\
         use function assert as Check;\n\
         function f() {\n\
             CHECK((function () {\n\
                 return true;\n\
             })());\n\
         }\n\
         namespace B;\n\
         function g() {\n\
             check((function () {\n\
                 return true;\n\
             })());\n\
         }\n",
        &[5, 11, 12],
    );
}

#[test]
fn file_with_a_ticks_declaration_anywhere_is_left_as_it_is() {
    for source in [
        &b"<?php\ndeclare(ticks=1);\nfunction f()\n{\n    return 1;\n}\n"[..],
        b"<?php\ndeclare(strict_types=1, TICKS=2);\nfunction f()\n{\n    return 1;\n}\n",
        b"<?php\nfunction f()\n{\n    $a = 1;\n    declare(ticks=1) {\n        $a++;\n    }\n    return $a;\n}\n",
        b"<?php\nfunction g()\n{\n    return 2;\n}\ndeclare(ticks=1):\n    g();\nenddeclare;\n",
    ] {
        let result = instrumented(source);

        assert_eq!(
            result.source,
            source,
            "{}",
            String::from_utf8_lossy(&result.source)
        );
        assert!(result.lines.is_empty(), "{:?}", result.lines);
        lints(source).expect("元のソースは php -l を通る");
    }
}

#[test]
fn source_with_bytes_that_are_not_utf8_is_instrumented_and_keeps_those_bytes() {
    let source = b"<?php\n// caf\xE9\nfunction f\xE9()\n{\n    $s = '\xE8\xFF';\n    return \"\xE9{$s}\";\n}\n?>\n\xE9 html\n";

    let result = instrumented(source);

    assert_eq!(result.lines, [5, 6]);
    assert_lines_kept(source, &result.source);
    lints(source).expect("元のソースは php -l を通る");
    lints(&result.source).expect("計装後も php -l を通る");
    for invalid in [
        &b"caf\xE9"[..],
        b"f\xE9()",
        b"'\xE8\xFF'",
        b"\"\xE9{",
        b"\xE9 html",
    ] {
        assert!(
            result
                .source
                .windows(invalid.len())
                .any(|window| window == invalid),
            "{}",
            String::from_utf8_lossy(invalid)
        );
    }
}

#[test]
fn source_that_cannot_be_parsed_is_an_error_with_its_line() {
    let source = b"<?php\nfunction f() {\n    $a = ;\n}\n";
    let error = instrument(source, SyntaxVersion::Php85, &keys(source)).expect_err("解析できない");

    let InstrumentError::Syntax(error) = error else {
        panic!("{error:?}");
    };
    assert_eq!((error.line, error.cause), (3, SyntaxCause::Parse));
}

#[test]
fn short_open_tag_outside_php_code_is_an_error() {
    let source = b"<?php\nfunction f() {}\n?>\n<? echo 1; ?>\n";
    let error = instrument(source, SyntaxVersion::Php85, &keys(source)).expect_err("短い開始タグ");

    let InstrumentError::Syntax(error) = error else {
        panic!("{error:?}");
    };
    assert_eq!((error.line, error.cause), (4, SyntaxCause::ShortOpenTag));
}

#[test]
fn source_without_an_open_tag_is_left_as_it_is_without_records() {
    let source = b"<p>only html</p>\n";

    let result = instrumented(source);

    assert_eq!(result.source, source);
    assert!(result.lines.is_empty(), "{:?}", result.lines);
}

#[test]
fn nesting_too_deep_is_an_error_and_does_not_overflow_the_stack() {
    let depth = 100_000;
    let source = format!(
        "<?php\nfunction f() {{\n    {}1{};\n}}\n",
        "(".repeat(depth),
        ")".repeat(depth)
    );

    let error = instrument(
        source.as_bytes(),
        SyntaxVersion::Php85,
        &keys(source.as_bytes()),
    )
    .expect_err("深すぎる");

    let InstrumentError::Syntax(error) = error else {
        panic!("{error:?}");
    };
    assert_eq!(error.cause, SyntaxCause::TooDeep);
}

#[test]
fn long_chain_in_a_static_initializer_is_analyzed_without_overflowing_the_stack() {
    let source = format!(
        "<?php\nfunction f() {{\n    static $v = 1{};\n    return $v;\n}}\n",
        " + 1".repeat(100_000)
    );

    let result = with_instrumenter(|instrumenter| {
        instrumenter.analyze(source.as_bytes(), SyntaxVersion::Php85, true)
    })
    .expect("スレッドを作れる");

    match result {
        Ok(_) => {}
        Err(InstrumentError::Syntax(error)) if error.cause == SyntaxCause::TooDeep => {}
        Err(error) => panic!("{error:?}"),
    }
}

#[test]
fn chain_of_calls_too_long_to_walk_is_an_error_and_does_not_overflow_the_stack() {
    let source = format!(
        "<?php\nfunction f($a) {{\n    return $a{};\n}}\n",
        "->m()".repeat(100_000)
    );

    let error = instrument(
        source.as_bytes(),
        SyntaxVersion::Php85,
        &keys(source.as_bytes()),
    )
    .expect_err("深すぎる");

    let InstrumentError::Syntax(error) = error else {
        panic!("{error:?}");
    };
    assert_eq!((error.line, error.cause), (3, SyntaxCause::TooDeep));
}

#[test]
fn long_chain_of_operations_is_instrumented_without_overflowing_the_stack() {
    let source = format!(
        "<?php\nfunction f($a) {{\n    return $a{};\n}}\n",
        " . $a".repeat(100_000)
    );

    let result = instrument(
        source.as_bytes(),
        SyntaxVersion::Php85,
        &keys(source.as_bytes()),
    );

    assert_eq!(result.map(|r| r.lines).ok(), Some(vec![3]));
}

#[test]
fn syntax_version_decides_which_syntax_is_accepted() {
    let source = b"<?php\nfunction f() {\n    return strlen(?);\n}\n";

    assert!(instrument(source, SyntaxVersion::Php85, &keys(source)).is_err());
    let result = instrument(source, SyntaxVersion::Php86, &keys(source))
        .expect("8.6 の構文として解析できる");
    assert_eq!(result.lines, [3]);
}

#[test]
fn syntax_version_of_the_php_of_this_environment_instruments_its_syntax() {
    let syntax = syntax_version_of(PHP, Path::new(env!("CARGO_MANIFEST_DIR")))
        .expect("php のバージョンを読める");

    let source = b"<?php\nfunction f() {\n    return 1;\n}\n";
    let result = instrument(source, syntax, &keys(source));

    assert_eq!(result.map(|r| r.lines).ok(), Some(vec![3]));
}

#[test]
fn several_sources_are_instrumented_on_one_thread_with_the_same_results() {
    let sources: [&[u8]; 3] = [
        b"<?php\nfunction f() {\n    return 1;\n}\n",
        b"<?php\n$a = ;\n",
        b"<?php\nclass C { function m() { echo 1; } }\n",
    ];

    let results = with_instrumenter(|instrumenter| {
        sources
            .iter()
            .map(|source| instrumenter.instrument(source, SyntaxVersion::Php85, &keys(source)))
            .collect::<Vec<_>>()
    })
    .expect("スレッドを作れる");

    let one_by_one: Vec<_> = sources
        .iter()
        .map(|source| instrument(source, SyntaxVersion::Php85, &keys(source)))
        .collect();
    assert_eq!(results, one_by_one);
    assert!(results[1].is_err());
}

// ---- 計装済みのコードを実行する ----

/// `source` を計装して、`call` を実行するドライバから読み込む。元と計装後の標準出力が同じであることを
/// 確かめ、記録された行を返す。記録を受けるクラスは、ドライバの中の代わりのもの。キーと行が同じ数に
/// ならないよう、先に別のファイルの範囲を予約してから、`source` の範囲を予約する。ドライバは、全ての
/// キーが `source` の範囲の中にあることを確かめ、キーから基準の番号を引いて行にする。
fn run_and_record(source: &str, call: &str) -> Vec<u32> {
    let mut space = KeySpace::new();
    space.reserve(1000).expect("キーの範囲を予約できる");
    let keys = space
        .reserve(line_count(source.as_bytes()))
        .expect("キーの範囲を予約できる");
    let result = instrument(source.as_bytes(), SyntaxVersion::Php85, &keys)
        .unwrap_or_else(|error| panic!("計装できる: {error:?}"));
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let original = dir.path().join("original.php");
    let target = dir.path().join("instrumented.php");
    fs::write(&original, source).expect("ファイルを書ける");
    fs::write(&target, &result.source).expect("ファイルを書ける");
    let (namespace, class) = RECORD_CLASS.rsplit_once('\\').expect("名前空間がある");
    let (base, lines) = (keys.base(), keys.lines());
    let driver = dir.path().join("driver.php");
    fs::write(
        &driver,
        format!(
            "<?php\n\
             namespace {namespace} {{ final class {class} {{ public static array ${RECORD_PROPERTY} = []; }} }}\n\
             namespace {{\n\
             require $argv[1];\n\
             {call}\n\
             $lines = [];\n\
             foreach (array_keys(\\{RECORD_CLASS}::${RECORD_PROPERTY}) as $key) {{\n\
                 if (!is_int($key) || $key <= {base} || $key > {base} + {lines}) {{ throw new \\Exception(\"範囲の外のキー: $key\"); }}\n\
                 $lines[] = $key - {base};\n\
             }}\n\
             sort($lines);\n\
             file_put_contents($argv[2], implode(',', $lines));\n\
             }}\n"
        ),
    )
    .expect("ファイルを書ける");
    let run = |file: &Path, out: &Path| {
        let output = Command::new(PHP)
            .arg(&driver)
            .arg(file)
            .arg(out)
            .output()
            .expect("php を起動できる");
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let plain = run(&original, &dir.path().join("plain.txt"));
    let recorded_out = dir.path().join("recorded.txt");
    let with_records = run(&target, &recorded_out);
    assert_eq!(
        String::from_utf8_lossy(&plain),
        String::from_utf8_lossy(&with_records),
        "計装で出力が変わった"
    );
    let text = fs::read_to_string(&recorded_out).expect("記録を読める");
    text.split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().expect("行番号"))
        .collect()
}

#[test]
fn running_instrumented_code_records_only_the_lines_that_ran() {
    let source = "<?php\n\
         function pick($a)\n\
         {\n\
             if ($a > 0) {\n\
                 echo 'positive';\n\
             } else {\n\
                 echo 'other';\n\
             }\n\
             if ($a > 5)\n\
                 echo 'big';\n\
             foreach ([1, 2] as $v) echo $v;\n\
             return match (true) {\n\
                 $a > 0 => 1,\n\
                 default => 0,\n\
             };\n\
         }\n\
         function unused()\n\
         {\n\
             echo 'never';\n\
         }\n";

    let lines = run_and_record(source, "echo pick(1);");

    assert_eq!(lines, [4, 5, 9, 11, 12]);
}

#[test]
fn running_records_a_later_statement_on_a_line_whose_earlier_branch_did_not_run() {
    let source = "<?php\n\
         function a() { echo 'a'; } function b() { echo 'b'; }\n\
         function c($x)\n\
         {\n\
             if ($x) {\n\
                 echo 1; } else { echo 2;\n\
             }\n\
         }\n";

    let lines = run_and_record(source, "b(); c(false);");

    assert_eq!(lines, [2, 5, 6]);
}

#[test]
fn running_instrumented_templates_keeps_their_output() {
    let source = "<?php\n\
         function page($a)\n\
         {\n\
             ?>\n\
             <p><?= $a ?></p>\n\
             <?php\n\
             if ($a)\n\
                 echo 1 ?>\n\
         after\n\
         <?php\n\
             echo 2 ?>text<?php echo 3;\n\
         }\n";

    let lines = run_and_record(source, "page('x'); page('');");

    assert_eq!(lines, [7, 8, 11]);
}

#[test]
fn running_records_a_statement_reached_by_goto_on_a_line_whose_earlier_statements_did_not_run() {
    let source = "<?php\n\
         function g($a)\n\
         {\n\
             if ($a) goto inside;\n\
             echo 'a'; inside: echo 'b';\n\
             if ($a) goto nested;\n\
             if (false) { nested: echo 'c'; }\n\
         }\n";

    let lines = run_and_record(source, "g(true);");

    assert_eq!(lines, [4, 5, 6, 7]);
}

// ---- 通過記録のキー ----

/// 計装後のソースにある、通過記録のキー。
fn record_keys(result: &Instrumented) -> Vec<u64> {
    let text = String::from_utf8_lossy(&result.source);
    let marker = format!("\\{RECORD_CLASS}::${RECORD_PROPERTY}[");
    text.match_indices(&marker)
        .map(|(at, _)| {
            let rest = &text[at + marker.len()..];
            let end = rest.find(']').expect("キーの終わりがある");
            rest[..end].parse().expect("キーは整数のリテラル")
        })
        .collect()
}

#[test]
fn record_keys_are_the_base_of_the_file_plus_the_line_and_carry_no_path() {
    let source = b"<?php\nfunction f() {\n    echo 1;\n    return 2;\n}\n";
    let mut space = KeySpace::new();
    space.reserve(10).expect("予約できる");
    let keys = space.reserve(line_count(source)).expect("予約できる");

    let result = instrument(source, SyntaxVersion::Php85, &keys).expect("計装できる");

    assert_eq!(keys.base(), 10);
    assert_eq!(record_keys(&result), [13, 14]);
    let text = String::from_utf8_lossy(&result.source);
    assert!(!text.contains("__FILE__"), "{text}");
    assert!(!text.contains('\''), "{text}");
    lints(&result.source).expect("計装後も php -l を通る");
}

#[test]
fn two_files_get_keys_that_do_not_overlap() {
    let first = b"<?php\nfunction f() {\n    echo 1;\n}\n";
    let second = b"<?php\nfunction g() {\n    echo 1;\n    echo 2;\n    echo 3;\n}\n";
    let mut space = KeySpace::new();
    let first_keys = space.reserve(line_count(first)).expect("予約できる");
    let second_keys = space.reserve(line_count(second)).expect("予約できる");

    let a = record_keys(&instrument(first, SyntaxVersion::Php85, &first_keys).expect("計装できる"));
    let b =
        record_keys(&instrument(second, SyntaxVersion::Php85, &second_keys).expect("計装できる"));

    assert_eq!(a, [3]);
    assert_eq!(b, [5 + 3, 5 + 4, 5 + 5]);
    // 範囲そのものが重ならない(行の無い所も含めて)
    assert!(first_keys.base() + first_keys.lines() <= second_keys.base());
}

#[test]
fn key_space_beyond_32_bits_is_an_error_and_not_a_wrong_key() {
    let mut space = KeySpace::new();
    let last = space.reserve(u64::from(u32::MAX) - 5).expect("予約できる");

    assert!(space.reserve(6).is_err());
    let fitting = space.reserve(5).expect("ちょうど収まる分は予約できる");
    assert_eq!(
        u64::from(fitting.base()) + u64::from(fitting.lines()),
        u64::from(u32::MAX)
    );
    assert!(space.reserve(1).is_err());
    assert_eq!(last.base(), 0);
}

#[test]
fn source_longer_than_its_reserved_range_is_an_error() {
    let source = b"<?php\nfunction f() {\n    echo 1;\n}\n";
    let short = KeySpace::new().reserve(2).expect("予約できる");

    let expected = InstrumentError::KeyRange {
        lines: 5,
        reserved: 2,
    };
    assert_eq!(
        instrument(source, SyntaxVersion::Php85, &short),
        Err(expected.clone())
    );
    assert_eq!(
        ptest_core::instrument::instrument_mutating(
            source,
            SyntaxVersion::Php85,
            &short,
            "f.php",
            1,
            true
        ),
        Err(expected)
    );
}

#[test]
fn line_count_counts_the_last_line_without_a_newline() {
    assert_eq!(line_count(b""), 1);
    assert_eq!(line_count(b"<?php\n"), 2);
    assert_eq!(line_count(b"<?php\necho 1;"), 2);
}
