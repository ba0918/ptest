//! mutant と関数の一覧: どの演算子からどの mutant ができるか、mutant の行と関数、ID と関数の中身のハッシュ。

use ptest_core::instrument::{KeySpace, instrument, line_count};
use ptest_core::mutation::{Mutant, Mutations, mutations};
use ptest_core::php_version::SyntaxVersion;

fn list(source: &str) -> Mutations {
    list_at(source, "src/a.php")
}

fn list_at(source: &str, path: &str) -> Mutations {
    match mutations(source.as_bytes(), SyntaxVersion::Php85, path) {
        Ok(result) => result,
        Err(error) => panic!("解析できる: {error:?}"),
    }
}

/// `(元の演算子, 置き換え後の演算子)` の一覧。
fn pairs(mutants: &[Mutant]) -> Vec<(String, String)> {
    mutants
        .iter()
        .map(|m| (m.operator.clone(), m.replacement_operator.clone()))
        .collect()
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_owned(), b.to_owned())
}

#[test]
fn a_function_returning_a_sum_has_one_mutant_turning_plus_into_minus() {
    let result = list("<?php\nfunction add($a, $b) {\n    return $a + $b;\n}\n");
    assert_eq!(pairs(&result.mutants), vec![pair("+", "-")]);
    let mutant = &result.mutants[0];
    assert_eq!(mutant.line, 3);
    assert_eq!(mutant.function, "add");
}

#[test]
fn every_operator_of_the_table_gets_its_replacements() {
    let cases: &[(&str, &[&str])] = &[
        ("+", &["-"]),
        ("-", &["+"]),
        ("*", &["/"]),
        ("/", &["*"]),
        ("%", &["*"]),
        ("**", &["*"]),
        ("==", &["!="]),
        ("!=", &["=="]),
        ("===", &["!=="]),
        ("!==", &["==="]),
        ("<", &["<=", ">="]),
        ("<=", &["<", ">"]),
        (">", &[">=", "<="]),
        (">=", &[">", "<"]),
        ("&&", &["||"]),
        ("||", &["&&"]),
        ("and", &["or"]),
        ("or", &["and"]),
    ];
    for (operator, replacements) in cases {
        let source = format!("<?php\nfunction f($a, $b) {{\n    return ($a {operator} $b);\n}}\n");
        let expected: Vec<_> = replacements.iter().map(|r| pair(operator, r)).collect();
        assert_eq!(pairs(&list(&source).mutants), expected, "{operator}");
    }
}

#[test]
fn operators_outside_the_table_have_no_mutant() {
    for operator in [
        ".",
        "??",
        "<=>",
        "&",
        "|",
        "^",
        "<<",
        ">>",
        "xor",
        "instanceof",
    ] {
        let source = format!("<?php\nfunction f($a, $b) {{\n    return ($a {operator} $b);\n}}\n");
        assert!(list(&source).mutants.is_empty(), "{operator}");
    }
}

#[test]
fn constant_expressions_top_level_statements_defaults_attributes_and_assert_have_no_mutant() {
    let source = r#"<?php
$top = 1 + 2;
const TOP = 3 + 4;
#[Attr(5 + 6)]
function f($x = 7 + 8, ...$rest) {
    static $s = 9 + 10;
    assert($x > 0 && $x < 9);
    $g = fn($y = 11 + 12) => $y;
    $h = #[Attr(13 + 14)] function ($z = 15 + 16) { };
}
class C {
    const N = 1 + 2;
    public $p = 3 + 4;
    public function m($q = 5 + 6) { }
}
enum E: int {
    case A = 1 + 2;
}
"#;
    assert!(
        list(source).mutants.is_empty(),
        "{:?}",
        list(source).mutants
    );
}

#[test]
fn the_line_of_a_mutant_is_the_start_of_the_innermost_statement_with_a_record() {
    let source = "<?php
function f($a, $b) {
    if ($a
        > $b) {
        return $a
            - $b;
    }
    $c = array_map(
        fn($x) => $x * 2,
        [$a]
    );
}
";
    let result = list(source);
    let lines: Vec<(String, u32)> = result
        .mutants
        .iter()
        .map(|m| (m.operator.clone(), m.line))
        .collect();
    assert_eq!(
        lines,
        vec![
            (">".to_owned(), 3),
            (">".to_owned(), 3),
            ("-".to_owned(), 5),
            ("*".to_owned(), 8)
        ]
    );
    let keys = KeySpace::new()
        .reserve(line_count(source.as_bytes()))
        .expect("予約できる");
    let recorded = instrument(source.as_bytes(), SyntaxVersion::Php85, &keys)
        .expect("計装できる")
        .lines;
    for mutant in &result.mutants {
        assert!(recorded.contains(&mutant.line), "{}", mutant.line);
    }
}

