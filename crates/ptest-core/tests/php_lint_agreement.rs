//! 発見の「解析できる / できない」の判定を、`php -l` の結果と突き合わせる。
//!
//! php が構文エラーとするファイルを本体が受け付けたら失敗する。php が受け付けるファイルを本体が
//! 拒否するのは、仕様が php と違う判定を定めている条件(UTF-8、短い開始タグ、開始タグが無い、
//! 入れ子の深さ、`use` との衝突、名前の重複)に当たる場合だけ通す。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ptest_core::check::{Selection, check};
use ptest_core::discovery::collect::SyntaxCause;
use ptest_core::discovery::{FileContent, discover};
use ptest_core::php_version::syntax_version_of;
use ptest_core::problem::ProblemKind;

const PHP: &str = "php";

/// 乱数で作る入力の数。
const GENERATED: usize = 600;
/// 乱数の種。失敗を再現できるように固定する。
const SEED: u64 = 0x5eed_7e57_0001;
/// `php -l` に一度に渡すファイルの数。
const LINT_BATCH: usize = 200;

/// 手で書いた境界の例。名前と内容。
fn handwritten() -> Vec<(String, Vec<u8>)> {
    let cases: Vec<(&str, &[u8])> = vec![
        ("empty", b""),
        ("text_only", b"hello\n"),
        ("open_tag_only", b"<?php"),
        ("open_tag_newline", b"<?php\n"),
        ("echo_tag_only", b"<?=1?>"),
        ("echo_tag_then_php", b"<?= 1 ?>\n<?php echo 2;\n"),
        ("short_open_tag", b"<? echo 1; ?>\n"),
        (
            "short_tag_after_code",
            b"<?php echo 1; ?>\ntext <? echo 2; ?>\n",
        ),
        (
            "xml_declaration",
            b"<?xml version=\"1.0\"?>\n<?php echo 1;\n",
        ),
        ("phpx_tag", b"<?phpx echo 1;\n"),
        ("open_tag_uppercase", b"<?PHP echo 1;\n"),
        ("open_tag_tab", b"<?php\techo 1;\n"),
        ("bom_then_tag", b"\xEF\xBB\xBF<?php echo 1;\n"),
        ("parse_error", b"<?php\n$a = ;\n"),
        ("unclosed_brace", b"<?php\nfunction f() {\n"),
        ("unmatched_brace", b"<?php\n}\n"),
        ("not_utf8_comment", b"<?php\n// caf\xE9\necho 1;\n"),
        ("not_utf8_inline_html", b"caf\xE9\n<?php echo 1;\n"),
        ("escape_in_string", b"<?php\necho \"\\xE9\";\n"),
        (
            "halt_compiler_then_bytes",
            b"<?php\n__halt_compiler(); \xE9\xFF ;;; {\n",
        ),
        (
            "halt_compiler_then_short_tag",
            b"<?php\n__halt_compiler(); <? x\n",
        ),
        ("halt_compiler_without_parens", b"<?php\n__halt_compiler;\n"),
        (
            "crlf_newlines",
            b"<?php\r\nfunction f(): int\r\n{\r\n    return 1;\r\n}\r\n",
        ),
        ("close_tag_newline", b"<?php echo 1; ?>\n<?php echo 2; ?>"),
        ("heredoc", b"<?php\n$a = <<<EOT\n  x\n  EOT;\n"),
        ("heredoc_bad_indent", b"<?php\n$a = <<<EOT\n x\n  EOT;\n"),
        ("nowdoc", b"<?php\n$a = <<<'EOT'\n{$x}\nEOT;\n"),
        (
            "unicode_escape_too_large",
            b"<?php\necho \"\\u{110000}\";\n",
        ),
        ("unicode_escape_invalid", b"<?php\necho \"\\u{zz}\";\n"),
        ("numeric_separator", b"<?php\n$a = 1_000_000;\n"),
        ("numeric_separator_doubled", b"<?php\n$a = 1__0;\n"),
        ("break_outside_loop", b"<?php\nbreak;\n"),
        ("continue_outside_loop", b"<?php\ncontinue;\n"),
        ("break_too_deep", b"<?php\nwhile (true) { break 2; }\n"),
        ("goto_undefined_label", b"<?php\ngoto nowhere;\n"),
        (
            "goto_into_loop",
            b"<?php\ngoto inside;\nwhile (true) { inside: echo 1; }\n",
        ),
        (
            "missing_return_value",
            b"<?php\nfunction g(): int { return; }\n",
        ),
        (
            "void_returns_value",
            b"<?php\nfunction g(): void { return 1; }\n",
        ),
        ("reassign_this", b"<?php\n$this = 1;\n"),
        (
            "to_string_return_type",
            b"<?php\nclass A { function __toString(): int { return 1; } }\n",
        ),
        ("namespace_mixed", b"<?php\nnamespace A;\nnamespace B { }\n"),
        ("namespace_not_first", b"<?php\necho 1;\nnamespace A;\n"),
        (
            "declare_not_first",
            b"<?php\necho 1;\ndeclare(strict_types=1);\n",
        ),
        (
            "declare_first",
            b"<?php\ndeclare(strict_types=1);\necho 1;\n",
        ),
        ("const_from_call", b"<?php\nconst X = f();\n"),
        (
            "property_default_call",
            b"<?php\nclass A { public $p = f(); }\n",
        ),
        ("param_default_call", b"<?php\nfunction f($a = g()) {}\n"),
        (
            "param_default_new",
            b"<?php\nfunction f($a = new \\stdClass()) {}\n",
        ),
        ("variadic_not_last", b"<?php\nfunction f(...$a, $b) {}\n"),
        ("variadic_default", b"<?php\nfunction f(...$a = []) {}\n"),
        ("duplicate_parameter", b"<?php\nfunction f($a, $a) {}\n"),
        (
            "duplicate_promoted",
            b"<?php\nclass A { function __construct(public $a, public $a) {} }\n",
        ),
        (
            "abstract_in_concrete",
            b"<?php\nclass A { abstract function f(); }\n",
        ),
        (
            "abstract_with_body",
            b"<?php\nabstract class A { abstract function f() {} }\n",
        ),
        (
            "interface_method_body",
            b"<?php\ninterface I { function f() {} }\n",
        ),
        ("interface_property", b"<?php\ninterface I { public $p; }\n"),
        ("enum_property", b"<?php\nenum E { public $p; }\n"),
        ("enum_case_in_class", b"<?php\nclass A { case X; }\n"),
        ("final_abstract", b"<?php\nfinal abstract class A {}\n"),
        (
            "duplicate_method",
            b"<?php\nclass A { function f() {} function F() {} }\n",
        ),
        (
            "duplicate_class_constant",
            b"<?php\nclass A { const X = 1; const X = 2; }\n",
        ),
        (
            "duplicate_property",
            b"<?php\nclass A { public $p; public $p; }\n",
        ),
        (
            "readonly_without_type",
            b"<?php\nclass A { public readonly $x; }\n",
        ),
        (
            "readonly_default",
            b"<?php\nclass A { public readonly int $x = 1; }\n",
        ),
        ("empty_list", b"<?php\n[] = $a;\n"),
        ("self_outside_class", b"<?php\nnew self();\n"),
        (
            "parent_without_parent",
            b"<?php\nclass A { function f() { return parent::f(); } }\n",
        ),
        ("class_named_self", b"<?php\nclass self {}\n"),
        ("function_named_list", b"<?php\nfunction list() {}\n"),
        ("nullsafe_assign", b"<?php\n$a?->b = 1;\n"),
        ("nullsafe_unset", b"<?php\nunset($a?->b);\n"),
        ("isset_of_call", b"<?php\nisset(f());\n"),
        (
            "use_this_in_closure",
            b"<?php\n$f = function () use ($this) {};\n",
        ),
        ("global_this", b"<?php\nfunction f() { global $this; }\n"),
        ("static_this", b"<?php\nfunction f() { static $this; }\n"),
        ("namespace_relative_call", b"<?php\nnamespace\\f();\n"),
        ("use_use_collision", b"<?php\nuse A\\B;\nuse C\\B;\n"),
        (
            "use_declaration_collision",
            b"<?php\nnamespace A;\nuse B\\C;\nclass C {}\n",
        ),
        (
            "use_function_collision",
            b"<?php\nnamespace A;\nuse function B\\f;\nfunction f() {}\n",
        ),
        (
            "use_const_collision",
            b"<?php\nnamespace a;\nuse const b\\X;\nconst X = 1;\n",
        ),
        (
            "use_self_import",
            b"<?php\nnamespace A;\nuse A\\C;\nclass C {}\n",
        ),
        (
            "duplicate_function",
            b"<?php\nfunction f() {}\nfunction f() {}\n",
        ),
        (
            "duplicate_function_case",
            b"<?php\nfunction f() {}\nfunction F() {}\n",
        ),
        (
            "duplicate_class_same_file",
            b"<?php\nclass A {}\nclass A {}\n",
        ),
        (
            "duplicate_function_in_branches",
            b"<?php\nif (PHP_OS === 'x') {\n    function f() {}\n} else {\n    function f() {}\n}\n",
        ),
        ("pipe_operator", b"<?php\n$a = 'x' |> strlen(...);\n"),
        (
            "property_hooks",
            b"<?php\nclass A { public int $x { get => 1; } }\n",
        ),
        (
            "asymmetric_visibility",
            b"<?php\nclass A { public private(set) int $x = 1; }\n",
        ),
        ("first_class_callable_new", b"<?php\n$f = new A(...);\n"),
        ("attribute_on_statement", b"<?php\n#[Attr] echo 1;\n"),
        (
            "attribute_on_function",
            b"<?php\n#[Attr(1, name: 'x')]\nfunction f() {}\n",
        ),
        ("named_then_positional", b"<?php\nf(a: 1, 2);\n"),
        ("match_no_arms", b"<?php\necho match (1) {};\n"),
        (
            "match_default_twice",
            b"<?php\necho match (1) { default => 1, default => 2 };\n",
        ),
        (
            "switch_default_twice",
            b"<?php\nswitch (1) { default: break; default: break; }\n",
        ),
        ("yield_outside_function", b"<?php\nyield 1;\n"),
        (
            "generator_with_return",
            b"<?php\nfunction f() { yield 1; return 2; }\n",
        ),
        (
            "generator_return_type",
            b"<?php\nfunction f(): int { yield 1; }\n",
        ),
        (
            "return_by_reference",
            b"<?php\nfunction &f() { static $a; return $a; }\n",
        ),
        ("reference_to_call", b"<?php\n$a = &f();\n"),
        ("assign_to_call", b"<?php\nf() = 1;\n"),
        ("unset_cast", b"<?php\n$a = (unset) 1;\n"),
        ("real_cast", b"<?php\n$a = (real) 1;\n"),
        ("backtick", b"<?php\n$a = `ls`;\n"),
        (
            "static_closure_this",
            b"<?php\n$f = static fn () => $this;\n",
        ),
        ("clone_with", b"<?php\n$a = clone($b, ['x' => 1]);\n"),
        ("deep_parentheses", &[]),
        ("deep_binary_chain", &[]),
        ("deep_method_chain", &[]),
        ("deep_blocks", &[]),
    ];
    cases
        .into_iter()
        .map(|(name, bytes)| {
            let bytes = match name {
                "deep_parentheses" => {
                    format!("<?php\n$a = {}1{};\n", "(".repeat(5000), ")".repeat(5000)).into_bytes()
                }
                "deep_binary_chain" => {
                    format!("<?php\n$a = 1{};\n", " + 1".repeat(20000)).into_bytes()
                }
                "deep_method_chain" => {
                    format!("<?php\n$a{};\n", "->f()".repeat(20000)).into_bytes()
                }
                "deep_blocks" => {
                    format!("<?php\n{}{}\n", "{".repeat(5000), "}".repeat(5000)).into_bytes()
                }
                _ => bytes.to_vec(),
            };
            (name.to_owned(), bytes)
        })
        .collect()
}

