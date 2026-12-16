//! mutant の切り替え: 有効にした mutant の演算子が、置き換え後の演算子を元のコードに書いた場合と同じに働くこと。
//! 条件の mutant では、条件を評価したうえで値を `true` か `false` にする式を元のコードに書いた場合と同じに働くこと。
//!
//! 式の形の表から作ったソースを計装して、mutant を1件ずつ有効にした結果(値、警告、例外のクラス、メッセージ、行、
//! 被演算子の呼び出しの記録)を、その演算子だけを置き換え後の演算子に書き換えた元のソース(条件の mutant では、
//! 条件 `C` を `((C) || true)` か `((C) && false)` に書き換えた元のソース)の結果と突き合わせる。
//! 行は、クラスの先頭からの行で比べる。
//! mutant が無効の結果は、元のソースの結果と突き合わせる。

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

/// 仕様の表の演算子と、条件の mutant を作る演算子(書く順)。
const OPERATORS: [&str; 18] = [
    "+", "-", "*", "/", "%", "**", "==", "!=", "===", "!==", "<", "<=", ">", ">=", "&&", "||",
    "and", "or",
];

/// 被演算子の種類。`{v}` は、左なら `$a`、右なら `$b` になる。
const OPERANDS: [&str; 15] = [
    "0",
    "2",
    "PHP_INT_SIZE",
    "self::N",
    "self::OFF",
    "self::$s",
    "$this->k",
    "$r[0]",
    "$this->g({v})",
    "$ref",
    "({v} + 1)",
    "(int) {v}",
    "({v} ?? 1)",
    "$o?->t",
    "{v}",
];

/// 配列と組み合わせる、ほかの種類の被演算子(`*` の被演算子の型の順が、元のコードと同じか)。
const MORE_OPERANDS: [&str; 16] = [
    "[]",
    "$r",
    "$this->e",
    "self::E",
    "$this",
    "{v}++",
    "++{v}",
    "({v} = 2)",
    "self::id({v})",
    "new \\ArrayObject([])",
    "clone $this",
    "\"s{v}\"",
    "[{v}]",
    "{v} ?: 1",
    "static::$s",
    "$$n",
];

/// 式 `E` を置く場所。
const POSITIONS: [&str; 12] = [
    "if (E) { return 1; } return 0;",
    "while (E) { return 1; } return 0;",
    "for (; E;) { return 1; } return 0;",
    "return E ? 1 : 0;",
    "return match (true) { E => 1, default => 0 };",
    "return E;",
    "return $this->g(E);",
    "return [E];",
    "return \"v{$r[E]}\";",
    "return (fn() => E)();",
    "return (function () use ($a, $b) { return E; })();",
    "$g = (function () use ($a, $b) { yield E; })(); return $g->current();",
];

/// php がコンパイルの時点で値を決める左。
const FOLDED_LEFTS: [&str; 18] = [
    "strlen('ab')",
    "defined('PHP_VERSION')",
    "ord('a')",
    "chr(65)",
    "sprintf('a')",
    "empty(0)",
    "!empty([1])",
    "[...[1]]",
    "<<<EOT\nab\nEOT",
    "(print '')",
    "true",
    "false",
    "null",
    "self::ON",
    "!self::ON",
    "[]",
    "PHP_DEBUG",
    "!PHP_DEBUG",
];

/// 条件の mutant の条件の形(入れ子の条件、`!` と括弧、連鎖、副作用のある条件、リテラル、代入、`xor`、
/// 真偽値にするときに警告を出す NAN)。
const CONDITION_ROWS: [&str; 12] = [
    "return $this->g($a && $b) || $x;",
    "return !($a && $b) || $x;",
    "return ($a && $b) || !$x;",
    "return $a && $b && $x;",
    "return $this->g($a) && $this->g($b) || $this->g($x);",
    "return $a and true;",
    "return false or $this->g($x);",
    "$r = $a and $x; return [$r, $a];",
    "return $a xor $b || $x;",
    "if ($this->g($a) || ($b && $this->g($x) > 1)) { return 1; } return 0;",
    "return sqrt(-$a - 1) && $b;",
    "return $x || sqrt(-$a - 1);",
];