#[test]
fn functions_are_named_after_the_innermost_named_function_or_method() {
    let source = r#"<?php
namespace App;
function top($a) { return $a + 1; }
class K {
    public function m($a) {
        $f = function ($b) { return $b - 1; };
        $g = fn($c) => $c * 2;
        $o = new class { public function inner($d) { return $d / 2; } };
        return $a % 2;
    }
    public int $p {
        get { return $this->p ** 2; }
        set { $this->p = $value == 1; }
    }
}
enum E {
    public function e($a) { return $a != 1; }
}
trait T {
    public function t($a) { return $a === 1; }
}
$top = function ($a) { return $a < 1; };
$arrow = fn($a) => $a > 1;
$second = function ($a) { return $a !== 1; };
"#;
    let result = list(source);
    let names: Vec<(String, String)> = result
        .mutants
        .iter()
        .map(|m| (m.operator.clone(), m.function.clone()))
        .collect();
    let expected = [
        ("+", "App\\top"),
        ("-", "App\\K::m"),
        ("*", "App\\K::m"),
        ("/", "App\\K::m"),
        ("%", "App\\K::m"),
        ("**", "App\\K::$p::get"),
        ("==", "App\\K::$p::set"),
        ("!=", "App\\E::e"),
        ("===", "App\\T::t"),
    ];
    for (operator, function) in expected {
        assert!(
            names.contains(&(operator.to_owned(), function.to_owned())),
            "{operator} {function}: {names:?}"
        );
    }
    let outside: Vec<&String> = result
        .mutants
        .iter()
        .filter(|m| ["<", ">", "!=="].contains(&m.operator.as_str()))
        .map(|m| &m.function)
        .collect();
    // 名前のある関数の外のクロージャは、1つずつ別の関数で、ファイルの中の順番で区別される
    let mut distinct = outside.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 2, "{outside:?}");
    // 最上位のアロー関数の本体は、最上位の文の中の式なので、mutant を作らない
    assert!(!result.mutants.iter().any(|m| m.operator == ">"));
}

fn id_of(result: &Mutations, operator: &str, replacement: &str) -> String {
    result
        .mutants
        .iter()
        .find(|m| m.operator == operator && m.replacement_operator == replacement)
        .map(|m| m.id.clone())
        .unwrap_or_else(|| panic!("{operator} -> {replacement} が無い"))
}

#[test]
fn ids_do_not_change_when_a_function_is_added_above() {
    let before = list("<?php\nfunction f($a) {\n    return $a + 1;\n}\n");
    let after = list(
        "<?php\nfunction g($x) {\n    return $x * 2;\n}\n\n\nfunction f($a) {\n    return $a + 1;\n}\n",
    );
    assert_eq!(id_of(&before, "+", "-"), id_of(&after, "+", "-"));
}

#[test]
fn ids_change_with_the_file_the_function_or_the_expression() {
    let base = "<?php\nfunction f($a) {\n    return $a + 1;\n}\n";
    let id = id_of(&list(base), "+", "-");
    assert_ne!(id, id_of(&list_at(base, "src/b.php"), "+", "-"));
    assert_ne!(
        id,
        id_of(
            &list("<?php\nfunction g($a) {\n    return $a + 1;\n}\n"),
            "+",
            "-"
        )
    );
    assert_ne!(
        id,
        id_of(
            &list("<?php\nfunction f($a) {\n    return $a + 2;\n}\n"),
            "+",
            "-"
        )
    );
}

#[test]
fn ids_ignore_whitespace_and_comments_in_the_expression() {
    let a = list("<?php\nfunction f($a) {\n    return $a + 1;\n}\n");
    let b = list("<?php\nfunction f($a) {\n    return $a /* x */\n        +   1;\n}\n");
    assert_eq!(id_of(&a, "+", "-"), id_of(&b, "+", "-"));
}

#[test]
fn the_same_expression_twice_in_a_function_gets_two_ids() {
    let result = list("<?php\nfunction f($a) {\n    $x = $a + 1;\n    return $a + 1;\n}\n");
    assert_eq!(result.mutants.len(), 2);
    assert_ne!(result.mutants[0].id, result.mutants[1].id);
}