/// 種を固定した疑似乱数(xorshift64*)。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// 文法に沿って PHP のコードを作る。宣言の名前は、ファイルの中で重ならないように番号を付ける。
struct Generator {
    rng: Rng,
    next_name: usize,
}

impl Generator {
    fn name(&mut self, prefix: &str) -> String {
        self.next_name += 1;
        format!("{prefix}{}", self.next_name)
    }

    fn expr(&mut self, depth: usize) -> String {
        let leaf = depth == 0 || self.rng.chance(30);
        if leaf {
            return match self.rng.below(9) {
                0 => self.rng.below(1000).to_string(),
                1 => format!("{}.5", self.rng.below(100)),
                2 => "'s'".to_owned(),
                3 => "\"a{$x}b\"".to_owned(),
                4 => "$x".to_owned(),
                5 => "null".to_owned(),
                6 => "true".to_owned(),
                7 => "PHP_EOL".to_owned(),
                _ => "0x1F".to_owned(),
            };
        }
        let d = depth - 1;
        match self.rng.below(16) {
            0 => format!("({} + {})", self.expr(d), self.expr(d)),
            1 => format!("{} . {}", self.expr(d), self.expr(d)),
            2 => format!("[{}, 'k' => {}]", self.expr(d), self.expr(d)),
            3 => format!("({} ? {} : {})", self.expr(d), self.expr(d), self.expr(d)),
            4 => format!("({} ?? {})", self.expr(d), self.expr(d)),
            5 => format!("strlen((string) {})", self.expr(d)),
            6 => format!("fn ($y) => {}", self.expr(d)),
            7 => format!("function ($y) use ($x) {{ return {}; }}", self.expr(d)),
            8 => format!(
                "match ({}) {{ 1, 2 => {}, default => 0 }}",
                self.expr(d),
                self.expr(d)
            ),
            9 => "new \\stdClass()".to_owned(),
            10 => format!("$x?->p ?? {}", self.expr(d)),
            11 => format!("!{}", self.expr(d)),
            12 => format!("({} instanceof \\Countable)", self.expr(d)),
            13 => format!("@{}", self.expr(d)),
            14 => format!("{} |> strval(...)", self.expr(d)),
            _ => format!("[$x, {}][0]", self.expr(d)),
        }
    }