/// `*` の左で、php が被演算子を入れ替える形。
const MULTIPLIED_LEFTS: [&str; 3] = ["$a * $b", "2 * 3", "-$a"];

/// 各行を呼ぶ引数 `($a, $b, $x)`。
const INPUTS: &str = "[[2, 3, 0], [3, 3, 1], [4, 2, 2], [0, -1, 1], [1, 0, 0], [1.5, 2, 3]]";

/// 表の各行(クラス1つの `run()` の本体)。
fn rows() -> Vec<String> {
    let mut rows = Vec::new();
    for op in OPERATORS {
        for operand in OPERANDS {
            rows.push(format!("return {} {op} $x;", operand.replace("{v}", "$a")));
            rows.push(format!("return $a {op} {};", operand.replace("{v}", "$b")));
        }
        for position in POSITIONS {
            rows.push(position.replace('E', &format!("$a {op} $b")));
        }
    }
    for op in OPERATORS {
        for left in FOLDED_LEFTS {
            rows.push(format!("return {left} {op} $x;"));
        }
    }
    for left in MULTIPLIED_LEFTS {
        rows.push(format!("return {left} * $x;"));
    }
    rows.extend(CONDITION_ROWS.iter().map(|row| (*row).to_owned()));
    // 演算子自身がエラーを出す、配列の被演算子と、それぞれの種類の被演算子
    for op in OPERATORS {
        for operand in OPERANDS.iter().chain(&MORE_OPERANDS) {
            for array in ["$r", "$this->e", "self::E", "[]"] {
                rows.push(format!(
                    "return {array} {op} {};",
                    operand.replace("{v}", "$b")
                ));
                rows.push(format!(
                    "return {} {op} {array};",
                    operand.replace("{v}", "$a")
                ));
            }
        }
    }
    // 比較の結果がそのまま飛ぶ命令に渡るループ
    rows.push("for ($i = 0; $i <= $b; $i++) { if ($i === 5) { break; } } return $i;".to_owned());
    rows.push("$i = 0; while ($i < $b) { $i++; if ($i === 9) { break; } } return $i;".to_owned());
    rows
}

/// 行 `index` のクラスのソースの行。
fn class_lines(index: usize, body: &str) -> Vec<String> {
    let mut lines = vec![
        format!("final class F{index} {{"),
        "    const ON = true; const OFF = false; const N = 3; public static $s = 4; public $k = 5; public $t = 7; public $e = []; const E = []; public $log = [];".to_owned(),
        "    function g($v) { $this->log[] = $v; return $v; } static function id($v) { return $v; }".to_owned(),
        "    function run($a, $b, $x) {".to_owned(),
        "        $r = [3, 0]; $y = $b; $ref = &$y; $o = $a ? $this : null; $n = 'b';".to_owned(),
    ];
    lines.extend(body.lines().map(|line| format!("        {line}")));
    lines.push("    }".to_owned());
    lines.push("}".to_owned());
    lines
}

/// `pattern` の空白1つを、`text` の空白の並び(1文字以上)に当てて、`text[from..to]` の中で `pattern` が
/// 現れる場所ごとに、`pattern` の各文字の位置に当たる `text` の位置を返す。
fn find_squeezed(text: &str, from: usize, to: usize, pattern: &str) -> Vec<Vec<usize>> {
    let bytes = text.as_bytes();
    let wanted = pattern.as_bytes();
    let mut found = Vec::new();
    for start in from..to {
        let mut at = start;
        let mut positions = Vec::with_capacity(wanted.len());
        let mut matched = true;
        for &c in wanted {
            if at >= to {
                matched = false;
                break;
            }
            positions.push(at);
            if c == b' ' {
                if !bytes[at].is_ascii_whitespace() {
                    matched = false;
                    break;
                }
                while at < to && bytes[at].is_ascii_whitespace() {
                    at += 1;
                }
            } else if bytes[at] == c {
                at += 1;
            } else {
                matched = false;
                break;
            }
        }
        if matched {
            found.push(positions);
        }
    }
    found
}