#[test]
fn ids_of_things_outside_named_functions_change_when_one_of_the_same_kind_is_added_before() {
    let before = list("<?php\n$f = function ($a) { return $a + 1; };\n");
    let after =
        list("<?php\n$g = function ($b) { return $b; };\n$f = function ($a) { return $a + 1; };\n");
    assert_ne!(id_of(&before, "+", "-"), id_of(&after, "+", "-"));
}

#[test]
fn ids_are_bounded_and_keep_the_path() {
    let long = (0..500).map(|_| "$a").collect::<Vec<_>>().join(" + ");
    let source = format!("<?php\nfunction f($a) {{\n    return {long};\n}}\n");
    let result = list_at(&source, "src/dir/x.php");
    for mutant in &result.mutants {
        assert!(mutant.id.len() < 200, "{}", mutant.id);
        assert!(mutant.id.starts_with("src/dir/x.php"), "{}", mutant.id);
        assert_eq!(
            ptest_core::mutation::path_of_id(&mutant.id),
            Some("src/dir/x.php")
        );
    }
}

#[test]
fn a_change_of_a_byte_that_is_not_utf8_changes_the_id_and_the_function_hash() {
    let of = |byte: u8| {
        let mut source = b"<?php\nfunction f($a) {\n    return $a == \"".to_vec();
        source.push(byte);
        source.extend_from_slice(b"\";\n}\n");
        mutations(&source, SyntaxVersion::Php85, "src/a.php").expect("解析できる")
    };
    let (before, after) = (of(0xff), of(0xfe));
    assert_ne!(before.mutants[0].id, after.mutants[0].id);
    assert_ne!(before.functions[0].hash, after.functions[0].hash);
}

#[test]
fn hooks_of_promoted_properties_are_named_after_their_property() {
    let result = list(
        "<?php\nclass P {\n    public function __construct(\n        public int $a { set { $this->a = $value + 1; } },\n        public int $b { set { $this->b = $value - 1; } },\n    ) {}\n}\n",
    );
    let names: Vec<(&str, &str)> = result
        .mutants
        .iter()
        .map(|m| (m.operator.as_str(), m.function.as_str()))
        .collect();
    assert_eq!(names, [("+", "P::$a::set"), ("-", "P::$b::set")]);
}

#[test]
fn the_path_is_taken_from_ids_of_things_outside_named_functions() {
    let result = list_at(
        "<?php\n$f = function ($a) { return $a + 1; };\n$o = new class { function m($a) { return $a * 2; } };\n",
        "src/x.php",
    );
    assert_eq!(result.mutants.len(), 2, "{:?}", result.mutants);
    for mutant in &result.mutants {
        assert_eq!(
            ptest_core::mutation::path_of_id(&mutant.id),
            Some("src/x.php"),
            "{}",
            mutant.id
        );
    }
}

fn function<'a>(result: &'a Mutations, name: &str) -> &'a ptest_core::mutation::Function {
    result
        .functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("{name} が無い: {:?}", result.functions))
}

#[test]
fn the_hash_of_a_function_ignores_whitespace_and_comments_but_not_statements() {
    let base = list("<?php\nfunction f($a) {\n    return $a + 1;\n}\n");
    let spaced =
        list("<?php\n/** doc */\nfunction f($a)\n{\n    // note\n    return $a   +   1; # x\n}\n");
    let changed = list("<?php\nfunction f($a) {\n    return $a + 2;\n}\n");
    assert_eq!(function(&base, "f").hash, function(&spaced, "f").hash);
    assert_ne!(function(&base, "f").hash, function(&changed, "f").hash);
}

#[test]
fn the_range_of_a_function_runs_from_its_attributes_to_the_end_of_its_body() {
    let source = "<?php
class C {
    #[A]
    #[B]
    public function m() {
        return 1;
    }
}
#[F]
function f() {
}
";
    let result = list(source);
    let m = function(&result, "C::m");
    assert_eq!((m.start_line, m.end_line), (3, 7));
    let f = function(&result, "f");
    assert_eq!((f.start_line, f.end_line), (9, 11));
}

#[test]
fn files_with_ticks_or_halt_compiler_have_no_mutant() {
    let ticks = "<?php\ndeclare(ticks=1);\nfunction f($a) {\n    return $a + 1;\n}\n";
    let halt = "<?php\nfunction f($a) {\n    return $a + 1;\n}\n__halt_compiler();data";
    assert!(list(ticks).mutants.is_empty());
    assert!(list(halt).mutants.is_empty());
}

// ---- 切り替えを埋め込む計装 ----