    fn stmts(&mut self, depth: usize, count: usize) -> String {
        (0..count).map(|_| self.stmt(depth)).collect()
    }

    fn stmt(&mut self, depth: usize) -> String {
        let simple = depth == 0 || self.rng.chance(40);
        let e = self.rng.below(3) + 1;
        if simple {
            return match self.rng.below(6) {
                0 => format!("$x = {};\n", self.expr(e)),
                1 => format!("echo {};\n", self.expr(e)),
                2 => format!("$a[] = {};\n", self.expr(e)),
                3 => "unset($x);\n".to_owned(),
                4 => format!("[$p, $q] = [{}, 2];\n", self.expr(e)),
                _ => format!("if (isset($x)) {{ $x .= {}; }}\n", self.expr(e)),
            };
        }
        let d = depth - 1;
        let n = self.rng.below(3) + 1;
        match self.rng.below(8) {
            0 => format!(
                "if ({}) {{\n{}}} elseif ($x) {{\n{}}} else {{\n{}}}\n",
                self.expr(e),
                self.stmts(d, n),
                self.stmts(d, 1),
                self.stmts(d, 1)
            ),
            1 => format!(
                "while ({}) {{\n{}break;\n}}\n",
                self.expr(e),
                self.stmts(d, n)
            ),
            2 => format!(
                "foreach ([1, 2] as $k => $v) {{\n{}continue;\n}}\n",
                self.stmts(d, n)
            ),
            3 => format!(
                "try {{\n{}}} catch (\\RuntimeException | \\LogicException $e) {{\n{}}} finally {{\n}}\n",
                self.stmts(d, n),
                self.stmts(d, 1)
            ),
            4 => format!(
                "switch ({}) {{\ncase 1:\n{}break;\ndefault:\n{}}}\n",
                self.expr(e),
                self.stmts(d, n),
                self.stmts(d, 1)
            ),
            5 => format!("for ($i = 0; $i < 3; $i++) {{\n{}}}\n", self.stmts(d, n)),
            6 => format!("do {{\n{}}} while (false);\n", self.stmts(d, n)),
            _ => format!("{{\n{}}}\n", self.stmts(d, n)),
        }
    }