/// `original` の中の演算子の位置(`original` を `replacement` にする置き換えの位置)。
fn operator_at(original: &str, replacement: &str, operator: &str, replaced: &str) -> usize {
    (0..original.len())
        .rev()
        .find(|&k| {
            original[k..].starts_with(operator)
                && replacement
                    .get(k..)
                    .is_some_and(|r| r.starts_with(replaced))
                && original[..k] == replacement[..k]
                && original[k + operator.len()..] == replacement[k + replaced.len()..]
        })
        .expect("置き換えの位置がある")
}

/// 計装済みコードと元のソースの両方で、表の各クラスを呼ぶスクリプト。`cases` は `[mutant の番号, クラスの名前の
/// 後ろに付けるもの, クラス]` の並び。
fn harness(cases: &str, switching: bool) -> String {
    format!(
        r#"
$errors = [];
$base = 0;
set_error_handler(function ($no, $message, $file, $line) use (&$errors, &$base) {{ $errors[] = "$no:$message@" . ($line - $base); return true; }});
foreach (json_decode('{cases}', true) as [$n, $suffix, $class]) {{
    {switch}
    foreach ({INPUTS} as $i => [$a, $b, $x]) {{
        $errors = [];
        $name = $class . $suffix;
        $object = new $name();
        $base = (new \ReflectionClass($object))->getStartLine();
        try {{
            $out = var_export($object->run($a, $b, $x), true);
        }} catch (\Throwable $e) {{
            $out = get_class($e) . ':' . $e->getMessage() . '@' . ($e->getLine() - $base) . ' ' . count($e->getTrace());
        }}
        $line = $out . ' ' . json_encode($object->log) . ' ' . implode(';', $errors);
        echo $n, ' ', $class, ' ', $i, ' ', preg_replace('/(F[0-9]+)_[0-9]+/', '$1', str_replace("\n", '\n', $line)), "\n";
    }}
}}
"#,
        switch = if switching {
            "\\Ptest\\Internal\\Coverage::mutant($n);"
        } else {
            ""
        },
    )
}