fn mutating(source: &str, first: u64) -> ptest_core::instrument::MutationInstrumented {
    let keys = KeySpace::new()
        .reserve(line_count(source.as_bytes()))
        .expect("予約できる");
    ptest_core::instrument::instrument_mutating(
        source.as_bytes(),
        SyntaxVersion::Php85,
        &keys,
        "src/a.php",
        first,
    )
    .unwrap_or_else(|error| panic!("計装できる: {error:?}"))
}

/// `\Ptest\Internal\Coverage::m(<番号>,` の番号を、書かれた順に。
fn switch_numbers(text: &str) -> Vec<u64> {
    let marker = "\\Ptest\\Internal\\Coverage::m(";
    text.match_indices(marker)
        .map(|(at, _)| {
            let rest = &text[at + marker.len()..];
            rest[..rest.find(',').expect("番号の後に , がある")]
                .trim()
                .parse()
                .expect("番号は整数")
        })
        .collect()
}

fn lints(bytes: &[u8]) {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let path = dir.path().join("input.php");
    std::fs::write(&path, bytes).expect("書ける");
    let output = std::process::Command::new("php")
        .args(["-n", "-l"])
        .arg(&path)
        .output()
        .expect("php を起動できる");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(bytes)
    );
}

/// 各行の、最初の空白でない文字までの元の中身が、同じ行の先頭に残っている(足したものは後ろに入る)。
fn assert_same_lines(original: &str, result: &str) {
    let a: Vec<&str> = original.split('\n').collect();
    let b: Vec<&str> = result.split('\n').collect();
    assert_eq!(a.len(), b.len(), "行数が変わった:\n{result}");
    for (before, after) in a.iter().zip(&b) {
        let mut rest = after.chars();
        assert!(
            before.chars().all(|c| rest.any(|d| d == c)),
            "行の中身が変わった:\n{before}\n{after}"
        );
    }
}

const SAMPLE: &str = "<?php
function f($a, $b, $c) {
    if ($a
        > $b
        && $c) {
        return $a
            + ($b * $c)
            - f($a, $b,
                $c);
    }
    $s = \"v{$a[$b + 1]}\";
    $t = foo() == $c and $a === 1;
    if ($a) return $b % 2;
    return $a <= 1 || $b != 2;
}
";

#[test]
fn switching_keeps_the_lines_and_compiles() {
    let result = mutating(SAMPLE, 1);
    let text = String::from_utf8(result.instrumented.source.clone()).expect("UTF-8");
    assert_same_lines(SAMPLE, &text);
    lints(&result.instrumented.source);
}

#[test]
fn every_operator_gets_one_switch_numbered_by_its_first_mutant() {
    let result = mutating(SAMPLE, 10);
    let text = String::from_utf8(result.instrumented.source.clone()).expect("UTF-8");
    let mut numbers: Vec<u64> = switch_numbers(&text)
        .into_iter()
        .filter(|&n| n > 0)
        .collect();
    numbers.sort_unstable();
    // 置き換えが2つある演算子は、番号を2つ取り、1つめの番号を切り替えに書く
    let mut expected = Vec::new();
    let mut number = 10;
    let mut index = 0;
    let mutants = &result.mutations.mutants;
    while index < mutants.len() {
        expected.push(number);
        let width = if index + 1 < mutants.len()
            && mutants[index + 1].id != mutants[index].id
            && mutants[index + 1].operator == mutants[index].operator
            && mutants[index + 1].line == mutants[index].line
            && ["<", "<=", ">", ">="].contains(&mutants[index].operator.as_str())
        {
            2
        } else {
            1
        };
        number += width;
        index += width as usize;
    }
    assert_eq!(numbers, expected);
    assert_eq!(result.mutations, list(SAMPLE));
}

#[test]
fn switching_does_not_change_the_lines_of_the_records() {
    let keys = KeySpace::new()
        .reserve(line_count(SAMPLE.as_bytes()))
        .expect("予約できる");
    let plain = instrument(SAMPLE.as_bytes(), SyntaxVersion::Php85, &keys).expect("計装できる");
    assert_eq!(mutating(SAMPLE, 1).instrumented.lines, plain.lines);
}

#[test]
fn bytes_that_are_not_utf8_before_an_operator_do_not_shift_it() {
    let source = b"<?php\nfunction f($a) {\n    $s = '\x80\x81';\n    return $a + 1;\n}\n";
    let result = mutations(source, SyntaxVersion::Php85, "src/a.php").expect("解析できる");
    assert_eq!(pairs(&result.mutants), vec![pair("+", "-")]);
    assert_eq!(result.mutants[0].original, "$a + 1");
}
