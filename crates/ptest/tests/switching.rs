//! mutant の切り替え: 有効にした mutant の演算子が、置き換え後の演算子を元のコードに書いた場合と同じに働くこと。
//!
//! 式の形の表から作ったソースを計装して、mutant を1件ずつ有効にした結果(値、警告、例外のクラス、メッセージ、行、
//! 被演算子の呼び出しの記録)を、その演算子だけを置き換え後の演算子に書き換えた元のソースの結果と突き合わせる。
//! mutant が無効の結果は、元のソースの結果と突き合わせる。

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

/// 仕様の表の演算子(書く順)。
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

/// 式 `E` を置く場所。
const POSITIONS: [&str; 9] = [
    "if (E) { return 1; } return 0;",
    "while (E) { return 1; } return 0;",
    "for (; E;) { return 1; } return 0;",
    "return E ? 1 : 0;",
    "return match (true) { E => 1, default => 0 };",
    "return E;",
    "return $this->g(E);",
    "return [E];",
    "return \"v{$r[E]}\";",
];

/// php がコンパイルの時点で値を決める、論理の演算子の左。
const FOLDED_LEFTS: [&str; 17] = [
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
    "self::ON",
    "!self::ON",
    "[]",
    "PHP_DEBUG",
    "!PHP_DEBUG",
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
    for op in ["&&", "||", "and", "or"] {
        for left in FOLDED_LEFTS {
            rows.push(format!("return {left} {op} $x;"));
        }
    }
    for left in MULTIPLIED_LEFTS {
        rows.push(format!("return {left} * $x;"));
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
        "    const ON = true; const OFF = false; const N = 3; public static $s = 4; public $k = 5; public $t = 7; public $log = [];".to_owned(),
        "    function g($v) { $this->log[] = $v; return $v; }".to_owned(),
        "    function run($a, $b, $x) {".to_owned(),
        "        $r = [3, 0]; $y = $b; $ref = &$y; $o = $a ? $this : null;".to_owned(),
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

/// 計装済みコードと元のソースの両方で、表の各クラスを呼ぶスクリプト。`cases` は `[mutant の番号, 名前空間,
/// クラス]` の並び。
fn harness(cases: &str, switching: bool) -> String {
    format!(
        r#"
$errors = [];
set_error_handler(function ($no, $message, $file, $line) use (&$errors) {{ $errors[] = "$no:$message@$line"; return true; }});
foreach (json_decode('{cases}', true) as [$n, $namespace, $class]) {{
    {switch}
    foreach ({INPUTS} as $i => [$a, $b, $x]) {{
        $errors = [];
        $name = $namespace . $class;
        $object = new $name();
        try {{
            $out = var_export($object->run($a, $b, $x), true);
        }} catch (\Throwable $e) {{
            $out = get_class($e) . ':' . $e->getMessage() . '@' . $e->getLine() . ' ' . count($e->getTrace());
        }}
        $line = $out . ' ' . json_encode($object->log) . ' ' . implode(';', $errors);
        echo $n, ' ', $class, ' ', $i, ' ', preg_replace('/N[0-9]+\\\\/', '', str_replace("\n", '\n', $line)), "\n";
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

/// 計装済みコード `instrumented`(元のソース `original` の差し替え)を読み込ませる、拡張の設定。
fn map_settings(dir: &Path, original: &Path, source: &[u8], instrumented: &[u8]) -> Vec<String> {
    let path = dir.join("lib.instrumented.php");
    fs::write(&path, instrumented).expect("書ける");
    let fingerprint = |bytes: &[u8]| ptest_core::coverage::Fingerprint::of(bytes);
    let (o, i) = (fingerprint(source), fingerprint(instrumented));
    let mut map = Vec::new();
    for field in [
        fs::canonicalize(original)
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
    let map_file = dir.join("map");
    fs::write(&map_file, map).expect("書ける");
    let records = source.iter().filter(|&&b| b == b'\n').count() + 64;
    vec![
        "-d".to_owned(),
        format!("ptest.map={}", map_file.display()),
        "-d".to_owned(),
        format!("ptest.records={records}"),
        "-d".to_owned(),
        "ptest.mutate=1".to_owned(),
    ]
}

#[test]
fn every_enabled_mutant_gives_what_its_replacement_written_in_the_source_gives() {
    let rows = rows();
    let mut lines = vec!["<?php".to_owned()];
    // クラスごとの行の範囲(0 から数えた、ソースの行の番号)
    let mut ranges = Vec::new();
    for (index, body) in rows.iter().enumerate() {
        let start = lines.len();
        lines.extend(class_lines(index, body));
        ranges.push((start, lines.len()));
    }
    let source = lines.join("\n") + "\n";
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(at, _)| at + 1))
        .collect();

    let dir = tempfile::tempdir().expect("作れる");
    let original = dir.path().join("lib.php");
    fs::write(&original, &source).expect("書ける");
    let keys = ptest_core::instrument::KeySpace::new()
        .reserve(ptest_core::instrument::line_count(source.as_bytes()))
        .expect("予約できる");
    let result = ptest_core::instrument::instrument_mutating(
        source.as_bytes(),
        ptest_core::php_version::SyntaxVersion::Php85,
        &keys,
        "lib.php",
        1,
    )
    .expect("計装できる");
    let mutants = &result.mutations.mutants;

    // 元のソース(番号 0)と、mutant ごとに、その演算子だけを書き換えたソース(そのクラスだけを残す)
    let mut native_cases = Vec::new();
    let mut switched_cases = Vec::new();
    let mut native = format!("<?php namespace N0;{}", &source["<?php".len()..]);
    let native_path = dir.path().join("native-0.php");
    fs::write(&native_path, &native).expect("書ける");
    let mut requires = vec![native_path];
    for index in 0..rows.len() {
        native_cases.push(format!("[0, \"N0\\\\\\\\\", \"F{index}\"]"));
        switched_cases.push(format!("[0, \"\", \"F{index}\"]"));
    }
    for (offset, mutant) in mutants.iter().enumerate() {
        let number = offset + 1;
        let class = mutant.function.split("::").next().expect("クラスの名前");
        let index: usize = class[1..].parse().expect("F<番号>");
        let (first, last) = ranges[index];
        let (from, to) = (line_starts[first], line_starts[last]);
        let found = find_squeezed(&source, from, to, &mutant.original);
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
        let mut replaced = source.clone();
        replaced.replace_range(
            start..end,
            &format!(
                "(({}) {} ({}))",
                &source[start..left_end],
                mutant.replacement_operator,
                &source[right_start..end]
            ),
        );
        let kept: Vec<&str> = replaced
            .split('\n')
            .enumerate()
            .map(|(line, text)| {
                if line >= first && line < last {
                    text
                } else {
                    ""
                }
            })
            .collect();
        native = format!("<?php namespace N{number};{}", &kept.join("\n")[..]);
        let path = dir.path().join(format!("native-{number}.php"));
        fs::write(&path, &native).expect("書ける");
        requires.push(path);
        native_cases.push(format!("[{number}, \"N{number}\\\\\\\\\", \"{class}\"]"));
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
    fs::write(
        &switched_script,
        format!(
            "<?php\nrequire '{}';\n{}",
            original.display(),
            harness(&format!("[{}]", switched_cases.join(",")), true)
        ),
    )
    .expect("書ける");
    let mut args = map_settings(
        dir.path(),
        &original,
        source.as_bytes(),
        &result.instrumented.source,
    );
    args.push(switched_script.display().to_string());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let actual = php(&args);

    let expected: Vec<&str> = expected.lines().collect();
    let actual: Vec<&str> = actual.lines().collect();
    assert_eq!(expected.len(), actual.len(), "{}", actual.join("\n"));
    // mutant ごとに、最初の違い1つ
    let mut differences: Vec<(usize, String)> = Vec::new();
    for (e, a) in expected.iter().zip(&actual) {
        if e == a {
            continue;
        }
        let number: usize = e
            .split(' ')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        if differences.last().is_some_and(|(n, _)| *n == number) {
            continue;
        }
        let what = if number == 0 {
            "mutant なし".to_owned()
        } else {
            let mutant = &mutants[number - 1];
            format!("{} → {}", mutant.original, mutant.replacement)
        };
        differences.push((
            number,
            format!("{what}\n  置き換えを書いた場合: {e}\n  切り替えた場合:     {a}"),
        ));
    }
    assert!(
        differences.is_empty(),
        "{} 件の mutant({} 件中)で違う:\n{}",
        differences.len(),
        mutants.len(),
        differences
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}