fn php(args: &[&str]) -> String {
    let output = Command::new("php")
        .arg("-n")
        .arg("-d")
        .arg(format!("extension={}", support::extension().display()))
        .arg("-d")
        .arg("memory_limit=1G")
        .arg("-d")
        .arg("max_execution_time=120")
        .args(args)
        .output()
        .expect("php を起動できる");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// 表の行の一部から作った、計装の対象のファイル1つ。
struct Chunk {
    original: std::path::PathBuf,
    source: String,
    /// 行の先頭の位置(バイト)。
    line_starts: Vec<usize>,
    instrumented: Vec<u8>,
}

/// 計装の対象のファイル1つの、表の行の数。表の全ての行を1つのファイルにしても、この検査の時間はほとんど
/// 変わらない(デバッグビルドで、どちらも 3 秒ほど)。分けているのは、計装がファイルの大きさに比例しない
/// 時間をかけていたころの名残である。
const ROWS_PER_FILE: usize = 200;

/// `chunks` の計装済みコードを読み込ませる、拡張の設定。
fn map_settings(dir: &Path, chunks: &[Chunk]) -> Vec<String> {
    let fingerprint = |bytes: &[u8]| ptest_core::coverage::Fingerprint::of(bytes);
    let mut map = Vec::new();
    let mut records = 64;
    for (index, chunk) in chunks.iter().enumerate() {
        let path = dir.join(format!("lib-{index}.instrumented.php"));
        fs::write(&path, &chunk.instrumented).expect("書ける");
        let (o, i) = (
            fingerprint(chunk.source.as_bytes()),
            fingerprint(&chunk.instrumented),
        );
        for field in [
            fs::canonicalize(&chunk.original)
                .expect("ある")
                .display()
                .to_string(),
            path.display().to_string(),
            o.length.to_string(),
            ptest_core::xxh64::hex(o.hash),
            i.length.to_string(),
            ptest_core::xxh64::hex(i.hash),
        ] {
            map.extend_from_slice(field.as_bytes());
            map.push(0);
        }
        records += chunk.line_starts.len();
    }
    let map_file = dir.join("map");
    fs::write(&map_file, map).expect("書ける");
    vec![
        "-d".to_owned(),
        format!("ptest.map={}", map_file.display()),
        "-d".to_owned(),
        format!("ptest.records={records}"),
        "-d".to_owned(),
        "ptest.mutate=1".to_owned(),
    ]
}

/// 元のソースを置き換えた写しでは、クラスの名前の後ろに `_<mutant の番号>` を付ける(名前空間に入れると、
/// php が `strlen('ab')` や `PHP_INT_SIZE` をコンパイルの時点で計算しなくなる)。
fn rename(text: &str, number: usize) -> String {
    text.split('\n')
        .map(|line| match line.strip_prefix("final class ") {
            Some(rest) => {
                let name = rest.split(' ').next().unwrap_or_default();
                format!("final class {name}_{number}{}", &rest[name.len()..])
            }
            None => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn every_enabled_mutant_gives_what_its_replacement_written_in_the_source_gives() {
    let rows = rows();
    let dir = tempfile::tempdir().expect("作れる");
    let mut keys = ptest_core::instrument::KeySpace::new();
    let mut chunks = Vec::new();
    // 行ごとの、ファイルとクラスの行の範囲(0 から数えた、ソースの行の番号)
    let mut ranges = Vec::new();
    let mut mutants = Vec::new();
    for (number, part) in rows.chunks(ROWS_PER_FILE).enumerate() {
        let mut lines = vec!["<?php".to_owned()];
        for (offset, body) in part.iter().enumerate() {
            let start = lines.len();
            lines.extend(class_lines(number * ROWS_PER_FILE + offset, body));
            ranges.push((number, start, lines.len()));
        }
        let source = lines.join("\n") + "\n";
        let file_keys = keys
            .reserve(ptest_core::instrument::line_count(source.as_bytes()))
            .expect("予約できる");
        let name = format!("lib-{number}.php");
        let result = ptest_core::instrument::instrument_mutating(
            source.as_bytes(),
            ptest_core::php_version::SyntaxVersion::Php85,
            &file_keys,
            &name,
            mutants.len() as u64 + 1,
            true,
        )
        .expect("計装できる");
        mutants.extend(result.mutations.mutants);
        let original = dir.path().join(&name);
        fs::write(&original, &source).expect("書ける");
        chunks.push(Chunk {
            original,
            line_starts: std::iter::once(0)
                .chain(source.match_indices('\n').map(|(at, _)| at + 1))
                .collect(),
            source,
            instrumented: result.instrumented.source,
        });
    }

    // 元のソース(番号 0)と、mutant ごとに、その演算子だけを書き換えたソース(そのクラスだけを残す)
    let mut native_cases = Vec::new();
    let mut switched_cases = Vec::new();
    let mut requires = Vec::new();
    for (number, chunk) in chunks.iter().enumerate() {
        let path = dir.path().join(format!("native-0-{number}.php"));
        fs::write(&path, rename(&chunk.source, 0)).expect("書ける");
        requires.push(path);
    }
    for index in 0..rows.len() {
        native_cases.push(format!("[0, \"_0\", \"F{index}\"]"));
        switched_cases.push(format!("[0, \"\", \"F{index}\"]"));
    }
    for (offset, mutant) in mutants.iter().enumerate() {
        let number = offset + 1;
        let class = mutant.function.split("::").next().expect("クラスの名前");
        let index: usize = class[1..].parse().expect("F<番号>");
        let (file, first, last) = ranges[index];
        let chunk = &chunks[file];
        let source = &chunk.source;
        let (from, to) = (chunk.line_starts[first], chunk.line_starts[last]);
        if mutant.kind == ptest_core::mutation::MutantKind::Condition {
            // 条件を評価してから、値を置き換え後の値にする式
            let (start, end) = (
                mutant.place.operator.0 as usize,
                mutant.place.operator.1 as usize,
            );
            let replaced = match mutant.replacement_operator.as_str() {
                "true" => format!("(({}) || true)", &source[start..end]),
                _ => format!("(({}) && false)", &source[start..end]),
            };
            let class_text = format!("{}{replaced}{}", &source[from..start], &source[end..to]);
            let path = dir.path().join(format!("native-{number}.php"));
            fs::write(&path, format!("<?php\n{}", rename(&class_text, number))).expect("書ける");
            requires.push(path);
            native_cases.push(format!("[{number}, \"_{number}\", \"{class}\"]"));
            switched_cases.push(format!("[{number}, \"\", \"{class}\"]"));
            continue;
        }
        let found = find_squeezed(source, from, to, &mutant.original);
        assert_eq!(
            found.len(),
            1,
            "{} が {class} に1回だけある",
            mutant.original
        );
        // 演算子だけを置き換えた式の木を、括弧で保って書く(`(int) $a ** $x` の `**` を `*` にしても、
        // `(int) $a` を左にしない)
        let positions = &found[0];
        let k = operator_at(
            &mutant.original,
            &mutant.replacement,
            &mutant.operator,
            &mutant.replacement_operator,
        );
        let start = positions[0];
        let left_end = positions[k - 1];
        let right_start = positions[k + mutant.operator.len() + 1];
        let end = positions[positions.len() - 1] + 1;
        // そのクラスだけを残す(行は、クラスの先頭からの行で比べる)
        let class_text = format!(
            "{}(({}) {} ({})){}",
            &source[from..start],
            &source[start..left_end],
            mutant.replacement_operator,
            &source[right_start..end],
            &source[end..to]
        );
        let path = dir.path().join(format!("native-{number}.php"));
        fs::write(&path, format!("<?php\n{}", rename(&class_text, number))).expect("書ける");
        requires.push(path);
        native_cases.push(format!("[{number}, \"_{number}\", \"{class}\"]"));
        switched_cases.push(format!("[{number}, \"\", \"{class}\"]"));
    }

    let native_script = dir.path().join("native.php");
    let mut script = "<?php\n".to_owned();
    for path in &requires {
        script.push_str(&format!("require '{}';\n", path.display()));
    }
    script.push_str(&harness(&format!("[{}]", native_cases.join(",")), false));
    fs::write(&native_script, script).expect("書ける");
    let expected = php(&[&native_script.display().to_string()]);

    let switched_script = dir.path().join("switched.php");
    let mut script = "<?php\n".to_owned();
    for chunk in &chunks {
        script.push_str(&format!("require '{}';\n", chunk.original.display()));
    }
    script.push_str(&harness(&format!("[{}]", switched_cases.join(",")), true));
    fs::write(&switched_script, script).expect("書ける");
    let mut args = map_settings(dir.path(), &chunks);
    args.push(switched_script.display().to_string());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let actual = php(&args);
    let expected: Vec<&str> = expected.lines().collect();
    let actual: Vec<&str> = actual.lines().collect();
    assert_eq!(expected.len(), actual.len(), "{}", actual.join("\n"));
    // mutant と表の行の組ごとに、最初の違い1つ
    let mut differences: Vec<((usize, usize), String)> = Vec::new();
    for (e, a) in expected.iter().zip(&actual) {
        if e == a {
            continue;
        }
        let mut fields = e.split(' ');
        let number: usize = fields.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let row: usize = fields
            .next()
            .and_then(|class| class[1..].parse().ok())
            .unwrap_or(0);
        if differences
            .last()
            .is_some_and(|(key, _)| *key == (number, row))
        {
            continue;
        }
        let what = if number == 0 {
            format!("mutant なし: {}", rows[row])
        } else {
            let mutant = &mutants[number - 1];
            format!("{} → {}", mutant.original, mutant.replacement)
        };
        differences.push((
            (number, row),
            format!("{what}\n  置き換えを書いた場合: {e}\n  切り替えた場合:     {a}"),
        ));
    }
    assert!(
        differences.is_empty(),
        "{} 件の mutant か行({} 件の mutant と {} 行の中)で違う:\n{}",
        differences.len(),
        mutants.len(),
        rows.len(),
        differences
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}