    fn declaration(&mut self) -> String {
        let attribute = if self.rng.chance(20) {
            self.rng
                .pick(&["#[Attr]\n", "#[\\Other\\Lib\\Mark(1)]\n", "#[A, B(x: 2)]\n"])
        } else {
            ""
        };
        match self.rng.below(9) {
            0..=2 => {
                let name = self.name("f");
                let ret = self
                    .rng
                    .pick(&["", ": int", ": ?string", ": void", ": mixed"]);
                let body = if ret == ": void" {
                    self.stmts(2, 2)
                } else {
                    format!("{}return {};\n", self.stmts(2, 2), self.expr(2))
                };
                let body = if ret == ": int" || ret == ": ?string" {
                    format!("{}return 1;\n", self.stmts(2, 1))
                } else {
                    body
                };
                format!(
                    "{attribute}function {name}(int $a = 1, ?string $b = null, ...$rest){ret}\n{{\n$x = $a;\n{body}}}\n"
                )
            }
            3 | 4 => {
                let name = self.name("C");
                let modifier = self.rng.pick(&["", "final ", "abstract ", "readonly "]);
                let property = if modifier == "readonly " {
                    "public int $p;\n"
                } else {
                    "public int $p = 1;\nprotected static ?array $s = null;\n"
                };
                format!(
                    "{attribute}{modifier}class {name}\n{{\n{property}const K = 2;\npublic function __construct(private string $z = 'z') {{}}\npublic function m(int $x): int\n{{\n{}return $x;\n}}\n}}\n",
                    self.stmts(2, 2)
                )
            }
            5 => {
                let name = self.name("I");
                format!("interface {name}\n{{\npublic function m(): void;\nconst X = 1;\n}}\n")
            }
            6 => {
                let name = self.name("E");
                format!(
                    "enum {name}: int\n{{\ncase A = 1;\ncase B = 2;\npublic function label(): string\n{{\nreturn $this->name;\n}}\n}}\n"
                )
            }
            7 => {
                let name = self.name("T");
                format!("trait {name}\n{{\npublic function t(): int\n{{\nreturn 1;\n}}\n}}\n")
            }
            _ => {
                let name = self.name("K");
                format!("const {name} = [1, 2] + ['a' => 3];\n")
            }
        }
    }

    fn program(&mut self) -> String {
        self.next_name = 0;
        let mut code =
            String::from(
                self.rng
                    .pick(&["<?php\n", "<?php\n", "<?php ", "html\n<?php\n"]),
            );
        if self.rng.chance(30) {
            code.push_str("declare(strict_types=1);\n");
        }
        if self.rng.chance(50) {
            code.push_str(
                self.rng
                    .pick(&["namespace App;\n", "namespace App\\Sub;\n"]),
            );
        }
        if self.rng.chance(40) {
            code.push_str(self.rng.pick(&[
                "use Other\\Thing;\n",
                "use Other\\{One, Two as Second};\n",
                "use function Other\\helper;\n",
                "use const Other\\LIMIT;\n",
            ]));
        }
        for _ in 0..self.rng.below(5) + 1 {
            if self.rng.chance(60) {
                code.push_str(&self.declaration());
            } else {
                let depth = self.rng.below(3) + 1;
                code.push_str(&self.stmt(depth));
            }
        }
        if self.rng.chance(15) {
            code.push_str("?>\ntext <?= 1 ?>\n");
        }
        code
    }

    /// コードの一部を崩す。
    fn mutate(&mut self, code: &str) -> Vec<u8> {
        const TOKENS: &[&str] = &[
            ";",
            "{",
            "}",
            "(",
            ")",
            "[",
            "]",
            "$",
            "\"",
            "'",
            ",",
            "=>",
            "::",
            "->",
            "?>",
            "<?php",
            "function ",
            "fn",
            "class ",
            "#[",
            "\\",
            "namespace X;",
            "use Y;",
            "&",
            "...",
            "?",
            ":",
            "=",
            "static ",
            "abstract ",
            "return 1;",
            "break;",
            "yield",
            "<<<EOT\n",
            "\nEOT;\n",
            "/*",
            "*/",
            "//",
            "#",
            "\n",
            " ",
            "0x",
            "1e",
            "\\u{",
        ];
        let mut bytes = code.as_bytes().to_vec();
        for _ in 0..self.rng.below(3) + 1 {
            let at = self.rng.below(bytes.len() + 1);
            match self.rng.below(5) {
                0 => {
                    let end = (at + self.rng.below(6) + 1).min(bytes.len());
                    bytes.drain(at..end);
                }
                1 | 2 => {
                    let token = self.rng.pick(TOKENS).as_bytes().to_vec();
                    bytes.splice(at..at, token);
                }
                3 => {
                    let end = (at + self.rng.below(30) + 1).min(bytes.len());
                    let slice = bytes[at..end].to_vec();
                    bytes.splice(at..at, slice);
                }
                _ => {
                    if at + 1 < bytes.len() {
                        bytes.swap(at, at + 1);
                    }
                }
            }
        }
        bytes
    }
}

fn generated() -> Vec<(String, Vec<u8>)> {
    let mut generator = Generator {
        rng: Rng(SEED),
        next_name: 0,
    };
    (0..GENERATED)
        .map(|index| {
            let code = generator.program();
            let bytes = if generator.rng.chance(60) {
                generator.mutate(&code)
            } else {
                code.into_bytes()
            };
            (format!("generated_{index:04}"), bytes)
        })
        .collect()
}

/// `php -l` の判定。ファイルの絶対パスごとに、構文エラーが無いか。
fn lint(files: &[PathBuf]) -> Vec<bool> {
    let mut accepted = Vec::new();
    for batch in files.chunks(LINT_BATCH) {
        let output = Command::new(PHP)
            .args([
                "-d",
                "display_errors=stdout",
                "-d",
                "error_reporting=-1",
                "-l",
            ])
            .args(batch)
            .output()
            .expect("php を起動できる");
        let text = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        for file in batch {
            let path = file.to_str().expect("一時ディレクトリのパスは UTF-8");
            let ok = text
                .lines()
                .any(|l| l == format!("No syntax errors detected in {path}"));
            let errors = text.lines().any(|l| l == format!("Errors parsing {path}"));
            assert!(ok != errors, "php -l の結果が読めない: {path}\n{text}");
            accepted.push(ok);
        }
    }
    accepted
}

/// 本体の判定。
enum Verdict {
    Accepted,
    /// 仕様が php と違う判定を定めている条件で拒否した。
    RejectedBySpecRule(String),
    /// それ以外の理由で拒否した。
    Rejected(String),
}

impl Verdict {
    fn describe(&self) -> String {
        match self {
            Verdict::Accepted => "受け付ける".to_owned(),
            Verdict::RejectedBySpecRule(rule) => format!("仕様の条件 {rule} で拒否する"),
            Verdict::Rejected(problems) => format!("拒否する: {problems}"),
        }
    }
}

fn verdict(project: &Path) -> Verdict {
    let tests = [PathBuf::from("tests")];
    let syntax = syntax_version_of(PHP, project).expect("php のバージョンを読める");
    let discovery = discover(project, &tests, syntax).expect("発見できる");
    let Err(problems) = check(
        project,
        &tests,
        &discovery,
        &Selection {
            paths: &[],
            filter: None,
        },
    ) else {
        return Verdict::Accepted;
    };
    let content = &discovery.files[0].content;
    let spec_rule = match content {
        FileContent::NotUtf8 { .. } => Some("UTF-8".to_owned()),
        FileContent::Syntax(error) if error.cause != SyntaxCause::Parse => {
            Some(format!("{:?}", error.cause))
        }
        FileContent::Syntax(_)
        | FileContent::Parsed(_)
        | FileContent::PathNotUtf8
        | FileContent::Unreadable(_) => None,
    };
    // 同じファイルの中のクラスなどの重複は、php -l が見ない(php は読み込むときに報告する)が、
    // 仕様は実行前のエラーとしている
    let duplicate_only = problems
        .iter()
        .all(|p| p.kind == ProblemKind::DuplicateName);
    match spec_rule {
        Some(rule) => Verdict::RejectedBySpecRule(rule),
        None if duplicate_only => Verdict::RejectedBySpecRule("DuplicateName".to_owned()),
        None => Verdict::Rejected(format!("{problems:?}")),
    }
}

#[test]
fn discovery_agrees_with_php_lint_on_which_files_parse() {
    if Command::new(PHP).arg("-v").output().is_err() {
        eprintln!("php を起動できないので、php -l との突き合わせを飛ばす");
        return;
    }
    let inputs: Vec<(String, Vec<u8>)> = handwritten().into_iter().chain(generated()).collect();
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let projects: Vec<PathBuf> = inputs
        .iter()
        .enumerate()
        .map(|(index, (_, bytes))| {
            let project = dir.path().join(format!("p{index:04}"));
            fs::create_dir_all(project.join("tests")).expect("ディレクトリを作れる");
            fs::write(project.join("tests/input.php"), bytes).expect("ファイルを書ける");
            project
        })
        .collect();
    let files: Vec<PathBuf> = projects.iter().map(|p| p.join("tests/input.php")).collect();

    let php_accepts = lint(&files);

    let mut disagreements = Vec::new();
    for (((name, bytes), project), php_ok) in inputs.iter().zip(&projects).zip(php_accepts) {
        let verdict = verdict(project);
        let agrees = match &verdict {
            Verdict::Accepted => php_ok,
            Verdict::RejectedBySpecRule(_) => true,
            Verdict::Rejected(_) => !php_ok,
        };
        if !agrees {
            let shown = String::from_utf8_lossy(bytes);
            let shown: String = shown.chars().take(400).collect();
            disagreements.push(format!(
                "{name}: php -l が{}、本体は{}\n---\n{shown}\n---",
                if php_ok {
                    "受け付ける"
                } else {
                    "拒否する"
                },
                verdict.describe()
            ));
        }
    }
    assert!(
        disagreements.is_empty(),
        "{} 件の食い違い:\n{}",
        disagreements.len(),
        disagreements.join("\n")
    );
}
